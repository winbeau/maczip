//! 给 Swift 用的接口层。这里不写业务逻辑，只把 maczip-core 的类型换成 UniFFI 能跨语言传递的形状。
//!
//! 所有函数都是阻塞的：Swift 那边放到后台任务里调用，通过 `ProgressListener` 收进度，
//! 通过 `CancelToken` 取消。
use maczip_core as core;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

uniffi::setup_scaffolding!();

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ArchiveFormat {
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

impl From<core::Format> for ArchiveFormat {
    fn from(f: core::Format) -> Self {
        match f {
            core::Format::Zip => Self::Zip,
            core::Format::SevenZ => Self::SevenZ,
            core::Format::Rar => Self::Rar,
            core::Format::Tar => Self::Tar,
            core::Format::TarGz => Self::TarGz,
            core::Format::TarBz2 => Self::TarBz2,
            core::Format::TarXz => Self::TarXz,
            core::Format::TarZst => Self::TarZst,
            core::Format::Gz => Self::Gz,
            core::Format::Bz2 => Self::Bz2,
            core::Format::Xz => Self::Xz,
            core::Format::Zst => Self::Zst,
        }
    }
}

impl From<ArchiveFormat> for core::Format {
    fn from(f: ArchiveFormat) -> Self {
        match f {
            ArchiveFormat::Zip => Self::Zip,
            ArchiveFormat::SevenZ => Self::SevenZ,
            ArchiveFormat::Rar => Self::Rar,
            ArchiveFormat::Tar => Self::Tar,
            ArchiveFormat::TarGz => Self::TarGz,
            ArchiveFormat::TarBz2 => Self::TarBz2,
            ArchiveFormat::TarXz => Self::TarXz,
            ArchiveFormat::TarZst => Self::TarZst,
            ArchiveFormat::Gz => Self::Gz,
            ArchiveFormat::Bz2 => Self::Bz2,
            ArchiveFormat::Xz => Self::Xz,
            ArchiveFormat::Zst => Self::Zst,
        }
    }
}

/// 错误。界面按种类决定怎么反应（比如要密码时弹输入框），`message` 是可以直接显示的说明，
/// 语言由 `set_language` 决定。
#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum MzError {
    #[error("需要密码")]
    PasswordRequired,
    #[error("密码错误")]
    WrongPassword,
    #[error("已取消")]
    Cancelled,
    #[error("不是能识别的压缩包")]
    UnknownFormat,
    #[error("{message}")]
    MissingVolume { message: String },
    #[error("{message}")]
    Unsupported { message: String },
    #[error("{message}")]
    Corrupt { message: String },
    #[error("{message}")]
    Io { message: String },
    #[error("{message}")]
    Other { message: String },
}

impl From<core::Error> for MzError {
    fn from(e: core::Error) -> Self {
        let message = e.to_string();
        match e {
            core::Error::PasswordRequired => Self::PasswordRequired,
            core::Error::WrongPassword => Self::WrongPassword,
            core::Error::Cancelled => Self::Cancelled,
            core::Error::UnknownFormat => Self::UnknownFormat,
            core::Error::MissingVolume(_) => Self::MissingVolume { message },
            core::Error::Unsupported(_) => Self::Unsupported { message },
            core::Error::Corrupt(_) => Self::Corrupt { message },
            core::Error::Io(_) => Self::Io { message },
            core::Error::Other(_) => Self::Other { message },
        }
    }
}

type Result<T> = std::result::Result<T, MzError>;

#[derive(Debug, Clone, uniffi::Record)]
pub struct EntryInfo {
    pub index: u64,
    /// 包内路径，`/` 分隔
    pub path: String,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub link_target: Option<String>,
    pub size: u64,
    pub packed_size: u64,
    /// 修改时间（Unix 秒）
    pub mtime: Option<i64>,
    pub encrypted: bool,
    pub crc32: Option<u32>,
    pub method: String,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct ArchiveSummary {
    pub format: ArchiveFormat,
    pub format_label: String,
    pub encoding: String,
    pub encoding_detected: bool,
    pub solid: bool,
    pub encrypted: bool,
    pub volumes: u32,
    pub comment: String,
    pub file_count: u64,
    pub dir_count: u64,
    /// 解压后的总大小
    pub total_size: u64,
    /// 压缩包文件（含全部分卷）的大小
    pub archive_size: u64,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct OpenRequest {
    pub path: String,
    pub password: Option<String>,
    /// 手动指定文件名编码；None 自动识别
    pub encoding: Option<String>,
    /// 自动识别拿不准时的偏好（按系统语言给）
    pub prefer_encoding: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ConflictPolicy {
    Rename,
    Overwrite,
    Skip,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct ExtractRequest {
    pub dest: String,
    /// 顶层不止一项时放进以压缩包命名的文件夹
    pub smart_folder: bool,
    pub conflict: ConflictPolicy,
    /// 取包内子目录里的东西时去掉的路径前缀
    pub strip_prefix: String,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct ExtractResult {
    pub outputs: Vec<String>,
    pub files: u64,
    pub bytes: u64,
    pub skipped: Vec<String>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct CreateRequest {
    pub dest: String,
    pub inputs: Vec<String>,
    pub format: ArchiveFormat,
    pub level: u32,
    pub password: Option<String>,
    pub encrypt_names: bool,
    pub volume_size: Option<u64>,
    pub threads: u32,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct EncodingChoice {
    /// 传给 `OpenRequest.encoding` 的名字
    pub label: String,
    /// 给人看的名字
    pub name: String,
}

/// 进度回调。在工作线程上被调用，大约每 60 毫秒一次。
#[uniffi::export(callback_interface)]
pub trait ProgressListener: Send + Sync {
    fn on_progress(&self, done: u64, total: u64, current: String);
}

/// 取消开关：界面留着它，要取消时调 `cancel`。
#[derive(uniffi::Object)]
pub struct CancelToken {
    flag: Arc<AtomicBool>,
}

#[uniffi::export]
impl CancelToken {
    #[uniffi::constructor]
    pub fn new() -> Arc<Self> {
        Arc::new(CancelToken { flag: Arc::new(AtomicBool::new(false)) })
    }
    pub fn cancel(&self) {
        self.flag.store(true, Ordering::SeqCst);
    }
    pub fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }
}

fn control(listener: Option<Box<dyn ProgressListener>>, cancel: Option<Arc<CancelToken>>) -> core::Control {
    let ctl = match cancel {
        Some(c) => core::Control::with_cancel(c.flag.clone()),
        None => core::Control::new(),
    };
    match listener {
        Some(l) => ctl.on_progress(move |p| l.on_progress(p.done, p.total, p.current.clone())),
        None => ctl,
    }
}

/// 一个打开的压缩包。
#[derive(uniffi::Object)]
pub struct Archive {
    backend: Mutex<Box<dyn core::Backend>>,
    path: PathBuf,
    archive_size: u64,
}

impl Archive {
    fn lock(&self) -> std::sync::MutexGuard<'_, Box<dyn core::Backend>> {
        // 上一次操作 panic 也不影响再用：后端里没有会被破坏的不变量
        self.backend.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[uniffi::export]
impl Archive {
    /// 打开压缩包并读出目录。压缩的 tar 要完整扫一遍，可能需要一些时间，所以可以取消。
    #[uniffi::constructor]
    pub fn open(request: OpenRequest, cancel: Option<Arc<CancelToken>>) -> Result<Arc<Self>> {
        let path = PathBuf::from(&request.path);
        let opts = core::OpenOptions {
            password: request.password.filter(|p| !p.is_empty()),
            encoding: request.encoding.filter(|e| !e.is_empty()),
            prefer_encoding: request.prefer_encoding,
        };
        let ctl = control(None, cancel);
        let backend = core::open(&path, &opts, &ctl)?;
        let archive_size = core::source::Source::open(&path).map(|s| s.total).unwrap_or(0);
        Ok(Arc::new(Archive { backend: Mutex::new(backend), path, archive_size }))
    }

    pub fn summary(&self) -> ArchiveSummary {
        let b = self.lock();
        let info = b.info();
        let entries = b.entries();
        ArchiveSummary {
            format: info.format.into(),
            format_label: info.format.label().to_string(),
            encoding: info.encoding.clone(),
            encoding_detected: info.encoding_detected,
            solid: info.solid,
            encrypted: info.encrypted,
            volumes: info.volumes as u32,
            comment: info.comment.clone(),
            file_count: entries.iter().filter(|e| !e.is_dir).count() as u64,
            dir_count: entries.iter().filter(|e| e.is_dir).count() as u64,
            total_size: entries.iter().map(|e| e.size).sum(),
            archive_size: self.archive_size,
        }
    }

    pub fn entries(&self) -> Vec<EntryInfo> {
        self.lock()
            .entries()
            .iter()
            .map(|e| EntryInfo {
                index: e.index as u64,
                path: e.path.clone(),
                is_dir: e.is_dir,
                is_symlink: e.is_symlink,
                link_target: e.link_target.clone(),
                size: e.size,
                packed_size: e.packed_size,
                mtime: e.mtime,
                encrypted: e.encrypted,
                crc32: e.crc32,
                method: e.method.clone(),
            })
            .collect()
    }

    /// 压缩包去掉扩展名后的名字（解压时建文件夹用）。
    pub fn stem(&self) -> String {
        core::archive_stem(&self.path)
    }

    /// 解压。`indices` 为 None 表示全部；给了下标就只解这些（目录要连同里面的条目一起给）。
    pub fn extract(
        &self,
        indices: Option<Vec<u64>>,
        request: ExtractRequest,
        listener: Option<Box<dyn ProgressListener>>,
        cancel: Option<Arc<CancelToken>>,
    ) -> Result<ExtractResult> {
        let ctl = control(listener, cancel);
        let mut b = self.lock();
        let count = b.entries().len();
        let picked: Option<Vec<usize>> = indices.map(|v| v.into_iter().map(|i| i as usize).filter(|i| *i < count).collect());
        let opts = core::ExtractOptions {
            dest: PathBuf::from(request.dest),
            smart_folder: request.smart_folder,
            archive_name: core::archive_stem(&self.path),
            conflict: match request.conflict {
                ConflictPolicy::Rename => core::Conflict::Rename,
                ConflictPolicy::Overwrite => core::Conflict::Overwrite,
                ConflictPolicy::Skip => core::Conflict::Skip,
            },
            strip_prefix: request.strip_prefix,
            archive_path: Some(self.path.clone()),
        };
        let report = core::extract_to_dir(b.as_mut(), picked.as_deref(), &opts, &ctl)?;
        Ok(ExtractResult {
            outputs: report.outputs.iter().map(|p| p.to_string_lossy().into_owned()).collect(),
            files: report.files,
            bytes: report.bytes,
            skipped: report.skipped,
        })
    }

    /// 能不能删除包里的条目（RAR 和分卷的压缩包不行）。
    pub fn can_delete(&self) -> bool {
        self.lock().can_delete()
    }

    /// 删除条目并更新压缩包文件；目录要连同里面的条目一起给。成功后要重新打开压缩包。
    pub fn delete_entries(
        &self,
        indices: Vec<u64>,
        listener: Option<Box<dyn ProgressListener>>,
        cancel: Option<Arc<CancelToken>>,
    ) -> Result<()> {
        let ctl = control(listener, cancel);
        let mut b = self.lock();
        let count = b.entries().len();
        let mut picked: Vec<usize> = indices.into_iter().map(|i| i as usize).filter(|i| *i < count).collect();
        picked.sort_unstable();
        picked.dedup();
        Ok(b.delete(&picked, &ctl)?)
    }

    /// 给包里的文件或文件夹改名（`path` 是它现在的包内路径，`new_name` 只是名字，不带目录）。
    /// 成功后要重新打开压缩包。能删除的格式都能改名。
    pub fn rename_entry(
        &self,
        path: String,
        new_name: String,
        listener: Option<Box<dyn ProgressListener>>,
        cancel: Option<Arc<CancelToken>>,
    ) -> Result<()> {
        let ctl = control(listener, cancel);
        Ok(self.lock().rename(&path, &new_name, &ctl)?)
    }

    /// 把磁盘上的文件和文件夹加进包里的 `dest_dir`（空串是最外层），同名文件被替换。
    /// 成功后要重新打开压缩包。能删除的格式都能添加。
    pub fn add_files(
        &self,
        paths: Vec<String>,
        dest_dir: String,
        listener: Option<Box<dyn ProgressListener>>,
        cancel: Option<Arc<CancelToken>>,
    ) -> Result<()> {
        let ctl = control(listener, cancel);
        let inputs: Vec<std::path::PathBuf> = paths.into_iter().map(Into::into).collect();
        Ok(self.lock().add(&inputs, &dest_dir, &ctl)?)
    }

    /// 完整校验一遍，返回校验过的文件数。
    pub fn test(&self, listener: Option<Box<dyn ProgressListener>>, cancel: Option<Arc<CancelToken>>) -> Result<u64> {
        let ctl = control(listener, cancel);
        let mut b = self.lock();
        Ok(core::test_archive(b.as_mut(), None, &ctl)?)
    }

    /// 把一个文件读进内存（预览用），超过 `limit` 字节报错。
    pub fn read_entry(&self, index: u64, limit: u64, cancel: Option<Arc<CancelToken>>) -> Result<Vec<u8>> {
        let ctl = control(None, cancel);
        let mut b = self.lock();
        if index as usize >= b.entries().len() {
            return Err(MzError::Other { message: core::i18n::tr("条目不存在").into_owned() });
        }
        Ok(core::read_entry(b.as_mut(), index as usize, limit as usize, &ctl)?)
    }
}

/// 创建压缩包，返回生成的文件（分卷时有多个）。
#[uniffi::export]
pub fn create_archive(
    request: CreateRequest,
    listener: Option<Box<dyn ProgressListener>>,
    cancel: Option<Arc<CancelToken>>,
) -> Result<Vec<String>> {
    let ctl = control(listener, cancel);
    let inputs: Vec<PathBuf> = request.inputs.iter().map(PathBuf::from).collect();
    let items = core::collect_inputs(&inputs, true, &ctl)?;
    let mut opts = core::CreateOptions::new(request.format.into());
    opts.level = request.level.min(9);
    opts.password = request.password.filter(|p| !p.is_empty());
    opts.encrypt_names = request.encrypt_names;
    opts.volume_size = request.volume_size.filter(|v| *v > 0);
    opts.threads = request.threads as usize;
    let parts = core::create(Path::new(&request.dest), &items, &opts, &ctl)?;
    Ok(parts.iter().map(|p| p.to_string_lossy().into_owned()).collect())
}

/// 可以手动选择的文件名编码。
#[uniffi::export]
pub fn encoding_choices() -> Vec<EncodingChoice> {
    core::encoding::CHOICES.iter().map(|c| EncodingChoice { label: c.0.to_string(), name: c.1.to_string() }).collect()
}

/// 按文件名推断压缩格式。
#[uniffi::export]
pub fn format_for_file_name(name: String) -> Option<ArchiveFormat> {
    core::Format::from_file_name(&name).map(Into::into)
}

/// 格式的扩展名（不带点）和显示名。
#[uniffi::export]
pub fn format_extension(format: ArchiveFormat) -> String {
    core::Format::from(format).extension().to_string()
}

#[uniffi::export]
pub fn format_label(format: ArchiveFormat) -> String {
    core::Format::from(format).label().to_string()
}

#[uniffi::export]
pub fn format_supports_password(format: ArchiveFormat) -> bool {
    core::Format::from(format).supports_password()
}

/// 压缩包去掉扩展名后的名字。
#[uniffi::export]
pub fn archive_stem(path: String) -> String {
    core::archive_stem(Path::new(&path))
}

/// 找一个不和已有文件重名的路径（`名字 2.zip` 这样）。
#[uniffi::export]
pub fn unique_path(path: String) -> String {
    core::extract::unique_path(Path::new(&path)).to_string_lossy().into_owned()
}

/// 引擎的提示文字用哪种语言：`zh` 开头的语言代码用中文，其余用英文。界面启动时按自己的语言设一次。
#[uniffi::export]
pub fn set_language(code: String) {
    core::i18n::set_language(&code);
}

#[uniffi::export]
pub fn engine_version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}
