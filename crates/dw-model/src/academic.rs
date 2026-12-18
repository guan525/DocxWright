use crate::config::{LengthValue, RgbColor, TextAlignment};
use crate::diagnostic::{Diagnostic, SourceSpan};
use crate::document::InlineNode;
use crate::template::CaptionPosition;
use serde::{Deserialize, Serialize};

/// Visual style preset for academic tables.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TableStyleKind {
    #[default]
    ThreeLine,
    Grid,
    Plain,
    Borderless,
}

/// Vertical alignment inside a table cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TableVerticalAlign {
    Top,
    #[default]
    Center,
    Bottom,
}

/// Column definition inside a `TableBlock`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TableColumnSpec {
    #[serde(default)]
    pub width: Option<LengthValue>,
    /// Relative width in basis points (`0..=10000` represents `0%..=100%`).
    #[serde(default)]
    pub width_bp: Option<u16>,
    #[serde(default)]
    pub align: TextAlignment,
}

/// A single cell inside a table row.
/// Contract: `col_span >= 1` and `row_span >= 1`; expanded rows must have equal column counts
/// with no overlapping merges (validated Fail-Fast by Phase 2 parsers/writers).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableCell {
    #[serde(default = "default_span_one")]
    pub col_span: u16,
    #[serde(default = "default_span_one")]
    pub row_span: u16,
    #[serde(default)]
    pub align: Option<TextAlignment>,
    #[serde(default)]
    pub valign: TableVerticalAlign,
    #[serde(default)]
    pub bold: bool,
    #[serde(default)]
    pub underline: bool,
    #[serde(default)]
    pub shading: Option<RgbColor>,
    #[serde(default)]
    pub inlines: Vec<InlineNode>,
    pub span: SourceSpan,
}

fn default_span_one() -> u16 {
    1
}

/// A single row inside a table header or body.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TableRow {
    #[serde(default)]
    pub is_header: bool,
    /// Maps to OOXML `<w:cantSplit/>` to prevent splitting the row across pages.
    #[serde(default = "default_true")]
    pub cant_split: bool,
    #[serde(default)]
    pub cells: Vec<TableCell>,
}

fn default_true() -> bool {
    true
}

/// Optional external tabular data source (reserved for Phase 5 CSV binding).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum TableDataSource {
    Csv {
        path: String,
        #[serde(default = "default_true")]
        has_header: bool,
        #[serde(default)]
        bold_max: bool,
        #[serde(default)]
        underline_second: bool,
    },
}

/// Structured academic table supporting three-line borders, merged cells, and repeating headers.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TableBlock {
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub caption: Option<Vec<InlineNode>>,
    #[serde(default)]
    pub caption_position: Option<CaptionPosition>,
    #[serde(default)]
    pub style: TableStyleKind,
    /// Maps to OOXML `<w:tblHeader/>` on header rows.
    #[serde(default = "default_true")]
    pub repeat_header: bool,
    #[serde(default)]
    pub columns: Vec<TableColumnSpec>,
    #[serde(default)]
    pub header_rows: Vec<TableRow>,
    #[serde(default)]
    pub body_rows: Vec<TableRow>,
    #[serde(default)]
    pub note: Option<Vec<InlineNode>>,
    #[serde(default)]
    pub data_source: Option<TableDataSource>,
}

/// Structured figure block with sizing and DPI preflight hints.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FigureBlock {
    #[serde(default)]
    pub label: Option<String>,
    pub path: String,
    #[serde(default)]
    pub alt: String,
    #[serde(default)]
    pub caption: Option<Vec<InlineNode>>,
    #[serde(default)]
    pub caption_position: Option<CaptionPosition>,
    /// Relative width of the printable text column in basis points (`0..=10000`).
    #[serde(default)]
    pub width_bp: Option<u16>,
    #[serde(default)]
    pub width: Option<LengthValue>,
    #[serde(default)]
    pub height: Option<LengthValue>,
    #[serde(default)]
    pub max_height: Option<LengthValue>,
    #[serde(default)]
    pub min_dpi: Option<u32>,
    #[serde(default = "default_true")]
    pub keep_aspect_ratio: bool,
    #[serde(default = "default_center")]
    pub alignment: TextAlignment,
}

fn default_center() -> TextAlignment {
    TextAlignment::Center
}

/// Outcome of inspecting a referenced image asset prior to `.docx` embedding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImagePreflightReport {
    pub path: String,
    pub exists: bool,
    #[serde(default)]
    pub format: Option<String>,
    #[serde(default)]
    pub pixel_width: Option<u32>,
    #[serde(default)]
    pub pixel_height: Option<u32>,
    #[serde(default)]
    pub effective_dpi: Option<u32>,
    #[serde(default)]
    pub diagnostics: Vec<Diagnostic>,
}

/// Display mode for mathematical expressions (ADR-003).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MathDisplayMode {
    Inline,
    Display,
}

/// Fallback policy when a LaTeX construct cannot be converted directly to OMML (ADR-003).
/// Defaults to `StrictError`: never silently downgrade math to a raster image.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MathFallbackPolicy {
    #[default]
    StrictError,
    AllowFallbackNote,
}

/// Inline LaTeX math node (`$...$`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InlineMath {
    pub latex: String,
    pub span: SourceSpan,
}

/// Display/numbered LaTeX equation block (`$$...$$ {#eq:...}`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisplayMathBlock {
    #[serde(default)]
    pub label: Option<String>,
    pub latex: String,
    #[serde(default = "default_true")]
    pub numbered: bool,
    #[serde(default)]
    pub custom_number: Option<String>,
    #[serde(default)]
    pub fallback_policy: MathFallbackPolicy,
}

/// Result returned by an OMML `MathConverter` implementation in Phase 2.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OmmlConversionResult {
    pub omml_xml: String,
    pub engine: String,
    #[serde(default)]
    pub warnings: Vec<String>,
}

/// Restart behavior for Word native footnotes (`footnotes.xml`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FootnoteRestartMode {
    #[default]
    Continuous,
    EachPage,
    EachSection,
}

/// Numbering format for Word native footnotes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FootnoteNumberFormat {
    #[default]
    Decimal,
    LowerRoman,
    Symbol,
    CircledDecimal,
}

/// Inline footnote reference (`[^fn-1]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FootnoteRef {
    pub id: String,
    pub span: SourceSpan,
}

/// Footnote definition (`[^fn-1]: ...`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FootnoteDef {
    pub id: String,
    #[serde(default)]
    pub inlines: Vec<InlineNode>,
    pub span: SourceSpan,
}

/// A single bibliographic citation entry inside a citation group (`[@key, p. 12]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CitationItem {
    pub key: String,
    #[serde(default)]
    pub prefix: Option<String>,
    #[serde(default)]
    pub locator: Option<String>,
    #[serde(default)]
    pub suffix: Option<String>,
}

/// Inline citation group (`[@he2016deep; @vaswani2017]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CitationGroup {
    pub items: Vec<CitationItem>,
    #[serde(default)]
    pub suppress_author: bool,
    pub span: SourceSpan,
}

/// Category of an internal cross-reference target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CrossRefTargetKind {
    Section,
    Figure,
    Table,
    Equation,
    Footnote,
    Other,
}

/// Inline cross-reference (`@fig:acc`, `@tbl:main`, `@eq:loss`, `@sec:intro`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrossRef {
    pub target_label: String,
    pub kind: CrossRefTargetKind,
    pub span: SourceSpan,
}

/// Supported bibliography source formats (ADR-002).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BibliographyFormat {
    #[default]
    BibTex,
    HayagrivaYaml,
    CslJson,
}

/// Citation bracket/render mode (e.g., IEEE TPAMI `[1], [5]` vs merged `[1, 5]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CitationBracketMode {
    #[default]
    Separate,
    Merged,
    Superscript,
    AuthorYear,
}

/// Language-aware post-processing options layered on top of CSL formatting (ADR-002).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CitationLanguagePostProcess {
    #[serde(default = "default_zh_et_al")]
    pub zh_et_al: String,
    #[serde(default = "default_en_et_al")]
    pub en_et_al: String,
    #[serde(default = "default_true")]
    pub cjk_punctuation: bool,
    #[serde(default)]
    pub dual_language_entries: bool,
}

fn default_zh_et_al() -> String {
    "等".to_string()
}

fn default_en_et_al() -> String {
    "et al.".to_string()
}

impl Default for CitationLanguagePostProcess {
    fn default() -> Self {
        Self {
            zh_et_al: default_zh_et_al(),
            en_et_al: default_en_et_al(),
            cjk_punctuation: true,
            dual_language_entries: false,
        }
    }
}

/// Third-party reference manager detected inside an imported `.docx` (ADR-008).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ExternalCitationVendor {
    Zotero,
    EndNote,
    NoteExpress,
    Mendeley,
    Unknown,
}

/// Detected third-party citation field (`ADDIN ZOTERO_ITEM`, `ADDIN EN.CITE`, etc.).
/// Templates and sync flows must report these instead of silently stripping them (ADR-008).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalCitationField {
    pub vendor: ExternalCitationVendor,
    pub instr_text: String,
    pub part_name: String,
    #[serde(default)]
    pub para_id: Option<String>,
    pub raw_preview: String,
}
