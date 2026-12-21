//! ZIP 写入：UTF-8 文件名、Deflate、可选 AES-256（WinZip AE-2）、按需 zip64。
//!
//! 小文件在内存里并行压缩后按顺序写出；大文件边读边压，写完再回头补上大小和 CRC。
use crate::crypto::{self, WinZipAesWriter};
use crate::error::{from_io, Result};
use crate::model::*;
use rayon::prelude::*;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};

/// 不超过这个大小的文件整个读进内存并行压缩。
const BUFFERED_LIMIT: u64 = 32 << 20;
/// 一批并行压缩的文件总大小上限。
const BATCH_BYTES: u64 = 256 << 20;
const U32_MAX: u64 = 0xFFFF_FFFF;

/// 中央目录要用到的条目信息。
struct Written {
    name: Vec<u8>,
    flags: u16,
    method: u16,
    dos_time: u16,
    dos_date: u16,
    crc: u32,
    csize: u64,
    usize: u64,
    offset: u64,
    external: u32,
    mtime: i64,
    aes_method: Option<u16>,
}

/// 内存里压好的一个条目。
struct Packed {
    data: Vec<u8>,
    method: u16,
    crc: u32,
    usize: u64,
}

fn deflate_level(level: u32) -> flate2::Compression {
    flate2::Compression::new(level.clamp(1, 9))
}

/// 在内存里压缩（并在需要时加密）一段数据。
fn pack_buffer(raw: &[u8], level: u32, password: Option<&str>) -> io::Result<Packed> {
    let crc = crc32fast::hash(raw);
    let mut method = 0u16;
    let mut data = Vec::new();
    if level > 0 && raw.len() > 16 {
        let mut enc = flate2::write::DeflateEncoder::new(Vec::with_capacity(raw.len() / 2 + 64), deflate_level(level));
        enc.write_all(raw)?;
        let out = enc.finish()?;
        if out.len() < raw.len() {
            data = out;
            method = 8;
        }
    }
    if method == 0 {
        data = raw.to_vec();
    }
    if let Some(pw) = password {
        data = crypto::winzip_encrypt_buffer(pw.as_bytes(), &data)?;
    }
    Ok(Packed { data, method, crc, usize: raw.len() as u64 })
}

/// 扩展时间戳字段（0x5455）：只写修改时间。
fn time_extra(mtime: i64) -> Vec<u8> {
    let mut v = Vec::with_capacity(9);
    v.extend_from_slice(&0x5455u16.to_le_bytes());
    v.extend_from_slice(&5u16.to_le_bytes());
    v.push(1);
    v.extend_from_slice(&(mtime.clamp(0, u32::MAX as i64) as u32).to_le_bytes());
    v
}

/// WinZip AES 扩展字段（0x9901）：AE-2、AES-256、真实压缩方法。
fn aes_extra(method: u16) -> Vec<u8> {
    let mut v = Vec::with_capacity(11);
    v.extend_from_slice(&0x9901u16.to_le_bytes());
    v.extend_from_slice(&7u16.to_le_bytes());
    v.extend_from_slice(&2u16.to_le_bytes());
    v.extend_from_slice(b"AE");
    v.push(3);
    v.extend_from_slice(&method.to_le_bytes());
    v
}

/// 拼一个本地文件头。`zip64` 为真时带 64 位大小字段。
fn local_header(w: &Written, zip64: bool) -> Vec<u8> {
    let mut extra = Vec::new();
    if zip64 {
        extra.extend_from_slice(&0x0001u16.to_le_bytes());
        extra.extend_from_slice(&16u16.to_le_bytes());
        extra.extend_from_slice(&w.usize.to_le_bytes());
        extra.extend_from_slice(&w.csize.to_le_bytes());
    }
    extra.extend_from_slice(&time_extra(w.mtime));
    if let Some(m) = w.aes_method {
        extra.extend_from_slice(&aes_extra(m));
    }
    let mut h = Vec::with_capacity(30 + w.name.len() + extra.len());
    h.extend_from_slice(&super::SIG_LOCAL.to_le_bytes());
    h.extend_from_slice(&version_needed(w, zip64).to_le_bytes());
    h.extend_from_slice(&w.flags.to_le_bytes());
    h.extend_from_slice(&w.method.to_le_bytes());
    h.extend_from_slice(&w.dos_time.to_le_bytes());
    h.extend_from_slice(&w.dos_date.to_le_bytes());
    h.extend_from_slice(&w.crc.to_le_bytes());
    h.extend_from_slice(&(if zip64 { U32_MAX } else { w.csize } as u32).to_le_bytes());
    h.extend_from_slice(&(if zip64 { U32_MAX } else { w.usize } as u32).to_le_bytes());
    h.extend_from_slice(&(w.name.len() as u16).to_le_bytes());
    h.extend_from_slice(&(extra.len() as u16).to_le_bytes());
    h.extend_from_slice(&w.name);
    h.extend_from_slice(&extra);
    h
}

fn version_needed(w: &Written, zip64: bool) -> u16 {
    if w.aes_method.is_some() {
        51
    } else if zip64 {
        45
    } else {
        20
    }
}

/// 把输入项写成一个 zip。输出要能回头改写（大文件的大小和 CRC 是事后补的）。
pub fn write_zip<W: Write + Seek>(out: &mut W, items: &[InputItem], opts: &CreateOptions, ctl: &Control) -> Result<()> {
    let password = opts.password.as_deref().filter(|p| !p.is_empty());
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(opts.thread_count())
        .build()
        .map_err(|e| crate::Error::Other(format!("建线程池失败：{e}")))?;
    let mut written: Vec<Written> = Vec::with_capacity(items.len());
    let mut pos = out.stream_position()?;
    let mut i = 0;
    while i < items.len() {
        ctl.check()?;
        let item = &items[i];
        if item.kind == ItemKind::File && item.size > BUFFERED_LIMIT {
            ctl.set_current(&item.name);
            written.push(write_streamed(out, &mut pos, item, opts.level, password, ctl, &pool)?);
            i += 1;
            continue;
        }
        // 攒一批小条目并行压缩
        let mut end = i;
        let mut bytes = 0u64;
        while end < items.len() && end - i < 2048 {
            let it = &items[end];
            if it.kind == ItemKind::File && it.size > BUFFERED_LIMIT {
                break;
            }
            if end > i && bytes + it.size > BATCH_BYTES {
                break;
            }
            bytes += it.size;
            end += 1;
        }
        let batch = &items[i..end];
        ctl.set_current(&batch[0].name);
        let level = opts.level;
        let packed: Vec<io::Result<Option<Packed>>> = pool.install(|| {
            batch
                .par_iter()
                .map(|it| {
                    ctl.check_io()?;
                    let r = match &it.kind {
                        ItemKind::Dir => Ok(None),
                        ItemKind::Symlink(target) => pack_buffer(target.as_bytes(), 0, password).map(Some),
                        ItemKind::File => {
                            let mut raw = Vec::with_capacity(it.size as usize);
                            File::open(&it.source)?.read_to_end(&mut raw)?;
                            pack_buffer(&raw, level, password).map(Some)
                        }
                    };
                    ctl.advance(it.size);
                    r
                })
                .collect()
        });
        for (it, p) in batch.iter().zip(packed) {
            let p = p.map_err(from_io)?;
            let mut w = base_record(it, pos);
            let mut body: &[u8] = &[];
            if let Some(p) = &p {
                w.csize = p.data.len() as u64;
                w.usize = p.usize;
                if password.is_some() {
                    w.flags |= 1;
                    w.method = 99;
                    w.aes_method = Some(p.method);
                    w.crc = 0;
                } else {
                    w.method = p.method;
                    w.crc = p.crc;
                }
                body = &p.data;
            }
            let zip64 = w.csize >= U32_MAX || w.usize >= U32_MAX;
            let head = local_header(&w, zip64);
            out.write_all(&head)?;
            out.write_all(body)?;
            pos += head.len() as u64 + body.len() as u64;
            written.push(w);
        }
        i = end;
    }
    write_central(out, pos, &written)?;
    out.flush()?;
    Ok(())
}

/// 条目的公共字段：名字、时间、权限。
fn base_record(item: &InputItem, offset: u64) -> Written {
    let mut name = item.name.clone().into_bytes();
    let (dos_date, dos_time) = unix_to_dos(item.mtime);
    let (type_bits, default_mode, dos_attr) = match item.kind {
        ItemKind::Dir => {
            name.push(b'/');
            (0o040000, 0o755, 0x10)
        }
        ItemKind::Symlink(_) => (0o120000, 0o777, 0),
        ItemKind::File => (0o100000, 0o644, 0),
    };
    let perm = if item.mode & 0o7777 != 0 { item.mode & 0o7777 } else { default_mode };
    Written {
        name,
        flags: 0x800,
        method: 0,
        dos_time,
        dos_date,
        crc: 0,
        csize: 0,
        usize: 0,
        offset,
        external: ((type_bits | perm) << 16) | dos_attr,
        mtime: item.mtime,
        aes_method: None,
    }
}

/// 一边数字节一边转发的写入器，用来知道压缩后写了多少。
struct Counting<'a, W: Write> {
    inner: &'a mut W,
    count: u64,
}
impl<W: Write> Write for Counting<'_, W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.count += n as u64;
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// 压缩层后面接的是明文输出还是 AES 加密输出。
enum Tail<T: Write> {
    Plain(T),
    Aes(WinZipAesWriter<T>),
}
impl<T: Write> Write for Tail<T> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Tail::Plain(w) => w.write(buf),
            Tail::Aes(w) => w.write(buf),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        match self {
            Tail::Plain(w) => w.flush(),
            Tail::Aes(w) => w.flush(),
        }
    }
}

/// 大文件切成这么大的片并行压缩。
const PIECE: usize = 1 << 20;

/// 把一片数据压成 deflate 片段。不是最后一片时以「同步刷新」收尾：输出停在字节边界上、不带结束标记，
/// 所以各片可以各自独立地压，再按顺序直接拼成一条合法的 deflate 流（pigz 用的就是这个办法）。
fn deflate_piece(data: &[u8], level: u32, last: bool) -> io::Result<Vec<u8>> {
    let mut c = flate2::Compress::new(deflate_level(level), false);
    let mut out: Vec<u8> = Vec::with_capacity(data.len() / 2 + 1024);
    let flush = if last { flate2::FlushCompress::Finish } else { flate2::FlushCompress::Sync };
    loop {
        if out.capacity() - out.len() < 4096 {
            out.reserve(64 * 1024);
        }
        let consumed = c.total_in() as usize;
        let status = c.compress_vec(&data[consumed..], &mut out, flush).map_err(io::Error::other)?;
        let all_in = c.total_in() as usize == data.len();
        match status {
            flate2::Status::StreamEnd => break,
            // 刷新完成的标志：输入吃完了，而输出缓冲区还有剩余
            _ if !last && all_in && out.len() < out.capacity() => break,
            _ => {}
        }
    }
    Ok(out)
}

/// 大文件：先写占位的文件头，边读边压边写，最后回头把大小和 CRC 补上。
fn write_streamed<W: Write + Seek>(
    out: &mut W,
    pos: &mut u64,
    item: &InputItem,
    level: u32,
    password: Option<&str>,
    ctl: &Control,
    pool: &rayon::ThreadPool,
) -> Result<Written> {
    let mut w = base_record(item, *pos);
    let real_method: u16 = if level == 0 { 0 } else { 8 };
    if password.is_some() {
        w.flags |= 1;
        w.method = 99;
        w.aes_method = Some(real_method);
    } else {
        w.method = real_method;
    }
    // 压缩前不知道最终大小，接近 4 GB 的一律按 zip64 写，文件头长度前后才一致
    let zip64 = item.size >= U32_MAX - (64 << 20);
    let head_len = local_header(&w, zip64).len() as u64;
    out.write_all(&local_header(&w, zip64))?;

    let mut counting = Counting { inner: out, count: 0 };
    let mut hasher = crc32fast::Hasher::new();
    let mut total = 0u64;
    let mut input = File::open(&item.source)?;
    {
        // 数据流向：文件 →（分片并行 Deflate）→（AES）→ 输出
        let mut tail = match password {
            Some(pw) => {
                let mut salt = [0u8; 16];
                crypto::random_bytes(&mut salt)?;
                let keys = crypto::winzip_keys(pw.as_bytes(), &salt, 3)?;
                counting.write_all(&salt)?;
                counting.write_all(&keys.verifier)?;
                Tail::Aes(WinZipAesWriter::new(&mut counting, keys))
            }
            None => Tail::Plain(&mut counting),
        };
        let batch = pool.current_num_threads().max(1) * 2;
        let mut ended = false;
        while !ended {
            ctl.check()?;
            // 读满一批分片；读到文件末尾时最后一片可能不满，也可能一片都没有
            let mut pieces: Vec<Vec<u8>> = Vec::with_capacity(batch);
            while pieces.len() < batch && !ended {
                let mut piece = vec![0u8; PIECE];
                let mut filled = 0;
                while filled < PIECE {
                    let n = input.read(&mut piece[filled..])?;
                    if n == 0 {
                        ended = true;
                        break;
                    }
                    filled += n;
                }
                piece.truncate(filled);
                if filled > 0 || (ended && pieces.is_empty() && real_method == 8) {
                    pieces.push(piece);
                }
            }
            for piece in &pieces {
                hasher.update(piece);
                total += piece.len() as u64;
            }
            if real_method == 8 {
                let last = pieces.len().saturating_sub(1);
                let packed: Vec<io::Result<Vec<u8>>> = pool.install(|| {
                    pieces.par_iter().enumerate().map(|(i, piece)| deflate_piece(piece, level, ended && i == last)).collect()
                });
                for p in packed {
                    tail.write_all(&p?)?;
                }
            } else {
                for piece in &pieces {
                    tail.write_all(piece)?;
                }
            }
            ctl.advance(pieces.iter().map(|p| p.len() as u64).sum());
        }
        if let Tail::Aes(a) = tail {
            a.finish()?;
        }
    }
    w.csize = counting.count;
    w.usize = total;
    w.crc = if password.is_some() { 0 } else { hasher.finalize() };
    if !zip64 && (w.csize >= U32_MAX || w.usize >= U32_MAX) {
        return Err(crate::Error::Other(format!("{}：文件在压缩过程中变大，超出了预留的头部", item.name)));
    }
    let end = *pos + head_len + w.csize;
    out.seek(SeekFrom::Start(*pos))?;
    out.write_all(&local_header(&w, zip64))?;
    out.seek(SeekFrom::Start(end))?;
    *pos = end;
    Ok(w)
}

/// 写中央目录和结尾记录（条目太多或偏移太大时加 zip64 记录）。
fn write_central<W: Write>(out: &mut W, cd_offset: u64, written: &[Written]) -> Result<()> {
    let mut cd = Vec::new();
    for w in written {
        let mut extra = Vec::new();
        let big = w.usize >= U32_MAX || w.csize >= U32_MAX || w.offset >= U32_MAX;
        if big {
            let mut body = Vec::new();
            if w.usize >= U32_MAX {
                body.extend_from_slice(&w.usize.to_le_bytes());
            }
            if w.csize >= U32_MAX {
                body.extend_from_slice(&w.csize.to_le_bytes());
            }
            if w.offset >= U32_MAX {
                body.extend_from_slice(&w.offset.to_le_bytes());
            }
            extra.extend_from_slice(&0x0001u16.to_le_bytes());
            extra.extend_from_slice(&(body.len() as u16).to_le_bytes());
            extra.extend_from_slice(&body);
        }
        extra.extend_from_slice(&time_extra(w.mtime));
        if let Some(m) = w.aes_method {
            extra.extend_from_slice(&aes_extra(m));
        }
        cd.extend_from_slice(&super::SIG_CENTRAL.to_le_bytes());
        cd.extend_from_slice(&((3u16 << 8) | 63).to_le_bytes());
        cd.extend_from_slice(&version_needed(w, big).to_le_bytes());
        cd.extend_from_slice(&w.flags.to_le_bytes());
        cd.extend_from_slice(&w.method.to_le_bytes());
        cd.extend_from_slice(&w.dos_time.to_le_bytes());
        cd.extend_from_slice(&w.dos_date.to_le_bytes());
        cd.extend_from_slice(&w.crc.to_le_bytes());
        cd.extend_from_slice(&(w.csize.min(U32_MAX) as u32).to_le_bytes());
        cd.extend_from_slice(&(w.usize.min(U32_MAX) as u32).to_le_bytes());
        cd.extend_from_slice(&(w.name.len() as u16).to_le_bytes());
        cd.extend_from_slice(&(extra.len() as u16).to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&w.external.to_le_bytes());
        cd.extend_from_slice(&(w.offset.min(U32_MAX) as u32).to_le_bytes());
        cd.extend_from_slice(&w.name);
        cd.extend_from_slice(&extra);
    }
    out.write_all(&cd)?;
    let count = written.len() as u64;
    let cd_size = cd.len() as u64;
    if count >= 0xFFFF || cd_size >= U32_MAX || cd_offset >= U32_MAX {
        let mut z = Vec::with_capacity(76);
        z.extend_from_slice(&super::SIG_EOCD64.to_le_bytes());
        z.extend_from_slice(&44u64.to_le_bytes());
        z.extend_from_slice(&((3u16 << 8) | 63).to_le_bytes());
        z.extend_from_slice(&45u16.to_le_bytes());
        z.extend_from_slice(&0u32.to_le_bytes());
        z.extend_from_slice(&0u32.to_le_bytes());
        z.extend_from_slice(&count.to_le_bytes());
        z.extend_from_slice(&count.to_le_bytes());
        z.extend_from_slice(&cd_size.to_le_bytes());
        z.extend_from_slice(&cd_offset.to_le_bytes());
        z.extend_from_slice(&super::SIG_EOCD64_LOCATOR.to_le_bytes());
        z.extend_from_slice(&0u32.to_le_bytes());
        z.extend_from_slice(&(cd_offset + cd_size).to_le_bytes());
        z.extend_from_slice(&1u32.to_le_bytes());
        out.write_all(&z)?;
    }
    let mut e = Vec::with_capacity(22);
    e.extend_from_slice(&super::SIG_EOCD.to_le_bytes());
    e.extend_from_slice(&0u16.to_le_bytes());
    e.extend_from_slice(&0u16.to_le_bytes());
    e.extend_from_slice(&(count.min(0xFFFF) as u16).to_le_bytes());
    e.extend_from_slice(&(count.min(0xFFFF) as u16).to_le_bytes());
    e.extend_from_slice(&(cd_size.min(U32_MAX) as u32).to_le_bytes());
    e.extend_from_slice(&(cd_offset.min(U32_MAX) as u32).to_le_bytes());
    e.extend_from_slice(&0u16.to_le_bytes());
    out.write_all(&e)?;
    Ok(())
}
