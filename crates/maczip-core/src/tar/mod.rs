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
    /// 被隐藏的元数据条目：路径、范围、数据区开始的位置、是不是目录
    hidden: Vec<(String, (u64, u64), u64, bool)>,
    /// 硬链接条目指向的包内路径（其他条目是 None），改名时要跟着改
    hardlinks: Vec<Option<String>>,
}

/// 对 tar 流里一段内容的修改。
enum Change {
    /// 整段丢掉
    Drop,
    /// 这一段是某个条目数据区之前的头块，换掉里面的路径和（硬链接的）链接目标
    Retarget { path: Option<Vec<u8>>, link: Option<Vec<u8>> },
}

struct Patch {
    start: u64,
    end: u64,
    change: Change,
}

/// 重新计算并写入头块的校验和。
fn set_checksum(h: &mut [u8]) {
    h[148..156].copy_from_slice(b"        ");
    let sum: u64 = h[..BLOCK].iter().map(|b| *b as u64).sum();
    h[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
}

/// 改写一个条目数据区之前的全部头块（GNU 长名头、pax 扩展头和它自己的头）。
///
/// 新名字放得进 100 字节的名字字段就直接写进去；放不下，或者这个包的文件名不是 UTF-8
/// 而新名字里有非 ASCII 字符，就再加一条 pax 的 path 记录（pax 规定是 UTF-8，各家工具都认）。
/// 旧的长名头和 pax 里的旧路径要去掉，否则读的时候会盖过新名字。其他扩展信息原样保留。
fn retarget_headers(region: &[u8], path: Option<&[u8]>, link: Option<&[u8]>, force_pax: bool) -> Result<Vec<u8>> {
    let bad = || Error::corrupt("tar 头的结构不对，不能改名");
    let mut kept: Vec<u8> = Vec::new();
    let mut pax: Vec<(String, Vec<u8>)> = Vec::new();
    let mut pax_header: Option<[u8; BLOCK]> = None;
    let mut at = 0;
    let mut main: Option<[u8; BLOCK]> = None;
    while at + BLOCK <= region.len() {
        let block: [u8; BLOCK] = region[at..at + BLOCK].try_into().unwrap();
        let typeflag = block[156];
        if !matches!(typeflag, b'L' | b'K' | b'x' | b'g') {
            if at + BLOCK != region.len() {
                return Err(bad());
            }
            main = Some(block);
            break;
        }
        let size = parse_number(&block[124..136]) as usize;
        let end = at + BLOCK + size.div_ceil(BLOCK) * BLOCK;
        if end > region.len() {
            return Err(bad());
        }
        match typeflag {
            b'L' if path.is_some() => {}
            b'K' if link.is_some() => {}
            b'x' => {
                pax = parse_pax(&region[at + BLOCK..at + BLOCK + size]);
                pax_header = Some(block);
            }
            _ => kept.extend_from_slice(&region[at..end]),
        }
        at = end;
    }
    let mut main = main.ok_or_else(bad)?;
    let posix = &main[257..263] == b"ustar\0";
    if let Some(path) = path {
        pax.retain(|(k, _)| k != "path");
        main[..100].fill(0);
        if posix {
            main[345..500].fill(0);
        }
        // prefix 字段只有 POSIX ustar 头才有；GNU 头那块地方放的是别的东西
        match writer::split_name(path).filter(|(prefix, _)| posix || prefix.is_empty()) {
            Some((prefix, name)) => {
                main[..name.len()].copy_from_slice(name);
                main[345..345 + prefix.len()].copy_from_slice(prefix);
                if force_pax && !path.is_ascii() {
                    pax.push(("path".into(), path.to_vec()));
                }
            }
            None => {
                let n = path.len().min(100);
                main[..n].copy_from_slice(&path[..n]);
                pax.push(("path".into(), path.to_vec()));
            }
        }
    }
    if let Some(link) = link {
        pax.retain(|(k, _)| k != "linkpath");
        main[157..257].fill(0);
        let n = link.len().min(100);
        main[157..157 + n].copy_from_slice(&link[..n]);
        if link.len() > 100 || (force_pax && !link.is_ascii()) {
            pax.push(("linkpath".into(), link.to_vec()));
        }
    }
    set_checksum(&mut main);

    let mut out = kept;
    if !pax.is_empty() {
        let mut data = Vec::new();
        for (key, value) in &pax {
            data.extend(writer::pax_record(key, value));
        }
        let mut h = pax_header.unwrap_or_else(|| {
            writer::header(b"PaxHeader", &[], 0o644, 0, parse_number(&main[136..148]) as i64, b'x', &[])
        });
        writer::put_octal(&mut h[124..136], data.len() as u64);
        set_checksum(&mut h);
        out.extend_from_slice(&h);
        out.extend_from_slice(&data);
        out.resize(out.len() + (BLOCK - data.len() % BLOCK) % BLOCK, 0);
    }
    out.extend_from_slice(&main);
    Ok(out)
}

impl TarBackend {
    /// 删掉这些条目（连同跟着它们的隐藏元数据条目）要丢弃的范围。
    fn cuts(&self, indices: &[usize]) -> Vec<Patch> {
        let removed: Vec<&Entry> = indices.iter().filter_map(|&i| self.entries.get(i)).collect();
        let mut spans: Vec<(u64, u64)> = indices.iter().filter_map(|&i| self.spans.get(i).copied()).collect();
        spans.extend(self.hidden.iter().filter(|(path, ..)| metadata_follows(path, &removed)).map(|(_, span, ..)| *span));
        spans.into_iter().map(|(start, end)| Patch { start, end, change: Change::Drop }).collect()
    }

    /// 把 tar 流过一遍并应用修改，写到旁边的临时文件，成功后替换原文件。
    /// `append` 不为空时，原来的内容只抄到最后一个条目为止，然后接着写这些新文件。
    fn rewrite(&mut self, mut patches: Vec<Patch>, append: Option<&[InputItem]>, ctl: &Control) -> Result<()> {
        if self.source.parts.len() != 1 {
            return Err(Error::Unsupported("分卷的 tar 不能直接修改".into()));
        }
        patches.sort_by_key(|p| p.start);
        let force_pax = !self.info.encoding.eq_ignore_ascii_case("UTF-8");
        let content_end = self.spans.iter().map(|s| s.1).chain(self.hidden.iter().map(|h| h.1 .1)).max().unwrap_or(0);
        let stop = append.map(|_| content_end);
        let path = self.source.parts[0].0.clone();
        let temp = crate::archive::TempPath::beside(&path);
        let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
        let out = std::io::BufWriter::with_capacity(1 << 20, std::fs::File::create(&temp.0)?);
        let mut enc = stream::encoder(self.codec, out, 5, threads)?;
        let mut reader = stream::decoder(self.codec, self.source.reader())?;
        // 解压后的总长度事先不知道，进度按文件内容的大小来算
        let added: u64 = append.map(|items| items.iter().map(|i| i.size).sum()).unwrap_or(0);
        ctl.set_total((self.entries.iter().map(|e| e.size).sum::<u64>() + added).max(1));
        let mut buf = vec![0u8; 256 * 1024];
        let mut pos = 0u64;
        let mut next = 0usize;
        loop {
            ctl.check()?;
            while next < patches.len() && patches[next].end <= pos {
                next += 1;
            }
            if stop.is_some_and(|s| pos >= s) {
                break;
            }
            if let Some(Patch { start, end, change: Change::Retarget { path, link } }) = patches.get(next) {
                if *start == pos {
                    let mut region = vec![0u8; (end - start) as usize];
                    reader.read_exact(&mut region).map_err(from_io)?;
                    let fresh = retarget_headers(&region, path.as_deref(), link.as_deref(), force_pax)?;
                    std::io::Write::write_all(&mut enc, &fresh)?;
                    pos = *end;
                    next += 1;
                    continue;
                }
            }
            // 这一段到下一处修改为止；正处在要删的范围里就丢弃
            let (limit, dropping) = match patches.get(next) {
                Some(p) if p.start <= pos => (p.end - pos, true),
                Some(p) => (p.start - pos, false),
                None => (u64::MAX, false),
            };
            let limit = limit.min(stop.map(|s| s - pos).unwrap_or(u64::MAX));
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
        if let Some(items) = append {
            // 原来的内容没有抄满整块时先补齐，新条目的头必须落在 512 字节的边界上
            let rem = (pos % BLOCK as u64) as usize;
            if rem != 0 {
                std::io::Write::write_all(&mut enc, &[0u8; BLOCK][..BLOCK - rem])?;
            }
            writer::write_tar(&mut enc, items, ctl)?;
        }
        let mut out = enc.finish()?;
        std::io::Write::flush(&mut out)?;
        let file = out.into_inner().map_err(|e| Error::Io(e.into_error()))?;
        file.sync_all()?;
        drop(file);
        crate::archive::replace_file(temp, &path)
    }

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
        let mut hardlinks = Vec::with_capacity(scanned.len());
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
            hardlinks.push(s.hardlink.then(|| normalize_path(&decode(&s.raw_link), false).unwrap_or_default()));
            offsets.push(s.data_offset);
            spans.push(s.span);
            entries.push(e);
        }
        let names: std::collections::HashSet<String> = entries.iter().map(|e| e.path.clone()).collect();
        let hidden: Vec<(String, (u64, u64), u64, bool)> = entries
            .iter()
            .filter(|e| !e.path.is_empty() && is_mac_metadata(&e.path, &|p| names.contains(p)))
            .map(|e| (e.path.clone(), spans[e.index], offsets[e.index], e.is_dir))
            .collect();
        entries.retain(|e| !e.path.is_empty() && !is_mac_metadata(&e.path, &|p| names.contains(p)));
        // retain 可能删掉了空名条目，重排下标并同步偏移表
        if entries.len() != offsets.len() {
            let keep: Vec<usize> = entries.iter().map(|e| e.index).collect();
            offsets = keep.iter().map(|&i| offsets[i]).collect();
            spans = keep.iter().map(|&i| spans[i]).collect();
            hardlinks = keep.iter().map(|&i| hardlinks[i].clone()).collect();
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
        Ok(TarBackend { source, codec, info, entries, offsets, spans, hidden, hardlinks })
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
        let patches = self.cuts(indices);
        self.rewrite(patches, None, ctl)
    }
    /// 改名只改写受影响条目的头块，数据原样照抄。指向它的硬链接一起改。
    fn rename(&mut self, path: &str, new_name: &str, ctl: &Control) -> Result<()> {
        let (old, new) = crate::archive::plan_rename(&self.entries, path, new_name)?;
        if old == new {
            return Ok(());
        }
        let mut patches = Vec::new();
        for (i, e) in self.entries.iter().enumerate() {
            let path = renamed(&e.path, &old, &new).map(|p| if e.is_dir { format!("{p}/") } else { p }.into_bytes());
            let link = self.hardlinks[i].as_deref().and_then(|t| renamed(t, &old, &new)).map(String::into_bytes);
            if path.is_some() || link.is_some() {
                patches.push(Patch { start: self.spans[i].0, end: self.offsets[i], change: Change::Retarget { path, link } });
            }
        }
        for (hidden, span, data, is_dir) in &self.hidden {
            if let Some(moved) = renamed_metadata(hidden, &old, &new) {
                let moved = if *is_dir { format!("{moved}/") } else { moved };
                let change = Change::Retarget { path: Some(moved.into_bytes()), link: None };
                patches.push(Patch { start: span.0, end: *data, change });
            }
        }
        self.rewrite(patches, None, ctl)
    }
    /// 原来的内容照抄到最后一个条目为止，被替换的旧条目跳过，新文件接在后面。
    fn add(&mut self, inputs: &[std::path::PathBuf], dest_dir: &str, ctl: &Control) -> Result<()> {
        let plan = crate::archive::plan_add(&self.entries, inputs, dest_dir, ctl)?;
        let patches = self.cuts(&plan.replaced);
        self.rewrite(patches, Some(&plan.items), ctl)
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
