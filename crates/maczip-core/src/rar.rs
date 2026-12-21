//! RAR 解压（只读）。解码交给 rars 这个库——它是照公开资料从头写的 Rust 实现，
//! 没有用 unRAR 的源码，所以不受 unRAR 许可证约束。这里只做适配：找齐分卷、
//! 把条目信息换成我们的模型、把解出的数据送进 sink。
//!
//! RAR 的压缩算法受许可限制不能实现，所以没有「创建 RAR」。
use crate::encoding;
use crate::error::{Error, Result};
use crate::model::*;
use rars::{Archive, ArchiveMember, ArchiveReadOptions, ExtractionDecision, ReadCancellation};
use std::collections::{HashMap, VecDeque};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{sync_channel, RecvTimeoutError, SyncSender};
use std::time::Duration;

pub fn sniff(head: &[u8]) -> bool {
    head.starts_with(b"Rar!\x1a\x07\x00") || head.starts_with(b"Rar!\x1a\x07\x01\x00") || head.starts_with(b"RE~^")
}

/// 找齐一个分卷集合。两种命名：`名字.part1.rar`、`名字.part2.rar`…（位数不定），
/// 或老式的 `名字.rar`、`名字.r00`、`名字.r01`…。不是分卷就只返回它自己。
pub fn volume_paths(path: &Path) -> Vec<PathBuf> {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else { return vec![path.to_path_buf()] };
    let dir = path.parent().unwrap_or(Path::new("."));
    let lower = name.to_ascii_lowercase();
    if let Some(stem) = lower.strip_suffix(".rar") {
        if let Some(pos) = stem.rfind(".part") {
            let digits = &stem[pos + 5..];
            if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
                let (prefix, width) = (&name[..pos + 5], digits.len());
                let mut out = Vec::new();
                for n in 1.. {
                    let p = dir.join(format!("{prefix}{n:0width$}{}", &name[name.len() - 4..]));
                    if !p.exists() {
                        break;
                    }
                    out.push(p);
                }
                if !out.is_empty() {
                    return out;
                }
            }
        }
        // 老式：.rar 之后是 .r00、.r01…
        let base = &name[..name.len() - 4];
        let mut out = vec![path.to_path_buf()];
        for n in 0..1000 {
            let lower_ext = dir.join(format!("{base}.r{n:02}"));
            let upper_ext = dir.join(format!("{base}.R{n:02}"));
            if lower_ext.exists() {
                out.push(lower_ext);
            } else if upper_ext.exists() {
                out.push(upper_ext);
            } else {
                break;
            }
        }
        return out;
    }
    // 用户点开的是 .r00 这类：回到 .rar 重新找
    // 按字节看结尾，免得中文名字被从一个字的中间切开
    let tail = lower.as_bytes();
    if tail.len() > 4 && tail[tail.len() - 4..].starts_with(b".r") && tail[tail.len() - 2..].iter().all(|b| b.is_ascii_digit()) {
        let base = &name[..name.len() - 4];
        for ext in ["rar", "RAR"] {
            let first = dir.join(format!("{base}.{ext}"));
            if first.exists() {
                return volume_paths(&first);
            }
        }
    }
    vec![path.to_path_buf()]
}

fn map_error(e: rars::Error) -> Error {
    use rars::Error as R;
    match e.root_cause() {
        R::NeedPassword => Error::PasswordRequired,
        R::WrongPasswordOrCorruptData => Error::WrongPassword,
        R::Cancelled => Error::Cancelled,
        R::MissingVolume => Error::MissingVolume("RAR 分卷不全".into()),
        R::UnsupportedSignature | R::UnsupportedVersion(_) => Error::UnknownFormat,
        _ => match e.kind() {
            rars::error::ErrorKind::UnsupportedFeature | rars::error::ErrorKind::UnsupportedFormat => Error::Unsupported(format!("RAR：{e}")),
            rars::error::ErrorKind::Io => Error::Io(io::Error::other(e.to_string())),
            _ => Error::Corrupt(format!("RAR：{e}")),
        },
    }
}

fn read_options<'a>(password: Option<&'a [u8]>, cancel: Option<&'a ReadCancellation>) -> ArchiveReadOptions<'a> {
    let mut o = ArchiveReadOptions::default();
    o.password = password;
    o.cancellation = cancel;
    o
}

fn open_volumes(paths: &[PathBuf], password: Option<&[u8]>, cancel: Option<&ReadCancellation>) -> Result<Vec<Archive>> {
    paths.iter().map(|p| rars::ArchiveReader::read_path_with_options(p, read_options(password, cancel)).map_err(map_error)).collect()
}

fn list_members(archives: &[Archive]) -> Result<Vec<ArchiveMember>> {
    if archives.len() == 1 {
        Ok(archives[0].members().map(|m| m.to_owned()).collect())
    } else {
        rars::volume_members(archives).map_err(map_error)
    }
}

pub struct RarBackend {
    paths: Vec<PathBuf>,
    info: ArchiveInfo,
    entries: Vec<Entry>,
    /// 库里用来认条目的原始名字
    raw_names: Vec<Vec<u8>>,
    solid: bool,
    password: Option<String>,
}

impl RarBackend {
    pub fn open(path: &Path, opts: &OpenOptions) -> Result<RarBackend> {
        let paths = volume_paths(path);
        let password = opts.password.clone();
        let archives = open_volumes(&paths, password.as_deref().map(|p| p.as_bytes()), None)?;
        let header_encrypted = archives.iter().any(|a| a.has_encrypted_headers());
        if archives.len() == 1 && archives[0].is_volume() && paths.len() == 1 {
            // 标记为分卷却只找到一个文件：能列多少列多少，解压时库会报缺卷
        }
        let members = list_members(&archives)?;

        // 老版本 RAR 的非 Unicode 名字要猜编码
        let legacy: Vec<&[u8]> = members.iter().map(|m| m.meta.name.as_slice()).filter(|n| std::str::from_utf8(n).is_err()).collect();
        let (label, detected) = match &opts.encoding {
            Some(l) => (encoding::CHOICES.iter().find(|c| c.0.eq_ignore_ascii_case(l)).map(|c| c.0).unwrap_or("UTF-8"), false),
            None if legacy.is_empty() => ("UTF-8", false),
            None => encoding::detect(&legacy, &opts.prefer_encoding),
        };

        let mut entries = Vec::with_capacity(members.len());
        let mut raw_names = Vec::with_capacity(members.len());
        let mut solid = false;
        for m in &members {
            solid |= m.is_solid();
            let text = match std::str::from_utf8(&m.meta.name) {
                Ok(s) => s.to_string(),
                Err(_) => encoding::decode_with(label, &m.meta.name),
            };
            let link = m.readable_redirection().map(|r| String::from_utf8_lossy(&r.target_name).replace('\\', "/"));
            // 属性来自 Unix 时就是权限位；来自 Windows 时不当作权限
            let unix_host = matches!(m.meta.host_os, Some(1) | Some(3));
            let mode = if unix_host && m.meta.file_attr & 0o170000 != 0 { Some(m.meta.file_attr as u32) } else { None };
            entries.push(Entry {
                index: entries.len(),
                path: normalize_path(&text, true).unwrap_or_else(|| sanitize_path(&text, true)),
                is_dir: m.meta.is_directory,
                is_symlink: link.is_some(),
                link_target: link,
                size: if m.meta.is_directory { 0 } else { m.meta.unpacked_size },
                packed_size: m.meta.packed_size,
                mtime: m.meta.modification_time().map(|t| t.unix_seconds()),
                encrypted: m.meta.is_encrypted,
                crc32: m.crc32(),
                mode,
                method: if m.meta.is_stored { "Store".into() } else { "RAR".into() },
            });
            raw_names.push(m.meta.name.clone());
        }
        let info = ArchiveInfo {
            format: Format::Rar,
            encoding: label.to_string(),
            encoding_detected: detected,
            solid,
            encrypted: header_encrypted || entries.iter().any(|e| e.encrypted),
            volumes: paths.len(),
            comment: String::new(),
        };
        Ok(RarBackend { paths, info, entries, raw_names, solid, password })
    }
}

/// 工作线程发回来的消息。
enum Msg {
    Begin(usize),
    Data(Vec<u8>),
    End,
}

/// 交给库的输出口：把数据通过通道送回调用线程。
struct ChannelWriter {
    tx: SyncSender<Msg>,
}

impl Write for ChannelWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.tx.send(Msg::Data(buf.to_vec())).map_err(|_| io::Error::other("接收方已停止"))?;
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for ChannelWriter {
    fn drop(&mut self) {
        let _ = self.tx.send(Msg::End);
    }
}

impl Backend for RarBackend {
    fn info(&self) -> &ArchiveInfo {
        &self.info
    }
    fn entries(&self) -> &[Entry] {
        &self.entries
    }
    fn extract(&mut self, indices: &[usize], sink: &mut dyn EntrySink, ctl: &Control) -> Result<()> {
        // 目录和链接不需要解码，直接处理
        let mut wanted: HashMap<Vec<u8>, VecDeque<usize>> = HashMap::new();
        let mut remaining = 0usize;
        for &i in indices {
            ctl.check()?;
            let e = &self.entries[i];
            if e.is_dir || e.is_symlink {
                let e = e.clone();
                if sink.begin(&e)? {
                    sink.end(&e)?;
                }
            } else {
                wanted.entry(self.raw_names[i].clone()).or_default().push_back(i);
                remaining += 1;
            }
        }
        if remaining == 0 {
            return Ok(());
        }
        if self.entries.iter().any(|e| e.encrypted) && self.password.is_none() && indices.iter().any(|&i| self.entries[i].encrypted) {
            return Err(Error::PasswordRequired);
        }

        let (tx, rx) = sync_channel::<Msg>(16);
        let cancel = ReadCancellation::new();
        let worker_cancel = cancel.clone();
        let paths = self.paths.clone();
        let password = self.password.clone();
        let solid = self.solid;
        // 解码在工作线程里跑；sink 留在当前线程
        let worker = std::thread::Builder::new()
            .name("maczip-rar".into())
            .spawn(move || -> Result<()> {
                let pw = password.as_deref().map(|p| p.as_bytes());
                let archives = open_volumes(&paths, pw, Some(&worker_cancel))?;
                let mut wanted = wanted;
                let mut left = remaining;
                let mut pick = |name: &[u8]| -> Option<usize> { wanted.get_mut(name).and_then(|q| q.pop_front()) };
                if archives.len() == 1 {
                    let r = archives[0].extract_with_control(read_options(pw, Some(&worker_cancel)), |member| {
                        if left == 0 {
                            return Ok(ExtractionDecision::Stop);
                        }
                        if !member.meta.has_payload() || member.meta.is_redirection {
                            return Ok(ExtractionDecision::Skip);
                        }
                        match pick(&member.meta.name) {
                            Some(i) => {
                                left -= 1;
                                tx.send(Msg::Begin(i)).map_err(|_| rars::Error::Cancelled)?;
                                Ok(ExtractionDecision::Extract(Box::new(ChannelWriter { tx: tx.clone() })))
                            }
                            // 固实压缩里后面的文件依赖前面的数据，不要的也得解一遍
                            None if solid => Ok(ExtractionDecision::Extract(Box::new(io::sink()))),
                            None => Ok(ExtractionDecision::Skip),
                        }
                    });
                    r.map(|_| ()).map_err(map_error)
                } else {
                    rars::extract_volumes_to_with_options(&archives, read_options(pw, Some(&worker_cancel)), |meta| {
                        if meta.is_directory {
                            return Ok(Box::new(io::sink()) as Box<dyn Write>);
                        }
                        match pick(&meta.name) {
                            Some(i) => {
                                tx.send(Msg::Begin(i)).map_err(|_| rars::Error::Cancelled)?;
                                Ok(Box::new(ChannelWriter { tx: tx.clone() }) as Box<dyn Write>)
                            }
                            None => Ok(Box::new(io::sink()) as Box<dyn Write>),
                        }
                    })
                    .map_err(map_error)
                }
            })
            .map_err(Error::Io)?;

        // 当前线程：把收到的数据交给 sink
        let mut current: Option<(Entry, bool, u64)> = None;
        let mut failure: Option<Error> = None;
        loop {
            if ctl.is_cancelled() {
                cancel.cancel();
                failure.get_or_insert(Error::Cancelled);
                break;
            }
            let msg = match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(m) => m,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => break,
            };
            let step: Result<()> = match msg {
                Msg::Begin(i) => {
                    let entry = self.entries[i].clone();
                    ctl.set_current(&entry.path);
                    sink.begin(&entry).map(|accept| current = Some((entry, accept, 0)))
                }
                Msg::Data(data) => match current.as_mut() {
                    Some((_, accept, n)) => {
                        *n += data.len() as u64;
                        ctl.advance(data.len() as u64);
                        if *accept { sink.write(&data) } else { Ok(()) }
                    }
                    None => Ok(()),
                },
                Msg::End => match current.take() {
                    Some((entry, true, _)) => sink.end(&entry),
                    _ => Ok(()),
                },
            };
            if let Err(e) = step {
                cancel.cancel();
                failure = Some(e);
                break;
            }
        }
        // 丢掉接收端让工作线程的发送立刻失败，然后等它退出
        drop(rx);
        let outcome = worker.join().unwrap_or_else(|_| Err(Error::Other("RAR 解码线程异常退出".into())));
        if let Some(e) = failure {
            return Err(e);
        }
        outcome
    }
}
