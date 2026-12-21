//! 各格式的往返测试，以及和系统工具（unzip、bsdtar）、7-Zip 的互通测试。
mod common;
use common::*;
use maczip_core::*;
use std::path::{Path, PathBuf};
use std::process::Command;

fn pack(tree: &Path, dest: &Path, opts: &CreateOptions) -> Vec<PathBuf> {
    let ctl = Control::new();
    let items = collect_inputs(&[tree.to_path_buf()], true, &ctl).unwrap();
    create(dest, &items, opts, &ctl).unwrap()
}

fn unpack(archive: &Path, dest: &Path, password: Option<&str>) -> ExtractReport {
    let ctl = Control::new();
    let open_opts = OpenOptions { password: password.map(|s| s.to_string()), ..Default::default() };
    let opts = ExtractOptions {
        dest: dest.to_path_buf(),
        smart_folder: true,
        archive_name: archive_stem(archive),
        conflict: Conflict::Rename,
        strip_prefix: String::new(),
        archive_path: None,
    };
    extract_archive(archive, &open_opts, &opts, &ctl).unwrap()
}

fn roundtrip(format: Format, tweak: impl Fn(&mut CreateOptions), password: Option<&str>) {
    let tmp = TempDir::new(&format!("rt-{}-{}", format.extension().replace('.', ""), password.is_some()));
    let tree = make_tree(tmp.path());
    let want = snapshot(&tree);
    let dest = tmp.path().join(format!("out.{}", format.extension()));
    let mut opts = CreateOptions::new(format);
    opts.password = password.map(|s| s.to_string());
    tweak(&mut opts);
    let parts = pack(&tree, &dest, &opts);
    assert!(parts.iter().all(|p| p.exists()));
    let out = tmp.path().join("解压");
    let report = unpack(&parts[0], &out, password);
    assert!(report.skipped.is_empty(), "{:?}", report.skipped);
    assert_eq!(report.outputs.len(), 1);
    assert_eq!(snapshot(&report.outputs[0]), want, "{} 往返后内容不一致", format.label());
}

#[test]
fn zip_roundtrip() {
    roundtrip(Format::Zip, |_| {}, None);
    roundtrip(Format::Zip, |o| o.level = 0, None);
}

#[test]
fn zip_aes_roundtrip() {
    roundtrip(Format::Zip, |_| {}, Some("密码 pass123"));
}

#[test]
fn zip_volumes_roundtrip() {
    roundtrip(Format::Zip, |o| o.volume_size = Some(100_000), None);
}

#[test]
fn tar_family_roundtrip() {
    for f in [Format::Tar, Format::TarGz, Format::TarBz2, Format::TarXz, Format::TarZst] {
        roundtrip(f, |_| {}, None);
    }
    roundtrip(Format::TarZst, |o| o.volume_size = Some(150_000), None);
}

#[test]
fn zip_wrong_password() {
    let tmp = TempDir::new("zip-wrongpw");
    let tree = make_tree(tmp.path());
    let dest = tmp.path().join("p.zip");
    let mut opts = CreateOptions::new(Format::Zip);
    opts.password = Some("right".into());
    pack(&tree, &dest, &opts);
    let ctl = Control::new();
    let mut b = open(&dest, &OpenOptions::default(), &ctl).unwrap();
    assert!(b.info().encrypted);
    let all: Vec<usize> = (0..b.entries().len()).collect();
    let mut sink = maczip_core::extract::TestSink::default();
    assert!(matches!(b.extract(&all, &mut sink, &ctl), Err(Error::PasswordRequired)));
    let mut b = open(&dest, &OpenOptions { password: Some("wrong".into()), ..Default::default() }, &ctl).unwrap();
    assert!(matches!(b.extract(&all, &mut sink, &ctl), Err(Error::WrongPassword)));
}

#[test]
fn zip_read_by_system_tools() {
    let tmp = TempDir::new("zip-sys");
    let tree = make_tree(tmp.path());
    let want = snapshot(&tree);
    let dest = tmp.path().join("s.zip");
    pack(&tree, &dest, &CreateOptions::new(Format::Zip));
    run(Command::new("unzip").arg("-tq").arg(&dest));
    let out = tmp.path().join("ditto");
    run(Command::new("ditto").arg("-xk").arg(&dest).arg(&out));
    assert_eq!(snapshot(&out.join("样本 sample")), want);
}

#[test]
fn tar_read_by_system_tools() {
    let tmp = TempDir::new("tar-sys");
    let tree = make_tree(tmp.path());
    let want = snapshot(&tree);
    for f in [Format::TarGz, Format::TarXz, Format::TarZst] {
        let dest = tmp.path().join(format!("s.{}", f.extension()));
        pack(&tree, &dest, &CreateOptions::new(f));
        let out = tmp.path().join(format!("bsdtar-{}", f.extension()));
        std::fs::create_dir_all(&out).unwrap();
        run(Command::new("bsdtar").arg("-xf").arg(&dest).arg("-C").arg(&out));
        assert_eq!(snapshot(&out.join("样本 sample")), want, "bsdtar 解 {} 的结果不一致", f.label());
    }
}

#[test]
fn reads_system_made_archives() {
    let tmp = TempDir::new("sys-made");
    let tree = make_tree(tmp.path());
    let want = snapshot(&tree);
    let z = tmp.path().join("ditto.zip");
    run(Command::new("ditto").arg("-ck").arg("--keepParent").arg(&tree).arg(&z));
    let out = unpack(&z, &tmp.path().join("o1"), None);
    assert_eq!(snapshot(&out.outputs[0]), want);
    for (flag, ext) in [("-czf", "tgz"), ("-cJf", "txz"), ("-cjf", "tbz2")] {
        let t = tmp.path().join(format!("b.{ext}"));
        run(Command::new("bsdtar").arg(flag).arg(&t).arg("-C").arg(tmp.path()).arg("样本 sample"));
        let out = unpack(&t, &tmp.path().join(format!("o-{ext}")), None);
        assert_eq!(snapshot(&out.outputs[0]), want, "读 bsdtar 做的 {ext} 不一致");
    }
}

#[test]
fn rejects_path_traversal() {
    // 手工拼一个带 ../ 路径的 zip，确认不会写到目标目录外面
    let tmp = TempDir::new("traversal");
    let name = b"../../evil.txt";
    let data = b"evil";
    let crc = crc32fast::hash(data);
    let mut z = Vec::new();
    z.extend_from_slice(&[0x50, 0x4b, 3, 4, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    z.extend_from_slice(&crc.to_le_bytes());
    z.extend_from_slice(&(data.len() as u32).to_le_bytes());
    z.extend_from_slice(&(data.len() as u32).to_le_bytes());
    z.extend_from_slice(&(name.len() as u16).to_le_bytes());
    z.extend_from_slice(&0u16.to_le_bytes());
    z.extend_from_slice(name);
    z.extend_from_slice(data);
    let cd_off = z.len() as u32;
    z.extend_from_slice(&[0x50, 0x4b, 1, 2, 20, 0, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    z.extend_from_slice(&crc.to_le_bytes());
    z.extend_from_slice(&(data.len() as u32).to_le_bytes());
    z.extend_from_slice(&(data.len() as u32).to_le_bytes());
    z.extend_from_slice(&(name.len() as u16).to_le_bytes());
    z.extend_from_slice(&[0u8; 12]);
    z.extend_from_slice(&0u32.to_le_bytes());
    z.extend_from_slice(name);
    let cd_len = z.len() as u32 - cd_off;
    z.extend_from_slice(&[0x50, 0x4b, 5, 6, 0, 0, 0, 0, 1, 0, 1, 0]);
    z.extend_from_slice(&cd_len.to_le_bytes());
    z.extend_from_slice(&cd_off.to_le_bytes());
    z.extend_from_slice(&0u16.to_le_bytes());
    let arc = tmp.path().join("inner/deep/evil.zip");
    std::fs::create_dir_all(arc.parent().unwrap()).unwrap();
    std::fs::write(&arc, z).unwrap();
    let dest = tmp.path().join("inner/deep/out");
    unpack(&arc, &dest, None);
    assert!(!tmp.path().join("inner/evil.txt").exists());
    assert!(!tmp.path().join("evil.txt").exists());
    let inside = snapshot(&dest);
    assert_eq!(inside.len(), 1, "{inside:?}");
    assert!(inside[0].0.ends_with("evil.txt"));
}

#[test]
fn cancel_leaves_nothing_behind() {
    let tmp = TempDir::new("cancel");
    let tree = make_tree(tmp.path());
    let dest = tmp.path().join("c.zip");
    pack(&tree, &dest, &CreateOptions::new(Format::Zip));
    let ctl = Control::new();
    ctl.cancel_flag().store(true, std::sync::atomic::Ordering::SeqCst);
    let out = tmp.path().join("out");
    let opts = ExtractOptions {
        dest: out.clone(),
        smart_folder: true,
        archive_name: "c".into(),
        conflict: Conflict::Rename,
        strip_prefix: String::new(),
        archive_path: None,
    };
    let r = extract_archive(&dest, &OpenOptions::default(), &opts, &ctl);
    assert!(matches!(r, Err(Error::Cancelled)));
    assert!(std::fs::read_dir(&out).map(|d| d.count()).unwrap_or(0) == 0, "取消后目标目录应为空");
    // 压缩时取消：不留下半个压缩包
    let items = collect_inputs(&[tree], true, &Control::new()).unwrap();
    let dest2 = tmp.path().join("c2.zip");
    assert!(matches!(create(&dest2, &items, &CreateOptions::new(Format::Zip), &ctl), Err(Error::Cancelled)));
    let leftovers: Vec<_> = std::fs::read_dir(tmp.path()).unwrap().map(|e| e.unwrap().file_name()).filter(|n| n.to_string_lossy().contains("c2")).collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}
