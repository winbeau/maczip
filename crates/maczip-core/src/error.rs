//! 引擎统一的错误类型。
use std::io;

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    UnknownFormat,
    Unsupported(String),
    Corrupt(String),
    PasswordRequired,
    WrongPassword,
    Cancelled,
    MissingVolume(String),
    Other(String),
}

impl std::fmt::Display for Error {
    /// 给用户看的说明，按当前语言输出（见 `i18n`）。提示都先按中文写，这里再换成当前语言：
    /// 大类和后面具体的原因分开翻译，再拼到一起。
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use crate::i18n::tr;
        let (kind, detail): (&str, Option<String>) = match self {
            Error::Io(e) => ("读写失败：{}", Some(e.to_string())),
            Error::UnknownFormat => ("无法识别的压缩格式", None),
            Error::Unsupported(what) => ("暂不支持：{}", Some(what.clone())),
            Error::Corrupt(what) => ("压缩包已损坏：{}", Some(what.clone())),
            Error::PasswordRequired => ("需要密码", None),
            Error::WrongPassword => ("密码错误", None),
            Error::Cancelled => ("已取消", None),
            Error::MissingVolume(what) => ("缺少分卷：{}", Some(what.clone())),
            Error::Other(what) => ("{}", Some(what.clone())),
        };
        match detail {
            Some(detail) => f.write_str(&tr(kind).replacen("{}", &tr(&detail), 1)),
            None => f.write_str(&tr(kind)),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Error::Io(e)
    }
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub fn corrupt(msg: impl Into<String>) -> Self {
        Error::Corrupt(msg.into())
    }
    pub fn unsupported(msg: impl Into<String>) -> Self {
        Error::Unsupported(msg.into())
    }
}

/// 取消时在 io 层用这个标记往外传，最后还原成 `Error::Cancelled`。
#[derive(Debug)]
pub struct CancelMarker;
impl std::fmt::Display for CancelMarker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("cancelled")
    }
}
impl std::error::Error for CancelMarker {}

/// 把 io 错误还原成引擎错误：识别取消标记，截断读取视为损坏。
pub fn from_io(e: io::Error) -> Error {
    if e.get_ref().map(|r| r.is::<CancelMarker>()).unwrap_or(false) {
        return Error::Cancelled;
    }
    match e.kind() {
        io::ErrorKind::UnexpectedEof => Error::Corrupt("数据意外结束".into()),
        io::ErrorKind::InvalidData => Error::Corrupt(e.to_string()),
        _ => Error::Io(e),
    }
}
