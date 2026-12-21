//! tar 读取（ustar、pax 扩展头、GNU 长文件名），外面可以套 gzip / bzip2 / xz / zstd。
//!
//! 也处理「不是 tar 的单个压缩文件」（如 `notes.txt.gz`）：当作只有一个条目的压缩包。
pub mod writer;

use crate::encoding;
use crate::error::{from_io, Error, Result};
use crate::model::*;
use crate::source::Source;
use crate::stream::{self, Codec};
use std::io::{Read, Seek, SeekFrom};

const BLOCK: usize = 512;

/// 头部里的数字字段：八进制文本，或最高位为 1 的二进制大端数。
fn parse_number(field: &[u8]) -> u64 {
    if field.first().map(|b| b & 0x80 != 0).unwrap_or(false) {
        let mut v: u64 = (field[0] & 0x7f) as u64;
        for &b in &field[1..] {
            v = (v << 8) | b as u64;
        }
        return v;
    }
    let mut v: u64 = 0;
    for &b in field {
        match b {
            b'0'..=b'7' => v = (v << 3) | (b - b'0') as u64,
            b' ' if v == 0 => {}
            _ => break,
        }
    }
    v
}

fn field_str(field: &[u8]) -> &[u8] {
    let end = field.iter().position(|b| *b == 0).unwrap_or(field.len());
    &field[..end]
}

/// 校验和：把校验和字段当作 8 个空格，其余字节相加。
fn checksum_ok(block: &[u8]) -> bool {
    let stored = parse_number(&block[148..156]);
    let mut sum: u64 = 0;
    for (i, &b) in block.iter().enumerate() {
        sum += if (148..156).contains(&i) { b' ' as u64 } else { b as u64 };
    }
    sum == stored
}

/// 开头 512 字节看起来像不像 tar 头。
pub fn looks_like_tar(block: &[u8]) -> bool {
    block.len() >= BLOCK && block[..BLOCK].iter().any(|b| *b != 0) && checksum_ok(&block[..BLOCK])
}

/// 解析 pax 扩展头里的「长度 键=值\n」记录。
fn parse_pax(data: &[u8]) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    let mut pos = 0;
    while pos < data.len() {
        let Some(sp) = data[pos..].iter().position(|b| *b == b' ') else { break };
        let Ok(len) = std::str::from_utf8(&data[pos..pos + sp]).unwrap_or("").parse::<usize>() else { break };
        if len == 0 || pos + len > data.len() {
            break;
        }
        let record = &data[pos + sp + 1..pos + len];
        let record = record.strip_suffix(b"\n").unwrap_or(record);
        if let Some(eq) = record.iter().position(|b| *b == b'=') {
            out.push((String::from_utf8_lossy(&record[..eq]).into_owned(), record[eq + 1..].to_vec()));
        }
        pos += len;
    }
    out
}

/// 扫描时收集到的一个条目。
struct Scanned {
    entry: Entry,
    /// 数据在（解压后的）tar 流里的偏移
    data_offset: u64,
    /// 这个条目在流里占的范围：从它的第一个头块（含前面的长名、pax 扩展头）到数据区结束
    span: (u64, u64),
    raw_name: Vec<u8>,
    raw_link: Vec<u8>,
    /// 名字来自 pax（一定是 UTF-8），不用猜编码
    utf8: bool,
    hardlink: bool,
}

/// 读满缓冲区；流正常结束时返回已读到的字节数。
fn read_full(r: &mut dyn Read, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        let n = r.read(&mut buf[filled..])?;
        if n == 0 {
            break;
        }
        filled += n;
    }
    Ok(filled)
}

/// 丢弃 n 字节。
fn skip(r: &mut dyn Read, mut n: u64, ctl: &Control) -> Result<()> {
    let mut buf = vec![0u8; 256 * 1024];
    while n > 0 {
        ctl.check()?;
        let want = n.min(buf.len() as u64) as usize;
        let got = r.read(&mut buf[..want]).map_err(from_io)?;
        if got == 0 {
            return Err(Error::corrupt("tar 数据提前结束"));
        }
        n -= got as u64;
    }
    Ok(())
}

/// 顺序扫一遍 tar 流，列出全部条目。
fn scan(r: &mut dyn Read, ctl: &Control) -> Result<Vec<Scanned>> {
    let mut out: Vec<Scanned> = Vec::new();
    let mut pos: u64 = 0;
    let mut block = [0u8; BLOCK];
    let mut long_name: Option<Vec<u8>> = None;
    let mut long_link: Option<Vec<u8>> = None;
    let mut pax: Vec<(String, Vec<u8>)> = Vec::new();
    let mut pax_global: Vec<(String, Vec<u8>)> = Vec::new();
    // 当前条目的扩展头从哪里开始；没有扩展头时就是它自己的头块
    let mut member_start: Option<u64> = None;
    loop {
        ctl.check()?;
        let got = read_full(r, &mut block).map_err(from_io)?;
        if got == 0 {
            break;
        }
        if got < BLOCK {
            if out.is_empty() {
                return Err(Error::corrupt("tar 头不完整"));
            }
            break;
        }
        pos += BLOCK as u64;
        if block.iter().all(|b| *b == 0) {
            // 全零块是结束标记；后面可能还有填充，直接停
            break;
        }
        if !checksum_ok(&block) {
            if out.is_empty() {
                return Err(Error::corrupt("tar 头校验和不对"));
            }
            break;
        }
        let size = parse_number(&block[124..136]);
        let padded = size.div_ceil(BLOCK as u64) * BLOCK as u64;
        let typeflag = block[156];
        match typeflag {
            b'L' | b'K' | b'x' | b'g' => {
                if typeflag != b'g' && member_start.is_none() {
                    member_start = Some(pos - BLOCK as u64);
                }
                if size > 16 << 20 {
                    return Err(Error::corrupt("tar 扩展头过大"));
                }
                let mut data = vec![0u8; padded as usize];
                r.read_exact(&mut data).map_err(from_io)?;
                pos += padded;
                data.truncate(size as usize);
                match typeflag {
                    b'L' => long_name = Some(field_str(&data).to_vec()),
                    b'K' => long_link = Some(field_str(&data).to_vec()),
                    b'x' => pax = parse_pax(&data),
                    _ => pax_global = parse_pax(&data),
                }
                continue;
            }
            _ => {}
        }
        let pax_get = |key: &str| {
            pax.iter().chain(pax_global.iter()).find(|(k, _)| k == key).map(|(_, v)| v.clone())
        };
        let mut utf8 = false;
        let raw_name = if let Some(p) = pax_get("path") {
            utf8 = true;
            p
        } else if let Some(n) = long_name.take() {
            n
        } else {
            let name = field_str(&block[0..100]);
            let prefix = if &block[257..262] == b"ustar" && block[263] != b' ' { field_str(&block[345..500]) } else { &[] };
            if prefix.is_empty() {
                name.to_vec()
            } else {
                let mut v = prefix.to_vec();
                v.push(b'/');
                v.extend_from_slice(name);
                v
            }
        };
        let raw_link = pax_get("linkpath").or_else(|| long_link.take()).unwrap_or_else(|| field_str(&block[157..257]).to_vec());
        let real_size = pax_get("size").and_then(|v| String::from_utf8_lossy(&v).parse::<u64>().ok()).unwrap_or(size);
        let real_padded = real_size.div_ceil(BLOCK as u64) * BLOCK as u64;
        let mtime = pax_get("mtime")
            .and_then(|v| String::from_utf8_lossy(&v).split('.').next().and_then(|s| s.parse::<i64>().ok()))
            .unwrap_or(parse_number(&block[136..148]) as i64);
        let mode = parse_number(&block[100..108]) as u32 & 0o7777;
        let start = member_start.take().unwrap_or(pos - BLOCK as u64);
        pax.clear();
        long_name = None;
        long_link = None;

        let (is_dir, is_symlink, hardlink, has_data, keep) = match typeflag {
            b'0' | 0 | b'7' => (raw_name.ends_with(b"/"), false, false, true, true),
            b'5' => (true, false, false, false, true),
            b'2' => (false, true, false, false, true),
            b'1' => (false, true, true, false, true),
            // 设备、管道等特殊文件不落盘；其他未知类型按普通文件对待
            b'3' | b'4' | b'6' | b'V' => (false, false, false, false, false),
            _ => (false, false, false, true, true),
        };
        if keep {
            out.push(Scanned {
                entry: Entry {
                    index: out.len(),
                    path: String::new(),
                    is_dir,
                    is_symlink,
                    link_target: None,
                    size: if has_data && !is_dir { real_size } else { 0 },
                    packed_size: if has_data && !is_dir { real_size } else { 0 },
                    mtime: Some(mtime),
                    encrypted: false,
                    crc32: None,
                    mode: Some(match (is_dir, is_symlink) {
                        (true, _) => 0o040000 | mode,
                        (_, true) => 0o120000 | mode,
                        _ => 0o100000 | mode,
                    }),
                    method: String::new(),
                },
                data_offset: pos,
                span: (start, pos),
                raw_name,
                raw_link,
                utf8,
                hardlink,
            });
        }
        // 只有带数据的类型后面跟着数据区（链接、目录等的 size 字段不可信，不按它跳）
        let skip_len = if has_data { real_padded } else { 0 };
        if skip_len > 0 {
            skip(r, skip_len, ctl)?;
            pos += skip_len;
        }
        if keep {
            if let Some(last) = out.last_mut() {
                last.span.1 = pos;
            }
        }
    }
    Ok(out)
}

/// 从 from（包内文件路径）所在目录指向 to（包内路径）的相对路径，用来把硬链接改成符号链接。
fn relative_link(from: &str, to: &str) -> String {
    let from_dir: Vec<&str> = from.split('/').collect();
    let from_dir = &from_dir[..from_dir.len().saturating_sub(1)];
    let to_parts: Vec<&str> = to.split('/').collect();
    let common = from_dir.iter().zip(to_parts.iter()).take_while(|(a, b)| a == b).count();
    let mut parts: Vec<&str> = vec![".."; from_dir.len() - common];
    parts.extend_from_slice(&to_parts[common..]);
    parts.join("/")
}

pub struct TarBackend {
    source: Source,
    codec: Codec,
    info: ArchiveInfo,
    entries: Vec<Entry>,
    offsets: Vec<u64>,
    /// 每个可见条目在 tar 流里占的范围
    spans: Vec<(u64, u64)>,
    /// 被隐藏的元数据条目：路径和范围
    hidden: Vec<(String, (u64, u64))>,
}

impl TarBackend {
    pub fn open(source: Source, codec: Codec, opts: &OpenOptions, ctl: &Control) -> Result<TarBackend> {
        let mut reader = stream::decoder(codec, source.reader())?;
        let scanned = scan(&mut *reader, ctl)?;
        drop(reader);
        let undecided: Vec<&[u8]> = scanned.iter().filter(|s| !s.utf8).map(|s| s.raw_name.as_slice()).collect();
        let (label, detected) = match &opts.encoding {
            Some(l) => (encoding::CHOICES.iter().find(|c| c.0.eq_ignore_ascii_case(l)).map(|c| c.0).unwrap_or("UTF-8"), false),
            None => encoding::detect(&undecided, &opts.prefer_encoding),
        };
        let mut entries = Vec::with_capacity(scanned.len());
        let mut offsets = Vec::with_capacity(scanned.len());
        let mut spans = Vec::with_capacity(scanned.len());
        for s in scanned {
            let decode = |raw: &[u8]| if s.utf8 { String::from_utf8_lossy(raw).into_owned() } else { encoding::decode_with(label, raw) };
            let mut e = s.entry;
            let name = decode(&s.raw_name);
            e.path = normalize_path(&name, false).unwrap_or_else(|| sanitize_path(&name, false));
            if e.is_symlink {
                let target = decode(&s.raw_link);
                e.link_target = Some(if s.hardlink {
                    let t = normalize_path(&target, false).unwrap_or_default();
                    relative_link(&e.path, &t)
                } else {
                    target
                });
            }
            offsets.push(s.data_offset);
            spans.push(s.span);
            entries.push(e);
        }
        let names: std::collections::HashSet<String> = entries.iter().map(|e| e.path.clone()).collect();
        let hidden: Vec<(String, (u64, u64))> = entries
            .iter()
            .filter(|e| !e.path.is_empty() && is_mac_metadata(&e.path, &|p| names.contains(p)))
            .map(|e| (e.path.clone(), spans[e.index]))
            .collect();
        entries.retain(|e| !e.path.is_empty() && !is_mac_metadata(&e.path, &|p| names.contains(p)));
        // retain 可能删掉了空名条目，重排下标并同步偏移表
        if entries.len() != offsets.len() {
            let keep: Vec<usize> = entries.iter().map(|e| e.index).collect();
            offsets = keep.iter().map(|&i| offsets[i]).collect();
            spans = keep.iter().map(|&i| spans[i]).collect();
        }
        for (i, e) in entries.iter_mut().enumerate() {
            e.index = i;
        }
        let format = match codec {
            Codec::None => Format::Tar,
            Codec::Gz => Format::TarGz,
            Codec::Bz2 => Format::TarBz2,
            Codec::Xz => Format::TarXz,
            Codec::Zst => Format::TarZst,
        };
        let info = ArchiveInfo {
            format,
            encoding: label.to_string(),
            encoding_detected: detected,
            solid: codec != Codec::None,
            encrypted: false,
            volumes: source.parts.len(),
            comment: String::new(),
        };
        Ok(TarBackend { source, codec, info, entries, offsets, spans, hidden })
    }
}

impl Backend for TarBackend {
    fn info(&self) -> &ArchiveInfo {
        &self.info
    }
    fn can_delete(&self) -> bool {
        self.source.parts.len() == 1
    }
    /// 把 tar 流过一遍，跳过被删条目占的那几段，其余原样写出（压缩的 tar 会重新压一遍）。
    /// 留下的条目连同属主、权限、硬链接这些信息都不变。
    fn delete(&mut self, indices: &[usize], ctl: &Control) -> Result<()> {
        if !self.can_delete() {
            return Err(Error::Unsupported("分卷的 tar 不能直接修改".into()));
        }
        let removed: Vec<&Entry> = indices.iter().filter_map(|&i| self.entries.get(i)).collect();
        let mut cuts: Vec<(u64, u64)> = indices.iter().filter_map(|&i| self.spans.get(i).copied()).collect();
        cuts.extend(self.hidden.iter().filter(|(path, _)| metadata_follows(path, &removed)).map(|(_, span)| *span));
        cuts.sort();
        let path = self.source.parts[0].0.clone();
        let temp = crate::archive::TempPath::beside(&path);
        let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
        let out = std::io::BufWriter::with_capacity(1 << 20, std::fs::File::create(&temp.0)?);
        let mut enc = stream::encoder(self.codec, out, 5, threads)?;
        let mut reader = stream::decoder(self.codec, self.source.reader())?;
        // 进度按读了多少压缩包来算：解压后的总长度事先不知道
        ctl.set_total(self.entries.iter().map(|e| e.size).sum::<u64>().max(1));
        let mut buf = vec![0u8; 256 * 1024];
        let mut pos = 0u64;
        let mut next = 0usize;
        loop {
            ctl.check()?;
            while next < cuts.len() && cuts[next].1 <= pos {
                next += 1;
            }
            // 这一段到下一个要删的范围为止；正处在要删的范围里就丢弃
            let (limit, dropping) = match cuts.get(next) {
                Some(&(start, end)) if start <= pos => (end - pos, true),
                Some(&(start, _)) => (start - pos, false),
                None => (u64::MAX, false),
            };
            let want = limit.min(buf.len() as u64) as usize;
            let got = reader.read(&mut buf[..want]).map_err(from_io)?;
            if got == 0 {
                break;
            }
            if !dropping {
                std::io::Write::write_all(&mut enc, &buf[..got])?;
            }
            pos += got as u64;
            ctl.advance(got as u64);
        }
        drop(reader);
        let mut out = enc.finish()?;
        std::io::Write::flush(&mut out)?;
        let file = out.into_inner().map_err(|e| Error::Io(e.into_error()))?;
        file.sync_all()?;
        drop(file);
        crate::archive::replace_file(temp, &path)
    }
    fn entries(&self) -> &[Entry] {
        &self.entries
    }
    fn extract(&mut self, indices: &[usize], sink: &mut dyn EntrySink, ctl: &Control) -> Result<()> {
        // 按数据在流里的先后顺序处理，压缩的 tar 只需顺序解一遍
        let mut order: Vec<usize> = indices.to_vec();
        order.sort_by_key(|&i| self.offsets[i]);
        let mut plain = (self.codec == Codec::None).then(|| self.source.reader());
        let mut packed = if self.codec == Codec::None { None } else { Some(stream::decoder(self.codec, self.source.reader())?) };
        let mut pos: u64 = 0;
        for i in order {
            ctl.check()?;
            let entry = self.entries[i].clone();
            ctl.set_current(&entry.path);
            let wanted = sink.begin(&entry)?;
            if !wanted {
                continue;
            }
            if entry.is_dir || entry.is_symlink || entry.size == 0 {
                sink.end(&entry)?;
                continue;
            }
            let (n, _) = if let Some(r) = plain.as_mut() {
                r.seek(SeekFrom::Start(self.offsets[i]))?;
                pump(&mut r.take(entry.size), Some(sink), ctl)?
            } else {
                let r = packed.as_mut().unwrap();
                skip(&mut **r, self.offsets[i] - pos, ctl)?;
                let res = pump(&mut r.take(entry.size), Some(sink), ctl)?;
                pos = self.offsets[i] + res.0;
                res
            };
            if n != entry.size {
                return Err(Error::Corrupt(format!("{}：数据不完整", entry.path)));
            }
            sink.end(&entry)?;
        }
        Ok(())
    }
}

/// 单个压缩文件（不是 tar）：当作只有一个条目的包。
pub struct SingleBackend {
    source: Source,
    codec: Codec,
    info: ArchiveInfo,
    entries: Vec<Entry>,
}

impl SingleBackend {
    pub fn open(source: Source, codec: Codec) -> Result<SingleBackend> {
        let file_name = source.first_path().file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let lower = file_name.to_ascii_lowercase();
        let mut name = file_name.clone();
        for ext in [".gz", ".bz2", ".xz", ".zst", ".001"] {
            if lower.ends_with(ext) && name.len() > ext.len() {
                name.truncate(name.len() - ext.len());
                break;
            }
        }
        if name == file_name {
            name.push_str(".out");
        }
        let mtime = std::fs::metadata(source.first_path())
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64);
        // gzip 末尾 4 字节是原始大小（对 4 GB 取模）；其他格式不解一遍就不知道大小
        let mut size = 0u64;
        if codec == Codec::Gz && source.total >= 18 {
            let mut r = source.reader();
            let mut tail = [0u8; 4];
            r.seek(SeekFrom::Start(source.total - 4))?;
            r.read_exact(&mut tail)?;
            size = u32::from_le_bytes(tail) as u64;
        }
        let format = match codec {
            Codec::Gz => Format::Gz,
            Codec::Bz2 => Format::Bz2,
            Codec::Xz => Format::Xz,
            _ => Format::Zst,
        };
        let entry = Entry {
            index: 0,
            path: name,
            size,
            packed_size: source.total,
            mtime,
            method: format.label().to_string(),
            ..Default::default()
        };
        let info = ArchiveInfo {
            format,
            encoding: "UTF-8".into(),
            encoding_detected: false,
            solid: false,
            encrypted: false,
            volumes: source.parts.len(),
            comment: String::new(),
        };
        Ok(SingleBackend { source, codec, info, entries: vec![entry] })
    }
}

impl Backend for SingleBackend {
    fn info(&self) -> &ArchiveInfo {
        &self.info
    }
    fn entries(&self) -> &[Entry] {
        &self.entries
    }
    fn extract(&mut self, indices: &[usize], sink: &mut dyn EntrySink, ctl: &Control) -> Result<()> {
        if indices.is_empty() {
            return Ok(());
        }
        let entry = self.entries[0].clone();
        ctl.set_current(&entry.path);
        if !sink.begin(&entry)? {
            return Ok(());
        }
        let mut r = stream::decoder(self.codec, self.source.reader())?;
        pump(&mut *r, Some(sink), ctl)?;
        sink.end(&entry)
    }
}
