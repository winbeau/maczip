//! 引擎统一的错误类型。
use std::io;

#[derive(thiserror::Error, Debug)]
pub enum Error {
    #[error("读写失败：{0}")]
    Io(#[from] io::Error),
    #[error("无法识别的压缩格式")]
    UnknownFormat,
    #[error("暂不支持：{0}")]
    Unsupported(String),
    #[error("压缩包已损坏：{0}")]
    Corrupt(String),
    #[error("需要密码")]
    PasswordRequired,
    #[error("密码错误")]
    WrongPassword,
    #[error("已取消")]
    Cancelled,
    #[error("缺少分卷：{0}")]
    MissingVolume(String),
    #[error("{0}")]
    Other(String),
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
