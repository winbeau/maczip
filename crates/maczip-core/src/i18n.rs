//! 引擎给用户看的文字的中英文。
//!
//! 源码里的提示都用中文写。要英文时，在这里的对照表里按“模板”找译文：模板里的 `{}` 对应
//! `format!` 填进去的内容（文件名、数字），翻译时原样搬到译文里对应的位置。
//! 这样写提示的地方不用关心语言，新加一条提示只要在表里补一行；`catalog_covers_messages`
//! 这个测试会扫一遍源码，漏了会报出来。
use std::borrow::Cow;
use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Language {
    Chinese,
    English,
}

static LANGUAGE: AtomicU8 = AtomicU8::new(0);

/// 设定提示文字用哪种语言。`code` 是语言代码（`zh-Hans`、`en`、`zh_CN.UTF-8` 这类写法都行）：
/// 中文用中文，其余都用英文。
pub fn set_language(code: &str) {
    let chinese = code.trim().to_ascii_lowercase().starts_with("zh");
    LANGUAGE.store(if chinese { 0 } else { 1 }, Ordering::Relaxed);
}

pub fn language() -> Language {
    if LANGUAGE.load(Ordering::Relaxed) == 0 {
        Language::Chinese
    } else {
        Language::English
    }
}

/// 把一条中文提示换成当前语言。表里没有的原样返回。
pub fn tr(text: &str) -> Cow<'_, str> {
    if language() == Language::Chinese {
        return Cow::Borrowed(text);
    }
    match translate(CATALOG, text) {
        Some(found) => Cow::Owned(found),
        None => Cow::Borrowed(text),
    }
}

/// 在对照表 `table` 里找 `text` 的译文。完全相同的模板优先，其次是带 `{}` 的模板。
/// 填进 `{}` 的内容（文件名、数字）原样搬过去，不会再被翻译。
pub fn translate(table: &[(&str, &str)], text: &str) -> Option<String> {
    if let Some((_, en)) = table.iter().find(|(zh, _)| *zh == text) {
        return Some(en.to_string());
    }
    table.iter().filter(|(zh, _)| zh.contains("{}")).find_map(|(zh, en)| {
        let args = capture(zh, text)?;
        let mut out = String::new();
        let mut args = args.into_iter();
        for (i, piece) in en.split("{}").enumerate() {
            if i > 0 {
                out.push_str(args.next()?);
            }
            out.push_str(piece);
        }
        Some(out)
    })
}

/// `text` 符合模板 `pattern` 时，取出各个 `{}` 位置上的内容。
fn capture<'a>(pattern: &str, text: &'a str) -> Option<Vec<&'a str>> {
    let pieces: Vec<&str> = pattern.split("{}").collect();
    let mut rest = text.strip_prefix(pieces[0])?;
    let mut args = Vec::with_capacity(pieces.len() - 1);
    for (i, piece) in pieces[1..].iter().enumerate() {
        let last = i + 2 == pieces.len();
        let at = if last {
            // 最后一段固定文字必须正好在结尾
            rest.len().checked_sub(piece.len()).filter(|at| rest.is_char_boundary(*at) && &rest[*at..] == *piece)?
        } else {
            rest.find(piece)?
        };
        args.push(&rest[..at]);
        rest = &rest[at + piece.len()..];
    }
    Some(args)
}

/// 引擎里所有提示的中英文对照。
const CATALOG: &[(&str, &str)] = &[
    // 错误的大类
    ("读写失败：{}", "Couldn't read or write: {}"),
    ("无法识别的压缩格式", "This isn't an archive format MacZip recognizes"),
    ("暂不支持：{}", "Not supported: {}"),
    ("压缩包已损坏：{}", "The archive is damaged: {}"),
    ("需要密码", "A password is required"),
    ("密码错误", "Wrong password"),
    ("已取消", "Cancelled"),
    ("缺少分卷：{}", "A volume is missing: {}"),
    ("数据意外结束", "the data ends unexpectedly"),
    // 创建和修改
    ("文件", "file"),
    ("未命名", "Untitled"),
    ("解压结果", "Extracted"),
    ("没有要压缩的文件", "There is nothing to compress"),
    ("{} 格式不支持密码", "{} archives can't be password-protected"),
    ("{} 只能压缩单个文件，多个文件请用 tar 组合格式", "{} can only hold one file; use a tar format for several files"),
    ("不能创建 {} 格式", "MacZip can't create {} archives"),
    ("包里没有这个项目", "The archive has no such item"),
    ("这个名字不能用：不能为空，不能含“/”，也不能太长", "That name can't be used: it must not be empty, contain “/”, or be too long"),
    ("这个位置已经有叫这个名字的项目", "An item with that name already exists here"),
    ("包内的目标位置不对", "The destination inside the archive isn't valid"),
    ("“{}”是文件，不能往它里面加东西", "“{}” is a file, so nothing can be added inside it"),
    ("没有要添加的文件", "There is nothing to add"),
    ("“{}”在包里和要添加的一个是文件、一个是文件夹，不能替换", "“{}” is a file in one place and a folder in the other, so it can't be replaced"),
    ("这些文件夹包里已经有了，没有新内容可加", "The archive already has these folders, and there is nothing new to add"),
    ("包里有只差大小写的同名文件，不能在这里重建这个压缩包", "the archive has names that differ only by letter case, so it can't be rebuilt on this disk"),
    ("有条目没法原样取出，为了不丢内容，没有修改压缩包", "some items can't be extracted as they are, so the archive was left untouched to avoid losing data"),
    ("压缩包里至少要留一个项目", "An archive has to keep at least one item"),
    ("这种格式不支持删除里面的文件", "items can't be deleted from this kind of archive"),
    ("这种格式不支持给里面的文件改名", "items can't be renamed in this kind of archive"),
    ("这种格式不支持往里面加文件", "files can't be added to this kind of archive"),
    ("名字太长", "The name is too long"),
    ("这个 zip 的结构不规则，不能直接修改", "this zip has an irregular layout and can't be modified in place"),
    ("分卷的 zip 不能直接修改", "multi-volume zip archives can't be modified"),
    ("分卷的 7z 不能直接修改", "multi-volume 7z archives can't be modified"),
    ("分卷的 tar 不能直接修改", "multi-volume tar archives can't be modified"),
    ("tar 头的结构不对，不能改名", "the tar header is malformed, so the item can't be renamed"),
    ("建线程池失败：{}", "Couldn't start worker threads: {}"),
    ("{}：文件在压缩过程中变大，超出了预留的头部", "{}: the file grew while it was being compressed"),
    // 解压
    ("{}：路径不安全，已跳过", "{}: skipped because the path is unsafe"),
    ("{}：已存在，已跳过", "{}: skipped because it already exists"),
    ("符号链接目标过长", "a symbolic link target is too long"),
    ("文件太大，无法在内存里预览", "The file is too large to preview"),
    ("条目不存在", "No such item"),
    ("{}：数据不完整", "{}: the data is incomplete"),
    ("{}：CRC 校验失败", "{}: the CRC check failed"),
    ("{}：解出的大小和记录的不一致", "{}: the extracted size doesn't match the recorded size"),
    // RAR
    ("RAR 分卷不全", "some RAR volumes are missing"),
    ("接收方已停止", "the receiver has stopped"),
    ("RAR 解码线程异常退出", "The RAR decoder stopped unexpectedly"),
    // 读写和加密
    ("seek 到负位置", "seek to a negative position"),
    ("seek 超出已写范围", "seek beyond the written range"),
    ("取随机数失败：{}", "couldn't get random bytes: {}"),
    ("AES 密钥长度不对", "wrong AES key length"),
    ("未知的 AES 强度", "unknown AES strength"),
    ("HMAC 初始化失败", "couldn't set up HMAC"),
    ("AES 认证码不匹配（数据损坏或密码错误）", "the AES authentication code doesn't match (damaged data or wrong password)"),
    // zip
    ("字段超出数据范围", "a field runs past the end of the data"),
    ("找不到 zip 结尾记录", "the end-of-archive record is missing"),
    ("中央目录超出文件范围", "the central directory runs past the end of the file"),
    ("本地文件头标记不对", "a local file header has the wrong signature"),
    ("条目数据超出文件范围", "an item's data runs past the end of the file"),
    ("PKWARE 强加密", "PKWARE strong encryption"),
    ("加密条目太短", "an encrypted item is too short"),
    ("zip 里的 LZMA 属性长度不对", "wrong LZMA properties length in zip"),
    ("PPMd 参数不对：{}", "bad PPMd parameters: {}"),
    ("zip 压缩方法 {}", "zip compression method {}"),
    // tar
    ("tar 数据提前结束", "the tar data ends early"),
    ("tar 头不完整", "a tar header is incomplete"),
    ("tar 头校验和不对", "a tar header has the wrong checksum"),
    ("tar 扩展头过大", "a tar extended header is too large"),
    // 7z
    ("7z 头里的数量不合理", "an implausible count in the 7z header"),
    ("7z 文件夹没有最终输出", "a 7z folder has no final output"),
    ("7z 编码器数量不合理", "an implausible number of 7z coders"),
    ("7z 里有多输出的编码器", "7z coders with several outputs"),
    ("7z 编码器连接关系越界", "a 7z coder binding is out of range"),
    ("7z 文件夹没有输入", "a 7z folder has no input"),
    ("7z 包数据流编号越界", "a 7z pack stream index is out of range"),
    ("7z 包信息里有未知字段", "an unknown field in the 7z pack info"),
    ("7z 包信息不完整", "the 7z pack info is incomplete"),
    ("7z 解包信息格式不对", "the 7z unpack info is malformed"),
    ("7z 外置的文件夹信息", "external 7z folder info"),
    ("7z 解包信息里有未知字段", "an unknown field in the 7z unpack info"),
    ("7z 缺少解包大小", "the 7z unpack sizes are missing"),
    ("7z 文件大小之和超出数据块", "the 7z file sizes add up to more than the block"),
    ("7z 缺少文件大小", "a 7z file size is missing"),
    ("7z 子流信息里有未知字段", "an unknown field in the 7z substream info"),
    ("7z 流信息里有未知字段", "an unknown field in the 7z stream info"),
    ("LZMA2 字典大小不对", "wrong LZMA2 dictionary size"),
    ("7z 输入流没有来源", "a 7z input stream has no source"),
    ("7z 包数据流越界", "a 7z pack stream is out of range"),
    ("7z 数据超出文件范围（可能缺少分卷）", "the 7z data runs past the end of the file (a volume may be missing)"),
    ("7z 编码器连接成环", "the 7z coders form a loop"),
    ("7z 编码器的输入数量不对", "a 7z coder has the wrong number of inputs"),
    ("7z 的 {} 参数不对", "bad 7z {} parameters"),
    ("BCJ2 需要 4 路输入", "BCJ2 needs 4 inputs"),
    ("7z 密钥迭代次数过大", "the 7z key iteration count is too large"),
    ("7z 压缩方法 {}", "7z compression method {}"),
    ("7z 数据提前结束", "the 7z data ends early"),
    ("7z 起始头校验失败", "the 7z start header failed its check"),
    ("7z 的头部在后面的分卷里，分卷不全", "the 7z header is in a later volume, and some volumes are missing"),
    ("7z 头部超出文件范围", "the 7z header runs past the end of the file"),
    ("7z 头部校验失败", "the 7z header failed its check"),
    ("7z 头部嵌套过深", "the 7z header is nested too deeply"),
    ("7z 编码头里没有数据块", "the encoded 7z header has no block"),
    ("7z 头部过大", "the 7z header is too large"),
    ("7z 头部解码后校验失败", "the decoded 7z header failed its check"),
    ("7z 头部标记不对", "the 7z header has the wrong marker"),
    ("7z 文件属性超出头部", "a 7z file property runs past the header"),
    ("7z 外置的文件名", "external 7z file names"),
    ("7z 外置的时间", "external 7z timestamps"),
    ("7z 外置的属性", "external 7z attributes"),
    ("7z 头部里有未知字段", "an unknown field in the 7z header"),
    ("7z 文件数和数据流数对不上", "the 7z file count doesn't match the stream count"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fills_in_templates() {
        let t = |s: &str| translate(CATALOG, s);
        assert_eq!(t("需要密码").as_deref(), Some("A password is required"));
        assert_eq!(t("资料/a.txt：CRC 校验失败").as_deref(), Some("资料/a.txt: the CRC check failed"));
        // 填进去的内容不翻译：一个正好叫“已取消”的文件，名字要原样留着
        assert_eq!(t("已取消：已存在，已跳过").as_deref(), Some("已取消: skipped because it already exists"));
        assert_eq!(t("7z 的 LZMA2 参数不对").as_deref(), Some("bad 7z LZMA2 parameters"));
        assert_eq!(t("“说明.txt”是文件，不能往它里面加东西").as_deref(), Some("“说明.txt” is a file, so nothing can be added inside it"));
        assert_eq!(t("一段表里没有的话"), None);
    }

    /// 扫一遍引擎源码：每条会给用户看到的中文提示，对照表里都要有。
    #[test]
    fn catalog_covers_messages() {
        fn visit(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    visit(&path, out);
                } else if path.extension().is_some_and(|e| e == "rs") {
                    out.push(path);
                }
            }
        }
        let cjk = |s: &str| s.chars().any(|c| ('\u{3400}'..='\u{9fff}').contains(&c));
        let mut files = Vec::new();
        visit(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut files);
        let mut missing = Vec::new();
        for file in files {
            if file.ends_with("i18n.rs") {
                continue;
            }
            let text = std::fs::read_to_string(&file).unwrap();
            // 测试模块里的文字不给用户看
            let code = text.split("#[cfg(test)]").next().unwrap();
            for line in code.lines() {
                let trimmed = line.trim_start();
                let user_facing = ["Error", "corrupt(", "unsupported(", "tr(", "bad("].iter().any(|k| trimmed.contains(k));
                if trimmed.starts_with("//") || !user_facing {
                    continue;
                }
                for literal in trimmed.split('"').skip(1).step_by(2).filter(|l| cjk(l)) {
                    // format! 的 {name}、{0} 在表里统一写成 {}
                    let mut key = String::new();
                    let mut inside = false;
                    for c in literal.chars() {
                        match c {
                            '{' => {
                                inside = true;
                                key.push_str("{}");
                            }
                            '}' => inside = false,
                            _ if !inside => key.push(c),
                            _ => {}
                        }
                    }
                    if !CATALOG.iter().any(|(zh, _)| *zh == key) {
                        missing.push(format!("{}: {key}", file.file_name().unwrap().to_string_lossy()));
                    }
                }
            }
        }
        assert!(missing.is_empty(), "这些提示在 i18n.rs 的对照表里没有英文：\n{}", missing.join("\n"));
    }
}
