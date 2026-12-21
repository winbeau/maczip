//! 压缩包的字节来源：把单个文件或一组分卷当成一条连续的字节流来读写。
use crate::error::{Error, Result};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// 一个压缩包对应的全部物理文件（单文件时只有一项）。
#[derive(Debug, Clone)]
pub struct Source {
    pub parts: Vec<(PathBuf, u64)>,
    pub total: u64,
    /// 用户实际打开的那个文件。
    pub opened: PathBuf,
}

impl Source {
    /// 打开一个文件；如果它是 `.001` 这类分卷或带 `.z01` 的分卷 zip，自动把全部分卷找齐。
    pub fn open(path: &Path) -> Result<Source> {
        let mut paths = volume_set(path)?;
        if paths.is_empty() {
            paths.push(path.to_path_buf());
        }
        let mut parts = Vec::with_capacity(paths.len());
        let mut total = 0u64;
        for p in paths {
            let len = std::fs::metadata(&p)?.len();
            total += len;
            parts.push((p, len));
        }
        Ok(Source { parts, total, opened: path.to_path_buf() })
    }

    /// 只用给定的单个文件，不找分卷。
    pub fn single(path: &Path) -> Result<Source> {
        let len = std::fs::metadata(path)?.len();
        Ok(Source { parts: vec![(path.to_path_buf(), len)], total: len, opened: path.to_path_buf() })
    }

    /// 新开一个独立的读取句柄（每个句柄有自己的位置）。
    pub fn reader(&self) -> MultiReader {
        MultiReader { parts: self.parts.clone(), total: self.total, pos: 0, current: None }
    }

    /// 第一卷的路径（用来推导压缩包名字）。
    pub fn first_path(&self) -> &Path {
        &self.parts[0].0
    }

    /// 某一卷在整条流里的起始偏移。
    pub fn part_offset(&self, index: usize) -> u64 {
        self.parts.iter().take(index).map(|p| p.1).sum()
    }
}

/// 找出一个分卷集合的全部文件；不是分卷就返回空表。
fn volume_set(path: &Path) -> Result<Vec<PathBuf>> {
    let name = match path.file_name().and_then(|n| n.to_str()) {
        Some(n) => n,
        None => return Ok(vec![]),
    };
    let dir = path.parent().unwrap_or(Path::new("."));
    // 形如 name.7z.001 / name.zip.002：数字扩展名，至少三位
    if let Some((base, ext)) = name.rsplit_once('.') {
        if ext.len() >= 3 && ext.bytes().all(|b| b.is_ascii_digit()) {
            let width = ext.len();
            let mut out = Vec::new();
            let mut i = 1u32;
            loop {
                let p = dir.join(format!("{base}.{i:0width$}"));
                if p.is_file() {
                    out.push(p);
                    i += 1;
                } else {
                    break;
                }
            }
            if out.is_empty() || !out.iter().any(|p| p == path) {
                return Err(Error::MissingVolume(format!("{base}.{:0width$}", i)));
            }
            return Ok(out);
        }
        // PKWARE 分卷 zip：name.z01、name.z02 … 最后一卷是 name.zip
        if ext.eq_ignore_ascii_case("zip") {
            let mut out = Vec::new();
            let mut i = 1u32;
            loop {
                let lower = dir.join(format!("{base}.z{i:02}"));
                let upper = dir.join(format!("{base}.Z{i:02}"));
                if lower.is_file() {
                    out.push(lower);
                } else if upper.is_file() {
                    out.push(upper);
                } else {
                    break;
                }
                i += 1;
            }
            if !out.is_empty() {
                out.push(path.to_path_buf());
                return Ok(out);
            }
        }
    }
    Ok(vec![])
}

/// 把多个分卷拼成一条可随机访问的流。
pub struct MultiReader {
    parts: Vec<(PathBuf, u64)>,
    total: u64,
    pos: u64,
    current: Option<(usize, File)>,
}

impl MultiReader {
    pub fn len(&self) -> u64 {
        self.total
    }
    pub fn is_empty(&self) -> bool {
        self.total == 0
    }
    /// 定位 pos 落在哪一卷、卷内偏移多少。
    fn locate(&self, pos: u64) -> Option<(usize, u64)> {
        let mut start = 0u64;
        for (i, (_, len)) in self.parts.iter().enumerate() {
            if pos < start + len {
                return Some((i, pos - start));
            }
            start += len;
        }
        None
    }
}

impl Read for MultiReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() || self.pos >= self.total {
            return Ok(0);
        }
        let Some((idx, off)) = self.locate(self.pos) else { return Ok(0) };
        let need_open = !matches!(&self.current, Some((i, _)) if *i == idx);
        if need_open {
            let f = File::open(&self.parts[idx].0)?;
            self.current = Some((idx, f));
        }
        let (_, file) = self.current.as_mut().unwrap();
        file.seek(SeekFrom::Start(off))?;
        let room = (self.parts[idx].1 - off).min(buf.len() as u64) as usize;
        let n = file.read(&mut buf[..room])?;
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for MultiReader {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let new = match to {
            SeekFrom::Start(p) => p as i128,
            SeekFrom::End(d) => self.total as i128 + d as i128,
            SeekFrom::Current(d) => self.pos as i128 + d as i128,
        };
        if new < 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "seek 到负位置"));
        }
        self.pos = new as u64;
        Ok(self.pos)
    }
}

/// 只读流里的一段 [start, start+len)。
pub struct Slice<R> {
    inner: R,
    start: u64,
    len: u64,
    pos: u64,
    positioned: bool,
}

impl<R: Read + Seek> Slice<R> {
    pub fn new(inner: R, start: u64, len: u64) -> Self {
        Slice { inner, start, len, pos: 0, positioned: false }
    }
}

impl<R: Read + Seek> Read for Slice<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.len {
            return Ok(0);
        }
        if !self.positioned {
            self.inner.seek(SeekFrom::Start(self.start + self.pos))?;
            self.positioned = true;
        }
        let room = (self.len - self.pos).min(buf.len() as u64) as usize;
        let n = self.inner.read(&mut buf[..room])?;
        self.pos += n as u64;
        Ok(n)
    }
}

/// 写入端：要么写单个文件，要么按固定大小切成 `.001`、`.002`…。
/// 支持回头改写已经写过的位置（zip 回填大小、7z 回填文件头都要用）。
pub struct VolumeWriter {
    base: PathBuf,
    volume_size: Option<u64>,
    pos: u64,
    len: u64,
    current: Option<(u64, File)>,
    created: Vec<PathBuf>,
}

impl VolumeWriter {
    /// `volume_size` 为 None 时直接写 `base`；否则写 `base.001`、`base.002`…
    pub fn create(base: &Path, volume_size: Option<u64>) -> Result<VolumeWriter> {
        let volume_size = volume_size.filter(|v| *v > 0);
        Ok(VolumeWriter { base: base.to_path_buf(), volume_size, pos: 0, len: 0, current: None, created: Vec::new() })
    }

    fn part_path(&self, index: u64) -> PathBuf {
        match self.volume_size {
            None => self.base.clone(),
            Some(_) => {
                let mut s = self.base.as_os_str().to_owned();
                s.push(format!(".{:03}", index + 1));
                PathBuf::from(s)
            }
        }
    }

    fn file_for(&mut self, index: u64) -> io::Result<&mut File> {
        let reuse = matches!(&self.current, Some((i, _)) if *i == index);
        if !reuse {
            let path = self.part_path(index);
            let exists = self.created.contains(&path);
            let f = if exists {
                std::fs::OpenOptions::new().read(true).write(true).open(&path)?
            } else {
                let f = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(true).open(&path)?;
                self.created.push(path);
                f
            };
            self.current = Some((index, f));
        }
        Ok(&mut self.current.as_mut().unwrap().1)
    }

    /// 已经创建的全部文件。
    pub fn paths(&self) -> &[PathBuf] {
        &self.created
    }

    /// 结束写入并返回全部文件路径。
    pub fn finish(mut self) -> Result<Vec<PathBuf>> {
        if let Some((_, f)) = self.current.as_mut() {
            f.flush()?;
        }
        if self.created.is_empty() {
            // 空输出也要留下一个文件
            self.file_for(0)?;
        }
        Ok(std::mem::take(&mut self.created))
    }

    /// 出错或取消时删掉已经写出的文件。
    pub fn discard(mut self) {
        self.current = None;
        for p in self.created.drain(..) {
            let _ = std::fs::remove_file(p);
        }
    }
}

impl Write for VolumeWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let (index, off, room) = match self.volume_size {
            None => (0, self.pos, buf.len()),
            Some(v) => {
                let off = self.pos % v;
                (self.pos / v, off, ((v - off).min(buf.len() as u64)) as usize)
            }
        };
        let f = self.file_for(index)?;
        f.seek(SeekFrom::Start(off))?;
        f.write_all(&buf[..room])?;
        self.pos += room as u64;
        self.len = self.len.max(self.pos);
        Ok(room)
    }
    fn flush(&mut self) -> io::Result<()> {
        if let Some((_, f)) = self.current.as_mut() {
            f.flush()?;
        }
        Ok(())
    }
}

impl Seek for VolumeWriter {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let new = match to {
            SeekFrom::Start(p) => p as i128,
            SeekFrom::End(d) => self.len as i128 + d as i128,
            SeekFrom::Current(d) => self.pos as i128 + d as i128,
        };
        if new < 0 || new as u64 > self.len {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "seek 超出已写范围"));
        }
        self.pos = new as u64;
        Ok(self.pos)
    }
}
