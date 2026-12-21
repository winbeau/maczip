//! 压缩包用到的加密方案：传统 ZipCrypto、WinZip AES（AE-1/AE-2）、7z 的 AES-256 + SHA-256。
//! 分组密码和哈希用 RustCrypto 的实现，这里只按各格式的规定把它们组合起来。
use aes::cipher::{Array, BlockCipherDecrypt, BlockCipherEncrypt, KeyInit};
use hmac::{Hmac, Mac};
use sha1::Sha1;
use sha2::{Digest, Sha256};
use std::io::{self, Read, Write};

/// 取安全随机数（盐、IV）。
pub fn random_bytes(buf: &mut [u8]) -> io::Result<()> {
    getrandom::fill(buf).map_err(|e| io::Error::other(format!("取随机数失败：{e}")))
}

// ---------------- 传统 ZipCrypto ----------------

const fn make_crc_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            k += 1;
        }
        table[i] = c;
        i += 1;
    }
    table
}
static CRC_TABLE: [u32; 256] = make_crc_table();

/// ZipCrypto 的三个状态字。强度很弱，只为读取老压缩包。
#[derive(Clone)]
pub struct ZipCrypto {
    keys: [u32; 3],
}

impl ZipCrypto {
    pub fn new(password: &[u8]) -> Self {
        let mut z = ZipCrypto { keys: [0x1234_5678, 0x2345_6789, 0x3456_7890] };
        for &b in password {
            z.update(b);
        }
        z
    }
    #[inline]
    fn update(&mut self, b: u8) {
        self.keys[0] = CRC_TABLE[((self.keys[0] ^ b as u32) & 0xff) as usize] ^ (self.keys[0] >> 8);
        self.keys[1] = self.keys[1].wrapping_add(self.keys[0] & 0xff).wrapping_mul(134_775_813).wrapping_add(1);
        self.keys[2] = CRC_TABLE[((self.keys[2] ^ (self.keys[1] >> 24)) & 0xff) as usize] ^ (self.keys[2] >> 8);
    }
    #[inline]
    fn stream_byte(&self) -> u8 {
        let t = (self.keys[2] | 2) as u16;
        (t.wrapping_mul(t ^ 1) >> 8) as u8
    }
    pub fn decrypt(&mut self, data: &mut [u8]) {
        for b in data {
            let p = *b ^ self.stream_byte();
            self.update(p);
            *b = p;
        }
    }
}

pub struct ZipCryptoReader<R> {
    inner: R,
    state: ZipCrypto,
}

impl<R: Read> ZipCryptoReader<R> {
    pub fn new(inner: R, state: ZipCrypto) -> Self {
        ZipCryptoReader { inner, state }
    }
}

impl<R: Read> Read for ZipCryptoReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.state.decrypt(&mut buf[..n]);
        Ok(n)
    }
}

// ---------------- AES 分组 ----------------

/// 三种密钥长度的 AES，统一成一个类型。
pub enum AesKey {
    A128(aes::Aes128),
    A192(aes::Aes192),
    A256(aes::Aes256),
}

impl AesKey {
    pub fn new(key: &[u8]) -> io::Result<AesKey> {
        let bad = |_| io::Error::new(io::ErrorKind::InvalidInput, "AES 密钥长度不对");
        Ok(match key.len() {
            16 => AesKey::A128(aes::Aes128::new_from_slice(key).map_err(bad)?),
            24 => AesKey::A192(aes::Aes192::new_from_slice(key).map_err(bad)?),
            32 => AesKey::A256(aes::Aes256::new_from_slice(key).map_err(bad)?),
            _ => return Err(io::Error::new(io::ErrorKind::InvalidInput, "AES 密钥长度不对")),
        })
    }
    #[inline]
    pub fn encrypt_block(&self, block: &mut [u8; 16]) {
        let mut b = Array::from(*block);
        match self {
            AesKey::A128(c) => c.encrypt_block(&mut b),
            AesKey::A192(c) => c.encrypt_block(&mut b),
            AesKey::A256(c) => c.encrypt_block(&mut b),
        }
        block.copy_from_slice(&b);
    }
    #[inline]
    pub fn decrypt_block(&self, block: &mut [u8; 16]) {
        let mut b = Array::from(*block);
        match self {
            AesKey::A128(c) => c.decrypt_block(&mut b),
            AesKey::A192(c) => c.decrypt_block(&mut b),
            AesKey::A256(c) => c.decrypt_block(&mut b),
        }
        block.copy_from_slice(&b);
    }
}

// ---------------- WinZip AES ----------------

/// WinZip AES 的计数器模式：计数器从 1 开始、小端，每块加一。
pub struct WinZipCtr {
    key: AesKey,
    counter: u128,
    block: [u8; 16],
    used: usize,
}

impl WinZipCtr {
    fn new(key: AesKey) -> Self {
        WinZipCtr { key, counter: 0, block: [0; 16], used: 16 }
    }
    pub fn apply(&mut self, data: &mut [u8]) {
        for b in data {
            if self.used == 16 {
                self.counter += 1;
                self.block = self.counter.to_le_bytes();
                self.key.encrypt_block(&mut self.block);
                self.used = 0;
            }
            *b ^= self.block[self.used];
            self.used += 1;
        }
    }
}

/// 从密码和盐导出 WinZip AES 的加密密钥、认证密钥和 2 字节校验值。
/// `strength`：1 = AES-128，2 = AES-192，3 = AES-256。
pub struct WinZipKeys {
    pub ctr: WinZipCtr,
    pub mac: Hmac<Sha1>,
    pub verifier: [u8; 2],
}

pub fn winzip_salt_len(strength: u8) -> usize {
    match strength {
        1 => 8,
        2 => 12,
        _ => 16,
    }
}

pub fn winzip_keys(password: &[u8], salt: &[u8], strength: u8) -> io::Result<WinZipKeys> {
    let key_len = match strength {
        1 => 16,
        2 => 24,
        3 => 32,
        _ => return Err(io::Error::new(io::ErrorKind::InvalidData, "未知的 AES 强度")),
    };
    let mut derived = vec![0u8; key_len * 2 + 2];
    pbkdf2::pbkdf2_hmac::<Sha1>(password, salt, 1000, &mut derived);
    let key = AesKey::new(&derived[..key_len])?;
    let mac = <Hmac<Sha1> as KeyInit>::new_from_slice(&derived[key_len..key_len * 2])
        .map_err(|_| io::Error::other("HMAC 初始化失败"))?;
    let verifier = [derived[key_len * 2], derived[key_len * 2 + 1]];
    Ok(WinZipKeys { ctr: WinZipCtr::new(key), mac, verifier })
}

/// 读 WinZip AES 密文：边解密边算认证码，读完后核对末尾 10 字节。
pub struct WinZipAesReader<R> {
    inner: R,
    remaining: u64,
    ctr: WinZipCtr,
    mac: Option<Hmac<Sha1>>,
}

impl<R: Read> WinZipAesReader<R> {
    /// `data_len` 是纯密文长度（不含盐、校验值和认证码）。
    pub fn new(inner: R, data_len: u64, keys: WinZipKeys) -> Self {
        WinZipAesReader { inner, remaining: data_len, ctr: keys.ctr, mac: Some(keys.mac) }
    }
}

impl<R: Read> Read for WinZipAesReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.remaining == 0 {
            if let Some(mac) = self.mac.take() {
                let mut stored = [0u8; 10];
                self.inner.read_exact(&mut stored)?;
                let calc = mac.finalize().into_bytes();
                if calc[..10] != stored {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "AES 认证码不匹配（数据损坏或密码错误）"));
                }
            }
            return Ok(0);
        }
        let room = self.remaining.min(buf.len() as u64) as usize;
        let n = self.inner.read(&mut buf[..room])?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        if let Some(mac) = self.mac.as_mut() {
            mac.update(&buf[..n]);
        }
        self.ctr.apply(&mut buf[..n]);
        self.remaining -= n as u64;
        Ok(n)
    }
}

/// 写 WinZip AES 密文；`finish` 时补上 10 字节认证码。
pub struct WinZipAesWriter<W: Write> {
    inner: W,
    ctr: WinZipCtr,
    mac: Hmac<Sha1>,
    scratch: Vec<u8>,
}

impl<W: Write> WinZipAesWriter<W> {
    pub fn new(inner: W, keys: WinZipKeys) -> Self {
        WinZipAesWriter { inner, ctr: keys.ctr, mac: keys.mac, scratch: Vec::new() }
    }
    pub fn finish(mut self) -> io::Result<W> {
        let tag = self.mac.finalize().into_bytes();
        self.inner.write_all(&tag[..10])?;
        Ok(self.inner)
    }
}

impl<W: Write> Write for WinZipAesWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.scratch.clear();
        self.scratch.extend_from_slice(buf);
        self.ctr.apply(&mut self.scratch);
        self.mac.update(&self.scratch);
        self.inner.write_all(&self.scratch)?;
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// 在内存里加密一段数据，返回「盐 + 校验值 + 密文 + 认证码」。
pub fn winzip_encrypt_buffer(password: &[u8], data: &[u8]) -> io::Result<Vec<u8>> {
    let mut salt = [0u8; 16];
    random_bytes(&mut salt)?;
    let mut keys = winzip_keys(password, &salt, 3)?;
    let mut out = Vec::with_capacity(data.len() + 28);
    out.extend_from_slice(&salt);
    out.extend_from_slice(&keys.verifier);
    let start = out.len();
    out.extend_from_slice(data);
    keys.ctr.apply(&mut out[start..]);
    keys.mac.update(&out[start..]);
    let tag = keys.mac.finalize().into_bytes();
    out.extend_from_slice(&tag[..10]);
    Ok(out)
}

// ---------------- 7z AES-256 ----------------

/// 7z 的密钥导出：对「盐 + 密码(UTF-16LE) + 8 字节小端计数」反复做 SHA-256，共 2^power 轮。
pub fn sevenz_key(password: &str, salt: &[u8], power: u8) -> [u8; 32] {
    let pw: Vec<u8> = password.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    let mut key = [0u8; 32];
    if power == 0x3f {
        // 特殊值：不做哈希，直接拼接
        let mut pos = 0;
        for &b in salt.iter().chain(pw.iter()) {
            if pos < 32 {
                key[pos] = b;
                pos += 1;
            }
        }
        return key;
    }
    let mut hasher = Sha256::new();
    let rounds = 1u64 << power.min(30);
    // 把若干轮的输入拼成一大块再喂给哈希，比逐轮 update 快
    let unit = salt.len() + pw.len() + 8;
    let batch = 4096usize;
    let mut buf = vec![0u8; unit * batch];
    for chunk in buf.chunks_mut(unit) {
        chunk[..salt.len()].copy_from_slice(salt);
        chunk[salt.len()..salt.len() + pw.len()].copy_from_slice(&pw);
    }
    let mut counter = 0u64;
    while counter < rounds {
        let n = ((rounds - counter) as usize).min(batch);
        for (i, chunk) in buf.chunks_mut(unit).take(n).enumerate() {
            chunk[unit - 8..].copy_from_slice(&(counter + i as u64).to_le_bytes());
        }
        hasher.update(&buf[..unit * n]);
        counter += n as u64;
    }
    key.copy_from_slice(&hasher.finalize());
    key
}

/// AES-256-CBC 解密读取器（7z 用）。密文长度是 16 的倍数，尾部的填充由上层按解压大小截掉。
pub struct CbcDecryptReader<R> {
    inner: R,
    key: AesKey,
    iv: [u8; 16],
    out: Vec<u8>,
    out_pos: usize,
    eof: bool,
}

impl<R: Read> CbcDecryptReader<R> {
    pub fn new(inner: R, key: &[u8; 32], iv: [u8; 16]) -> io::Result<Self> {
        Ok(CbcDecryptReader { inner, key: AesKey::new(key)?, iv, out: Vec::new(), out_pos: 0, eof: false })
    }
    fn refill(&mut self) -> io::Result<()> {
        let mut buf = vec![0u8; 64 * 1024];
        let mut filled = 0;
        while filled < buf.len() {
            let n = self.inner.read(&mut buf[filled..])?;
            if n == 0 {
                self.eof = true;
                break;
            }
            filled += n;
        }
        let usable = filled - filled % 16;
        buf.truncate(usable);
        for block in buf.chunks_exact_mut(16) {
            let block: &mut [u8; 16] = block.try_into().unwrap();
            let cipher = *block;
            self.key.decrypt_block(block);
            for (b, v) in block.iter_mut().zip(self.iv.iter()) {
                *b ^= v;
            }
            self.iv = cipher;
        }
        self.out = buf;
        self.out_pos = 0;
        Ok(())
    }
}

impl<R: Read> Read for CbcDecryptReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.out_pos >= self.out.len() {
            if self.eof {
                return Ok(0);
            }
            self.refill()?;
            if self.out.is_empty() {
                return Ok(0);
            }
        }
        let n = (self.out.len() - self.out_pos).min(buf.len());
        buf[..n].copy_from_slice(&self.out[self.out_pos..self.out_pos + n]);
        self.out_pos += n;
        Ok(n)
    }
}

/// AES-256-CBC 加密写入器（7z 用）。`finish` 时用 0 补齐到 16 字节的倍数。
pub struct CbcEncryptWriter<W: Write> {
    inner: W,
    key: AesKey,
    iv: [u8; 16],
    pending: Vec<u8>,
}

impl<W: Write> CbcEncryptWriter<W> {
    pub fn new(inner: W, key: &[u8; 32], iv: [u8; 16]) -> io::Result<Self> {
        Ok(CbcEncryptWriter { inner, key: AesKey::new(key)?, iv, pending: Vec::new() })
    }
    fn drain(&mut self, all: bool) -> io::Result<()> {
        if all && self.pending.len() % 16 != 0 {
            let pad = 16 - self.pending.len() % 16;
            self.pending.extend(std::iter::repeat_n(0u8, pad));
        }
        let usable = self.pending.len() - self.pending.len() % 16;
        for block in self.pending[..usable].chunks_exact_mut(16) {
            let block: &mut [u8; 16] = block.try_into().unwrap();
            for (b, v) in block.iter_mut().zip(self.iv.iter()) {
                *b ^= v;
            }
            self.key.encrypt_block(block);
            self.iv = *block;
        }
        self.inner.write_all(&self.pending[..usable])?;
        self.pending.drain(..usable);
        Ok(())
    }
    pub fn finish(mut self) -> io::Result<W> {
        self.drain(true)?;
        Ok(self.inner)
    }
}

impl<W: Write> Write for CbcEncryptWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.pending.extend_from_slice(buf);
        if self.pending.len() >= 64 * 1024 {
            self.drain(false)?;
        }
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn winzip_roundtrip() {
        let data: Vec<u8> = (0..100_000u32).map(|i| (i * 7 + i / 13) as u8).collect();
        let enc = winzip_encrypt_buffer("密码abc".as_bytes(), &data).unwrap();
        let keys = winzip_keys("密码abc".as_bytes(), &enc[..16], 3).unwrap();
        assert_eq!(keys.verifier, enc[16..18]);
        let mut r = WinZipAesReader::new(&enc[18..], data.len() as u64, keys);
        let mut out = Vec::new();
        r.read_to_end(&mut out).unwrap();
        assert_eq!(out, data);
    }

    #[test]
    fn cbc_roundtrip() {
        let key = sevenz_key("pw", &[], 6);
        let iv = [7u8; 16];
        let data: Vec<u8> = (0..70_001u32).map(|i| (i % 251) as u8).collect();
        let mut w = CbcEncryptWriter::new(Vec::new(), &key, iv).unwrap();
        w.write_all(&data).unwrap();
        let enc = w.finish().unwrap();
        assert_eq!(enc.len() % 16, 0);
        let mut r = CbcDecryptReader::new(&enc[..], &key, iv).unwrap();
        let mut out = Vec::new();
        r.read_to_end(&mut out).unwrap();
        assert_eq!(&out[..data.len()], &data[..]);
    }
}
