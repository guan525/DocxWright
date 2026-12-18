use clap::{Parser, Subcommand, ValueEnum};
use dw_model::{Diagnostic, ProjectConfig, ResolvedStyles};
use dw_ooxml::{compile_to_docx_bytes, write_docx_atomic, WriteOutcome};
use dw_source::{load_project_config, load_project_document};
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[derive(Debug, Parser)]
#[command(
    name = "docxwright",
    version,
    about = "AI-first, Rust-powered native Word (.docx) authoring engine"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Initialize a new DocxWright project directory
    Init {
        /// Directory to initialize
        dir: PathBuf,
        /// Optional paper/document title
        #[arg(long, default_value = "Untitled Paper")]
        title: String,
    },
    /// Strictly validate docxwright.toml and all manuscript Markdown files
    Check {
        /// Project root directory
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        /// Output format (text or json)
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,
    },
    /// Validate and compile the project into a native .docx file
    Build {
        /// Project root directory
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        /// Optional override output path
        #[arg(short, long)]
        output: Option<PathBuf>,
        /// Output format (text or json)
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,
    },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum OutputFormat {
    Text,
    Json,
}

#[derive(Debug, Serialize)]
struct CheckReport {
    ok: bool,
    blocks: usize,
    diagnostics: Vec<Diagnostic>,
}

#[derive(Debug, Serialize)]
struct BuildReport {
    ok: bool,
    output: Option<String>,
    fallback_used: bool,
    blocks: usize,
    message: String,
    diagnostics: Vec<Diagnostic>,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match cli.command {
        Commands::Init { dir, title } => cmd_init(&dir, &title),
        Commands::Check { dir, format } => cmd_check(&dir, format),
        Commands::Build {
            dir,
            output,
            format,
        } => cmd_build(&dir, output.as_deref(), format),
    }
}

fn cmd_init(dir: &Path, title: &str) -> ExitCode {
    if let Err(err) = init_project(dir, title) {
        eprintln!("error: init failed: {err}");
        return ExitCode::FAILURE;
    }
    println!("Initialized DocxWright project at {}", dir.display());
    ExitCode::SUCCESS
}

fn init_project(dir: &Path, title: &str) -> std::io::Result<()> {
    fs::create_dir_all(dir.join("manuscript"))?;
    fs::create_dir_all(dir.join("assets"))?;
    fs::create_dir_all(dir.join("templates"))?;
    fs::create_dir_all(dir.join("output"))?;

    let config_path = dir.join("docxwright.toml");
    if !config_path.exists() {
        let cfg = ProjectConfig::sample(title);
        let toml_text =
            toml::to_string_pretty(&cfg).expect("ProjectConfig should serialize to TOML");
        fs::write(config_path, toml_text)?;
    }

    let sample_md = dir.join("manuscript").join("01-main.md");
    if !sample_md.exists() {
        let body = format!(
            "# {title} {{#sec:intro}}\n\n这是一个由 **DocxWright（文匠）** 初始化的示例底稿，支持 *斜体*、`行内代码` 与中英文混排字体分离。\n\n## 研究背景 {{#sec:background}}\n\n在这里继续撰写正文内容，或交给 AI Agent 通过 `docxwright check` 与 `docxwright build` 迭代。\n"
        );
        fs::write(sample_md, body)?;
    }
    Ok(())
}

fn cmd_check(dir: &Path, format: OutputFormat) -> ExitCode {
    let config = match load_project_config(dir) {
        Ok(c) => c,
        Err(diagnostics) => {
            print_check_report(
                format,
                &CheckReport {
                    ok: false,
                    blocks: 0,
                    diagnostics,
                },
            );
            return ExitCode::FAILURE;
        }
    };

    match load_project_document(dir, &config) {
        Ok(doc) => {
            print_check_report(
                format,
                &CheckReport {
                    ok: true,
                    blocks: doc.blocks.len(),
                    diagnostics: Vec::new(),
                },
            );
            ExitCode::SUCCESS
        }
        Err(diagnostics) => {
            print_check_report(
                format,
                &CheckReport {
                    ok: false,
                    blocks: 0,
                    diagnostics,
                },
            );
            ExitCode::FAILURE
        }
    }
}

fn cmd_build(dir: &Path, output_override: Option<&Path>, format: OutputFormat) -> ExitCode {
    let config = match load_project_config(dir) {
        Ok(c) => c,
        Err(diagnostics) => {
            print_build_report(
                format,
                &BuildReport {
                    ok: false,
                    output: None,
                    fallback_used: false,
                    blocks: 0,
                    message: "配置校验失败".to_string(),
                    diagnostics,
                },
            );
            return ExitCode::FAILURE;
        }
    };

    let doc = match load_project_document(dir, &config) {
        Ok(d) => d,
        Err(diagnostics) => {
            print_build_report(
                format,
                &BuildReport {
                    ok: false,
                    output: None,
                    fallback_used: false,
                    blocks: 0,
                    message: "底稿校验失败".to_string(),
                    diagnostics,
                },
            );
            return ExitCode::FAILURE;
        }
    };

    let styles = ResolvedStyles::defaults_with_fonts(&config.fonts);
    let bytes = match compile_to_docx_bytes(&doc, &styles, config.build.embed_anchors) {
        Ok(b) => b,
        Err(err) => {
            print_build_report(
                format,
                &BuildReport {
                    ok: false,
                    output: None,
                    fallback_used: false,
                    blocks: doc.blocks.len(),
                    message: format!("OOXML 编译失败: {err}"),
                    diagnostics: Vec::new(),
                },
            );
            return ExitCode::FAILURE;
        }
    };

    let target = output_override
        .map(PathBuf::from)
        .unwrap_or_else(|| dir.join(&config.build.output));

    match write_docx_atomic(&target, &bytes) {
        Ok(WriteOutcome::Written { path }) => {
            print_build_report(
                format,
                &BuildReport {
                    ok: true,
                    output: Some(path.display().to_string()),
                    fallback_used: false,
                    blocks: doc.blocks.len(),
                    message: format!("编译并校验成功: {}", path.display()),
                    diagnostics: Vec::new(),
                },
            );
            ExitCode::SUCCESS
        }
        Ok(WriteOutcome::WrittenPreviewFallback {
            target,
            written_path,
            reason,
        }) => {
            print_build_report(
                format,
                &BuildReport {
                    ok: true,
                    output: Some(written_path.display().to_string()),
                    fallback_used: true,
                    blocks: doc.blocks.len(),
                    message: format!(
                        "目标文件 {} 被占用（{reason}），已写入预览副本: {}",
                        target.display(),
                        written_path.display()
                    ),
                    diagnostics: Vec::new(),
                },
            );
            ExitCode::SUCCESS
        }
        Err(err) => {
            print_build_report(
                format,
                &BuildReport {
                    ok: false,
                    output: None,
                    fallback_used: false,
                    blocks: doc.blocks.len(),
                    message: format!("写入或校验 .docx 失败: {err}"),
                    diagnostics: Vec::new(),
                },
            );
            ExitCode::FAILURE
        }
    }
}

fn print_check_report(format: OutputFormat, report: &CheckReport) {
    match format {
        OutputFormat::Json => {
            println!(
                "{}",
                serde_json::to_string_pretty(report).expect("serialize CheckReport")
            );
        }
        OutputFormat::Text => {
            if report.ok {
                println!("OK: 校验通过（共 {} 个语义块）", report.blocks);
            } else {
                for diag in &report.diagnostics {
                    eprintln!("{diag}");
                }
            }
        }
    }
}

fn print_build_report(format: OutputFormat, report: &BuildReport) {
    match format {
        OutputFormat::Json => {
            println!(
                "{}",
                serde_json::to_string_pretty(report).expect("serialize BuildReport")
            );
        }
        OutputFormat::Text => {
            if report.ok {
                println!("OK: {}", report.message);
            } else {
                eprintln!("FAILED: {}", report.message);
                for diag in &report.diagnostics {
                    eprintln!("{diag}");
                }
            }
        }
    }
}
