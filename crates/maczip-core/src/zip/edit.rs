//! 直接修改已有的 zip：删除条目、改名、加进新文件。
//!
//! 留下来的条目原样照抄（不解压、不重新压缩，加密的条目也不需要密码），然后重写中央目录。
//! 改名只改写那个条目的文件头；新文件先单独压成一个临时 zip，再把它的条目原样接到后面。
//! 新内容先写到同目录的临时文件，全部写完才替换原文件，中途失败或取消不会动到原来的压缩包。
use super::{find_eocd, SIG_CENTRAL, SIG_EOCD, SIG_EOCD64, SIG_EOCD64_LOCATOR, SIG_LOCAL};
use crate::archive::{replace_file, TempPath};
use crate::error::{from_io, Error, Result};
use crate::model::Control;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;

/// 中央目录里的一条记录，原样保留，只在写回时改本地文件头的偏移（改名时还改名字）。
struct Central {
    raw: Vec<u8>,
    offset: u64,
    /// 偏移放在 zip64 扩展里时，它在 `raw` 中的位置；否则在固定的 4 字节字段里
    zip64_pos: Option<usize>,
}

/// Info-ZIP 的“Unicode 路径”扩展：存着旧名字的 UTF-8 写法，改名后必须拿掉，否则别的工具会显示旧名字。
const EXTRA_UNICODE_PATH: u64 = 0x7075;

/// 去掉扩展区里的 Unicode 路径字段，其余原样保留。
fn strip_unicode_path(extra: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(extra.len());
    let mut q = 0;
    while q + 4 <= extra.len() {
        let end = q + 4 + le16(extra, q + 2) as usize;
        if end > extra.len() {
            break;
        }
        if le16(extra, q) != EXTRA_UNICODE_PATH {
            out.extend_from_slice(&extra[q..end]);
        }
        q = end;
    }
    out.extend_from_slice(&extra[q..]);
    out
}

/// 一条中央目录记录里，zip64 扩展中“偏移”字段的位置（只有主字段写满 0xFFFFFFFF 时才有）。
/// zip64 扩展里依次是：原始大小、压缩后大小、偏移，各自只在主字段写满时出现。
fn zip64_offset_pos(raw: &[u8]) -> Option<usize> {
    let name_len = le16(raw, 28) as usize;
    let extra_end = (46 + name_len + le16(raw, 30) as usize).min(raw.len());
    let mut q = 46 + name_len;
    while q + 4 <= extra_end {
        let size = le16(raw, q + 2) as usize;
        if le16(raw, q) == 1 {
            let mut at = q + 4;
            if le32(raw, 24) == 0xFFFF_FFFF {
                at += 8;
            }
            if le32(raw, 20) == 0xFFFF_FFFF {
                at += 8;
            }
            return (at + 8 <= (q + 4 + size).min(extra_end)).then_some(at);
        }
        q += 4 + size;
    }
    None
}

impl Central {
    /// 换名字：名字改成 UTF-8 并打上 UTF-8 标志，扩展区去掉旧的 Unicode 路径。
    fn rename(&mut self, name: &[u8]) -> Result<()> {
        let old_name = le16(&self.raw, 28) as usize;
        let old_extra = le16(&self.raw, 30) as usize;
        let extra = strip_unicode_path(&self.raw[46 + old_name..46 + old_name + old_extra]);
        if name.len() > 0xFFFF {
            return Err(Error::Other("名字太长".into()));
        }
        let mut raw = self.raw[..46].to_vec();
        let flags = le16(&raw, 8) as u16 | 0x0800;
        raw[8..10].copy_from_slice(&flags.to_le_bytes());
        raw[28..30].copy_from_slice(&(name.len() as u16).to_le_bytes());
        raw[30..32].copy_from_slice(&(extra.len() as u16).to_le_bytes());
        raw.extend_from_slice(name);
        raw.extend_from_slice(&extra);
        raw.extend_from_slice(&self.raw[46 + old_name + old_extra..]);
        self.raw = raw;
        self.zip64_pos = if le32(&self.raw, 42) == 0xFFFF_FFFF { zip64_offset_pos(&self.raw) } else { None };
        Ok(())
    }

    /// 写入新的本地文件头偏移。4 字节放不下时改用 zip64 扩展。
    fn set_offset(&mut self, offset: u64) -> Result<()> {
        if let Some(at) = self.zip64_pos {
            self.raw[at..at + 8].copy_from_slice(&offset.to_le_bytes());
            return Ok(());
        }
        if offset < 0xFFFF_FFFF {
            self.raw[42..46].copy_from_slice(&(offset as u32).to_le_bytes());
            return Ok(());
        }
        let name_len = le16(&self.raw, 28) as usize;
        let extra_len = le16(&self.raw, 30) as usize;
        let extra_end = 46 + name_len + extra_len;
        // 已有 zip64 扩展就把偏移接在它后面，没有就新加一个
        let mut q = 46 + name_len;
        let mut existing = None;
        while q + 4 <= extra_end {
            let size = le16(&self.raw, q + 2) as usize;
            if le16(&self.raw, q) == 1 {
                existing = Some((q, size));
                break;
            }
            q += 4 + size;
        }
        let (at, grow) = match existing {
            Some((q, size)) => {
                self.raw[q + 2..q + 4].copy_from_slice(&((size + 8) as u16).to_le_bytes());
                let at = q + 4 + size;
                self.raw.splice(at..at, offset.to_le_bytes());
                (at, 8)
            }
            None => {
                let mut field = vec![1, 0, 8, 0];
                field.extend_from_slice(&offset.to_le_bytes());
                self.raw.splice(extra_end..extra_end, field);
                (extra_end + 4, 12)
            }
        };
        if extra_len + grow > 0xFFFF {
            return Err(irregular());
        }
        self.raw[30..32].copy_from_slice(&((extra_len + grow) as u16).to_le_bytes());
        self.raw[42..46].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
        let need = (le16(&self.raw, 6) as u16).max(45);
        self.raw[6..8].copy_from_slice(&need.to_le_bytes());
        self.zip64_pos = Some(at);
        Ok(())
    }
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

/// 读出来的一个 zip：中央目录记录，以及每个条目在文件里占的范围。
struct Parsed {
    file: File,
    records: Vec<Central>,
    /// 每个条目的结束位置：物理位置上下一个条目的开头（最后一个到中央目录）
    ends: Vec<u64>,
    /// 条目按物理位置排的顺序
    order: Vec<usize>,
    /// 第一个条目之前的内容（比如自解压程序）有多长
    prefix: u64,
    comment: Vec<u8>,
}

fn parse(path: &Path) -> Result<Parsed> {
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
        let raw = cd[p..end].to_vec();
        let mut offset = le32(&raw, 42);
        let mut zip64_pos = None;
        if offset == 0xFFFF_FFFF {
            let at = zip64_offset_pos(&raw).ok_or_else(irregular)?;
            offset = le64(&raw, at);
            zip64_pos = Some(at);
        }
        records.push(Central { raw, offset, zip64_pos });
        p = end;
    }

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
    let prefix = order.first().map(|&i| records[i].offset).unwrap_or(0);
    Ok(Parsed { file: f, records, ends, order, prefix, comment })
}

/// 对一个 zip 做的修改。序号都是中央目录里的序号。
#[derive(Default)]
pub(super) struct Edit<'a> {
    /// 要删掉的条目
    pub remove: HashSet<usize>,
    /// 要改名的条目和它们的新名字（包内完整路径，目录以 `/` 结尾）
    pub rename: HashMap<usize, String>,
    /// 另一个 zip，它的条目全部接到后面
    pub append: Option<&'a Path>,
}

struct Copier<'a> {
    out: BufWriter<File>,
    pos: u64,
    buf: Vec<u8>,
    ctl: &'a Control,
}

impl Copier<'_> {
    fn copy(&mut self, from: &mut File, start: u64, end: u64) -> Result<()> {
        from.seek(SeekFrom::Start(start))?;
        let mut left = end - start;
        while left > 0 {
            self.ctl.check()?;
            let want = left.min(self.buf.len() as u64) as usize;
            from.read_exact(&mut self.buf[..want]).map_err(from_io)?;
            self.out.write_all(&self.buf[..want])?;
            left -= want as u64;
            self.pos += want as u64;
            self.ctl.advance(want as u64);
        }
        Ok(())
    }

    fn write(&mut self, bytes: &[u8]) -> Result<()> {
        self.out.write_all(bytes)?;
        self.pos += bytes.len() as u64;
        Ok(())
    }

    /// 抄一个条目，但把本地文件头里的名字换掉。数据部分原样照抄。
    fn copy_renamed(&mut self, from: &mut File, start: u64, end: u64, name: &[u8]) -> Result<()> {
        let mut fixed = [0u8; 30];
        from.seek(SeekFrom::Start(start))?;
        from.read_exact(&mut fixed).map_err(from_io)?;
        let old_name = le16(&fixed, 26);
        let mut extra = vec![0u8; le16(&fixed, 28) as usize];
        from.seek(SeekFrom::Start(start + 30 + old_name))?;
        from.read_exact(&mut extra).map_err(from_io)?;
        let data = start + 30 + old_name + extra.len() as u64;
        if data > end {
            return Err(irregular());
        }
        let extra = strip_unicode_path(&extra);
        let flags = le16(&fixed, 6) as u16 | 0x0800;
        fixed[6..8].copy_from_slice(&flags.to_le_bytes());
        fixed[26..28].copy_from_slice(&(name.len() as u16).to_le_bytes());
        fixed[28..30].copy_from_slice(&(extra.len() as u16).to_le_bytes());
        self.write(&fixed)?;
        self.write(name)?;
        self.write(&extra)?;
        self.copy(from, data, end)
    }
}

/// 按 `edit` 修改 `path` 这个 zip。新内容先写到旁边的临时文件，全部写完才替换原文件。
pub(super) fn rewrite(path: &Path, edit: &Edit, ctl: &Control) -> Result<()> {
    let mut main = parse(path)?;
    let mut extra = match edit.append {
        Some(p) => Some(parse(p)?),
        None => None,
    };
    let kept_bytes: u64 =
        main.order.iter().filter(|i| !edit.remove.contains(i)).map(|&i| main.ends[i] - main.records[i].offset).sum();
    let added_bytes: u64 =
        extra.as_ref().map(|x| x.order.iter().map(|&i| x.ends[i] - x.records[i].offset).sum()).unwrap_or(0);
    ctl.set_total(main.prefix + kept_bytes + added_bytes);

    let temp = TempPath::beside(path);
    let out = BufWriter::with_capacity(1 << 20, File::create(&temp.0)?);
    let mut w = Copier { out, pos: 0, buf: vec![0u8; 1 << 20], ctl };
    w.copy(&mut main.file, 0, main.prefix)?;
    for &i in &main.order {
        if edit.remove.contains(&i) {
            continue;
        }
        let (start, end) = (main.records[i].offset, main.ends[i]);
        let at = w.pos;
        match edit.rename.get(&i) {
            Some(name) => {
                w.copy_renamed(&mut main.file, start, end, name.as_bytes())?;
                main.records[i].rename(name.as_bytes())?;
            }
            None => w.copy(&mut main.file, start, end)?,
        }
        main.records[i].set_offset(at)?;
    }
    if let Some(x) = extra.as_mut() {
        for &i in &x.order {
            let at = w.pos;
            w.copy(&mut x.file, x.records[i].offset, x.ends[i])?;
            x.records[i].set_offset(at)?;
        }
    }

    let cd_start = w.pos;
    let mut kept = 0u64;
    let main_records = main.records.iter().enumerate().filter(|(i, _)| !edit.remove.contains(i)).map(|(_, r)| r);
    for rec in main_records.chain(extra.iter().flat_map(|x| x.records.iter())) {
        w.out.write_all(&rec.raw)?;
        w.pos += rec.raw.len() as u64;
        kept += 1;
    }
    let (mut out, pos) = (w.out, w.pos);
    let comment = main.comment;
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
