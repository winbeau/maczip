//! 7z 读取。头部结构按 7-Zip 自带的格式说明（7zFormat.txt）实现。
//!
//! 一个 7z 包由若干「文件夹」（一段连续压缩的数据块）组成，每个文件夹里是一个编码器图：
//! 最常见的是单个 LZMA2，也可能是「x86 过滤器 + LZMA」、带四路输入的 BCJ2，或者外面再套一层 AES。
//! 这里按图递归地把解码器接起来，所以任何合法的组合都能解。
pub mod writer;

use crate::crypto::{self, CbcDecryptReader};
use crate::error::{from_io, Error, Result};
use crate::model::*;
use crate::source::{Slice, Source};
use crate::zip::Bytes;
use std::collections::HashMap;
use std::io::{BufReader, Read, Seek, SeekFrom};

pub(crate) const SIGNATURE: [u8; 6] = [b'7', b'z', 0xBC, 0xAF, 0x27, 0x1C];

// 头部里的属性编号
pub(crate) const K_END: u8 = 0x00;
pub(crate) const K_HEADER: u8 = 0x01;
const K_ARCHIVE_PROPERTIES: u8 = 0x02;
const K_ADDITIONAL_STREAMS: u8 = 0x03;
pub(crate) const K_MAIN_STREAMS: u8 = 0x04;
pub(crate) const K_FILES_INFO: u8 = 0x05;
pub(crate) const K_PACK_INFO: u8 = 0x06;
pub(crate) const K_UNPACK_INFO: u8 = 0x07;
pub(crate) const K_SUBSTREAMS_INFO: u8 = 0x08;
pub(crate) const K_SIZE: u8 = 0x09;
pub(crate) const K_CRC: u8 = 0x0A;
pub(crate) const K_FOLDER: u8 = 0x0B;
pub(crate) const K_CODERS_UNPACK_SIZE: u8 = 0x0C;
pub(crate) const K_NUM_UNPACK_STREAM: u8 = 0x0D;
pub(crate) const K_EMPTY_STREAM: u8 = 0x0E;
pub(crate) const K_EMPTY_FILE: u8 = 0x0F;
const K_ANTI: u8 = 0x10;
pub(crate) const K_NAME: u8 = 0x11;
pub(crate) const K_MTIME: u8 = 0x14;
pub(crate) const K_WIN_ATTRIBUTES: u8 = 0x15;
pub(crate) const K_ENCODED_HEADER: u8 = 0x17;

// 编码器编号
pub(crate) const ID_COPY: &[u8] = &[0x00];
pub(crate) const ID_LZMA: &[u8] = &[0x03, 0x01, 0x01];
pub(crate) const ID_LZMA2: &[u8] = &[0x21];
pub(crate) const ID_AES: &[u8] = &[0x06, 0xF1, 0x07, 0x01];

/// 防止坏数据让我们申请离谱的内存。
const MAX_ITEMS: u64 = 16_000_000;
const MAX_HEADER: u64 = 1 << 30;

pub fn sniff(head: &[u8]) -> bool {
    head.starts_with(&SIGNATURE)
}

/// 7z 的变长整数：首字节开头连续的 1 的个数表示后面还有几个字节。
fn number(b: &mut Bytes) -> Result<u64> {
    let first = b.u8()?;
    let mut mask = 0x80u8;
    let mut value = 0u64;
    for i in 0..8 {
        if first & mask == 0 {
            let high = (first & (mask - 1)) as u64;
            return Ok(value | (high << (8 * i)));
        }
        value |= (b.u8()? as u64) << (8 * i);
        mask >>= 1;
    }
    Ok(value)
}

fn count(b: &mut Bytes) -> Result<usize> {
    let n = number(b)?;
    if n > MAX_ITEMS {
        return Err(Error::corrupt("7z 头里的数量不合理"));
    }
    Ok(n as usize)
}

/// 位图：每个条目一位，高位在前。
fn bits(b: &mut Bytes, n: usize) -> Result<Vec<bool>> {
    let raw = b.take(n.div_ceil(8))?;
    Ok((0..n).map(|i| raw[i / 8] & (0x80 >> (i % 8)) != 0).collect())
}

/// 「是否全部有定义」字节 + 可选位图。
fn defined_bits(b: &mut Bytes, n: usize) -> Result<Vec<bool>> {
    if b.u8()? != 0 {
        Ok(vec![true; n])
    } else {
        bits(b, n)
    }
}

fn digests(b: &mut Bytes, n: usize) -> Result<Vec<Option<u32>>> {
    let defined = defined_bits(b, n)?;
    defined.into_iter().map(|d| if d { b.u32().map(Some) } else { Ok(None) }).collect()
}

#[derive(Debug, Clone)]
struct Coder {
    id: Vec<u8>,
    num_in: usize,
    props: Vec<u8>,
}

#[derive(Debug, Clone, Default)]
struct Folder {
    coders: Vec<Coder>,
    /// (输入流编号, 输出流编号)：某个编码器的输入接在另一个的输出上
    bind_pairs: Vec<(usize, usize)>,
    /// 直接来自包数据的输入流编号
    packed: Vec<usize>,
    unpack_sizes: Vec<u64>,
    crc: Option<u32>,
    /// 这个文件夹的第一个包数据流在全局表里的下标
    first_pack: usize,
    /// 文件夹里各个文件的大小和 CRC
    sub_sizes: Vec<u64>,
    sub_crcs: Vec<Option<u32>>,
}

impl Folder {
    /// 最终输出（没有被别的编码器接走的那个输出流）。
    fn main_out(&self) -> Result<usize> {
        (0..self.coders.len())
            .find(|o| !self.bind_pairs.iter().any(|bp| bp.1 == *o))
            .ok_or_else(|| Error::corrupt("7z 文件夹没有最终输出"))
    }
    fn unpack_size(&self) -> Result<u64> {
        Ok(self.unpack_sizes[self.main_out()?])
    }
    fn has_aes(&self) -> bool {
        self.coders.iter().any(|c| c.id == ID_AES)
    }
}

#[derive(Debug, Default)]
struct Streams {
    pack_pos: u64,
    pack_sizes: Vec<u64>,
    folders: Vec<Folder>,
}

fn read_folder(b: &mut Bytes) -> Result<Folder> {
    let num_coders = count(b)?;
    if num_coders == 0 || num_coders > 32 {
        return Err(Error::corrupt("7z 编码器数量不合理"));
    }
    let mut f = Folder::default();
    let mut total_in = 0;
    for _ in 0..num_coders {
        let flags = b.u8()?;
        let id = b.take((flags & 0x0F) as usize)?.to_vec();
        let (mut num_in, mut num_out) = (1, 1);
        if flags & 0x10 != 0 {
            num_in = count(b)?;
            num_out = count(b)?;
        }
        if num_out != 1 || num_in == 0 || num_in > 8 {
            return Err(Error::unsupported("7z 里有多输出的编码器"));
        }
        let props = if flags & 0x20 != 0 {
            let n = count(b)?;
            b.take(n)?.to_vec()
        } else {
            Vec::new()
        };
        total_in += num_in;
        f.coders.push(Coder { id, num_in, props });
    }
    for _ in 0..num_coders - 1 {
        let i = count(b)?;
        let o = count(b)?;
        if i >= total_in || o >= num_coders {
            return Err(Error::corrupt("7z 编码器连接关系越界"));
        }
        f.bind_pairs.push((i, o));
    }
    let num_packed = total_in - (num_coders - 1);
    if num_packed == 1 {
        let free = (0..total_in).find(|i| !f.bind_pairs.iter().any(|bp| bp.0 == *i));
        f.packed.push(free.ok_or_else(|| Error::corrupt("7z 文件夹没有输入"))?);
    } else {
        for _ in 0..num_packed {
            let i = count(b)?;
            if i >= total_in {
                return Err(Error::corrupt("7z 包数据流编号越界"));
            }
            f.packed.push(i);
        }
    }
    Ok(f)
}

fn read_streams(b: &mut Bytes) -> Result<Streams> {
    let mut s = Streams::default();
    let mut sub_counts: Option<Vec<usize>> = None;
    loop {
        match b.u8()? {
            K_END => break,
            K_PACK_INFO => {
                s.pack_pos = number(b)?;
                let n = count(b)?;
                loop {
                    match b.u8()? {
                        K_END => break,
                        K_SIZE => {
                            s.pack_sizes = (0..n).map(|_| number(b)).collect::<Result<_>>()?;
                        }
                        K_CRC => {
                            digests(b, n)?;
                        }
                        _ => return Err(Error::corrupt("7z 包信息里有未知字段")),
                    }
                }
                if s.pack_sizes.len() != n {
                    return Err(Error::corrupt("7z 包信息不完整"));
                }
            }
            K_UNPACK_INFO => {
                if b.u8()? != K_FOLDER {
                    return Err(Error::corrupt("7z 解包信息格式不对"));
                }
                let n = count(b)?;
                if b.u8()? != 0 {
                    return Err(Error::unsupported("7z 外置的文件夹信息"));
                }
                let mut first_pack = 0;
                for _ in 0..n {
                    let mut f = read_folder(b)?;
                    f.first_pack = first_pack;
                    first_pack += f.packed.len();
                    s.folders.push(f);
                }
                loop {
                    match b.u8()? {
                        K_END => break,
                        K_CODERS_UNPACK_SIZE => {
                            for f in s.folders.iter_mut() {
                                f.unpack_sizes = (0..f.coders.len()).map(|_| number(b)).collect::<Result<_>>()?;
                            }
                        }
                        K_CRC => {
                            let d = digests(b, n)?;
                            for (f, crc) in s.folders.iter_mut().zip(d) {
                                f.crc = crc;
                            }
                        }
                        _ => return Err(Error::corrupt("7z 解包信息里有未知字段")),
                    }
                }
                if s.folders.iter().any(|f| f.unpack_sizes.len() != f.coders.len()) {
                    return Err(Error::corrupt("7z 缺少解包大小"));
                }
            }
            K_SUBSTREAMS_INFO => {
                let mut counts = vec![1usize; s.folders.len()];
                let mut next = b.u8()?;
                if next == K_NUM_UNPACK_STREAM {
                    for c in counts.iter_mut() {
                        *c = count(b)?;
                    }
                    next = b.u8()?;
                }
                for (f, &c) in s.folders.iter_mut().zip(&counts) {
                    f.sub_sizes = vec![0; c];
                }
                if next == K_SIZE {
                    for f in s.folders.iter_mut() {
                        let c = f.sub_sizes.len();
                        if c == 0 {
                            continue;
                        }
                        let mut sum = 0u64;
                        for i in 0..c - 1 {
                            let v = number(b)?;
                            f.sub_sizes[i] = v;
                            sum = sum.saturating_add(v);
                        }
                        // 最后一个的大小不存，用总大小减出来
                        f.sub_sizes[c - 1] = f.unpack_size()?.checked_sub(sum).ok_or_else(|| Error::corrupt("7z 文件大小之和超出数据块"))?;
                    }
                    next = b.u8()?;
                } else {
                    for f in s.folders.iter_mut() {
                        if f.sub_sizes.len() == 1 {
                            f.sub_sizes[0] = f.unpack_size()?;
                        } else if f.sub_sizes.len() > 1 {
                            return Err(Error::corrupt("7z 缺少文件大小"));
                        }
                    }
                }
                for f in s.folders.iter_mut() {
                    f.sub_crcs = vec![None; f.sub_sizes.len()];
                    if f.sub_sizes.len() == 1 {
                        f.sub_crcs[0] = f.crc;
                    }
                }
                loop {
                    match next {
                        K_END => break,
                        K_CRC => {
                            // 只有「还不知道 CRC」的流才在这里列出
                            let unknown: usize = s.folders.iter().map(|f| if f.sub_sizes.len() == 1 && f.crc.is_some() { 0 } else { f.sub_sizes.len() }).sum();
                            let mut d = digests(b, unknown)?.into_iter();
                            for f in s.folders.iter_mut() {
                                if f.sub_sizes.len() == 1 && f.crc.is_some() {
                                    continue;
                                }
                                for c in f.sub_crcs.iter_mut() {
                                    *c = d.next().flatten();
                                }
                            }
                        }
                        _ => return Err(Error::corrupt("7z 子流信息里有未知字段")),
                    }
                    next = b.u8()?;
                }
                sub_counts = Some(counts);
            }
            _ => return Err(Error::corrupt("7z 流信息里有未知字段")),
        }
    }
    if sub_counts.is_none() {
        // 没有子流信息：每个文件夹就是一个文件
        for f in s.folders.iter_mut() {
            f.sub_sizes = vec![f.unpack_size()?];
            f.sub_crcs = vec![f.crc];
        }
    }
    Ok(s)
}

/// LZMA2 的字典大小字节。
fn lzma2_dict(prop: u8) -> Result<u32> {
    match prop {
        40 => Ok(0xFFFF_FFFF),
        p if p < 40 => Ok((2 | (p as u32 & 1)) << (p / 2 + 11)),
        _ => Err(Error::corrupt("LZMA2 字典大小不对")),
    }
}

/// 顺着 LZMA2 的块头量出第一个独立段解压后有多大。只有一段、或者段超过 limit 时返回 None。
/// 块头格式见 xz 的格式说明：控制字节为 1 或不小于 0xE0 表示这一块重置字典，也就是新一段的开头。
fn lzma2_first_unit(r: &mut dyn Read, limit: u64) -> Option<u64> {
    let mut unpacked = 0u64;
    let mut started = false;
    let mut skip = [0u8; 65536];
    loop {
        let mut control = [0u8; 1];
        r.read_exact(&mut control).ok()?;
        let c = control[0];
        if c == 0 {
            return None;
        }
        if (c == 1 || c >= 0xE0) && started {
            return Some(unpacked);
        }
        started = true;
        let (unpack, data) = if c >= 0x80 {
            let mut h = [0u8; 5];
            let n = if c >= 0xC0 { 5 } else { 4 };
            r.read_exact(&mut h[..n]).ok()?;
            let unpack = (((c & 0x1F) as u64) << 16) + u16::from_be_bytes([h[0], h[1]]) as u64 + 1;
            (unpack, u16::from_be_bytes([h[2], h[3]]) as usize + 1)
        } else if c <= 2 {
            let mut h = [0u8; 2];
            r.read_exact(&mut h).ok()?;
            let n = u16::from_be_bytes(h) as usize + 1;
            (n as u64, n)
        } else {
            return None;
        };
        unpacked += unpack;
        if unpacked > limit {
            return None;
        }
        r.read_exact(&mut skip[..data]).ok()?;
    }
}

/// 解码时需要的外部条件。
struct Decoding<'a> {
    source: &'a Source,
    pack_base: u64,
    pack_sizes: &'a [u64],
    password: Option<&'a str>,
    keys: &'a mut HashMap<(Vec<u8>, u8), [u8; 32]>,
}

impl Decoding<'_> {
    fn pack_offset(&self, index: usize) -> u64 {
        self.pack_base + self.pack_sizes[..index].iter().sum::<u64>()
    }

    /// 接出某个输入流：要么是另一个编码器的输出，要么是包数据里的一段。
    fn input(&mut self, f: &Folder, idx: usize, depth: usize) -> Result<Box<dyn Read>> {
        if let Some(bp) = f.bind_pairs.iter().find(|bp| bp.0 == idx) {
            return self.build(f, bp.1, depth + 1);
        }
        let k = f.packed.iter().position(|p| *p == idx).ok_or_else(|| Error::corrupt("7z 输入流没有来源"))?;
        let pack = f.first_pack + k;
        if pack >= self.pack_sizes.len() {
            return Err(Error::corrupt("7z 包数据流越界"));
        }
        let (start, len) = (self.pack_offset(pack), self.pack_sizes[pack]);
        if start + len > self.source.total {
            return Err(Error::corrupt("7z 数据超出文件范围（可能缺少分卷）"));
        }
        Ok(Box::new(BufReader::with_capacity(256 * 1024, Slice::new(self.source.reader(), start, len))))
    }

    /// 接出文件夹里某个输出流的解码器（递归处理它的输入）。
    fn build(&mut self, f: &Folder, out: usize, depth: usize) -> Result<Box<dyn Read>> {
        if depth > 32 {
            return Err(Error::corrupt("7z 编码器连接成环"));
        }
        let coder = &f.coders[out];
        let in_base: usize = f.coders[..out].iter().map(|c| c.num_in).sum();
        let mut inputs: Vec<Box<dyn Read>> = Vec::with_capacity(coder.num_in);
        for j in 0..coder.num_in {
            inputs.push(self.input(f, in_base + j, depth)?);
        }
        let size = f.unpack_sizes[out];
        let p = &coder.props;
        let single = |inputs: &mut Vec<Box<dyn Read>>| -> Result<Box<dyn Read>> {
            if inputs.len() != 1 {
                return Err(Error::corrupt("7z 编码器的输入数量不对"));
            }
            Ok(inputs.pop().unwrap())
        };
        let bad = |what: &str| Error::Corrupt(format!("7z 的 {what} 参数不对"));
        let reader: Box<dyn Read> = match coder.id.as_slice() {
            [0x00] => single(&mut inputs)?,
            [0x21] => {
                let dict = lzma2_dict(*p.first().ok_or_else(|| bad("LZMA2"))?)?;
                let input = single(&mut inputs)?;
                // 多线程压出来的 LZMA2 由若干互不依赖的段组成，可以并行解。
                // 并行解码器会把整段读进内存，所以先量一下段有多大，太大或只有一段就老实单线程解。
                let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
                let mut workers = 1;
                if threads > 1 && size >= 8 << 20 {
                    let mut probe = self.input(f, in_base, depth)?;
                    if let Some(unit) = lzma2_first_unit(&mut *probe, 256 << 20) {
                        let per_worker = unit * 2 + dict as u64;
                        workers = threads.min((writer::physical_memory() / 4 / per_worker.max(1)) as usize);
                    }
                }
                if workers > 1 {
                    Box::new(lzma_rust2::Lzma2ReaderMt::new(input, dict, None, workers as u32))
                } else {
                    Box::new(lzma_rust2::Lzma2Reader::new(input, dict, None))
                }
            }
            [0x03, 0x01, 0x01] => {
                if p.len() < 5 {
                    return Err(bad("LZMA"));
                }
                let dict = u32::from_le_bytes([p[1], p[2], p[3], p[4]]);
                Box::new(lzma_rust2::LzmaReader::new_with_props(single(&mut inputs)?, size, p[0], dict, None).map_err(from_io)?)
            }
            [0x03] => {
                let distance = *p.first().ok_or_else(|| bad("Delta"))? as usize + 1;
                Box::new(lzma_rust2::filter::delta::DeltaReader::new(single(&mut inputs)?, distance))
            }
            [0x04] | [0x03, 0x03, 0x01, 0x03] => Box::new(lzma_rust2::filter::bcj::BcjReader::new_x86(single(&mut inputs)?, 0)),
            [0x05] | [0x03, 0x03, 0x02, 0x05] => Box::new(lzma_rust2::filter::bcj::BcjReader::new_ppc(single(&mut inputs)?, 0)),
            [0x06] | [0x03, 0x03, 0x04, 0x01] => Box::new(lzma_rust2::filter::bcj::BcjReader::new_ia64(single(&mut inputs)?, 0)),
            [0x07] | [0x03, 0x03, 0x05, 0x01] => Box::new(lzma_rust2::filter::bcj::BcjReader::new_arm(single(&mut inputs)?, 0)),
            [0x08] | [0x03, 0x03, 0x07, 0x01] => Box::new(lzma_rust2::filter::bcj::BcjReader::new_arm_thumb(single(&mut inputs)?, 0)),
            [0x09] | [0x03, 0x03, 0x08, 0x05] => Box::new(lzma_rust2::filter::bcj::BcjReader::new_sparc(single(&mut inputs)?, 0)),
            [0x0A] => Box::new(lzma_rust2::filter::bcj::BcjReader::new_arm64(single(&mut inputs)?, 0)),
            [0x0B] => Box::new(lzma_rust2::filter::bcj::BcjReader::new_riscv(single(&mut inputs)?, 0)),
            [0x03, 0x03, 0x01, 0x1B] => {
                if inputs.len() != 4 {
                    return Err(Error::corrupt("BCJ2 需要 4 路输入"));
                }
                Box::new(lzma_rust2::filter::bcj2::Bcj2Reader::new(inputs, size))
            }
            [0x03, 0x04, 0x01] => {
                if p.len() < 5 {
                    return Err(bad("PPMd"));
                }
                let mem = u32::from_le_bytes([p[1], p[2], p[3], p[4]]);
                Box::new(ppmd_rust::Ppmd7Decoder::new(single(&mut inputs)?, p[0] as u32, mem).map_err(|_| bad("PPMd"))?)
            }
            [0x04, 0x01, 0x08] => Box::new(flate2::read::DeflateDecoder::new(single(&mut inputs)?)),
            [0x04, 0x01, 0x09] => Box::new(deflate64::Deflate64Decoder::new(single(&mut inputs)?)),
            [0x04, 0x02, 0x02] => Box::new(bzip2::read::BzDecoder::new(single(&mut inputs)?)),
            [0x04, 0xF7, 0x11, 0x01] => Box::new(zstd::stream::read::Decoder::new(single(&mut inputs)?)?),
            [0x06, 0xF1, 0x07, 0x01] => {
                let password = self.password.ok_or(Error::PasswordRequired)?;
                let b0 = *p.first().ok_or_else(|| bad("AES"))?;
                let power = b0 & 0x3F;
                let (mut salt, mut iv) = (Vec::new(), [0u8; 16]);
                if b0 & 0xC0 != 0 {
                    let b1 = *p.get(1).ok_or_else(|| bad("AES"))?;
                    let salt_len = ((b0 >> 7) & 1) as usize + (b1 >> 4) as usize;
                    let iv_len = ((b0 >> 6) & 1) as usize + (b1 & 0x0F) as usize;
                    if p.len() < 2 + salt_len + iv_len || iv_len > 16 {
                        return Err(bad("AES"));
                    }
                    salt = p[2..2 + salt_len].to_vec();
                    iv[..iv_len].copy_from_slice(&p[2 + salt_len..2 + salt_len + iv_len]);
                }
                if power > 24 && power != 0x3F {
                    return Err(Error::unsupported("7z 密钥迭代次数过大"));
                }
                let key = *self.keys.entry((salt.clone(), power)).or_insert_with(|| crypto::sevenz_key(password, &salt, power));
                Box::new(CbcDecryptReader::new(single(&mut inputs)?, &key, iv)?)
            }
            other => {
                let hex: String = other.iter().map(|b| format!("{b:02X}")).collect();
                return Err(Error::Unsupported(format!("7z 压缩方法 {hex}")));
            }
        };
        Ok(Box::new(reader.take(size)))
    }
}

/// 压缩方法的显示名。
fn method_label(f: &Folder) -> String {
    let mut names: Vec<&str> = f
        .coders
        .iter()
        .map(|c| match c.id.as_slice() {
            [0x00] => "Copy",
            [0x21] => "LZMA2",
            [0x03, 0x01, 0x01] => "LZMA",
            [0x03] => "Delta",
            [0x03, 0x03, 0x01, 0x1B] => "BCJ2",
            [0x04] | [0x05] | [0x06] | [0x07] | [0x08] | [0x09] | [0x0A] | [0x0B] | [0x03, 0x03, ..] => "BCJ",
            [0x03, 0x04, 0x01] => "PPMd",
            [0x04, 0x01, 0x08] => "Deflate",
            [0x04, 0x01, 0x09] => "Deflate64",
            [0x04, 0x02, 0x02] => "BZip2",
            [0x04, 0xF7, 0x11, 0x01] => "Zstd",
            [0x06, 0xF1, 0x07, 0x01] => "AES-256",
            _ => "?",
        })
        .collect();
    names.dedup();
    names.join(" + ")
}

pub struct SevenZBackend {
    source: Source,
    info: ArchiveInfo,
    entries: Vec<Entry>,
    streams: Streams,
    /// 每个条目对应的（文件夹, 文件夹内序号）；空文件和目录没有
    location: Vec<Option<(usize, usize)>>,
    password: Option<String>,
    keys: HashMap<(Vec<u8>, u8), [u8; 32]>,
    /// 文件名（头部）是否加密；重建压缩包时照原样处理
    header_encrypted: bool,
}

/// 丢弃 n 字节（不计入进度）。
fn discard(r: &mut dyn Read, mut n: u64, ctl: &Control) -> Result<()> {
    let mut buf = vec![0u8; 256 * 1024];
    while n > 0 {
        ctl.check()?;
        let want = n.min(buf.len() as u64) as usize;
        let got = r.read(&mut buf[..want]).map_err(from_io)?;
        if got == 0 {
            return Err(Error::corrupt("7z 数据提前结束"));
        }
        n -= got as u64;
    }
    Ok(())
}

impl SevenZBackend {
    /// 按 `edit` 重新打包这个 7z，沿用原来的密码和“加密文件名”设置。
    fn rebuild(&mut self, edit: crate::archive::Rebuild, ctl: &Control) -> Result<()> {
        if self.source.parts.len() != 1 {
            return Err(Error::Unsupported("分卷的 7z 不能直接修改".into()));
        }
        if self.info.encrypted && self.password.is_none() {
            return Err(Error::PasswordRequired);
        }
        let mut opts = CreateOptions::new(Format::SevenZ);
        if self.info.encrypted {
            opts.password = self.password.clone();
            opts.encrypt_names = self.header_encrypted;
        }
        let path = self.source.parts[0].0.clone();
        crate::archive::rebuild(self, &path, edit, &opts, ctl)
    }

    pub fn open(source: Source, opts: &OpenOptions) -> Result<SevenZBackend> {
        let mut r = source.reader();
        let mut start = [0u8; 32];
        r.read_exact(&mut start).map_err(from_io)?;
        if !sniff(&start) {
            return Err(Error::UnknownFormat);
        }
        let mut b = Bytes::new(&start[8..]);
        let start_crc = b.u32()?;
        let next_offset = b.u64()?;
        let next_size = b.u64()?;
        let next_crc = b.u32()?;
        if crc32fast::hash(&start[12..32]) != start_crc {
            return Err(Error::corrupt("7z 起始头校验失败"));
        }
        let mut keys = HashMap::new();
        let password = opts.password.clone();
        let mut header_encrypted = false;
        let mut streams = Streams::default();
        let mut entries: Vec<Entry> = Vec::new();
        let mut location = Vec::new();

        if next_size > 0 {
            if next_size > MAX_HEADER || 32 + next_offset + next_size > source.total {
                return Err(if source.parts.len() > 1 || source.total < 32 + next_offset {
                    Error::MissingVolume("7z 的头部在后面的分卷里，分卷不全".into())
                } else {
                    Error::corrupt("7z 头部超出文件范围")
                });
            }
            let mut header = vec![0u8; next_size as usize];
            r.seek(SeekFrom::Start(32 + next_offset))?;
            r.read_exact(&mut header).map_err(from_io)?;
            if crc32fast::hash(&header) != next_crc {
                return Err(Error::corrupt("7z 头部校验失败"));
            }
            // 头部本身可能被压缩（或加密）过，解开直到拿到真正的头
            let mut rounds = 0;
            while header.first() == Some(&K_ENCODED_HEADER) {
                rounds += 1;
                if rounds > 4 {
                    return Err(Error::corrupt("7z 头部嵌套过深"));
                }
                let mut hb = Bytes::new(&header[1..]);
                let hs = read_streams(&mut hb)?;
                let folder = hs.folders.first().ok_or_else(|| Error::corrupt("7z 编码头里没有数据块"))?;
                let size = folder.unpack_size()?;
                if size > MAX_HEADER {
                    return Err(Error::corrupt("7z 头部过大"));
                }
                let aes = folder.has_aes();
                header_encrypted |= aes;
                let mut d = Decoding { source: &source, pack_base: 32 + hs.pack_pos, pack_sizes: &hs.pack_sizes, password: password.as_deref(), keys: &mut keys };
                let mut decoded = Vec::with_capacity(size as usize);
                let result = d.build(folder, folder.main_out()?, 0).and_then(|mut rd| rd.read_to_end(&mut decoded).map_err(from_io));
                let ok = match result {
                    Ok(_) => decoded.len() as u64 == size && folder.crc.map(|c| c == crc32fast::hash(&decoded)).unwrap_or(true),
                    Err(Error::PasswordRequired) => return Err(Error::PasswordRequired),
                    Err(e) if !aes => return Err(e),
                    Err(_) => false,
                };
                if !ok {
                    return Err(if aes { Error::WrongPassword } else { Error::corrupt("7z 头部解码后校验失败") });
                }
                header = decoded;
            }
            let mut hb = Bytes::new(&header);
            if hb.u8()? != K_HEADER {
                return Err(Error::corrupt("7z 头部标记不对"));
            }
            let mut empty_stream: Vec<bool> = Vec::new();
            let mut empty_file: Vec<bool> = Vec::new();
            let mut names: Vec<String> = Vec::new();
            let mut mtimes: Vec<Option<i64>> = Vec::new();
            let mut attrs: Vec<Option<u32>> = Vec::new();
            let mut num_files = 0usize;
            loop {
                match hb.u8()? {
                    K_END => break,
                    K_ARCHIVE_PROPERTIES => loop {
                        if hb.u8()? == 0 {
                            break;
                        }
                        let n = count(&mut hb)?;
                        hb.take(n)?;
                    },
                    K_ADDITIONAL_STREAMS => {
                        read_streams(&mut hb)?;
                    }
                    K_MAIN_STREAMS => streams = read_streams(&mut hb)?,
                    K_FILES_INFO => {
                        num_files = count(&mut hb)?;
                        loop {
                            let prop = hb.u8()?;
                            if prop == K_END {
                                break;
                            }
                            let size = number(&mut hb)?;
                            if size > hb.remaining() as u64 {
                                return Err(Error::corrupt("7z 文件属性超出头部"));
                            }
                            let body = hb.take(size as usize)?;
                            let mut pb = Bytes::new(body);
                            match prop {
                                K_EMPTY_STREAM => empty_stream = bits(&mut pb, num_files)?,
                                K_EMPTY_FILE => empty_file = bits(&mut pb, empty_stream.iter().filter(|e| **e).count())?,
                                K_ANTI => {}
                                K_NAME => {
                                    if pb.u8()? != 0 {
                                        return Err(Error::unsupported("7z 外置的文件名"));
                                    }
                                    let raw = pb.take(pb.remaining())?;
                                    let mut units = Vec::new();
                                    for pair in raw.chunks_exact(2) {
                                        let u = u16::from_le_bytes([pair[0], pair[1]]);
                                        if u == 0 {
                                            names.push(String::from_utf16_lossy(&units));
                                            units.clear();
                                        } else {
                                            units.push(u);
                                        }
                                    }
                                }
                                K_MTIME => {
                                    let defined = defined_bits(&mut pb, num_files)?;
                                    if pb.u8()? != 0 {
                                        return Err(Error::unsupported("7z 外置的时间"));
                                    }
                                    for d in defined {
                                        mtimes.push(if d { Some((pb.u64()? / 10_000_000) as i64 - 11_644_473_600) } else { None });
                                    }
                                }
                                K_WIN_ATTRIBUTES => {
                                    let defined = defined_bits(&mut pb, num_files)?;
                                    if pb.u8()? != 0 {
                                        return Err(Error::unsupported("7z 外置的属性"));
                                    }
                                    for d in defined {
                                        attrs.push(if d { Some(pb.u32()?) } else { None });
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    _ => return Err(Error::corrupt("7z 头部里有未知字段")),
                }
            }
            // 把文件和各文件夹里的数据流按顺序对上
            let mut slots = streams.folders.iter().enumerate().flat_map(|(fi, f)| (0..f.sub_sizes.len()).map(move |si| (fi, si)));
            let mut empty_seen = 0;
            for i in 0..num_files {
                let is_empty = empty_stream.get(i).copied().unwrap_or(false);
                let attr = attrs.get(i).copied().flatten();
                let unix_mode = attr.filter(|a| a & 0x8000 != 0).map(|a| a >> 16);
                let mut e = Entry {
                    index: i,
                    mtime: mtimes.get(i).copied().flatten(),
                    mode: unix_mode,
                    ..Default::default()
                };
                let raw_name = names.get(i).cloned().unwrap_or_default();
                e.path = normalize_path(&raw_name, false).unwrap_or_else(|| sanitize_path(&raw_name, false));
                if is_empty {
                    let is_file = empty_file.get(empty_seen).copied().unwrap_or(false);
                    empty_seen += 1;
                    e.is_dir = !is_file;
                    location.push(None);
                } else {
                    let (fi, si) = slots.next().ok_or_else(|| Error::corrupt("7z 文件数和数据流数对不上"))?;
                    let f = &streams.folders[fi];
                    e.size = f.sub_sizes[si];
                    e.crc32 = f.sub_crcs[si];
                    e.encrypted = f.has_aes();
                    e.method = method_label(f);
                    // 固实块的压缩后大小记在块里的第一个文件上
                    if si == 0 {
                        e.packed_size = (0..f.packed.len()).filter_map(|k| streams.pack_sizes.get(f.first_pack + k)).sum();
                    }
                    e.is_dir = attr.map(|a| a & 0x10 != 0).unwrap_or(false);
                    e.is_symlink = unix_mode.map(|m| m & 0o170000 == 0o120000).unwrap_or(false);
                    location.push(Some((fi, si)));
                }
                if attr.map(|a| a & 0x10 != 0).unwrap_or(false) {
                    e.is_dir = true;
                }
                entries.push(e);
            }
        }

        let info = ArchiveInfo {
            format: Format::SevenZ,
            encoding: "UTF-8".into(),
            encoding_detected: false,
            solid: streams.folders.iter().any(|f| f.sub_sizes.len() > 1),
            encrypted: header_encrypted || entries.iter().any(|e| e.encrypted),
            volumes: source.parts.len(),
            comment: String::new(),
        };
        Ok(SevenZBackend { source, info, entries, streams, location, password, keys, header_encrypted })
    }
}

impl Backend for SevenZBackend {
    fn info(&self) -> &ArchiveInfo {
        &self.info
    }
    fn can_delete(&self) -> bool {
        self.source.parts.len() == 1
    }
    /// 7z 默认是固实压缩，删除条目要把留下的内容解出来重新打包。
    fn delete(&mut self, indices: &[usize], ctl: &Control) -> Result<()> {
        let edit = crate::archive::Rebuild { remove: indices.to_vec(), ..Default::default() };
        self.rebuild(edit, ctl)
    }
    fn rename(&mut self, path: &str, new_name: &str, ctl: &Control) -> Result<()> {
        let (old, new) = crate::archive::plan_rename(&self.entries, path, new_name)?;
        if old == new {
            return Ok(());
        }
        self.rebuild(crate::archive::Rebuild { rename: Some((old, new)), ..Default::default() }, ctl)
    }
    fn add(&mut self, inputs: &[std::path::PathBuf], dest_dir: &str, ctl: &Control) -> Result<()> {
        let plan = crate::archive::plan_add(&self.entries, inputs, dest_dir, ctl)?;
        self.rebuild(crate::archive::Rebuild { remove: plan.replaced, add: plan.items, ..Default::default() }, ctl)
    }
    fn entries(&self) -> &[Entry] {
        &self.entries
    }
    fn extract(&mut self, indices: &[usize], sink: &mut dyn EntrySink, ctl: &Control) -> Result<()> {
        // 没有数据的条目（目录、空文件）直接处理；其余按文件夹分组
        let mut by_folder: Vec<Vec<(usize, usize)>> = vec![Vec::new(); self.streams.folders.len()];
        for &i in indices {
            ctl.check()?;
            match self.location[i] {
                None => {
                    let entry = self.entries[i].clone();
                    if sink.begin(&entry)? {
                        sink.end(&entry)?;
                    }
                }
                Some((fi, si)) => by_folder[fi].push((si, i)),
            }
        }
        for (fi, mut wanted) in by_folder.into_iter().enumerate() {
            if wanted.is_empty() {
                continue;
            }
            wanted.sort();
            let f = &self.streams.folders[fi];
            let aes = f.has_aes();
            if aes && self.password.is_none() {
                return Err(Error::PasswordRequired);
            }
            let mut d = Decoding {
                source: &self.source,
                pack_base: 32 + self.streams.pack_pos,
                pack_sizes: &self.streams.pack_sizes,
                password: self.password.as_deref(),
                keys: &mut self.keys,
            };
            let mut reader = d.build(f, f.main_out()?, 0)?;
            let mut next_sub = 0;
            // 加密块里的任何解码错误或校验失败，最可能的原因都是密码不对
            let blame = |e: Error| match e {
                Error::Corrupt(_) | Error::Io(_) if aes => Error::WrongPassword,
                other => other,
            };
            for (si, i) in wanted {
                // 固实块只能从头顺序解：跳过前面不要的文件
                let gap: u64 = f.sub_sizes[next_sub..si].iter().sum();
                if gap > 0 {
                    discard(&mut *reader, gap, ctl).map_err(blame)?;
                }
                let entry = self.entries[i].clone();
                ctl.set_current(&entry.path);
                let size = f.sub_sizes[si];
                if sink.begin(&entry)? {
                    let (n, crc) = pump(&mut (&mut *reader).take(size), Some(sink), ctl).map_err(blame)?;
                    if n != size {
                        return Err(blame(Error::Corrupt(format!("{}：数据不完整", entry.path))));
                    }
                    if let Some(want) = f.sub_crcs[si] {
                        if want != crc {
                            return Err(blame(Error::Corrupt(format!("{}：CRC 校验失败", entry.path))));
                        }
                    }
                    sink.end(&entry)?;
                } else {
                    discard(&mut *reader, size, ctl).map_err(blame)?;
                }
                next_sub = si + 1;
            }
        }
        Ok(())
    }
}
