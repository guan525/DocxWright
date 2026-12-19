use crate::document::SemanticRole;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;

/// Top-level `docxwright.toml` project manifest (backward-compatible with Phase 0).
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
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub template: Option<String>,
    #[serde(default)]
    pub bibliography: Option<String>,
    #[serde(default)]
    pub blind_mode: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildConfig {
    #[serde(default = "default_output")]
    pub output: String,
    #[serde(default = "default_true")]
    pub embed_anchors: bool,
    #[serde(default)]
    pub refresh_fields: bool,
    #[serde(default)]
    pub check_fonts: bool,
    #[serde(default)]
    pub pdf_qa: bool,
    #[serde(default)]
    pub strict_check: bool,
}

impl Default for BuildConfig {
    fn default() -> Self {
        Self {
            output: default_output(),
            embed_anchors: true,
            refresh_fields: false,
            check_fonts: false,
            pdf_qa: false,
            strict_check: false,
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
    24 // 12pt (小四号)
}

impl ProjectConfig {
    pub fn sample(title: impl Into<String>) -> Self {
        Self {
            project: ProjectMeta {
                title: title.into(),
                language: default_language(),
                manuscript_dir: default_manuscript_dir(),
                author: None,
                template: None,
                bibliography: None,
                blind_mode: false,
            },
            build: BuildConfig::default(),
            fonts: FontConfig::default(),
            overrides: BTreeMap::new(),
        }
    }
}

/// Exact integer length stored in OOXML twips (1 pt = 20 twips, 1 in = 1440 twips).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Serialize, Deserialize)]
pub struct LengthValue {
    pub twips: i32,
}

impl LengthValue {
    pub const fn from_twips(twips: i32) -> Self {
        Self { twips }
    }

    pub fn from_pt(pt: f64) -> Self {
        Self {
            twips: (pt * 20.0).round() as i32,
        }
    }

    pub fn from_in(inches: f64) -> Self {
        Self {
            twips: (inches * 1440.0).round() as i32,
        }
    }

    pub fn from_cm(cm: f64) -> Self {
        Self {
            twips: (cm * 1440.0 / 2.54).round() as i32,
        }
    }

    pub fn from_mm(mm: f64) -> Self {
        Self {
            twips: (mm * 1440.0 / 25.4).round() as i32,
        }
    }

    /// Parses a length string with explicit unit (`pt`, `mm`, `cm`, `in`, `twip`/`twips`).
    pub fn parse(raw: &str) -> Result<Self, String> {
        let s = raw.trim();
        let lower = s.to_ascii_lowercase();
        let (num_str, factor) = if let Some(n) = lower.strip_suffix("twips") {
            (n, 1.0)
        } else if let Some(n) = lower.strip_suffix("twip") {
            (n, 1.0)
        } else if let Some(n) = lower.strip_suffix("pt") {
            (n, 20.0)
        } else if let Some(n) = lower.strip_suffix("mm") {
            (n, 1440.0 / 25.4)
        } else if let Some(n) = lower.strip_suffix("cm") {
            (n, 1440.0 / 2.54)
        } else if let Some(n) = lower.strip_suffix("in") {
            (n, 1440.0)
        } else {
            return Err(format!(
                "长度值 `{raw}` 缺少合法单位（支持 pt / mm / cm / in / twip）"
            ));
        };

        let val: f64 = num_str
            .trim()
            .parse()
            .map_err(|_| format!("无法解析长度数值 `{raw}`"))?;
        if !val.is_finite() {
            return Err(format!("长度数值 `{raw}` 必须为有限数字"));
        }
        let twips_f = val * factor;
        if twips_f.abs() > i32::MAX as f64 / 2.0 {
            return Err(format!("长度数值 `{raw}` 超出允许范围"));
        }
        Ok(Self {
            twips: twips_f.round() as i32,
        })
    }

    pub fn format_pt(self) -> String {
        if self.twips % 20 == 0 {
            format!("{}pt", self.twips / 20)
        } else {
            let pt = self.twips as f64 / 20.0;
            let s = format!("{pt:.2}");
            format!("{}pt", s.trim_end_matches('0').trim_end_matches('.'))
        }
    }
}

impl fmt::Display for LengthValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.format_pt())
    }
}

/// Paragraph indentation expressed either in absolute twips or hundredths of a character (`2ch` = `200`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "lowercase")]
pub enum IndentValue {
    Length(LengthValue),
    Chars(i32),
}

impl IndentValue {
    pub fn parse(raw: &str) -> Result<Self, String> {
        let s = raw.trim();
        let lower = s.to_ascii_lowercase();
        if let Some(n) = lower
            .strip_suffix("ch")
            .or_else(|| lower.strip_suffix("em"))
        {
            let val: f64 = n
                .trim()
                .parse()
                .map_err(|_| format!("无法解析字符缩进数值 `{raw}`"))?;
            if !val.is_finite() || !(0.0..=20.0).contains(&val) {
                return Err(format!("字符缩进 `{raw}` 超出范围（允许 0ch..=20ch）"));
            }
            return Ok(Self::Chars((val * 100.0).round() as i32));
        }
        if s == "0" || lower == "none" {
            return Ok(Self::Length(LengthValue::from_twips(0)));
        }
        let len = LengthValue::parse(s)?;
        if len.twips < 0 || len.twips > 14400 {
            return Err(format!("缩进长度 `{raw}` 超出合理范围（允许 0pt..=720pt）"));
        }
        Ok(Self::Length(len))
    }
}

impl fmt::Display for IndentValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Length(len) => write!(f, "{len}"),
            Self::Chars(hundredths) => {
                if hundredths % 100 == 0 {
                    write!(f, "{}ch", hundredths / 100)
                } else {
                    let ch = *hundredths as f64 / 100.0;
                    let s = format!("{ch:.2}");
                    write!(f, "{}ch", s.trim_end_matches('0').trim_end_matches('.'))
                }
            }
        }
    }
}

/// OOXML line spacing (`w:line` / `w:lineRule`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "rule", rename_all = "snake_case")]
pub enum LineSpacing {
    /// Multiple of single line height in 240ths (`240` = 1.0x, `300` = 1.25x, `360` = 1.5x).
    Multiple {
        lines_240ths: u32,
    },
    Exact {
        twips: u32,
    },
    AtLeast {
        twips: u32,
    },
}

impl LineSpacing {
    pub const fn multiple(lines_240ths: u32) -> Self {
        Self::Multiple { lines_240ths }
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        let s = raw.trim();
        let lower = s.to_ascii_lowercase();
        if let Some(rest) = lower.strip_prefix("exact:") {
            let len = LengthValue::parse(rest)?;
            if len.twips <= 0 || len.twips > 4800 {
                return Err(format!("固定行距 `{raw}` 必须在 0pt..=240pt 之间"));
            }
            return Ok(Self::Exact {
                twips: len.twips as u32,
            });
        }
        if let Some(rest) = lower.strip_prefix("at_least:") {
            let len = LengthValue::parse(rest)?;
            if len.twips <= 0 || len.twips > 4800 {
                return Err(format!("最小行距 `{raw}` 必须在 0pt..=240pt 之间"));
            }
            return Ok(Self::AtLeast {
                twips: len.twips as u32,
            });
        }
        if lower.ends_with("pt")
            || lower.ends_with("mm")
            || lower.ends_with("cm")
            || lower.ends_with("in")
            || lower.ends_with("twip")
            || lower.ends_with("twips")
        {
            let len = LengthValue::parse(s)?;
            if len.twips <= 0 || len.twips > 4800 {
                return Err(format!("固定行距 `{raw}` 必须在 0pt..=240pt 之间"));
            }
            return Ok(Self::Exact {
                twips: len.twips as u32,
            });
        }
        let mult_str = lower.strip_suffix('x').unwrap_or(&lower);
        let mult: f64 = mult_str
            .trim()
            .parse()
            .map_err(|_| format!("无法解析行距 `{raw}`（示例：1.25、1.5x、exact:20pt）"))?;
        if !mult.is_finite() || !(0.5..=5.0).contains(&mult) {
            return Err(format!("行距倍数 `{raw}` 超出范围（允许 0.5..=5.0）"));
        }
        Ok(Self::Multiple {
            lines_240ths: (mult * 240.0).round() as u32,
        })
    }
}

impl fmt::Display for LineSpacing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Multiple { lines_240ths } => {
                let m = *lines_240ths as f64 / 240.0;
                let s = format!("{m:.2}");
                write!(f, "{}x", s.trim_end_matches('0').trim_end_matches('.'))
            }
            Self::Exact { twips } => write!(
                f,
                "exact:{}",
                LengthValue::from_twips(*twips as i32).format_pt()
            ),
            Self::AtLeast { twips } => write!(
                f,
                "at_least:{}",
                LengthValue::from_twips(*twips as i32).format_pt()
            ),
        }
    }
}

/// Paragraph horizontal alignment (`w:jc`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TextAlignment {
    Left,
    Center,
    Right,
    #[default]
    Both,
}

impl TextAlignment {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "left" => Ok(Self::Left),
            "center" | "centre" => Ok(Self::Center),
            "right" => Ok(Self::Right),
            "both" | "justify" => Ok(Self::Both),
            other => Err(format!(
                "非法的对齐方式 `{other}`（支持 left / center / right / both / justify）"
            )),
        }
    }

    pub const fn as_ooxml(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Center => "center",
            Self::Right => "right",
            Self::Both => "both",
        }
    }
}

impl fmt::Display for TextAlignment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_ooxml())
    }
}

/// Automatic heading numbering style controlled by templates/overrides rather than source text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HeadingNumbering {
    #[default]
    None,
    ArabicDot,
    RomanUpper,
    ZhChapter,
    ZhOutline,
}

impl HeadingNumbering {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "none" => Ok(Self::None),
            "arabic_dot" | "arabic-dot" => Ok(Self::ArabicDot),
            "roman_upper" | "roman-upper" => Ok(Self::RomanUpper),
            "zh_chapter" | "zh-chapter" => Ok(Self::ZhChapter),
            "zh_outline" | "zh-outline" => Ok(Self::ZhOutline),
            other => Err(format!(
                "非法的标题编号风格 `{other}`（支持 none / arabic_dot / roman_upper / zh_chapter / zh_outline）"
            )),
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::ArabicDot => "arabic_dot",
            Self::RomanUpper => "roman_upper",
            Self::ZhChapter => "zh_chapter",
            Self::ZhOutline => "zh_outline",
        }
    }
}

impl fmt::Display for HeadingNumbering {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Strictly validated 6-digit uppercase RGB hex color without leading `#` (OOXML format).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct RgbColor(pub String);

impl RgbColor {
    pub fn parse(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        let hex = trimmed.strip_prefix('#').unwrap_or(trimmed);
        if hex.len() != 6 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(format!(
                "非法的颜色值 `{raw}`（请使用 6 位十六进制 RGB，如 `#1A1A1A` 或 `000000`）"
            ));
        }
        Ok(Self(hex.to_ascii_uppercase()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for RgbColor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{}", self.0)
    }
}

/// Parses a font size in points (`12pt`, `10.5pt`) or common Chinese typography sizes (`小四`, `五号`).
/// Returns OOXML half-points (e.g., `12pt` -> `24`, `10.5pt` -> `21`).
pub fn parse_font_size_half_pt(raw: &str) -> Result<u32, String> {
    let trimmed = raw.trim();
    let zh_size = match trimmed {
        "初号" => Some(84),
        "小初" => Some(72),
        "一号" => Some(52),
        "小一" => Some(48),
        "二号" => Some(44),
        "小二" => Some(36),
        "三号" => Some(32),
        "小三" => Some(30),
        "四号" => Some(28),
        "小四" => Some(24),
        "五号" => Some(21),
        "小五" => Some(18),
        "六号" => Some(15),
        "小六" => Some(13),
        _ => None,
    };
    if let Some(hp) = zh_size {
        return Ok(hp);
    }

    let lower = trimmed.to_ascii_lowercase();
    let num_str = lower
        .strip_suffix("pt")
        .ok_or_else(|| format!("字号 `{raw}` 需使用 `pt` 单位（如 `12pt`、`10.5pt`）或常用中文字号（如 `小四`、`五号`）"))?;
    let pt: f64 = num_str
        .trim()
        .parse()
        .map_err(|_| format!("无法解析字号数值 `{raw}`"))?;
    if !pt.is_finite() || !(4.0..=144.0).contains(&pt) {
        return Err(format!("字号 `{raw}` 超出允许范围（4pt..=144pt）"));
    }
    Ok((pt * 2.0).round() as u32)
}

pub fn format_half_pt(half_pt: u32) -> String {
    if half_pt.is_multiple_of(2) {
        format!("{}pt", half_pt / 2)
    } else {
        format!("{}.5pt", half_pt / 2)
    }
}

/// Paper dimensions stored in OOXML twips.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "preset", rename_all = "lowercase")]
pub enum PaperSize {
    #[default]
    A4,
    Letter,
    Custom {
        width_twips: u32,
        height_twips: u32,
    },
}

impl PaperSize {
    pub const fn dimensions_twips(self) -> (u32, u32) {
        match self {
            Self::A4 => (11906, 16838),
            Self::Letter => (12240, 15840),
            Self::Custom {
                width_twips,
                height_twips,
            } => (width_twips, height_twips),
        }
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "a4" => Ok(Self::A4),
            "letter" => Ok(Self::Letter),
            other => Err(format!("不支持的纸张规格 `{other}`（支持 a4 / letter）")),
        }
    }
}

impl fmt::Display for PaperSize {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::A4 => f.write_str("a4"),
            Self::Letter => f.write_str("letter"),
            Self::Custom {
                width_twips,
                height_twips,
            } => write!(f, "custom({width_twips}x{height_twips})"),
        }
    }
}

/// Page margins in OOXML twips. Defaults follow standard Word Chinese academic layout
/// (top/bottom 2.54cm = 1440 twips, left/right 3.17cm = 1800 twips).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Margins {
    pub top: LengthValue,
    pub bottom: LengthValue,
    pub left: LengthValue,
    pub right: LengthValue,
    pub header: LengthValue,
    pub footer: LengthValue,
    pub gutter: LengthValue,
}

impl Default for Margins {
    fn default() -> Self {
        Self {
            top: LengthValue::from_twips(1440),    // 2.54cm
            bottom: LengthValue::from_twips(1440), // 2.54cm
            left: LengthValue::from_twips(1800),   // 3.17cm
            right: LengthValue::from_twips(1800),  // 3.17cm
            header: LengthValue::from_twips(851),  // 1.50cm
            footer: LengthValue::from_twips(992),  // 1.75cm
            gutter: LengthValue::from_twips(0),
        }
    }
}

/// Number format for section page numbering (`w:pgNumType w:fmt`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PageNumberFormat {
    #[default]
    Decimal,
    LowerRoman,
    UpperRoman,
    None,
}

/// Precedence layer that contributed a style property value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleLayer {
    Default,
    Template,
    #[serde(rename = "override")]
    ProjectOverride,
    NodeOverride,
    #[serde(rename = "cli")]
    CliOverride,
}

impl RuleLayer {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Template => "template",
            Self::ProjectOverride => "override",
            Self::NodeOverride => "node_override",
            Self::CliOverride => "cli",
        }
    }
}

impl fmt::Display for RuleLayer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Fully resolved paragraph and run style for a single semantic role.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleStyle {
    pub font_ascii: String,
    pub font_h_ansi: String,
    pub font_east_asia: String,
    pub font_cs: String,
    pub size_half_pt: u32,
    pub bold: bool,
    pub italic: bool,
    pub small_caps: bool,
    pub color: Option<RgbColor>,
    pub alignment: TextAlignment,
    pub space_before: LengthValue,
    pub space_after: LengthValue,
    pub line_spacing: LineSpacing,
    pub first_line_indent: IndentValue,
    pub left_indent: LengthValue,
    pub right_indent: LengthValue,
    pub keep_next: bool,
    pub widow_control: bool,
    pub numbering: HeadingNumbering,
}

impl RoleStyle {
    pub fn apply_patch(&mut self, patch: &RoleStylePatch) {
        if let Some(ref v) = patch.font_ascii {
            self.font_ascii = v.clone();
        }
        if let Some(ref v) = patch.font_h_ansi {
            self.font_h_ansi = v.clone();
        }
        if let Some(ref v) = patch.font_east_asia {
            self.font_east_asia = v.clone();
        }
        if let Some(ref v) = patch.font_cs {
            self.font_cs = v.clone();
        }
        if let Some(v) = patch.size_half_pt {
            self.size_half_pt = v;
        }
        if let Some(v) = patch.bold {
            self.bold = v;
        }
        if let Some(v) = patch.italic {
            self.italic = v;
        }
        if let Some(v) = patch.small_caps {
            self.small_caps = v;
        }
        if let Some(ref v) = patch.color {
            self.color = Some(v.clone());
        }
        if let Some(v) = patch.alignment {
            self.alignment = v;
        }
        if let Some(v) = patch.space_before {
            self.space_before = v;
        }
        if let Some(v) = patch.space_after {
            self.space_after = v;
        }
        if let Some(v) = patch.line_spacing {
            self.line_spacing = v;
        }
        if let Some(v) = patch.first_line_indent {
            self.first_line_indent = v;
        }
        if let Some(v) = patch.left_indent {
            self.left_indent = v;
        }
        if let Some(v) = patch.right_indent {
            self.right_indent = v;
        }
        if let Some(v) = patch.keep_next {
            self.keep_next = v;
        }
        if let Some(v) = patch.widow_control {
            self.widow_control = v;
        }
        if let Some(v) = patch.numbering {
            self.numbering = v;
        }
    }

    pub fn get_property_display(&self, property: &str) -> Option<String> {
        match property {
            "font.ascii" => Some(self.font_ascii.clone()),
            "font.h_ansi" => Some(self.font_h_ansi.clone()),
            "font.east_asia" => Some(self.font_east_asia.clone()),
            "font.cs" => Some(self.font_cs.clone()),
            "size" => Some(format_half_pt(self.size_half_pt)),
            "bold" => Some(self.bold.to_string()),
            "italic" => Some(self.italic.to_string()),
            "small_caps" => Some(self.small_caps.to_string()),
            "color" => Some(
                self.color
                    .as_ref()
                    .map(ToString::to_string)
                    .unwrap_or_else(|| "auto".to_string()),
            ),
            "alignment" => Some(self.alignment.to_string()),
            "space_before" => Some(self.space_before.to_string()),
            "space_after" => Some(self.space_after.to_string()),
            "line_spacing" => Some(self.line_spacing.to_string()),
            "first_line_indent" => Some(self.first_line_indent.to_string()),
            "left_indent" => Some(self.left_indent.to_string()),
            "right_indent" => Some(self.right_indent.to_string()),
            "keep_next" => Some(self.keep_next.to_string()),
            "widow_control" => Some(self.widow_control.to_string()),
            "numbering" => Some(self.numbering.to_string()),
            _ => None,
        }
    }
}

/// Partial style patch applied across rule layers (`template < project override < node override < cli`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RoleStylePatch {
    #[serde(default)]
    pub font_ascii: Option<String>,
    #[serde(default)]
    pub font_h_ansi: Option<String>,
    #[serde(default)]
    pub font_east_asia: Option<String>,
    #[serde(default)]
    pub font_cs: Option<String>,
    #[serde(default)]
    pub size_half_pt: Option<u32>,
    #[serde(default)]
    pub bold: Option<bool>,
    #[serde(default)]
    pub italic: Option<bool>,
    #[serde(default)]
    pub small_caps: Option<bool>,
    #[serde(default)]
    pub color: Option<RgbColor>,
    #[serde(default)]
    pub alignment: Option<TextAlignment>,
    #[serde(default)]
    pub space_before: Option<LengthValue>,
    #[serde(default)]
    pub space_after: Option<LengthValue>,
    #[serde(default)]
    pub line_spacing: Option<LineSpacing>,
    #[serde(default)]
    pub first_line_indent: Option<IndentValue>,
    #[serde(default)]
    pub left_indent: Option<LengthValue>,
    #[serde(default)]
    pub right_indent: Option<LengthValue>,
    #[serde(default)]
    pub keep_next: Option<bool>,
    #[serde(default)]
    pub widow_control: Option<bool>,
    #[serde(default)]
    pub numbering: Option<HeadingNumbering>,
}

impl RoleStylePatch {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    pub fn merge_from(&mut self, other: &Self) {
        if other.font_ascii.is_some() {
            self.font_ascii = other.font_ascii.clone();
        }
        if other.font_h_ansi.is_some() {
            self.font_h_ansi = other.font_h_ansi.clone();
        }
        if other.font_east_asia.is_some() {
            self.font_east_asia = other.font_east_asia.clone();
        }
        if other.font_cs.is_some() {
            self.font_cs = other.font_cs.clone();
        }
        if other.size_half_pt.is_some() {
            self.size_half_pt = other.size_half_pt;
        }
        if other.bold.is_some() {
            self.bold = other.bold;
        }
        if other.italic.is_some() {
            self.italic = other.italic;
        }
        if other.small_caps.is_some() {
            self.small_caps = other.small_caps;
        }
        if other.color.is_some() {
            self.color = other.color.clone();
        }
        if other.alignment.is_some() {
            self.alignment = other.alignment;
        }
        if other.space_before.is_some() {
            self.space_before = other.space_before;
        }
        if other.space_after.is_some() {
            self.space_after = other.space_after;
        }
        if other.line_spacing.is_some() {
            self.line_spacing = other.line_spacing;
        }
        if other.first_line_indent.is_some() {
            self.first_line_indent = other.first_line_indent;
        }
        if other.left_indent.is_some() {
            self.left_indent = other.left_indent;
        }
        if other.right_indent.is_some() {
            self.right_indent = other.right_indent;
        }
        if other.keep_next.is_some() {
            self.keep_next = other.keep_next;
        }
        if other.widow_control.is_some() {
            self.widow_control = other.widow_control;
        }
        if other.numbering.is_some() {
            self.numbering = other.numbering;
        }
    }
}

/// Resolved document-level page geometry consumed by `dw-ooxml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedPageConfig {
    pub paper_size: PaperSize,
    pub margins: Margins,
    pub columns: u8,
    pub column_gap: LengthValue,
    pub line_numbers: bool,
    pub page_limit: Option<u32>,
}

impl Default for ResolvedPageConfig {
    fn default() -> Self {
        Self {
            paper_size: PaperSize::A4,
            margins: Margins::default(),
            columns: 1,
            column_gap: LengthValue::from_twips(425),
            line_numbers: false,
            page_limit: None,
        }
    }
}

impl ResolvedPageConfig {
    pub fn get_property_display(&self, property: &str) -> Option<String> {
        match property {
            "size" => Some(self.paper_size.to_string()),
            "margins.top" => Some(self.margins.top.to_string()),
            "margins.bottom" => Some(self.margins.bottom.to_string()),
            "margins.left" => Some(self.margins.left.to_string()),
            "margins.right" => Some(self.margins.right.to_string()),
            "columns" => Some(self.columns.to_string()),
            "column_gap" => Some(self.column_gap.to_string()),
            "line_numbers" => Some(self.line_numbers.to_string()),
            "page_limit" => Some(
                self.page_limit
                    .map(|n| n.to_string())
                    .unwrap_or_else(|| "none".to_string()),
            ),
            _ => None,
        }
    }
}

/// Complete resolved style table emitted by the rule merge engine and consumed by `dw-ooxml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedStyles {
    pub page: ResolvedPageConfig,
    pub roles: BTreeMap<SemanticRole, RoleStyle>,
    /// Per-node overrides keyed by explicit label (e.g. `sec:intro`) or stable block ID (`blk-0001`).
    #[serde(default)]
    pub node_overrides: BTreeMap<String, RoleStylePatch>,
    /// Provenance map from dotted override key to the winning `RuleLayer`.
    #[serde(default)]
    pub sources: BTreeMap<String, RuleLayer>,
}

impl ResolvedStyles {
    /// Clean, template-free academic default stylesheet built from base `FontConfig`.
    pub fn defaults_with_fonts(fonts: &FontConfig) -> Self {
        let mut roles = BTreeMap::new();
        let body_size = fonts.body_size_half_pt;
        let heading_specs = [
            (SemanticRole::Heading1, 32, 300, 160, TextAlignment::Left),
            (SemanticRole::Heading2, 28, 240, 120, TextAlignment::Left),
            (SemanticRole::Heading3, 24, 180, 90, TextAlignment::Left),
            (SemanticRole::Heading4, 24, 140, 60, TextAlignment::Left),
            (SemanticRole::Heading5, 22, 120, 40, TextAlignment::Left),
            (SemanticRole::Heading6, 20, 100, 40, TextAlignment::Left),
        ];

        for (role, size_hp, before, after, align) in heading_specs {
            roles.insert(
                role,
                RoleStyle {
                    font_ascii: fonts.ascii.clone(),
                    font_h_ansi: fonts.ascii.clone(),
                    font_east_asia: "SimHei".to_string(),
                    font_cs: fonts.ascii.clone(),
                    size_half_pt: size_hp,
                    bold: true,
                    italic: false,
                    small_caps: false,
                    color: None,
                    alignment: align,
                    space_before: LengthValue::from_twips(before),
                    space_after: LengthValue::from_twips(after),
                    line_spacing: LineSpacing::multiple(300),
                    first_line_indent: IndentValue::Length(LengthValue::from_twips(0)),
                    left_indent: LengthValue::from_twips(0),
                    right_indent: LengthValue::from_twips(0),
                    keep_next: true,
                    widow_control: true,
                    numbering: HeadingNumbering::None,
                },
            );
        }

        let base_body = |size_hp: u32| RoleStyle {
            font_ascii: fonts.ascii.clone(),
            font_h_ansi: fonts.ascii.clone(),
            font_east_asia: fonts.east_asia.clone(),
            font_cs: fonts.ascii.clone(),
            size_half_pt: size_hp,
            bold: false,
            italic: false,
            small_caps: false,
            color: None,
            alignment: TextAlignment::Both,
            space_before: LengthValue::from_twips(0),
            space_after: LengthValue::from_twips(80),
            line_spacing: LineSpacing::multiple(300), // 1.25x
            first_line_indent: IndentValue::Chars(200), // 2 characters
            left_indent: LengthValue::from_twips(0),
            right_indent: LengthValue::from_twips(0),
            keep_next: false,
            widow_control: true,
            numbering: HeadingNumbering::None,
        };

        roles.insert(SemanticRole::Body, base_body(body_size));

        let mut abstract_style = base_body(body_size.saturating_sub(2).max(18));
        abstract_style.left_indent = LengthValue::from_twips(420);
        abstract_style.right_indent = LengthValue::from_twips(420);
        abstract_style.space_after = LengthValue::from_twips(120);
        roles.insert(SemanticRole::Abstract, abstract_style);

        let mut highlights = base_body(body_size.saturating_sub(2).max(18));
        highlights.first_line_indent = IndentValue::Length(LengthValue::from_twips(0));
        highlights.left_indent = LengthValue::from_twips(420);
        highlights.space_after = LengthValue::from_twips(60);
        roles.insert(SemanticRole::Highlights, highlights);

        let mut credit = base_body(body_size.saturating_sub(2).max(18));
        credit.space_before = LengthValue::from_twips(240);
        roles.insert(SemanticRole::Credit, credit);

        let mut acknowledgments = base_body(body_size);
        acknowledgments.space_before = LengthValue::from_twips(240);
        roles.insert(SemanticRole::Acknowledgments, acknowledgments);

        let mut biographies = base_body(body_size.saturating_sub(4).max(16));
        biographies.space_before = LengthValue::from_twips(240);
        roles.insert(SemanticRole::Biographies, biographies);

        let mut quote = base_body(body_size.saturating_sub(2).max(18));
        quote.first_line_indent = IndentValue::Length(LengthValue::from_twips(0));
        quote.left_indent = LengthValue::from_twips(567); // ~1cm
        quote.right_indent = LengthValue::from_twips(284);
        quote.color = Some(RgbColor("333333".to_string()));
        roles.insert(SemanticRole::BlockQuote, quote);

        let mut list_item = base_body(body_size);
        list_item.first_line_indent = IndentValue::Length(LengthValue::from_twips(0));
        list_item.left_indent = LengthValue::from_twips(420);
        list_item.space_after = LengthValue::from_twips(40);
        roles.insert(SemanticRole::ListItem, list_item);

        let mut caption_fig = base_body(21); // 10.5pt
        caption_fig.first_line_indent = IndentValue::Length(LengthValue::from_twips(0));
        caption_fig.alignment = TextAlignment::Center;
        caption_fig.space_before = LengthValue::from_twips(60);
        caption_fig.space_after = LengthValue::from_twips(120);
        roles.insert(SemanticRole::CaptionFigure, caption_fig);

        let mut caption_tbl = base_body(21);
        caption_tbl.first_line_indent = IndentValue::Length(LengthValue::from_twips(0));
        caption_tbl.alignment = TextAlignment::Center;
        caption_tbl.space_before = LengthValue::from_twips(120);
        caption_tbl.space_after = LengthValue::from_twips(60);
        caption_tbl.keep_next = true;
        roles.insert(SemanticRole::CaptionTable, caption_tbl);

        let mut footnote = base_body(18); // 9pt
        footnote.first_line_indent = IndentValue::Length(LengthValue::from_twips(0));
        footnote.line_spacing = LineSpacing::multiple(240);
        footnote.space_after = LengthValue::from_twips(20);
        roles.insert(SemanticRole::Footnote, footnote);

        let mut bib = base_body(21);
        bib.first_line_indent = IndentValue::Length(LengthValue::from_twips(0));
        bib.left_indent = LengthValue::from_twips(420);
        bib.space_after = LengthValue::from_twips(40);
        roles.insert(SemanticRole::Bibliography, bib);

        Self {
            page: ResolvedPageConfig::default(),
            roles,
            node_overrides: BTreeMap::new(),
            sources: BTreeMap::new(),
        }
    }

    pub fn role(&self, role: SemanticRole) -> &RoleStyle {
        self.roles
            .get(&role)
            .or_else(|| self.roles.get(&SemanticRole::Body))
            .expect("ResolvedStyles must contain Body style")
    }

    pub fn node_patch(&self, label: Option<&str>, id: &str) -> Option<RoleStylePatch> {
        let mut combined = RoleStylePatch::default();
        let mut found = false;
        if let Some(patch) = self.node_overrides.get(id) {
            combined.merge_from(patch);
            found = true;
        }
        if let Some(lbl) = label {
            if let Some(patch) = self.node_overrides.get(lbl) {
                combined.merge_from(patch);
                found = true;
            }
        }
        found.then_some(combined)
    }
}

/// Strongly typed semantic style target resolved by `dw-source`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum SemanticTarget {
    Role(SemanticRole),
    RoleGroup(Vec<SemanticRole>),
    NodeLabel(String),
    NodeId(String),
    Page,
}

/// Candidate returned when an ambiguous target (such as "小标题") is rejected.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetCandidate {
    pub key: String,
    pub display_name: String,
    pub match_count: usize,
    #[serde(default)]
    pub samples: Vec<String>,
}

/// Outcome of resolving a user/Agent target query against the current document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum TargetResolution {
    Resolved(SemanticTarget),
    Ambiguous {
        query: String,
        candidates: Vec<TargetCandidate>,
        message: String,
        suggestion: String,
    },
    NotFound {
        query: String,
        suggestions: Vec<String>,
        message: String,
    },
}

/// Document block summary included in `--dry-run` impact previews.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AffectedNode {
    pub id: String,
    pub para_id: String,
    pub role: SemanticRole,
    #[serde(default)]
    pub label: Option<String>,
    pub preview: String,
    pub file: String,
    pub line: usize,
    pub column: usize,
}

/// Structured preview/plan returned by `docxwright style set [--dry-run]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StyleChangePlan {
    pub key: String,
    pub target_label: String,
    pub property: String,
    #[serde(default)]
    pub old_value: Option<String>,
    pub new_value: String,
    pub layer: RuleLayer,
    #[serde(default)]
    pub affected_nodes: Vec<AffectedNode>,
    pub dry_run: bool,
}
