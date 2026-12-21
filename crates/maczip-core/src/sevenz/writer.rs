//! 7z 写入：LZMA2 固实压缩，可选 AES-256（连文件名一起加密）。
//!
//! 做法取自 7-Zip 的经验：按扩展名排序让相似的文件挨在一起，固实块里用多线程 LZMA2；
//! 两处和它不同：线程数按可用内存收敛（不让压缩把内存吃满），固实块上限更小，取单个文件不用等太久。
use super::*;
use crate::crypto::CbcEncryptWriter;
use std::fs::File;
use std::io::{self, Seek, Write};
use std::num::NonZeroU64;

/// 7z 变长整数。
fn put_number(out: &mut Vec<u8>, value: u64) {
    let mut first = 0u8;
    let mut mask = 0x80u8;
    let mut extra = 8;
    for i in 0..8 {
        if value < (1u64 << (7 * (i + 1))) {
            first |= (value >> (8 * i)) as u8;
            extra = i;
            break;
        }
        first |= mask;
        mask >>= 1;
    }
    out.push(first);
    for j in 0..extra {
        out.push((value >> (8 * j)) as u8);
    }
}

fn put_bits(out: &mut Vec<u8>, bits: &[bool]) {
    let mut bytes = vec![0u8; bits.len().div_ceil(8)];
    for (i, b) in bits.iter().enumerate() {
        if *b {
            bytes[i / 8] |= 0x80 >> (i % 8);
        }
    }
    out.extend_from_slice(&bytes);
}

/// 一个属性：编号、长度、内容。
fn put_property(out: &mut Vec<u8>, id: u8, body: &[u8]) {
    out.push(id);
    put_number(out, body.len() as u64);
    out.extend_from_slice(body);
}

/// 能表示给定字典大小的最小 LZMA2 字典字节。
fn lzma2_dict_prop(dict: u32) -> u8 {
    (0..=40u8).find(|p| lzma2_dict(*p).map(|d| d >= dict).unwrap_or(false)).unwrap_or(40)
}

extern "C" {
    fn sysctlbyname(name: *const i8, oldp: *mut u8, oldlenp: *mut usize, newp: *const u8, newlen: usize) -> i32;
}

/// 物理内存大小；读不到就按 8 GB 算。
pub(crate) fn physical_memory() -> u64 {
    let mut value: u64 = 0;
    let mut len = std::mem::size_of::<u64>();
    // 安全性：名字以 NUL 结尾，输出缓冲区是一个 u64，长度如实传入。
    let rc = unsafe { sysctlbyname(c"hw.memsize".as_ptr(), &mut value as *mut u64 as *mut u8, &mut len, std::ptr::null(), 0) };
    if rc == 0 && value > 0 {
        value
    } else {
        8 << 30
    }
}

/// 一个级别对应的压缩参数。
pub(crate) struct Plan {
    pub options: lzma_rust2::LzmaOptions,
    /// 多线程时每块的大小
    pub chunk: u64,
    pub workers: usize,
    /// 固实块上限
    pub solid: u64,
}

pub(crate) fn plan(level: u32, total: u64, threads: usize) -> Plan {
    let level = level.clamp(1, 9);
    let mut options = lzma_rust2::LzmaOptions::with_preset(level);
    options.dict_size = match level {
        1 => 1 << 20,
        2 => 2 << 20,
        3 => 4 << 20,
        4 => 8 << 20,
        5 | 6 => 32 << 20,
        7 | 8 => 64 << 20,
        _ => 128 << 20,
    };
    // 数据比字典小时，字典开那么大只是白占内存
    let fit = total.next_power_of_two().clamp(1 << 20, 1 << 30) as u32;
    options.dict_size = options.dict_size.min(fit);
    let dict = options.dict_size as u64;
    let threads = threads.max(1);
    // 块越大压缩率越好，但能同时干活的线程越少。数据不多时把块缩到字典大小，让每个核都有活；
    // 数据很多时用 4 倍字典（7-Zip 的取法）。
    let chunk = total.div_ceil(threads as u64).clamp(dict, dict * 4).max(1 << 20);
    // 每个线程要一个编码器，外加一块输入和一块输出
    let per_worker = options.get_memory_usage() as u64 * 1024 + chunk * 2;
    let budget = physical_memory() / 4;
    let by_memory = (budget / per_worker.max(1)).max(1) as usize;
    let by_data = total.div_ceil(chunk).max(1) as usize;
    let workers = threads.min(by_memory).min(by_data);
    let solid = (dict * 64).clamp(64 << 20, 2 << 30);
    Plan { options, chunk, workers, solid }
}

/// 可执行文件用的预处理过滤器。机器码里的跳转地址是相对的，同一个函数被调用多次时字节各不相同；
/// 过滤器把它们换成绝对地址，重复就显现出来了，压缩率能好一成左右。这是 7-Zip 的做法。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Filter {
    None,
    Arm64,
    X86,
}

impl Filter {
    fn id(self) -> &'static [u8] {
        match self {
            Filter::None => &[],
            Filter::Arm64 => &[0x0A],
            Filter::X86 => &[0x03, 0x03, 0x01, 0x03],
        }
    }
}

/// 看文件头判断是不是 ARM64 或 x86 的可执行文件（Mach-O、ELF、PE）。
fn sniff_filter(item: &InputItem) -> Filter {
    if item.kind != ItemKind::File || item.size < 16 * 1024 {
        return Filter::None;
    }
    let mut head = [0u8; 512];
    let n = File::open(&item.source).and_then(|mut f| f.read(&mut head)).unwrap_or(0);
    let head = &head[..n];
    let u16_at = |o: usize| head.get(o..o + 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
    let u32_at = |o: usize| head.get(o..o + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    if u32_at(0) == Some(0xFEED_FACF) {
        return match u32_at(4) {
            Some(0x0100_000C) => Filter::Arm64,
            Some(0x0100_0007) => Filter::X86,
            _ => Filter::None,
        };
    }
    if head.starts_with(b"\x7fELF") {
        return match u16_at(18) {
            Some(183) => Filter::Arm64,
            Some(62) | Some(3) => Filter::X86,
            _ => Filter::None,
        };
    }
    if head.starts_with(b"MZ") {
        if let Some(pe) = u32_at(0x3C).map(|v| v as usize) {
            if head.get(pe..pe + 4) == Some(b"PE\0\0") {
                return match u16_at(pe + 4) {
                    Some(0xAA64) => Filter::Arm64,
                    Some(0x8664) | Some(0x014C) => Filter::X86,
                    _ => Filter::None,
                };
            }
        }
    }
    Filter::None
}

/// 数字节的写入器。
struct Counting<W: Write> {
    inner: W,
    count: u64,
}
impl<W: Write> Write for Counting<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.count += n as u64;
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// 压缩层后面：直接输出，或先过一遍 AES。
enum Tail<W: Write> {
    Plain(Counting<W>),
    Aes(Counting<CbcEncryptWriter<Counting<W>>>),
}
impl<W: Write> Write for Tail<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Tail::Plain(w) => w.write(buf),
            Tail::Aes(w) => w.write(buf),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
impl<W: Write> Tail<W> {
    /// 返回（压缩层输出的字节数, 实际写到文件的字节数）。
    fn finish(self) -> io::Result<(u64, u64)> {
        match self {
            Tail::Plain(w) => Ok((w.count, w.count)),
            Tail::Aes(w) => {
                let plain = w.count;
                let packed = w.inner.finish()?.count;
                Ok((plain, packed))
            }
        }
    }
}

/// 压缩层。
enum Body<T: Write> {
    Copy(T),
    Single(lzma_rust2::Lzma2Writer<T>),
    Multi(lzma_rust2::Lzma2WriterMt<T>),
}
impl<T: Write> Write for Body<T> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Body::Copy(w) => w.write(buf),
            Body::Single(w) => w.write(buf),
            Body::Multi(w) => w.write(buf),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
impl<T: Write> Body<T> {
    fn finish(self) -> io::Result<T> {
        match self {
            Body::Copy(w) => Ok(w),
            Body::Single(w) => w.finish(),
            Body::Multi(w) => w.finish(),
        }
    }
}

/// 最前面的一层：可选的可执行文件过滤器。
enum Front<T: Write> {
    Plain(Body<T>),
    Bcj(lzma_rust2::filter::bcj::BcjWriter<Body<T>>),
}
impl<T: Write> Write for Front<T> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Front::Plain(w) => w.write(buf),
            Front::Bcj(w) => w.write(buf),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
impl<T: Write> Front<T> {
    fn finish(self) -> io::Result<T> {
        match self {
            Front::Plain(w) => w.finish(),
            Front::Bcj(w) => w.finish()?.finish(),
        }
    }
}

/// 加密参数：整个包共用一份盐（密钥只算一次），每个数据块各有随机 IV。
struct Cipher {
    key: [u8; 32],
    salt: [u8; 16],
}

const KEY_POWER: u8 = 19;

impl Cipher {
    fn new(password: &str) -> io::Result<Cipher> {
        let mut salt = [0u8; 16];
        crypto::random_bytes(&mut salt)?;
        Ok(Cipher { key: crypto::sevenz_key(password, &salt, KEY_POWER), salt })
    }
    /// AES 编码器的属性：迭代次数、盐、IV。
    fn props(&self, iv: &[u8; 16]) -> Vec<u8> {
        let mut p = vec![KEY_POWER | 0xC0, 0xFF];
        p.extend_from_slice(&self.salt);
        p.extend_from_slice(iv);
        p
    }
}

/// 写出的一个数据块。
struct WrittenFolder {
    /// (编号, 属性) 列表，按解压时从后往前的顺序：［过滤器］、压缩、［AES］
    coders: Vec<(Vec<u8>, Vec<u8>)>,
    unpack_sizes: Vec<u64>,
    packed: u64,
    sub_sizes: Vec<u64>,
    sub_crcs: Vec<u32>,
}

/// 把文件夹的编码器描述写进头部。
fn put_folder(out: &mut Vec<u8>, f: &WrittenFolder) {
    put_number(out, f.coders.len() as u64);
    for (id, props) in &f.coders {
        let mut flags = id.len() as u8;
        if !props.is_empty() {
            flags |= 0x20;
        }
        out.push(flags);
        out.extend_from_slice(id);
        if !props.is_empty() {
            put_number(out, props.len() as u64);
            out.extend_from_slice(props);
        }
    }
    // 编码器排成一条链：每个的输入接在下一个的输出上，最后一个的输入来自包数据
    for i in 0..f.coders.len() - 1 {
        put_number(out, i as u64);
        put_number(out, i as u64 + 1);
    }
}

fn put_streams(out: &mut Vec<u8>, pack_pos: u64, folders: &[WrittenFolder], folder_crcs: Option<&[u32]>, with_substreams: bool) {
    out.push(K_PACK_INFO);
    put_number(out, pack_pos);
    put_number(out, folders.len() as u64);
    out.push(K_SIZE);
    for f in folders {
        put_number(out, f.packed);
    }
    out.push(K_END);

    out.push(K_UNPACK_INFO);
    out.push(K_FOLDER);
    put_number(out, folders.len() as u64);
    out.push(0);
    for f in folders {
        put_folder(out, f);
    }
    out.push(K_CODERS_UNPACK_SIZE);
    for f in folders {
        for s in &f.unpack_sizes {
            put_number(out, *s);
        }
    }
    if let Some(crcs) = folder_crcs {
        out.push(K_CRC);
        out.push(1);
        for c in crcs {
            out.extend_from_slice(&c.to_le_bytes());
        }
    }
    out.push(K_END);

    if with_substreams {
        out.push(K_SUBSTREAMS_INFO);
        out.push(K_NUM_UNPACK_STREAM);
        for f in folders {
            put_number(out, f.sub_sizes.len() as u64);
        }
        out.push(K_SIZE);
        for f in folders {
            for s in &f.sub_sizes[..f.sub_sizes.len().saturating_sub(1)] {
                put_number(out, *s);
            }
        }
        out.push(K_CRC);
        out.push(1);
        for f in folders {
            for c in &f.sub_crcs {
                out.extend_from_slice(&c.to_le_bytes());
            }
        }
        out.push(K_END);
    }
    out.push(K_END);
}

/// 压缩（并加密）一段内存数据，写到 out，返回对应的文件夹描述。头部用它。
fn pack_header<W: Write>(out: &mut W, data: &[u8], cipher: Option<&Cipher>) -> Result<WrittenFolder> {
    let mut options = lzma_rust2::LzmaOptions::with_preset(6);
    options.dict_size = (data.len().next_power_of_two() as u32).clamp(1 << 16, 1 << 24);
    let mut lz = lzma_rust2::LzmaWriter::new_no_header(Vec::new(), &options, false)?;
    lz.write_all(data)?;
    let props_byte = lz.props();
    let compressed = lz.finish()?;
    let mut lzma_props = vec![props_byte];
    lzma_props.extend_from_slice(&options.dict_size.to_le_bytes());
    let mut folder = WrittenFolder {
        coders: vec![(ID_LZMA.to_vec(), lzma_props)],
        unpack_sizes: vec![data.len() as u64],
        packed: compressed.len() as u64,
        sub_sizes: vec![data.len() as u64],
        sub_crcs: vec![crc32fast::hash(data)],
    };
    match cipher {
        None => out.write_all(&compressed)?,
        Some(c) => {
            let mut iv = [0u8; 16];
            crypto::random_bytes(&mut iv)?;
            let mut enc = CbcEncryptWriter::new(Vec::new(), &c.key, iv)?;
            enc.write_all(&compressed)?;
            let sealed = enc.finish()?;
            out.write_all(&sealed)?;
            folder.coders.push((ID_AES.to_vec(), c.props(&iv)));
            folder.unpack_sizes.push(compressed.len() as u64);
            folder.packed = sealed.len() as u64;
        }
    }
    Ok(folder)
}

/// 扩展名（小写），用来排序。
fn extension(name: &str) -> String {
    let base = name.rsplit('/').next().unwrap_or(name);
    match base.rfind('.') {
        Some(i) if i > 0 => base[i + 1..].to_ascii_lowercase(),
        _ => String::new(),
    }
}

/// 把输入项写成一个 7z。输出要能回头改写（起始头最后才填）。
pub fn write_7z<W: Write + Seek>(out: &mut W, items: &[InputItem], opts: &CreateOptions, ctl: &Control) -> Result<()> {
    let password = opts.password.as_deref().filter(|p| !p.is_empty());
    let cipher = password.map(Cipher::new).transpose()?;
    out.write_all(&[0u8; 32])?;

    // 有内容的条目进数据块，其余（目录、空文件）只记在头部
    let has_data = |it: &InputItem| match &it.kind {
        ItemKind::File => it.size > 0,
        ItemKind::Symlink(t) => !t.is_empty(),
        ItemKind::Dir => false,
    };
    let mut data_items: Vec<&InputItem> = items.iter().filter(|it| has_data(it)).collect();
    let empty_items: Vec<&InputItem> = items.iter().filter(|it| !has_data(it)).collect();
    // 可执行文件单独成块（要过过滤器）；其余按扩展名排序，相同类型的文件挨在一起，固实压缩才能互相借力
    let filters: std::collections::HashMap<*const InputItem, Filter> = if opts.level == 0 {
        Default::default()
    } else {
        data_items.iter().map(|it| (*it as *const InputItem, sniff_filter(it))).collect()
    };
    let filter_of = |it: &InputItem| filters.get(&(it as *const InputItem)).copied().unwrap_or(Filter::None);
    data_items.sort_by_cached_key(|it| (filter_of(it), extension(&it.name), it.name.clone()));

    let total: u64 = data_items.iter().map(|it| it.size).sum();
    let plan = plan(opts.level, total, opts.thread_count());
    let mut folders: Vec<WrittenFolder> = Vec::new();
    let mut packed_total = 0u64;
    let mut buf = vec![0u8; 512 * 1024];
    let mut start = 0;
    while start < data_items.len() {
        ctl.check()?;
        // 圈出这一个固实块的文件
        let mut end = start;
        let mut block = 0u64;
        let filter = filter_of(data_items[start]);
        while end < data_items.len()
            && (end == start || (block + data_items[end].size <= plan.solid && filter_of(data_items[end]) == filter))
        {
            block += data_items[end].size;
            end += 1;
        }
        let group = &data_items[start..end];

        let mut iv = [0u8; 16];
        let counting = Counting { inner: &mut *out, count: 0 };
        let tail = match &cipher {
            Some(c) => {
                crypto::random_bytes(&mut iv)?;
                Tail::Aes(Counting { inner: CbcEncryptWriter::new(counting, &c.key, iv)?, count: 0 })
            }
            None => Tail::Plain(counting),
        };
        let mut coders: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
        if filter != Filter::None {
            coders.push((filter.id().to_vec(), Vec::new()));
        }
        let body = if opts.level == 0 {
            coders.push((ID_COPY.to_vec(), Vec::new()));
            Body::Copy(tail)
        } else {
            let mut lz = lzma_rust2::Lzma2Options { lzma_options: plan.options.clone(), chunk_size: None };
            coders.push((ID_LZMA2.to_vec(), vec![lzma2_dict_prop(lz.lzma_options.dict_size)]));
            let workers = plan.workers.min(block.div_ceil(plan.chunk).max(1) as usize);
            if workers > 1 {
                lz.chunk_size = NonZeroU64::new(plan.chunk);
                let mut w = lzma_rust2::Lzma2WriterMt::new(tail, lz, workers as u32)?;
                w.set_cancellation(ctl.cancel_flag())?;
                Body::Multi(w)
            } else {
                Body::Single(lzma_rust2::Lzma2Writer::new(tail, lz))
            }
        };

        let mut body = match filter {
            Filter::None => Front::Plain(body),
            Filter::Arm64 => Front::Bcj(lzma_rust2::filter::bcj::BcjWriter::new_arm64(body, 0)),
            Filter::X86 => Front::Bcj(lzma_rust2::filter::bcj::BcjWriter::new_x86(body, 0)),
        };

        let mut sub_sizes = Vec::with_capacity(group.len());
        let mut sub_crcs = Vec::with_capacity(group.len());
        for it in group {
            ctl.set_current(&it.name);
            let mut hasher = crc32fast::Hasher::new();
            let mut size = 0u64;
            match &it.kind {
                ItemKind::Symlink(target) => {
                    hasher.update(target.as_bytes());
                    body.write_all(target.as_bytes()).map_err(from_io)?;
                    size = target.len() as u64;
                }
                _ => {
                    let mut input = File::open(&it.source)?;
                    loop {
                        ctl.check()?;
                        let n = input.read(&mut buf)?;
                        if n == 0 {
                            break;
                        }
                        hasher.update(&buf[..n]);
                        body.write_all(&buf[..n]).map_err(from_io)?;
                        size += n as u64;
                        ctl.advance(n as u64);
                    }
                }
            }
            sub_sizes.push(size);
            sub_crcs.push(hasher.finalize());
        }
        let tail = body.finish().map_err(from_io)?;
        ctl.check()?;
        let (plain, packed) = tail.finish()?;
        let unpacked: u64 = sub_sizes.iter().sum();
        // 链上每个编码器的输出大小：过滤器和压缩器解出来都是原始大小
        let mut unpack_sizes = vec![unpacked; coders.len()];
        if let Some(c) = &cipher {
            coders.push((ID_AES.to_vec(), c.props(&iv)));
            unpack_sizes.push(plain);
        }
        packed_total += packed;
        folders.push(WrittenFolder { coders, unpack_sizes, packed, sub_sizes, sub_crcs });
        start = end;
    }

    // ---- 头部 ----
    let all: Vec<&InputItem> = data_items.iter().chain(empty_items.iter()).copied().collect();
    let mut header = vec![K_HEADER];
    if !folders.is_empty() {
        header.push(K_MAIN_STREAMS);
        put_streams(&mut header, 0, &folders, None, true);
    }
    header.push(K_FILES_INFO);
    put_number(&mut header, all.len() as u64);
    if !empty_items.is_empty() {
        let mut flags = vec![false; data_items.len()];
        flags.extend(std::iter::repeat_n(true, empty_items.len()));
        let mut body = Vec::new();
        put_bits(&mut body, &flags);
        put_property(&mut header, K_EMPTY_STREAM, &body);
        // 空流里哪些是空文件（其余是目录）
        let files: Vec<bool> = empty_items.iter().map(|it| it.kind != ItemKind::Dir).collect();
        if files.iter().any(|f| *f) {
            let mut body = Vec::new();
            put_bits(&mut body, &files);
            put_property(&mut header, K_EMPTY_FILE, &body);
        }
    }
    let mut names = vec![0u8];
    for it in &all {
        for u in it.name.encode_utf16() {
            names.extend_from_slice(&u.to_le_bytes());
        }
        names.extend_from_slice(&[0, 0]);
    }
    put_property(&mut header, K_NAME, &names);
    let mut times = vec![1u8, 0u8];
    for it in &all {
        let filetime = (it.mtime.max(-11_644_473_600) + 11_644_473_600) as u64 * 10_000_000;
        times.extend_from_slice(&filetime.to_le_bytes());
    }
    put_property(&mut header, K_MTIME, &times);
    let mut attrs = vec![1u8, 0u8];
    for it in &all {
        let (type_bits, default_mode, dos) = match it.kind {
            ItemKind::Dir => (0o040000u32, 0o755u32, 0x10u32),
            ItemKind::Symlink(_) => (0o120000, 0o777, 0x20),
            ItemKind::File => (0o100000, 0o644, 0x20),
        };
        let perm = if it.mode & 0o7777 != 0 { it.mode & 0o7777 } else { default_mode };
        let attr = ((type_bits | perm) << 16) | 0x8000 | dos;
        attrs.extend_from_slice(&attr.to_le_bytes());
    }
    put_property(&mut header, K_WIN_ATTRIBUTES, &attrs);
    header.push(K_END);
    header.push(K_END);

    // 头部压缩后作为又一段包数据写出；要求加密文件名时一并加密
    let header_cipher = if opts.encrypt_names { cipher.as_ref() } else { None };
    let header_crc = crc32fast::hash(&header);
    let header_folder = pack_header(out, &header, header_cipher)?;
    let mut encoded = vec![K_ENCODED_HEADER];
    let header_packed = header_folder.packed;
    put_streams(&mut encoded, packed_total, std::slice::from_ref(&header_folder), Some(&[header_crc]), false);
    out.write_all(&encoded)?;

    // ---- 起始头 ----
    let mut tail = Vec::with_capacity(20);
    tail.extend_from_slice(&(packed_total + header_packed).to_le_bytes());
    tail.extend_from_slice(&(encoded.len() as u64).to_le_bytes());
    tail.extend_from_slice(&crc32fast::hash(&encoded).to_le_bytes());
    let mut start_header = Vec::with_capacity(32);
    start_header.extend_from_slice(&SIGNATURE);
    start_header.extend_from_slice(&[0, 4]);
    start_header.extend_from_slice(&crc32fast::hash(&tail).to_le_bytes());
    start_header.extend_from_slice(&tail);
    let end = out.stream_position()?;
    out.seek(SeekFrom::Start(0))?;
    out.write_all(&start_header)?;
    out.seek(SeekFrom::Start(end))?;
    out.flush()?;
    Ok(())
}
