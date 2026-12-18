use dw_model::{
    format_half_pt, parse_font_size_half_pt, AffectedNode, Block, Diagnostic, Document,
    HeadingNumbering, IndentValue, LengthValue, LineSpacing, PaperSize, ProjectConfig,
    ResolvedPageConfig, ResolvedStyles, RgbColor, RoleStylePatch, RuleLayer, SemanticRole,
    SemanticTarget, SourceSpan, StyleChangePlan, TargetCandidate, TargetResolution,
    TemplateManifest, TextAlignment,
};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::Path;

pub const ROLE_PROPERTIES: &[&str] = &[
    "font.ascii",
    "font.h_ansi",
    "font.east_asia",
    "font.cs",
    "size",
    "bold",
    "italic",
    "small_caps",
    "color",
    "alignment",
    "space_before",
    "space_after",
    "line_spacing",
    "first_line_indent",
    "left_indent",
    "right_indent",
    "keep_next",
    "widow_control",
    "numbering",
];

pub const PAGE_PROPERTIES: &[&str] = &[
    "size",
    "margins.top",
    "margins.bottom",
    "margins.left",
    "margins.right",
    "columns",
    "column_gap",
    "line_numbers",
    "page_limit",
];

const AMBIGUOUS_SUBHEADINGS: &[&str] = &[
    "小标题",
    "子标题",
    "subheading",
    "subheadings",
    "sub-heading",
    "sub-headings",
];

const AMBIGUOUS_HEADINGS: &[&str] = &[
    "标题",
    "各级标题",
    "章节标题",
    "heading",
    "headings",
    "title",
    "titles",
];

const AMBIGUOUS_CAPTIONS: &[&str] = &["题注", "图表标题", "图表题注", "captions"];

/// Resolves a user or AI target query into an exact semantic target, or rejects ambiguous/unknown targets.
pub fn resolve_style_target(query: &str, doc: &Document) -> TargetResolution {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return TargetResolution::NotFound {
            query: query.to_string(),
            suggestions: vec!["heading.level1".into(), "body".into(), "abstract".into()],
            message: "样式目标不能为空".to_string(),
        };
    }

    let lower = trimmed.to_ascii_lowercase();

    // 1. Ambiguity guard: refuse to silently mutate multiple heading levels or caption types.
    if AMBIGUOUS_SUBHEADINGS.contains(&lower.as_str()) || AMBIGUOUS_SUBHEADINGS.contains(&trimmed) {
        let candidates = build_role_candidates(
            &[
                SemanticRole::Heading2,
                SemanticRole::Heading3,
                SemanticRole::Heading4,
                SemanticRole::Heading5,
                SemanticRole::Heading6,
            ],
            doc,
        );
        return TargetResolution::Ambiguous {
            query: trimmed.to_string(),
            candidates,
            message: format!("目标 `{trimmed}` 存在歧义，拒绝静默修改以免误伤多个标题层级"),
            suggestion: "请明确指定层级（例如 `heading.level2`、`heading.level3`）或单个节点标签（例如 `#sec:background`）。".to_string(),
        };
    }
    if AMBIGUOUS_HEADINGS.contains(&lower.as_str()) || AMBIGUOUS_HEADINGS.contains(&trimmed) {
        let candidates = build_role_candidates(
            &[
                SemanticRole::Heading1,
                SemanticRole::Heading2,
                SemanticRole::Heading3,
                SemanticRole::Heading4,
                SemanticRole::Heading5,
                SemanticRole::Heading6,
            ],
            doc,
        );
        return TargetResolution::Ambiguous {
            query: trimmed.to_string(),
            candidates,
            message: format!("目标 `{trimmed}` 存在歧义，拒绝静默修改全部标题层级"),
            suggestion: "请明确指定 `heading.level1` ~ `heading.level6` 或具体节点标签（例如 `#sec:intro`）。".to_string(),
        };
    }
    if AMBIGUOUS_CAPTIONS.contains(&lower.as_str()) || AMBIGUOUS_CAPTIONS.contains(&trimmed) {
        let candidates = build_role_candidates(
            &[SemanticRole::CaptionFigure, SemanticRole::CaptionTable],
            doc,
        );
        return TargetResolution::Ambiguous {
            query: trimmed.to_string(),
            candidates,
            message: format!("目标 `{trimmed}` 存在歧义，无法确定是图题注还是表题注"),
            suggestion: "请明确指定 `caption.figure`、`caption.table`，或使用组键 `caption` 显式同时修改两者。".to_string(),
        };
    }

    // 2. Explicit node label (`#sec:intro`) or `node.<label_or_id>`.
    if let Some(label) = trimmed.strip_prefix('#') {
        if let Some(block) = doc.find_by_label(label) {
            let lbl = block.label.clone().unwrap_or_else(|| label.to_string());
            return TargetResolution::Resolved(SemanticTarget::NodeLabel(lbl));
        }
        let available: Vec<String> = doc
            .iter_all_blocks()
            .into_iter()
            .filter_map(|b| b.label.as_ref().map(|l| format!("#{l}")))
            .collect();
        return TargetResolution::NotFound {
            query: trimmed.to_string(),
            suggestions: available.into_iter().take(5).collect(),
            message: format!("文档中找不到标签 `{trimmed}`"),
        };
    }
    if let Some(node_key) = trimmed.strip_prefix("node.") {
        if let Some(block) = doc.find_by_label(node_key) {
            let lbl = block.label.clone().unwrap_or_else(|| node_key.to_string());
            return TargetResolution::Resolved(SemanticTarget::NodeLabel(lbl));
        }
        if doc.find_by_id(node_key).is_some() {
            return TargetResolution::Resolved(SemanticTarget::NodeId(node_key.to_string()));
        }
        return TargetResolution::NotFound {
            query: trimmed.to_string(),
            suggestions: doc
                .iter_all_blocks()
                .into_iter()
                .filter_map(|b| b.label.as_ref().map(|l| format!("node.{l}")))
                .take(5)
                .collect(),
            message: format!("文档中找不到节点 `{node_key}`"),
        };
    }
    if (lower.starts_with("blk-") || lower.starts_with("slot-"))
        && doc.find_by_id(trimmed).is_some()
    {
        return TargetResolution::Resolved(SemanticTarget::NodeId(trimmed.to_string()));
    }

    // 3. Explicit group key `caption`.
    if lower == "caption" {
        return TargetResolution::Resolved(SemanticTarget::RoleGroup(vec![
            SemanticRole::CaptionFigure,
            SemanticRole::CaptionTable,
        ]));
    }

    // 4. Document page layout target.
    if lower == "page" || trimmed == "页面" {
        return TargetResolution::Resolved(SemanticTarget::Page);
    }

    // 5. Canonical semantic role keys and unambiguous Chinese aliases.
    if let Some(role) = SemanticRole::from_key(&lower).or_else(|| unambiguous_zh_role(trimmed)) {
        return TargetResolution::Resolved(SemanticTarget::Role(role));
    }

    // 6. Unknown target with edit-distance suggestions.
    let suggestions = closest_target_keys(&lower);
    TargetResolution::NotFound {
        query: trimmed.to_string(),
        suggestions,
        message: format!("未知的语义目标 `{trimmed}`"),
    }
}

fn unambiguous_zh_role(s: &str) -> Option<SemanticRole> {
    match s {
        "一级标题" => Some(SemanticRole::Heading1),
        "二级标题" => Some(SemanticRole::Heading2),
        "三级标题" => Some(SemanticRole::Heading3),
        "四级标题" => Some(SemanticRole::Heading4),
        "五级标题" => Some(SemanticRole::Heading5),
        "六级标题" => Some(SemanticRole::Heading6),
        "正文" => Some(SemanticRole::Body),
        "摘要" => Some(SemanticRole::Abstract),
        "亮点" => Some(SemanticRole::Highlights),
        "作者贡献" => Some(SemanticRole::Credit),
        "致谢" => Some(SemanticRole::Acknowledgments),
        "作者简介" => Some(SemanticRole::Biographies),
        "引文" | "引文块" | "引用块" => Some(SemanticRole::BlockQuote),
        "列表项" => Some(SemanticRole::ListItem),
        "图题注" | "图标题" => Some(SemanticRole::CaptionFigure),
        "表题注" | "表标题" => Some(SemanticRole::CaptionTable),
        "脚注" => Some(SemanticRole::Footnote),
        "参考文献" => Some(SemanticRole::Bibliography),
        _ => None,
    }
}

fn build_role_candidates(roles: &[SemanticRole], doc: &Document) -> Vec<TargetCandidate> {
    let all_blocks = doc.iter_all_blocks();
    roles
        .iter()
        .map(|&role| {
            let matching: Vec<&Block> = all_blocks
                .iter()
                .copied()
                .filter(|b| b.role == role)
                .collect();
            let samples = matching
                .iter()
                .take(3)
                .map(|b| truncate_preview(&b.plain_text(), 24))
                .collect();
            TargetCandidate {
                key: role.key().to_string(),
                display_name: role.display_name().to_string(),
                match_count: matching.len(),
                samples,
            }
        })
        .collect()
}

fn closest_target_keys(query: &str) -> Vec<String> {
    let mut keys: Vec<&str> = SemanticRole::all_style_roles()
        .iter()
        .map(|r| r.key())
        .collect();
    keys.push("caption");
    keys.push("page");

    let mut scored: Vec<(usize, &str)> = keys
        .into_iter()
        .map(|k| (levenshtein(query, k), k))
        .collect();
    scored.sort_by_key(|&(d, k)| (d, k));
    scored
        .into_iter()
        .take(3)
        .map(|(_, k)| k.to_string())
        .collect()
}

/// Resolves the 4-layer style hierarchy:
/// `defaults < template.toml < docxwright.toml [overrides] < CLI --override`.
pub fn resolve_styles(
    config: &ProjectConfig,
    config_file: &str,
    config_raw: Option<&str>,
    template: Option<&TemplateManifest>,
    cli_overrides: &[(String, String)],
    doc: Option<&Document>,
) -> (ResolvedStyles, Vec<Diagnostic>) {
    let base_fonts = template.map(|t| &t.fonts).unwrap_or(&config.fonts);
    let mut resolved = ResolvedStyles::defaults_with_fonts(base_fonts);
    let mut diagnostics = Vec::new();

    // Seed sources as Default for every role and page property.
    for &role in SemanticRole::all_style_roles() {
        for &prop in ROLE_PROPERTIES {
            resolved
                .sources
                .insert(format!("{}.{prop}", role.key()), RuleLayer::Default);
        }
    }
    for &prop in PAGE_PROPERTIES {
        resolved
            .sources
            .insert(format!("page.{prop}"), RuleLayer::Default);
    }

    // Layer 2: template.toml rules (wired cleanly for Phase 3).
    if let Some(tpl) = template {
        resolved.page = ResolvedPageConfig {
            paper_size: tpl.page.size,
            margins: tpl.page.margins,
            columns: tpl.page.columns.clamp(1, 4),
            column_gap: tpl.page.column_gap,
            line_numbers: tpl.page.line_numbers,
            page_limit: tpl.page.page_limit,
        };
        for &prop in PAGE_PROPERTIES {
            resolved
                .sources
                .insert(format!("page.{prop}"), RuleLayer::Template);
        }
        for (role_key, patch) in &tpl.styles {
            if let Some(role) = SemanticRole::from_key(role_key) {
                if let Some(style) = resolved.roles.get_mut(&role) {
                    style.apply_patch(patch);
                    record_patch_sources(
                        &mut resolved.sources,
                        role.key(),
                        patch,
                        RuleLayer::Template,
                    );
                }
            } else if role_key == "caption" {
                for role in [SemanticRole::CaptionFigure, SemanticRole::CaptionTable] {
                    if let Some(style) = resolved.roles.get_mut(&role) {
                        style.apply_patch(patch);
                        record_patch_sources(
                            &mut resolved.sources,
                            role.key(),
                            patch,
                            RuleLayer::Template,
                        );
                    }
                }
            }
        }
    }

    // Layer 3: Project-level `[overrides]` from `docxwright.toml`.
    for (key, value) in &config.overrides {
        let line = config_raw
            .and_then(|raw| find_override_line(raw, key))
            .unwrap_or(1);
        let span = SourceSpan::new(config_file, line, 1);
        let snippet = format!("\"{key}\" = \"{value}\"");
        apply_single_override_entry(
            &mut resolved,
            key,
            value,
            RuleLayer::ProjectOverride,
            &span,
            &snippet,
            doc,
            &mut diagnostics,
        );
    }

    // Layer 4: Ephemeral CLI `--override KEY=VALUE` entries (highest priority).
    for (key, value) in cli_overrides {
        let span = SourceSpan::new("<cli --override>", 1, 1);
        let snippet = format!("{key}={value}");
        apply_single_override_entry(
            &mut resolved,
            key,
            value,
            RuleLayer::CliOverride,
            &span,
            &snippet,
            doc,
            &mut diagnostics,
        );
    }

    (resolved, diagnostics)
}

#[allow(clippy::too_many_arguments)]
fn apply_single_override_entry(
    resolved: &mut ResolvedStyles,
    raw_key: &str,
    raw_value: &str,
    layer: RuleLayer,
    span: &SourceSpan,
    snippet: &str,
    doc: Option<&Document>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let parsed = match split_override_key(raw_key) {
        Ok(p) => p,
        Err(diag) => {
            diagnostics.push(Diagnostic::error(
                diag.code,
                span,
                snippet,
                diag.message,
                diag.suggestion,
            ));
            return;
        }
    };

    match parsed {
        OverrideKey::Page { prop } => {
            if let Err(msg) = apply_page_property(&mut resolved.page, &prop, raw_value) {
                diagnostics.push(Diagnostic::error(
                    "E2004",
                    span,
                    snippet,
                    msg,
                    format!("可用页面属性：{}", PAGE_PROPERTIES.join("、")),
                ));
            } else {
                resolved.sources.insert(format!("page.{prop}"), layer);
            }
        }
        OverrideKey::Role { role_key, prop } => {
            let patch = match parse_role_property_patch(&prop, raw_value) {
                Ok(p) => p,
                Err((code, msg, suggestion)) => {
                    diagnostics.push(Diagnostic::error(code, span, snippet, msg, suggestion));
                    return;
                }
            };
            let roles: Vec<SemanticRole> = if role_key == "caption" {
                vec![SemanticRole::CaptionFigure, SemanticRole::CaptionTable]
            } else if let Some(role) = SemanticRole::from_key(&role_key) {
                vec![role]
            } else {
                diagnostics.push(Diagnostic::error(
                    "E2001",
                    span,
                    snippet,
                    format!("覆盖规则中的目标 `{role_key}` 未知"),
                    "请使用 `heading.level1..6`、`body`、`abstract`、`quote`、`caption.figure`、`caption.table`、`caption`、`page` 或 `node.<label>`。",
                ));
                return;
            };
            for role in roles {
                if let Some(style) = resolved.roles.get_mut(&role) {
                    style.apply_patch(&patch);
                }
                resolved
                    .sources
                    .insert(format!("{}.{prop}", role.key()), layer);
            }
        }
        OverrideKey::Node { node_id, prop } => {
            let patch = match parse_role_property_patch(&prop, raw_value) {
                Ok(p) => p,
                Err((code, msg, suggestion)) => {
                    diagnostics.push(Diagnostic::error(code, span, snippet, msg, suggestion));
                    return;
                }
            };
            if let Some(d) = doc {
                let exists =
                    d.find_by_label(&node_id).is_some() || d.find_by_id(&node_id).is_some();
                if !exists {
                    diagnostics.push(Diagnostic::warning(
                        "W2001",
                        span,
                        snippet,
                        format!("单节点覆盖 `node.{node_id}` 未匹配到当前底稿中的任何标签或块 ID"),
                        "请检查标签是否已被删除或重命名，或使用 `docxwright style unset` 清理悬空规则。",
                    ));
                }
            }
            let effective_layer = if layer == RuleLayer::CliOverride {
                RuleLayer::CliOverride
            } else {
                RuleLayer::NodeOverride
            };
            resolved
                .node_overrides
                .entry(node_id.clone())
                .or_default()
                .merge_from(&patch);
            resolved
                .sources
                .insert(format!("node.{node_id}.{prop}"), effective_layer);
        }
    }
}

enum OverrideKey {
    Page { prop: String },
    Role { role_key: String, prop: String },
    Node { node_id: String, prop: String },
}

struct KeyError {
    code: &'static str,
    message: String,
    suggestion: String,
}

fn split_override_key(raw_key: &str) -> Result<OverrideKey, KeyError> {
    let key = raw_key.trim();
    if let Some(rest) = key.strip_prefix("page.") {
        if PAGE_PROPERTIES.contains(&rest) {
            return Ok(OverrideKey::Page {
                prop: rest.to_string(),
            });
        }
        return Err(KeyError {
            code: "E2003",
            message: format!("未知的页面属性 `page.{rest}`"),
            suggestion: format!("支持的页面属性：{}", PAGE_PROPERTIES.join("、")),
        });
    }

    if let Some(rest) = key.strip_prefix("node.") {
        for &prop in ROLE_PROPERTIES {
            let suffix = format!(".{prop}");
            if let Some(node_id) = rest.strip_suffix(&suffix) {
                if !node_id.is_empty() {
                    return Ok(OverrideKey::Node {
                        node_id: node_id.to_string(),
                        prop: prop.to_string(),
                    });
                }
            }
        }
        return Err(KeyError {
            code: "E2005",
            message: format!("非法的节点覆盖键 `{key}`"),
            suggestion: format!(
                "格式应为 `node.<label_or_id>.<prop>`，可用属性：{}",
                ROLE_PROPERTIES.join("、")
            ),
        });
    }

    for &prop in ROLE_PROPERTIES {
        let suffix = format!(".{prop}");
        if let Some(role_key) = key.strip_suffix(&suffix) {
            if !role_key.is_empty() {
                return Ok(OverrideKey::Role {
                    role_key: role_key.to_string(),
                    prop: prop.to_string(),
                });
            }
        }
    }

    Err(KeyError {
        code: "E2005",
        message: format!("无法识别的覆盖键 `{key}`"),
        suggestion: "合法格式示例：`heading.level3.font.east_asia`、`body.size`、`page.columns`、`node.sec:intro.color`。".to_string(),
    })
}

fn parse_role_property_patch(
    prop: &str,
    raw_value: &str,
) -> Result<RoleStylePatch, (&'static str, String, String)> {
    let value = raw_value.trim();
    let mut patch = RoleStylePatch::default();
    match prop {
        "font.ascii" => {
            validate_font_name(prop, value)?;
            patch.font_ascii = Some(value.to_string());
        }
        "font.h_ansi" => {
            validate_font_name(prop, value)?;
            patch.font_h_ansi = Some(value.to_string());
        }
        "font.east_asia" => {
            validate_font_name(prop, value)?;
            patch.font_east_asia = Some(value.to_string());
        }
        "font.cs" => {
            validate_font_name(prop, value)?;
            patch.font_cs = Some(value.to_string());
        }
        "size" => {
            let hp = parse_font_size_half_pt(value).map_err(|m| {
                (
                    "E2004",
                    m,
                    "示例：`12pt`、`10.5pt`、`小四`、`五号`。".to_string(),
                )
            })?;
            patch.size_half_pt = Some(hp);
        }
        "bold" => patch.bold = Some(parse_bool(prop, value)?),
        "italic" => patch.italic = Some(parse_bool(prop, value)?),
        "small_caps" => patch.small_caps = Some(parse_bool(prop, value)?),
        "keep_next" => patch.keep_next = Some(parse_bool(prop, value)?),
        "widow_control" => patch.widow_control = Some(parse_bool(prop, value)?),
        "color" => {
            let color = RgbColor::parse(value)
                .map_err(|m| ("E2004", m, "示例：`#000000` 或 `#1F4E79`。".to_string()))?;
            patch.color = Some(color);
        }
        "alignment" => {
            let align = TextAlignment::parse(value).map_err(|m| {
                (
                    "E2004",
                    m,
                    "允许值：`left` / `center` / `right` / `both` / `justify`。".to_string(),
                )
            })?;
            patch.alignment = Some(align);
        }
        "space_before" => {
            let len = parse_non_negative_length(prop, value, 4800)?;
            patch.space_before = Some(len);
        }
        "space_after" => {
            let len = parse_non_negative_length(prop, value, 4800)?;
            patch.space_after = Some(len);
        }
        "line_spacing" => {
            let ls = LineSpacing::parse(value).map_err(|m| {
                (
                    "E2004",
                    m,
                    "示例：`1.25`、`1.5x`、`exact:20pt`、`at_least:18pt`。".to_string(),
                )
            })?;
            patch.line_spacing = Some(ls);
        }
        "first_line_indent" => {
            let indent = IndentValue::parse(value)
                .map_err(|m| ("E2004", m, "示例：`2ch`、`0`、`24pt`。".to_string()))?;
            patch.first_line_indent = Some(indent);
        }
        "left_indent" => {
            let len = parse_non_negative_length(prop, value, 14400)?;
            patch.left_indent = Some(len);
        }
        "right_indent" => {
            let len = parse_non_negative_length(prop, value, 14400)?;
            patch.right_indent = Some(len);
        }
        "numbering" => {
            let num = HeadingNumbering::parse(value).map_err(|m| {
                (
                    "E2004",
                    m,
                    "允许值：`none` / `arabic_dot` / `roman_upper` / `zh_chapter` / `zh_outline`。"
                        .to_string(),
                )
            })?;
            patch.numbering = Some(num);
        }
        other => {
            return Err((
                "E2003",
                format!("未知的样式属性 `{other}`"),
                format!("支持的属性：{}", ROLE_PROPERTIES.join("、")),
            ));
        }
    }
    Ok(patch)
}

fn apply_page_property(
    page: &mut ResolvedPageConfig,
    prop: &str,
    raw_value: &str,
) -> Result<(), String> {
    let value = raw_value.trim();
    match prop {
        "size" => page.paper_size = PaperSize::parse(value)?,
        "margins.top" => {
            page.margins.top =
                parse_non_negative_length(prop, value, 5760).map_err(|(_, m, _)| m)?
        }
        "margins.bottom" => {
            page.margins.bottom =
                parse_non_negative_length(prop, value, 5760).map_err(|(_, m, _)| m)?
        }
        "margins.left" => {
            page.margins.left =
                parse_non_negative_length(prop, value, 5760).map_err(|(_, m, _)| m)?
        }
        "margins.right" => {
            page.margins.right =
                parse_non_negative_length(prop, value, 5760).map_err(|(_, m, _)| m)?
        }
        "columns" => {
            let cols: u8 = value
                .parse()
                .map_err(|_| format!("非法的分栏数 `{value}`（允许 1..=4）"))?;
            if !(1..=4).contains(&cols) {
                return Err(format!("分栏数 `{cols}` 超出范围（允许 1..=4）"));
            }
            page.columns = cols;
        }
        "column_gap" => {
            page.column_gap = parse_non_negative_length(prop, value, 2880).map_err(|(_, m, _)| m)?
        }
        "line_numbers" => page.line_numbers = parse_bool(prop, value).map_err(|(_, m, _)| m)?,
        "page_limit" => {
            if value.eq_ignore_ascii_case("none") {
                page.page_limit = None;
            } else {
                let lim: u32 = value
                    .parse()
                    .map_err(|_| format!("非法的页数上限 `{value}`（正整数或 `none`）"))?;
                if lim == 0 || lim > 2000 {
                    return Err(format!("页数上限 `{lim}` 超出范围（1..=2000）"));
                }
                page.page_limit = Some(lim);
            }
        }
        other => return Err(format!("未知的页面属性 `{other}`")),
    }
    Ok(())
}

fn validate_font_name(prop: &str, value: &str) -> Result<(), (&'static str, String, String)> {
    if value.is_empty() || value.chars().any(char::is_control) {
        return Err((
            "E2004",
            format!("字体属性 `{prop}` 的值不能为空或包含控制字符"),
            "请填写合法的字体家族名，例如 `SimSun`、`SimHei`、`Times New Roman`。".to_string(),
        ));
    }
    Ok(())
}

fn parse_bool(prop: &str, value: &str) -> Result<bool, (&'static str, String, String)> {
    match value.to_ascii_lowercase().as_str() {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err((
            "E2004",
            format!("属性 `{prop}` 需要布尔值，收到 `{value}`"),
            "请使用 `true` 或 `false`。".to_string(),
        )),
    }
}

fn parse_non_negative_length(
    prop: &str,
    value: &str,
    max_twips: i32,
) -> Result<LengthValue, (&'static str, String, String)> {
    if value == "0" {
        return Ok(LengthValue::from_twips(0));
    }
    let len = LengthValue::parse(value).map_err(|m| {
        (
            "E2004",
            format!("属性 `{prop}` 解析失败: {m}"),
            "请带单位填写长度值，例如 `6pt`、`2.54cm`、`1in`、`0`。".to_string(),
        )
    })?;
    if len.twips < 0 || len.twips > max_twips {
        return Err((
            "E2004",
            format!("属性 `{prop}` 的值 `{value}` 超出允许范围"),
            format!(
                "允许范围为 0..={}。",
                LengthValue::from_twips(max_twips).format_pt()
            ),
        ));
    }
    Ok(len)
}

fn canonicalize_property_value(
    prop: &str,
    raw_value: &str,
    is_page: bool,
) -> Result<String, Vec<Diagnostic>> {
    let span = SourceSpan::new("<style set>", 1, 1);
    if is_page {
        let mut tmp = ResolvedPageConfig::default();
        if let Err(msg) = apply_page_property(&mut tmp, prop, raw_value) {
            return Err(vec![Diagnostic::error(
                "E2004",
                &span,
                format!("page.{prop} = {raw_value}"),
                msg,
                format!("可用页面属性：{}", PAGE_PROPERTIES.join("、")),
            )]);
        }
        return Ok(tmp
            .get_property_display(prop)
            .unwrap_or_else(|| raw_value.trim().to_string()));
    }

    let patch = match parse_role_property_patch(prop, raw_value) {
        Ok(p) => p,
        Err((code, msg, fix)) => {
            return Err(vec![Diagnostic::error(
                code,
                &span,
                format!("{prop} = {raw_value}"),
                msg,
                fix,
            )]);
        }
    };
    let display = match prop {
        "size" => patch.size_half_pt.map(format_half_pt),
        "color" => patch.color.map(|c| c.to_string()),
        "alignment" => patch.alignment.map(|a| a.to_string()),
        "space_before" => patch.space_before.map(|l| l.to_string()),
        "space_after" => patch.space_after.map(|l| l.to_string()),
        "line_spacing" => patch.line_spacing.map(|l| l.to_string()),
        "first_line_indent" => patch.first_line_indent.map(|i| i.to_string()),
        "left_indent" => patch.left_indent.map(|l| l.to_string()),
        "right_indent" => patch.right_indent.map(|l| l.to_string()),
        "numbering" => patch.numbering.map(|n| n.to_string()),
        _ => Some(raw_value.trim().to_string()),
    };
    Ok(display.unwrap_or_else(|| raw_value.trim().to_string()))
}

/// Validates a target + property + value triple and produces a structured impact preview plan.
#[allow(clippy::too_many_arguments)]
pub fn plan_style_change(
    doc: &Document,
    resolved: &ResolvedStyles,
    target_query: &str,
    property: &str,
    raw_value: &str,
    dry_run: bool,
) -> Result<StyleChangePlan, TargetResolution> {
    let resolution = resolve_style_target(target_query, doc);
    match resolution {
        TargetResolution::Resolved(target) => Ok(build_plan_inner(
            doc,
            resolved,
            target,
            property.trim(),
            raw_value.trim(),
            dry_run,
        )),
        other => Err(other),
    }
}

fn build_plan_inner(
    doc: &Document,
    resolved: &ResolvedStyles,
    target: SemanticTarget,
    property: &str,
    raw_value: &str,
    dry_run: bool,
) -> StyleChangePlan {
    let (key, target_label, layer, old_value, affected_nodes) = match target {
        SemanticTarget::Page => {
            let old = resolved.page.get_property_display(property);
            (
                format!("page.{property}"),
                "page".to_string(),
                RuleLayer::ProjectOverride,
                old,
                Vec::new(),
            )
        }
        SemanticTarget::Role(role) => {
            let old = resolved.role(role).get_property_display(property);
            let nodes = collect_affected_by_roles(doc, &[role]);
            (
                format!("{}.{property}", role.key()),
                role.key().to_string(),
                RuleLayer::ProjectOverride,
                old,
                nodes,
            )
        }
        SemanticTarget::RoleGroup(roles) => {
            let old = roles
                .first()
                .and_then(|r| resolved.role(*r).get_property_display(property));
            let nodes = collect_affected_by_roles(doc, &roles);
            let label = roles
                .iter()
                .map(|r| r.key())
                .collect::<Vec<_>>()
                .join(" + ");
            (
                format!("caption.{property}"),
                format!("caption ({label})"),
                RuleLayer::ProjectOverride,
                old,
                nodes,
            )
        }
        SemanticTarget::NodeLabel(label) => {
            let block = doc.find_by_label(&label);
            let old = block.and_then(|b| resolved.role(b.role).get_property_display(property));
            let nodes = block.into_iter().map(block_to_affected).collect();
            (
                format!("node.{label}.{property}"),
                format!("#{label}"),
                RuleLayer::NodeOverride,
                old,
                nodes,
            )
        }
        SemanticTarget::NodeId(id) => {
            let block = doc.find_by_id(&id);
            let old = block.and_then(|b| resolved.role(b.role).get_property_display(property));
            let nodes = block.into_iter().map(block_to_affected).collect();
            (
                format!("node.{id}.{property}"),
                id,
                RuleLayer::NodeOverride,
                old,
                nodes,
            )
        }
    };

    StyleChangePlan {
        key,
        target_label,
        property: property.to_string(),
        old_value,
        new_value: raw_value.to_string(),
        layer,
        affected_nodes,
        dry_run,
    }
}

/// Validates a `StyleChangePlan`'s property/value and returns canonicalized override `(key, value)`.
pub fn validate_and_canonicalize_plan(
    plan: &StyleChangePlan,
) -> Result<(String, String), Vec<Diagnostic>> {
    let is_page = plan.key.starts_with("page.");
    let canonical = canonicalize_property_value(&plan.property, &plan.new_value, is_page)?;
    Ok((plan.key.clone(), canonical))
}

/// Parses a CLI `--override KEY=VALUE` argument strictly.
pub fn parse_cli_override(raw: &str) -> Result<(String, String), Box<Diagnostic>> {
    let span = SourceSpan::new("<cli --override>", 1, 1);
    let Some((key, value)) = raw.split_once('=') else {
        return Err(Box::new(Diagnostic::error(
            "E2005",
            &span,
            raw,
            "临时覆盖参数缺少 `=`",
            "请使用 `--override KEY=VALUE` 格式，例如 `--override page.columns=2`。",
        )));
    };
    let k = key.trim();
    let v = value.trim();
    if k.is_empty() || v.is_empty() {
        return Err(Box::new(Diagnostic::error(
            "E2005",
            &span,
            raw,
            "临时覆盖参数键或值不能为空",
            "示例：`--override heading.level2.color=#1F4E79`。",
        )));
    }
    Ok((k.to_string(), v.to_string()))
}

/// Atomically writes `ProjectConfig` back to `docxwright.toml`.
pub fn save_project_config(
    project_dir: &Path,
    config: &ProjectConfig,
) -> Result<(), Box<Diagnostic>> {
    let target = project_dir.join("docxwright.toml");
    let display = target.display().to_string();
    let span = SourceSpan::new(&display, 1, 1);
    let serialized = toml::to_string_pretty(config).map_err(|err| {
        Box::new(Diagnostic::error(
            "E0006",
            &span,
            "",
            format!("序列化 docxwright.toml 失败: {err}"),
            "请检查覆盖键名与值是否包含非法字符。",
        ))
    })?;
    let tmp_path = target.with_file_name(format!(".docxwright.toml.{}.tmp", std::process::id()));
    {
        let mut file = File::create(&tmp_path).map_err(|err| {
            Box::new(Diagnostic::error(
                "E0006",
                &span,
                "",
                format!("创建临时配置文件失败: {err}"),
                "请检查项目目录写权限。",
            ))
        })?;
        file.write_all(serialized.as_bytes()).map_err(|err| {
            let _ = fs::remove_file(&tmp_path);
            Box::new(Diagnostic::error(
                "E0006",
                &span,
                "",
                format!("写入临时配置文件失败: {err}"),
                "请检查磁盘空间与写权限。",
            ))
        })?;
        file.sync_all().map_err(|err| {
            let _ = fs::remove_file(&tmp_path);
            Box::new(Diagnostic::error(
                "E0006",
                &span,
                "",
                format!("刷新临时配置文件失败: {err}"),
                "请重试或检查磁盘状态。",
            ))
        })?;
    }
    fs::rename(&tmp_path, &target).map_err(|err| {
        let _ = fs::remove_file(&tmp_path);
        Box::new(Diagnostic::error(
            "E0006",
            &span,
            "",
            format!("原子替换 docxwright.toml 失败: {err}"),
            "请确认配置文件未被其他程序独占锁定。",
        ))
    })?;
    Ok(())
}

fn collect_affected_by_roles(doc: &Document, roles: &[SemanticRole]) -> Vec<AffectedNode> {
    doc.iter_all_blocks()
        .into_iter()
        .filter(|b| roles.contains(&b.role) && !matches!(b.kind, dw_model::BlockKind::Slot { .. }))
        .map(block_to_affected)
        .collect()
}

fn block_to_affected(block: &Block) -> AffectedNode {
    AffectedNode {
        id: block.id.clone(),
        para_id: block.para_id.clone(),
        role: block.role,
        label: block.label.clone(),
        preview: truncate_preview(&block.plain_text(), 40),
        file: block.span.file.clone(),
        line: block.span.line,
        column: block.span.column,
    }
}

fn truncate_preview(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= max_chars {
        trimmed.to_string()
    } else {
        let mut out: String = trimmed.chars().take(max_chars).collect();
        out.push('…');
        out
    }
}

fn record_patch_sources(
    sources: &mut BTreeMap<String, RuleLayer>,
    role_key: &str,
    patch: &RoleStylePatch,
    layer: RuleLayer,
) {
    let pairs = [
        ("font.ascii", patch.font_ascii.is_some()),
        ("font.h_ansi", patch.font_h_ansi.is_some()),
        ("font.east_asia", patch.font_east_asia.is_some()),
        ("font.cs", patch.font_cs.is_some()),
        ("size", patch.size_half_pt.is_some()),
        ("bold", patch.bold.is_some()),
        ("italic", patch.italic.is_some()),
        ("small_caps", patch.small_caps.is_some()),
        ("color", patch.color.is_some()),
        ("alignment", patch.alignment.is_some()),
        ("space_before", patch.space_before.is_some()),
        ("space_after", patch.space_after.is_some()),
        ("line_spacing", patch.line_spacing.is_some()),
        ("first_line_indent", patch.first_line_indent.is_some()),
        ("left_indent", patch.left_indent.is_some()),
        ("right_indent", patch.right_indent.is_some()),
        ("keep_next", patch.keep_next.is_some()),
        ("widow_control", patch.widow_control.is_some()),
        ("numbering", patch.numbering.is_some()),
    ];
    for (prop, present) in pairs {
        if present {
            sources.insert(format!("{role_key}.{prop}"), layer);
        }
    }
}

fn find_override_line(raw_toml: &str, key: &str) -> Option<usize> {
    let mut in_overrides = false;
    for (idx, line) in raw_toml.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_overrides = trimmed == "[overrides]";
            continue;
        }
        if in_overrides && trimmed.contains(key) {
            return Some(idx + 1);
        }
    }
    None
}

fn levenshtein(a: &str, b: &str) -> usize {
    let a_chars: Vec<char> = a.chars().collect();
    let b_chars: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b_chars.len()).collect();
    let mut curr = vec![0; b_chars.len() + 1];
    for (i, &ac) in a_chars.iter().enumerate() {
        curr[0] = i + 1;
        for (j, &bc) in b_chars.iter().enumerate() {
            let cost = usize::from(ac != bc);
            curr[j + 1] = (prev[j + 1] + 1).min(curr[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[b_chars.len()]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse_markdown;
    use dw_model::{FontConfig, SCHEMA_VERSION};

    fn sample_doc() -> Document {
        let src =
            "# 引言 {#sec:intro}\n\n第一段正文。\n\n## 背景 {#sec:bg}\n\n### 局限 {#sec:limits}\n";
        let blocks = parse_markdown("01.md", src, 0).expect("parse ok");
        Document {
            schema_version: SCHEMA_VERSION.to_string(),
            title: "test".to_string(),
            language: "zh-CN".to_string(),
            blocks,
            footnotes: Vec::new(),
        }
    }

    #[test]
    fn ambiguous_targets_are_rejected_with_candidates_and_counts() {
        let doc = sample_doc();
        match resolve_style_target("小标题", &doc) {
            TargetResolution::Ambiguous { candidates, .. } => {
                assert!(candidates
                    .iter()
                    .any(|c| c.key == "heading.level2" && c.match_count == 1));
                assert!(candidates
                    .iter()
                    .any(|c| c.key == "heading.level3" && c.match_count == 1));
                assert!(!candidates.iter().any(|c| c.key == "heading.level1"));
            }
            other => panic!("expected ambiguous, got {other:?}"),
        }

        match resolve_style_target("题注", &doc) {
            TargetResolution::Ambiguous { candidates, .. } => {
                assert_eq!(candidates.len(), 2);
            }
            other => panic!("expected ambiguous caption, got {other:?}"),
        }
    }

    #[test]
    fn exact_role_group_and_node_targets_resolve() {
        let doc = sample_doc();
        assert_eq!(
            resolve_style_target("heading.level3", &doc),
            TargetResolution::Resolved(SemanticTarget::Role(SemanticRole::Heading3))
        );
        assert_eq!(
            resolve_style_target("三级标题", &doc),
            TargetResolution::Resolved(SemanticTarget::Role(SemanticRole::Heading3))
        );
        assert_eq!(
            resolve_style_target("caption", &doc),
            TargetResolution::Resolved(SemanticTarget::RoleGroup(vec![
                SemanticRole::CaptionFigure,
                SemanticRole::CaptionTable
            ]))
        );
        assert_eq!(
            resolve_style_target("#sec:intro", &doc),
            TargetResolution::Resolved(SemanticTarget::NodeLabel("sec:intro".to_string()))
        );
        assert!(matches!(
            resolve_style_target("heding.level2", &doc),
            TargetResolution::NotFound { suggestions, .. } if suggestions.contains(&"heading.level2".to_string())
        ));
    }

    #[test]
    fn rule_layers_merge_and_validate_with_line_numbers() {
        let doc = sample_doc();
        let mut cfg = ProjectConfig::sample("demo");
        cfg.overrides
            .insert("heading.level3.font.east_asia".into(), "KaiTi".into());
        cfg.overrides
            .insert("heading.level3.size".into(), "小四".into());
        cfg.overrides
            .insert("node.sec:intro.color".into(), "#1F4E79".into());
        cfg.overrides
            .insert("node.missing_lbl.bold".into(), "true".into());
        cfg.overrides
            .insert("body.color".into(), "not-a-color".into());

        let raw_toml = r#"[project]
title = "demo"

[overrides]
"body.color" = "not-a-color"
"#;

        let cli = vec![
            (
                "heading.level3.font.east_asia".to_string(),
                "FangSong".to_string(),
            ),
            ("page.columns".to_string(), "2".to_string()),
        ];

        let (resolved, diags) = resolve_styles(
            &cfg,
            "docxwright.toml",
            Some(raw_toml),
            None,
            &cli,
            Some(&doc),
        );

        assert_eq!(
            resolved.role(SemanticRole::Heading3).font_east_asia,
            "FangSong"
        );
        assert_eq!(resolved.role(SemanticRole::Heading3).size_half_pt, 24);
        assert_eq!(
            resolved.sources.get("heading.level3.font.east_asia"),
            Some(&RuleLayer::CliOverride)
        );
        assert_eq!(resolved.page.columns, 2);
        assert_eq!(
            resolved
                .node_patch(Some("sec:intro"), "sec:intro")
                .unwrap()
                .color,
            Some(RgbColor("1F4E79".to_string()))
        );
        assert!(diags.iter().any(|d| d.code == "W2001"));
        let color_err = diags
            .iter()
            .find(|d| d.code == "E2004")
            .expect("color error");
        assert_eq!(color_err.line, 5);
    }

    #[test]
    fn plan_style_change_lists_affected_nodes_and_canonicalizes() {
        let doc = sample_doc();
        let resolved = ResolvedStyles::defaults_with_fonts(&FontConfig::default());
        let plan = plan_style_change(&doc, &resolved, "heading.level2", "size", "四号", true)
            .expect("plan ok");
        assert_eq!(plan.affected_nodes.len(), 1);
        assert_eq!(plan.affected_nodes[0].label.as_deref(), Some("sec:bg"));
        let (k, v) = validate_and_canonicalize_plan(&plan).expect("valid");
        assert_eq!(k, "heading.level2.size");
        assert_eq!(v, "14pt");
    }
}
