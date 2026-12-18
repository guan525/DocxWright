use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;

/// Source byte/line/column location used for Fail-Fast diagnostics (ADR-004).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceSpan {
    pub file: String,
    pub line: usize,
    pub column: usize,
}

impl SourceSpan {
    pub fn new(file: impl Into<String>, line: usize, column: usize) -> Self {
        Self {
            file: file.into(),
            line: line.max(1),
            column: column.max(1),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Warning,
}

/// Unified diagnostic contract emitted by parsers, validators, and builders.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diagnostic {
    pub code: String,
    pub severity: Severity,
    pub file: String,
    pub line: usize,
    pub column: usize,
    pub snippet: String,
    pub message: String,
    pub suggestion: String,
}

impl Diagnostic {
    #[allow(clippy::too_many_arguments)]
    pub fn error(
        code: impl Into<String>,
        span: &SourceSpan,
        snippet: impl Into<String>,
        message: impl Into<String>,
        suggestion: impl Into<String>,
    ) -> Self {
        Self {
            code: code.into(),
            severity: Severity::Error,
            file: span.file.clone(),
            line: span.line,
            column: span.column,
            snippet: snippet.into(),
            message: message.into(),
            suggestion: suggestion.into(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn warning(
        code: impl Into<String>,
        span: &SourceSpan,
        snippet: impl Into<String>,
        message: impl Into<String>,
        suggestion: impl Into<String>,
    ) -> Self {
        Self {
            code: code.into(),
            severity: Severity::Warning,
            file: span.file.clone(),
            line: span.line,
            column: span.column,
            snippet: snippet.into(),
            message: message.into(),
            suggestion: suggestion.into(),
        }
    }
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let sev = match self.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
        };
        write!(
            f,
            "{sev}[{}]: {} ({}:{}:{})\n  snippet: {}\n  fix: {}",
            self.code,
            self.message,
            self.file,
            self.line,
            self.column,
            self.snippet,
            self.suggestion
        )
    }
}

/// Explicit semantic role assigned to every block node so edits never mis-target text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SemanticRole {
    Heading1,
    Heading2,
    Heading3,
    Heading4,
    Heading5,
    Heading6,
    Body,
}

impl SemanticRole {
    pub fn from_heading_level(level: u8) -> Option<Self> {
        match level {
            1 => Some(Self::Heading1),
            2 => Some(Self::Heading2),
            3 => Some(Self::Heading3),
            4 => Some(Self::Heading4),
            5 => Some(Self::Heading5),
            6 => Some(Self::Heading6),
            _ => None,
        }
    }

    pub fn heading_level(self) -> Option<u8> {
        match self {
            Self::Heading1 => Some(1),
            Self::Heading2 => Some(2),
            Self::Heading3 => Some(3),
            Self::Heading4 => Some(4),
            Self::Heading5 => Some(5),
            Self::Heading6 => Some(6),
            Self::Body => None,
        }
    }

    pub fn style_id(self) -> &'static str {
        match self {
            Self::Heading1 => "Heading1",
            Self::Heading2 => "Heading2",
            Self::Heading3 => "Heading3",
            Self::Heading4 => "Heading4",
            Self::Heading5 => "Heading5",
            Self::Heading6 => "Heading6",
            Self::Body => "Normal",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Heading1 => "heading.level1",
            Self::Heading2 => "heading.level2",
            Self::Heading3 => "heading.level3",
            Self::Heading4 => "heading.level4",
            Self::Heading5 => "heading.level5",
            Self::Heading6 => "heading.level6",
            Self::Body => "body",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RunStyle {
    pub bold: bool,
    pub italic: bool,
    pub code: bool,
    pub superscript: bool,
    pub subscript: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextRun {
    pub text: String,
    pub style: RunStyle,
}

impl TextRun {
    pub fn plain(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            style: RunStyle::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum BlockKind {
    Heading { level: u8 },
    Paragraph,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Block {
    /// Stable block identifier inside the document IR.
    pub id: String,
    /// Word 2010+ standard 8-hex-digit `w14:paraId` anchor (ADR-005).
    pub para_id: String,
    pub role: SemanticRole,
    pub kind: BlockKind,
    /// Optional explicit label such as `sec:intro`.
    pub label: Option<String>,
    pub runs: Vec<TextRun>,
    pub span: SourceSpan,
}

impl Block {
    pub fn plain_text(&self) -> String {
        let mut out = String::new();
        for run in &self.runs {
            out.push_str(&run.text);
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Document {
    pub title: String,
    pub language: String,
    pub blocks: Vec<Block>,
}

/// Top-level `docxwright.toml` project manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectConfig {
    pub project: ProjectMeta,
    #[serde(default)]
    pub build: BuildConfig,
    #[serde(default)]
    pub fonts: FontConfig,
    #[serde(default)]
    pub overrides: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectMeta {
    pub title: String,
    #[serde(default = "default_language")]
    pub language: String,
    #[serde(default = "default_manuscript_dir")]
    pub manuscript_dir: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildConfig {
    #[serde(default = "default_output")]
    pub output: String,
    #[serde(default = "default_true")]
    pub embed_anchors: bool,
}

impl Default for BuildConfig {
    fn default() -> Self {
        Self {
            output: default_output(),
            embed_anchors: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FontConfig {
    #[serde(default = "default_ascii_font")]
    pub ascii: String,
    #[serde(default = "default_east_asia_font")]
    pub east_asia: String,
    #[serde(default = "default_body_size_pt")]
    pub body_size_half_pt: u32,
}

impl Default for FontConfig {
    fn default() -> Self {
        Self {
            ascii: default_ascii_font(),
            east_asia: default_east_asia_font(),
            body_size_half_pt: default_body_size_pt(),
        }
    }
}

fn default_language() -> String {
    "zh-CN".to_string()
}

fn default_manuscript_dir() -> String {
    "manuscript".to_string()
}

fn default_output() -> String {
    "output/current.docx".to_string()
}

fn default_true() -> bool {
    true
}

fn default_ascii_font() -> String {
    "Times New Roman".to_string()
}

fn default_east_asia_font() -> String {
    "SimSun".to_string()
}

fn default_body_size_pt() -> u32 {
    // 12pt = 24 half-points (小四号)
    24
}

impl ProjectConfig {
    pub fn sample(title: impl Into<String>) -> Self {
        Self {
            project: ProjectMeta {
                title: title.into(),
                language: default_language(),
                manuscript_dir: default_manuscript_dir(),
            },
            build: BuildConfig::default(),
            fonts: FontConfig::default(),
            overrides: BTreeMap::new(),
        }
    }
}

/// Generates a deterministic, valid non-zero Word `w14:paraId` (strictly < 0x80000000).
/// Word requires `paraId` to be an 8-digit uppercase hex value strictly between 0x00000001 and 0x7FFFFFFF.
pub fn deterministic_para_id(seed: &str, index: usize) -> String {
    // FNV-1a 32-bit hash folded into valid Word paraId range [0x00000001, 0x7FFFFFFE].
    let mut hash: u32 = 0x811c_9dc5;
    for byte in seed.bytes() {
        hash ^= u32::from(byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash ^= index as u32;
    hash = hash.wrapping_mul(0x0100_0193);
    let masked = (hash & 0x7fff_fffe) | 0x0000_0001;
    format!("{masked:08X}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn para_id_is_valid_word_hex() {
        let id = deterministic_para_id("sec:intro", 0);
        assert_eq!(id.len(), 8);
        let value = u32::from_str_radix(&id, 16).expect("valid hex");
        assert!(value > 0 && value < 0x8000_0000);
        assert_eq!(id, deterministic_para_id("sec:intro", 0));
        assert_ne!(id, deterministic_para_id("sec:intro", 1));
    }

    #[test]
    fn semantic_roles_map_cleanly() {
        assert_eq!(
            SemanticRole::from_heading_level(1),
            Some(SemanticRole::Heading1)
        );
        assert_eq!(SemanticRole::from_heading_level(7), None);
        assert_eq!(SemanticRole::Heading3.style_id(), "Heading3");
        assert_eq!(SemanticRole::Body.key(), "body");
    }
}
