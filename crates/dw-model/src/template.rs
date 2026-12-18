use crate::academic::{
    CitationBracketMode, CitationLanguagePostProcess, FootnoteNumberFormat, FootnoteRestartMode,
    TableStyleKind,
};
use crate::config::{FontConfig, LengthValue, Margins, PaperSize, RoleStylePatch};
use crate::diagnostic::Severity;
use crate::SCHEMA_VERSION;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Metadata identifying a portable template package (`templates/<slug>/template.toml`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TemplateMeta {
    pub slug: String,
    pub name: String,
    #[serde(default = "default_template_version")]
    pub version: String,
    #[serde(default)]
    pub source_notes: String,
    #[serde(default)]
    pub copyright_notice: Option<String>,
    #[serde(default)]
    pub languages: Vec<String>,
}

fn default_template_version() -> String {
    "0.1".to_string()
}

/// Placement of figure or table captions relative to the object.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CaptionPosition {
    Above,
    Below,
}

/// Caption formatting rules for figures and tables.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptionRules {
    #[serde(default = "default_below")]
    pub figure_position: CaptionPosition,
    #[serde(default = "default_above")]
    pub table_position: CaptionPosition,
    #[serde(default = "default_figure_prefix")]
    pub figure_prefix: String,
    #[serde(default = "default_table_prefix")]
    pub table_prefix: String,
    #[serde(default)]
    pub chapter_prefixed: bool,
    #[serde(default = "default_caption_size_half_pt")]
    pub size_half_pt: u32,
}

fn default_below() -> CaptionPosition {
    CaptionPosition::Below
}

fn default_above() -> CaptionPosition {
    CaptionPosition::Above
}

fn default_figure_prefix() -> String {
    "图".to_string()
}

fn default_table_prefix() -> String {
    "表".to_string()
}

fn default_caption_size_half_pt() -> u32 {
    21 // 10.5pt (五号)
}

impl Default for CaptionRules {
    fn default() -> Self {
        Self {
            figure_position: CaptionPosition::Below,
            table_position: CaptionPosition::Above,
            figure_prefix: default_figure_prefix(),
            table_prefix: default_table_prefix(),
            chapter_prefixed: false,
            size_half_pt: default_caption_size_half_pt(),
        }
    }
}

/// Default border and layout rules for academic tables.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableRules {
    #[serde(default)]
    pub default_style: TableStyleKind,
    #[serde(default = "default_true")]
    pub repeat_header: bool,
    /// Outer top/bottom rule width in eighths of a point (OOXML `w:sz`, e.g. `12` = 1.5pt).
    #[serde(default = "default_outer_border")]
    pub border_outer_eighth_pt: u16,
    /// Midrule width under header row in eighths of a point (e.g. `6` = 0.75pt).
    #[serde(default = "default_inner_border")]
    pub border_inner_eighth_pt: u16,
    #[serde(default = "default_cell_padding_twips")]
    pub cell_padding_twips: u16,
}

fn default_true() -> bool {
    true
}

fn default_outer_border() -> u16 {
    12
}

fn default_inner_border() -> u16 {
    6
}

fn default_cell_padding_twips() -> u16 {
    80
}

impl Default for TableRules {
    fn default() -> Self {
        Self {
            default_style: TableStyleKind::ThreeLine,
            repeat_header: true,
            border_outer_eighth_pt: default_outer_border(),
            border_inner_eighth_pt: default_inner_border(),
            cell_padding_twips: default_cell_padding_twips(),
        }
    }
}

/// Citation and bibliography formatting rules inside a template package.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CitationRules {
    #[serde(default = "default_citation_style")]
    pub style: String,
    #[serde(default)]
    pub csl_path: Option<String>,
    #[serde(default)]
    pub bracket_mode: CitationBracketMode,
    #[serde(default)]
    pub language_post_process: CitationLanguagePostProcess,
}

fn default_citation_style() -> String {
    "gb-t-7714".to_string()
}

impl Default for CitationRules {
    fn default() -> Self {
        Self {
            style: default_citation_style(),
            csl_path: None,
            bracket_mode: CitationBracketMode::Separate,
            language_post_process: CitationLanguagePostProcess::default(),
        }
    }
}

/// Footnote numbering rules inside a template package.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct FootnoteRules {
    #[serde(default)]
    pub restart_mode: FootnoteRestartMode,
    #[serde(default)]
    pub number_format: FootnoteNumberFormat,
}

/// Running header and footer text templates for odd/even/first pages.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct HeaderFooterConfig {
    #[serde(default)]
    pub header_odd: Option<String>,
    #[serde(default)]
    pub header_even: Option<String>,
    #[serde(default)]
    pub header_first: Option<String>,
    #[serde(default)]
    pub footer_odd: Option<String>,
    #[serde(default)]
    pub footer_even: Option<String>,
    #[serde(default)]
    pub footer_first: Option<String>,
}

/// OOXML section break type (`w:type` inside `w:sectPr`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SectionBreakKind {
    #[default]
    NextPage,
    Continuous,
    EvenPage,
    OddPage,
}

/// Page geometry and numbering rules for a template or section.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageTemplateConfig {
    #[serde(default)]
    pub size: PaperSize,
    #[serde(default = "default_columns")]
    pub columns: u8,
    #[serde(default = "default_column_gap")]
    pub column_gap: LengthValue,
    #[serde(default)]
    pub margins: Margins,
    #[serde(default)]
    pub line_numbers: bool,
    #[serde(default)]
    pub line_number_restart: Option<String>,
    #[serde(default)]
    pub page_limit: Option<u32>,
    #[serde(default)]
    pub different_first_page: bool,
    #[serde(default)]
    pub even_odd_headers: bool,
    #[serde(default)]
    pub header_footer: HeaderFooterConfig,
}

fn default_columns() -> u8 {
    1
}

fn default_column_gap() -> LengthValue {
    LengthValue::from_twips(425) // ~7.5mm
}

impl Default for PageTemplateConfig {
    fn default() -> Self {
        Self {
            size: PaperSize::A4,
            columns: 1,
            column_gap: default_column_gap(),
            margins: Margins::default(),
            line_numbers: false,
            line_number_restart: None,
            page_limit: None,
            different_first_page: false,
            even_odd_headers: false,
            header_footer: HeaderFooterConfig::default(),
        }
    }
}

/// Explicit section break inside the document IR (Phase 3 multi-section layouts).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SectionBreakSpec {
    #[serde(default)]
    pub kind: SectionBreakKind,
    #[serde(default)]
    pub page_config: Option<PageTemplateConfig>,
    #[serde(default)]
    pub page_number_format: Option<crate::config::PageNumberFormat>,
    #[serde(default)]
    pub page_number_start: Option<u32>,
}

/// Required structural slots verified before submission (e.g., abstract, highlights, credit).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RequiredSlots {
    #[serde(default)]
    pub sections: Vec<String>,
}

/// Blind-review redaction rules (`--blind`, Phase 3).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct BlindConfig {
    #[serde(default)]
    pub hidden_slots: Vec<String>,
    #[serde(default)]
    pub strip_metadata_fields: Vec<String>,
    #[serde(default)]
    pub forbidden_keywords: Vec<String>,
}

/// Strong-typed manifest stored in `templates/<slug>/template.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemplateManifest {
    #[serde(default = "default_schema_version")]
    pub schema_version: String,
    pub meta: TemplateMeta,
    #[serde(default)]
    pub page: PageTemplateConfig,
    #[serde(default)]
    pub fonts: FontConfig,
    /// Map from semantic role key (e.g. `heading.level1`, `body`) to partial style patch.
    #[serde(default)]
    pub styles: BTreeMap<String, RoleStylePatch>,
    #[serde(default)]
    pub captions: CaptionRules,
    #[serde(default)]
    pub tables: TableRules,
    #[serde(default)]
    pub citations: CitationRules,
    #[serde(default)]
    pub footnotes: FootnoteRules,
    #[serde(default)]
    pub required_slots: RequiredSlots,
    #[serde(default)]
    pub blind: BlindConfig,
    #[serde(default)]
    pub shell_path: Option<String>,
}

fn default_schema_version() -> String {
    SCHEMA_VERSION.to_string()
}

/// Discrepancy detected when comparing a `.docx` sample against written author guidelines.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemplateConflict {
    pub id: String,
    pub severity: Severity,
    pub field: String,
    #[serde(default)]
    pub from_docx: Option<String>,
    #[serde(default)]
    pub from_guide: Option<String>,
    pub message: String,
    pub suggestion: String,
    #[serde(default)]
    pub resolved: bool,
}

/// Loaded portable template package on disk (manifest + optional shell.docx + audit metadata).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemplatePackage {
    pub root_dir: String,
    pub manifest: TemplateManifest,
    pub has_shell_docx: bool,
    #[serde(default)]
    pub checklist_path: Option<String>,
    #[serde(default)]
    pub conflicts: Vec<TemplateConflict>,
    #[serde(default)]
    pub external_citation_fields: Vec<crate::academic::ExternalCitationField>,
}

/// Structured report emitted by the Phase 3 `.docx` template inspector.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemplateInspectionReport {
    pub source_file: String,
    pub detected_page: PageTemplateConfig,
    pub detected_fonts: FontConfig,
    #[serde(default)]
    pub detected_styles: BTreeMap<String, RoleStylePatch>,
    #[serde(default)]
    pub detected_headers_footers: HeaderFooterConfig,
    #[serde(default)]
    pub detected_external_citations: Vec<crate::academic::ExternalCitationField>,
    #[serde(default)]
    pub conflicts: Vec<TemplateConflict>,
    pub draft_manifest: TemplateManifest,
}
