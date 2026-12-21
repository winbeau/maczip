//! 单流压缩格式（gzip / bzip2 / xz / zstd）的编解码封装。
//!
//! gzip 和 bzip2 本身是单线程算法。这两种格式都允许把多段独立压缩的数据直接拼在一起，
//! 所以这里把输入切成块、各块并行压缩、再按原顺序写出，速度随核数增长，任何工具都能解。
use rayon::prelude::*;
use std::io::{self, BufReader, Read, Write};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Codec {
    None,
    Gz,
    Bz2,
    Xz,
    Zst,
}

impl Codec {
    /// 按文件开头的特征字节判断。
    pub fn sniff(head: &[u8]) -> Codec {
        if head.starts_with(&[0x1f, 0x8b]) {
            Codec::Gz
        } else if head.starts_with(b"BZh") && head.len() > 3 && (b'1'..=b'9').contains(&head[3]) {
            Codec::Bz2
        } else if head.starts_with(&[0xFD, b'7', b'z', b'X', b'Z', 0]) {
            Codec::Xz
        } else if head.starts_with(&[0x28, 0xB5, 0x2F, 0xFD]) {
            Codec::Zst
        } else {
            Codec::None
        }
    }
}

/// 给原始字节流套上解压器。
pub fn decoder<'a, R: Read + 'a>(codec: Codec, raw: R) -> io::Result<Box<dyn Read + 'a>> {
    let raw = BufReader::with_capacity(256 * 1024, raw);
    Ok(match codec {
        Codec::None => Box::new(raw),
        Codec::Gz => Box::new(flate2::bufread::MultiGzDecoder::new(raw)),
        Codec::Bz2 => Box::new(bzip2::bufread::MultiBzDecoder::new(raw)),
        Codec::Xz => Box::new(lzma_rust2::XzReader::new(raw, true)),
        Codec::Zst => Box::new(zstd::stream::read::Decoder::with_buffer(raw)?),
    })
}

/// 分块并行压缩的写入器。
struct ParallelBlocks<W: Write> {
    inner: W,
    block: usize,
    batch: usize,
    pending: Vec<Vec<u8>>,
    current: Vec<u8>,
    pool: rayon::ThreadPool,
    pack: fn(&[u8], u32) -> io::Result<Vec<u8>>,
    level: u32,
}

impl<W: Write> ParallelBlocks<W> {
    fn new(inner: W, threads: usize, block: usize, level: u32, pack: fn(&[u8], u32) -> io::Result<Vec<u8>>) -> io::Result<Self> {
        let pool = rayon::ThreadPoolBuilder::new().num_threads(threads.max(1)).build().map_err(io::Error::other)?;
        Ok(ParallelBlocks { inner, block, batch: threads.max(1) * 2, pending: Vec::new(), current: Vec::with_capacity(block), pool, pack, level })
    }
    fn flush_batch(&mut self) -> io::Result<()> {
        let blocks = std::mem::take(&mut self.pending);
        let (pack, level) = (self.pack, self.level);
        let packed: Vec<io::Result<Vec<u8>>> = self.pool.install(|| blocks.par_iter().map(|b| pack(b, level)).collect());
        for p in packed {
            self.inner.write_all(&p?)?;
        }
        Ok(())
    }
    fn finish(mut self) -> io::Result<W> {
        // 空输入也要写出一段合法的空流
        if !self.current.is_empty() || self.pending.is_empty() {
            let last = std::mem::take(&mut self.current);
            self.pending.push(last);
        }
        self.flush_batch()?;
        Ok(self.inner)
    }
}

impl<W: Write> Write for ParallelBlocks<W> {
    fn write(&mut self, mut buf: &[u8]) -> io::Result<usize> {
        let n = buf.len();
        while !buf.is_empty() {
            let room = self.block - self.current.len();
            let take = room.min(buf.len());
            self.current.extend_from_slice(&buf[..take]);
            buf = &buf[take..];
            if self.current.len() == self.block {
                let full = std::mem::replace(&mut self.current, Vec::with_capacity(self.block));
                self.pending.push(full);
                if self.pending.len() >= self.batch {
                    self.flush_batch()?;
                }
            }
        }
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn pack_gz(data: &[u8], level: u32) -> io::Result<Vec<u8>> {
    let mut enc = flate2::write::GzEncoder::new(Vec::with_capacity(data.len() / 3 + 64), flate2::Compression::new(level.clamp(1, 9)));
    enc.write_all(data)?;
    enc.finish()
}

fn pack_bz2(data: &[u8], level: u32) -> io::Result<Vec<u8>> {
    let mut enc = bzip2::write::BzEncoder::new(Vec::with_capacity(data.len() / 3 + 64), bzip2::Compression::new(level.clamp(1, 9)));
    enc.write_all(data)?;
    enc.finish()
}

/// 压缩写入器：写完后必须调用 `finish`，否则流不完整。
pub enum Encoder<W: Write> {
    None(W),
    Blocks(ParallelBlocksHandle<W>),
    Xz(lzma_rust2::XzWriterMt<W>),
    XzSingle(lzma_rust2::XzWriter<W>),
    Zst(zstd::stream::write::Encoder<'static, W>),
}

/// 包一层，免得把内部类型暴露出去。
pub struct ParallelBlocksHandle<W: Write>(ParallelBlocks<W>);

/// 界面上的 0-9 级别换成 zstd 的级别。
fn zstd_level(level: u32) -> i32 {
    match level {
        0 | 1 => 1,
        2 => 2,
        3 | 4 => 3,
        5 => 6,
        6 => 9,
        7 => 12,
        8 => 16,
        _ => 19,
    }
}

pub fn encoder<W: Write>(codec: Codec, out: W, level: u32, threads: usize) -> io::Result<Encoder<W>> {
    let threads = threads.max(1);
    Ok(match codec {
        Codec::None => Encoder::None(out),
        Codec::Gz => Encoder::Blocks(ParallelBlocksHandle(ParallelBlocks::new(out, threads, 2 << 20, level.max(1), pack_gz)?)),
        Codec::Bz2 => Encoder::Blocks(ParallelBlocksHandle(ParallelBlocks::new(out, threads, 8 << 20, level.max(1), pack_bz2)?)),
        Codec::Xz => {
            let mut opts = lzma_rust2::XzOptions::with_preset(level.min(9));
            if threads > 1 {
                // 块越大压缩率越好、可并行的块越少；取字典的 4 倍，至少 8 MB
                let block = (opts.lzma_options.dict_size as u64 * 4).max(8 << 20);
                opts.set_block_size(std::num::NonZeroU64::new(block));
                Encoder::Xz(lzma_rust2::XzWriterMt::new(out, opts, threads as u32)?)
            } else {
                Encoder::XzSingle(lzma_rust2::XzWriter::new(out, opts)?)
            }
        }
        Codec::Zst => {
            let mut enc = zstd::stream::write::Encoder::new(out, zstd_level(level))?;
            if threads > 1 {
                enc.multithread(threads as u32)?;
            }
            if level >= 8 {
                enc.long_distance_matching(true)?;
            }
            Encoder::Zst(enc)
        }
    })
}

impl<W: Write> Encoder<W> {
    pub fn finish(self) -> io::Result<W> {
        match self {
            Encoder::None(w) => Ok(w),
            Encoder::Blocks(b) => b.0.finish(),
            Encoder::Xz(x) => x.finish(),
            Encoder::XzSingle(x) => x.finish(),
            Encoder::Zst(z) => z.finish(),
        }
    }
}

impl<W: Write> Write for Encoder<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Encoder::None(w) => w.write(buf),
            Encoder::Blocks(b) => b.0.write(buf),
            Encoder::Xz(x) => x.write(buf),
            Encoder::XzSingle(x) => x.write(buf),
            Encoder::Zst(z) => z.write(buf),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        match self {
            Encoder::None(w) => w.flush(),
            Encoder::Blocks(b) => b.0.flush(),
            Encoder::Xz(x) => x.flush(),
            Encoder::XzSingle(x) => x.flush(),
            Encoder::Zst(z) => z.flush(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_all_codecs() {
        let data: Vec<u8> = (0..5_000_000u32).map(|i| ((i / 7) ^ (i >> 9)) as u8).collect();
        for codec in [Codec::Gz, Codec::Bz2, Codec::Xz, Codec::Zst] {
            for threads in [1, 4] {
                let mut enc = encoder(codec, Vec::new(), 3, threads).unwrap();
                enc.write_all(&data).unwrap();
                let packed = enc.finish().unwrap();
                assert_eq!(Codec::sniff(&packed), codec);
                let mut out = Vec::new();
                decoder(codec, &packed[..]).unwrap().read_to_end(&mut out).unwrap();
                assert!(out == data, "{codec:?} 用 {threads} 线程往返后数据不一致");
            }
        }
        // 空输入
        let enc = encoder(Codec::Gz, Vec::new(), 5, 4).unwrap();
        let packed = enc.finish().unwrap();
        let mut out = Vec::new();
        decoder(Codec::Gz, &packed[..]).unwrap().read_to_end(&mut out).unwrap();
        assert!(out.is_empty());
    }
}
