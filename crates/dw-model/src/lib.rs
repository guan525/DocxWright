pub mod academic;
pub mod config;
pub mod diagnostic;
pub mod document;
pub mod sync;
pub mod template;

/// Frozen IR and schema version for Phase 2-4 parallel development.
pub const SCHEMA_VERSION: &str = "1.0";

/// Strips a single leading UTF-8 BOM (`\u{FEFF}`) commonly written by Windows editors.
pub fn strip_utf8_bom(s: &str) -> &str {
    s.strip_prefix('\u{FEFF}').unwrap_or(s)
}

pub use academic::{
    BibliographyFormat, CitationBracketMode, CitationGroup, CitationItem,
    CitationLanguagePostProcess, CrossRef, CrossRefTargetKind, DisplayMathBlock,
    ExternalCitationField, ExternalCitationVendor, FigureBlock, FootnoteDef, FootnoteNumberFormat,
    FootnoteRef, FootnoteRestartMode, ImagePreflightReport, InlineMath, MathDisplayMode,
    MathFallbackPolicy, OmmlConversionResult, TableBlock, TableCell, TableColumnSpec,
    TableDataSource, TableRow, TableStyleKind, TableVerticalAlign,
};
pub use config::{
    format_half_pt, parse_font_size_half_pt, AffectedNode, BuildConfig, FontConfig,
    HeadingNumbering, IndentValue, LengthValue, LineSpacing, Margins, PageNumberFormat, PaperSize,
    ProjectConfig, ProjectMeta, ResolvedPageConfig, ResolvedStyles, RgbColor, RoleStyle,
    RoleStylePatch, RuleLayer, SemanticTarget, StyleChangePlan, TargetCandidate, TargetResolution,
    TextAlignment,
};
pub use diagnostic::{Diagnostic, Severity, SourceSpan};
pub use document::{
    deterministic_para_id, ensure_unique_para_ids, Block, BlockKind, Document, InlineNode,
    RunStyle, SemanticRole, SpecialSlotKind, TextRun,
};
pub use sync::{
    AlignmentMatch, AlignmentStrategy, BaselineSnapshot, BlockAnchorMapping, ConflictReason,
    MergeConflict, PageDiffResult, PageFingerprint, PageImageArtifact, PageRange,
    PageRenderRequest, ResponseLetterEntry, RevisionKind, SyncResult, SyncTodoItem, TodoStatus,
    TrackedRevision, VisualQaReport, WordComOptions, WordComment,
};
pub use template::{
    BlindConfig, CaptionPosition, CaptionRules, CitationRules, FootnoteRules, HeaderFooterConfig,
    PageTemplateConfig, RequiredSlots, SectionBreakKind, SectionBreakSpec, TableRules,
    TemplateConflict, TemplateInspectionReport, TemplateManifest, TemplateMeta, TemplatePackage,
};

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn para_id_is_valid_word_hex_and_deduplicated() {
        let id = deterministic_para_id("sec:intro", 0);
        assert_eq!(id.len(), 8);
        let value = u32::from_str_radix(&id, 16).expect("valid hex");
        assert!(value > 0 && value < 0x8000_0000);
        assert_eq!(id, deterministic_para_id("sec:intro", 0));
        assert_ne!(id, deterministic_para_id("sec:intro", 1));

        let mut blocks = vec![
            Block {
                id: "b1".to_string(),
                para_id: id.clone(),
                role: SemanticRole::Body,
                kind: BlockKind::Paragraph,
                label: None,
                inlines: vec![InlineNode::plain("a")],
                span: SourceSpan::new("01.md", 1, 1),
            },
            Block {
                id: "b2".to_string(),
                para_id: id.clone(),
                role: SemanticRole::Abstract,
                kind: BlockKind::Slot {
                    slot_kind: SpecialSlotKind::Abstract,
                    lang: Some("zh".to_string()),
                    blind_hide: false,
                    children: vec![Block {
                        id: "b3".to_string(),
                        para_id: "FFFFFFFF".to_string(), // invalid Word range
                        role: SemanticRole::Abstract,
                        kind: BlockKind::Paragraph,
                        label: None,
                        inlines: vec![InlineNode::plain("nested")],
                        span: SourceSpan::new("01.md", 3, 1),
                    }],
                },
                label: None,
                inlines: Vec::new(),
                span: SourceSpan::new("01.md", 2, 1),
            },
        ];
        ensure_unique_para_ids(&mut blocks);
        let p1 = &blocks[0].para_id;
        let p2 = &blocks[1].para_id;
        let p3 = match &blocks[1].kind {
            BlockKind::Slot { children, .. } => &children[0].para_id,
            _ => panic!("expected slot"),
        };
        assert_ne!(p1, p2);
        assert_ne!(p1, p3);
        assert_ne!(p2, p3);
        for p in [p1, p2, p3] {
            let v = u32::from_str_radix(p, 16).unwrap();
            assert!(v > 0 && v < 0x8000_0000);
        }
    }

    #[test]
    fn semantic_roles_round_trip() {
        for &role in SemanticRole::all_style_roles() {
            assert_eq!(SemanticRole::from_key(role.key()), Some(role));
        }
        assert_eq!(
            SemanticRole::from_heading_level(1),
            Some(SemanticRole::Heading1)
        );
        assert_eq!(SemanticRole::from_heading_level(7), None);
        assert_eq!(SemanticRole::Heading3.style_id(), "Heading3");
        assert_eq!(SemanticRole::Body.key(), "body");
    }

    #[test]
    fn typography_value_parsers_enforce_units_and_bounds() {
        assert_eq!(LengthValue::parse("12pt").unwrap().twips, 240);
        assert_eq!(LengthValue::parse("1in").unwrap().twips, 1440);
        assert!(LengthValue::parse("12").is_err());

        assert_eq!(IndentValue::parse("2ch").unwrap(), IndentValue::Chars(200));
        assert_eq!(
            IndentValue::parse("24pt").unwrap(),
            IndentValue::Length(LengthValue::from_twips(480))
        );
        assert!(IndentValue::parse("99ch").is_err());

        assert_eq!(
            LineSpacing::parse("1.5x").unwrap(),
            LineSpacing::Multiple { lines_240ths: 360 }
        );
        assert_eq!(
            LineSpacing::parse("exact:20pt").unwrap(),
            LineSpacing::Exact { twips: 400 }
        );
        assert!(LineSpacing::parse("0.1").is_err());

        assert_eq!(RgbColor::parse("#1a2b3c").unwrap().as_str(), "1A2B3C");
        assert!(RgbColor::parse("red").is_err());

        assert_eq!(parse_font_size_half_pt("小四").unwrap(), 24);
        assert_eq!(parse_font_size_half_pt("10.5pt").unwrap(), 21);
        assert!(parse_font_size_half_pt("200pt").is_err());
    }

    #[test]
    fn default_resolved_styles_contains_every_role() {
        let styles = ResolvedStyles::defaults_with_fonts(&FontConfig::default());
        for &role in SemanticRole::all_style_roles() {
            assert!(styles.roles.contains_key(&role), "missing role {role:?}");
        }
        assert_eq!(styles.page.paper_size, PaperSize::A4);
        assert_eq!(styles.page.columns, 1);
    }

    #[test]
    fn phase2_to_4_contracts_construct_cleanly() {
        let span = SourceSpan::new("01.md", 10, 1);
        let table = TableBlock {
            label: Some("tbl:main".to_string()),
            style: TableStyleKind::ThreeLine,
            repeat_header: true,
            header_rows: vec![TableRow {
                is_header: true,
                cant_split: true,
                cells: vec![TableCell {
                    col_span: 2,
                    row_span: 1,
                    align: Some(TextAlignment::Center),
                    valign: TableVerticalAlign::Center,
                    bold: true,
                    underline: false,
                    shading: None,
                    inlines: vec![InlineNode::plain("指标")],
                    span: span.clone(),
                }],
            }],
            ..TableBlock::default()
        };
        assert_eq!(table.header_rows[0].cells[0].col_span, 2);

        let math = DisplayMathBlock {
            label: Some("eq:loss".to_string()),
            latex: r"\mathcal{L}(\theta)".to_string(),
            numbered: true,
            custom_number: None,
            fallback_policy: MathFallbackPolicy::StrictError,
        };
        assert_eq!(math.fallback_policy, MathFallbackPolicy::StrictError);

        let ext = ExternalCitationField {
            vendor: ExternalCitationVendor::Zotero,
            instr_text: "ADDIN ZOTERO_ITEM CSL_CITATION {}".to_string(),
            part_name: "word/document.xml".to_string(),
            para_id: Some("00000001".to_string()),
            raw_preview: "[1]".to_string(),
        };
        assert_eq!(ext.vendor, ExternalCitationVendor::Zotero);

        let manifest = TemplateManifest {
            schema_version: SCHEMA_VERSION.to_string(),
            meta: TemplateMeta {
                slug: "synthetic-ieee".to_string(),
                name: "Synthetic Two-Column".to_string(),
                ..TemplateMeta::default()
            },
            page: PageTemplateConfig {
                size: PaperSize::Letter,
                columns: 2,
                ..PageTemplateConfig::default()
            },
            fonts: FontConfig::default(),
            styles: BTreeMap::new(),
            captions: CaptionRules::default(),
            tables: TableRules::default(),
            citations: CitationRules::default(),
            footnotes: FootnoteRules::default(),
            required_slots: RequiredSlots {
                sections: vec!["abstract".to_string(), "references".to_string()],
            },
            blind: BlindConfig::default(),
            shell_path: None,
        };
        assert_eq!(manifest.page.columns, 2);

        let qa = VisualQaReport {
            pdf_path: Some("output/qa_pages/current.pdf".to_string()),
            diff: PageDiffResult {
                total_pages_before: Some(10),
                total_pages_after: 10,
                full_render_required: false,
                reason: "only page 4 hash changed".to_string(),
                ranges_to_render: vec![PageRange {
                    start_page: 3,
                    end_page: 5,
                }],
            },
            pages: vec![PageImageArtifact {
                page_number: 4,
                png_path: "output/qa_pages/page-004.png".to_string(),
                width_px: 1240,
                height_px: 1754,
                re_rendered: true,
            }],
            elapsed_ms: 850,
            warnings: Vec::new(),
        };
        assert!(!qa.diff.full_render_required);

        let sync = SyncResult {
            conflicts: vec![MergeConflict {
                block_id: "blk-0001".to_string(),
                para_id: Some("00000001".to_string()),
                span: Some(span),
                reason: ConflictReason::BothModifiedSameBlock,
                confidence_bp: 9800,
                base_text: Some("base".to_string()),
                source_text: Some("src".to_string()),
                word_text: Some("word".to_string()),
                suggestion: "请人工选择保留底稿或 Word 修订。".to_string(),
            }],
            ..SyncResult::default()
        };
        assert_eq!(sync.conflicts.len(), 1);

        let json_sync = serde_json::to_string(&sync).expect("serialize SyncResult");
        let parsed_sync: SyncResult = serde_json::from_str(&json_sync).expect("deserialize");
        assert_eq!(parsed_sync, sync);

        let json_qa = serde_json::to_string(&qa).expect("serialize VisualQaReport");
        let parsed_qa: VisualQaReport = serde_json::from_str(&json_qa).expect("deserialize");
        assert_eq!(parsed_qa, qa);

        let json_manifest = serde_json::to_string(&manifest).expect("serialize TemplateManifest");
        let parsed_manifest: TemplateManifest =
            serde_json::from_str(&json_manifest).expect("deserialize");
        assert_eq!(parsed_manifest, manifest);

        let legacy_toml = r#"
[project]
title = "Legacy Phase 0 Paper"
language = "zh-CN"
manuscript_dir = "manuscript"

[build]
output = "output/current.docx"
embed_anchors = true

[fonts]
ascii = "Times New Roman"
east_asia = "SimSun"
body_size_half_pt = 24

[overrides]
"heading.level3.font.east_asia" = "SimHei"
"#;
        let cfg: ProjectConfig = toml::from_str(legacy_toml).expect("parse legacy Phase 0 toml");
        assert_eq!(cfg.project.title, "Legacy Phase 0 Paper");
        assert!(!cfg.project.blind_mode);
        assert!(!cfg.build.refresh_fields);
        assert_eq!(
            cfg.overrides.get("heading.level3.font.east_asia"),
            Some(&"SimHei".to_string())
        );
    }
}
