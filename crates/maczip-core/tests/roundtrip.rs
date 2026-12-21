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
fn sevenz_roundtrip() {
    roundtrip(Format::SevenZ, |_| {}, None);
    roundtrip(Format::SevenZ, |o| o.level = 0, None);
    roundtrip(Format::SevenZ, |o| o.level = 9, None);
    roundtrip(Format::SevenZ, |o| o.volume_size = Some(120_000), None);
}

#[test]
fn sevenz_encrypted_roundtrip() {
    roundtrip(Format::SevenZ, |_| {}, Some("密码 pass123"));
    roundtrip(Format::SevenZ, |o| o.encrypt_names = true, Some("密码 pass123"));
}

#[test]
fn sevenz_wrong_password() {
    let tmp = TempDir::new("7z-wrongpw");
    let tree = make_tree(tmp.path());
    let ctl = Control::new();
    for names in [false, true] {
        let dest = tmp.path().join(format!("p{names}.7z"));
        let mut opts = CreateOptions::new(Format::SevenZ);
        opts.password = Some("right".into());
        opts.encrypt_names = names;
        pack(&tree, &dest, &opts);
        let mut sink = maczip_core::extract::TestSink::default();
        if names {
            // 文件名也加密：没密码连列表都打不开
            assert!(matches!(open(&dest, &OpenOptions::default(), &ctl), Err(Error::PasswordRequired)));
            assert!(matches!(open(&dest, &OpenOptions { password: Some("wrong".into()), ..Default::default() }, &ctl), Err(Error::WrongPassword)));
        } else {
            let mut b = open(&dest, &OpenOptions::default(), &ctl).unwrap();
            assert!(b.info().encrypted);
            let all: Vec<usize> = (0..b.entries().len()).collect();
            assert!(matches!(b.extract(&all, &mut sink, &ctl), Err(Error::PasswordRequired)));
            let mut b = open(&dest, &OpenOptions { password: Some("wrong".into()), ..Default::default() }, &ctl).unwrap();
            assert!(matches!(b.extract(&all, &mut sink, &ctl), Err(Error::WrongPassword)));
        }
    }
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

/// 手工拼一个只有「仅存储」条目的 zip，文件名用给定的原始字节（不带 UTF-8 标记）。
fn raw_name_zip(names: &[&[u8]]) -> Vec<u8> {
    let mut z = Vec::new();
    let mut central = Vec::new();
    for name in names {
        let data = b"data";
        let crc = crc32fast::hash(data);
        let offset = z.len() as u32;
        let mut common = Vec::new();
        common.extend_from_slice(&[20, 0, 0, 0, 0, 0, 0, 0, 0x21, 0x5a]);
        common.extend_from_slice(&crc.to_le_bytes());
        common.extend_from_slice(&(data.len() as u32).to_le_bytes());
        common.extend_from_slice(&(data.len() as u32).to_le_bytes());
        common.extend_from_slice(&(name.len() as u16).to_le_bytes());
        common.extend_from_slice(&0u16.to_le_bytes());
        z.extend_from_slice(&[0x50, 0x4b, 3, 4]);
        z.extend_from_slice(&common);
        z.extend_from_slice(name);
        z.extend_from_slice(data);
        central.extend_from_slice(&[0x50, 0x4b, 1, 2, 20, 0]);
        central.extend_from_slice(&common);
        central.extend_from_slice(&[0u8; 10]);
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name);
    }
    let cd_off = z.len() as u32;
    z.extend_from_slice(&central);
    z.extend_from_slice(&[0x50, 0x4b, 5, 6, 0, 0, 0, 0]);
    z.extend_from_slice(&(names.len() as u16).to_le_bytes());
    z.extend_from_slice(&(names.len() as u16).to_le_bytes());
    z.extend_from_slice(&(central.len() as u32).to_le_bytes());
    z.extend_from_slice(&cd_off.to_le_bytes());
    z.extend_from_slice(&0u16.to_le_bytes());
    z
}

#[test]
fn gbk_names_are_detected() {
    let tmp = TempDir::new("gbk");
    // 「资料/说明文档.txt」「资料/图片.txt」的 GBK 编码
    let a: &[u8] = b"\xd7\xca\xc1\xcf/\xcb\xb5\xc3\xf7\xce\xc4\xb5\xb5.txt";
    let b: &[u8] = b"\xd7\xca\xc1\xcf/\xcd\xbc\xc6\xac.txt";
    let arc = tmp.path().join("gbk.zip");
    std::fs::write(&arc, raw_name_zip(&[a, b])).unwrap();
    let ctl = Control::new();
    let backend = open(&arc, &OpenOptions::default(), &ctl).unwrap();
    assert_eq!(backend.info().encoding, "GB18030");
    assert!(backend.info().encoding_detected);
    let names: Vec<&str> = backend.entries().iter().map(|e| e.path.as_str()).collect();
    assert_eq!(names, ["资料/说明文档.txt", "资料/图片.txt"]);
    // 手动指定编码时照指定的来
    let forced = open(&arc, &OpenOptions { encoding: Some("Big5".into()), ..Default::default() }, &ctl).unwrap();
    assert_eq!(forced.info().encoding, "Big5");
    assert_ne!(forced.entries()[0].path, "资料/说明文档.txt");
    // 解压后磁盘上的名字是对的
    let out = unpack(&arc, &tmp.path().join("out"), None);
    assert!(out.outputs[0].join("说明文档.txt").exists(), "{:?}", snapshot(&out.outputs[0]));
}

#[test]
fn large_file_paths() {
    // 超过 32 MB 的文件走流式并行压缩；zip 和 7z 都要对得上
    let tmp = TempDir::new("large");
    let dir = tmp.path().join("大文件");
    std::fs::create_dir_all(&dir).unwrap();
    let mut data = noise(6 << 20, 7);
    for i in 0..5 {
        let chunk: Vec<u8> = (0..(6usize << 20)).map(|j| ((j / 97) as u8).wrapping_mul(i + 3)).collect();
        data.extend_from_slice(&chunk);
    }
    data.truncate((34 << 20) + 12345);
    std::fs::write(dir.join("big.bin"), &data).unwrap();
    // 恰好是分片大小整数倍的文件：最后一片为空的情况
    std::fs::write(dir.join("exact.bin"), &data[..33 << 20]).unwrap();
    let want = snapshot(&dir);
    for (format, password, volume) in [
        (Format::Zip, None, None),
        (Format::Zip, Some("pw"), Some(5u64 << 20)),
        (Format::Zip, None, Some(3 << 20)),
        (Format::SevenZ, Some("pw"), None),
    ] {
        let dest = tmp.path().join(format!("l-{}-{}.{}", password.is_some(), volume.is_some(), format.extension()));
        let mut opts = CreateOptions::new(format);
        opts.level = 1;
        opts.password = password.map(|s: &str| s.to_string());
        opts.volume_size = volume;
        let parts = pack(&dir, &dest, &opts);
        let out = tmp.path().join(format!("o-{}-{}-{}", format.extension(), password.is_some(), volume.is_some()));
        let report = unpack(&parts[0], &out, password);
        assert_eq!(snapshot(&report.outputs[0]), want, "{} 大文件往返不一致", format.label());
        if format == Format::Zip && password.is_none() && volume.is_none() {
            run(Command::new("unzip").arg("-tq").arg(&dest));
        }
    }
}

#[test]
fn executable_filter_roundtrip() {
    // 伪造 ARM64 和 x86-64 的 Mach-O 头，让 7z 写入走可执行文件过滤器
    let tmp = TempDir::new("bcj");
    let dir = tmp.path().join("bin");
    std::fs::create_dir_all(&dir).unwrap();
    for (name, cpu) in [("arm64.dylib", 0x0100_000Cu32), ("x64.dylib", 0x0100_0007)] {
        let mut data = vec![0xCF, 0xFA, 0xED, 0xFE];
        data.extend_from_slice(&cpu.to_le_bytes());
        // 像机器码的内容：大量重复的 bl / call 指令夹杂噪声
        for i in 0..40_000u32 {
            data.extend_from_slice(&(0x9400_0000u32 | (i * 37 % 0x3FF_FFFF)).to_le_bytes());
            data.extend_from_slice(&[0xE8, (i % 251) as u8, 0x12, 0x00, 0x00]);
        }
        std::fs::write(dir.join(name), data).unwrap();
    }
    std::fs::write(dir.join("readme.txt"), "text ".repeat(5000)).unwrap();
    let want = snapshot(&dir);
    for password in [None, Some("pw")] {
        let dest = tmp.path().join(format!("b{}.7z", password.is_some()));
        let mut opts = CreateOptions::new(Format::SevenZ);
        opts.password = password.map(|s: &str| s.to_string());
        opts.encrypt_names = password.is_some();
        pack(&dir, &dest, &opts);
        let ctl = Control::new();
        let b = open(&dest, &OpenOptions { password: opts.password.clone(), ..Default::default() }, &ctl).unwrap();
        assert!(b.entries().iter().any(|e| e.method.contains("BCJ")), "应当用上过滤器");
        let report = unpack(&dest, &tmp.path().join(format!("o{}", password.is_some())), password);
        assert_eq!(snapshot(&report.outputs[0]), want);
        if let Some(z) = seven_zip() {
            let mut cmd = Command::new(z);
            cmd.arg("t").arg(format!("-p{}", password.unwrap_or("x"))).arg(&dest);
            assert!(run(&mut cmd).contains("Everything is Ok"));
        }
    }
}

#[test]
fn extract_selected_and_conflicts() {
    let tmp = TempDir::new("select");
    let tree = make_tree(tmp.path());
    for format in [Format::Zip, Format::SevenZ, Format::TarGz] {
        let dest = tmp.path().join(format!("s.{}", format.extension()));
        pack(&tree, &dest, &CreateOptions::new(format));
        let ctl = Control::new();
        let mut b = open(&dest, &OpenOptions::default(), &ctl).unwrap();
        // 只取包内 a/b 这个子目录，并去掉前面的路径
        let picked = select_indices(b.entries(), &["样本 sample/a/b".to_string()]);
        assert!(picked.len() >= 5, "{picked:?}");
        let out = tmp.path().join(format!("pick-{}", format.extension()));
        let opts = ExtractOptions {
            dest: out.clone(),
            smart_folder: false,
            archive_name: "s".into(),
            conflict: Conflict::Rename,
            strip_prefix: "样本 sample/a".into(),
            archive_path: None,
        };
        let report = extract_to_dir(b.as_mut(), Some(&picked), &opts, &ctl).unwrap();
        assert_eq!(report.outputs, vec![out.join("b")]);
        assert_eq!(snapshot(&out.join("b")), snapshot(&tree.join("a/b")), "{}", format.label());
        // 再解一次：改名策略下得到「b 2」
        let again = extract_to_dir(b.as_mut(), Some(&picked), &opts, &ctl).unwrap();
        assert_eq!(again.outputs, vec![out.join("b 2")]);
        // 跳过策略：已有的文件保持原样
        std::fs::write(out.join("b/一个字节"), b"changed").unwrap();
        let skip = ExtractOptions { conflict: Conflict::Skip, ..opts.clone() };
        extract_to_dir(b.as_mut(), Some(&picked), &skip, &ctl).unwrap();
        assert_eq!(std::fs::read(out.join("b/一个字节")).unwrap(), b"changed");
        // 覆盖策略：换回包里的内容
        let over = ExtractOptions { conflict: Conflict::Overwrite, ..opts.clone() };
        extract_to_dir(b.as_mut(), Some(&picked), &over, &ctl).unwrap();
        assert_eq!(std::fs::read(out.join("b/一个字节")).unwrap(), b"x");
        // 暂存目录都清掉了
        let leftovers: Vec<_> = std::fs::read_dir(&out).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).filter(|n| n.starts_with(".maczip")).collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
        // 取单个文件到内存
        let idx = b.entries().iter().find(|e| e.path.ends_with("读我.txt")).unwrap().index;
        let data = read_entry(b.as_mut(), idx, 1 << 20, &ctl).unwrap();
        assert_eq!(data, std::fs::read(tree.join("读我.txt")).unwrap());
    }
}

#[test]
fn interop_with_7zip() {
    let Some(z) = seven_zip() else {
        eprintln!("没找到 7-Zip（设置 MZ_7ZZ 指向 7zz），跳过互通测试");
        return;
    };
    let tmp = TempDir::new("7zip");
    let tree = make_tree(tmp.path());
    let want = snapshot(&tree);
    // 我们做的包，7-Zip 能校验
    for (name, format, password, names) in [
        ("a.7z", Format::SevenZ, None, false),
        ("b.7z", Format::SevenZ, Some("密码X"), false),
        ("c.7z", Format::SevenZ, Some("密码X"), true),
        ("d.zip", Format::Zip, None, false),
        ("e.zip", Format::Zip, Some("密码X"), false),
        ("f.tar.zst", Format::TarZst, None, false),
        ("g.tar.xz", Format::TarXz, None, false),
    ] {
        let dest = tmp.path().join(name);
        let mut opts = CreateOptions::new(format);
        opts.password = password.map(|s: &str| s.to_string());
        opts.encrypt_names = names;
        pack(&tree, &dest, &opts);
        let mut cmd = Command::new(&z);
        cmd.arg("t").arg(format!("-p{}", password.unwrap_or("x"))).arg(&dest);
        assert!(run(&mut cmd).contains("Everything is Ok"), "7-Zip 校验 {name} 失败");
    }
    // 7-Zip 做的包，我们能解，内容一致
    for (name, args, password) in [
        ("z1.7z", vec![], None),
        ("z2.7z", vec!["-p密码X", "-mhe=on"], Some("密码X")),
        ("z3.7z", vec!["-m0=PPMd"], None),
        ("z4.7z", vec!["-m0=BZip2"], None),
        ("z5.7z", vec!["-m0=Deflate"], None),
        ("z6.7z", vec!["-m0=LZMA", "-ms=off"], None),
        // 7-Zip 不接受用非 ASCII 密码创建 zip，这两项用英文密码
        ("z7.zip", vec!["-pPass-123", "-mem=AES256"], Some("Pass-123")),
        ("z8.zip", vec!["-mm=LZMA"], None),
        ("z9.zip", vec!["-mm=BZip2"], None),
        ("z10.zip", vec!["-pPass-123", "-mem=ZipCrypto"], Some("Pass-123")),
        ("z11.zip", vec!["-mm=PPMd"], None),
        ("z12.zip", vec!["-mm=Deflate64"], None),
        ("z13.tar", vec![], None),
    ] {
        let dest = tmp.path().join(name);
        let mut cmd = Command::new(&z);
        cmd.current_dir(tmp.path()).arg("a").arg("-snl").args(&args).arg(&dest).arg("样本 sample");
        run(&mut cmd);
        let report = unpack(&dest, &tmp.path().join(format!("o-{name}")), password);
        assert_eq!(snapshot(&report.outputs[0]), want, "解 7-Zip 做的 {name} 结果不一致");
    }
    // 7-Zip 的分卷
    let vol = tmp.path().join("v.7z");
    let mut cmd = Command::new(&z);
    cmd.current_dir(tmp.path()).arg("a").arg("-snl").arg("-v100k").arg(&vol).arg("样本 sample");
    run(&mut cmd);
    let report = unpack(&tmp.path().join("v.7z.001"), &tmp.path().join("o-vol"), None);
    assert_eq!(snapshot(&report.outputs[0]), want);
    // 缺一卷时报缺卷或损坏，而不是崩溃
    std::fs::remove_file(tmp.path().join("v.7z.002")).unwrap();
    let ctl = Control::new();
    assert!(open(&tmp.path().join("v.7z.001"), &OpenOptions::default(), &ctl).is_err());
}

#[test]
fn rar_fixtures() {
    // RAR 只能解不能做，样本要外部提供：MZ_RAR_FIXTURES 指向放着 rar5.rar 等文件的目录
    let Ok(dir) = std::env::var("MZ_RAR_FIXTURES") else {
        eprintln!("没设置 MZ_RAR_FIXTURES，跳过 RAR 测试");
        return;
    };
    let dir = PathBuf::from(dir);
    let ctl = Control::new();
    for name in ["rar4.rar", "rar5.rar", "solid4.rar", "solid5.rar", "store5.rar", "vol4.rar", "vol5.part1.rar", "symlink5.rar"] {
        let path = dir.join(name);
        if !path.exists() {
            continue;
        }
        let mut b = open(&path, &OpenOptions::default(), &ctl).unwrap();
        assert_eq!(b.info().format, Format::Rar);
        assert!(!b.entries().is_empty());
        let n = test_archive(b.as_mut(), None, &ctl).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(n > 0, "{name}");
        // 固实包里只取最后一个文件也要对
        let last = b.entries().iter().rev().find(|e| !e.is_dir && !e.is_symlink && e.size > 0).unwrap().index;
        let data = read_entry(b.as_mut(), last, 64 << 20, &ctl).unwrap();
        assert_eq!(data.len() as u64, b.entries()[last].size, "{name}");
        if let Some(crc) = b.entries()[last].crc32 {
            assert_eq!(crc32fast::hash(&data), crc, "{name}");
        }
    }
    for name in ["pw-data5.rar", "pw-header5.rar", "pw-data4.rar", "pw-header4.rar"] {
        let path = dir.join(name);
        if !path.exists() {
            continue;
        }
        let with = |pw: Option<&str>| -> Result<u64> {
            let mut b = open(&path, &OpenOptions { password: pw.map(|s| s.to_string()), ..Default::default() }, &ctl)?;
            test_archive(b.as_mut(), None, &ctl)
        };
        assert!(with(Some("pass123")).is_ok(), "{name}");
        assert!(matches!(with(None), Err(Error::PasswordRequired)), "{name}");
        assert!(matches!(with(Some("nope")), Err(Error::WrongPassword)), "{name}");
    }
}

/// 删除条目后重新打开，内容应当等于「原来的目录去掉同样的东西」。
fn check_delete(tmp: &TempDir, tree: &std::path::Path, arc: &std::path::Path, password: Option<&str>, tag: &str) {
    let ctl = Control::new();
    let opts = OpenOptions { password: password.map(|s| s.to_string()), ..Default::default() };
    let mut b = open(arc, &opts, &ctl).unwrap();
    assert!(b.can_delete(), "{tag}");
    let before = b.entries().len();
    let gone = ["样本 sample/a/b".to_string(), "样本 sample/读我.txt".to_string()];
    let picked = select_indices(b.entries(), &gone);
    assert!(picked.len() >= 6, "{tag}: {picked:?}");
    b.delete(&picked, &ctl).unwrap_or_else(|e| panic!("{tag}: {e}"));
    drop(b);
    // 没有留下临时文件
    let stray: Vec<String> = std::fs::read_dir(arc.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(".maczip-"))
        .collect();
    assert!(stray.is_empty(), "{tag}: {stray:?}");

    let b = open(arc, &opts, &ctl).unwrap();
    assert_eq!(b.entries().len(), before - picked.len(), "{tag}");
    assert!(b.entries().iter().all(|e| !e.path.starts_with("样本 sample/a/b") && e.path != "样本 sample/读我.txt"), "{tag}");
    drop(b);

    let expect_root = tmp.path().join(format!("expect-{tag}"));
    std::fs::create_dir_all(&expect_root).unwrap();
    run(Command::new("cp").arg("-R").arg(tree).arg(&expect_root));
    let expect = expect_root.join("样本 sample");
    std::fs::remove_dir_all(expect.join("a/b")).unwrap();
    std::fs::remove_file(expect.join("读我.txt")).unwrap();
    let report = unpack(arc, &tmp.path().join(format!("after-{tag}")), password);
    assert_eq!(snapshot(&report.outputs[0]), snapshot(&expect), "{tag}：删除后的内容不对");
}

#[test]
fn delete_entries_in_place() {
    let tmp = TempDir::new("delete");
    let tree = make_tree(tmp.path());
    let seven = seven_zip();
    for (name, format, password, names) in [
        ("d1.zip", Format::Zip, None, false),
        ("d2.zip", Format::Zip, Some("pw"), false),
        ("d3.7z", Format::SevenZ, None, false),
        ("d4.7z", Format::SevenZ, Some("pw"), true),
        ("d5.7z", Format::SevenZ, Some("pw"), false),
        ("d6.tar", Format::Tar, None, false),
        ("d7.tar.gz", Format::TarGz, None, false),
        ("d8.tar.xz", Format::TarXz, None, false),
        ("d9.tar.zst", Format::TarZst, None, false),
        ("d10.tar.bz2", Format::TarBz2, None, false),
    ] {
        let arc = tmp.path().join(name);
        let mut opts = CreateOptions::new(format);
        opts.password = password.map(|s: &str| s.to_string());
        opts.encrypt_names = names;
        pack(&tree, &arc, &opts);
        check_delete(&tmp, &tree, &arc, password, name);
        // 改过的压缩包，别的工具也认
        match format {
            Format::Zip if password.is_none() => {
                run(Command::new("unzip").arg("-tq").arg(&arc));
            }
            Format::Tar | Format::TarGz | Format::TarXz | Format::TarZst | Format::TarBz2 => {
                run(Command::new("bsdtar").arg("-tf").arg(&arc));
            }
            _ => {}
        }
        if let Some(z) = &seven {
            let mut cmd = Command::new(z);
            cmd.arg("t").arg(format!("-p{}", password.unwrap_or("x"))).arg(&arc);
            assert!(run(&mut cmd).contains("Everything is Ok"), "7-Zip 校验 {name} 失败");
        }
        if names {
            // 文件名加密的 7z，重建后文件名仍然是加密的
            let ctl = Control::new();
            assert!(matches!(open(&arc, &OpenOptions::default(), &ctl), Err(Error::PasswordRequired)));
        }
    }

    // 系统工具做的包：访达的 zip 带 __MACOSX 元数据，GNU 格式的 tar 用长名扩展头
    let dz = tmp.path().join("ditto.zip");
    run(Command::new("xattr").arg("-w").arg("com.example.note").arg("hello").arg(tree.join("读我.txt")));
    run(Command::new("ditto").arg("-c").arg("-k").arg("--sequesterRsrc").arg("--keepParent").arg(&tree).arg(&dz));
    check_delete(&tmp, &tree, &dz, None, "ditto.zip");
    let listing = run(Command::new("unzip").arg("-Z1").arg(&dz));
    assert!(!listing.contains("读我.txt"), "正主删掉后，它的元数据条目也应当一起删掉：{listing}");
    run(Command::new("unzip").arg("-tq").arg(&dz));

    let gnu = tmp.path().join("gnu.tar.gz");
    let mut cmd = Command::new("bsdtar");
    cmd.current_dir(tmp.path()).arg("--format").arg("gnutar").arg("-czf").arg(&gnu).arg("样本 sample");
    run(&mut cmd);
    check_delete(&tmp, &tree, &gnu, None, "gnu.tar.gz");
    run(Command::new("bsdtar").arg("-tf").arg(&gnu));

    // 分卷和 RAR 不能改
    let vol = tmp.path().join("v.zip");
    let mut opts = CreateOptions::new(Format::Zip);
    opts.volume_size = Some(200 << 10);
    let parts = pack(&tree, &vol, &opts);
    if parts.len() > 1 {
        let ctl = Control::new();
        let mut b = open(&parts[0], &OpenOptions::default(), &ctl).unwrap();
        assert!(!b.can_delete());
        assert!(b.delete(&[0], &ctl).is_err());
    }
}

#[test]
fn reads_linux_style_tarballs() {
    // Linux 上常见的 tar：GNU 格式、root 属主、长路径、符号链接和硬链接
    let tmp = TempDir::new("linux");
    let root = tmp.path().join("pkg-1.0");
    let deep = root.join("usr/share/doc").join("a-rather-long-directory-name-".repeat(4)).join("子目录");
    std::fs::create_dir_all(&deep).unwrap();
    std::fs::create_dir_all(root.join("bin")).unwrap();
    std::fs::write(deep.join(format!("{}.txt", "long-file-name-".repeat(6))), b"doc").unwrap();
    std::fs::write(root.join("bin/tool"), b"#!/bin/sh\necho hi\n").unwrap();
    run(Command::new("chmod").arg("755").arg(root.join("bin/tool")));
    std::os::unix::fs::symlink("tool", root.join("bin/tool-link")).unwrap();
    std::fs::hard_link(root.join("bin/tool"), root.join("bin/tool-hard")).unwrap();
    // 硬链接的两个名字，tar 里先出现的那个带数据，后一个解成指向它的相对符号链接
    let mut want = snapshot(&root);
    for item in want.iter_mut() {
        if item.0 == "bin/tool" {
            item.1 = "link:tool-hard".into();
        }
    }
    for (name, flag) in [("p.tar.gz", "-z"), ("p.tgz", "-z"), ("p.tar.xz", "-J"), ("p.tar.bz2", "-j"), ("p.tar.zst", "--zstd"), ("p.tar", "")] {
        for format in ["gnutar", "pax", "ustar"] {
            let arc = tmp.path().join(format!("{format}-{name}"));
            let mut cmd = Command::new("bsdtar");
            cmd.current_dir(tmp.path()).arg("--format").arg(format).arg("--uname").arg("root").arg("--gname").arg("root");
            cmd.arg("--uid").arg("0").arg("--gid").arg("0").arg("-c");
            if !flag.is_empty() {
                cmd.arg(flag);
            }
            cmd.arg("-f").arg(&arc).arg("pkg-1.0");
            run(&mut cmd);
            let ctl = Control::new();
            let b = open(&arc, &OpenOptions::default(), &ctl).unwrap_or_else(|e| panic!("{format}-{name}: {e}"));
            let paths: Vec<&str> = b.entries().iter().map(|e| e.path.as_str()).collect();
            assert!(paths.contains(&"pkg-1.0/bin/tool"), "{format}-{name}: {paths:?}");
            assert!(paths.iter().any(|p| p.ends_with(".txt") && p.len() > 200), "{format}-{name}: 长路径没读对 {paths:?}");
            let tool = b.entries().iter().find(|e| e.path == "pkg-1.0/bin/tool" || e.path == "pkg-1.0/bin/tool-hard").unwrap();
            assert_eq!(tool.mode.unwrap() & 0o777, 0o755, "{format}-{name}");
            drop(b);
            let report = unpack(&arc, &tmp.path().join(format!("o-{format}-{name}")), None);
            let mut got = snapshot(&report.outputs[0]);
            // 哪个名字先进 tar 取决于目录遍历顺序，两种都算对
            if got.iter().any(|i| i.0 == "bin/tool-hard" && i.1 == "link:tool") {
                for item in got.iter_mut() {
                    if item.0 == "bin/tool-hard" {
                        item.1 = want.iter().find(|w| w.0 == "bin/tool-hard").unwrap().1.clone();
                    } else if item.0 == "bin/tool" {
                        item.1 = "link:tool-hard".into();
                    }
                }
            }
            assert_eq!(got, want, "{format}-{name} 解出来的内容不对");
        }
    }
}

/// 改名、再加进新文件以后重新打开，内容应当等于「原来的目录做同样的改动」。
fn check_edit(tmp: &TempDir, tree: &std::path::Path, extra: &std::path::Path, arc: &std::path::Path, password: Option<&str>, tag: &str) {
    let ctl = Control::new();
    let opts = OpenOptions { password: password.map(|s| s.to_string()), ..Default::default() };
    let reopen = || open(arc, &opts, &ctl).unwrap_or_else(|e| panic!("{tag}: {e}"));

    // 不合规的改名要被拒绝，压缩包保持原样
    let mut b = reopen();
    let before = b.entries().len();
    assert!(b.rename("样本 sample/读我.txt", "空文件", &ctl).is_err(), "{tag}: 不能改成已有的名字");
    assert!(b.rename("样本 sample/读我.txt", "RUN.SH", &ctl).is_err(), "{tag}: 只差大小写也算重名");
    assert!(b.rename("样本 sample/读我.txt", "a/b", &ctl).is_err(), "{tag}: 名字里不能有斜杠");
    assert!(b.rename("样本 sample/没有这个", "x", &ctl).is_err(), "{tag}");
    assert!(b.add(&[extra.join("run.sh")], "样本 sample/读我.txt", &ctl).is_err(), "{tag}: 不能加到文件里面");
    drop(b);
    assert_eq!(reopen().entries().len(), before, "{tag}");

    // 文件夹改名（里面有长文件名和深层目录），再给文件改名
    reopen().rename("样本 sample/a/b", "乙 renamed", &ctl).unwrap_or_else(|e| panic!("{tag}: {e}"));
    reopen().rename("样本 sample/读我.txt", "说明.txt", &ctl).unwrap_or_else(|e| panic!("{tag}: {e}"));
    let b = reopen();
    assert_eq!(b.entries().len(), before, "{tag}: 改名不应该增减条目");
    assert!(b.entries().iter().any(|e| e.path == "样本 sample/说明.txt"), "{tag}");
    assert!(b.entries().iter().any(|e| e.path == "样本 sample/a/乙 renamed/c/d" && e.is_dir), "{tag}");
    assert!(b.entries().iter().all(|e| !e.path.starts_with("样本 sample/a/b") && e.path != "样本 sample/读我.txt"), "{tag}");
    drop(b);

    // 加进新文件夹、替换一个已有文件、往已有的文件夹里加文件
    let inputs = [extra.join("新增 added"), extra.join("run.sh"), extra.join("空目录")];
    reopen().add(&inputs, "样本 sample", &ctl).unwrap_or_else(|e| panic!("{tag}: {e}"));
    let b = reopen();
    assert_eq!(b.entries().iter().filter(|e| e.path == "样本 sample/run.sh").count(), 1, "{tag}: 同名文件应当被替换而不是多出一份");
    assert_eq!(b.entries().iter().filter(|e| e.path == "样本 sample/空目录").count(), 1, "{tag}");
    if password.is_some() {
        let added = b.entries().iter().find(|e| e.path == "样本 sample/新增 added/n1.txt").unwrap();
        assert!(added.encrypted, "{tag}: 加密的包里新加的文件也要加密");
    }
    drop(b);
    let stray: Vec<String> = std::fs::read_dir(arc.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(".maczip-"))
        .collect();
    assert!(stray.is_empty(), "{tag}: {stray:?}");

    let expect_root = tmp.path().join(format!("expect-{tag}"));
    std::fs::create_dir_all(&expect_root).unwrap();
    run(Command::new("cp").arg("-R").arg(tree).arg(&expect_root));
    let expect = expect_root.join("样本 sample");
    std::fs::rename(expect.join("a/b"), expect.join("a/乙 renamed")).unwrap();
    std::fs::rename(expect.join("读我.txt"), expect.join("说明.txt")).unwrap();
    run(Command::new("cp").arg("-R").arg(extra.join("新增 added")).arg(&expect));
    run(Command::new("cp").arg("-p").arg(extra.join("run.sh")).arg(expect.join("run.sh")));
    run(Command::new("cp").arg(extra.join("空目录/里面.txt")).arg(expect.join("空目录/里面.txt")));
    let report = unpack(arc, &tmp.path().join(format!("after-{tag}")), password);
    assert_eq!(snapshot(&report.outputs[0]), snapshot(&expect), "{tag}：改名和添加后的内容不对");
}

#[test]
fn rename_and_add_in_place() {
    let tmp = TempDir::new("edit");
    let tree = make_tree(tmp.path());
    let seven = seven_zip();
    let extra = tmp.path().join("extra");
    std::fs::create_dir_all(extra.join("新增 added/sub")).unwrap();
    std::fs::create_dir_all(extra.join("空目录")).unwrap();
    std::fs::write(extra.join("新增 added/n1.txt"), "新文件\n".repeat(500)).unwrap();
    std::fs::write(extra.join("新增 added/sub/n2.bin"), noise(70_000, 9)).unwrap();
    std::fs::write(extra.join("空目录/里面.txt"), "x").unwrap();
    std::fs::write(extra.join("run.sh"), "#!/bin/sh\necho replaced\n").unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(extra.join("run.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    for (name, format, password, names) in [
        ("e1.zip", Format::Zip, None, false),
        ("e2.zip", Format::Zip, Some("pw"), false),
        ("e3.7z", Format::SevenZ, None, false),
        ("e4.7z", Format::SevenZ, Some("pw"), true),
        ("e6.tar", Format::Tar, None, false),
        ("e7.tar.gz", Format::TarGz, None, false),
        ("e8.tar.xz", Format::TarXz, None, false),
        ("e9.tar.zst", Format::TarZst, None, false),
        ("e10.tar.bz2", Format::TarBz2, None, false),
    ] {
        let arc = tmp.path().join(name);
        let mut opts = CreateOptions::new(format);
        opts.password = password.map(|s: &str| s.to_string());
        opts.encrypt_names = names;
        pack(&tree, &arc, &opts);
        check_edit(&tmp, &tree, &extra, &arc, password, name);

        // 改过的压缩包，系统自带的工具解出来也是同样的内容
        let out = tmp.path().join(format!("sys-{name}"));
        std::fs::create_dir_all(&out).unwrap();
        let expect = tmp.path().join(format!("expect-{name}")).join("样本 sample");
        match format {
            Format::Zip if password.is_none() => {
                run(Command::new("unzip").arg("-tq").arg(&arc));
                run(Command::new("ditto").arg("-xk").arg(&arc).arg(&out));
                assert_eq!(snapshot(&out.join("样本 sample")), snapshot(&expect), "{name}：ditto 解出来的不一致");
            }
            Format::Tar | Format::TarGz | Format::TarXz | Format::TarZst | Format::TarBz2 => {
                run(Command::new("bsdtar").arg("-xf").arg(&arc).arg("-C").arg(&out));
                assert_eq!(snapshot(&out.join("样本 sample")), snapshot(&expect), "{name}：bsdtar 解出来的不一致");
            }
            _ => {}
        }
        if let Some(z) = &seven {
            let mut cmd = Command::new(z);
            cmd.arg("t").arg(format!("-p{}", password.unwrap_or("x"))).arg(&arc);
            assert!(run(&mut cmd).contains("Everything is Ok"), "7-Zip 校验 {name} 失败");
        }
        if names {
            let ctl = Control::new();
            assert!(matches!(open(&arc, &OpenOptions::default(), &ctl), Err(Error::PasswordRequired)));
        }
    }

    // 加密的 zip 不给密码就不能往里加（新文件没法用同一个密码加密）
    let locked = tmp.path().join("locked.zip");
    let mut opts = CreateOptions::new(Format::Zip);
    opts.password = Some("pw".into());
    pack(&tree, &locked, &opts);
    let ctl = Control::new();
    let mut b = open(&locked, &OpenOptions::default(), &ctl).unwrap();
    assert!(matches!(b.add(&[extra.join("run.sh")], "", &ctl), Err(Error::PasswordRequired)));
    // 改名不需要密码
    b.rename("样本 sample/空文件", "空的", &ctl).unwrap();
    drop(b);

    // 访达做的 zip：正主改名后，__MACOSX 里的元数据条目跟着改
    let dz = tmp.path().join("ditto.zip");
    run(Command::new("xattr").arg("-w").arg("com.example.note").arg("hello").arg(tree.join("读我.txt")));
    // a/b 里面也挑一个文件加上扩展属性，这样 __MACOSX 里一定有 a/b 下面的元数据条目。
    // 不加的话有没有要看这台机器会不会自动给新文件加属性（开发机会，CI 的机器不会）。
    fn first_file(dir: &std::path::Path) -> Option<std::path::PathBuf> {
        let mut items: Vec<_> = std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).collect();
        items.sort();
        items.iter().find(|p| p.symlink_metadata().map(|m| m.is_file()).unwrap_or(false)).cloned().or_else(|| items.iter().filter(|p| p.is_dir()).find_map(|p| first_file(p)))
    }
    let inner = first_file(&tree.join("a/b")).expect("a/b 里应当有文件");
    run(Command::new("xattr").arg("-w").arg("com.example.note").arg("hello").arg(&inner));
    let inner = inner.strip_prefix(tree.join("a/b")).unwrap();
    let shadow = match inner.parent().filter(|p| !p.as_os_str().is_empty()) {
        Some(parent) => format!("{}/._{}", parent.display(), inner.file_name().unwrap().to_string_lossy()),
        None => format!("._{}", inner.file_name().unwrap().to_string_lossy()),
    };
    run(Command::new("ditto").arg("-c").arg("-k").arg("--sequesterRsrc").arg("--keepParent").arg(&tree).arg(&dz));
    let contains = |raw: &[u8], needle: &str| raw.windows(needle.len()).any(|w| w == needle.as_bytes());
    let before = std::fs::read(&dz).unwrap();
    assert!(contains(&before, &format!("__MACOSX/样本 sample/a/b/{shadow}")), "ditto 应当为带属性的文件生成元数据条目");
    let had_dir = contains(&before, "__MACOSX/样本 sample/a/b/c/");
    check_edit(&tmp, &tree, &extra, &dz, None, "ditto.zip");
    // 名字原样存在 zip 的目录里（unzip 列目录时会把中文打成问号，所以直接在文件里找）
    let raw = std::fs::read(&dz).unwrap();
    let has = |needle: &str| contains(&raw, needle);
    assert!(has("__MACOSX/样本 sample/._说明.txt"), "元数据条目应当跟着改名");
    assert!(has(&format!("__MACOSX/样本 sample/a/乙 renamed/{shadow}")), "文件夹改名后，里面文件的元数据条目应当跟着换路径");
    if had_dir {
        assert!(has("__MACOSX/样本 sample/a/乙 renamed/c/"), "元数据目录应当跟着改名，并且还是目录");
    }
    // （符号链接“链接”的内容就是“读我.txt”这几个字，所以要带着上一级目录一起找）
    assert!(!has("sample/读我.txt") && !has("sample/._读我.txt") && !has("sample/a/b/"), "旧名字不应该还留在包里");
    run(Command::new("unzip").arg("-tq").arg(&dz));

    // GNU 格式的 tar（长名用 L 扩展头）和 pax 格式的 tar
    for (file, fmt) in [("gnu.tar.gz", "gnutar"), ("pax.tar", "pax"), ("ustar.tar.xz", "ustar")] {
        let arc = tmp.path().join(file);
        let mut cmd = Command::new("bsdtar");
        cmd.current_dir(tmp.path()).arg("--no-mac-metadata").arg("--format").arg(fmt).arg("-caf").arg(&arc).arg("样本 sample");
        run(&mut cmd);
        check_edit(&tmp, &tree, &extra, &arc, None, file);
        // 系统的 bsdtar 解出来也是同样的内容（长文件名跟着文件夹一起改了名）
        let out = tmp.path().join(format!("sys-{file}"));
        std::fs::create_dir_all(&out).unwrap();
        run(Command::new("bsdtar").arg("-xf").arg(&arc).arg("-C").arg(&out));
        let expect = tmp.path().join(format!("expect-{file}")).join("样本 sample");
        assert_eq!(snapshot(&out.join("样本 sample")), snapshot(&expect), "{file}：bsdtar 解出来的不一致");
        let long = format!("a/乙 renamed/c/d/{}.txt", "很长的名字".repeat(12));
        assert!(out.join("样本 sample").join(long).is_file(), "{file}：长文件名没有跟着文件夹改名");
    }

    // 硬链接：给它指向的文件改名后，链接还要连得上
    let hl = tmp.path().join("hl");
    std::fs::create_dir_all(hl.join("pkg")).unwrap();
    std::fs::write(hl.join("pkg/原件.txt"), "data\n").unwrap();
    std::fs::hard_link(hl.join("pkg/原件.txt"), hl.join("pkg/硬链接.txt")).unwrap();
    let arc = tmp.path().join("hard.tar");
    let mut cmd = Command::new("bsdtar");
    cmd.current_dir(&hl).arg("--no-mac-metadata").arg("-cf").arg(&arc).arg("pkg");
    run(&mut cmd);
    let ctl = Control::new();
    let mut b = open(&arc, &OpenOptions::default(), &ctl).unwrap();
    let first = b.entries().iter().find(|e| !e.is_dir && !e.is_symlink).unwrap().path.clone();
    b.rename(&first, "改过名.txt", &ctl).unwrap();
    drop(b);
    let out = tmp.path().join("hard-out");
    std::fs::create_dir_all(&out).unwrap();
    run(Command::new("bsdtar").arg("-xf").arg(&arc).arg("-C").arg(&out));
    let names: Vec<String> = std::fs::read_dir(out.join("pkg")).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    assert_eq!(names.len(), 2, "{names:?}");
    assert!(names.contains(&"改过名.txt".to_string()), "{names:?}");
    for n in &names {
        assert_eq!(std::fs::read(out.join("pkg").join(n)).unwrap(), b"data\n");
    }
}

#[test]
fn archive_stem_handles_non_ascii_names() {
    // 名字很短又带中文时，结尾往前数几个字节会落在一个字的中间
    for (name, stem) in [
        ("演示.7z", "演示"),
        ("示.gz", "示"),
        ("资料.tar.gz", "资料"),
        ("备份.zip.001", "备份"),
        ("照片.part1.rar", "照片"),
        ("文.7z.002", "文"),
        ("a.7z", "a"),
        ("演示", "演示"),
    ] {
        assert_eq!(archive_stem(std::path::Path::new(name)), stem, "{name}");
    }
}
