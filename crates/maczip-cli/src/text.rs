//! 命令行输出的中英文。
//!
//! 语言跟着终端的环境变量走（`LC_ALL`、`LC_MESSAGES`、`LANG`，先设的优先）：中文环境用中文，
//! 其余用英文。想固定用某一种，设 `MZ_LANG=zh` 或 `MZ_LANG=en`。
//! 源码里的文字和帮助都用中文写，英文在下面的对照表里；`table_covers_source` 这个测试会查漏。
use maczip_core::i18n::{self, Language};

/// 按环境变量定下这次运行用的语言（引擎的错误提示也跟着用）。
pub fn init() {
    let code = ["MZ_LANG", "LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .filter_map(|name| std::env::var(name).ok())
        .find(|value| !value.is_empty())
        .unwrap_or_default();
    i18n::set_language(&code);
}

/// 把一段中文输出换成当前语言。
pub fn t(text: &str) -> String {
    if i18n::language() == Language::Chinese {
        return text.to_string();
    }
    i18n::translate(TABLE, text).unwrap_or_else(|| text.to_string())
}

/// 把命令和参数的帮助文字换成当前语言。
pub fn localize(mut cmd: clap::Command) -> clap::Command {
    if i18n::language() == Language::Chinese {
        return cmd;
    }
    if let Some(about) = cmd.get_about().map(|a| a.to_string()) {
        cmd = cmd.about(t(&about));
    }
    cmd.mut_args(|arg| match arg.get_help().map(|h| h.to_string()) {
        Some(help) => arg.help(t(&help)),
        None => arg,
    })
    .mut_subcommands(localize)
}

const TABLE: &[(&str, &str)] = &[
    // 帮助
    ("MacZip 命令行工具", "The MacZip command-line tool"),
    ("列出压缩包里的内容", "List what is in an archive"),
    ("解压压缩包", "Extract an archive"),
    ("校验压缩包是否损坏", "Check an archive for damage"),
    ("从压缩包里删除文件或文件夹，并更新压缩包", "Delete files or folders from an archive and update it"),
    ("给压缩包里的文件或文件夹改名，并更新压缩包", "Rename a file or folder inside an archive and update it"),
    (
        "往已有的压缩包里加文件或文件夹（同名文件会被替换），并更新压缩包",
        "Add files or folders to an existing archive (files with the same name are replaced) and update it",
    ),
    ("创建压缩包", "Create an archive"),
    ("压缩包路径", "Path to the archive"),
    ("压缩包密码", "Archive password"),
    ("手动指定包内文件名的编码，如 GB18030", "Set the encoding of file names in the archive yourself, e.g. GB18030"),
    ("只解压这些包内路径", "Extract only these paths from the archive"),
    ("解压到的目录", "Folder to extract into"),
    ("目标已有同名项目时覆盖", "Overwrite items that already exist at the destination"),
    ("目标已有同名项目时跳过", "Skip items that already exist at the destination"),
    (
        "不把多出来的顶层项目放进以压缩包命名的文件夹",
        "Don't put multiple top-level items into a folder named after the archive",
    ),
    ("要删除的包内路径（文件夹会连同里面的内容一起删）", "Paths to delete from the archive (a folder is deleted with everything in it)"),
    ("要改名的包内路径", "Path of the item to rename"),
    ("新名字（只是名字，不带目录）", "The new name (just the name, without folders)"),
    ("要加进去的文件或文件夹", "Files or folders to add"),
    ("放到包里的哪个文件夹（默认是最外层）", "Folder inside the archive to add them to (default: the top level)"),
    ("要生成的压缩包路径", "Path of the archive to create"),
    ("要压缩的文件或文件夹", "Files or folders to compress"),
    (
        "压缩格式（zip、7z、tar、tar.gz、gz 等）；不指定则按目标文件名推断",
        "Archive format (zip, 7z, tar, tar.gz, gz, …); worked out from the file name when omitted",
    ),
    ("压缩级别 0（仅存储）到 9（最小体积）", "Compression level, from 0 (store only) to 9 (smallest)"),
    ("连文件名一起加密（只有 7z 支持）", "Encrypt file names too (7z only)"),
    (
        "分卷大小，纯数字字节数或带 k/m/g 后缀（1024 进位，不分大小写）",
        "Volume size in bytes, or with a k/m/g suffix (multiples of 1024, case-insensitive)",
    ),
    ("线程数；0 表示按 CPU 核数", "Number of threads; 0 uses one per CPU core"),
    // 输出
    ("是", "yes"),
    ("否", "no"),
    ("格式：{}  条目：{}  编码：{}", "Format: {}  Items: {}  Encoding: {}"),
    ("（自动识别）", " (detected)"),
    ("  固实：{}  加密：{}", "  Solid: {}  Encrypted: {}"),
    ("  分卷：{}", "  Volumes: {}"),
    ("已改名为 {}", "Renamed to {}"),
    ("已添加 {} 项", "Added {} item(s)"),
    ("已删除 {} 项", "Deleted {} item(s)"),
    ("解压完成：{} 个文件，{} 字节", "Extracted {} file(s), {} bytes"),
    ("跳过：{}", "Skipped: {}"),
    ("校验通过：{} 个文件", "No problems found in {} file(s)"),
    ("{}  {} 字节", "{}  {} bytes"),
    ("压缩包里没有匹配的条目", "Nothing in the archive matches"),
    ("压缩包里没有找到要删除的路径", "The paths to delete aren't in the archive"),
    ("不支持的压缩格式：{}", "Unsupported archive format: {}"),
    ("无法从 {} 推断压缩格式，请用 -f 指定", "Can't tell the archive format from {}; set it with -f"),
    ("不能创建 {} 格式", "MacZip can't create {} archives"),
    ("分卷大小不能为空", "The volume size is empty"),
    ("无法识别的分卷大小：{}", "Not a valid volume size: {}"),
    ("分卷大小必须大于 0", "The volume size must be greater than 0"),
    ("分卷大小过大：{}", "The volume size is too large: {}"),
];

#[cfg(test)]
mod tests {
    use super::TABLE;

    /// main.rs 里的每条帮助（`///` 写在命令和参数上的）和每条输出，对照表里都要有。
    #[test]
    fn table_covers_source() {
        let source = include_str!("main.rs");
        let cjk = |s: &str| s.chars().any(|c| ('\u{3400}'..='\u{9fff}').contains(&c));
        let known = |key: &str| TABLE.iter().any(|(zh, _)| *zh == key);
        let mut missing = Vec::new();
        let mut in_cli = false;
        for line in source.lines() {
            let trimmed = line.trim();
            // 帮助文字只在命令行定义那一段里（Cli 和 Command 两个类型）
            if trimmed.starts_with("struct Cli") || trimmed.starts_with("enum Command") {
                in_cli = true;
            } else if line.starts_with('}') {
                in_cli = false;
            }
            if let Some(doc) = trimmed.strip_prefix("/// ") {
                if in_cli && cjk(doc) && !known(doc) {
                    missing.push(doc.to_string());
                }
                continue;
            }
            if trimmed.starts_with("//") {
                continue;
            }
            for literal in trimmed.split('"').skip(1).step_by(2).filter(|l| cjk(l)) {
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
                if !known(&key) {
                    missing.push(key);
                }
            }
        }
        assert!(missing.is_empty(), "这些文字在 text.rs 的对照表里没有英文：\n{}", missing.join("\n"));
    }
}
