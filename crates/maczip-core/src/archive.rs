//! 对外的统一入口：识别格式并打开、收集要压缩的文件、创建压缩包。
use crate::error::{Error, Result};
use crate::extract::{self, Conflict, ExtractOptions, ExtractReport};
use crate::model::*;
use crate::source::{Source, VolumeWriter};
use crate::stream::{self, Codec};
use crate::{tar, zip};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use unicode_normalization::UnicodeNormalization;

/// 打开一个压缩包。按内容识别格式，扩展名只在内容看不出来时参考。
pub fn open(path: &Path, opts: &OpenOptions, ctl: &Control) -> Result<Box<dyn Backend>> {
    let source = Source::open(path)?;
    let mut head = vec![0u8; 1024];
    let mut r = source.reader();
    let mut filled = 0;
    while filled < head.len() {
        let n = r.read(&mut head[filled..])?;
        if n == 0 {
            break;
        }
        filled += n;
    }
    head.truncate(filled);
    drop(r);

    if zip::sniff(&head) {
        return Ok(Box::new(zip::ZipBackend::open(source, opts)?));
    }
    if crate::sevenz::sniff(&head) {
        return Ok(Box::new(crate::sevenz::SevenZBackend::open(source, opts)?));
    }
    if crate::rar::sniff(&head) {
        return Ok(Box::new(crate::rar::RarBackend::open(path, opts)?));
    }
    let codec = Codec::sniff(&head);
    if codec != Codec::None {
        // 解开开头一小段，看里面是不是 tar
        let mut inner = stream::decoder(codec, source.reader())?;
        let mut block = [0u8; 512];
        let mut got = 0;
        while got < block.len() {
            match inner.read(&mut block[got..]) {
                Ok(0) => break,
                Ok(n) => got += n,
                Err(e) => return Err(crate::error::from_io(e)),
            }
        }
        drop(inner);
        if got == 512 && tar::looks_like_tar(&block) {
            return Ok(Box::new(tar::TarBackend::open(source, codec, opts, ctl)?));
        }
        return Ok(Box::new(tar::SingleBackend::open(source, codec)?));
    }
    if tar::looks_like_tar(&head) {
        return Ok(Box::new(tar::TarBackend::open(source, Codec::None, opts, ctl)?));
    }
    // 自解压的 zip：标记不在开头，但结尾记录在
    let lower = path.to_string_lossy().to_ascii_lowercase();
    if lower.ends_with(".zip") || lower.ends_with(".exe") || lower.ends_with(".jar") {
        if let Ok(b) = zip::ZipBackend::open(Source::open(path)?, opts) {
            return Ok(Box::new(b));
        }
    }
    Err(Error::UnknownFormat)
}

/// 压缩包去掉扩展名（含 `.tar.gz`、`.zip.001` 这类）后的名字。
pub fn archive_stem(path: &Path) -> String {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mut stem = name.as_str();
    let lower = name.to_ascii_lowercase();
    let mut lower = lower.as_str();
    // 分卷后缀
    // 按字节看结尾：名字里有中文时，倒数第 4 个字节可能落在一个字的中间，不能直接按它切字符串
    let tail = lower.as_bytes();
    if tail.len() > 4 && tail[tail.len() - 4] == b'.' && tail[tail.len() - 3..].iter().all(|b| b.is_ascii_digit()) {
        stem = &stem[..stem.len() - 4];
        lower = &lower[..lower.len() - 4];
    }
    for ext in [
        ".tar.gz", ".tar.bz2", ".tar.xz", ".tar.zst", ".tgz", ".tbz2", ".tbz", ".txz", ".tzst", ".zip", ".7z", ".rar", ".tar", ".gz", ".bz2",
        ".xz", ".zst", ".jar", ".cbz", ".cbr",
    ] {
        if lower.ends_with(ext) && lower.len() > ext.len() {
            stem = &stem[..stem.len() - ext.len()];
            break;
        }
    }
    // rar 的 .part1 分卷后缀
    if let Some(i) = stem.to_ascii_lowercase().rfind(".part") {
        if stem[i + 5..].bytes().all(|b| b.is_ascii_digit()) && i > 0 && stem.len() > i + 5 {
            stem = &stem[..i];
        }
    }
    stem.to_string()
}

/// 打开并解压整个包到目标目录。
pub fn extract_archive(path: &Path, open_opts: &OpenOptions, opts: &ExtractOptions, ctl: &Control) -> Result<ExtractReport> {
    let mut backend = open(path, open_opts, ctl)?;
    extract::extract_to_dir(backend.as_mut(), None, opts, ctl)
}

fn is_junk(name: &str) -> bool {
    name == ".DS_Store" || name == "__MACOSX" || name == ".localized" || name == "Icon\r"
}

fn mtime_of(meta: &std::fs::Metadata) -> i64 {
    meta.mtime()
}

fn walk(path: &Path, name: String, skip_junk: bool, out: &mut Vec<InputItem>, ctl: &Control) -> Result<()> {
    ctl.check()?;
    let meta = std::fs::symlink_metadata(path)?;
    let ft = meta.file_type();
    let base = InputItem { source: path.to_path_buf(), name: name.clone(), kind: ItemKind::File, size: 0, mtime: mtime_of(&meta), mode: meta.mode() & 0o7777 };
    if ft.is_symlink() {
        let target = std::fs::read_link(path)?.to_string_lossy().into_owned();
        out.push(InputItem { kind: ItemKind::Symlink(target), ..base });
    } else if ft.is_dir() {
        out.push(InputItem { kind: ItemKind::Dir, ..base });
        let mut children: Vec<_> = std::fs::read_dir(path)?.filter_map(|e| e.ok()).collect();
        children.sort_by_key(|e| e.file_name());
        for child in children {
            let child_name = child.file_name().to_string_lossy().nfc().collect::<String>();
            if skip_junk && is_junk(&child_name) {
                continue;
            }
            walk(&child.path(), format!("{name}/{child_name}"), skip_junk, out, ctl)?;
        }
    } else if ft.is_file() {
        out.push(InputItem { size: meta.len(), ..base });
    }
    // 套接字、设备等特殊文件不收
    Ok(())
}

/// 把用户选中的文件和文件夹展开成输入项列表。包内路径以各自的名字开头。
/// 文件名统一成 NFC（Windows 和 Linux 上的工具按 NFC 显示才正常）。
pub fn collect_inputs(paths: &[PathBuf], skip_junk: bool, ctl: &Control) -> Result<Vec<InputItem>> {
    let mut out = Vec::new();
    let mut used = std::collections::HashSet::new();
    for path in paths {
        let raw = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| crate::i18n::tr("文件").into_owned());
        let mut name: String = raw.nfc().collect();
        // 来自不同文件夹的同名项目：后来的加序号
        let mut n = 2;
        while !used.insert(name.clone()) {
            let (stem, ext) = match raw.rfind('.') {
                Some(i) if i > 0 => (&raw[..i], &raw[i..]),
                _ => (raw.as_str(), ""),
            };
            name = format!("{stem} {n}{ext}").nfc().collect();
            n += 1;
        }
        walk(path, name, skip_junk, &mut out, ctl)?;
    }
    Ok(out)
}

/// 暂存输出：先写到同目录的隐藏文件，成功后才改名到最终位置，失败不留下半个压缩包。
struct Staged {
    writer: Option<VolumeWriter>,
    temp_base: PathBuf,
    dest: PathBuf,
}

impl Staged {
    fn new(dest: &Path, volume_size: Option<u64>) -> Result<Staged> {
        let dir = dest.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
        std::fs::create_dir_all(dir)?;
        let mut tag = [0u8; 4];
        let _ = crate::crypto::random_bytes(&mut tag);
        let file = dest.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let temp_base = dir.join(format!(".maczip-{:08x}-{file}", u32::from_le_bytes(tag)));
        Ok(Staged { writer: Some(VolumeWriter::create(&temp_base, volume_size)?), temp_base, dest: dest.to_path_buf() })
    }
    fn commit(mut self) -> Result<Vec<PathBuf>> {
        let parts = self.writer.take().unwrap().finish()?;
        let temp = self.temp_base.as_os_str().to_owned();
        let mut out = Vec::new();
        for part in parts {
            // 分卷文件名是「暂存名 + .001」，把前缀换成最终名字
            let suffix = &part.as_os_str().as_encoded_bytes()[temp.len()..];
            let mut target = self.dest.as_os_str().to_owned();
            target.push(String::from_utf8_lossy(suffix).as_ref());
            let target = PathBuf::from(target);
            std::fs::rename(&part, &target)?;
            out.push(target);
        }
        Ok(out)
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        if let Some(w) = self.writer.take() {
            w.discard();
        }
    }
}

/// 创建压缩包，返回生成的文件（分卷时有多个）。
pub fn create(dest: &Path, items: &[InputItem], opts: &CreateOptions, ctl: &Control) -> Result<Vec<PathBuf>> {
    if items.is_empty() {
        return Err(Error::Other("没有要压缩的文件".into()));
    }
    if opts.password.as_deref().is_some_and(|p| !p.is_empty()) && !opts.format.supports_password() {
        return Err(Error::Unsupported(format!("{} 格式不支持密码", opts.format.label())));
    }
    ctl.set_total(items.iter().map(|i| i.size).sum());
    let mut staged = Staged::new(dest, opts.volume_size)?;
    let out = staged.writer.as_mut().unwrap();
    let threads = opts.thread_count();
    match opts.format {
        Format::Zip => zip::writer::write_zip(out, items, opts, ctl)?,
        Format::SevenZ => crate::sevenz::writer::write_7z(out, items, opts, ctl)?,
        Format::Tar | Format::TarGz | Format::TarBz2 | Format::TarXz | Format::TarZst => {
            let codec = match opts.format {
                Format::TarGz => Codec::Gz,
                Format::TarBz2 => Codec::Bz2,
                Format::TarXz => Codec::Xz,
                Format::TarZst => Codec::Zst,
                _ => Codec::None,
            };
            let buffered = std::io::BufWriter::with_capacity(1 << 20, &mut *out);
            let mut enc = stream::encoder(codec, buffered, opts.level, threads)?;
            tar::writer::write_tar(&mut enc, items, ctl)?;
            enc.finish()?.flush()?;
        }
        Format::Gz | Format::Bz2 | Format::Xz | Format::Zst => {
            let files: Vec<&InputItem> = items.iter().filter(|i| i.kind == ItemKind::File).collect();
            if files.len() != 1 || items.len() != 1 {
                return Err(Error::Unsupported(format!("{} 只能压缩单个文件，多个文件请用 tar 组合格式", opts.format.label())));
            }
            let codec = match opts.format {
                Format::Gz => Codec::Gz,
                Format::Bz2 => Codec::Bz2,
                Format::Xz => Codec::Xz,
                _ => Codec::Zst,
            };
            let buffered = std::io::BufWriter::with_capacity(1 << 20, &mut *out);
            let mut enc = stream::encoder(codec, buffered, opts.level, threads)?;
            let mut input = std::fs::File::open(&files[0].source)?;
            let mut buf = vec![0u8; 512 * 1024];
            loop {
                ctl.check()?;
                let n = input.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                enc.write_all(&buf[..n])?;
                ctl.advance(n as u64);
            }
            enc.finish()?.flush()?;
        }
        other => return Err(Error::Unsupported(format!("不能创建 {} 格式", other.label()))),
    }
    ctl.check()?;
    let _ = out.seek(SeekFrom::End(0));
    let parts = staged.commit()?;
    ctl.finish();
    Ok(parts)
}

/// 按包内路径选条目：路径本身，或者它（作为目录）下面的全部内容。返回升序的下标。
pub fn select_indices(entries: &[Entry], paths: &[String]) -> Vec<usize> {
    let wanted: Vec<&str> = paths.iter().map(|p| p.trim_matches('/')).filter(|p| !p.is_empty()).collect();
    entries
        .iter()
        .filter(|e| wanted.iter().any(|w| e.path == *w || (e.path.len() > w.len() && e.path.starts_with(w) && e.path.as_bytes()[w.len()] == b'/')))
        .map(|e| e.index)
        .collect()
}

/// 只校验不落盘：把选中的（None 表示全部）条目完整解一遍，核对 CRC。返回校验过的文件数。
pub fn test_archive(backend: &mut dyn Backend, indices: Option<&[usize]>, ctl: &Control) -> Result<u64> {
    let all: Vec<usize>;
    let indices = match indices {
        Some(i) => i,
        None => {
            all = (0..backend.entries().len()).collect();
            &all
        }
    };
    ctl.set_total(indices.iter().map(|&i| backend.entries()[i].size).sum());
    let mut sink = extract::TestSink::default();
    backend.extract(indices, &mut sink, ctl)?;
    ctl.finish();
    Ok(sink.files)
}

/// 把一个条目的内容读进内存（预览用），超过 limit 字节报错。
pub fn read_entry(backend: &mut dyn Backend, index: usize, limit: usize, ctl: &Control) -> Result<Vec<u8>> {
    let mut sink = extract::MemorySink { data: Vec::new(), limit };
    backend.extract(&[index], &mut sink, ctl)?;
    Ok(sink.data)
}

/// 同目录下的一个临时路径，用完（或出错）自动删掉。
pub(crate) struct TempPath(pub PathBuf);

impl TempPath {
    pub(crate) fn beside(path: &Path) -> TempPath {
        let dir = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
        let mut tag = [0u8; 4];
        let _ = crate::crypto::random_bytes(&mut tag);
        let file = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        TempPath(dir.join(format!(".maczip-{:08x}-{file}", u32::from_le_bytes(tag))))
    }
}

impl Drop for TempPath {
    fn drop(&mut self) {
        if self.0.is_dir() {
            let _ = std::fs::remove_dir_all(&self.0);
        } else {
            let _ = std::fs::remove_file(&self.0);
        }
    }
}

/// 用写好的临时文件替换原来的压缩包（同一目录内改名，是原子操作），保留原文件的权限。
pub(crate) fn replace_file(temp: TempPath, dest: &Path) -> Result<()> {
    if let Ok(meta) = std::fs::metadata(dest) {
        let _ = std::fs::set_permissions(&temp.0, meta.permissions());
    }
    std::fs::rename(&temp.0, dest)?;
    Ok(())
}

/// 改名前的检查。返回（原来的路径，改名后的路径）；两者相同表示不用改。
pub(crate) fn plan_rename(entries: &[Entry], path: &str, new_name: &str) -> Result<(String, String)> {
    let old = path.trim_matches('/').to_string();
    let exists = entries.iter().any(|e| renamed(&e.path, &old, "").is_some());
    if old.is_empty() || !exists {
        return Err(Error::Other("包里没有这个项目".into()));
    }
    let name: String = new_name.nfc().collect();
    if name.is_empty() || name == "." || name == ".." || name.contains('/') || name.contains('\0') || name.len() > 255 {
        return Err(Error::Other("这个名字不能用：不能为空，不能含“/”，也不能太长".into()));
    }
    let new = match old.rfind('/') {
        Some(i) => format!("{}/{name}", &old[..i]),
        None => name,
    };
    if new == old {
        return Ok((old, new));
    }
    // 只差大小写的名字在 Mac 上解出来会互相覆盖，所以按不分大小写来查重
    let wanted = new.to_lowercase();
    let taken = entries.iter().any(|e| {
        renamed(&e.path, &old, "").is_none() && renamed(&e.path.to_lowercase(), &wanted, "").is_some()
    });
    if taken {
        return Err(Error::Other("这个位置已经有叫这个名字的项目".into()));
    }
    Ok((old, new))
}

/// 往包里加文件前的准备：展开输入、算出包内路径、找出要被替换的旧条目。
pub(crate) struct AddPlan {
    pub items: Vec<InputItem>,
    /// 被新文件替换掉的旧条目下标
    pub replaced: Vec<usize>,
}

pub(crate) fn plan_add(entries: &[Entry], inputs: &[PathBuf], dest_dir: &str, ctl: &Control) -> Result<AddPlan> {
    let dest = dest_dir.trim_matches('/');
    if dest.split('/').any(|c| c == "." || c == "..") || dest.contains('\0') {
        return Err(Error::Other("包内的目标位置不对".into()));
    }
    let existing: std::collections::HashMap<&str, &Entry> = entries.iter().map(|e| (e.path.as_str(), e)).collect();
    // 目标位置的每一级都不能是文件
    let mut at = 0;
    while !dest.is_empty() {
        let end = dest[at..].find('/').map(|i| at + i).unwrap_or(dest.len());
        if existing.get(&dest[..end]).is_some_and(|e| !e.is_dir) {
            return Err(Error::Other(format!("“{}”是文件，不能往它里面加东西", &dest[..end])));
        }
        if end == dest.len() {
            break;
        }
        at = end + 1;
    }
    let mut items = collect_inputs(inputs, true, ctl)?;
    if items.is_empty() {
        return Err(Error::Other("没有要添加的文件".into()));
    }
    let mut replaced = Vec::new();
    let mut kept = Vec::with_capacity(items.len());
    for mut item in items.drain(..) {
        if !dest.is_empty() {
            item.name = format!("{dest}/{}", item.name);
        }
        match existing.get(item.name.as_str()) {
            // 文件夹已经在包里：沿用旧的，只往里加内容
            Some(e) if e.is_dir && item.kind == ItemKind::Dir => continue,
            Some(e) if e.is_dir || item.kind == ItemKind::Dir => {
                return Err(Error::Other(format!("“{}”在包里和要添加的一个是文件、一个是文件夹，不能替换", item.name)));
            }
            Some(e) => replaced.push(e.index),
            None => {}
        }
        kept.push(item);
    }
    if kept.is_empty() {
        return Err(Error::Other("这些文件夹包里已经有了，没有新内容可加".into()));
    }
    Ok(AddPlan { items: kept, replaced })
}

/// 重建压缩包时要做的修改。
#[derive(Default)]
pub(crate) struct Rebuild {
    /// 不要了的条目
    pub remove: Vec<usize>,
    /// 改名：（原来的路径，改名后的路径）
    pub rename: Option<(String, String)>,
    /// 新加进来的文件
    pub add: Vec<InputItem>,
}

/// 用「解出要保留的条目，再重新打包」的办法修改压缩包。固实压缩的格式（7z）只能这样做：
/// 一个压缩块里的文件是连在一起压的，没法单独拿掉或换掉其中一个。
pub(crate) fn rebuild(backend: &mut dyn Backend, path: &Path, edit: Rebuild, opts: &CreateOptions, ctl: &Control) -> Result<()> {
    let remove: std::collections::HashSet<usize> = edit.remove.iter().copied().collect();
    let kept: Vec<usize> = (0..backend.entries().len()).filter(|i| !remove.contains(i)).collect();
    // 重建要经过磁盘。只差大小写的两个名字在这里的文件系统上会互相覆盖，遇到就不做，免得丢文件
    let mut seen = std::collections::HashSet::new();
    for &i in &kept {
        if !seen.insert(backend.entries()[i].path.to_lowercase()) {
            return Err(Error::Unsupported("包里有只差大小写的同名文件，不能在这里重建这个压缩包".into()));
        }
    }
    let staging = TempPath::beside(path);
    std::fs::create_dir_all(&staging.0)?;
    let mut items = Vec::new();
    if !kept.is_empty() {
        let extract = ExtractOptions {
            dest: staging.0.clone(),
            smart_folder: false,
            archive_name: String::new(),
            conflict: Conflict::Overwrite,
            strip_prefix: String::new(),
            archive_path: None,
        };
        let report = crate::extract::extract_to_dir(backend, Some(&kept), &extract, ctl)?;
        if !report.skipped.is_empty() {
            return Err(Error::Unsupported("有条目没法原样取出，为了不丢内容，没有修改压缩包".into()));
        }
        let mut tops: Vec<PathBuf> = std::fs::read_dir(&staging.0)?.filter_map(|e| e.ok().map(|e| e.path())).collect();
        tops.sort();
        items = collect_inputs(&tops, false, ctl)?;
    }
    if let Some((old, new)) = &edit.rename {
        for item in &mut items {
            if let Some(moved) = renamed(&item.name, old, new) {
                item.name = moved;
            }
        }
    }
    items.extend(edit.add);
    if items.is_empty() {
        return Err(Error::Other("压缩包里至少要留一个项目".into()));
    }
    let fresh = TempPath::beside(path);
    create(&fresh.0, &items, opts, ctl)?;
    replace_file(fresh, path)
}
