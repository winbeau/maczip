//! MacZip 命令行工具 `mz`。
use clap::{CommandFactory, FromArgMatches, Parser, Subcommand};
use maczip_core::{
    archive_stem, collect_inputs, create, extract_to_dir, local_offset_secs, open, select_indices,
    test_archive, unix_to_civil, Conflict, Control, CreateOptions, Error, ExtractOptions, Format,
    OpenOptions, Result,
};
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

mod text;
use text::t;

#[derive(Parser)]
#[command(name = "mz", about = "MacZip 命令行工具", version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// 列出压缩包里的内容
    #[command(visible_alias = "l")]
    List {
        /// 压缩包路径
        archive: PathBuf,
        /// 压缩包密码
        #[arg(short = 'p', long)]
        password: Option<String>,
        /// 手动指定包内文件名的编码，如 GB18030
        #[arg(long)]
        encoding: Option<String>,
    },
    /// 解压压缩包
    #[command(visible_alias = "x")]
    Extract {
        /// 压缩包路径
        archive: PathBuf,
        /// 只解压这些包内路径
        paths: Vec<String>,
        /// 解压到的目录
        #[arg(short = 'o', long, default_value = ".")]
        output: PathBuf,
        /// 压缩包密码
        #[arg(short = 'p', long)]
        password: Option<String>,
        /// 手动指定包内文件名的编码，如 GB18030
        #[arg(long)]
        encoding: Option<String>,
        /// 目标已有同名项目时覆盖
        #[arg(long, conflicts_with = "skip")]
        overwrite: bool,
        /// 目标已有同名项目时跳过
        #[arg(long)]
        skip: bool,
        /// 不把多出来的顶层项目放进以压缩包命名的文件夹
        #[arg(long)]
        no_folder: bool,
    },
    /// 校验压缩包是否损坏
    #[command(visible_alias = "t")]
    Test {
        /// 压缩包路径
        archive: PathBuf,
        /// 压缩包密码
        #[arg(short = 'p', long)]
        password: Option<String>,
        /// 手动指定包内文件名的编码，如 GB18030
        #[arg(long)]
        encoding: Option<String>,
    },
    /// 从压缩包里删除文件或文件夹，并更新压缩包
    #[command(visible_alias = "d")]
    Delete {
        /// 压缩包路径
        archive: PathBuf,
        /// 要删除的包内路径（文件夹会连同里面的内容一起删）
        #[arg(required = true)]
        paths: Vec<String>,
        /// 压缩包密码
        #[arg(short = 'p', long)]
        password: Option<String>,
        /// 手动指定包内文件名的编码，如 GB18030
        #[arg(long)]
        encoding: Option<String>,
    },
    /// 给压缩包里的文件或文件夹改名，并更新压缩包
    #[command(visible_alias = "rn")]
    Rename {
        /// 压缩包路径
        archive: PathBuf,
        /// 要改名的包内路径
        path: String,
        /// 新名字（只是名字，不带目录）
        new_name: String,
        /// 压缩包密码
        #[arg(short = 'p', long)]
        password: Option<String>,
        /// 手动指定包内文件名的编码，如 GB18030
        #[arg(long)]
        encoding: Option<String>,
    },
    /// 往已有的压缩包里加文件或文件夹（同名文件会被替换），并更新压缩包
    #[command(visible_alias = "u")]
    Add {
        /// 压缩包路径
        archive: PathBuf,
        /// 要加进去的文件或文件夹
        #[arg(required = true)]
        inputs: Vec<PathBuf>,
        /// 放到包里的哪个文件夹（默认是最外层）
        #[arg(long, default_value = "")]
        into: String,
        /// 压缩包密码
        #[arg(short = 'p', long)]
        password: Option<String>,
        /// 手动指定包内文件名的编码，如 GB18030
        #[arg(long)]
        encoding: Option<String>,
    },
    /// 创建压缩包
    #[command(visible_alias = "a")]
    Create {
        /// 要生成的压缩包路径
        dest: PathBuf,
        /// 要压缩的文件或文件夹
        #[arg(required = true)]
        inputs: Vec<PathBuf>,
        /// 压缩格式（zip、7z、tar、tar.gz、gz 等）；不指定则按目标文件名推断
        #[arg(short = 'f', long)]
        format: Option<String>,
        /// 压缩级别 0（仅存储）到 9（最小体积）
        #[arg(short = 'l', long, default_value_t = 5, value_parser = clap::value_parser!(u32).range(0..=9))]
        level: u32,
        /// 压缩包密码
        #[arg(short = 'p', long)]
        password: Option<String>,
        /// 连文件名一起加密（只有 7z 支持）
        #[arg(long)]
        encrypt_names: bool,
        /// 分卷大小，纯数字字节数或带 k/m/g 后缀（1024 进位，不分大小写）
        #[arg(short = 'v', long)]
        volume: Option<String>,
        /// 线程数；0 表示按 CPU 核数
        #[arg(short = 't', long, default_value_t = 0)]
        threads: usize,
    },
}

fn main() -> ExitCode {
    text::init();
    let matches = text::localize(Cli::command()).get_matches();
    let cli = Cli::from_arg_matches(&matches).unwrap_or_else(|e| e.exit());
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("mz: {e}");
            match e {
                Error::PasswordRequired | Error::WrongPassword => ExitCode::from(2),
                Error::Cancelled => ExitCode::from(130),
                _ => ExitCode::from(1),
            }
        }
    }
}

fn run(cli: Cli) -> Result<()> {
    match cli.command {
        Command::List { archive, password, encoding } => cmd_list(&archive, password, encoding),
        Command::Extract {
            archive,
            paths,
            output,
            password,
            encoding,
            overwrite,
            skip,
            no_folder,
        } => cmd_extract(&archive, &paths, output, password, encoding, overwrite, skip, no_folder),
        Command::Test { archive, password, encoding } => cmd_test(&archive, password, encoding),
        Command::Delete { archive, paths, password, encoding } => cmd_delete(&archive, &paths, password, encoding),
        Command::Rename { archive, path, new_name, password, encoding } => {
            let progress = ProgressLine::new();
            let mut backend = open(&archive, &open_options(password, encoding), &progress.ctl)?;
            backend.rename(&path, &new_name, &progress.ctl)?;
            progress.clear();
            println!("{}", t(&format!("已改名为 {new_name}")));
            Ok(())
        }
        Command::Add { archive, inputs, into, password, encoding } => {
            let progress = ProgressLine::new();
            let mut backend = open(&archive, &open_options(password, encoding), &progress.ctl)?;
            backend.add(&inputs, &into, &progress.ctl)?;
            progress.clear();
            println!("{}", t(&format!("已添加 {} 项", inputs.len())));
            Ok(())
        }
        Command::Create {
            dest,
            inputs,
            format,
            level,
            password,
            encrypt_names,
            volume,
            threads,
        } => cmd_create(&dest, &inputs, format, level, password, encrypt_names, volume, threads),
    }
}

fn open_options(password: Option<String>, encoding: Option<String>) -> OpenOptions {
    OpenOptions { password, encoding, prefer_encoding: String::new() }
}

fn yes_no(v: bool) -> String {
    if v {
        t("是")
    } else {
        t("否")
    }
}

fn format_local_time(t: i64) -> String {
    let local = t + local_offset_secs(t);
    let (y, mo, d, h, mi, _) = unix_to_civil(local);
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}")
}

fn cmd_list(archive: &Path, password: Option<String>, encoding: Option<String>) -> Result<()> {
    let progress = ProgressLine::new();
    let backend = open(archive, &open_options(password, encoding), &progress.ctl)?;
    progress.clear();

    let info = backend.info();
    let entries = backend.entries();
    let mut summary = t(&format!("格式：{}  条目：{}  编码：{}", info.format.label(), entries.len(), info.encoding));
    if info.encoding_detected {
        summary.push_str(&t("（自动识别）"));
    }
    summary.push_str(&t(&format!("  固实：{}  加密：{}", yes_no(info.solid), yes_no(info.encrypted))));
    if info.volumes > 1 {
        summary.push_str(&t(&format!("  分卷：{}", info.volumes)));
    }
    println!("{summary}");

    for e in entries {
        let size = if e.is_dir { "-".to_string() } else { e.size.to_string() };
        let time = match e.mtime {
            Some(t) => format_local_time(t),
            None => String::new(),
        };
        let display = if e.is_symlink {
            match &e.link_target {
                Some(target) => format!("{} -> {}", e.path, target),
                None => e.path.clone(),
            }
        } else if e.is_dir && !e.path.ends_with('/') {
            format!("{}/", e.path)
        } else {
            e.path.clone()
        };
        println!("{:>12}  {:<16}  {}", size, time, display);
    }
    Ok(())
}

fn cmd_extract(
    archive: &Path,
    paths: &[String],
    output: PathBuf,
    password: Option<String>,
    encoding: Option<String>,
    overwrite: bool,
    skip: bool,
    no_folder: bool,
) -> Result<()> {
    let progress = ProgressLine::new();
    let mut backend = open(archive, &open_options(password, encoding), &progress.ctl)?;

    let indices = if paths.is_empty() {
        None
    } else {
        let picked = select_indices(backend.entries(), paths);
        if picked.is_empty() {
            return Err(Error::Other(t("压缩包里没有匹配的条目")));
        }
        Some(picked)
    };
    let conflict = if overwrite {
        Conflict::Overwrite
    } else if skip {
        Conflict::Skip
    } else {
        Conflict::Rename
    };
    let opts = ExtractOptions {
        dest: output,
        smart_folder: !no_folder,
        archive_name: archive_stem(archive),
        conflict,
        strip_prefix: String::new(),
        archive_path: Some(archive.to_path_buf()),
    };
    let report = extract_to_dir(&mut *backend, indices.as_deref(), &opts, &progress.ctl)?;
    progress.clear();

    println!("{}", t(&format!("解压完成：{} 个文件，{} 字节", report.files, report.bytes)));
    for out in &report.outputs {
        println!("{}", out.display());
    }
    for note in &report.skipped {
        eprintln!("{}", t(&format!("跳过：{note}")));
    }
    Ok(())
}

fn cmd_test(archive: &Path, password: Option<String>, encoding: Option<String>) -> Result<()> {
    let progress = ProgressLine::new();
    let mut backend = open(archive, &open_options(password, encoding), &progress.ctl)?;
    let files = test_archive(&mut *backend, None, &progress.ctl)?;
    progress.clear();
    println!("{}", t(&format!("校验通过：{files} 个文件")));
    Ok(())
}

fn cmd_delete(archive: &Path, paths: &[String], password: Option<String>, encoding: Option<String>) -> Result<()> {
    let progress = ProgressLine::new();
    let mut backend = open(archive, &open_options(password, encoding), &progress.ctl)?;
    let picked = select_indices(backend.entries(), paths);
    if picked.is_empty() {
        return Err(maczip_core::Error::Other(t("压缩包里没有找到要删除的路径")));
    }
    backend.delete(&picked, &progress.ctl)?;
    progress.clear();
    println!("{}", t(&format!("已删除 {} 项", picked.len())));
    Ok(())
}

fn cmd_create(
    dest: &Path,
    inputs: &[PathBuf],
    format: Option<String>,
    level: u32,
    password: Option<String>,
    encrypt_names: bool,
    volume: Option<String>,
    threads: usize,
) -> Result<()> {
    let fmt = resolve_format(format.as_deref(), dest)?;
    let volume_size = match volume {
        Some(v) => Some(parse_size(&v).map_err(Error::Other)?),
        None => None,
    };

    let progress = ProgressLine::new();
    let items = collect_inputs(inputs, true, &progress.ctl)?;
    let opts = CreateOptions {
        format: fmt,
        level,
        password,
        encrypt_names,
        volume_size,
        threads,
        skip_junk: true,
    };
    let parts = create(dest, &items, &opts, &progress.ctl)?;
    progress.clear();

    for part in &parts {
        let size = std::fs::metadata(part).map(|m| m.len()).unwrap_or(0);
        println!("{}", t(&format!("{}  {} 字节", part.display(), size)));
    }
    Ok(())
}

/// 把命令行给的格式名或目标文件名映射成可创建的格式。
fn resolve_format(given: Option<&str>, dest: &Path) -> Result<Format> {
    let fmt = match given {
        Some(s) => {
            let s = s.trim().trim_start_matches('.');
            Format::from_file_name(&format!("x.{s}"))
                .ok_or_else(|| Error::Other(t(&format!("不支持的压缩格式：{s}"))))?
        }
        None => {
            let name =
                dest.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            Format::from_file_name(&name).ok_or_else(|| {
                Error::Other(t(&format!("无法从 {} 推断压缩格式，请用 -f 指定", dest.display())))
            })?
        }
    };
    if !fmt.can_create() {
        return Err(Error::Other(t(&format!("不能创建 {} 格式", fmt.label()))));
    }
    Ok(fmt)
}

/// 分卷大小：纯数字字节数，或带 k/m/g 后缀（1024 进位，不分大小写）。
fn parse_size(text: &str) -> std::result::Result<u64, String> {
    let lower = text.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return Err(t("分卷大小不能为空"));
    }
    let (digits, unit) = if let Some(rest) = lower.strip_suffix('k') {
        (rest, 1024u64)
    } else if let Some(rest) = lower.strip_suffix('m') {
        (rest, 1024 * 1024)
    } else if let Some(rest) = lower.strip_suffix('g') {
        (rest, 1024 * 1024 * 1024)
    } else {
        (lower.as_str(), 1)
    };
    let n: u64 = digits
        .trim()
        .parse()
        .map_err(|_| t(&format!("无法识别的分卷大小：{text}")))?;
    if n == 0 {
        return Err(t("分卷大小必须大于 0"));
    }
    n.checked_mul(unit).ok_or_else(|| t(&format!("分卷大小过大：{text}")))
}

/// 终端上显示单行进度；标准错误不是终端就不输出。
struct ProgressLine {
    ctl: Control,
    tty: bool,
    width: Arc<AtomicUsize>,
}

impl ProgressLine {
    fn new() -> Self {
        let tty = std::io::stderr().is_terminal();
        let width = Arc::new(AtomicUsize::new(0));
        let mut ctl = Control::new();
        if tty {
            let last_width = width.clone();
            ctl = ctl.on_progress(move |p| {
                let mut line = String::new();
                if p.total > 0 {
                    let pct = p.done.min(p.total).saturating_mul(100) / p.total;
                    line.push_str(&format!("{pct:>3}% "));
                }
                line.extend(p.current.chars().take(60));
                let len = line.chars().count();
                let prev = last_width.swap(len, Ordering::Relaxed);
                let pad = prev.saturating_sub(len);
                eprint!("\r{line}{}", " ".repeat(pad));
                let _ = std::io::stderr().flush();
            });
        }
        Self { ctl, tty, width }
    }

    /// 清掉已显示的进度行，免得后面的输出接在它后面。
    fn clear(&self) {
        if !self.tty {
            return;
        }
        let prev = self.width.swap(0, Ordering::Relaxed);
        if prev > 0 {
            eprint!("\r{}\r", " ".repeat(prev));
            let _ = std::io::stderr().flush();
        }
    }
}

impl Drop for ProgressLine {
    fn drop(&mut self) {
        self.clear();
    }
}
