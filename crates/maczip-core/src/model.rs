//! 各格式共用的数据结构：条目、格式、进度与取消。
use crate::error::{CancelMarker, Error, Result};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// 压缩包格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Zip,
    SevenZ,
    Rar,
    Tar,
    TarGz,
    TarBz2,
    TarXz,
    TarZst,
    Gz,
    Bz2,
    Xz,
    Zst,
}

impl Format {
    /// 给界面显示的名字。
    pub fn label(self) -> &'static str {
        match self {
            Format::Zip => "ZIP",
            Format::SevenZ => "7z",
            Format::Rar => "RAR",
            Format::Tar => "TAR",
            Format::TarGz => "TAR.GZ",
            Format::TarBz2 => "TAR.BZ2",
            Format::TarXz => "TAR.XZ",
            Format::TarZst => "TAR.ZST",
            Format::Gz => "GZ",
            Format::Bz2 => "BZ2",
            Format::Xz => "XZ",
            Format::Zst => "ZST",
        }
    }
    /// 创建时用的扩展名（不带点）。
    pub fn extension(self) -> &'static str {
        match self {
            Format::Zip => "zip",
            Format::SevenZ => "7z",
            Format::Rar => "rar",
            Format::Tar => "tar",
            Format::TarGz => "tar.gz",
            Format::TarBz2 => "tar.bz2",
            Format::TarXz => "tar.xz",
            Format::TarZst => "tar.zst",
            Format::Gz => "gz",
            Format::Bz2 => "bz2",
            Format::Xz => "xz",
            Format::Zst => "zst",
        }
    }
    /// 是否支持密码。
    pub fn supports_password(self) -> bool {
        matches!(self, Format::Zip | Format::SevenZ)
    }
    /// 按文件名的扩展名推断要创建的格式（`a.tar.gz`、`a.tgz`、`a.7z`…）。认不出返回 None。
    pub fn from_file_name(name: &str) -> Option<Format> {
        let lower = name.to_ascii_lowercase();
        const TABLE: &[(&str, Format)] = &[
            (".tar.gz", Format::TarGz),
            (".tgz", Format::TarGz),
            (".tar.bz2", Format::TarBz2),
            (".tbz2", Format::TarBz2),
            (".tar.xz", Format::TarXz),
            (".txz", Format::TarXz),
            (".tar.zst", Format::TarZst),
            (".tzst", Format::TarZst),
            (".zip", Format::Zip),
            (".7z", Format::SevenZ),
            (".rar", Format::Rar),
            (".tar", Format::Tar),
            (".gz", Format::Gz),
            (".bz2", Format::Bz2),
            (".xz", Format::Xz),
            (".zst", Format::Zst),
        ];
        TABLE.iter().find(|(ext, _)| lower.ends_with(ext)).map(|(_, f)| *f)
    }
    /// 能不能创建这种格式（RAR 只能解压）。
    pub fn can_create(self) -> bool {
        self != Format::Rar
    }
}

/// 压缩包里的一个条目。`path` 用 `/` 分隔，不以 `/` 开头或结尾。
#[derive(Debug, Clone, Default)]
pub struct Entry {
    pub index: usize,
    pub path: String,
    pub is_dir: bool,
    pub is_symlink: bool,
    /// 符号链接目标；zip / 7z 的目标存在数据里，列目录时可能还不知道。
    pub link_target: Option<String>,
    pub size: u64,
    pub packed_size: u64,
    /// 修改时间，Unix 秒。
    pub mtime: Option<i64>,
    pub encrypted: bool,
    pub crc32: Option<u32>,
    /// Unix 权限位（含文件类型位），没有则为 None。
    pub mode: Option<u32>,
    pub method: String,
}

/// 打开压缩包后的整体信息。
#[derive(Debug, Clone)]
pub struct ArchiveInfo {
    pub format: Format,
    /// 文件名用的编码（"UTF-8"、"GB18030"…）。
    pub encoding: String,
    /// 编码是自动识别出来的还是格式自带 / 手动指定的。
    pub encoding_detected: bool,
    pub solid: bool,
    pub encrypted: bool,
    pub volumes: usize,
    pub comment: String,
}

/// 进度快照。
#[derive(Debug, Clone, Default)]
pub struct Progress {
    pub done: u64,
    pub total: u64,
    pub current: String,
}

type ProgressFn = dyn Fn(&Progress) + Send + Sync;

/// 一次操作的控制器：取消标志 + 进度回调（节流到约 60 ms 一次）。
pub struct Control {
    cancel: Arc<AtomicBool>,
    done: AtomicU64,
    total: AtomicU64,
    state: Mutex<(Instant, String)>,
    callback: Option<Box<ProgressFn>>,
}

impl Default for Control {
    fn default() -> Self {
        Self::new()
    }
}

impl Control {
    pub fn new() -> Self {
        Control {
            cancel: Arc::new(AtomicBool::new(false)),
            done: AtomicU64::new(0),
            total: AtomicU64::new(0),
            state: Mutex::new((Instant::now(), String::new())),
            callback: None,
        }
    }
    pub fn with_cancel(cancel: Arc<AtomicBool>) -> Self {
        let mut c = Self::new();
        c.cancel = cancel;
        c
    }
    pub fn on_progress(mut self, f: impl Fn(&Progress) + Send + Sync + 'static) -> Self {
        self.callback = Some(Box::new(f));
        self
    }
    pub fn cancel_flag(&self) -> Arc<AtomicBool> {
        self.cancel.clone()
    }
    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
    /// 已取消就返回 `Error::Cancelled`，在各处循环里调用。
    pub fn check(&self) -> Result<()> {
        if self.is_cancelled() {
            Err(Error::Cancelled)
        } else {
            Ok(())
        }
    }
    /// io 层用的取消检查。
    pub fn check_io(&self) -> std::io::Result<()> {
        if self.is_cancelled() {
            Err(std::io::Error::other(CancelMarker))
        } else {
            Ok(())
        }
    }
    pub fn set_total(&self, total: u64) {
        self.total.store(total, Ordering::Relaxed);
        self.done.store(0, Ordering::Relaxed);
        self.emit(true);
    }
    pub fn set_current(&self, name: &str) {
        if let Ok(mut s) = self.state.lock() {
            s.1.clear();
            s.1.push_str(name);
        }
    }
    pub fn advance(&self, n: u64) {
        self.done.fetch_add(n, Ordering::Relaxed);
        self.emit(false);
    }
    pub fn finish(&self) {
        self.emit(true);
    }
    fn emit(&self, force: bool) {
        let Some(cb) = &self.callback else { return };
        let Ok(mut s) = self.state.lock() else { return };
        if !force && s.0.elapsed() < Duration::from_millis(60) {
            return;
        }
        s.0 = Instant::now();
        let p = Progress {
            done: self.done.load(Ordering::Relaxed),
            total: self.total.load(Ordering::Relaxed),
            current: s.1.clone(),
        };
        drop(s);
        cb(&p);
    }
}

/// 接收解压数据的一方：写盘、校验、取到内存都实现它。
pub trait EntrySink {
    /// 开始一个条目；返回 false 表示不要它的内容。
    fn begin(&mut self, entry: &Entry) -> Result<bool>;
    fn write(&mut self, data: &[u8]) -> Result<()>;
    /// 条目内容已全部写完且校验通过。
    fn end(&mut self, entry: &Entry) -> Result<()>;
}

/// 各格式的读取后端。
pub trait Backend: Send {
    fn info(&self) -> &ArchiveInfo;
    fn entries(&self) -> &[Entry];
    /// 按下标（升序）把条目内容送进 sink。目录也会走 begin / end。
    fn extract(&mut self, indices: &[usize], sink: &mut dyn EntrySink, ctl: &Control) -> Result<()>;
    /// 能不能删除包里的条目（RAR 只能解压；分卷的压缩包也不行）。
    fn can_delete(&self) -> bool {
        false
    }
    /// 删除条目并更新压缩包文件。目录要连同里面的条目一起给。
    /// 成功后这个对象里的目录已经过期，调用方要重新打开压缩包。
    fn delete(&mut self, _indices: &[usize], _ctl: &Control) -> Result<()> {
        Err(Error::Unsupported("这种格式不支持删除里面的文件".into()))
    }
    /// 给包里的文件或文件夹改名（只改名字，不换位置）。`path` 是它现在的包内路径；
    /// 文件夹在包里可以没有自己的条目，所以这里用路径而不是下标。
    /// 成功后要重新打开压缩包。能删除的格式都能改名。
    fn rename(&mut self, _path: &str, _new_name: &str, _ctl: &Control) -> Result<()> {
        Err(Error::Unsupported("这种格式不支持给里面的文件改名".into()))
    }
    /// 把磁盘上的文件和文件夹加进包里的 `dest_dir`（空串是最外层）。包里已有的同名文件被替换。
    /// 成功后要重新打开压缩包。能删除的格式都能添加。
    fn add(&mut self, _inputs: &[std::path::PathBuf], _dest_dir: &str, _ctl: &Control) -> Result<()> {
        Err(Error::Unsupported("这种格式不支持往里面加文件".into()))
    }
}

/// 把 `old` 改名成 `new` 以后，`path` 变成什么；不受影响返回 None。
pub(crate) fn renamed(path: &str, old: &str, new: &str) -> Option<String> {
    if path == old {
        return Some(new.to_string());
    }
    let rest = path.strip_prefix(old)?;
    rest.starts_with('/').then(|| format!("{new}{rest}"))
}

/// 隐藏的 macOS 元数据条目跟着正主改名以后的路径；不受影响返回 None。
pub(crate) fn renamed_metadata(hidden: &str, old: &str, new: &str) -> Option<String> {
    let (prefix, inner) = match hidden.strip_prefix("__MACOSX/") {
        Some(inner) => ("__MACOSX/", inner),
        None => ("", hidden),
    };
    if let Some(moved) = renamed(inner, old, new) {
        return Some(format!("{prefix}{moved}"));
    }
    // `目录/._名字` 属于 `目录/名字`：正主改了名，它的名字也要跟着换
    let split = |p: &str| p.rfind('/').map(|i| (p[..=i].to_string(), p[i + 1..].to_string())).unwrap_or((String::new(), p.to_string()));
    let (dir, base) = split(inner);
    let real = base.strip_prefix("._")?;
    if format!("{dir}{real}") != old {
        return None;
    }
    let (new_dir, new_base) = split(new);
    Some(format!("{prefix}{new_dir}._{new_base}"))
}

/// 被隐藏的 macOS 元数据条目属于哪个真实条目：`__MACOSX/a/._b` 和 `a/._b` 属于 `a/b`，`__MACOSX/a` 属于 `a`。
pub fn mac_metadata_owner(path: &str) -> Option<String> {
    let inner = path.strip_prefix("__MACOSX/").unwrap_or(path);
    if inner == "__MACOSX" || inner.is_empty() {
        return None;
    }
    let (dir, base) = match inner.rfind('/') {
        Some(i) => (&inner[..=i], &inner[i + 1..]),
        None => ("", inner),
    };
    match base.strip_prefix("._") {
        Some(real) if !real.is_empty() => Some(format!("{dir}{real}")),
        _ if inner != path => Some(inner.to_string()),
        _ => None,
    }
}

/// 删除条目时，哪些隐藏的元数据条目要跟着一起删：正主被删了，或者正主在被删的目录里。
pub(crate) fn metadata_follows(hidden_path: &str, removed: &[&Entry]) -> bool {
    let Some(owner) = mac_metadata_owner(hidden_path) else { return false };
    removed.iter().any(|e| e.path == owner || (e.is_dir && owner.starts_with(&format!("{}/", e.path))))
}

/// 把 reader 里的数据全部送进 sink，同时算 CRC32、报进度、检查取消。
pub fn pump(
    reader: &mut dyn std::io::Read,
    sink: Option<&mut dyn EntrySink>,
    ctl: &Control,
) -> Result<(u64, u32)> {
    let mut sink = sink;
    let mut buf = vec![0u8; 256 * 1024];
    let mut hasher = crc32fast::Hasher::new();
    let mut total = 0u64;
    loop {
        ctl.check()?;
        let n = match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(crate::error::from_io(e)),
        };
        hasher.update(&buf[..n]);
        if let Some(s) = sink.as_deref_mut() {
            s.write(&buf[..n])?;
        }
        total += n as u64;
        ctl.advance(n as u64);
    }
    Ok((total, hasher.finalize()))
}

/// 规范化包内路径：反斜杠转斜杠，去掉开头的 `/`、盘符、`.`，折叠重复分隔符。
/// 含 `..` 的路径返回 None（不安全，调用方跳过）。
pub fn normalize_path(raw: &str, backslash_is_sep: bool) -> Option<String> {
    let s: std::borrow::Cow<str> = if backslash_is_sep && raw.contains('\\') {
        raw.replace('\\', "/").into()
    } else {
        raw.into()
    };
    let mut out: Vec<&str> = Vec::new();
    for (i, comp) in s.split('/').enumerate() {
        if comp.is_empty() || comp == "." {
            continue;
        }
        if comp == ".." {
            return None;
        }
        // 开头的 Windows 盘符（C:）丢掉
        if i == 0 && comp.len() == 2 && comp.ends_with(':') && comp.as_bytes()[0].is_ascii_alphabetic() {
            continue;
        }
        out.push(comp);
    }
    Some(out.join("/"))
}

/// DOS 日期时间（本地时间）转 Unix 秒。按本机时区解释。
pub fn dos_to_unix(date: u16, time: u16) -> Option<i64> {
    let year = 1980 + ((date >> 9) & 0x7f) as i64;
    let month = ((date >> 5) & 0x0f) as i64;
    let day = (date & 0x1f) as i64;
    let hour = ((time >> 11) & 0x1f) as i64;
    let min = ((time >> 5) & 0x3f) as i64;
    let sec = ((time & 0x1f) * 2) as i64;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let utc = civil_to_unix(year, month, day, hour, min, sec);
    Some(utc - local_offset_secs(utc))
}

/// Unix 秒转 DOS 日期时间（本地时间）。
pub fn unix_to_dos(t: i64) -> (u16, u16) {
    let local = t + local_offset_secs(t);
    let (y, mo, d, h, mi, s) = unix_to_civil(local);
    if y < 1980 {
        return (0x21, 0);
    }
    let y = (y - 1980).min(127);
    ((((y as u16) << 9) | ((mo as u16) << 5) | d as u16), (((h as u16) << 11) | ((mi as u16) << 5) | (s as u16 / 2)))
}

/// 公历转 Unix 秒（UTC）。
pub fn civil_to_unix(y: i64, m: i64, d: i64, h: i64, mi: i64, s: i64) -> i64 {
    let y2 = if m <= 2 { y - 1 } else { y };
    let era = if y2 >= 0 { y2 } else { y2 - 399 } / 400;
    let yoe = y2 - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    (era * 146097 + doe - 719468) * 86400 + h * 3600 + mi * 60 + s
}

/// Unix 秒（UTC）转公历。
pub fn unix_to_civil(t: i64) -> (i64, i64, i64, i64, i64, i64) {
    let days = t.div_euclid(86400);
    let rem = t.rem_euclid(86400);
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d, rem / 3600, rem % 3600 / 60, rem % 60)
}

extern "C" {
    fn localtime_r(t: *const i64, tm: *mut Tm) -> *mut Tm;
}

#[repr(C)]
struct Tm {
    tm_sec: i32,
    tm_min: i32,
    tm_hour: i32,
    tm_mday: i32,
    tm_mon: i32,
    tm_year: i32,
    tm_wday: i32,
    tm_yday: i32,
    tm_isdst: i32,
    tm_gmtoff: i64,
    tm_zone: *const i8,
}

/// 某一时刻本机时区相对 UTC 的偏移秒数。
pub fn local_offset_secs(t: i64) -> i64 {
    let mut tm = std::mem::MaybeUninit::<Tm>::zeroed();
    // 安全性：localtime_r 只写入我们给的 tm，t 是有效指针。
    unsafe {
        if localtime_r(&t, tm.as_mut_ptr()).is_null() {
            return 0;
        }
        tm.assume_init().tm_gmtoff
    }
}

/// 打开压缩包时的选项。
#[derive(Debug, Clone, Default)]
pub struct OpenOptions {
    pub password: Option<String>,
    /// 手动指定文件名编码；None 表示自动识别。
    pub encoding: Option<String>,
    /// 自动识别时的地区偏好（如 "GB18030"），可为空。
    pub prefer_encoding: String,
}

/// 要放进压缩包的一个输入项。
#[derive(Debug, Clone)]
pub struct InputItem {
    pub source: std::path::PathBuf,
    /// 包内路径，`/` 分隔。
    pub name: String,
    pub kind: ItemKind,
    pub size: u64,
    pub mtime: i64,
    pub mode: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ItemKind {
    File,
    Dir,
    Symlink(String),
}

/// 创建压缩包时的选项。
#[derive(Debug, Clone)]
pub struct CreateOptions {
    pub format: Format,
    /// 0（仅存储）到 9（最小体积）。
    pub level: u32,
    pub password: Option<String>,
    /// 连文件名一起加密（只有 7z 支持）。
    pub encrypt_names: bool,
    /// 分卷大小（字节）；None 不分卷。
    pub volume_size: Option<u64>,
    /// 线程数；0 表示按 CPU 核数。
    pub threads: usize,
    /// 跳过 .DS_Store 等垃圾文件。
    pub skip_junk: bool,
}

impl CreateOptions {
    pub fn new(format: Format) -> Self {
        CreateOptions { format, level: 5, password: None, encrypt_names: false, volume_size: None, threads: 0, skip_junk: true }
    }
    pub fn thread_count(&self) -> usize {
        if self.threads > 0 {
            self.threads
        } else {
            std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4)
        }
    }
}

/// 给不安全的路径（带 `..`、绝对路径等）找一个安全的落脚点：只留下正常的路径段。
pub fn sanitize_path(raw: &str, backslash_is_sep: bool) -> String {
    let text = if backslash_is_sep { raw.replace('\\', "/") } else { raw.to_string() };
    let parts: Vec<&str> = text.split('/').filter(|c| !c.is_empty() && *c != "." && *c != ".." && !c.contains('\0')).collect();
    if parts.is_empty() {
        crate::i18n::tr("未命名").into_owned()
    } else {
        parts.join("/")
    }
}

/// macOS 打包时附带的元数据条目（`__MACOSX/` 目录、`._名字` 这种 AppleDouble 文件）。
/// 它们不是用户的文件，列表和解压时都隐藏。`has` 用来确认 `._名字` 确实有对应的正主。
pub fn is_mac_metadata(path: &str, has: &dyn Fn(&str) -> bool) -> bool {
    if path == "__MACOSX" || path.starts_with("__MACOSX/") {
        return true;
    }
    let (dir, base) = match path.rfind('/') {
        Some(i) => (&path[..=i], &path[i + 1..]),
        None => ("", path),
    };
    match base.strip_prefix("._") {
        Some(real) if !real.is_empty() => has(&format!("{dir}{real}")),
        _ => false,
    }
}
