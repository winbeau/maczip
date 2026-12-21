//! 测试共用：造一棵有代表性的目录树、比较两棵目录树。
#![allow(dead_code)]
use std::fs;
use std::path::{Path, PathBuf};

/// 每个测试用自己的临时目录，离开作用域时删除。
pub struct TempDir(pub PathBuf);

impl TempDir {
    pub fn new(tag: &str) -> TempDir {
        static SEQ: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let base = std::env::temp_dir().join(format!("maczip-test-{}-{}-{}", tag, std::process::id(), seq));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        TempDir(base)
    }
    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// 可重复的伪随机字节（不可压缩的数据）。
pub fn noise(len: usize, seed: u64) -> Vec<u8> {
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 24) as u8
        })
        .collect()
}

/// 造一棵样本目录树：中文名、空文件、空目录、深层目录、长文件名、可压缩和不可压缩的数据、符号链接、可执行文件。
pub fn make_tree(root: &Path) -> PathBuf {
    let top = root.join("样本 sample");
    fs::create_dir_all(top.join("空目录")).unwrap();
    fs::create_dir_all(top.join("a/b/c/d")).unwrap();
    fs::write(top.join("读我.txt"), "你好，世界！\nhello\n".repeat(2000)).unwrap();
    fs::write(top.join("空文件"), b"").unwrap();
    fs::write(top.join("a/噪声.bin"), noise(300_000, 1)).unwrap();
    fs::write(top.join("a/b/一个字节"), b"x").unwrap();
    let long = format!("{}.txt", "很长的名字".repeat(12));
    fs::write(top.join("a/b/c/d").join(long), "long name\n").unwrap();
    let mut mixed = noise(200_000, 2);
    mixed.extend(std::iter::repeat_n(b'A', 400_000));
    fs::write(top.join("a/b/混合.dat"), mixed).unwrap();
    fs::write(top.join("run.sh"), "#!/bin/sh\necho hi\n").unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(top.join("run.sh"), fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::os::unix::fs::symlink("读我.txt", top.join("链接")).unwrap();
    top
}

/// 把目录树摊平成「相对路径 → 描述」的有序表，用来比较。
pub fn snapshot(root: &Path) -> Vec<(String, String)> {
    fn walk(dir: &Path, rel: &str, out: &mut Vec<(String, String)>) {
        let mut children: Vec<_> = fs::read_dir(dir).unwrap().map(|e| e.unwrap()).collect();
        children.sort_by_key(|e| e.file_name());
        for c in children {
            let name = c.file_name().to_string_lossy().into_owned();
            let rel = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
            let meta = fs::symlink_metadata(c.path()).unwrap();
            if meta.file_type().is_symlink() {
                out.push((rel, format!("link:{}", fs::read_link(c.path()).unwrap().display())));
            } else if meta.is_dir() {
                out.push((rel.clone(), "dir".into()));
                walk(&c.path(), &rel, out);
            } else {
                use std::os::unix::fs::PermissionsExt;
                let data = fs::read(c.path()).unwrap();
                let exec = meta.permissions().mode() & 0o100 != 0;
                out.push((rel, format!("file:{}:{:08x}:{}", data.len(), crc32fast::hash(&data), if exec { "x" } else { "-" })));
            }
        }
    }
    let mut out = Vec::new();
    walk(root, "", &mut out);
    out
}

/// 找 7-Zip 的命令行程序做互通测试：环境变量 MZ_7ZZ，或 PATH 里的 7zz。找不到就跳过相关测试。
///
/// 只认官方 7-Zip 的 `7zz`。PATH 里叫 `7z` 的常常是 2017 年就停更的 p7zip，
/// 它不认 ARM64 过滤器，解 tar 也不还原权限和符号链接，不能当对照标准。
pub fn seven_zip() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("MZ_7ZZ") {
        let p = PathBuf::from(p);
        if p.exists() {
            return Some(p);
        }
    }
    if let Ok(out) = std::process::Command::new("which").arg("7zz").output() {
        let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if out.status.success() && !s.is_empty() {
            return Some(PathBuf::from(s));
        }
    }
    None
}

/// 运行外部命令并要求成功。
pub fn run(cmd: &mut std::process::Command) -> String {
    let out = cmd.output().unwrap_or_else(|e| panic!("运行 {cmd:?} 失败：{e}"));
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success(), "{cmd:?} 退出码 {:?}\n{text}", out.status.code());
    text
}
