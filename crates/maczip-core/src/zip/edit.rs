//! 直接修改已有的 zip：删除条目。
//!
//! 留下来的条目原样照抄（不解压、不重新压缩，加密的条目也不需要密码），然后重写中央目录。
//! 新内容先写到同目录的临时文件，全部写完才替换原文件，中途失败或取消不会动到原来的压缩包。
use super::{find_eocd, SIG_CENTRAL, SIG_EOCD, SIG_EOCD64, SIG_EOCD64_LOCATOR, SIG_LOCAL};
use crate::archive::{replace_file, TempPath};
use crate::error::{from_io, Error, Result};
use crate::model::Control;
use std::collections::HashSet;
use std::fs::File;
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;

/// 中央目录里的一条记录，原样保留，只在写回时改本地文件头的偏移。
struct Central {
    raw: Vec<u8>,
    offset: u64,
    /// 偏移放在 zip64 扩展里时，它在 `raw` 中的位置；否则在固定的 4 字节字段里
    zip64_pos: Option<usize>,
}

fn le16(b: &[u8], at: usize) -> u64 {
    u16::from_le_bytes([b[at], b[at + 1]]) as u64
}
fn le32(b: &[u8], at: usize) -> u64 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]) as u64
}
fn le64(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}

fn irregular() -> Error {
    Error::Unsupported("这个 zip 的结构不规则，不能直接修改".into())
}

/// 删掉中央目录里序号在 `remove` 中的条目，原地更新 `path`。
pub(super) fn remove_records(path: &Path, remove: &HashSet<usize>, ctl: &Control) -> Result<()> {
    let mut f = File::open(path)?;
    let len = f.metadata()?.len();
    let tail_len = len.min(22 + 65535 + 20);
    let mut tail = vec![0u8; tail_len as usize];
    f.seek(SeekFrom::Start(len - tail_len))?;
    f.read_exact(&mut tail)?;
    let eocd = find_eocd(&tail).ok_or_else(irregular)?;
    let e = &tail[eocd..];
    if le16(e, 4) != 0 || le16(e, 6) != 0 {
        return Err(Error::Unsupported("分卷的 zip 不能直接修改".into()));
    }
    let mut cd_size = le32(e, 12);
    let mut cd_offset = le32(e, 16);
    let comment_len = (le16(e, 20) as usize).min(e.len() - 22);
    let comment = e[22..22 + comment_len].to_vec();
    if eocd >= 20 && le32(&tail, eocd - 20) == SIG_EOCD64_LOCATOR as u64 {
        let mut rec = [0u8; 56];
        f.seek(SeekFrom::Start(le64(&tail, eocd - 12)))?;
        if f.read_exact(&mut rec).is_ok() && le32(&rec, 0) == SIG_EOCD64 as u64 {
            cd_size = le64(&rec, 40);
            cd_offset = le64(&rec, 48);
        }
    }
    if cd_offset.checked_add(cd_size).map(|end| end > len).unwrap_or(true) {
        return Err(irregular());
    }
    let mut cd = vec![0u8; cd_size as usize];
    f.seek(SeekFrom::Start(cd_offset))?;
    f.read_exact(&mut cd)?;

    let mut records: Vec<Central> = Vec::new();
    let mut p = 0usize;
    while p + 46 <= cd.len() && le32(&cd, p) == SIG_CENTRAL as u64 {
        let name_len = le16(&cd, p + 28) as usize;
        let extra_len = le16(&cd, p + 30) as usize;
        let end = p + 46 + name_len + extra_len + le16(&cd, p + 32) as usize;
        if end > cd.len() || le16(&cd, p + 34) != 0 {
            return Err(irregular());
        }
        let mut offset = le32(&cd, p + 42);
        let mut zip64_pos = None;
        if offset == 0xFFFF_FFFF {
            // zip64 扩展里依次是：原始大小、压缩后大小、偏移，只有主字段写满 0xFFFFFFFF 的才出现
            let mut q = p + 46 + name_len;
            let extra_end = q + extra_len;
            while q + 4 <= extra_end {
                let size = le16(&cd, q + 2) as usize;
                if le16(&cd, q) == 1 {
                    let mut at = q + 4;
                    if le32(&cd, p + 24) == 0xFFFF_FFFF {
                        at += 8;
                    }
                    if le32(&cd, p + 20) == 0xFFFF_FFFF {
                        at += 8;
                    }
                    if at + 8 <= (q + 4 + size).min(extra_end) {
                        offset = le64(&cd, at);
                        zip64_pos = Some(at - p);
                    }
                    break;
                }
                q += 4 + size;
            }
            if zip64_pos.is_none() {
                return Err(irregular());
            }
        }
        records.push(Central { raw: cd[p..end].to_vec(), offset, zip64_pos });
        p = end;
    }

    // 每个条目占的范围：从自己的本地文件头到物理位置上的下一个条目（最后一个到中央目录）
    let mut order: Vec<usize> = (0..records.len()).collect();
    order.sort_by_key(|&i| records[i].offset);
    let mut ends = vec![0u64; records.len()];
    let mut sig = [0u8; 4];
    for (k, &i) in order.iter().enumerate() {
        let start = records[i].offset;
        let end = order.get(k + 1).map(|&j| records[j].offset).unwrap_or(cd_offset);
        f.seek(SeekFrom::Start(start))?;
        if end <= start || end > cd_offset || f.read_exact(&mut sig).is_err() || sig != SIG_LOCAL.to_le_bytes() {
            return Err(irregular());
        }
        ends[i] = end;
    }
    // 第一个条目之前的内容（比如自解压程序）原样保留
    let prefix = order.first().map(|&i| records[i].offset).unwrap_or(0);
    let kept_bytes: u64 = order.iter().filter(|i| !remove.contains(i)).map(|&i| ends[i] - records[i].offset).sum();
    ctl.set_total(prefix + kept_bytes);

    let temp = TempPath::beside(path);
    let mut out = BufWriter::with_capacity(1 << 20, File::create(&temp.0)?);
    let mut pos = 0u64;
    let mut buf = vec![0u8; 1 << 20];
    let mut copy = |from: u64, to: u64, out: &mut BufWriter<File>, pos: &mut u64| -> Result<()> {
        f.seek(SeekFrom::Start(from))?;
        let mut left = to - from;
        while left > 0 {
            ctl.check()?;
            let want = left.min(buf.len() as u64) as usize;
            f.read_exact(&mut buf[..want]).map_err(from_io)?;
            out.write_all(&buf[..want])?;
            left -= want as u64;
            *pos += want as u64;
            ctl.advance(want as u64);
        }
        Ok(())
    };
    copy(0, prefix, &mut out, &mut pos)?;
    let mut moved = vec![0u64; records.len()];
    for &i in &order {
        if remove.contains(&i) {
            continue;
        }
        moved[i] = pos;
        copy(records[i].offset, ends[i], &mut out, &mut pos)?;
    }

    let cd_start = pos;
    let mut kept = 0u64;
    for (i, rec) in records.iter_mut().enumerate() {
        if remove.contains(&i) {
            continue;
        }
        // 新偏移不会比原来大，所以原来放得下的字段现在也放得下
        match rec.zip64_pos {
            Some(at) => rec.raw[at..at + 8].copy_from_slice(&moved[i].to_le_bytes()),
            None => rec.raw[42..46].copy_from_slice(&(moved[i] as u32).to_le_bytes()),
        }
        out.write_all(&rec.raw)?;
        pos += rec.raw.len() as u64;
        kept += 1;
    }
    let cd_len = pos - cd_start;
    if kept >= 0xFFFF || cd_len >= 0xFFFF_FFFF || cd_start >= 0xFFFF_FFFF {
        let eocd64 = pos;
        out.write_all(&SIG_EOCD64.to_le_bytes())?;
        out.write_all(&44u64.to_le_bytes())?;
        out.write_all(&[45, 0, 45, 0, 0, 0, 0, 0, 0, 0, 0, 0])?;
        out.write_all(&kept.to_le_bytes())?;
        out.write_all(&kept.to_le_bytes())?;
        out.write_all(&cd_len.to_le_bytes())?;
        out.write_all(&cd_start.to_le_bytes())?;
        out.write_all(&SIG_EOCD64_LOCATOR.to_le_bytes())?;
        out.write_all(&0u32.to_le_bytes())?;
        out.write_all(&eocd64.to_le_bytes())?;
        out.write_all(&1u32.to_le_bytes())?;
    }
    out.write_all(&SIG_EOCD.to_le_bytes())?;
    out.write_all(&[0, 0, 0, 0])?;
    let short = kept.min(0xFFFF) as u16;
    out.write_all(&short.to_le_bytes())?;
    out.write_all(&short.to_le_bytes())?;
    out.write_all(&(cd_len.min(0xFFFF_FFFF) as u32).to_le_bytes())?;
    out.write_all(&(cd_start.min(0xFFFF_FFFF) as u32).to_le_bytes())?;
    out.write_all(&(comment.len() as u16).to_le_bytes())?;
    out.write_all(&comment)?;
    let file = out.into_inner().map_err(|e| Error::Io(e.into_error()))?;
    file.sync_all()?;
    drop(file);
    replace_file(temp, path)
}
