//! ZIP 读取：自己解析结尾记录、中央目录和本地文件头，压缩算法和加密交给 codec / crypto。
//!
//! 为什么自己写而不用现成的 zip 库：要拿到没解码的原始文件名（乱码修复靠它），
//! 要支持两种分卷（`.zip.001` 和 `.z01`），还要能处理前面被拼了别的数据的包。
mod edit;
pub mod writer;

use crate::crypto::{self, WinZipAesReader, ZipCrypto, ZipCryptoReader};
use crate::encoding;
use crate::error::{from_io, Error, Result};
use crate::model::*;
use crate::source::{Slice, Source};
use std::io::{BufReader, Read, Seek, SeekFrom};

const SIG_LOCAL: u32 = 0x0403_4b50;
const SIG_CENTRAL: u32 = 0x0201_4b50;
const SIG_EOCD: u32 = 0x0605_4b50;
const SIG_EOCD64: u32 = 0x0606_4b50;
const SIG_EOCD64_LOCATOR: u32 = 0x0706_4b50;

/// 小端读取小工具：越界时报「损坏」而不是 panic。
pub(crate) struct Bytes<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Bytes<'a> {
    pub(crate) fn new(data: &'a [u8]) -> Self {
        Bytes { data, pos: 0 }
    }
    pub(crate) fn remaining(&self) -> usize {
        self.data.len() - self.pos
    }
    pub(crate) fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        if self.remaining() < n {
            return Err(Error::corrupt("字段超出数据范围"));
        }
        let s = &self.data[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }
    pub(crate) fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    pub(crate) fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }
    pub(crate) fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    pub(crate) fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
}

/// WinZip AES 扩展字段（0x9901）的内容。
#[derive(Debug, Clone, Copy)]
struct AesExtra {
    /// 1 = AE-1（CRC 有效），2 = AE-2（CRC 为 0，只靠认证码）
    version: u16,
    strength: u8,
    method: u16,
}

/// 中央目录里一个条目的原始信息。
#[derive(Debug, Clone)]
struct Record {
    flags: u16,
    method: u16,
    dos_time: u16,
    crc: u32,
    csize: u64,
    usize: u64,
    /// 本地文件头在整条流（所有分卷拼起来）里的偏移
    offset: u64,
    aes: Option<AesExtra>,
}

pub struct ZipBackend {
    source: Source,
    info: ArchiveInfo,
    entries: Vec<Entry>,
    records: Vec<Record>,
    password: Option<String>,
    /// 每个可见条目在中央目录里的序号（隐藏了元数据条目，所以和下标不一定相同）
    ordinals: Vec<usize>,
    /// 被隐藏的元数据条目：中央目录序号、路径、是不是目录
    hidden: Vec<(usize, String, bool)>,
}

/// 文件开头是不是 zip（含分卷 zip 的首卷标记和空 zip）。
pub fn sniff(head: &[u8]) -> bool {
    head.len() >= 4
        && (head.starts_with(b"PK\x03\x04") || head.starts_with(b"PK\x05\x06") || head.starts_with(b"PK\x07\x08"))
}

impl ZipBackend {
    /// 这些条目，加上跟着它们走的隐藏元数据条目，在中央目录里的序号。
    fn ordinals_with_metadata(&self, indices: &[usize]) -> std::collections::HashSet<usize> {
        let picked: Vec<&Entry> = indices.iter().filter_map(|&i| self.entries.get(i)).collect();
        let mut out: std::collections::HashSet<usize> = indices.iter().filter_map(|&i| self.ordinals.get(i).copied()).collect();
        out.extend(self.hidden.iter().filter(|(_, path, _)| metadata_follows(path, &picked)).map(|(ord, _, _)| *ord));
        out
    }

    pub fn open(source: Source, opts: &OpenOptions) -> Result<ZipBackend> {
        let mut r = source.reader();
        let len = r.len();
        // 结尾记录在文件末尾，后面最多跟 64 KB 注释
        let tail_len = len.min(22 + 65535 + 20);
        let mut tail = vec![0u8; tail_len as usize];
        r.seek(SeekFrom::Start(len - tail_len))?;
        r.read_exact(&mut tail).map_err(from_io)?;
        let eocd_rel = find_eocd(&tail).ok_or_else(|| Error::corrupt("找不到 zip 结尾记录"))?;
        let eocd_pos = len - tail_len + eocd_rel as u64;
        let mut b = Bytes::new(&tail[eocd_rel + 4..]);
        let _disk = b.u16()?;
        let mut cd_disk = b.u16()? as u64;
        let _entries_here = b.u16()?;
        let mut total_entries = b.u16()? as u64;
        let mut cd_size = b.u32()? as u64;
        let mut cd_offset = b.u32()? as u64;
        let comment_len = b.u16()? as usize;
        let comment_raw = b.take(comment_len.min(b.remaining()))?.to_vec();

        // zip64：结尾记录前 20 字节是定位器，指向 64 位的结尾记录
        if eocd_rel >= 20 {
            let mut loc = Bytes::new(&tail[eocd_rel - 20..eocd_rel]);
            if loc.u32()? == SIG_EOCD64_LOCATOR {
                let disk64 = loc.u32()? as usize;
                let off64 = loc.u64()?;
                let abs = disk_offset(&source, disk64, off64);
                let mut rec = [0u8; 56];
                r.seek(SeekFrom::Start(abs))?;
                if r.read_exact(&mut rec).is_ok() {
                    let mut e = Bytes::new(&rec);
                    if e.u32()? == SIG_EOCD64 {
                        let _size = e.u64()?;
                        let _made = e.u16()?;
                        let _need = e.u16()?;
                        let _disk = e.u32()?;
                        cd_disk = e.u32()? as u64;
                        let _here = e.u64()?;
                        total_entries = e.u64()?;
                        cd_size = e.u64()?;
                        cd_offset = e.u64()?;
                    }
                }
            }
        }

        let mut cd_abs = disk_offset(&source, cd_disk as usize, cd_offset);
        // 前面被拼了别的数据（自解压壳等）时，记录的偏移整体偏小，用结尾记录的位置反推修正量
        let mut delta = 0u64;
        if source.parts.len() == 1 && eocd_pos >= cd_size {
            let expect = eocd_pos - cd_size;
            if expect > cd_abs && !sig_at(&mut r, cd_abs, SIG_CENTRAL) && sig_at(&mut r, expect, SIG_CENTRAL) {
                delta = expect - cd_abs;
                cd_abs = expect;
            }
        }
        if cd_abs + cd_size > len {
            return Err(Error::corrupt("中央目录超出文件范围"));
        }
        let mut cd = vec![0u8; cd_size as usize];
        r.seek(SeekFrom::Start(cd_abs))?;
        r.read_exact(&mut cd).map_err(from_io)?;

        let mut records: Vec<Record> = Vec::new();
        let mut raw_names: Vec<Vec<u8>> = Vec::new();
        let mut fixed_names: Vec<Option<String>> = Vec::new();
        let mut entries: Vec<Entry> = Vec::new();
        let mut b = Bytes::new(&cd);
        while b.remaining() >= 46 {
            if b.u32()? != SIG_CENTRAL {
                break;
            }
            let made_by = b.u16()?;
            let _need = b.u16()?;
            let flags = b.u16()?;
            let method = b.u16()?;
            let dos_time = b.u16()?;
            let dos_date = b.u16()?;
            let crc = b.u32()?;
            let mut csize = b.u32()? as u64;
            let mut usize_ = b.u32()? as u64;
            let name_len = b.u16()? as usize;
            let extra_len = b.u16()? as usize;
            let comment_len = b.u16()? as usize;
            let mut disk = b.u16()? as u64;
            let _internal = b.u16()?;
            let external = b.u32()?;
            let mut offset = b.u32()? as u64;
            let name = b.take(name_len)?.to_vec();
            let extra = b.take(extra_len)?;
            b.take(comment_len)?;

            let mut aes = None;
            let mut unicode_name = None;
            let mut mtime = dos_to_unix(dos_date, dos_time);
            let mut x = Bytes::new(extra);
            while x.remaining() >= 4 {
                let id = x.u16()?;
                let size = x.u16()? as usize;
                let Ok(body) = x.take(size) else { break };
                let mut f = Bytes::new(body);
                match id {
                    0x0001 => {
                        if usize_ == 0xFFFF_FFFF && f.remaining() >= 8 {
                            usize_ = f.u64()?;
                        }
                        if csize == 0xFFFF_FFFF && f.remaining() >= 8 {
                            csize = f.u64()?;
                        }
                        if offset == 0xFFFF_FFFF && f.remaining() >= 8 {
                            offset = f.u64()?;
                        }
                        if disk == 0xFFFF && f.remaining() >= 4 {
                            disk = f.u32()? as u64;
                        }
                    }
                    0x7075 if body.len() > 5 => {
                        // Info-ZIP Unicode 路径：版本 1 + 原名的 CRC + UTF-8 名
                        let _ver = f.u8()?;
                        let name_crc = f.u32()?;
                        if name_crc == crc32fast::hash(&name) {
                            unicode_name = std::str::from_utf8(&body[5..]).ok().map(|s| s.to_string());
                        }
                    }
                    0x9901 if body.len() >= 7 => {
                        let version = f.u16()?;
                        let _vendor = f.u16()?;
                        let strength = f.u8()?;
                        let real = f.u16()?;
                        aes = Some(AesExtra { version, strength, method: real });
                    }
                    0x5455 if body.len() >= 5 => {
                        let fl = f.u8()?;
                        if fl & 1 != 0 {
                            mtime = Some(f.u32()? as i32 as i64);
                        }
                    }
                    0x000a if body.len() >= 24 => {
                        // NTFS 时间：保留 4 字节，然后是 tag 1 + 长度 24 + 三个 FILETIME
                        let _reserved = f.u32()?;
                        if f.u16()? == 1 && f.u16()? >= 8 {
                            let ft = f.u64()?;
                            mtime = Some((ft / 10_000_000) as i64 - 11_644_473_600);
                        }
                    }
                    _ => {}
                }
            }

            let unix_host = made_by >> 8 == 3;
            let mode = if unix_host && external >> 16 != 0 { Some(external >> 16) } else { None };
            let is_symlink = mode.map(|m| m & 0o170000 == 0o120000).unwrap_or(false);
            let is_dir = name.ends_with(b"/")
                || name.ends_with(b"\\") && !unix_host
                || external & 0x10 != 0 && usize_ == 0
                || mode.map(|m| m & 0o170000 == 0o040000).unwrap_or(false);
            let utf8_flag = flags & 0x800 != 0;
            fixed_names.push(if utf8_flag { Some(String::from_utf8_lossy(&name).into_owned()) } else { unicode_name });
            let real_method = aes.map(|a| a.method).unwrap_or(method);
            entries.push(Entry {
                index: entries.len(),
                path: String::new(),
                is_dir,
                is_symlink,
                link_target: None,
                size: usize_,
                packed_size: csize,
                mtime,
                encrypted: flags & 1 != 0,
                crc32: if aes.map(|a| a.version == 2).unwrap_or(false) { None } else { Some(crc) },
                mode,
                method: method_name(real_method).to_string(),
            });
            records.push(Record {
                flags,
                method,
                dos_time,
                crc,
                csize,
                usize: usize_,
                offset: disk_offset(&source, disk as usize, offset) + delta,
                aes,
            });
            raw_names.push(name);
        }
        if records.len() as u64 != total_entries && total_entries != 0xFFFF {
            // 条目数对不上时以实际解析到的为准，不当成致命错误
        }

        // 没有 UTF-8 标记的名字统一猜一次编码
        let undecided: Vec<&[u8]> =
            raw_names.iter().zip(&fixed_names).filter(|(_, f)| f.is_none()).map(|(n, _)| n.as_slice()).collect();
        let (label, detected) = match &opts.encoding {
            Some(l) => (encoding::CHOICES.iter().find(|c| c.0.eq_ignore_ascii_case(l)).map(|c| c.0).unwrap_or("UTF-8"), false),
            None => encoding::detect(&undecided, &opts.prefer_encoding),
        };
        for (i, entry) in entries.iter_mut().enumerate() {
            let text = match &fixed_names[i] {
                Some(s) if opts.encoding.is_none() || records[i].flags & 0x800 != 0 => s.clone(),
                _ => encoding::decode_with(label, &raw_names[i]),
            };
            // 路径里有 `..` 的条目去掉危险的部分，解压时不会跑到目标目录外面
            entry.path = normalize_path(&text, true).unwrap_or_else(|| sanitize_path(&text, true));
        }
        // 隐藏 macOS 的元数据条目
        let names: std::collections::HashSet<String> = entries.iter().map(|e| e.path.clone()).collect();
        let keep: Vec<bool> = entries.iter().map(|e| !is_mac_metadata(&e.path, &|p| names.contains(p))).collect();
        let ordinals: Vec<usize> = keep.iter().enumerate().filter(|(_, k)| **k).map(|(i, _)| i).collect();
        let hidden: Vec<(usize, String, bool)> =
            keep.iter().enumerate().filter(|(_, k)| !**k).map(|(i, _)| (i, entries[i].path.clone(), entries[i].is_dir)).collect();
        let mut it = keep.iter();
        entries.retain(|_| *it.next().unwrap());
        let mut it = keep.iter();
        records.retain(|_| *it.next().unwrap());
        for (i, e) in entries.iter_mut().enumerate() {
            e.index = i;
        }

        let comment = if comment_raw.is_empty() { String::new() } else { encoding::decode_with(label, &comment_raw) };
        let info = ArchiveInfo {
            format: Format::Zip,
            encoding: label.to_string(),
            encoding_detected: detected,
            solid: false,
            encrypted: entries.iter().any(|e| e.encrypted),
            volumes: source.parts.len(),
            comment,
        };
        Ok(ZipBackend { source, info, entries, records, password: opts.password.clone(), ordinals, hidden })
    }

    /// 打开一个条目的解压后数据流。
    fn open_entry(&self, index: usize) -> Result<Box<dyn Read + '_>> {
        let rec = &self.records[index];
        let mut r = self.source.reader();
        let mut head = [0u8; 30];
        r.seek(SeekFrom::Start(rec.offset))?;
        r.read_exact(&mut head).map_err(from_io)?;
        let mut h = Bytes::new(&head);
        if h.u32()? != SIG_LOCAL {
            return Err(Error::corrupt("本地文件头标记不对"));
        }
        h.take(22)?;
        let name_len = h.u16()? as u64;
        let extra_len = h.u16()? as u64;
        let data_start = rec.offset + 30 + name_len + extra_len;
        if data_start + rec.csize > self.source.total {
            return Err(Error::corrupt("条目数据超出文件范围"));
        }
        let mut raw: Box<dyn Read> = Box::new(BufReader::with_capacity(128 * 1024, Slice::new(r, data_start, rec.csize)));
        let mut method = rec.method;

        if rec.flags & 1 != 0 {
            if rec.flags & 0x40 != 0 {
                return Err(Error::unsupported("PKWARE 强加密"));
            }
            let password = self.password.as_deref().ok_or(Error::PasswordRequired)?;
            if let Some(aes) = rec.aes {
                let salt_len = crypto::winzip_salt_len(aes.strength);
                let overhead = salt_len as u64 + 2 + 10;
                if rec.csize < overhead {
                    return Err(Error::corrupt("加密条目太短"));
                }
                let mut salt = vec![0u8; salt_len];
                raw.read_exact(&mut salt).map_err(from_io)?;
                let mut verifier = [0u8; 2];
                raw.read_exact(&mut verifier).map_err(from_io)?;
                let keys = crypto::winzip_keys(password.as_bytes(), &salt, aes.strength)?;
                if keys.verifier != verifier {
                    return Err(Error::WrongPassword);
                }
                raw = Box::new(WinZipAesReader::new(raw, rec.csize - overhead, keys));
                method = aes.method;
            } else {
                if rec.csize < 12 {
                    return Err(Error::corrupt("加密条目太短"));
                }
                let mut state = ZipCrypto::new(password.as_bytes());
                let mut header = [0u8; 12];
                raw.read_exact(&mut header).map_err(from_io)?;
                state.decrypt(&mut header);
                // 校验字节：用了数据描述符就是时间的高字节，否则是 CRC 的高字节
                let expect = if rec.flags & 8 != 0 { (rec.dos_time >> 8) as u8 } else { (rec.crc >> 24) as u8 };
                if header[11] != expect {
                    return Err(Error::WrongPassword);
                }
                raw = Box::new(ZipCryptoReader::new(raw, state));
            }
        }
        decoder(method, rec.flags, rec.usize, raw)
    }
}

/// 按压缩方法套上解压器。
fn decoder<'a>(method: u16, flags: u16, usize_: u64, mut raw: Box<dyn Read + 'a>) -> Result<Box<dyn Read + 'a>> {
    Ok(match method {
        0 => raw,
        8 => Box::new(flate2::read::DeflateDecoder::new(raw)),
        9 => Box::new(deflate64::Deflate64Decoder::new(raw)),
        12 => Box::new(bzip2::read::BzDecoder::new(raw)),
        14 => {
            // 4 字节小头：版本 2 字节、属性长度 2 字节，然后是 5 字节 LZMA 属性
            let mut head = [0u8; 9];
            raw.read_exact(&mut head).map_err(from_io)?;
            let props_len = u16::from_le_bytes([head[2], head[3]]);
            if props_len != 5 {
                return Err(Error::corrupt("zip 里的 LZMA 属性长度不对"));
            }
            let dict = u32::from_le_bytes([head[5], head[6], head[7], head[8]]);
            let size = if flags & 2 != 0 { u64::MAX } else { usize_ };
            Box::new(lzma_rust2::LzmaReader::new_with_props(raw, size, head[4], dict, None).map_err(from_io)?)
        }
        93 | 20 => Box::new(zstd::stream::read::Decoder::new(raw)?),
        95 => Box::new(lzma_rust2::XzReader::new(raw, false)),
        98 => {
            let mut p = [0u8; 2];
            raw.read_exact(&mut p).map_err(from_io)?;
            let p = u16::from_le_bytes(p);
            let order = (p & 0xF) as u32 + 1;
            let mem = (((p >> 4) & 0xFF) as u32 + 1) << 20;
            let restore = ppmd_rust::RestoreMethod::from(p >> 12);
            let dec = ppmd_rust::Ppmd8Decoder::new(raw, order, mem, restore)
                .map_err(|e| Error::Corrupt(format!("PPMd 参数不对：{e}")))?;
            Box::new(dec.take(usize_))
        }
        other => return Err(Error::Unsupported(format!("zip 压缩方法 {other}"))),
    })
}

fn method_name(method: u16) -> &'static str {
    match method {
        0 => "Store",
        8 => "Deflate",
        9 => "Deflate64",
        12 => "BZip2",
        14 => "LZMA",
        93 | 20 => "Zstd",
        95 => "XZ",
        98 => "PPMd",
        _ => "?",
    }
}

/// (分卷号, 卷内偏移) 换成整条流里的偏移。7-Zip 式的 `.zip.001` 分卷号都是 0，偏移本身就是整条流的。
fn disk_offset(source: &Source, disk: usize, offset: u64) -> u64 {
    if disk > 0 && disk < source.parts.len() {
        source.part_offset(disk) + offset
    } else {
        offset
    }
}

fn sig_at(r: &mut (impl Read + Seek), pos: u64, sig: u32) -> bool {
    let mut b = [0u8; 4];
    r.seek(SeekFrom::Start(pos)).is_ok() && r.read_exact(&mut b).is_ok() && u32::from_le_bytes(b) == sig
}

/// 从后往前找结尾记录：标记对上，且注释长度刚好到文件末尾（或宽松一点，不超出）。
fn find_eocd(tail: &[u8]) -> Option<usize> {
    if tail.len() < 22 {
        return None;
    }
    let sig = SIG_EOCD.to_le_bytes();
    let mut loose = None;
    let mut i = tail.len() - 22;
    loop {
        if tail[i..i + 4] == sig {
            let clen = u16::from_le_bytes([tail[i + 20], tail[i + 21]]) as usize;
            if i + 22 + clen == tail.len() {
                return Some(i);
            }
            if loose.is_none() && i + 22 + clen <= tail.len() {
                loose = Some(i);
            }
        }
        if i == 0 {
            break;
        }
        i -= 1;
    }
    loose
}

impl Backend for ZipBackend {
    fn info(&self) -> &ArchiveInfo {
        &self.info
    }
    fn can_delete(&self) -> bool {
        self.source.parts.len() == 1
    }
    fn delete(&mut self, indices: &[usize], ctl: &Control) -> Result<()> {
        if !self.can_delete() {
            return Err(Error::Unsupported("分卷的 zip 不能直接修改".into()));
        }
        let edit = edit::Edit { remove: self.ordinals_with_metadata(indices), ..Default::default() };
        edit::rewrite(&self.source.parts[0].0, &edit, ctl)
    }
    /// 改名只改写受影响条目的文件头和中央目录，数据原样照抄，加密的条目也不需要密码。
    fn rename(&mut self, path: &str, new_name: &str, ctl: &Control) -> Result<()> {
        if !self.can_delete() {
            return Err(Error::Unsupported("分卷的 zip 不能直接修改".into()));
        }
        let (old, new) = crate::archive::plan_rename(&self.entries, path, new_name)?;
        if old == new {
            return Ok(());
        }
        let mut edit = edit::Edit::default();
        for (i, e) in self.entries.iter().enumerate() {
            if let Some(moved) = renamed(&e.path, &old, &new) {
                edit.rename.insert(self.ordinals[i], if e.is_dir { format!("{moved}/") } else { moved });
            }
        }
        for (ordinal, hidden, is_dir) in &self.hidden {
            if let Some(moved) = renamed_metadata(hidden, &old, &new) {
                edit.rename.insert(*ordinal, if *is_dir { format!("{moved}/") } else { moved });
            }
        }
        edit::rewrite(&self.source.parts[0].0, &edit, ctl)
    }
    /// 新文件先压成一个临时 zip，再把它的条目原样接到原来的后面；被替换的旧条目同时去掉。
    /// 包里有加密的条目时，新文件用同一个密码加密，免得一个包里一半加密一半没加密。
    fn add(&mut self, inputs: &[std::path::PathBuf], dest_dir: &str, ctl: &Control) -> Result<()> {
        if !self.can_delete() {
            return Err(Error::Unsupported("分卷的 zip 不能直接修改".into()));
        }
        let mut opts = CreateOptions::new(Format::Zip);
        if self.entries.iter().any(|e| e.encrypted) {
            match self.password.clone().filter(|p| !p.is_empty()) {
                Some(p) => opts.password = Some(p),
                None => return Err(Error::PasswordRequired),
            }
        }
        let plan = crate::archive::plan_add(&self.entries, inputs, dest_dir, ctl)?;
        let path = self.source.parts[0].0.clone();
        let fresh = crate::archive::TempPath::beside(&path);
        crate::archive::create(&fresh.0, &plan.items, &opts, ctl)?;
        let edit = edit::Edit { remove: self.ordinals_with_metadata(&plan.replaced), append: Some(&fresh.0), ..Default::default() };
        edit::rewrite(&path, &edit, ctl)
    }
    fn entries(&self) -> &[Entry] {
        &self.entries
    }
    fn extract(&mut self, indices: &[usize], sink: &mut dyn EntrySink, ctl: &Control) -> Result<()> {
        for &i in indices {
            ctl.check()?;
            let entry = self.entries[i].clone();
            ctl.set_current(&entry.path);
            let wanted = sink.begin(&entry)?;
            if entry.is_dir || !wanted {
                if wanted {
                    sink.end(&entry)?;
                }
                continue;
            }
            let rec = &self.records[i];
            let mut reader = self.open_entry(i)?;
            let (n, crc) = match pump(&mut reader, Some(sink), ctl) {
                Ok(v) => v,
                // ZipCrypto 的校验只有 1 字节，密码错了也可能蒙混过去，解压器报错时归为密码错误
                Err(Error::Corrupt(_)) | Err(Error::Io(_)) if rec.flags & 1 != 0 && rec.aes.is_none() => {
                    return Err(Error::WrongPassword)
                }
                Err(e) => return Err(e),
            };
            drop(reader);
            if n != rec.usize {
                return Err(Error::Corrupt(format!("{}：解出的大小和记录的不一致", entry.path)));
            }
            let skip_crc = rec.aes.map(|a| a.version == 2).unwrap_or(false);
            if !skip_crc && crc != rec.crc {
                if rec.flags & 1 != 0 && rec.aes.is_none() {
                    return Err(Error::WrongPassword);
                }
                return Err(Error::Corrupt(format!("{}：CRC 校验失败", entry.path)));
            }
            sink.end(&entry)?;
        }
        Ok(())
    }
}
