use dw_model::{
    BlindConfig, CaptionPosition, CaptionRules, CitationBracketMode, CitationLanguagePostProcess,
    CitationRules, FontConfig, FootnoteRules, HeaderFooterConfig, HeadingNumbering, IndentValue,
    LengthValue, LineSpacing, Margins, PageTemplateConfig, PaperSize, RequiredSlots,
    RoleStylePatch, TableRules, TableStyleKind, TemplateManifest, TemplateMeta, TextAlignment,
    SCHEMA_VERSION,
};
use std::collections::BTreeMap;

/// Default metadata fields stripped during blind-review sanitization.
pub const DEFAULT_STRIP_METADATA_FIELDS: &[&str] = &[
    "dc:creator",
    "cp:lastModifiedBy",
    "dc:description",
    "dc:subject",
    "Company",
    "Manager",
];

/// Synthetic IEEE TPAMI-like preset manifest (pure code, no copyrighted files).
///
/// Key characteristics: Letter paper, compact two-column layout, uppercase Roman
/// Heading 1 numbering, figure captions below / table captions above, `[1], [5]`
/// separate bracket citation mode, and required `biographies` slot.
pub fn synthetic_ieee_tpami_manifest() -> TemplateManifest {
    let mut styles = BTreeMap::new();
    styles.insert(
        "heading.level1".to_string(),
        RoleStylePatch {
            font_ascii: Some("Times New Roman".to_string()),
            size_half_pt: Some(20), // 10pt
            bold: Some(true),
            small_caps: Some(true),
            alignment: Some(TextAlignment::Center),
            space_before: Some(LengthValue::from_pt(12.0)),
            space_after: Some(LengthValue::from_pt(4.0)),
            numbering: Some(HeadingNumbering::RomanUpper),
            keep_next: Some(true),
            ..RoleStylePatch::default()
        },
    );
    styles.insert(
        "heading.level2".to_string(),
        RoleStylePatch {
            font_ascii: Some("Times New Roman".to_string()),
            size_half_pt: Some(20), // 10pt
            bold: Some(false),
            italic: Some(true),
            alignment: Some(TextAlignment::Left),
            space_before: Some(LengthValue::from_pt(8.0)),
            space_after: Some(LengthValue::from_pt(3.0)),
            keep_next: Some(true),
            ..RoleStylePatch::default()
        },
    );
    styles.insert(
        "body".to_string(),
        RoleStylePatch {
            font_ascii: Some("Times New Roman".to_string()),
            size_half_pt: Some(20), // 10pt
            alignment: Some(TextAlignment::Both),
            line_spacing: Some(LineSpacing::multiple(264)), // 1.1x compact
            first_line_indent: Some(IndentValue::Length(LengthValue::from_in(0.14))),
            space_after: Some(LengthValue::from_pt(0.0)),
            ..RoleStylePatch::default()
        },
    );
    styles.insert(
        "caption.figure".to_string(),
        RoleStylePatch {
            font_ascii: Some("Times New Roman".to_string()),
            size_half_pt: Some(16), // 8pt
            alignment: Some(TextAlignment::Both),
            first_line_indent: Some(IndentValue::Length(LengthValue::from_twips(0))),
            ..RoleStylePatch::default()
        },
    );
    styles.insert(
        "caption.table".to_string(),
        RoleStylePatch {
            font_ascii: Some("Times New Roman".to_string()),
            size_half_pt: Some(16), // 8pt
            small_caps: Some(true),
            alignment: Some(TextAlignment::Center),
            first_line_indent: Some(IndentValue::Length(LengthValue::from_twips(0))),
            ..RoleStylePatch::default()
        },
    );

    TemplateManifest {
        schema_version: SCHEMA_VERSION.to_string(),
        meta: TemplateMeta {
            slug: "ieee-tpami-synthetic".to_string(),
            name: "IEEE TPAMI (Synthetic Preset)".to_string(),
            version: "0.1".to_string(),
            source_notes: "Synthetic layout specification approximating IEEE TPAMI guidelines; contains no official copyrighted assets.".to_string(),
            copyright_notice: None,
            languages: vec!["en-US".to_string()],
        },
        page: PageTemplateConfig {
            size: PaperSize::Letter,
            columns: 2,
            column_gap: LengthValue::from_in(0.2),
            margins: Margins {
                top: LengthValue::from_in(0.75),
                bottom: LengthValue::from_in(1.0),
                left: LengthValue::from_in(0.625),
                right: LengthValue::from_in(0.625),
                header: LengthValue::from_in(0.4),
                footer: LengthValue::from_in(0.5),
                gutter: LengthValue::from_twips(0),
            },
            line_numbers: false,
            line_number_restart: None,
            page_limit: Some(12),
            different_first_page: true,
            even_odd_headers: true,
            header_footer: HeaderFooterConfig::default(),
        },
        fonts: FontConfig {
            ascii: "Times New Roman".to_string(),
            east_asia: "SimSun".to_string(),
            body_size_half_pt: 20, // 10pt
        },
        styles,
        captions: CaptionRules {
            figure_position: CaptionPosition::Below,
            table_position: CaptionPosition::Above,
            figure_prefix: "Fig.".to_string(),
            table_prefix: "TABLE".to_string(),
            chapter_prefixed: false,
            size_half_pt: 16, // 8pt
        },
        tables: TableRules {
            default_style: TableStyleKind::ThreeLine,
            repeat_header: true,
            border_outer_eighth_pt: 12,
            border_inner_eighth_pt: 6,
            cell_padding_twips: 60,
        },
        citations: CitationRules {
            style: "ieee".to_string(),
            csl_path: None,
            bracket_mode: CitationBracketMode::Separate,
            language_post_process: CitationLanguagePostProcess {
                cjk_punctuation: false,
                ..CitationLanguagePostProcess::default()
            },
        },
        footnotes: FootnoteRules::default(),
        required_slots: RequiredSlots {
            sections: vec![
                "abstract".to_string(),
                "references".to_string(),
                "biographies".to_string(),
            ],
        },
        blind: BlindConfig {
            hidden_slots: vec!["acknowledgments".to_string(), "biographies".to_string()],
            strip_metadata_fields: DEFAULT_STRIP_METADATA_FIELDS
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            forbidden_keywords: Vec::new(),
        },
        shell_path: None,
    }
}

/// Synthetic Elsevier Neural Networks-like preset manifest (pure code, no copyrighted files).
///
/// Key characteristics: A4 paper, spacious single-column layout, continuous line numbers
/// (`line_numbers = true`), and required `highlights` + `credit` slots.
pub fn synthetic_elsevier_nn_manifest() -> TemplateManifest {
    let mut styles = BTreeMap::new();
    styles.insert(
        "heading.level1".to_string(),
        RoleStylePatch {
            font_ascii: Some("Times New Roman".to_string()),
            size_half_pt: Some(24), // 12pt
            bold: Some(true),
            alignment: Some(TextAlignment::Left),
            space_before: Some(LengthValue::from_pt(14.0)),
            space_after: Some(LengthValue::from_pt(6.0)),
            numbering: Some(HeadingNumbering::ArabicDot),
            keep_next: Some(true),
            ..RoleStylePatch::default()
        },
    );
    styles.insert(
        "heading.level2".to_string(),
        RoleStylePatch {
            font_ascii: Some("Times New Roman".to_string()),
            size_half_pt: Some(24), // 12pt
            bold: Some(false),
            italic: Some(true),
            alignment: Some(TextAlignment::Left),
            space_before: Some(LengthValue::from_pt(10.0)),
            space_after: Some(LengthValue::from_pt(4.0)),
            keep_next: Some(true),
            ..RoleStylePatch::default()
        },
    );
    styles.insert(
        "body".to_string(),
        RoleStylePatch {
            font_ascii: Some("Times New Roman".to_string()),
            size_half_pt: Some(24), // 12pt
            alignment: Some(TextAlignment::Left),
            line_spacing: Some(LineSpacing::multiple(360)), // 1.5x spacious
            first_line_indent: Some(IndentValue::Length(LengthValue::from_twips(0))),
            space_after: Some(LengthValue::from_pt(6.0)),
            ..RoleStylePatch::default()
        },
    );
    styles.insert(
        "caption.figure".to_string(),
        RoleStylePatch {
            font_ascii: Some("Times New Roman".to_string()),
            size_half_pt: Some(20), // 10pt
            alignment: Some(TextAlignment::Left),
            first_line_indent: Some(IndentValue::Length(LengthValue::from_twips(0))),
            ..RoleStylePatch::default()
        },
    );
    styles.insert(
        "caption.table".to_string(),
        RoleStylePatch {
            font_ascii: Some("Times New Roman".to_string()),
            size_half_pt: Some(20), // 10pt
            alignment: Some(TextAlignment::Left),
            first_line_indent: Some(IndentValue::Length(LengthValue::from_twips(0))),
            ..RoleStylePatch::default()
        },
    );

    TemplateManifest {
        schema_version: SCHEMA_VERSION.to_string(),
        meta: TemplateMeta {
            slug: "elsevier-nn-synthetic".to_string(),
            name: "Elsevier Neural Networks (Synthetic Preset)".to_string(),
            version: "0.1".to_string(),
            source_notes: "Synthetic layout specification approximating Elsevier Neural Networks guidelines; contains no official copyrighted assets.".to_string(),
            copyright_notice: None,
            languages: vec!["en-US".to_string()],
        },
        page: PageTemplateConfig {
            size: PaperSize::A4,
            columns: 1,
            column_gap: LengthValue::from_twips(425),
            margins: Margins {
                top: LengthValue::from_cm(2.54),
                bottom: LengthValue::from_cm(2.54),
                left: LengthValue::from_cm(2.54),
                right: LengthValue::from_cm(2.54),
                header: LengthValue::from_cm(1.25),
                footer: LengthValue::from_cm(1.25),
                gutter: LengthValue::from_twips(0),
            },
            line_numbers: true,
            line_number_restart: Some("continuous".to_string()),
            page_limit: None,
            different_first_page: false,
            even_odd_headers: false,
            header_footer: HeaderFooterConfig::default(),
        },
        fonts: FontConfig {
            ascii: "Times New Roman".to_string(),
            east_asia: "SimSun".to_string(),
            body_size_half_pt: 24, // 12pt
        },
        styles,
        captions: CaptionRules {
            figure_position: CaptionPosition::Below,
            table_position: CaptionPosition::Above,
            figure_prefix: "Fig.".to_string(),
            table_prefix: "Table".to_string(),
            chapter_prefixed: false,
            size_half_pt: 20, // 10pt
        },
        tables: TableRules {
            default_style: TableStyleKind::ThreeLine,
            repeat_header: true,
            border_outer_eighth_pt: 12,
            border_inner_eighth_pt: 6,
            cell_padding_twips: 80,
        },
        citations: CitationRules {
            style: "elsevier-num".to_string(),
            csl_path: None,
            bracket_mode: CitationBracketMode::Merged,
            language_post_process: CitationLanguagePostProcess {
                cjk_punctuation: false,
                ..CitationLanguagePostProcess::default()
            },
        },
        footnotes: FootnoteRules::default(),
        required_slots: RequiredSlots {
            sections: vec![
                "abstract".to_string(),
                "highlights".to_string(),
                "credit".to_string(),
                "references".to_string(),
            ],
        },
        blind: BlindConfig {
            hidden_slots: vec!["acknowledgments".to_string(), "credit".to_string()],
            strip_metadata_fields: DEFAULT_STRIP_METADATA_FIELDS
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            forbidden_keywords: Vec::new(),
        },
        shell_path: None,
    }
}
