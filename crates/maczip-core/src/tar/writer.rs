//! tar 写入：ustar 头；名字太长或文件超过 8 GB 时在前面加一个 pax 扩展头。
use crate::error::Result;
use crate::model::*;
use std::fs::File;
use std::io::{Read, Write};

const BLOCK: usize = 512;

pub(super) fn put_octal(field: &mut [u8], value: u64) {
    // 末尾留一个 NUL，前面用 0 补齐
    let width = field.len() - 1;
    let text = format!("{value:0width$o}");
    let bytes = text.as_bytes();
    let start = bytes.len().saturating_sub(width);
    field[..width].copy_from_slice(&bytes[start..]);
    field[width] = 0;
}

/// 把路径拆成 ustar 的 prefix(≤155) 和 name(≤100)；拆不开返回 None。
pub(super) fn split_name(path: &[u8]) -> Option<(&[u8], &[u8])> {
    if path.len() <= 100 {
        return Some((&[], path));
    }
    if path.len() > 256 {
        return None;
    }
    for (i, b) in path.iter().enumerate() {
        if *b == b'/' && i <= 155 && path.len() - i - 1 <= 100 && i > 0 && path.len() - i - 1 > 0 {
            return Some((&path[..i], &path[i + 1..]));
        }
    }
    None
}

pub(super) fn header(name: &[u8], prefix: &[u8], item_mode: u32, size: u64, mtime: i64, typeflag: u8, link: &[u8]) -> [u8; BLOCK] {
    let mut h = [0u8; BLOCK];
    h[..name.len().min(100)].copy_from_slice(&name[..name.len().min(100)]);
    put_octal(&mut h[100..108], item_mode as u64 & 0o7777);
    put_octal(&mut h[108..116], 0);
    put_octal(&mut h[116..124], 0);
    put_octal(&mut h[124..136], size.min(0o77777777777));
    put_octal(&mut h[136..148], mtime.max(0) as u64);
    h[148..156].copy_from_slice(b"        ");
    h[156] = typeflag;
    h[157..157 + link.len().min(100)].copy_from_slice(&link[..link.len().min(100)]);
    h[257..263].copy_from_slice(b"ustar\0");
    h[263..265].copy_from_slice(b"00");
    h[345..345 + prefix.len().min(155)].copy_from_slice(&prefix[..prefix.len().min(155)]);
    let sum: u64 = h.iter().map(|b| *b as u64).sum();
    let text = format!("{sum:06o}\0 ");
    h[148..156].copy_from_slice(text.as_bytes());
    h
}

/// 一条 pax 记录：「长度 键=值\n」，长度包含它自己的位数。
pub(super) fn pax_record(key: &str, value: &[u8]) -> Vec<u8> {
    let base = key.len() + value.len() + 3;
    let mut len = base + 1;
    while len != base + len.to_string().len() {
        len = base + len.to_string().len();
    }
    let mut v = format!("{len} {key}=").into_bytes();
    v.extend_from_slice(value);
    v.push(b'\n');
    v
}

fn pad(out: &mut dyn Write, written: u64) -> std::io::Result<()> {
    let rem = (written % BLOCK as u64) as usize;
    if rem != 0 {
        out.write_all(&[0u8; BLOCK][..BLOCK - rem])?;
    }
    Ok(())
}

/// 把输入项写成一个 tar 流（不含外层压缩）。
pub fn write_tar(out: &mut dyn Write, items: &[InputItem], ctl: &Control) -> Result<()> {
    let mut buf = vec![0u8; 512 * 1024];
    for item in items {
        ctl.check()?;
        ctl.set_current(&item.name);
        let mut path = item.name.clone().into_bytes();
        let (typeflag, size, link, default_mode): (u8, u64, Vec<u8>, u32) = match &item.kind {
            ItemKind::Dir => {
                path.push(b'/');
                (b'5', 0, Vec::new(), 0o755)
            }
            ItemKind::Symlink(t) => (b'2', 0, t.clone().into_bytes(), 0o777),
            ItemKind::File => (b'0', item.size, Vec::new(), 0o644),
        };
        let mode = if item.mode & 0o7777 != 0 { item.mode } else { default_mode };

        let mut pax = Vec::new();
        let split = split_name(&path);
        if split.is_none() {
            pax.extend(pax_record("path", &path));
        }
        if link.len() > 100 {
            pax.extend(pax_record("linkpath", &link));
        }
        if size > 0o77777777777 {
            pax.extend(pax_record("size", size.to_string().as_bytes()));
        }
        if !pax.is_empty() {
            let h = header(b"PaxHeader", &[], 0o644, pax.len() as u64, item.mtime, b'x', &[]);
            out.write_all(&h)?;
            out.write_all(&pax)?;
            pad(out, pax.len() as u64)?;
        }
        let (prefix, name) = split.unwrap_or((&[], &path[..path.len().min(100)]));
        out.write_all(&header(name, prefix, mode, size, item.mtime, typeflag, &link))?;

        if item.kind == ItemKind::File {
            // 头里已经写了大小，文件中途变化也要保证正好写出这么多字节
            let mut input = File::open(&item.source)?;
            let mut left = size;
            while left > 0 {
                ctl.check()?;
                let want = left.min(buf.len() as u64) as usize;
                let n = input.read(&mut buf[..want])?;
                if n == 0 {
                    buf[..want].fill(0);
                    out.write_all(&buf[..want])?;
                    left -= want as u64;
                    continue;
                }
                out.write_all(&buf[..n])?;
                left -= n as u64;
                ctl.advance(n as u64);
            }
            pad(out, size)?;
        }
    }
    out.write_all(&[0u8; BLOCK * 2])?;
    Ok(())
}
