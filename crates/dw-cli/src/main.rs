use clap::{Parser, Subcommand, ValueEnum};
use dw_model::{
    BibliographyFormat, BlindConfig, Block, BlockKind, Diagnostic, Document, InlineNode,
    PageFingerprint, PageRenderRequest, ProjectConfig, ResolvedStyles, RuleLayer, SemanticRole,
    SemanticTarget, SourceSpan, StyleChangePlan, TargetResolution, TemplatePackage, WordComOptions,
};
use dw_ooxml::{
    compile_to_docx_bytes_with_context, compile_track_changes_diff, extract_bibliography_keys,
    write_docx_atomic, CompileContext, TrackChangesOptions, WriteOutcome,
};
use dw_source::{
    check_document_lints_with_project_dir, collect_citation_keys, load_project_config,
    load_project_document, parse_cli_override, plan_style_change, resolve_style_target,
    resolve_styles, save_project_config, validate_and_canonicalize_plan, PAGE_PROPERTIES,
    ROLE_PROPERTIES,
};
use dw_sync::{
    apply_safe_patches_to_project, apply_safe_word_edits_preview, backfill_page_and_line_hints,
    build_baseline, draft_response_letter, format_patch_preview, load_baseline, save_baseline,
    sync_docx_against_source_with_threshold, ApplyPatchesOutcome, DEFAULT_MIN_CONFIDENCE_BP,
};
use dw_template::{
    check_required_slots, external_citation_diagnostics, extract_shell_docx, inspect_docx_file,
    load_template_package, sanitize_docx_with_report, save_template_package,
    synthetic_elsevier_nn_manifest, synthetic_ieee_tpami_manifest, DEFAULT_STRIP_METADATA_FIELDS,
};
use dw_winword::{
    check_fonts_available, collect_required_fonts, load_page_fingerprints, load_page_texts,
    refresh_fields_and_export_qa_detailed, refresh_fields_in_place, run_doctor,
    save_page_fingerprints, save_page_texts, sha256_hex, DoctorStatus,
};
use serde::Serialize;
use std::collections::BTreeMap;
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
    /// Display document outline and semantic block anchors
    Outline {
        /// Project root directory
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        /// Output format (text or json)
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,
    },
    /// Inspect or override semantic styles safely (with ambiguity guard and --dry-run)
    Style {
        #[command(subcommand)]
        action: StyleCommands,
    },
    /// Learn, generate, and inspect portable template packages
    Template {
        #[command(subcommand)]
        action: TemplateCommands,
    },
    /// Strictly validate docxwright.toml, style overrides, and all manuscript files
    Check {
        /// Project root directory
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        /// Treat warnings as errors
        #[arg(long)]
        strict: bool,
        /// Skip host font availability check (useful on headless/CI runners without CJK font packs)
        #[arg(long)]
        no_font_check: bool,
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
        /// Validate and preview effective build rules without writing any .docx file
        #[arg(long)]
        dry_run: bool,
        /// Ephemeral override applied only to this build (repeatable, KEY=VALUE)
        #[arg(long = "override")]
        overrides: Vec<String>,
        /// Build in blind-review mode (hide flagged slots and scrub document metadata)
        #[arg(long)]
        blind: bool,
        /// Refresh all native Word fields (TOC/SEQ/REF) via local Microsoft Word COM after writing
        #[arg(long)]
        refresh_fields: bool,
        /// Output format (text or json)
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,
    },
    /// Synchronize advisor/reviewer edits, comments, and revisions from a .docx back toward source
    Sync {
        /// Path to the edited .docx returned from Microsoft Word or WPS
        #[arg(long)]
        input: PathBuf,
        /// Project root directory
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        /// Minimum fuzzy alignment confidence in basis points (0..=10000)
        #[arg(long, default_value_t = DEFAULT_MIN_CONFIDENCE_BP)]
        min_confidence: u16,
        /// Atomically write back conflict-free Word-only edits into source Markdown (blocked on any conflict)
        #[arg(long)]
        apply: bool,
        /// Output format (text or json)
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,
    },
    /// Generate an on-demand Track Changes (<w:ins>/<w:del>) review .docx against baseline
    Diff {
        /// Emit native Word Track Changes markup (.docx)
        #[arg(long)]
        track_changes: bool,
        /// Project root directory
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        /// Optional base project directory to diff against instead of `.docxwright/baseline/`
        #[arg(long)]
        base_dir: Option<PathBuf>,
        /// Output path for the Track Changes review .docx
        #[arg(short, long, default_value = "output/diff_review.docx")]
        output: PathBuf,
        /// Author name recorded on Track Changes markup
        #[arg(long, default_value = "DocxWright")]
        author: String,
        /// Output format (text or json)
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,
    },
    /// Refresh fields via Word COM and run incremental PDF/PNG visual QA (ADR-009)
    Inspect {
        /// Render changed pages (and adjacent context pages) to PNG via WinRT Windows.Data.Pdf
        #[arg(long)]
        render_pages: bool,
        /// Force full re-render of every page
        #[arg(long)]
        all_pages: bool,
        /// Target DPI for PNG rendering
        #[arg(long, default_value_t = 150)]
        dpi: u32,
        /// Word COM timeout in seconds
        #[arg(long, default_value_t = 60)]
        timeout: u64,
        /// Optional input .docx path (defaults to config `build.output`)
        #[arg(long)]
        input: Option<PathBuf>,
        /// Output directory for exported PDF and PNG pages
        #[arg(long)]
        output_dir: Option<PathBuf>,
        /// Project root directory
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        /// Output format (text or json)
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,
    },
    /// Start the pure-Rust stdio JSON-RPC 2.0 MCP Server for AI Agents
    Mcp {
        /// Default project root directory served by MCP tools
        #[arg(long, default_value = ".")]
        dir: PathBuf,
    },
    /// Run read-only environment self-check (OS, Word COM version, WinRT PDF, academic fonts)
    Doctor {
        /// Skip spawning Microsoft Word COM probe (useful in headless CI)
        #[arg(long)]
        skip_word_com: bool,
        /// Output format (text or json)
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,
    },
}

#[derive(Debug, Subcommand)]
enum StyleCommands {
    /// Set a style override on an unambiguous semantic role, page, or node label/ID
    Set {
        /// Target role (e.g. heading.level3, body, caption.figure, page, #sec:intro)
        #[arg(long)]
        target: String,
        /// Property name (e.g. font.east_asia, size, color, alignment, columns)
        #[arg(long)]
        prop: String,
        /// New property value (e.g. SimHei, 12pt, 四号, #1F4E79, 2)
        #[arg(long)]
        value: String,
        /// Project root directory
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        /// Preview change and affected nodes without updating docxwright.toml
        #[arg(long)]
        dry_run: bool,
        /// Output format (text or json)
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,
    },
    /// List resolved styles and provenance layer for each property
    List {
        /// Project root directory
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        /// Optional filter (e.g. heading.level2, body, page)
        #[arg(long)]
        role: Option<String>,
        /// Output format (text or json)
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,
    },
    /// Remove previously saved override rules for a target
    Unset {
        /// Target role or node label/ID
        #[arg(long)]
        target: String,
        /// Optional specific property name to remove (removes all for target if omitted)
        #[arg(long)]
        prop: Option<String>,
        /// Project root directory
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        /// Preview removed keys without modifying docxwright.toml
        #[arg(long)]
        dry_run: bool,
        /// Output format (text or json)
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,
    },
}

#[derive(Debug, Subcommand)]
enum TemplateCommands {
    /// Inspect an existing .docx template and emit a draft template package
    Learn {
        /// Path to the reference .docx template file
        #[arg(long)]
        input: PathBuf,
        /// Slug for the generated template package directory
        #[arg(long)]
        slug: String,
        /// Parent directory where `<slug>/` will be created
        #[arg(long, default_value = "templates")]
        output_dir: PathBuf,
        /// Also extract `shell.docx` inside the template package
        #[arg(long)]
        extract_shell: bool,
        /// Output format (text or json)
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,
    },
    /// Materialize a synthetic built-in journal preset (non-copyrighted equivalent rules)
    Preset {
        /// Preset name (`ieee-tpami` or `elsevier-nn`)
        #[arg(long)]
        name: String,
        /// Slug for the generated template package directory
        #[arg(long)]
        slug: String,
        /// Parent directory where `<slug>/` will be created
        #[arg(long, default_value = "templates")]
        output_dir: PathBuf,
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
    strict: bool,
    blocks: usize,
    errors: usize,
    warnings: usize,
    diagnostics: Vec<Diagnostic>,
}

#[derive(Debug, Serialize)]
struct BuildReport {
    ok: bool,
    dry_run: bool,
    output: Option<String>,
    fallback_used: bool,
    blocks: usize,
    page_summary: String,
    applied_cli_overrides: Vec<String>,
    message: String,
    diagnostics: Vec<Diagnostic>,
}

#[derive(Debug, Serialize)]
struct OutlineItem {
    id: String,
    para_id: String,
    role: String,
    kind: String,
    label: Option<String>,
    file: String,
    line: usize,
    depth: usize,
    preview: String,
}

#[derive(Debug, Serialize)]
struct OutlineReport {
    ok: bool,
    blocks: usize,
    items: Vec<OutlineItem>,
    diagnostics: Vec<Diagnostic>,
}

#[derive(Debug, Serialize)]
struct StyleSetReport {
    ok: bool,
    dry_run: bool,
    plan: Option<StyleChangePlan>,
    resolution: Option<TargetResolution>,
    message: String,
    diagnostics: Vec<Diagnostic>,
}

#[derive(Debug, Serialize)]
struct StylePropertyEntry {
    property: String,
    value: String,
    source: RuleLayer,
}

#[derive(Debug, Serialize)]
struct StyleListReport {
    ok: bool,
    page: Vec<StylePropertyEntry>,
    roles: BTreeMap<String, Vec<StylePropertyEntry>>,
    node_overrides: BTreeMap<String, Vec<String>>,
    diagnostics: Vec<Diagnostic>,
}

#[derive(Debug, Serialize)]
struct StyleUnsetReport {
    ok: bool,
    dry_run: bool,
    removed_keys: Vec<String>,
    resolution: Option<TargetResolution>,
    message: String,
    diagnostics: Vec<Diagnostic>,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match cli.command {
        Commands::Init { dir, title } => cmd_init(&dir, &title),
        Commands::Outline { dir, format } => cmd_outline(&dir, format),
        Commands::Style { action } => match action {
            StyleCommands::Set {
                target,
                prop,
                value,
                dir,
                dry_run,
                format,
            } => cmd_style_set(&dir, &target, &prop, &value, dry_run, format),
            StyleCommands::List { dir, role, format } => {
                cmd_style_list(&dir, role.as_deref(), format)
            }
            StyleCommands::Unset {
                target,
                prop,
                dir,
                dry_run,
                format,
            } => cmd_style_unset(&dir, &target, prop.as_deref(), dry_run, format),
        },
        Commands::Template { action } => match action {
            TemplateCommands::Learn {
                input,
                slug,
                output_dir,
                extract_shell,
                format,
            } => cmd_template_learn(&input, &slug, &output_dir, extract_shell, format),
            TemplateCommands::Preset {
                name,
                slug,
                output_dir,
                format,
            } => cmd_template_preset(&name, &slug, &output_dir, format),
        },
        Commands::Check {
            dir,
            strict,
            no_font_check,
            format,
        } => cmd_check(&dir, strict, no_font_check, format),
        Commands::Build {
            dir,
            output,
            dry_run,
            overrides,
            blind,
            refresh_fields,
            format,
        } => cmd_build(
            &dir,
            output.as_deref(),
            dry_run,
            &overrides,
            blind,
            refresh_fields,
            format,
        ),
        Commands::Sync {
            input,
            dir,
            min_confidence,
            apply,
            format,
        } => cmd_sync(&dir, &input, min_confidence, apply, format),
        Commands::Diff {
            track_changes,
            dir,
            base_dir,
            output,
            author,
            format,
        } => cmd_diff(
            &dir,
            base_dir.as_deref(),
            &output,
            &author,
            track_changes,
            format,
        ),
        Commands::Inspect {
            render_pages,
            all_pages,
            dpi,
            timeout,
            input,
            output_dir,
            dir,
            format,
        } => cmd_inspect(
            &dir,
            input.as_deref(),
            output_dir.as_deref(),
            render_pages,
            all_pages,
            dpi,
            timeout,
            format,
        ),
        Commands::Mcp { dir } => match dw_mcp::run_stdio_server(&dir) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("error: MCP server failed: {err}");
                ExitCode::FAILURE
            }
        },
        Commands::Doctor {
            skip_word_com,
            format,
        } => cmd_doctor(!skip_word_com, format),
    }
}

fn cmd_doctor(check_word_com: bool, format: OutputFormat) -> ExitCode {
    let report = run_doctor(check_word_com);
    match format {
        OutputFormat::Json => print_json(&report),
        OutputFormat::Text => {
            let tag = |s: DoctorStatus| match s {
                DoctorStatus::Ok => "[OK]",
                DoctorStatus::Warn => "[WARN]",
                DoctorStatus::Missing => "[MISSING]",
                DoctorStatus::Unsupported => "[N/A]",
                DoctorStatus::Skipped => "[SKIP]",
            };
            println!("DocxWright Doctor ({}/{})", report.os, report.arch);
            for item in [&report.word_com, &report.winrt_pdf, &report.font_summary] {
                println!("  {} {}: {}", tag(item.status), item.name, item.detail);
                if let Some(ref hint) = item.suggestion {
                    if item.status != DoctorStatus::Ok {
                        println!("       建议: {hint}");
                    }
                }
            }
            for f in &report.fonts {
                let mark = if f.installed { "OK" } else { "MISSING" };
                println!("       - [{mark}] {}", f.font);
            }
            println!("{}", report.summary);
        }
    }
    ExitCode::SUCCESS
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
            "# {title} {{#sec:intro}}\n\n::: abstract {{lang=zh}}\n这是由 DocxWright（文匠）初始化的摘要示例，支持独立语义角色样式控制与无模板整洁排版。\n:::\n\n这是一个包含 *斜体*、**加粗**、`行内代码` 与中英文混排字体分离的示例段落。\n\n## 研究背景 {{#sec:background}}\n\n在这里继续撰写正文内容，或通过 `docxwright outline`、`docxwright style set` 与 `docxwright build` 精准迭代。\n"
        );
        fs::write(sample_md, body)?;
    }
    Ok(())
}

fn read_config_raw(dir: &Path) -> Option<String> {
    fs::read_to_string(dir.join("docxwright.toml"))
        .ok()
        .map(|s| dw_model::strip_utf8_bom(&s).to_string())
}

fn config_display_path(dir: &Path) -> String {
    dir.join("docxwright.toml").display().to_string()
}

fn load_bibliography_raw(
    dir: &Path,
    config: &ProjectConfig,
) -> Result<Option<(String, BibliographyFormat, String)>, Box<Diagnostic>> {
    let Some(ref rel) = config.project.bibliography else {
        return Ok(None);
    };
    let rel_trimmed = rel.trim();
    if rel_trimmed.is_empty() {
        return Ok(None);
    }
    let cfg_path = config_display_path(dir);
    let span = SourceSpan::new(&cfg_path, 1, 1);
    let path_obj = Path::new(rel_trimmed);
    if path_obj.is_absolute()
        || path_obj
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(Box::new(Diagnostic::error(
            "E0007",
            &span,
            rel_trimmed,
            format!("文献库路径存在不安全越界 `{rel_trimmed}`"),
            "请在 docxwright.toml 中使用项目目录内的相对路径（如 `references.bib`）。",
        )));
    }
    let full = dir.join(path_obj);
    let base_canon = fs::canonicalize(dir).map_err(|err| {
        Box::new(Diagnostic::error(
            "E0007",
            &span,
            rel_trimmed,
            format!("无法规范化项目目录路径: {err}"),
            "请检查项目目录访问权限。",
        ))
    })?;
    let full_canon = fs::canonicalize(&full).map_err(|err| {
        Box::new(Diagnostic::error(
            "E0007",
            &span,
            rel_trimmed,
            format!("无法读取文献库文件 `{rel_trimmed}`: {err}"),
            "请确认路径存在且为 UTF-8 编码，或暂移除 `project.bibliography`。",
        ))
    })?;
    if !full_canon.starts_with(&base_canon) {
        return Err(Box::new(Diagnostic::error(
            "E0007",
            &span,
            rel_trimmed,
            format!("文献库路径经符号链接解析后越出项目目录 `{rel_trimmed}`"),
            "请将文献库文件保存在项目根目录以内。",
        )));
    }
    let raw = fs::read_to_string(&full_canon).map_err(|err| {
        Box::new(Diagnostic::error(
            "E0007",
            &span,
            rel_trimmed,
            format!("无法读取文献库文件 `{rel_trimmed}`: {err}"),
            "请确认路径存在且为 UTF-8 编码，或暂移除 `project.bibliography`。",
        ))
    })?;
    let raw = dw_model::strip_utf8_bom(&raw).to_string();
    let format = match full
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("bib") | Some("bibtex") => BibliographyFormat::BibTex,
        Some("yaml") | Some("yml") => BibliographyFormat::HayagrivaYaml,
        Some("json") | Some("csljson") => BibliographyFormat::CslJson,
        _ => BibliographyFormat::BibTex,
    };
    Ok(Some((raw, format, rel_trimmed.to_string())))
}

fn check_bibliography_crossrefs(
    dir: &Path,
    config: &ProjectConfig,
    doc: &dw_model::Document,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<(String, BibliographyFormat)> {
    let loaded = match load_bibliography_raw(dir, config) {
        Ok(Some(v)) => v,
        Ok(None) => return None,
        Err(diag) => {
            diagnostics.push(*diag);
            return None;
        }
    };
    let (raw, format, rel_name) = loaded;
    let bib_keys = match extract_bibliography_keys(&raw, format) {
        Ok(keys) => keys,
        Err(err) => {
            diagnostics.push(Diagnostic::error(
                "E0007",
                &SourceSpan::new(&rel_name, 1, 1),
                "",
                format!("文献库解析失败: {err}"),
                "请检查 BibTeX / YAML / CSL-JSON 语法完整性。",
            ));
            return None;
        }
    };
    let cited_keys = collect_citation_keys(doc);
    for key in &cited_keys {
        if !bib_keys.contains(key) {
            diagnostics.push(Diagnostic::error(
                "E3052",
                &SourceSpan::new(&rel_name, 1, 1),
                format!("@{key}"),
                format!("正文引用了文献 `@{key}`，但文献库 `{rel_name}` 中未定义"),
                "请在文献库中补齐该条目，或修正正文引用键名。",
            ));
        }
    }
    for key in &bib_keys {
        if !cited_keys.contains(key) {
            diagnostics.push(Diagnostic::warning(
                "W3142",
                &SourceSpan::new(&rel_name, 1, 1),
                key,
                format!("文献库条目 `{key}` 未在正文中被引用（孤立文献）"),
                "如不需要可在投稿前清理，或在正文中补充 `[@key]` 引用。",
            ));
        }
    }
    Some((raw, format))
}

#[derive(Debug, Serialize)]
struct TemplateCommandReport {
    ok: bool,
    package_dir: Option<String>,
    manifest_path: Option<String>,
    external_citation_count: usize,
    message: String,
    diagnostics: Vec<Diagnostic>,
}

fn load_optional_template(
    dir: &Path,
    config: &ProjectConfig,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<TemplatePackage> {
    let rel = config.project.template.as_deref()?.trim();
    if rel.is_empty() {
        return None;
    }
    let cfg_path = config_display_path(dir);
    let span = SourceSpan::new(&cfg_path, 1, 1);
    let path_obj = Path::new(rel);
    if path_obj.is_absolute()
        || path_obj
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        diagnostics.push(Diagnostic::error(
            "E4001",
            &span,
            rel,
            format!("模板包路径存在不安全越界 `{rel}`"),
            "请在 docxwright.toml 中使用项目目录内的相对路径（如 `templates/ieee-tpami`）。",
        ));
        return None;
    }
    let base_canon = match fs::canonicalize(dir) {
        Ok(b) => b,
        Err(err) => {
            diagnostics.push(Diagnostic::error(
                "E4001",
                &span,
                rel,
                format!("无法规范化项目目录: {err}"),
                "请检查项目目录访问权限。",
            ));
            return None;
        }
    };
    let tpl_dir = dir.join(path_obj);
    let tpl_canon = match fs::canonicalize(&tpl_dir) {
        Ok(c) => c,
        Err(err) => {
            diagnostics.push(Diagnostic::error(
                "E4001",
                &span,
                rel,
                format!("找不到模板包目录 `{rel}`: {err}"),
                "请确认模板包存在并包含 `template.toml`。",
            ));
            return None;
        }
    };
    if !tpl_canon.starts_with(&base_canon) {
        diagnostics.push(Diagnostic::error(
            "E4001",
            &span,
            rel,
            format!("模板包路径经符号链接解析后越出项目目录 `{rel}`"),
            "请将模板包放在项目目录以内。",
        ));
        return None;
    }
    match load_template_package(&tpl_canon) {
        Ok(pkg) => {
            diagnostics.extend(external_citation_diagnostics(&pkg.external_citation_fields));
            Some(pkg)
        }
        Err(err) => {
            diagnostics.push(Diagnostic::error(
                "E4002",
                &span,
                rel,
                format!("加载模板包失败: {err}"),
                "请检查 `template.toml` 语法与结构。",
            ));
            None
        }
    }
}

fn cmd_template_learn(
    input: &Path,
    slug: &str,
    output_dir: &Path,
    extract_shell: bool,
    format: OutputFormat,
) -> ExitCode {
    if slug.trim().is_empty()
        || !slug
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
    {
        let rep = TemplateCommandReport {
            ok: false,
            package_dir: None,
            manifest_path: None,
            external_citation_count: 0,
            message: format!("非法的模板 slug `{slug}`（仅允许 ASCII 字母/数字/-/_）"),
            diagnostics: Vec::new(),
        };
        print_template_report(format, &rep);
        return ExitCode::FAILURE;
    }

    let inspection = match inspect_docx_file(input) {
        Ok(r) => r,
        Err(err) => {
            let rep = TemplateCommandReport {
                ok: false,
                package_dir: None,
                manifest_path: None,
                external_citation_count: 0,
                message: format!("解剖模板 .docx 失败: {err}"),
                diagnostics: Vec::new(),
            };
            print_template_report(format, &rep);
            return ExitCode::FAILURE;
        }
    };

    let mut manifest = inspection.draft_manifest;
    manifest.meta.slug = slug.to_string();
    let diagnostics = external_citation_diagnostics(&inspection.detected_external_citations);

    let shell_bytes = if extract_shell {
        match fs::read(input)
            .ok()
            .and_then(|b| extract_shell_docx(&b).ok())
        {
            Some(res) => Some(res.bytes),
            None => {
                let rep = TemplateCommandReport {
                    ok: false,
                    package_dir: None,
                    manifest_path: None,
                    external_citation_count: inspection.detected_external_citations.len(),
                    message: "提取 shell.docx 失败".to_string(),
                    diagnostics,
                };
                print_template_report(format, &rep);
                return ExitCode::FAILURE;
            }
        }
    } else {
        None
    };

    let checklist = format!(
        "# {} 模板核对清单\n\n- 来源：{}\n- 请人工核对题注位置（图/表）、参考文献格式（如 IEEE / GB/T 7714）及必选结构槽位。\n- 检出第三方文献域数量：{}\n",
        manifest.meta.name,
        input.display(),
        inspection.detected_external_citations.len()
    );

    let pkg_dir = output_dir.join(slug);
    match save_template_package(
        &pkg_dir,
        &manifest,
        shell_bytes.as_deref(),
        Some(&checklist),
    ) {
        Ok(manifest_path) => {
            let rep = TemplateCommandReport {
                ok: true,
                package_dir: Some(pkg_dir.display().to_string()),
                manifest_path: Some(manifest_path.display().to_string()),
                external_citation_count: inspection.detected_external_citations.len(),
                message: format!(
                    "已从 {} 生成草稿模板包: {}（检出 {} 处第三方文献域）",
                    input.display(),
                    pkg_dir.display(),
                    inspection.detected_external_citations.len()
                ),
                diagnostics,
            };
            print_template_report(format, &rep);
            ExitCode::SUCCESS
        }
        Err(err) => {
            let rep = TemplateCommandReport {
                ok: false,
                package_dir: None,
                manifest_path: None,
                external_citation_count: inspection.detected_external_citations.len(),
                message: format!("保存模板包失败: {err}"),
                diagnostics,
            };
            print_template_report(format, &rep);
            ExitCode::FAILURE
        }
    }
}

fn cmd_template_preset(
    name: &str,
    slug: &str,
    output_dir: &Path,
    format: OutputFormat,
) -> ExitCode {
    let mut manifest = match name.trim().to_ascii_lowercase().as_str() {
        "ieee-tpami" | "tpami" => synthetic_ieee_tpami_manifest(),
        "elsevier-nn" | "neural-networks" | "nn" => synthetic_elsevier_nn_manifest(),
        other => {
            print_template_report(
                format,
                &TemplateCommandReport {
                    ok: false,
                    package_dir: None,
                    manifest_path: None,
                    external_citation_count: 0,
                    message: format!("未知的合成预设 `{other}`（支持 ieee-tpami / elsevier-nn）"),
                    diagnostics: Vec::new(),
                },
            );
            return ExitCode::FAILURE;
        }
    };
    manifest.meta.slug = slug.to_string();
    let pkg_dir = output_dir.join(slug);
    let checklist = format!(
        "# {}（合成等价预设）\n\n仅含非版权保护的等价排版规则，供开发测试与投稿前规则核对使用。\n",
        manifest.meta.name
    );
    match save_template_package(&pkg_dir, &manifest, None, Some(&checklist)) {
        Ok(manifest_path) => {
            print_template_report(
                format,
                &TemplateCommandReport {
                    ok: true,
                    package_dir: Some(pkg_dir.display().to_string()),
                    manifest_path: Some(manifest_path.display().to_string()),
                    external_citation_count: 0,
                    message: format!("已生成合成模板包: {}", pkg_dir.display()),
                    diagnostics: Vec::new(),
                },
            );
            ExitCode::SUCCESS
        }
        Err(err) => {
            print_template_report(
                format,
                &TemplateCommandReport {
                    ok: false,
                    package_dir: None,
                    manifest_path: None,
                    external_citation_count: 0,
                    message: format!("保存预设模板包失败: {err}"),
                    diagnostics: Vec::new(),
                },
            );
            ExitCode::FAILURE
        }
    }
}

fn print_template_report(format: OutputFormat, report: &TemplateCommandReport) {
    match format {
        OutputFormat::Json => print_json(report),
        OutputFormat::Text => {
            for diag in &report.diagnostics {
                eprintln!("{diag}");
            }
            if report.ok {
                println!("OK: {}", report.message);
            } else {
                eprintln!("FAILED: {}", report.message);
            }
        }
    }
}

fn cmd_outline(dir: &Path, format: OutputFormat) -> ExitCode {
    let config = match load_project_config(dir) {
        Ok(c) => c,
        Err(diagnostics) => {
            print_outline_report(
                format,
                &OutlineReport {
                    ok: false,
                    blocks: 0,
                    items: Vec::new(),
                    diagnostics,
                },
            );
            return ExitCode::FAILURE;
        }
    };

    let doc = match load_project_document(dir, &config) {
        Ok(d) => d,
        Err(diagnostics) => {
            print_outline_report(
                format,
                &OutlineReport {
                    ok: false,
                    blocks: 0,
                    items: Vec::new(),
                    diagnostics,
                },
            );
            return ExitCode::FAILURE;
        }
    };

    let mut items = Vec::new();
    collect_outline_items(&doc.blocks, 0, &mut items);
    print_outline_report(
        format,
        &OutlineReport {
            ok: true,
            blocks: items.len(),
            items,
            diagnostics: Vec::new(),
        },
    );
    ExitCode::SUCCESS
}

fn collect_outline_items(blocks: &[Block], depth: usize, out: &mut Vec<OutlineItem>) {
    for block in blocks {
        let (kind, preview) = match &block.kind {
            BlockKind::Heading { level } => (
                format!("heading.{level}"),
                truncate(&block.plain_text(), 48),
            ),
            BlockKind::Slot {
                slot_kind,
                lang,
                blind_hide,
                ..
            } => {
                let mut meta = slot_kind.as_str().to_string();
                if let Some(l) = lang {
                    meta.push_str(&format!(" lang={l}"));
                }
                if *blind_hide {
                    meta.push_str(" blind-hide");
                }
                ("slot".to_string(), format!("::: {meta}"))
            }
            BlockKind::BlockQuote => ("quote".to_string(), truncate(&block.plain_text(), 48)),
            BlockKind::ListItem { ordered, .. } => (
                if *ordered {
                    "list.ordered"
                } else {
                    "list.unordered"
                }
                .to_string(),
                truncate(&block.plain_text(), 48),
            ),
            BlockKind::Paragraph => ("paragraph".to_string(), truncate(&block.plain_text(), 48)),
            _ => ("other".to_string(), truncate(&block.plain_text(), 48)),
        };

        out.push(OutlineItem {
            id: block.id.clone(),
            para_id: block.para_id.clone(),
            role: block.role.key().to_string(),
            kind,
            label: block.label.clone(),
            file: block.span.file.clone(),
            line: block.span.line,
            depth,
            preview,
        });

        if let BlockKind::Slot { children, .. } = &block.kind {
            collect_outline_items(children, depth + 1, out);
        }
    }
}

fn cmd_style_set(
    dir: &Path,
    target: &str,
    prop: &str,
    value: &str,
    dry_run: bool,
    format: OutputFormat,
) -> ExitCode {
    let mut config = match load_project_config(dir) {
        Ok(c) => c,
        Err(diagnostics) => {
            print_style_set_report(
                format,
                &StyleSetReport {
                    ok: false,
                    dry_run,
                    plan: None,
                    resolution: None,
                    message: "读取项目配置失败".to_string(),
                    diagnostics,
                },
            );
            return ExitCode::FAILURE;
        }
    };
    let doc = match load_project_document(dir, &config) {
        Ok(d) => d,
        Err(diagnostics) => {
            print_style_set_report(
                format,
                &StyleSetReport {
                    ok: false,
                    dry_run,
                    plan: None,
                    resolution: None,
                    message: "底稿解析失败".to_string(),
                    diagnostics,
                },
            );
            return ExitCode::FAILURE;
        }
    };

    let raw_cfg = read_config_raw(dir);
    let cfg_path = config_display_path(dir);
    let (resolved, _) = resolve_styles(
        &config,
        &cfg_path,
        raw_cfg.as_deref(),
        None,
        &[],
        Some(&doc),
    );

    let mut plan = match plan_style_change(&doc, &resolved, target, prop, value, dry_run) {
        Ok(p) => p,
        Err(resolution) => {
            let msg = match &resolution {
                TargetResolution::Ambiguous { message, .. } => message.clone(),
                TargetResolution::NotFound { message, .. } => message.clone(),
                TargetResolution::Resolved(_) => "未知错误".to_string(),
            };
            print_style_set_report(
                format,
                &StyleSetReport {
                    ok: false,
                    dry_run,
                    plan: None,
                    resolution: Some(resolution),
                    message: msg,
                    diagnostics: Vec::new(),
                },
            );
            return ExitCode::FAILURE;
        }
    };

    let (override_key, canonical_value) = match validate_and_canonicalize_plan(&plan) {
        Ok(pair) => pair,
        Err(diagnostics) => {
            print_style_set_report(
                format,
                &StyleSetReport {
                    ok: false,
                    dry_run,
                    plan: None,
                    resolution: None,
                    message: "属性名或属性值校验失败".to_string(),
                    diagnostics,
                },
            );
            return ExitCode::FAILURE;
        }
    };
    plan.new_value = canonical_value.clone();

    if dry_run {
        let msg = format!(
            "[dry-run] 拟更新 `{override_key}`: {} -> {canonical_value}（影响 {} 处节点，未写入 docxwright.toml）",
            plan.old_value.as_deref().unwrap_or("<none>"),
            plan.affected_nodes.len()
        );
        print_style_set_report(
            format,
            &StyleSetReport {
                ok: true,
                dry_run: true,
                plan: Some(plan),
                resolution: None,
                message: msg,
                diagnostics: Vec::new(),
            },
        );
        return ExitCode::SUCCESS;
    }

    config
        .overrides
        .insert(override_key.clone(), canonical_value.clone());
    if let Err(diag) = save_project_config(dir, &config) {
        print_style_set_report(
            format,
            &StyleSetReport {
                ok: false,
                dry_run: false,
                plan: None,
                resolution: None,
                message: "写入 docxwright.toml 失败".to_string(),
                diagnostics: vec![*diag],
            },
        );
        return ExitCode::FAILURE;
    }

    let msg = format!(
        "已更新 `{override_key}`: {} -> {canonical_value}（影响 {} 处节点）",
        plan.old_value.as_deref().unwrap_or("<none>"),
        plan.affected_nodes.len()
    );
    print_style_set_report(
        format,
        &StyleSetReport {
            ok: true,
            dry_run: false,
            plan: Some(plan),
            resolution: None,
            message: msg,
            diagnostics: Vec::new(),
        },
    );
    ExitCode::SUCCESS
}

fn cmd_style_list(dir: &Path, role_filter: Option<&str>, format: OutputFormat) -> ExitCode {
    let config = match load_project_config(dir) {
        Ok(c) => c,
        Err(diagnostics) => {
            print_style_list_report(
                format,
                &StyleListReport {
                    ok: false,
                    page: Vec::new(),
                    roles: BTreeMap::new(),
                    node_overrides: BTreeMap::new(),
                    diagnostics,
                },
            );
            return ExitCode::FAILURE;
        }
    };
    let doc = load_project_document(dir, &config).ok();
    let raw_cfg = read_config_raw(dir);
    let cfg_path = config_display_path(dir);
    let (resolved, diagnostics) = resolve_styles(
        &config,
        &cfg_path,
        raw_cfg.as_deref(),
        None,
        &[],
        doc.as_ref(),
    );

    let show_page = role_filter.is_none_or(|f| f.eq_ignore_ascii_case("page"));
    let page = if show_page {
        build_page_entries(&resolved)
    } else {
        Vec::new()
    };

    let mut roles_out = BTreeMap::new();
    for &role in SemanticRole::all_style_roles() {
        if let Some(f) = role_filter {
            if f.eq_ignore_ascii_case("page") {
                continue;
            }
            if f.eq_ignore_ascii_case("caption") {
                if !matches!(
                    role,
                    SemanticRole::CaptionFigure | SemanticRole::CaptionTable
                ) {
                    continue;
                }
            } else if role.key() != f.trim().to_ascii_lowercase() {
                continue;
            }
        }
        roles_out.insert(role.key().to_string(), build_role_entries(&resolved, role));
    }

    let mut node_overrides: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (k, v) in &config.overrides {
        if let Some(rest) = k.strip_prefix("node.") {
            let entry = format!("{k} = {v}");
            let node_key = rest.split('.').next().unwrap_or(rest).to_string();
            node_overrides.entry(node_key).or_default().push(entry);
        }
    }

    let has_errors = diagnostics.iter().any(Diagnostic::is_error);
    print_style_list_report(
        format,
        &StyleListReport {
            ok: !has_errors,
            page,
            roles: roles_out,
            node_overrides,
            diagnostics,
        },
    );
    if has_errors {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn cmd_style_unset(
    dir: &Path,
    target: &str,
    prop: Option<&str>,
    dry_run: bool,
    format: OutputFormat,
) -> ExitCode {
    let mut config = match load_project_config(dir) {
        Ok(c) => c,
        Err(diagnostics) => {
            print_style_unset_report(
                format,
                &StyleUnsetReport {
                    ok: false,
                    dry_run,
                    removed_keys: Vec::new(),
                    resolution: None,
                    message: "读取项目配置失败".to_string(),
                    diagnostics,
                },
            );
            return ExitCode::FAILURE;
        }
    };
    let doc = match load_project_document(dir, &config) {
        Ok(d) => d,
        Err(diagnostics) => {
            print_style_unset_report(
                format,
                &StyleUnsetReport {
                    ok: false,
                    dry_run,
                    removed_keys: Vec::new(),
                    resolution: None,
                    message: "底稿解析失败".to_string(),
                    diagnostics,
                },
            );
            return ExitCode::FAILURE;
        }
    };

    let resolution = resolve_style_target(target, &doc);
    let prefix = match resolution {
        TargetResolution::Resolved(SemanticTarget::Role(r)) => r.key().to_string(),
        TargetResolution::Resolved(SemanticTarget::RoleGroup(_)) => "caption".to_string(),
        TargetResolution::Resolved(SemanticTarget::Page) => "page".to_string(),
        TargetResolution::Resolved(SemanticTarget::NodeLabel(l)) => format!("node.{l}"),
        TargetResolution::Resolved(SemanticTarget::NodeId(id)) => format!("node.{id}"),
        other => {
            let msg = match &other {
                TargetResolution::Ambiguous { message, .. } => message.clone(),
                TargetResolution::NotFound { message, .. } => message.clone(),
                TargetResolution::Resolved(_) => "未知错误".to_string(),
            };
            print_style_unset_report(
                format,
                &StyleUnsetReport {
                    ok: false,
                    dry_run,
                    removed_keys: Vec::new(),
                    resolution: Some(other),
                    message: msg,
                    diagnostics: Vec::new(),
                },
            );
            return ExitCode::FAILURE;
        }
    };

    let to_remove: Vec<String> = match prop {
        Some(p) => {
            let exact = format!("{prefix}.{p}");
            if config.overrides.contains_key(&exact) {
                vec![exact]
            } else {
                Vec::new()
            }
        }
        None => {
            let pfx = format!("{prefix}.");
            config
                .overrides
                .keys()
                .filter(|k| k.starts_with(&pfx))
                .cloned()
                .collect()
        }
    };

    if !dry_run && !to_remove.is_empty() {
        for key in &to_remove {
            config.overrides.remove(key);
        }
        if let Err(diag) = save_project_config(dir, &config) {
            print_style_unset_report(
                format,
                &StyleUnsetReport {
                    ok: false,
                    dry_run: false,
                    removed_keys: Vec::new(),
                    resolution: None,
                    message: "写入 docxwright.toml 失败".to_string(),
                    diagnostics: vec![*diag],
                },
            );
            return ExitCode::FAILURE;
        }
    }

    let msg = if to_remove.is_empty() {
        format!("未找到 `{prefix}` 对应的覆盖规则")
    } else if dry_run {
        format!(
            "[dry-run] 拟移除 {} 条覆盖规则（未写入 docxwright.toml）",
            to_remove.len()
        )
    } else {
        format!("已移除 {} 条覆盖规则并恢复默认", to_remove.len())
    };
    print_style_unset_report(
        format,
        &StyleUnsetReport {
            ok: true,
            dry_run,
            removed_keys: to_remove,
            resolution: None,
            message: msg,
            diagnostics: Vec::new(),
        },
    );
    ExitCode::SUCCESS
}

fn cmd_check(dir: &Path, strict_flag: bool, no_font_check: bool, format: OutputFormat) -> ExitCode {
    let config = match load_project_config(dir) {
        Ok(c) => c,
        Err(diagnostics) => {
            let errors = diagnostics.iter().filter(|d| d.is_error()).count();
            print_check_report(
                format,
                &CheckReport {
                    ok: false,
                    strict: strict_flag,
                    blocks: 0,
                    errors,
                    warnings: 0,
                    diagnostics,
                },
            );
            return ExitCode::FAILURE;
        }
    };

    let strict = strict_flag || config.build.strict_check;
    let doc = match load_project_document(dir, &config) {
        Ok(d) => d,
        Err(diagnostics) => {
            let errors = diagnostics.iter().filter(|d| d.is_error()).count();
            let warnings = diagnostics.iter().filter(|d| d.is_warning()).count();
            print_check_report(
                format,
                &CheckReport {
                    ok: false,
                    strict,
                    blocks: 0,
                    errors,
                    warnings,
                    diagnostics,
                },
            );
            return ExitCode::FAILURE;
        }
    };

    let raw_cfg = read_config_raw(dir);
    let cfg_path = config_display_path(dir);
    let mut tpl_diags = Vec::new();
    let tpl_pkg = load_optional_template(dir, &config, &mut tpl_diags);
    let (styles, mut diagnostics) = resolve_styles(
        &config,
        &cfg_path,
        raw_cfg.as_deref(),
        tpl_pkg.as_ref().map(|p| &p.manifest),
        &[],
        Some(&doc),
    );
    diagnostics.extend(tpl_diags);
    if let Some(ref pkg) = tpl_pkg {
        diagnostics.extend(check_required_slots(&doc, &pkg.manifest.required_slots));
    }
    diagnostics.extend(check_document_lints_with_project_dir(&doc, Some(dir)));
    let _ = check_bibliography_crossrefs(dir, &config, &doc, &mut diagnostics);
    if config.build.check_fonts && !no_font_check {
        let required_fonts = collect_required_fonts(&styles);
        diagnostics.extend(check_fonts_available(&required_fonts, &cfg_path));
    }

    let errors = diagnostics.iter().filter(|d| d.is_error()).count();
    let warnings = diagnostics.iter().filter(|d| d.is_warning()).count();
    let ok = errors == 0 && (!strict || warnings == 0);

    print_check_report(
        format,
        &CheckReport {
            ok,
            strict,
            blocks: doc.iter_all_blocks().len(),
            errors,
            warnings,
            diagnostics,
        },
    );
    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn cmd_build(
    dir: &Path,
    output_override: Option<&Path>,
    dry_run: bool,
    raw_cli_overrides: &[String],
    blind_flag: bool,
    refresh_fields_flag: bool,
    format: OutputFormat,
) -> ExitCode {
    let config = match load_project_config(dir) {
        Ok(c) => c,
        Err(diagnostics) => {
            print_build_report(
                format,
                &BuildReport {
                    ok: false,
                    dry_run,
                    output: None,
                    fallback_used: false,
                    blocks: 0,
                    page_summary: String::new(),
                    applied_cli_overrides: Vec::new(),
                    message: "配置校验失败".to_string(),
                    diagnostics,
                },
            );
            return ExitCode::FAILURE;
        }
    };

    let mut cli_overrides = Vec::new();
    let mut cli_diags = Vec::new();
    for raw in raw_cli_overrides {
        match parse_cli_override(raw) {
            Ok(pair) => cli_overrides.push(pair),
            Err(d) => cli_diags.push(*d),
        }
    }
    if !cli_diags.is_empty() {
        print_build_report(
            format,
            &BuildReport {
                ok: false,
                dry_run,
                output: None,
                fallback_used: false,
                blocks: 0,
                page_summary: String::new(),
                applied_cli_overrides: raw_cli_overrides.to_vec(),
                message: "临时覆盖参数校验失败".to_string(),
                diagnostics: cli_diags,
            },
        );
        return ExitCode::FAILURE;
    }

    let doc = match load_project_document(dir, &config) {
        Ok(d) => d,
        Err(diagnostics) => {
            print_build_report(
                format,
                &BuildReport {
                    ok: false,
                    dry_run,
                    output: None,
                    fallback_used: false,
                    blocks: 0,
                    page_summary: String::new(),
                    applied_cli_overrides: raw_cli_overrides.to_vec(),
                    message: "底稿校验失败".to_string(),
                    diagnostics,
                },
            );
            return ExitCode::FAILURE;
        }
    };

    let raw_cfg = read_config_raw(dir);
    let cfg_path = config_display_path(dir);
    let mut tpl_diags = Vec::new();
    let tpl_pkg = load_optional_template(dir, &config, &mut tpl_diags);
    let (styles, mut diagnostics) = resolve_styles(
        &config,
        &cfg_path,
        raw_cfg.as_deref(),
        tpl_pkg.as_ref().map(|p| &p.manifest),
        &cli_overrides,
        Some(&doc),
    );
    diagnostics.extend(tpl_diags);
    if let Some(ref pkg) = tpl_pkg {
        diagnostics.extend(check_required_slots(&doc, &pkg.manifest.required_slots));
    }
    diagnostics.extend(check_document_lints_with_project_dir(&doc, Some(dir)));
    let bibliography_raw = check_bibliography_crossrefs(dir, &config, &doc, &mut diagnostics);
    if config.build.check_fonts {
        let required_fonts = collect_required_fonts(&styles);
        diagnostics.extend(check_fonts_available(&required_fonts, &cfg_path));
    }
    let effective_blind = blind_flag || config.project.blind_mode;

    let has_errors = diagnostics.iter().any(Diagnostic::is_error);
    let has_warnings = diagnostics.iter().any(Diagnostic::is_warning);
    let page_summary = format!(
        "paper={}, columns={}, line_numbers={}, margins(T/B/L/R)={}/{}/{}/{}",
        styles.page.paper_size,
        styles.page.columns,
        styles.page.line_numbers,
        styles.page.margins.top,
        styles.page.margins.bottom,
        styles.page.margins.left,
        styles.page.margins.right
    );
    let block_count = doc.iter_all_blocks().len();

    if has_errors || (config.build.strict_check && has_warnings) {
        print_build_report(
            format,
            &BuildReport {
                ok: false,
                dry_run,
                output: None,
                fallback_used: false,
                blocks: block_count,
                page_summary,
                applied_cli_overrides: raw_cli_overrides.to_vec(),
                message: "规则覆盖或静态体检未通过".to_string(),
                diagnostics,
            },
        );
        return ExitCode::FAILURE;
    }

    let target = output_override
        .map(PathBuf::from)
        .unwrap_or_else(|| dir.join(&config.build.output));

    if dry_run {
        print_build_report(
            format,
            &BuildReport {
                ok: true,
                dry_run: true,
                output: Some(target.display().to_string()),
                fallback_used: false,
                blocks: block_count,
                page_summary: page_summary.clone(),
                applied_cli_overrides: raw_cli_overrides.to_vec(),
                message: format!(
                    "[dry-run] 校验通过，拟编译输出至 {}（{page_summary}，未写入文件）",
                    target.display()
                ),
                diagnostics,
            },
        );
        return ExitCode::SUCCESS;
    }

    let ctx = CompileContext {
        project_dir: Some(dir.to_path_buf()),
        bibliography_raw,
        caption_rules: tpl_pkg
            .as_ref()
            .map(|p| p.manifest.captions.clone())
            .unwrap_or_default(),
        table_rules: tpl_pkg
            .as_ref()
            .map(|p| p.manifest.tables.clone())
            .unwrap_or_default(),
        citation_rules: tpl_pkg
            .as_ref()
            .map(|p| p.manifest.citations.clone())
            .unwrap_or_default(),
        footnote_rules: tpl_pkg
            .as_ref()
            .map(|p| p.manifest.footnotes.clone())
            .unwrap_or_default(),
        embed_anchors: config.build.embed_anchors,
        blind_mode: effective_blind,
        ..CompileContext::default()
    };
    let report = match compile_to_docx_bytes_with_context(&doc, &styles, &ctx) {
        Ok(r) => r,
        Err(err) => {
            print_build_report(
                format,
                &BuildReport {
                    ok: false,
                    dry_run: false,
                    output: None,
                    fallback_used: false,
                    blocks: block_count,
                    page_summary,
                    applied_cli_overrides: raw_cli_overrides.to_vec(),
                    message: format!("OOXML 编译失败: {err}"),
                    diagnostics,
                },
            );
            return ExitCode::FAILURE;
        }
    };
    diagnostics.extend(report.diagnostics);
    let bytes = if effective_blind {
        let blind_cfg = tpl_pkg
            .as_ref()
            .map(|p| p.manifest.blind.clone())
            .unwrap_or_else(|| BlindConfig {
                hidden_slots: vec!["acknowledgments".to_string()],
                strip_metadata_fields: DEFAULT_STRIP_METADATA_FIELDS
                    .iter()
                    .map(|s| (*s).to_string())
                    .collect(),
                forbidden_keywords: Vec::new(),
            });
        match sanitize_docx_with_report(&report.bytes, &blind_cfg) {
            Ok(san) => {
                let has_blind_error = san.residual_diagnostics.iter().any(Diagnostic::is_error);
                diagnostics.extend(san.residual_diagnostics);
                if has_blind_error {
                    print_build_report(
                        format,
                        &BuildReport {
                            ok: false,
                            dry_run: false,
                            output: None,
                            fallback_used: false,
                            blocks: block_count,
                            page_summary,
                            applied_cli_overrides: raw_cli_overrides.to_vec(),
                            message: "盲审脱敏扫描检测到敏感信息残留，已阻断写盘".to_string(),
                            diagnostics,
                        },
                    );
                    return ExitCode::FAILURE;
                }
                san.bytes
            }
            Err(err) => {
                print_build_report(
                    format,
                    &BuildReport {
                        ok: false,
                        dry_run: false,
                        output: None,
                        fallback_used: false,
                        blocks: block_count,
                        page_summary,
                        applied_cli_overrides: raw_cli_overrides.to_vec(),
                        message: format!("盲审元数据脱敏失败: {err}"),
                        diagnostics,
                    },
                );
                return ExitCode::FAILURE;
            }
        }
    } else {
        report.bytes
    };

    let do_refresh = refresh_fields_flag || config.build.refresh_fields;
    match write_docx_atomic(&target, &bytes) {
        Ok(WriteOutcome::Written { path }) => {
            if !effective_blind {
                let baseline = build_baseline(&doc, &bytes, "local");
                let _ = save_baseline(dir, &baseline);
                save_baseline_doc_snapshot(dir, &doc);
            }
            if do_refresh {
                if let Err(err) = refresh_fields_in_place(&path, &WordComOptions::default()) {
                    diagnostics.push(err.to_diagnostic(&path.display().to_string()));
                    print_build_report(
                        format,
                        &BuildReport {
                            ok: false,
                            dry_run: false,
                            output: Some(path.display().to_string()),
                            fallback_used: false,
                            blocks: block_count,
                            page_summary,
                            applied_cli_overrides: raw_cli_overrides.to_vec(),
                            message: format!("Word COM 域刷新失败: {err}"),
                            diagnostics,
                        },
                    );
                    return ExitCode::FAILURE;
                }
            }
            print_build_report(
                format,
                &BuildReport {
                    ok: true,
                    dry_run: false,
                    output: Some(path.display().to_string()),
                    fallback_used: false,
                    blocks: block_count,
                    page_summary,
                    applied_cli_overrides: raw_cli_overrides.to_vec(),
                    message: format!("编译并校验成功: {}", path.display()),
                    diagnostics,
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
                    dry_run: false,
                    output: Some(written_path.display().to_string()),
                    fallback_used: true,
                    blocks: block_count,
                    page_summary,
                    applied_cli_overrides: raw_cli_overrides.to_vec(),
                    message: format!(
                        "目标文件 {} 被占用（{reason}），已写入预览副本: {}",
                        target.display(),
                        written_path.display()
                    ),
                    diagnostics,
                },
            );
            ExitCode::SUCCESS
        }
        Err(err) => {
            print_build_report(
                format,
                &BuildReport {
                    ok: false,
                    dry_run: false,
                    output: None,
                    fallback_used: false,
                    blocks: block_count,
                    page_summary,
                    applied_cli_overrides: raw_cli_overrides.to_vec(),
                    message: format!("写入或校验 .docx 失败: {err}"),
                    diagnostics,
                },
            );
            ExitCode::FAILURE
        }
    }
}

fn save_baseline_doc_snapshot(dir: &Path, doc: &Document) {
    let base_dir = dir.join(".docxwright").join("baseline");
    if fs::create_dir_all(&base_dir).is_ok() {
        if let Ok(json) = serde_json::to_string_pretty(doc) {
            let target = base_dir.join("latest_doc.json");
            let tmp = base_dir.join(format!(".latest_doc.json.{}.tmp", std::process::id()));
            if fs::write(&tmp, json).is_ok() {
                let _ = fs::rename(&tmp, &target);
            }
        }
    }
}

fn load_baseline_doc_snapshot(dir: &Path) -> Option<Document> {
    let doc_path = dir
        .join(".docxwright")
        .join("baseline")
        .join("latest_doc.json");
    if let Ok(raw) = fs::read_to_string(&doc_path) {
        if let Ok(d) = serde_json::from_str::<Document>(dw_model::strip_utf8_bom(&raw)) {
            return Some(d);
        }
    }
    let snap = load_baseline(dir).ok()?;
    let blocks = snap
        .entries
        .into_iter()
        .map(|e| Block {
            id: e.block_id,
            para_id: e.para_id,
            role: e.role,
            kind: match e.role.heading_level() {
                Some(level) => BlockKind::Heading { level },
                None => BlockKind::Paragraph,
            },
            label: e
                .bookmark_name
                .map(|b| b.trim_start_matches("dw_").to_string()),
            inlines: vec![InlineNode::plain(e.plain_text_preview)],
            span: e.span,
        })
        .collect();
    Some(Document {
        blocks,
        ..Document::default()
    })
}

#[derive(Debug, Serialize)]
struct SyncCliReport {
    ok: bool,
    auto_merged_count: usize,
    conflict_count: usize,
    comment_count: usize,
    revision_count: usize,
    external_citation_count: usize,
    patch_preview: String,
    apply_outcome: Option<ApplyPatchesOutcome>,
    result: Option<dw_model::SyncResult>,
    response_letter: Vec<dw_model::ResponseLetterEntry>,
    message: String,
    diagnostics: Vec<Diagnostic>,
}

fn cmd_sync(
    dir: &Path,
    input: &Path,
    min_confidence: u16,
    apply: bool,
    format: OutputFormat,
) -> ExitCode {
    let config = match load_project_config(dir) {
        Ok(c) => c,
        Err(diagnostics) => {
            print_sync_report(
                format,
                &SyncCliReport {
                    ok: false,
                    auto_merged_count: 0,
                    conflict_count: 0,
                    comment_count: 0,
                    revision_count: 0,
                    external_citation_count: 0,
                    patch_preview: String::new(),
                    apply_outcome: None,
                    result: None,
                    response_letter: Vec::new(),
                    message: "读取项目配置失败".to_string(),
                    diagnostics,
                },
            );
            return ExitCode::FAILURE;
        }
    };
    let doc = match load_project_document(dir, &config) {
        Ok(d) => d,
        Err(diagnostics) => {
            print_sync_report(
                format,
                &SyncCliReport {
                    ok: false,
                    auto_merged_count: 0,
                    conflict_count: 0,
                    comment_count: 0,
                    revision_count: 0,
                    external_citation_count: 0,
                    patch_preview: String::new(),
                    apply_outcome: None,
                    result: None,
                    response_letter: Vec::new(),
                    message: "读取当前底稿失败".to_string(),
                    diagnostics,
                },
            );
            return ExitCode::FAILURE;
        }
    };
    let baseline = match load_baseline(dir) {
        Ok(b) => b,
        Err(err) => {
            print_sync_report(
                format,
                &SyncCliReport {
                    ok: false,
                    auto_merged_count: 0,
                    conflict_count: 0,
                    comment_count: 0,
                    revision_count: 0,
                    external_citation_count: 0,
                    patch_preview: String::new(),
                    apply_outcome: None,
                    result: None,
                    response_letter: Vec::new(),
                    message: format!(
                        "未找到或无法读取基线快照: {err}（请先执行 `docxwright build`）"
                    ),
                    diagnostics: Vec::new(),
                },
            );
            return ExitCode::FAILURE;
        }
    };
    let docx_bytes = match fs::read(input) {
        Ok(b) => b,
        Err(err) => {
            print_sync_report(
                format,
                &SyncCliReport {
                    ok: false,
                    auto_merged_count: 0,
                    conflict_count: 0,
                    comment_count: 0,
                    revision_count: 0,
                    external_citation_count: 0,
                    patch_preview: String::new(),
                    apply_outcome: None,
                    result: None,
                    response_letter: Vec::new(),
                    message: format!("无法读取输入 .docx `{}`: {err}", input.display()),
                    diagnostics: Vec::new(),
                },
            );
            return ExitCode::FAILURE;
        }
    };

    let mut sync_result =
        match sync_docx_against_source_with_threshold(&baseline, &doc, &docx_bytes, min_confidence)
        {
            Ok(r) => r,
            Err(err) => {
                print_sync_report(
                    format,
                    &SyncCliReport {
                        ok: false,
                        auto_merged_count: 0,
                        conflict_count: 0,
                        comment_count: 0,
                        revision_count: 0,
                        external_citation_count: 0,
                        patch_preview: String::new(),
                        apply_outcome: None,
                        result: None,
                        response_letter: Vec::new(),
                        message: format!("回流解析失败: {err}"),
                        diagnostics: Vec::new(),
                    },
                );
                return ExitCode::FAILURE;
            }
        };
    let patches = apply_safe_word_edits_preview(&baseline, &doc, &docx_bytes).unwrap_or_default();
    let patch_preview = format_patch_preview(&patches);
    let mut response_letter = draft_response_letter(&sync_result.todos, &sync_result.comments);

    // Backfill page/line hints from latest Word COM per-page text snapshot when available.
    let page_texts_path = dir
        .join(".docxwright")
        .join("cache")
        .join("page_texts.json");
    if let Ok(entries) = load_page_texts(&page_texts_path) {
        let pairs: Vec<(u32, String)> = entries
            .into_iter()
            .map(|e| (e.page_number, e.text))
            .collect();
        backfill_page_and_line_hints(&mut sync_result.todos, &mut response_letter, &pairs);
    }

    let apply_outcome = if apply {
        match apply_safe_patches_to_project(dir, &sync_result, &patches) {
            Ok(outcome) => Some(outcome),
            Err(err) => {
                print_sync_report(
                    format,
                    &SyncCliReport {
                        ok: false,
                        auto_merged_count: sync_result.auto_merged_blocks.len(),
                        conflict_count: sync_result.conflicts.len(),
                        comment_count: sync_result.comments.len(),
                        revision_count: sync_result.revisions.len(),
                        external_citation_count: sync_result.external_citations.len(),
                        patch_preview,
                        apply_outcome: None,
                        result: Some(sync_result),
                        response_letter,
                        message: format!("安全写回失败: {err}"),
                        diagnostics: Vec::new(),
                    },
                );
                return ExitCode::FAILURE;
            }
        }
    } else {
        None
    };

    let auto_merged_count = sync_result.auto_merged_blocks.len();
    let conflict_count = sync_result.conflicts.len();
    let comment_count = sync_result.comments.len();
    let revision_count = sync_result.revisions.len();
    let external_citation_count = sync_result.external_citations.len();
    let diagnostics = sync_result.diagnostics.clone();
    let ok = conflict_count == 0
        && !matches!(
            apply_outcome,
            Some(ApplyPatchesOutcome::BlockedByConflicts { .. })
        );
    let message = if !ok {
        format!(
            "检测到 {conflict_count} 处三方合并冲突（绝不静默覆盖，未修改任何源文件），自动合并候选 {auto_merged_count} 块"
        )
    } else if let Some(ApplyPatchesOutcome::Applied {
        applied_count,
        ref modified_files,
        ..
    }) = apply_outcome
    {
        format!(
            "已安全写回 {applied_count} 处无冲突修订至 {}；批注 {comment_count} 条，修订 {revision_count} 处，第三方文献域 {external_citation_count} 处",
            modified_files.join(", ")
        )
    } else {
        format!(
            "同步分析完成：自动合并 {auto_merged_count} 块，批注 {comment_count} 条，修订 {revision_count} 处，第三方文献域 {external_citation_count} 处"
        )
    };

    print_sync_report(
        format,
        &SyncCliReport {
            ok,
            auto_merged_count,
            conflict_count,
            comment_count,
            revision_count,
            external_citation_count,
            patch_preview,
            apply_outcome,
            result: Some(sync_result),
            response_letter,
            message,
            diagnostics,
        },
    );
    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

#[derive(Debug, Serialize)]
struct DiffCliReport {
    ok: bool,
    output: Option<String>,
    inserted_blocks: usize,
    deleted_blocks: usize,
    modified_blocks: usize,
    total_revisions: usize,
    message: String,
    diagnostics: Vec<Diagnostic>,
}

fn cmd_diff(
    dir: &Path,
    base_dir: Option<&Path>,
    output: &Path,
    author: &str,
    track_changes: bool,
    format: OutputFormat,
) -> ExitCode {
    if !track_changes {
        print_diff_report(
            format,
            &DiffCliReport {
                ok: false,
                output: None,
                inserted_blocks: 0,
                deleted_blocks: 0,
                modified_blocks: 0,
                total_revisions: 0,
                message: "请指定 `--track-changes` 以生成原生红线修订对比稿".to_string(),
                diagnostics: Vec::new(),
            },
        );
        return ExitCode::FAILURE;
    }

    let config = match load_project_config(dir) {
        Ok(c) => c,
        Err(diagnostics) => {
            print_diff_report(
                format,
                &DiffCliReport {
                    ok: false,
                    output: None,
                    inserted_blocks: 0,
                    deleted_blocks: 0,
                    modified_blocks: 0,
                    total_revisions: 0,
                    message: "读取项目配置失败".to_string(),
                    diagnostics,
                },
            );
            return ExitCode::FAILURE;
        }
    };
    let curr_doc = match load_project_document(dir, &config) {
        Ok(d) => d,
        Err(diagnostics) => {
            print_diff_report(
                format,
                &DiffCliReport {
                    ok: false,
                    output: None,
                    inserted_blocks: 0,
                    deleted_blocks: 0,
                    modified_blocks: 0,
                    total_revisions: 0,
                    message: "读取当前底稿失败".to_string(),
                    diagnostics,
                },
            );
            return ExitCode::FAILURE;
        }
    };
    let base_doc = if let Some(bdir) = base_dir {
        match load_project_config(bdir).and_then(|c| load_project_document(bdir, &c)) {
            Ok(d) => d,
            Err(diagnostics) => {
                print_diff_report(
                    format,
                    &DiffCliReport {
                        ok: false,
                        output: None,
                        inserted_blocks: 0,
                        deleted_blocks: 0,
                        modified_blocks: 0,
                        total_revisions: 0,
                        message: format!("无法读取基线目录 `{}`", bdir.display()),
                        diagnostics,
                    },
                );
                return ExitCode::FAILURE;
            }
        }
    } else if let Some(d) = load_baseline_doc_snapshot(dir) {
        d
    } else {
        print_diff_report(
            format,
            &DiffCliReport {
                ok: false,
                output: None,
                inserted_blocks: 0,
                deleted_blocks: 0,
                modified_blocks: 0,
                total_revisions: 0,
                message: "未找到基线快照（请先运行 `docxwright build`，或传 `--base-dir`）"
                    .to_string(),
                diagnostics: Vec::new(),
            },
        );
        return ExitCode::FAILURE;
    };

    let raw_cfg = read_config_raw(dir);
    let cfg_path = config_display_path(dir);
    let mut tpl_diags = Vec::new();
    let tpl_pkg = load_optional_template(dir, &config, &mut tpl_diags);
    let (styles, mut diagnostics) = resolve_styles(
        &config,
        &cfg_path,
        raw_cfg.as_deref(),
        tpl_pkg.as_ref().map(|p| &p.manifest),
        &[],
        Some(&curr_doc),
    );
    diagnostics.extend(tpl_diags);

    let opts = TrackChangesOptions {
        author: author.to_string(),
        embed_anchors: config.build.embed_anchors,
        ..TrackChangesOptions::default()
    };
    let report = match compile_track_changes_diff(&base_doc, &curr_doc, &styles, &opts) {
        Ok(r) => r,
        Err(err) => {
            print_diff_report(
                format,
                &DiffCliReport {
                    ok: false,
                    output: None,
                    inserted_blocks: 0,
                    deleted_blocks: 0,
                    modified_blocks: 0,
                    total_revisions: 0,
                    message: format!("生成修订对比稿失败: {err}"),
                    diagnostics,
                },
            );
            return ExitCode::FAILURE;
        }
    };

    let target = if output.is_absolute() {
        output.to_path_buf()
    } else {
        dir.join(output)
    };
    match write_docx_atomic(&target, &report.bytes) {
        Ok(WriteOutcome::Written { path })
        | Ok(WriteOutcome::WrittenPreviewFallback {
            written_path: path, ..
        }) => {
            print_diff_report(
                format,
                &DiffCliReport {
                    ok: true,
                    output: Some(path.display().to_string()),
                    inserted_blocks: report.inserted_blocks,
                    deleted_blocks: report.deleted_blocks,
                    modified_blocks: report.modified_blocks,
                    total_revisions: report.total_revisions,
                    message: format!(
                        "已生成红线修订对比稿: {}（新增 {}、删除 {}、修改 {}、共 {} 处修订）",
                        path.display(),
                        report.inserted_blocks,
                        report.deleted_blocks,
                        report.modified_blocks,
                        report.total_revisions
                    ),
                    diagnostics,
                },
            );
            ExitCode::SUCCESS
        }
        Err(err) => {
            print_diff_report(
                format,
                &DiffCliReport {
                    ok: false,
                    output: None,
                    inserted_blocks: 0,
                    deleted_blocks: 0,
                    modified_blocks: 0,
                    total_revisions: 0,
                    message: format!("写入修订对比稿失败: {err}"),
                    diagnostics,
                },
            );
            ExitCode::FAILURE
        }
    }
}

#[derive(Debug, Serialize)]
struct InspectCliReport {
    ok: bool,
    qa: Option<dw_model::VisualQaReport>,
    message: String,
    diagnostics: Vec<Diagnostic>,
}

#[allow(clippy::too_many_arguments)]
fn cmd_inspect(
    dir: &Path,
    input_override: Option<&Path>,
    output_dir_override: Option<&Path>,
    render_pages: bool,
    all_pages: bool,
    dpi: u32,
    timeout: u64,
    format: OutputFormat,
) -> ExitCode {
    if !render_pages {
        print_inspect_report(
            format,
            &InspectCliReport {
                ok: false,
                qa: None,
                message: "请指定 `--render-pages` 执行 Word COM 域刷新与增量页面视觉质检"
                    .to_string(),
                diagnostics: Vec::new(),
            },
        );
        return ExitCode::FAILURE;
    }

    let config = match load_project_config(dir) {
        Ok(c) => c,
        Err(diagnostics) => {
            print_inspect_report(
                format,
                &InspectCliReport {
                    ok: false,
                    qa: None,
                    message: "读取项目配置失败".to_string(),
                    diagnostics,
                },
            );
            return ExitCode::FAILURE;
        }
    };
    let doc = load_project_document(dir, &config).ok();
    let docx_path = input_override
        .map(PathBuf::from)
        .unwrap_or_else(|| dir.join(&config.build.output));
    let qa_dir = output_dir_override
        .map(PathBuf::from)
        .unwrap_or_else(|| dir.join("output").join("qa_pages"));
    let fp_path = dir
        .join(".docxwright")
        .join("cache")
        .join("page_fingerprints.json");
    let previous_fingerprints = load_page_fingerprints(&fp_path).unwrap_or_default();

    // Approximate content fingerprint keyed to current document text; Word COM returns real PDF page count.
    let current_hash = doc
        .as_ref()
        .map(|d| {
            let joined: String = d
                .iter_all_blocks()
                .into_iter()
                .map(Block::plain_text)
                .collect::<Vec<_>>()
                .join("\n");
            sha256_hex(joined.as_bytes())
        })
        .unwrap_or_default();
    let current_fingerprints = if current_hash.is_empty() {
        Vec::new()
    } else {
        vec![PageFingerprint {
            page_number: 1,
            content_hash: current_hash,
            block_ids: doc
                .as_ref()
                .map(|d| {
                    d.iter_all_blocks()
                        .into_iter()
                        .map(|b| b.id.clone())
                        .collect()
                })
                .unwrap_or_default(),
        }]
    };

    let req = PageRenderRequest {
        docx_path: docx_path.display().to_string(),
        output_dir: qa_dir.display().to_string(),
        all_pages,
        previous_fingerprints,
        neighbor_padding: 1,
        com_options: WordComOptions {
            display_alerts: false,
            open_and_repair: false,
            timeout_secs: timeout,
            kill_orphan_on_timeout: true,
            dpi,
        },
    };

    let page_texts_path = dir
        .join(".docxwright")
        .join("cache")
        .join("page_texts.json");
    match refresh_fields_and_export_qa_detailed(&req, &current_fingerprints) {
        Ok((qa, page_texts, effective_fps)) => {
            if !page_texts.is_empty() {
                let _ = save_page_texts(&page_texts_path, &page_texts);
            }
            let updated_fps = if !effective_fps.is_empty() {
                effective_fps
            } else {
                (1..=qa.diff.total_pages_after)
                    .map(|p| PageFingerprint {
                        page_number: p,
                        content_hash: current_fingerprints
                            .first()
                            .map(|f| f.content_hash.clone())
                            .unwrap_or_default(),
                        block_ids: Vec::new(),
                    })
                    .collect()
            };
            let _ = save_page_fingerprints(&fp_path, &updated_fps);
            let diags = qa.warnings.clone();
            let msg = format!(
                "视觉质检完成：共 {} 页，full_render={}，输出目录 {}",
                qa.diff.total_pages_after,
                qa.diff.full_render_required,
                qa_dir.display()
            );
            print_inspect_report(
                format,
                &InspectCliReport {
                    ok: true,
                    qa: Some(qa),
                    message: msg,
                    diagnostics: diags,
                },
            );
            ExitCode::SUCCESS
        }
        Err(err) => {
            let diag = err.to_diagnostic(&docx_path.display().to_string());
            print_inspect_report(
                format,
                &InspectCliReport {
                    ok: false,
                    qa: None,
                    message: format!("视觉质检失败: {err}"),
                    diagnostics: vec![diag],
                },
            );
            ExitCode::FAILURE
        }
    }
}

fn print_sync_report(format: OutputFormat, report: &SyncCliReport) {
    match format {
        OutputFormat::Json => print_json(report),
        OutputFormat::Text => {
            for diag in &report.diagnostics {
                eprintln!("{diag}");
            }
            if report.ok {
                println!("OK: {}", report.message);
            } else {
                eprintln!("FAILED: {}", report.message);
            }
            if !report.patch_preview.is_empty() {
                println!("{}", report.patch_preview);
            }
        }
    }
}

fn print_diff_report(format: OutputFormat, report: &DiffCliReport) {
    match format {
        OutputFormat::Json => print_json(report),
        OutputFormat::Text => {
            for diag in &report.diagnostics {
                eprintln!("{diag}");
            }
            if report.ok {
                println!("OK: {}", report.message);
            } else {
                eprintln!("FAILED: {}", report.message);
            }
        }
    }
}

fn print_inspect_report(format: OutputFormat, report: &InspectCliReport) {
    match format {
        OutputFormat::Json => print_json(report),
        OutputFormat::Text => {
            for diag in &report.diagnostics {
                eprintln!("{diag}");
            }
            if report.ok {
                println!("OK: {}", report.message);
            } else {
                eprintln!("FAILED: {}", report.message);
            }
        }
    }
}

fn build_page_entries(resolved: &ResolvedStyles) -> Vec<StylePropertyEntry> {
    PAGE_PROPERTIES
        .iter()
        .filter_map(|&prop| {
            let value = resolved.page.get_property_display(prop)?;
            let source = resolved
                .sources
                .get(&format!("page.{prop}"))
                .copied()
                .unwrap_or(RuleLayer::Default);
            Some(StylePropertyEntry {
                property: prop.to_string(),
                value,
                source,
            })
        })
        .collect()
}

fn build_role_entries(resolved: &ResolvedStyles, role: SemanticRole) -> Vec<StylePropertyEntry> {
    let style = resolved.role(role);
    ROLE_PROPERTIES
        .iter()
        .filter_map(|&prop| {
            let value = style.get_property_display(prop)?;
            let source = resolved
                .sources
                .get(&format!("{}.{prop}", role.key()))
                .copied()
                .unwrap_or(RuleLayer::Default);
            Some(StylePropertyEntry {
                property: prop.to_string(),
                value,
                source,
            })
        })
        .collect()
}

fn truncate(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= max_chars {
        trimmed.to_string()
    } else {
        let mut out: String = trimmed.chars().take(max_chars).collect();
        out.push('…');
        out
    }
}

fn print_json<T: Serialize>(value: &T) {
    println!(
        "{}",
        serde_json::to_string_pretty(value).expect("serialize JSON report")
    );
}

fn print_check_report(format: OutputFormat, report: &CheckReport) {
    match format {
        OutputFormat::Json => print_json(report),
        OutputFormat::Text => {
            for diag in &report.diagnostics {
                eprintln!("{diag}");
            }
            if report.ok {
                println!(
                    "OK: 校验通过（共 {} 个语义块，{} 个警告）",
                    report.blocks, report.warnings
                );
            } else {
                eprintln!(
                    "FAILED: 校验未通过（{} 个错误，{} 个警告，strict={}）",
                    report.errors, report.warnings, report.strict
                );
            }
        }
    }
}

fn print_build_report(format: OutputFormat, report: &BuildReport) {
    match format {
        OutputFormat::Json => print_json(report),
        OutputFormat::Text => {
            for diag in &report.diagnostics {
                eprintln!("{diag}");
            }
            if report.ok {
                println!("OK: {}", report.message);
            } else {
                eprintln!("FAILED: {}", report.message);
            }
        }
    }
}

fn print_outline_report(format: OutputFormat, report: &OutlineReport) {
    match format {
        OutputFormat::Json => print_json(report),
        OutputFormat::Text => {
            if !report.ok {
                for diag in &report.diagnostics {
                    eprintln!("{diag}");
                }
                return;
            }
            for item in &report.items {
                let indent = "  ".repeat(item.depth);
                let lbl = item
                    .label
                    .as_deref()
                    .map(|l| format!(" {{#{l}}}"))
                    .unwrap_or_default();
                println!(
                    "{indent}[{}] {} ({}:{}){lbl}  {}",
                    item.role, item.id, item.file, item.line, item.preview
                );
            }
        }
    }
}

fn print_resolution_error_text(resolution: &TargetResolution) {
    match resolution {
        TargetResolution::Ambiguous {
            candidates,
            message,
            suggestion,
            ..
        } => {
            eprintln!("error[E2002]: {message}");
            eprintln!("候选语义目标：");
            for c in candidates {
                let samples = if c.samples.is_empty() {
                    String::new()
                } else {
                    format!(" — 示例: {}", c.samples.join(" / "))
                };
                eprintln!(
                    "  - {}（命中 {} 处）{samples}",
                    c.display_name, c.match_count
                );
            }
            eprintln!("  fix: {suggestion}");
        }
        TargetResolution::NotFound {
            suggestions,
            message,
            ..
        } => {
            eprintln!("error[E2001]: {message}");
            if !suggestions.is_empty() {
                eprintln!("  fix: 您是否指 {}", suggestions.join("、"));
            }
        }
        TargetResolution::Resolved(_) => {}
    }
}

fn print_style_set_report(format: OutputFormat, report: &StyleSetReport) {
    match format {
        OutputFormat::Json => print_json(report),
        OutputFormat::Text => {
            if !report.ok {
                if let Some(ref res) = report.resolution {
                    print_resolution_error_text(res);
                } else {
                    eprintln!("FAILED: {}", report.message);
                }
                for diag in &report.diagnostics {
                    eprintln!("{diag}");
                }
                return;
            }
            println!("OK: {}", report.message);
            if let Some(ref plan) = report.plan {
                for node in &plan.affected_nodes {
                    let lbl = node
                        .label
                        .as_deref()
                        .map(|l| format!(" #{l}"))
                        .unwrap_or_default();
                    println!(
                        "  - {} ({}:{}){lbl}: {}",
                        node.id, node.file, node.line, node.preview
                    );
                }
            }
        }
    }
}

fn print_style_list_report(format: OutputFormat, report: &StyleListReport) {
    match format {
        OutputFormat::Json => print_json(report),
        OutputFormat::Text => {
            for diag in &report.diagnostics {
                eprintln!("{diag}");
            }
            if !report.page.is_empty() {
                println!("[page]");
                for e in &report.page {
                    println!("  {} = {}  [{}]", e.property, e.value, e.source);
                }
            }
            for (role, entries) in &report.roles {
                println!("[{role}]");
                for e in entries {
                    println!("  {} = {}  [{}]", e.property, e.value, e.source);
                }
            }
            if !report.node_overrides.is_empty() {
                println!("[node overrides]");
                for (node, items) in &report.node_overrides {
                    for item in items {
                        println!("  {node}: {item}");
                    }
                }
            }
        }
    }
}

fn print_style_unset_report(format: OutputFormat, report: &StyleUnsetReport) {
    match format {
        OutputFormat::Json => print_json(report),
        OutputFormat::Text => {
            if !report.ok {
                if let Some(ref res) = report.resolution {
                    print_resolution_error_text(res);
                } else {
                    eprintln!("FAILED: {}", report.message);
                }
                for diag in &report.diagnostics {
                    eprintln!("{diag}");
                }
                return;
            }
            println!("OK: {}", report.message);
            for key in &report.removed_keys {
                println!("  - {key}");
            }
        }
    }
}
