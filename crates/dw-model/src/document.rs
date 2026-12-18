use crate::academic::{
    CitationGroup, CrossRef, DisplayMathBlock, FigureBlock, FootnoteDef, FootnoteRef, InlineMath,
    TableBlock,
};
use crate::config::RgbColor;
use crate::diagnostic::SourceSpan;
use crate::template::SectionBreakSpec;
use crate::SCHEMA_VERSION;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Explicit semantic role assigned to every block node so edits never mis-target text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SemanticRole {
    Heading1,
    Heading2,
    Heading3,
    Heading4,
    Heading5,
    Heading6,
    Body,
    Abstract,
    Highlights,
    Credit,
    Acknowledgments,
    Biographies,
    BlockQuote,
    ListItem,
    CaptionFigure,
    CaptionTable,
    Footnote,
    Bibliography,
}

impl SemanticRole {
    pub const fn all_style_roles() -> &'static [Self] {
        &[
            Self::Heading1,
            Self::Heading2,
            Self::Heading3,
            Self::Heading4,
            Self::Heading5,
            Self::Heading6,
            Self::Body,
            Self::Abstract,
            Self::Highlights,
            Self::Credit,
            Self::Acknowledgments,
            Self::Biographies,
            Self::BlockQuote,
            Self::ListItem,
            Self::CaptionFigure,
            Self::CaptionTable,
            Self::Footnote,
            Self::Bibliography,
        ]
    }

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
            _ => None,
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
            Self::Abstract => "Abstract",
            Self::Highlights => "Highlights",
            Self::Credit => "Credit",
            Self::Acknowledgments => "Acknowledgments",
            Self::Biographies => "Biographies",
            Self::BlockQuote => "BlockQuote",
            Self::ListItem => "ListItem",
            Self::CaptionFigure => "CaptionFigure",
            Self::CaptionTable => "CaptionTable",
            Self::Footnote => "FootnoteText",
            Self::Bibliography => "Bibliography",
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
            Self::Abstract => "abstract",
            Self::Highlights => "highlights",
            Self::Credit => "credit",
            Self::Acknowledgments => "acknowledgments",
            Self::Biographies => "biographies",
            Self::BlockQuote => "quote",
            Self::ListItem => "list_item",
            Self::CaptionFigure => "caption.figure",
            Self::CaptionTable => "caption.table",
            Self::Footnote => "footnote",
            Self::Bibliography => "bibliography",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Heading1 => "一级标题 (heading.level1)",
            Self::Heading2 => "二级标题 (heading.level2)",
            Self::Heading3 => "三级标题 (heading.level3)",
            Self::Heading4 => "四级标题 (heading.level4)",
            Self::Heading5 => "五级标题 (heading.level5)",
            Self::Heading6 => "六级标题 (heading.level6)",
            Self::Body => "正文 (body)",
            Self::Abstract => "摘要 (abstract)",
            Self::Highlights => "亮点 (highlights)",
            Self::Credit => "作者贡献 (credit)",
            Self::Acknowledgments => "致谢 (acknowledgments)",
            Self::Biographies => "作者简介 (biographies)",
            Self::BlockQuote => "引文块 (quote)",
            Self::ListItem => "列表项 (list_item)",
            Self::CaptionFigure => "图题注 (caption.figure)",
            Self::CaptionTable => "表题注 (caption.table)",
            Self::Footnote => "脚注 (footnote)",
            Self::Bibliography => "参考文献 (bibliography)",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "heading.level1" => Some(Self::Heading1),
            "heading.level2" => Some(Self::Heading2),
            "heading.level3" => Some(Self::Heading3),
            "heading.level4" => Some(Self::Heading4),
            "heading.level5" => Some(Self::Heading5),
            "heading.level6" => Some(Self::Heading6),
            "body" => Some(Self::Body),
            "abstract" => Some(Self::Abstract),
            "highlights" => Some(Self::Highlights),
            "credit" => Some(Self::Credit),
            "acknowledgments" => Some(Self::Acknowledgments),
            "biographies" => Some(Self::Biographies),
            "quote" => Some(Self::BlockQuote),
            "list_item" => Some(Self::ListItem),
            "caption.figure" => Some(Self::CaptionFigure),
            "caption.table" => Some(Self::CaptionTable),
            "footnote" => Some(Self::Footnote),
            "bibliography" => Some(Self::Bibliography),
            _ => None,
        }
    }
}

/// Structural slot type for fenced semantic blocks (`::: abstract`, `::: highlights`, etc.).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SpecialSlotKind {
    Abstract,
    Highlights,
    Credit,
    Acknowledgments,
    Biographies,
    Custom(String),
}

impl SpecialSlotKind {
    pub fn default_role(&self) -> SemanticRole {
        match self {
            Self::Abstract => SemanticRole::Abstract,
            Self::Highlights => SemanticRole::Highlights,
            Self::Credit => SemanticRole::Credit,
            Self::Acknowledgments => SemanticRole::Acknowledgments,
            Self::Biographies => SemanticRole::Biographies,
            Self::Custom(_) => SemanticRole::Body,
        }
    }

    pub fn as_str(&self) -> &str {
        match self {
            Self::Abstract => "abstract",
            Self::Highlights => "highlights",
            Self::Credit => "credit",
            Self::Acknowledgments => "acknowledgments",
            Self::Biographies => "biographies",
            Self::Custom(name) => name.as_str(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RunStyle {
    #[serde(default)]
    pub bold: bool,
    #[serde(default)]
    pub italic: bool,
    #[serde(default)]
    pub code: bool,
    #[serde(default)]
    pub superscript: bool,
    #[serde(default)]
    pub subscript: bool,
    #[serde(default)]
    pub underline: bool,
    #[serde(default)]
    pub strikethrough: bool,
    #[serde(default)]
    pub small_caps: bool,
    #[serde(default)]
    pub color: Option<RgbColor>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextRun {
    pub text: String,
    #[serde(default)]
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

/// Strongly typed inline content node replacing bare `Vec<TextRun>` across the IR.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum InlineNode {
    Text(TextRun),
    InlineMath(InlineMath),
    Citation(CitationGroup),
    CrossRef(CrossRef),
    FootnoteRef(FootnoteRef),
    LineBreak,
}

impl InlineNode {
    pub fn plain(text: impl Into<String>) -> Self {
        Self::Text(TextRun::plain(text))
    }

    pub fn text(text: impl Into<String>, style: RunStyle) -> Self {
        Self::Text(TextRun {
            text: text.into(),
            style,
        })
    }

    pub fn as_text_run(&self) -> Option<&TextRun> {
        match self {
            Self::Text(run) => Some(run),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum BlockKind {
    Heading {
        level: u8,
    },
    Paragraph,
    ListItem {
        ordered: bool,
        #[serde(default)]
        index: Option<u64>,
        #[serde(default)]
        level: u8,
    },
    BlockQuote,
    Slot {
        slot_kind: SpecialSlotKind,
        #[serde(default)]
        lang: Option<String>,
        #[serde(default)]
        blind_hide: bool,
        #[serde(default)]
        children: Vec<Block>,
    },
    Table(Box<TableBlock>),
    Figure(FigureBlock),
    DisplayMath(DisplayMathBlock),
    TocPlaceholder {
        #[serde(default)]
        title: Option<String>,
        #[serde(default = "default_toc_max_level")]
        max_level: u8,
    },
    SectionBreak(Box<SectionBreakSpec>),
    BibliographyPlaceholder {
        #[serde(default)]
        title: Option<String>,
    },
    FootnoteDefinitions(Vec<FootnoteDef>),
}

fn default_toc_max_level() -> u8 {
    3
}

/// Core semantic block node inside the document IR.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Block {
    /// Stable block identifier inside the document IR.
    pub id: String,
    /// Word 2010+ standard 8-hex-digit `w14:paraId` anchor (ADR-005).
    pub para_id: String,
    pub role: SemanticRole,
    pub kind: BlockKind,
    /// Optional explicit label such as `sec:intro`, `fig:acc`, `tbl:main`, `eq:loss`.
    #[serde(default)]
    pub label: Option<String>,
    /// Inline content sequence (single source of truth; replaces legacy `runs`).
    #[serde(default)]
    pub inlines: Vec<InlineNode>,
    pub span: SourceSpan,
}

impl Block {
    pub fn plain_text(&self) -> String {
        let mut out = String::new();
        for node in &self.inlines {
            match node {
                InlineNode::Text(run) => out.push_str(&run.text),
                InlineNode::InlineMath(math) => {
                    out.push('$');
                    out.push_str(&math.latex);
                    out.push('$');
                }
                InlineNode::Citation(group) => {
                    out.push('[');
                    let keys: Vec<String> =
                        group.items.iter().map(|i| format!("@{}", i.key)).collect();
                    out.push_str(&keys.join("; "));
                    out.push(']');
                }
                InlineNode::CrossRef(r) => {
                    out.push('@');
                    out.push_str(&r.target_label);
                }
                InlineNode::FootnoteRef(f) => {
                    out.push_str("[^");
                    out.push_str(&f.id);
                    out.push(']');
                }
                InlineNode::LineBreak => out.push('\n'),
            }
        }
        out
    }

    pub fn text_runs(&self) -> Vec<&TextRun> {
        self.inlines
            .iter()
            .filter_map(InlineNode::as_text_run)
            .collect()
    }
}

/// Top-level document IR passed between `dw-source`, `dw-ooxml`, `dw-template`, and `dw-sync`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Document {
    #[serde(default = "default_schema_version")]
    pub schema_version: String,
    pub title: String,
    pub language: String,
    #[serde(default)]
    pub blocks: Vec<Block>,
    #[serde(default)]
    pub footnotes: Vec<FootnoteDef>,
}

fn default_schema_version() -> String {
    SCHEMA_VERSION.to_string()
}

impl Default for Document {
    fn default() -> Self {
        Self {
            schema_version: default_schema_version(),
            title: String::new(),
            language: "zh-CN".to_string(),
            blocks: Vec::new(),
            footnotes: Vec::new(),
        }
    }
}

impl Document {
    /// Depth-first traversal over all blocks including children inside `BlockKind::Slot`.
    pub fn iter_all_blocks(&self) -> Vec<&Block> {
        let mut out = Vec::new();
        collect_blocks(&self.blocks, &mut out);
        out
    }

    pub fn find_by_label(&self, label: &str) -> Option<&Block> {
        self.iter_all_blocks()
            .into_iter()
            .find(|b| b.label.as_deref() == Some(label))
    }

    pub fn find_by_id(&self, id: &str) -> Option<&Block> {
        self.iter_all_blocks().into_iter().find(|b| b.id == id)
    }
}

fn collect_blocks<'a>(blocks: &'a [Block], out: &mut Vec<&'a Block>) {
    for block in blocks {
        out.push(block);
        if let BlockKind::Slot { children, .. } = &block.kind {
            collect_blocks(children, out);
        }
    }
}

/// Generates a deterministic, valid non-zero Word `w14:paraId` (strictly < 0x80000000).
/// Word requires `paraId` to be an 8-digit uppercase hex value strictly between 0x00000001 and 0x7FFFFFFF.
pub fn deterministic_para_id(seed: &str, index: usize) -> String {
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

/// Guarantees every `w14:paraId` in the document tree is valid (`0x00000001..=0x7FFFFFFE`) and unique.
pub fn ensure_unique_para_ids(blocks: &mut [Block]) {
    let mut used = BTreeSet::new();
    ensure_unique_para_ids_inner(blocks, &mut used);
}

fn ensure_unique_para_ids_inner(blocks: &mut [Block], used: &mut BTreeSet<String>) {
    for block in blocks {
        let mut candidate = u32::from_str_radix(&block.para_id, 16)
            .ok()
            .filter(|&v| v > 0 && v < 0x8000_0000)
            .unwrap_or_else(|| {
                let fallback = deterministic_para_id(&block.id, used.len());
                u32::from_str_radix(&fallback, 16).unwrap_or(1)
            });

        loop {
            let formatted = format!("{candidate:08X}");
            if used.insert(formatted.clone()) {
                block.para_id = formatted;
                break;
            }
            candidate = candidate.wrapping_add(1) & 0x7fff_ffff;
            if candidate == 0 {
                candidate = 1;
            }
        }

        if let BlockKind::Slot { children, .. } = &mut block.kind {
            ensure_unique_para_ids_inner(children, used);
        }
    }
}
