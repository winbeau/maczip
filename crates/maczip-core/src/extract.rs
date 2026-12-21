//! 把条目安全地解到磁盘上。
//!
//! 先解到目标目录下的一个隐藏暂存目录，全部成功后再搬到最终位置；
//! 出错或取消时删掉暂存目录，不留半成品。符号链接留到最后才建，
//! 所以包里的链接没法把后面的文件引到目标目录外面去。
use crate::i18n::tr;
use crate::error::{Error, Result};
use crate::model::*;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

/// 目标位置已有同名项目时怎么办。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Conflict {
    /// 新的改名成「名字 2」
    Rename,
    /// 覆盖已有文件（文件夹合并）
    Overwrite,
    /// 保留已有的，跳过新的
    Skip,
}

#[derive(Debug, Clone)]
pub struct ExtractOptions {
    pub dest: PathBuf,
    /// 顶层不止一项时，放进以压缩包名命名的文件夹里。
    pub smart_folder: bool,
    /// 压缩包去掉扩展名后的名字。
    pub archive_name: String,
    pub conflict: Conflict,
    /// 从包内子目录里取东西时，去掉这段路径前缀（不带结尾的 `/`）。
    pub strip_prefix: String,
    /// 压缩包文件本身的路径；有的话把它的隔离标记带到解出的文件上。
    pub archive_path: Option<PathBuf>,
}

#[derive(Debug, Clone, Default)]
pub struct ExtractReport {
    /// 最终位置上的顶层项目。
    pub outputs: Vec<PathBuf>,
    pub files: u64,
    pub bytes: u64,
    /// 被跳过的条目和原因。
    pub skipped: Vec<String>,
}

/// 写盘用的 sink。
pub struct DiskSink {
    root: PathBuf,
    strip: String,
    current: Option<(BufWriter<File>, PathBuf)>,
    link_buf: Option<(Vec<u8>, PathBuf)>,
    links: Vec<(PathBuf, String)>,
    dirs: Vec<(PathBuf, Option<i64>)>,
    report: ExtractReport,
}

/// 文件名超过 255 字节（APFS 上限）时截断，保留扩展名。
fn fit_component(name: &str) -> String {
    if name.len() <= 255 {
        return name.to_string();
    }
    let (stem, ext) = match name.rfind('.') {
        Some(i) if name.len() - i <= 16 && i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    let mut keep = 255 - ext.len() - 9;
    while !stem.is_char_boundary(keep) {
        keep -= 1;
    }
    format!("{}~{:08x}{}", &stem[..keep], crc32fast::hash(name.as_bytes()), ext)
}

impl DiskSink {
    pub fn new(root: PathBuf, strip_prefix: &str) -> Self {
        DiskSink {
            root,
            strip: strip_prefix.trim_matches('/').to_string(),
            current: None,
            link_buf: None,
            links: Vec::new(),
            dirs: Vec::new(),
            report: ExtractReport::default(),
        }
    }

    /// 包内路径换成暂存目录里的路径；不安全或不在前缀下的返回 None。
    fn target(&self, path: &str) -> Option<PathBuf> {
        let rel = if self.strip.is_empty() {
            path
        } else if path == self.strip {
            return None;
        } else {
            path.strip_prefix(self.strip.as_str())?.strip_prefix('/')?
        };
        let mut out = self.root.clone();
        let mut any = false;
        for comp in rel.split('/') {
            if comp.is_empty() || comp == "." {
                continue;
            }
            if comp == ".." || comp.contains('\0') {
                return None;
            }
            out.push(fit_component(comp));
            any = true;
        }
        any.then_some(out)
    }

    /// 收尾：建符号链接、恢复目录时间。
    pub fn finalize(&mut self) -> Result<()> {
        for (path, target) in self.links.drain(..) {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            let _ = fs::remove_file(&path);
            std::os::unix::fs::symlink(&target, &path)?;
        }
        // 先处理深的目录，免得给父目录写东西又改了它的时间
        self.dirs.sort_by(|a, b| b.0.components().count().cmp(&a.0.components().count()));
        for (path, mtime) in self.dirs.drain(..) {
            if let (Some(t), Ok(f)) = (mtime, File::open(&path)) {
                let _ = f.set_modified(UNIX_EPOCH + Duration::from_secs(t.max(0) as u64));
            }
        }
        Ok(())
    }

    pub fn into_report(self) -> ExtractReport {
        self.report
    }
}

impl EntrySink for DiskSink {
    fn begin(&mut self, entry: &Entry) -> Result<bool> {
        let Some(path) = self.target(&entry.path) else {
            if !self.strip.is_empty() && entry.path == self.strip {
                return Ok(false);
            }
            self.report.skipped.push(tr(&format!("{}：路径不安全，已跳过", entry.path)).into_owned());
            return Ok(false);
        };
        if entry.is_dir {
            fs::create_dir_all(&path)?;
            self.dirs.push((path, entry.mtime));
            return Ok(true);
        }
        if entry.is_symlink {
            return match &entry.link_target {
                Some(t) => {
                    self.links.push((path, t.clone()));
                    Ok(false)
                }
                None => {
                    self.link_buf = Some((Vec::new(), path));
                    Ok(true)
                }
            };
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let file = File::create(&path)?;
        self.current = Some((BufWriter::with_capacity(256 * 1024, file), path));
        Ok(true)
    }

    fn write(&mut self, data: &[u8]) -> Result<()> {
        if let Some((w, _)) = self.current.as_mut() {
            w.write_all(data)?;
            self.report.bytes += data.len() as u64;
        } else if let Some((buf, _)) = self.link_buf.as_mut() {
            if buf.len() + data.len() > 64 * 1024 {
                return Err(Error::corrupt("符号链接目标过长"));
            }
            buf.extend_from_slice(data);
        }
        Ok(())
    }

    fn end(&mut self, entry: &Entry) -> Result<()> {
        if let Some((buf, path)) = self.link_buf.take() {
            self.links.push((path, String::from_utf8_lossy(&buf).into_owned()));
            return Ok(());
        }
        let Some((w, path)) = self.current.take() else { return Ok(()) };
        let file = w.into_inner().map_err(|e| Error::Io(e.into_error()))?;
        if let Some(t) = entry.mtime {
            let _ = file.set_modified(UNIX_EPOCH + Duration::from_secs(t.max(0) as u64));
        }
        drop(file);
        if let Some(mode) = entry.mode {
            use std::os::unix::fs::PermissionsExt;
            // 只保留普通权限位，去掉 setuid 等；保证自己可读写
            let perm = (mode & 0o777) | 0o600;
            let _ = fs::set_permissions(&path, fs::Permissions::from_mode(perm));
        }
        self.report.files += 1;
        Ok(())
    }
}

/// 只校验不落盘的 sink。
#[derive(Default)]
pub struct TestSink {
    pub files: u64,
}

impl EntrySink for TestSink {
    fn begin(&mut self, _entry: &Entry) -> Result<bool> {
        Ok(true)
    }
    fn write(&mut self, _data: &[u8]) -> Result<()> {
        Ok(())
    }
    fn end(&mut self, entry: &Entry) -> Result<()> {
        if !entry.is_dir {
            self.files += 1;
        }
        Ok(())
    }
}

/// 把内容收进内存的 sink（预览小文件用），超过上限就停。
pub struct MemorySink {
    pub data: Vec<u8>,
    pub limit: usize,
}

impl EntrySink for MemorySink {
    fn begin(&mut self, entry: &Entry) -> Result<bool> {
        Ok(!entry.is_dir)
    }
    fn write(&mut self, data: &[u8]) -> Result<()> {
        if self.data.len() + data.len() > self.limit {
            return Err(Error::Other("文件太大，无法在内存里预览".into()));
        }
        self.data.extend_from_slice(data);
        Ok(())
    }
    fn end(&mut self, _entry: &Entry) -> Result<()> {
        Ok(())
    }
}

/// 找一个不存在的名字：`名字`、`名字 2`、`名字 3`…（扩展名保持在最后）。
pub fn unique_path(path: &Path) -> PathBuf {
    if fs::symlink_metadata(path).is_err() {
        return path.to_path_buf();
    }
    let parent = path.parent().unwrap_or(Path::new("."));
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    // 复合扩展名（.tar.gz）整体留在后面
    let lower = name.to_ascii_lowercase();
    let split = [".tar.gz", ".tar.bz2", ".tar.xz", ".tar.zst"]
        .iter()
        .find(|e| lower.ends_with(*e))
        .map(|e| name.len() - e.len())
        .or_else(|| name.rfind('.').filter(|i| *i > 0 && path.is_file()))
        .unwrap_or(name.len());
    let (stem, ext) = name.split_at(split);
    for n in 2.. {
        let candidate = parent.join(format!("{stem} {n}{ext}"));
        if fs::symlink_metadata(&candidate).is_err() {
            return candidate;
        }
    }
    unreachable!()
}

/// 把 from 搬到 to，按冲突策略处理已有项目。返回实际落位的路径（跳过时为 None）。
fn place(from: &Path, to: &Path, conflict: Conflict) -> Result<Option<PathBuf>> {
    let existing = fs::symlink_metadata(to).ok();
    let Some(existing) = existing else {
        fs::rename(from, to)?;
        return Ok(Some(to.to_path_buf()));
    };
    match conflict {
        Conflict::Rename => {
            let target = unique_path(to);
            fs::rename(from, &target)?;
            Ok(Some(target))
        }
        Conflict::Overwrite | Conflict::Skip => {
            let from_is_dir = fs::symlink_metadata(from)?.is_dir();
            if from_is_dir && existing.is_dir() {
                // 两边都是文件夹：逐项合并
                for child in fs::read_dir(from)? {
                    let child = child?;
                    place(&child.path(), &to.join(child.file_name()), conflict)?;
                }
                let _ = fs::remove_dir(from);
                Ok(Some(to.to_path_buf()))
            } else if conflict == Conflict::Skip {
                Ok(None)
            } else {
                if existing.is_dir() {
                    fs::remove_dir_all(to)?;
                } else {
                    fs::remove_file(to)?;
                }
                fs::rename(from, to)?;
                Ok(Some(to.to_path_buf()))
            }
        }
    }
}

extern "C" {
    fn getxattr(path: *const i8, name: *const i8, value: *mut u8, size: usize, position: u32, options: i32) -> isize;
    fn setxattr(path: *const i8, name: *const i8, value: *const u8, size: usize, position: u32, options: i32) -> i32;
}
const XATTR_NOFOLLOW: i32 = 1;
const QUARANTINE: &[u8] = b"com.apple.quarantine\0";

fn c_path(path: &Path) -> Option<std::ffi::CString> {
    use std::os::unix::ffi::OsStrExt;
    std::ffi::CString::new(path.as_os_str().as_bytes()).ok()
}

/// 读压缩包上的隔离标记（从网上下载的文件带有它）。
fn read_quarantine(path: &Path) -> Option<Vec<u8>> {
    let c = c_path(path)?;
    let mut buf = vec![0u8; 512];
    // 安全性：两个字符串都以 NUL 结尾，buf 的长度如实传入。
    let n = unsafe { getxattr(c.as_ptr(), QUARANTINE.as_ptr() as *const i8, buf.as_mut_ptr(), buf.len(), 0, 0) };
    if n <= 0 {
        return None;
    }
    buf.truncate(n as usize);
    Some(buf)
}

/// 把隔离标记写到解出的每个文件上，和系统自带的归档工具行为一致：下载来的东西解开后仍受 Gatekeeper 检查。
fn apply_quarantine(path: &Path, value: &[u8]) {
    if let Some(c) = c_path(path) {
        // 安全性：同上；失败（如只读卷）直接忽略。
        unsafe {
            setxattr(c.as_ptr(), QUARANTINE.as_ptr() as *const i8, value.as_ptr(), value.len(), 0, XATTR_NOFOLLOW);
        }
    }
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.is_dir() {
            if let Ok(rd) = fs::read_dir(path) {
                for child in rd.flatten() {
                    apply_quarantine(&child.path(), value);
                }
            }
        }
    }
}

/// 暂存目录：离开作用域时如果还在就删掉。
struct Staging(PathBuf);
impl Drop for Staging {
    fn drop(&mut self) {
        if self.0.exists() {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}

/// 把选中的条目解到 `opts.dest`。`indices` 为 None 表示全部。
pub fn extract_to_dir(
    backend: &mut dyn Backend,
    indices: Option<&[usize]>,
    opts: &ExtractOptions,
    ctl: &Control,
) -> Result<ExtractReport> {
    let all: Vec<usize>;
    let indices = match indices {
        Some(i) => i,
        None => {
            all = (0..backend.entries().len()).collect();
            &all
        }
    };
    let total: u64 = indices.iter().map(|&i| backend.entries()[i].size).sum();
    ctl.set_total(total);

    fs::create_dir_all(&opts.dest)?;
    let mut tag = [0u8; 4];
    let _ = crate::crypto::random_bytes(&mut tag);
    let staging = Staging(opts.dest.join(format!(".maczip-{:08x}", u32::from_le_bytes(tag))));
    fs::create_dir(&staging.0)?;

    let mut sink = DiskSink::new(staging.0.clone(), &opts.strip_prefix);
    backend.extract(indices, &mut sink, ctl)?;
    sink.finalize()?;
    ctl.check()?;
    let mut report = sink.into_report();

    if let Some(q) = opts.archive_path.as_deref().and_then(read_quarantine) {
        if let Ok(rd) = fs::read_dir(&staging.0) {
            for child in rd.flatten() {
                apply_quarantine(&child.path(), &q);
            }
        }
    }

    let mut tops: Vec<PathBuf> = fs::read_dir(&staging.0)?.filter_map(|e| e.ok().map(|e| e.path())).collect();
    tops.sort();
    if tops.is_empty() {
        return Ok(report);
    }
    if opts.smart_folder && tops.len() > 1 {
        let fallback = tr("解压结果");
        let name = if opts.archive_name.is_empty() { &*fallback } else { &opts.archive_name };
        let wanted = opts.dest.join(fit_component(name));
        match place(&staging.0, &wanted, opts.conflict)? {
            Some(p) => report.outputs.push(p),
            None => report.skipped.push(tr(&format!("{}：已存在，已跳过", wanted.display())).into_owned()),
        }
    } else {
        for top in tops {
            let wanted = opts.dest.join(top.file_name().unwrap());
            match place(&top, &wanted, opts.conflict)? {
                Some(p) => report.outputs.push(p),
                None => report.skipped.push(tr(&format!("{}：已存在，已跳过", wanted.display())).into_owned()),
            }
        }
    }
    ctl.finish();
    Ok(report)
}
