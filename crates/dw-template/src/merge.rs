use dw_model::{
    Block, BlockKind, Diagnostic, Document, FontConfig, LengthValue, RequiredSlots,
    ResolvedPageConfig, ResolvedStyles, RoleStylePatch, RuleLayer, SemanticRole, Severity,
    SourceSpan, SpecialSlotKind, TemplateConflict, TemplateManifest,
};
use std::collections::BTreeSet;

/// Small twip rounding tolerance so `1in` (1440 twips) vs `2.54cm` (1440 twips)
/// or minor unit conversions do not trigger spurious conflicts.
const LENGTH_TOLERANCE_TWIPS: i32 = 2;

/// Compares a `.docx`-extracted manifest against a written author-guideline manifest
/// and reports every conflicting parameter with concrete suggestions.
pub fn detect_template_conflicts(
    from_docx: &TemplateManifest,
    from_guide: &TemplateManifest,
) -> Vec<TemplateConflict> {
    let mut conflicts = Vec::new();
    let mut next_id = 1usize;

    let mut push =
        |field: &str, docx_val: String, guide_val: String, message: String, suggestion: &str| {
            conflicts.push(TemplateConflict {
                id: format!("CONF-{next_id:03}"),
                severity: Severity::Warning,
                field: field.to_string(),
                from_docx: Some(docx_val),
                from_guide: Some(guide_val),
                message,
                suggestion: suggestion.to_string(),
                resolved: false,
            });
            next_id += 1;
        };

    if from_docx.page.size != from_guide.page.size {
        push(
            "page.size",
            from_docx.page.size.to_string(),
            from_guide.page.size.to_string(),
            format!(
                "纸张规格冲突：`.docx` 样稿为 `{}`，书面规范为 `{}`",
                from_docx.page.size, from_guide.page.size
            ),
            "请以目标刊物/学校最新投稿指南为准，在 `template.toml` 的 `[page].size` 中显式锁定。",
        );
    }

    if from_docx.page.columns != from_guide.page.columns {
        push(
            "page.columns",
            from_docx.page.columns.to_string(),
            from_guide.page.columns.to_string(),
            format!(
                "分栏数冲突：`.docx` 样稿为 {} 栏，书面规范为 {} 栏",
                from_docx.page.columns, from_guide.page.columns
            ),
            "请确认投稿阶段要求（初审单栏 vs 终稿双栏），并在 `[page].columns` 显式确认。",
        );
    }

    if (from_docx.page.columns > 1 || from_guide.page.columns > 1)
        && lengths_differ(from_docx.page.column_gap, from_guide.page.column_gap)
    {
        push(
            "page.column_gap",
            from_docx.page.column_gap.to_string(),
            from_guide.page.column_gap.to_string(),
            format!(
                "栏间距冲突：`.docx` 样稿为 `{}`，书面规范为 `{}`",
                from_docx.page.column_gap, from_guide.page.column_gap
            ),
            "建议在 `[page].column_gap` 显式确认栏间距。",
        );
    }

    let margin_pairs = [
        (
            "page.margins.top",
            from_docx.page.margins.top,
            from_guide.page.margins.top,
        ),
        (
            "page.margins.bottom",
            from_docx.page.margins.bottom,
            from_guide.page.margins.bottom,
        ),
        (
            "page.margins.left",
            from_docx.page.margins.left,
            from_guide.page.margins.left,
        ),
        (
            "page.margins.right",
            from_docx.page.margins.right,
            from_guide.page.margins.right,
        ),
    ];
    for (field, docx_m, guide_m) in margin_pairs {
        if lengths_differ(docx_m, guide_m) {
            push(
                field,
                docx_m.to_string(),
                guide_m.to_string(),
                format!("页边距 `{field}` 冲突：`.docx` 为 `{docx_m}`，书面规范为 `{guide_m}`"),
                "请核对最新版官方指南与模板版本，避免沿用旧版页边距。",
            );
        }
    }

    if from_docx.page.line_numbers != from_guide.page.line_numbers {
        push(
            "page.line_numbers",
            from_docx.page.line_numbers.to_string(),
            from_guide.page.line_numbers.to_string(),
            format!(
                "行号开关冲突：`.docx` 样稿为 `{}`，书面规范为 `{}`",
                from_docx.page.line_numbers, from_guide.page.line_numbers
            ),
            "若投稿要求审稿阶段连续行号，请在 `[page].line_numbers = true` 中显式开启。",
        );
    }

    if from_docx.page.different_first_page != from_guide.page.different_first_page {
        push(
            "page.different_first_page",
            from_docx.page.different_first_page.to_string(),
            from_guide.page.different_first_page.to_string(),
            format!(
                "首页不同设置冲突：`.docx` 为 `{}`，书面规范为 `{}`",
                from_docx.page.different_first_page, from_guide.page.different_first_page
            ),
            "请确认封面或首页是否需要隐藏页眉/页脚。",
        );
    }

    if from_docx.page.even_odd_headers != from_guide.page.even_odd_headers {
        push(
            "page.even_odd_headers",
            from_docx.page.even_odd_headers.to_string(),
            from_guide.page.even_odd_headers.to_string(),
            format!(
                "奇偶页页眉设置冲突：`.docx` 为 `{}`，书面规范为 `{}`",
                from_docx.page.even_odd_headers, from_guide.page.even_odd_headers
            ),
            "请核对刊物是否要求奇偶页交替页眉。",
        );
    }

    if !from_docx
        .fonts
        .ascii
        .eq_ignore_ascii_case(&from_guide.fonts.ascii)
    {
        push(
            "fonts.ascii",
            from_docx.fonts.ascii.clone(),
            from_guide.fonts.ascii.clone(),
            format!(
                "西文字体冲突：`.docx` 为 `{}`，书面规范为 `{}`",
                from_docx.fonts.ascii, from_guide.fonts.ascii
            ),
            "请确认 `[fonts].ascii` 与本机已安装字体一致。",
        );
    }

    if !from_docx
        .fonts
        .east_asia
        .eq_ignore_ascii_case(&from_guide.fonts.east_asia)
    {
        push(
            "fonts.east_asia",
            from_docx.fonts.east_asia.clone(),
            from_guide.fonts.east_asia.clone(),
            format!(
                "中文字体冲突：`.docx` 为 `{}`，书面规范为 `{}`",
                from_docx.fonts.east_asia, from_guide.fonts.east_asia
            ),
            "请确认 `[fonts].east_asia` 与本机已安装字体一致。",
        );
    }

    if from_docx.fonts.body_size_half_pt != from_guide.fonts.body_size_half_pt {
        push(
            "fonts.body_size_half_pt",
            dw_model::format_half_pt(from_docx.fonts.body_size_half_pt),
            dw_model::format_half_pt(from_guide.fonts.body_size_half_pt),
            format!(
                "正文字号冲突：`.docx` 为 `{}`，书面规范为 `{}`",
                dw_model::format_half_pt(from_docx.fonts.body_size_half_pt),
                dw_model::format_half_pt(from_guide.fonts.body_size_half_pt)
            ),
            "请依据最新投稿指南锁定 `[fonts].body_size_half_pt`。",
        );
    }

    let role_keys: BTreeSet<&str> = from_docx
        .styles
        .keys()
        .chain(from_guide.styles.keys())
        .map(String::as_str)
        .collect();
    for key in role_keys {
        if let (Some(a), Some(b)) = (from_docx.styles.get(key), from_guide.styles.get(key)) {
            compare_style_patches(key, a, b, &mut push);
        }
    }

    if (from_docx.styles.contains_key("caption.figure")
        || from_docx.styles.contains_key("caption.table"))
        && from_docx.captions.size_half_pt != from_guide.captions.size_half_pt
    {
        push(
            "captions.size_half_pt",
            dw_model::format_half_pt(from_docx.captions.size_half_pt),
            dw_model::format_half_pt(from_guide.captions.size_half_pt),
            format!(
                "题注字号冲突：`.docx` 为 `{}`，书面规范为 `{}`",
                dw_model::format_half_pt(from_docx.captions.size_half_pt),
                dw_model::format_half_pt(from_guide.captions.size_half_pt)
            ),
            "请确认 `[captions].size_half_pt` 与 `[styles.caption.*]` 保持一致。",
        );
    }

    conflicts
}

fn compare_style_patches(
    role_key: &str,
    a: &RoleStylePatch,
    b: &RoleStylePatch,
    push: &mut impl FnMut(&str, String, String, String, &str),
) {
    if let (Some(ref va), Some(ref vb)) = (&a.font_ascii, &b.font_ascii) {
        if !va.eq_ignore_ascii_case(vb) {
            push(
                &format!("styles.{role_key}.font_ascii"),
                va.clone(),
                vb.clone(),
                format!("样式 `{role_key}` 西文字体冲突：`.docx` 为 `{va}`，书面规范为 `{vb}`"),
                "请确认该语义角色的目标字体。",
            );
        }
    }
    if let (Some(ref va), Some(ref vb)) = (&a.font_east_asia, &b.font_east_asia) {
        if !va.eq_ignore_ascii_case(vb) {
            push(
                &format!("styles.{role_key}.font_east_asia"),
                va.clone(),
                vb.clone(),
                format!("样式 `{role_key}` 中文字体冲突：`.docx` 为 `{va}`，书面规范为 `{vb}`"),
                "请确认该语义角色的中文字体。",
            );
        }
    }
    if let (Some(va), Some(vb)) = (a.size_half_pt, b.size_half_pt) {
        if va != vb {
            push(
                &format!("styles.{role_key}.size_half_pt"),
                dw_model::format_half_pt(va),
                dw_model::format_half_pt(vb),
                format!(
                    "样式 `{role_key}` 字号冲突：`.docx` 为 `{}`，书面规范为 `{}`",
                    dw_model::format_half_pt(va),
                    dw_model::format_half_pt(vb)
                ),
                "请核对最新版指南要求并显式写入 `template.toml`。",
            );
        }
    }
    if let (Some(va), Some(vb)) = (a.bold, b.bold) {
        if va != vb {
            push(
                &format!("styles.{role_key}.bold"),
                va.to_string(),
                vb.to_string(),
                format!("样式 `{role_key}` 加粗属性冲突：`.docx` 为 `{va}`，书面规范为 `{vb}`"),
                "请在 `template.toml` 中明确是否加粗。",
            );
        }
    }
    if let (Some(va), Some(vb)) = (a.italic, b.italic) {
        if va != vb {
            push(
                &format!("styles.{role_key}.italic"),
                va.to_string(),
                vb.to_string(),
                format!("样式 `{role_key}` 斜体属性冲突：`.docx` 为 `{va}`，书面规范为 `{vb}`"),
                "请在 `template.toml` 中明确是否斜体。",
            );
        }
    }
    if let (Some(va), Some(vb)) = (a.small_caps, b.small_caps) {
        if va != vb {
            push(
                &format!("styles.{role_key}.small_caps"),
                va.to_string(),
                vb.to_string(),
                format!("样式 `{role_key}` 小型大写字母冲突：`.docx` 为 `{va}`，书面规范为 `{vb}`"),
                "请在 `template.toml` 中明确 `small_caps` 设置。",
            );
        }
    }
    if let (Some(va), Some(vb)) = (a.alignment, b.alignment) {
        if va != vb {
            push(
                &format!("styles.{role_key}.alignment"),
                va.to_string(),
                vb.to_string(),
                format!("样式 `{role_key}` 对齐方式冲突：`.docx` 为 `{va}`，书面规范为 `{vb}`"),
                "请在 `template.toml` 中明确对齐方式。",
            );
        }
    }
    if let (Some(va), Some(vb)) = (a.space_before, b.space_before) {
        if lengths_differ(va, vb) {
            push(
                &format!("styles.{role_key}.space_before"),
                va.to_string(),
                vb.to_string(),
                format!("样式 `{role_key}` 段前距冲突：`.docx` 为 `{va}`，书面规范为 `{vb}`"),
                "请在 `template.toml` 中确认段前间距。",
            );
        }
    }
    if let (Some(va), Some(vb)) = (a.space_after, b.space_after) {
        if lengths_differ(va, vb) {
            push(
                &format!("styles.{role_key}.space_after"),
                va.to_string(),
                vb.to_string(),
                format!("样式 `{role_key}` 段后距冲突：`.docx` 为 `{va}`，书面规范为 `{vb}`"),
                "请在 `template.toml` 中确认段后间距。",
            );
        }
    }
    if let (Some(va), Some(vb)) = (a.line_spacing, b.line_spacing) {
        if va != vb {
            push(
                &format!("styles.{role_key}.line_spacing"),
                va.to_string(),
                vb.to_string(),
                format!("样式 `{role_key}` 行距冲突：`.docx` 为 `{va}`，书面规范为 `{vb}`"),
                "请在 `template.toml` 中确认行距。",
            );
        }
    }
    if let (Some(va), Some(vb)) = (a.numbering, b.numbering) {
        if va != vb {
            push(
                &format!("styles.{role_key}.numbering"),
                va.to_string(),
                vb.to_string(),
                format!("样式 `{role_key}` 编号规则冲突：`.docx` 为 `{va}`，书面规范为 `{vb}`"),
                "请在 `template.toml` 中明确标题编号风格。",
            );
        }
    }
}

fn lengths_differ(a: LengthValue, b: LengthValue) -> bool {
    (a.twips - b.twips).abs() > LENGTH_TOLERANCE_TWIPS
}

/// Merges `.docx`-extracted rules with a written guide manifest and returns both the merged
/// manifest and every detected conflict.
///
/// Semantic sections not encoded in Word styles (`captions.figure_position`, `tables`,
/// `citations`, `footnotes`, `required_slots`, `blind`) are always carried from `from_guide`.
pub fn merge_template_rules(
    from_docx: &TemplateManifest,
    from_guide: &TemplateManifest,
    prefer_guide: bool,
) -> (TemplateManifest, Vec<TemplateConflict>) {
    let conflicts = detect_template_conflicts(from_docx, from_guide);

    let mut styles = from_docx.styles.clone();
    for (role_key, guide_patch) in &from_guide.styles {
        let entry = styles.entry(role_key.clone()).or_default();
        if prefer_guide {
            entry.merge_from(guide_patch);
        } else {
            let mut merged = guide_patch.clone();
            merged.merge_from(entry);
            *entry = merged;
        }
    }

    let (page, fonts) = if prefer_guide {
        let mut page = from_guide.page.clone();
        if page.header_footer == Default::default() {
            page.header_footer = from_docx.page.header_footer.clone();
        }
        (page, from_guide.fonts.clone())
    } else {
        let mut page = from_docx.page.clone();
        if page.page_limit.is_none() {
            page.page_limit = from_guide.page.page_limit;
        }
        (page, from_docx.fonts.clone())
    };

    let merged = TemplateManifest {
        schema_version: from_guide.schema_version.clone(),
        meta: from_guide.meta.clone(),
        page,
        fonts,
        styles,
        captions: from_guide.captions.clone(),
        tables: from_guide.tables.clone(),
        citations: from_guide.citations.clone(),
        footnotes: from_guide.footnotes.clone(),
        required_slots: from_guide.required_slots.clone(),
        blind: from_guide.blind.clone(),
        shell_path: from_guide
            .shell_path
            .clone()
            .or_else(|| from_docx.shell_path.clone()),
    };

    (merged, conflicts)
}

/// Applies a `TemplateManifest` onto default `ResolvedStyles` with `RuleLayer::Template` provenance.
pub fn apply_template_to_styles(
    template: &TemplateManifest,
    base_fonts: Option<&FontConfig>,
) -> ResolvedStyles {
    let fonts = base_fonts.unwrap_or(&template.fonts);
    let mut resolved = ResolvedStyles::defaults_with_fonts(fonts);
    resolved.page = ResolvedPageConfig {
        paper_size: template.page.size,
        margins: template.page.margins,
        columns: template.page.columns.max(1),
        column_gap: template.page.column_gap,
        line_numbers: template.page.line_numbers,
        page_limit: template.page.page_limit,
    };

    for page_key in [
        "page.size",
        "page.margins.top",
        "page.margins.bottom",
        "page.margins.left",
        "page.margins.right",
        "page.columns",
        "page.column_gap",
        "page.line_numbers",
    ] {
        resolved
            .sources
            .insert(page_key.to_string(), RuleLayer::Template);
    }

    for (role_key, patch) in &template.styles {
        if let Some(role) = SemanticRole::from_key(role_key) {
            if let Some(style) = resolved.roles.get_mut(&role) {
                style.apply_patch(patch);
                resolved
                    .sources
                    .insert(role_key.clone(), RuleLayer::Template);
            }
        }
    }

    resolved
}

/// Validates that a `Document` contains all structural slots required by a template.
/// Missing slots emit error `E4010`; present-but-empty slots emit warning `W4110`.
pub fn check_required_slots(doc: &Document, required_slots: &RequiredSlots) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    let doc_span = doc
        .blocks
        .first()
        .map(|b| b.span.clone())
        .unwrap_or_else(|| SourceSpan::new("manuscript", 1, 1));
    let all_blocks = doc.iter_all_blocks();

    for raw_slot in &required_slots.sections {
        let slot = raw_slot.trim();
        if slot.is_empty() {
            continue;
        }
        let norm = normalize_slot_name(slot);
        match find_slot_status(doc, &all_blocks, &norm) {
            SlotStatus::PresentNonEmpty => {}
            SlotStatus::PresentEmpty(span) => {
                diagnostics.push(Diagnostic::warning(
                    "W4110",
                    &span,
                    slot,
                    format!("必选结构槽位 `{slot}` 已声明但内容为空"),
                    format!("请在 `{slot}` 对应区块内补充实质内容，或移除空占位。"),
                ));
            }
            SlotStatus::Missing => {
                let suggestion = slot_suggestion(&norm, slot);
                diagnostics.push(Diagnostic::error(
                    "E4010",
                    &doc_span,
                    slot,
                    format!("缺少模板要求的必选结构槽位 `{slot}`"),
                    suggestion,
                ));
            }
        }
    }

    diagnostics
}

enum SlotStatus {
    PresentNonEmpty,
    PresentEmpty(SourceSpan),
    Missing,
}

fn normalize_slot_name(name: &str) -> String {
    match name.trim().to_ascii_lowercase().as_str() {
        "acknowledgement" | "acknowledgements" | "acknowledgment" => "acknowledgments".to_string(),
        "biography" | "bio" | "author_bio" | "author-bio" => "biographies".to_string(),
        "reference" | "bibliography" => "references".to_string(),
        "highlight" => "highlights".to_string(),
        other => other.to_string(),
    }
}

fn find_slot_status(doc: &Document, blocks: &[&Block], norm: &str) -> SlotStatus {
    if norm == "footnotes" {
        let has_defs = !doc.footnotes.is_empty()
            || blocks.iter().any(|b| match &b.kind {
                BlockKind::FootnoteDefinitions(defs) => !defs.is_empty(),
                _ => false,
            });
        return if has_defs {
            SlotStatus::PresentNonEmpty
        } else {
            SlotStatus::Missing
        };
    }

    let mut empty_span: Option<SourceSpan> = None;

    for block in blocks {
        match &block.kind {
            BlockKind::Slot {
                slot_kind,
                children,
                ..
            } => {
                if normalize_slot_name(slot_kind.as_str()) == norm {
                    let has_content = !children.is_empty() || !block.inlines.is_empty();
                    if has_content {
                        return SlotStatus::PresentNonEmpty;
                    }
                    empty_span.get_or_insert_with(|| block.span.clone());
                }
            }
            BlockKind::BibliographyPlaceholder { .. } if norm == "references" => {
                return SlotStatus::PresentNonEmpty;
            }
            BlockKind::TocPlaceholder { .. } if norm == "toc" => {
                return SlotStatus::PresentNonEmpty;
            }
            BlockKind::Heading { .. } => {
                let text = block.plain_text().trim().to_ascii_lowercase();
                if heading_matches_slot(&text, &block.plain_text(), norm) {
                    return SlotStatus::PresentNonEmpty;
                }
            }
            _ => {
                if role_matches_slot(block.role, norm) {
                    if !block.plain_text().trim().is_empty() {
                        return SlotStatus::PresentNonEmpty;
                    }
                    empty_span.get_or_insert_with(|| block.span.clone());
                }
            }
        }
    }

    if let Some(span) = empty_span {
        SlotStatus::PresentEmpty(span)
    } else {
        SlotStatus::Missing
    }
}

fn role_matches_slot(role: SemanticRole, norm: &str) -> bool {
    match norm {
        "abstract" => role == SemanticRole::Abstract,
        "highlights" => role == SemanticRole::Highlights,
        "credit" => role == SemanticRole::Credit,
        "acknowledgments" => role == SemanticRole::Acknowledgments,
        "biographies" => role == SemanticRole::Biographies,
        "references" => role == SemanticRole::Bibliography,
        _ => false,
    }
}

fn heading_matches_slot(lower: &str, original: &str, norm: &str) -> bool {
    match norm {
        "abstract" => lower.contains("abstract") || original.contains("摘要"),
        "highlights" => lower.contains("highlights") || original.contains("研究亮点"),
        "credit" => {
            lower.contains("credit")
                || lower.contains("author contribution")
                || original.contains("作者贡献")
        }
        "acknowledgments" => {
            lower.contains("acknowledgment")
                || lower.contains("acknowledgement")
                || original.contains("致谢")
        }
        "biographies" => {
            lower.contains("biograph")
                || lower.contains("author bio")
                || original.contains("作者简介")
        }
        "references" => {
            lower.contains("reference")
                || lower.contains("bibliography")
                || original.contains("参考文献")
        }
        other => lower == other,
    }
}

fn slot_suggestion(norm: &str, raw: &str) -> String {
    match norm {
        "references" => {
            "请在底稿末尾添加 `::: references` 占位符并配置 `[project].bibliography`。".to_string()
        }
        "toc" => "请在底稿中添加 `::: toc {max-level=3}` 占位符。".to_string(),
        "abstract" | "highlights" | "credit" | "acknowledgments" | "biographies" => {
            format!("请在底稿中添加 `::: {norm}\\n...\\n:::` 语义容器。")
        }
        _ => {
            let _ = SpecialSlotKind::Custom(raw.to_string());
            format!("请在底稿中添加 `::: {raw}\\n...\\n:::` 或对应标题章节。")
        }
    }
}
