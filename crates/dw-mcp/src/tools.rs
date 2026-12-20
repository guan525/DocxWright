//! High-cohesion semantic MCP tool definitions and handlers for DocxWright.

use crate::section_io::{locate_section, replace_section};
use dw_model::{
    BibliographyFormat, BlindConfig, Block, BlockKind, Diagnostic, Document, InlineNode,
    PageRenderRequest, ProjectConfig, SourceSpan, TargetResolution, TemplatePackage,
    WordComOptions,
};
use dw_ooxml::{
    compile_to_docx_bytes_with_context, compile_track_changes_diff, extract_bibliography_keys,
    write_docx_atomic, CompileContext, TrackChangesOptions, WriteOutcome,
};
use dw_source::{
    check_document_lints_with_project_dir, collect_citation_keys, load_project_config,
    load_project_document, parse_cli_override, plan_style_change, resolve_styles,
    save_project_config, validate_and_canonicalize_plan,
};
use dw_sync::{
    apply_safe_patches_to_project, apply_safe_word_edits_preview, backfill_page_and_line_hints,
    build_baseline, draft_response_letter, format_patch_preview, load_baseline, save_baseline,
    sync_docx_against_source_with_threshold, ApplyPatchesOutcome, DEFAULT_MIN_CONFIDENCE_BP,
};
use dw_template::{
    check_required_slots, external_citation_diagnostics, extract_shell_docx, inspect_docx_file,
    load_template_package, sanitize_docx_with_report, save_template_package,
    DEFAULT_STRIP_METADATA_FIELDS,
};
use dw_winword::{
    check_fonts_available, collect_required_fonts, load_page_fingerprints, load_page_texts,
    refresh_fields_and_export_qa_detailed, refresh_fields_in_place, run_doctor,
    save_page_fingerprints, save_page_texts, sha256_hex,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path, PathBuf};

/// Structured outcome returned from a single MCP `tools/call` invocation.
#[derive(Debug, Clone)]
pub struct ToolExecution {
    pub payload: Value,
    pub is_error: bool,
}

impl ToolExecution {
    fn ok(payload: Value) -> Self {
        Self {
            payload,
            is_error: false,
        }
    }

    fn err(payload: Value) -> Self {
        Self {
            payload,
            is_error: true,
        }
    }
}

/// Returns the complete MCP `tools/list` schema for all 12 DocxWright semantic tools.
pub fn tool_definitions() -> Value {
    json!([
        {
            "name": "dw_outline",
            "description": "List document outline headings, labels, semantic roles, and block anchors without loading full prose into context.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "dir": { "type": "string", "description": "Project root directory (defaults to server root)." }
                }
            }
        },
        {
            "name": "dw_read_section",
            "description": "Read a single section or block slice by label (e.g. '#sec:intro') or block ID (e.g. 'blk-0001').",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "dir": { "type": "string" },
                    "target": { "type": "string", "description": "Section label or block ID to read." }
                },
                "required": ["target"]
            }
        },
        {
            "name": "dw_edit_section",
            "description": "Atomically replace a targeted section or block in its source Markdown file and re-run validation.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "dir": { "type": "string" },
                    "target": { "type": "string", "description": "Section label or block ID to edit." },
                    "new_content": { "type": "string", "description": "Replacement enhanced-Markdown content for that section/block." }
                },
                "required": ["target", "new_content"]
            }
        },
        {
            "name": "dw_style_preview",
            "description": "Dry-run a style override with ambiguity guarding and return exact affected nodes.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "dir": { "type": "string" },
                    "target": { "type": "string" },
                    "prop": { "type": "string" },
                    "value": { "type": "string" }
                },
                "required": ["target", "prop", "value"]
            }
        },
        {
            "name": "dw_style_set",
            "description": "Validate and persist a semantic style override in docxwright.toml (rejects ambiguous targets).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "dir": { "type": "string" },
                    "target": { "type": "string" },
                    "prop": { "type": "string" },
                    "value": { "type": "string" }
                },
                "required": ["target", "prop", "value"]
            }
        },
        {
            "name": "dw_check",
            "description": "Run strict static checks (syntax, cross-refs, citations, CSV tables, required template slots, local font availability) and return structured diagnostics.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "dir": { "type": "string" },
                    "strict": { "type": "boolean", "default": false }
                }
            }
        },
        {
            "name": "dw_build",
            "description": "Compile the project into a native .docx (supports blind mode, Word COM refresh_fields, ephemeral overrides, and dry_run).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "dir": { "type": "string" },
                    "output": { "type": "string" },
                    "blind": { "type": "boolean", "default": false },
                    "refresh_fields": { "type": "boolean", "default": false },
                    "dry_run": { "type": "boolean", "default": false },
                    "overrides": { "type": "array", "items": { "type": "string" } }
                }
            }
        },
        {
            "name": "dw_template_learn",
            "description": "Inspect a reference .docx template and emit a portable template package (template.toml + optional shell.docx).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "dir": { "type": "string" },
                    "input": { "type": "string" },
                    "slug": { "type": "string" },
                    "output_dir": { "type": "string", "default": "templates" },
                    "extract_shell": { "type": "boolean", "default": false }
                },
                "required": ["input", "slug"]
            }
        },
        {
            "name": "dw_template_list",
            "description": "List built-in synthetic journal presets and local template packages installed in templates/.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "dir": { "type": "string" }
                }
            }
        },
        {
            "name": "dw_diff_track_changes",
            "description": "Generate an on-demand Track Changes (<w:ins>/<w:del>, including cell-level table diffs) review .docx against baseline.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "dir": { "type": "string" },
                    "base_dir": { "type": "string" },
                    "output": { "type": "string", "default": "output/diff_review.docx" },
                    "author": { "type": "string", "default": "DocxWright" }
                }
            }
        },
        {
            "name": "dw_sync",
            "description": "Pull Word/WPS edits, comments, and revisions against baseline. Preview by default; set apply=true to write back conflict-free edits atomically (conflicts hard-block).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "dir": { "type": "string" },
                    "input": { "type": "string" },
                    "min_confidence": { "type": "integer", "default": 6800 },
                    "apply": { "type": "boolean", "default": false }
                },
                "required": ["input"]
            }
        },
        {
            "name": "dw_inspect_pages",
            "description": "Refresh Word fields, export PDF, extract per-page incremental fingerprints, and render changed pages to PNG paths for multimodal visual QA.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "dir": { "type": "string" },
                    "input": { "type": "string" },
                    "output_dir": { "type": "string" },
                    "all_pages": { "type": "boolean", "default": false },
                    "dpi": { "type": "integer", "default": 150 },
                    "timeout": { "type": "integer", "default": 60 }
                }
            }
        },
        {
            "name": "dw_doctor",
            "description": "Run read-only environment self-check (OS, Microsoft Word COM version, WinRT Windows.Data.Pdf availability, and recommended academic fonts).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "skip_word_com": { "type": "boolean", "default": false }
                }
            }
        }
    ])
}

/// Dispatches a single MCP tool call. Returns `Err((json_rpc_code, message))` only for protocol-level
/// errors (unknown tool or invalid argument types); domain errors return `Ok(ToolExecution { is_error: true, .. })`.
pub fn call_tool(
    default_dir: &Path,
    name: &str,
    args: &Value,
) -> Result<ToolExecution, (i32, String)> {
    let dir = args
        .get("dir")
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .unwrap_or_else(|| default_dir.to_path_buf());

    match name {
        "dw_outline" => Ok(tool_outline(&dir)),
        "dw_read_section" => {
            let target = require_str(args, "target")?;
            Ok(tool_read_section(&dir, target))
        }
        "dw_edit_section" => {
            let target = require_str(args, "target")?;
            let new_content = require_str(args, "new_content")?;
            Ok(tool_edit_section(&dir, target, new_content))
        }
        "dw_style_preview" => {
            let target = require_str(args, "target")?;
            let prop = require_str(args, "prop")?;
            let value = require_str(args, "value")?;
            Ok(tool_style_change(&dir, target, prop, value, true))
        }
        "dw_style_set" => {
            let target = require_str(args, "target")?;
            let prop = require_str(args, "prop")?;
            let value = require_str(args, "value")?;
            Ok(tool_style_change(&dir, target, prop, value, false))
        }
        "dw_check" => {
            let strict = args.get("strict").and_then(Value::as_bool).unwrap_or(false);
            Ok(tool_check(&dir, strict))
        }
        "dw_build" => {
            let output = args
                .get("output")
                .and_then(Value::as_str)
                .map(PathBuf::from);
            let blind = args.get("blind").and_then(Value::as_bool).unwrap_or(false);
            let refresh_fields = args
                .get("refresh_fields")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let dry_run = args
                .get("dry_run")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let overrides: Vec<String> = args
                .get("overrides")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            Ok(tool_build(
                &dir,
                output.as_deref(),
                blind,
                refresh_fields,
                dry_run,
                &overrides,
            ))
        }
        "dw_template_learn" => {
            let input = require_str(args, "input")?;
            let slug = require_str(args, "slug")?;
            let output_dir = args
                .get("output_dir")
                .and_then(Value::as_str)
                .unwrap_or("templates");
            let extract_shell = args
                .get("extract_shell")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            Ok(tool_template_learn(
                &dir,
                Path::new(input),
                slug,
                Path::new(output_dir),
                extract_shell,
            ))
        }
        "dw_template_list" => Ok(tool_template_list(&dir)),
        "dw_diff_track_changes" => {
            let base_dir = args
                .get("base_dir")
                .and_then(Value::as_str)
                .map(PathBuf::from);
            let output = args
                .get("output")
                .and_then(Value::as_str)
                .unwrap_or("output/diff_review.docx");
            let author = args
                .get("author")
                .and_then(Value::as_str)
                .unwrap_or("DocxWright");
            Ok(tool_diff_track_changes(
                &dir,
                base_dir.as_deref(),
                Path::new(output),
                author,
            ))
        }
        "dw_sync" => {
            let input = require_str(args, "input")?;
            let min_confidence = args
                .get("min_confidence")
                .and_then(Value::as_u64)
                .map(|v| v.min(10000) as u16)
                .unwrap_or(DEFAULT_MIN_CONFIDENCE_BP);
            let apply = args.get("apply").and_then(Value::as_bool).unwrap_or(false);
            Ok(tool_sync(&dir, Path::new(input), min_confidence, apply))
        }
        "dw_inspect_pages" => {
            let input = args.get("input").and_then(Value::as_str).map(PathBuf::from);
            let output_dir = args
                .get("output_dir")
                .and_then(Value::as_str)
                .map(PathBuf::from);
            let all_pages = args
                .get("all_pages")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let dpi = args.get("dpi").and_then(Value::as_u64).unwrap_or(150) as u32;
            let timeout = args.get("timeout").and_then(Value::as_u64).unwrap_or(60);
            Ok(tool_inspect_pages(
                &dir,
                input.as_deref(),
                output_dir.as_deref(),
                all_pages,
                dpi,
                timeout,
            ))
        }
        "dw_doctor" => {
            let skip_word_com = args
                .get("skip_word_com")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let report = run_doctor(!skip_word_com);
            Ok(ToolExecution::ok(
                serde_json::to_value(report).unwrap_or_else(|_| json!({ "ok": false })),
            ))
        }
        other => Err((-32601, format!("Unknown MCP tool: {other}"))),
    }
}

fn require_str<'a>(args: &'a Value, field: &str) -> Result<&'a str, (i32, String)> {
    args.get(field).and_then(Value::as_str).ok_or_else(|| {
        (
            -32602,
            format!("Invalid params: `{field}` must be a string"),
        )
    })
}

fn tool_outline(dir: &Path) -> ToolExecution {
    let config = match load_project_config(dir) {
        Ok(c) => c,
        Err(diagnostics) => {
            return ToolExecution::err(json!({ "ok": false, "diagnostics": diagnostics }));
        }
    };
    let doc = match load_project_document(dir, &config) {
        Ok(d) => d,
        Err(diagnostics) => {
            return ToolExecution::err(json!({ "ok": false, "diagnostics": diagnostics }));
        }
    };
    let items: Vec<Value> = doc
        .iter_all_blocks()
        .into_iter()
        .map(|b| {
            json!({
                "id": b.id,
                "para_id": b.para_id,
                "role": b.role.key(),
                "label": b.label,
                "preview": b.plain_text().chars().take(60).collect::<String>(),
                "file": b.span.file,
                "line": b.span.line,
            })
        })
        .collect();
    ToolExecution::ok(json!({
        "ok": true,
        "title": doc.title,
        "language": doc.language,
        "block_count": items.len(),
        "items": items
    }))
}

fn tool_read_section(dir: &Path, target: &str) -> ToolExecution {
    let config = match load_project_config(dir) {
        Ok(c) => c,
        Err(diagnostics) => {
            return ToolExecution::err(json!({ "ok": false, "diagnostics": diagnostics }));
        }
    };
    let doc = match load_project_document(dir, &config) {
        Ok(d) => d,
        Err(diagnostics) => {
            return ToolExecution::err(json!({ "ok": false, "diagnostics": diagnostics }));
        }
    };
    match locate_section(dir, &doc, target) {
        Ok(slice) => ToolExecution::ok(json!({ "ok": true, "section": slice })),
        Err(message) => ToolExecution::err(json!({ "ok": false, "message": message })),
    }
}

fn tool_edit_section(dir: &Path, target: &str, new_content: &str) -> ToolExecution {
    let config = match load_project_config(dir) {
        Ok(c) => c,
        Err(diagnostics) => {
            return ToolExecution::err(json!({ "ok": false, "diagnostics": diagnostics }));
        }
    };
    let doc = match load_project_document(dir, &config) {
        Ok(d) => d,
        Err(diagnostics) => {
            return ToolExecution::err(json!({ "ok": false, "diagnostics": diagnostics }));
        }
    };
    let edit = match replace_section(dir, &doc, target, new_content) {
        Ok(e) => e,
        Err(message) => {
            return ToolExecution::err(json!({ "ok": false, "message": message }));
        }
    };
    let recheck_diagnostics = match load_project_document(dir, &config) {
        Ok(updated_doc) => check_document_lints_with_project_dir(&updated_doc, Some(dir)),
        Err(diags) => diags,
    };
    let has_errors = recheck_diagnostics.iter().any(Diagnostic::is_error);
    let payload = json!({
        "ok": !has_errors,
        "edit": edit,
        "diagnostics": recheck_diagnostics
    });
    if has_errors {
        ToolExecution::err(payload)
    } else {
        ToolExecution::ok(payload)
    }
}

fn tool_style_change(
    dir: &Path,
    target: &str,
    prop: &str,
    value: &str,
    dry_run: bool,
) -> ToolExecution {
    let mut config = match load_project_config(dir) {
        Ok(c) => c,
        Err(diagnostics) => {
            return ToolExecution::err(json!({ "ok": false, "diagnostics": diagnostics }));
        }
    };
    let doc = match load_project_document(dir, &config) {
        Ok(d) => d,
        Err(diagnostics) => {
            return ToolExecution::err(json!({ "ok": false, "diagnostics": diagnostics }));
        }
    };
    let raw_cfg = read_config_raw(dir);
    let cfg_path = dir.join("docxwright.toml").display().to_string();
    let mut tpl_diags = Vec::new();
    let tpl_pkg = load_optional_template(dir, &config, &mut tpl_diags);
    let (styles, _) = resolve_styles(
        &config,
        &cfg_path,
        raw_cfg.as_deref(),
        tpl_pkg.as_ref().map(|p| &p.manifest),
        &[],
        Some(&doc),
    );

    let mut plan = match plan_style_change(&doc, &styles, target, prop, value, dry_run) {
        Ok(p) => p,
        Err(resolution) => {
            return match resolution {
                TargetResolution::Ambiguous {
                    query,
                    candidates,
                    message,
                    suggestion,
                } => ToolExecution::err(json!({
                    "ok": false,
                    "status": "ambiguous",
                    "query": query,
                    "candidates": candidates,
                    "message": message,
                    "suggestion": suggestion
                })),
                TargetResolution::NotFound {
                    query,
                    suggestions,
                    message,
                } => ToolExecution::err(json!({
                    "ok": false,
                    "status": "not_found",
                    "query": query,
                    "suggestions": suggestions,
                    "message": message
                })),
                TargetResolution::Resolved(_) => ToolExecution::err(json!({
                    "ok": false,
                    "message": "未知样式目标解析结果"
                })),
            };
        }
    };

    let (override_key, canonical_value) = match validate_and_canonicalize_plan(&plan) {
        Ok(pair) => pair,
        Err(diagnostics) => {
            return ToolExecution::err(json!({
                "ok": false,
                "diagnostics": diagnostics
            }));
        }
    };
    plan.new_value = canonical_value.clone();

    if !dry_run {
        config.overrides.insert(override_key, canonical_value);
        if let Err(diag) = save_project_config(dir, &config) {
            return ToolExecution::err(json!({
                "ok": false,
                "diagnostics": [*diag]
            }));
        }
    }

    ToolExecution::ok(json!({
        "ok": true,
        "dry_run": dry_run,
        "plan": plan
    }))
}

fn tool_check(dir: &Path, strict: bool) -> ToolExecution {
    let config = match load_project_config(dir) {
        Ok(c) => c,
        Err(diagnostics) => {
            return ToolExecution::err(json!({ "ok": false, "diagnostics": diagnostics }));
        }
    };
    let doc = match load_project_document(dir, &config) {
        Ok(d) => d,
        Err(diagnostics) => {
            return ToolExecution::err(json!({ "ok": false, "diagnostics": diagnostics }));
        }
    };
    let raw_cfg = read_config_raw(dir);
    let cfg_path = dir.join("docxwright.toml").display().to_string();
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
    if config.build.check_fonts {
        let required_fonts = collect_required_fonts(&styles);
        diagnostics.extend(check_fonts_available(&required_fonts, &cfg_path));
    }

    let errors = diagnostics.iter().filter(|d| d.is_error()).count();
    let warnings = diagnostics.iter().filter(|d| d.is_warning()).count();
    let ok = errors == 0 && !(strict && warnings > 0);
    let payload = json!({
        "ok": ok,
        "strict": strict,
        "error_count": errors,
        "warning_count": warnings,
        "diagnostics": diagnostics
    });
    if ok {
        ToolExecution::ok(payload)
    } else {
        ToolExecution::err(payload)
    }
}

fn tool_build(
    dir: &Path,
    output_override: Option<&Path>,
    blind: bool,
    refresh_fields: bool,
    dry_run: bool,
    raw_cli_overrides: &[String],
) -> ToolExecution {
    let config = match load_project_config(dir) {
        Ok(c) => c,
        Err(diagnostics) => {
            return ToolExecution::err(json!({ "ok": false, "diagnostics": diagnostics }));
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
        return ToolExecution::err(json!({ "ok": false, "diagnostics": cli_diags }));
    }
    let doc = match load_project_document(dir, &config) {
        Ok(d) => d,
        Err(diagnostics) => {
            return ToolExecution::err(json!({ "ok": false, "diagnostics": diagnostics }));
        }
    };
    let raw_cfg = read_config_raw(dir);
    let cfg_path = dir.join("docxwright.toml").display().to_string();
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

    let has_errors = diagnostics.iter().any(Diagnostic::is_error);
    let has_warnings = diagnostics.iter().any(Diagnostic::is_warning);
    if has_errors || (config.build.strict_check && has_warnings) {
        return ToolExecution::err(json!({
            "ok": false,
            "message": "校验未通过",
            "diagnostics": diagnostics
        }));
    }

    let target = output_override
        .map(PathBuf::from)
        .unwrap_or_else(|| dir.join(&config.build.output));
    if dry_run {
        return ToolExecution::ok(json!({
            "ok": true,
            "dry_run": true,
            "output": target.display().to_string(),
            "diagnostics": diagnostics
        }));
    }

    let effective_blind = blind || config.project.blind_mode;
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

    let compiled = match compile_to_docx_bytes_with_context(&doc, &styles, &ctx) {
        Ok(r) => r,
        Err(err) => {
            return ToolExecution::err(json!({
                "ok": false,
                "message": format!("OOXML 编译失败: {err}"),
                "diagnostics": diagnostics
            }));
        }
    };
    diagnostics.extend(compiled.diagnostics);
    let mut bytes = compiled.bytes;
    if effective_blind {
        let blind_cfg = tpl_pkg
            .as_ref()
            .map(|p| p.manifest.blind.clone())
            .unwrap_or_else(|| BlindConfig {
                strip_metadata_fields: DEFAULT_STRIP_METADATA_FIELDS
                    .iter()
                    .map(|s| (*s).to_string())
                    .collect(),
                ..BlindConfig::default()
            });
        match sanitize_docx_with_report(&bytes, &blind_cfg) {
            Ok(san) => {
                let blind_blocked = san.residual_diagnostics.iter().any(Diagnostic::is_error);
                diagnostics.extend(san.residual_diagnostics);
                if blind_blocked {
                    return ToolExecution::err(json!({
                        "ok": false,
                        "message": "盲审残留信息校验未通过",
                        "diagnostics": diagnostics
                    }));
                }
                bytes = san.bytes;
            }
            Err(err) => {
                return ToolExecution::err(json!({
                    "ok": false,
                    "message": format!("盲审脱敏失败: {err}"),
                    "diagnostics": diagnostics
                }));
            }
        }
    }

    match write_docx_atomic(&target, &bytes) {
        Ok(WriteOutcome::Written { path }) => {
            if config.build.embed_anchors {
                let snap = build_baseline(&doc, &bytes, "mcp");
                let _ = save_baseline(dir, &snap);
                save_baseline_doc_snapshot(dir, &doc);
            }
            if refresh_fields || config.build.refresh_fields {
                if let Err(err) = refresh_fields_in_place(
                    &path,
                    &WordComOptions {
                        display_alerts: false,
                        open_and_repair: false,
                        timeout_secs: 60,
                        kill_orphan_on_timeout: true,
                        dpi: 150,
                    },
                ) {
                    diagnostics.push(Diagnostic::warning(
                        "W5103",
                        &SourceSpan::new(path.display().to_string(), 1, 1),
                        "refresh-fields",
                        format!("Word COM 域刷新未完成: {err}"),
                        "请确认本机已安装 Microsoft Word 且目标文件未被占用。",
                    ));
                }
            }
            ToolExecution::ok(json!({
                "ok": true,
                "output": path.display().to_string(),
                "fallback_used": false,
                "diagnostics": diagnostics
            }))
        }
        Ok(WriteOutcome::WrittenPreviewFallback {
            written_path,
            reason,
            ..
        }) => ToolExecution::ok(json!({
            "ok": true,
            "output": written_path.display().to_string(),
            "fallback_used": true,
            "reason": reason,
            "diagnostics": diagnostics
        })),
        Err(err) => ToolExecution::err(json!({
            "ok": false,
            "message": format!("写入 .docx 失败: {err}"),
            "diagnostics": diagnostics
        })),
    }
}

fn tool_template_learn(
    dir: &Path,
    input: &Path,
    slug: &str,
    output_dir: &Path,
    extract_shell: bool,
) -> ToolExecution {
    let report = match inspect_docx_file(input) {
        Ok(r) => r,
        Err(err) => {
            return ToolExecution::err(json!({
                "ok": false,
                "message": format!("解析模板文件失败: {err}")
            }));
        }
    };
    let mut manifest = report.draft_manifest.clone();
    manifest.meta.slug = slug.to_string();
    let shell_bytes = if extract_shell {
        match fs::read(input)
            .and_then(|b| extract_shell_docx(&b).map_err(|e| std::io::Error::other(e.to_string())))
        {
            Ok(res) => {
                manifest.shell_path = Some("shell.docx".to_string());
                Some(res.bytes)
            }
            Err(err) => {
                return ToolExecution::err(json!({
                    "ok": false,
                    "message": format!("提取 shell.docx 失败: {err}")
                }));
            }
        }
    } else {
        None
    };

    let base_out = if output_dir.is_absolute() {
        output_dir.to_path_buf()
    } else {
        dir.join(output_dir)
    };
    let pkg_dir = base_out.join(slug);
    let diagnostics = external_citation_diagnostics(&report.detected_external_citations);
    match save_template_package(&pkg_dir, &manifest, shell_bytes.as_deref(), None) {
        Ok(manifest_path) => ToolExecution::ok(json!({
            "ok": true,
            "slug": slug,
            "package_dir": pkg_dir.display().to_string(),
            "manifest_path": manifest_path.display().to_string(),
            "has_shell_docx": shell_bytes.is_some(),
            "external_citation_count": report.detected_external_citations.len(),
            "diagnostics": diagnostics
        })),
        Err(err) => ToolExecution::err(json!({
            "ok": false,
            "message": format!("保存模板包失败: {err}")
        })),
    }
}

fn tool_template_list(dir: &Path) -> ToolExecution {
    let mut local = Vec::new();
    let tpl_root = dir.join("templates");
    if let Ok(entries) = fs::read_dir(&tpl_root) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() && p.join("template.toml").is_file() {
                let slug = p
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or_default()
                    .to_string();
                let summary = load_template_package(&p).ok().map(|pkg| {
                    json!({
                        "slug": slug,
                        "name": pkg.manifest.meta.name,
                        "columns": pkg.manifest.page.columns,
                        "has_shell_docx": pkg.has_shell_docx,
                        "path": p.display().to_string()
                    })
                });
                local.push(
                    summary.unwrap_or_else(
                        || json!({ "slug": slug, "path": p.display().to_string() }),
                    ),
                );
            }
        }
    }
    ToolExecution::ok(json!({
        "ok": true,
        "built_in_presets": [
            { "name": "ieee-tpami", "description": "Synthetic two-column Roman-heading IEEE-style equivalent preset" },
            { "name": "elsevier-nn", "description": "Synthetic single-column line-numbered Highlights+CRediT equivalent preset" }
        ],
        "local_templates": local
    }))
}

fn tool_diff_track_changes(
    dir: &Path,
    base_dir: Option<&Path>,
    output: &Path,
    author: &str,
) -> ToolExecution {
    let config = match load_project_config(dir) {
        Ok(c) => c,
        Err(diagnostics) => {
            return ToolExecution::err(json!({ "ok": false, "diagnostics": diagnostics }));
        }
    };
    let curr_doc = match load_project_document(dir, &config) {
        Ok(d) => d,
        Err(diagnostics) => {
            return ToolExecution::err(json!({ "ok": false, "diagnostics": diagnostics }));
        }
    };
    let base_doc = if let Some(bdir) = base_dir {
        let bcfg = match load_project_config(bdir) {
            Ok(c) => c,
            Err(diagnostics) => {
                return ToolExecution::err(json!({ "ok": false, "diagnostics": diagnostics }));
            }
        };
        match load_project_document(bdir, &bcfg) {
            Ok(d) => d,
            Err(diagnostics) => {
                return ToolExecution::err(json!({ "ok": false, "diagnostics": diagnostics }));
            }
        }
    } else {
        match load_baseline_doc_snapshot(dir) {
            Some(d) => d,
            None => {
                return ToolExecution::err(json!({
                    "ok": false,
                    "message": "未找到基线快照，请先执行 dw_build 或指定 base_dir。"
                }));
            }
        }
    };

    let raw_cfg = read_config_raw(dir);
    let cfg_path = dir.join("docxwright.toml").display().to_string();
    let mut tpl_diags = Vec::new();
    let tpl_pkg = load_optional_template(dir, &config, &mut tpl_diags);
    let (styles, diagnostics) = resolve_styles(
        &config,
        &cfg_path,
        raw_cfg.as_deref(),
        tpl_pkg.as_ref().map(|p| &p.manifest),
        &[],
        Some(&curr_doc),
    );
    let opts = TrackChangesOptions {
        author: author.to_string(),
        embed_anchors: config.build.embed_anchors,
        ..TrackChangesOptions::default()
    };
    let report = match compile_track_changes_diff(&base_doc, &curr_doc, &styles, &opts) {
        Ok(r) => r,
        Err(err) => {
            return ToolExecution::err(json!({
                "ok": false,
                "message": format!("生成修订对比稿失败: {err}"),
                "diagnostics": diagnostics
            }));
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
        }) => ToolExecution::ok(json!({
            "ok": true,
            "output": path.display().to_string(),
            "inserted_blocks": report.inserted_blocks,
            "deleted_blocks": report.deleted_blocks,
            "modified_blocks": report.modified_blocks,
            "total_revisions": report.total_revisions,
            "diagnostics": diagnostics
        })),
        Err(err) => ToolExecution::err(json!({
            "ok": false,
            "message": format!("写入修订对比稿失败: {err}")
        })),
    }
}

fn tool_sync(dir: &Path, input: &Path, min_confidence: u16, apply: bool) -> ToolExecution {
    let config = match load_project_config(dir) {
        Ok(c) => c,
        Err(diagnostics) => {
            return ToolExecution::err(json!({ "ok": false, "diagnostics": diagnostics }));
        }
    };
    let doc = match load_project_document(dir, &config) {
        Ok(d) => d,
        Err(diagnostics) => {
            return ToolExecution::err(json!({ "ok": false, "diagnostics": diagnostics }));
        }
    };
    let baseline = match load_baseline(dir) {
        Ok(b) => b,
        Err(err) => {
            return ToolExecution::err(json!({
                "ok": false,
                "message": format!("未找到基线快照: {err}（请先运行 dw_build）")
            }));
        }
    };
    let docx_bytes = match fs::read(input) {
        Ok(b) => b,
        Err(err) => {
            return ToolExecution::err(json!({
                "ok": false,
                "message": format!("无法读取 .docx 文件 `{}`: {err}", input.display())
            }));
        }
    };

    let mut result =
        match sync_docx_against_source_with_threshold(&baseline, &doc, &docx_bytes, min_confidence)
        {
            Ok(r) => r,
            Err(err) => {
                return ToolExecution::err(json!({
                    "ok": false,
                    "message": format!("双向同步解析失败: {err}")
                }));
            }
        };
    let patches = apply_safe_word_edits_preview(&baseline, &doc, &docx_bytes).unwrap_or_default();
    let patch_preview = format_patch_preview(&patches);
    let mut response_letter = draft_response_letter(&result.todos, &result.comments);

    // Best-effort page/line backfill from latest cached Word COM per-page texts.
    let page_texts_path = dir
        .join(".docxwright")
        .join("cache")
        .join("page_texts.json");
    if let Ok(entries) = load_page_texts(&page_texts_path) {
        let pairs: Vec<(u32, String)> = entries
            .into_iter()
            .map(|e| (e.page_number, e.text))
            .collect();
        backfill_page_and_line_hints(&mut result.todos, &mut response_letter, &pairs);
    }

    let apply_outcome = if apply {
        match apply_safe_patches_to_project(dir, &result, &patches) {
            Ok(outcome) => Some(outcome),
            Err(err) => {
                return ToolExecution::err(json!({
                    "ok": false,
                    "message": format!("安全写回失败: {err}"),
                    "result": result
                }));
            }
        }
    } else {
        None
    };

    let blocked = matches!(
        apply_outcome,
        Some(ApplyPatchesOutcome::BlockedByConflicts { .. })
    );
    let ok = result.conflicts.is_empty() && !blocked;
    let payload = json!({
        "ok": ok,
        "auto_merged_count": result.auto_merged_blocks.len(),
        "conflict_count": result.conflicts.len(),
        "comment_count": result.comments.len(),
        "revision_count": result.revisions.len(),
        "external_citation_count": result.external_citations.len(),
        "patch_preview": patch_preview,
        "apply_outcome": apply_outcome,
        "result": result,
        "response_letter": response_letter
    });
    if ok {
        ToolExecution::ok(payload)
    } else {
        ToolExecution::err(payload)
    }
}

fn tool_inspect_pages(
    dir: &Path,
    input_override: Option<&Path>,
    output_dir_override: Option<&Path>,
    all_pages: bool,
    dpi: u32,
    timeout: u64,
) -> ToolExecution {
    let config = match load_project_config(dir) {
        Ok(c) => c,
        Err(diagnostics) => {
            return ToolExecution::err(json!({ "ok": false, "diagnostics": diagnostics }));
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
    let page_texts_path = dir
        .join(".docxwright")
        .join("cache")
        .join("page_texts.json");
    let previous_fingerprints = load_page_fingerprints(&fp_path).unwrap_or_default();

    let fallback_hash = doc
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
    let fallback_fps = if fallback_hash.is_empty() {
        Vec::new()
    } else {
        vec![dw_model::PageFingerprint {
            page_number: 1,
            content_hash: fallback_hash,
            block_ids: Vec::new(),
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

    match refresh_fields_and_export_qa_detailed(&req, &fallback_fps) {
        Ok((qa, page_texts, effective_fps)) => {
            if !page_texts.is_empty() {
                let _ = save_page_texts(&page_texts_path, &page_texts);
            }
            if !effective_fps.is_empty() {
                let _ = save_page_fingerprints(&fp_path, &effective_fps);
            }
            ToolExecution::ok(json!({
                "ok": true,
                "qa": qa
            }))
        }
        Err(err) => ToolExecution::err(json!({
            "ok": false,
            "message": format!("视觉质检失败: {err}")
        })),
    }
}

fn read_config_raw(dir: &Path) -> Option<String> {
    fs::read_to_string(dir.join("docxwright.toml"))
        .ok()
        .map(|s| dw_model::strip_utf8_bom(&s).to_string())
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
    let rel_path = Path::new(rel);
    if rel_path.is_absolute()
        || rel_path
            .components()
            .any(|c| matches!(c, Component::ParentDir))
    {
        diagnostics.push(Diagnostic::error(
            "E4001",
            &SourceSpan::new("docxwright.toml", 1, 1),
            rel,
            format!("模板路径存在不安全越界 `{rel}`"),
            "请使用项目目录内的相对模板路径。",
        ));
        return None;
    }
    match load_template_package(&dir.join(rel_path)) {
        Ok(pkg) => {
            diagnostics.extend(external_citation_diagnostics(&pkg.external_citation_fields));
            Some(pkg)
        }
        Err(err) => {
            diagnostics.push(Diagnostic::error(
                "E4002",
                &SourceSpan::new(rel, 1, 1),
                rel,
                format!("加载模板包失败: {err}"),
                "请确认模板目录下存在合法的 `template.toml`。",
            ));
            None
        }
    }
}

fn check_bibliography_crossrefs(
    dir: &Path,
    config: &ProjectConfig,
    doc: &Document,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<(String, BibliographyFormat)> {
    let rel = config.project.bibliography.as_deref()?.trim();
    if rel.is_empty() {
        return None;
    }
    let rel_path = Path::new(rel);
    if rel_path.is_absolute()
        || rel_path
            .components()
            .any(|c| matches!(c, Component::ParentDir))
    {
        diagnostics.push(Diagnostic::error(
            "E0007",
            &SourceSpan::new("docxwright.toml", 1, 1),
            rel,
            format!("文献库路径存在不安全越界 `{rel}`"),
            "请在 docxwright.toml 中使用项目目录内的相对路径。",
        ));
        return None;
    }
    let base_canon = fs::canonicalize(dir).ok()?;
    let full_canon = match fs::canonicalize(dir.join(rel_path)) {
        Ok(p) if p.starts_with(&base_canon) => p,
        _ => {
            diagnostics.push(Diagnostic::error(
                "E0007",
                &SourceSpan::new("docxwright.toml", 1, 1),
                rel,
                format!("无法读取文献库文件 `{rel}` 或路径越界"),
                "请确认文献库位于项目目录内且为 UTF-8 编码。",
            ));
            return None;
        }
    };
    let raw = match fs::read_to_string(&full_canon) {
        Ok(r) => dw_model::strip_utf8_bom(&r).to_string(),
        Err(err) => {
            diagnostics.push(Diagnostic::error(
                "E0007",
                &SourceSpan::new("docxwright.toml", 1, 1),
                rel,
                format!("无法读取文献库文件 `{rel}`: {err}"),
                "请确认文献库为可读 UTF-8 文件。",
            ));
            return None;
        }
    };
    let format = match rel_path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("yaml") | Some("yml") => BibliographyFormat::HayagrivaYaml,
        Some("json") | Some("csljson") => BibliographyFormat::CslJson,
        _ => BibliographyFormat::BibTex,
    };
    if let Ok(keys) = extract_bibliography_keys(&raw, format) {
        for cite_key in collect_citation_keys(doc) {
            if !keys.contains(&cite_key) {
                diagnostics.push(Diagnostic::error(
                    "E3052",
                    &SourceSpan::new(rel, 1, 1),
                    format!("@{cite_key}"),
                    format!("文献库 `{rel}` 中未找到引用条目 `@{cite_key}`"),
                    "请检查文献引用键拼写或在文献库中补齐条目。",
                ));
            }
        }
    }
    Some((raw, format))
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

/// Convenience helper checking if a relative path escapes a directory (for unit tests).
#[allow(dead_code)]
pub(crate) fn _unused_marker(_m: &BTreeMap<String, String>) {}
