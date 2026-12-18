use crate::attrs::{parse_attr_block, parse_bool_attr};
use dw_model::{
    deterministic_para_id, Block, BlockKind, CaptionPosition, Diagnostic, FigureBlock, InlineNode,
    LengthValue, SemanticRole, SourceSpan, TextAlignment,
};

/// Builds a `BlockKind::Figure` from a parsed standalone Markdown image plus optional trailing `{...}` attributes.
pub(crate) fn build_figure_block(
    file: &str,
    span: SourceSpan,
    dest_url: &str,
    alt_plain: String,
    caption_inlines: Vec<InlineNode>,
    trailing_attrs_raw: Option<&str>,
    block_index: usize,
) -> Result<Block, Vec<Diagnostic>> {
    let path = dest_url.trim().to_string();
    let snippet = format!("![{alt_plain}]({path}){}", trailing_attrs_raw.unwrap_or(""));

    if path.is_empty() {
        return Err(vec![Diagnostic::error(
            "E3023",
            &span,
            snippet,
            "图片路径不能为空",
            "请填写相对项目根目录的图片路径，例如 `![准确率对比](assets/acc.png){#fig:acc}`。",
        )]);
    }

    let mut label: Option<String> = None;
    let mut width_bp: Option<u16> = None;
    let mut width: Option<LengthValue> = None;
    let mut height: Option<LengthValue> = None;
    let mut max_height: Option<LengthValue> = None;
    let mut min_dpi: Option<u32> = None;
    let mut keep_aspect_ratio = true;
    let mut alignment = TextAlignment::Center;
    let mut caption_position: Option<CaptionPosition> = None;

    if let Some(raw) = trailing_attrs_raw {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            let parsed = parse_attr_block(trimmed, &span, &snippet, "E3024", "E3004")
                .map_err(|d| vec![*d])?;
            label = parsed.label;
            for (k, v) in parsed.entries {
                match k.as_str() {
                    "width" => {
                        let (bp, abs) = parse_figure_width(&v, &span, &snippet)?;
                        width_bp = bp;
                        width = abs;
                    }
                    "height" => {
                        height = Some(parse_positive_length("height", &v, &span, &snippet)?);
                    }
                    "max-height" => {
                        max_height =
                            Some(parse_positive_length("max-height", &v, &span, &snippet)?);
                    }
                    "min-dpi" => {
                        let dpi: u32 = v.parse().map_err(|_| {
                            vec![Diagnostic::error(
                                "E3021",
                                &span,
                                &snippet,
                                format!("非法的 `min-dpi={v}`"),
                                "`min-dpi` 必须是正整数，例如 `min-dpi=300`。",
                            )]
                        })?;
                        if dpi == 0 {
                            return Err(vec![Diagnostic::error(
                                "E3021",
                                &span,
                                &snippet,
                                "`min-dpi=0` 非法，必须大于等于 1",
                                "学术期刊通常建议 `min-dpi=300`。",
                            )]);
                        }
                        min_dpi = Some(dpi);
                    }
                    "align" => {
                        alignment = TextAlignment::parse(&v).map_err(|msg| {
                            vec![Diagnostic::error(
                                "E3021",
                                &span,
                                &snippet,
                                msg,
                                "支持 `align=left`、`align=center`、`align=right`。",
                            )]
                        })?;
                    }
                    "caption-position" => {
                        caption_position = match v.as_str() {
                            "above" => Some(CaptionPosition::Above),
                            "below" => Some(CaptionPosition::Below),
                            other => {
                                return Err(vec![Diagnostic::error(
                                    "E3021",
                                    &span,
                                    &snippet,
                                    format!("非法的图题注位置 `caption-position={other}`"),
                                    "仅支持 `caption-position=above` 或 `caption-position=below`。",
                                )]);
                            }
                        };
                    }
                    "keep-aspect-ratio" => {
                        keep_aspect_ratio = parse_bool_attr(&k, &v, &span, &snippet, "E3021")
                            .map_err(|d| vec![*d])?;
                    }
                    other => {
                        return Err(vec![Diagnostic::error(
                            "E3024",
                            &span,
                            &snippet,
                            format!("未知的图片属性 `{other}`"),
                            "支持的属性：`{#fig:...}`、`width`、`height`、`max-height`、`min-dpi`、`align`、`caption-position`、`keep-aspect-ratio`。",
                        )]);
                    }
                }
            }
        }
    }

    let caption = if caption_inlines.is_empty() {
        None
    } else {
        Some(caption_inlines)
    };

    let fig = FigureBlock {
        label: label.clone(),
        path,
        alt: alt_plain,
        caption,
        caption_position,
        width_bp,
        width,
        height,
        max_height,
        min_dpi,
        keep_aspect_ratio,
        alignment,
    };

    let id = label
        .clone()
        .unwrap_or_else(|| format!("fig-{:04}", block_index + 1));
    let seed = label.as_deref().unwrap_or(file);
    let para_id = deterministic_para_id(seed, block_index);

    Ok(Block {
        id,
        para_id,
        role: SemanticRole::Body,
        kind: BlockKind::Figure(fig),
        label,
        inlines: Vec::new(),
        span,
    })
}

fn parse_figure_width(
    raw: &str,
    span: &SourceSpan,
    snippet: &str,
) -> Result<(Option<u16>, Option<LengthValue>), Vec<Diagnostic>> {
    let s = raw.trim();
    if let Some(pct_str) = s.strip_suffix('%') {
        let pct: f64 = pct_str.trim().parse().map_err(|_| {
            vec![Diagnostic::error(
                "E3021",
                span,
                snippet,
                format!("无法解析图片宽度百分比 `width={raw}`"),
                "示例：`width=0.92`、`width=92%` 或 `width=12cm`。",
            )]
        })?;
        if !pct.is_finite() || !(pct > 0.0 && pct <= 100.0) {
            return Err(vec![Diagnostic::error(
                "E3021",
                span,
                snippet,
                format!("图片宽度百分比 `width={raw}` 超出允许范围（0% < width <= 100%）"),
                "请将比例设置在 `0%`（不含）至 `100%` 之间。",
            )]);
        }
        return Ok((Some((pct * 100.0).round() as u16), None));
    }

    let lower = s.to_ascii_lowercase();
    let has_unit = ["cm", "mm", "in", "pt", "twips", "twip"]
        .iter()
        .any(|u| lower.ends_with(u));
    if has_unit {
        let len = parse_positive_length("width", s, span, snippet)?;
        return Ok((None, Some(len)));
    }

    // Bare ratio in (0.0, 1.0], e.g. `width=0.92` -> 9200 bp.
    let ratio: f64 = s.parse().map_err(|_| {
        vec![Diagnostic::error(
            "E3021",
            span,
            snippet,
            format!("无法解析图片宽度 `width={raw}`"),
            "请使用 0..=1 比例（如 `width=0.92`）、百分比（如 `width=92%`）或带单位长度（如 `width=12cm`/`100mm`/`4in`/`280pt`）。",
        )]
    })?;
    if !ratio.is_finite() || !(ratio > 0.0 && ratio <= 1.0) {
        return Err(vec![Diagnostic::error(
            "E3021",
            span,
            snippet,
            format!("图片宽度比例 `width={raw}` 超出允许范围（0 < width <= 1.0）"),
            "若想填写绝对尺寸，请添加单位（例如 `width=12cm`、`width=300pt`）。",
        )]);
    }
    Ok((Some((ratio * 10000.0).round() as u16), None))
}

fn parse_positive_length(
    key: &str,
    raw: &str,
    span: &SourceSpan,
    snippet: &str,
) -> Result<LengthValue, Vec<Diagnostic>> {
    let len = LengthValue::parse(raw).map_err(|msg| {
        vec![Diagnostic::error(
            "E3021",
            span,
            snippet,
            format!("图片属性 `{key}={raw}` 解析失败: {msg}"),
            "支持的长度单位：`cm`、`mm`、`in`、`pt`、`twip`。",
        )]
    })?;
    if len.twips <= 0 {
        return Err(vec![Diagnostic::error(
            "E3021",
            span,
            snippet,
            format!("图片属性 `{key}={raw}` 必须为正数"),
            format!("请提供大于 0 的 `{key}` 长度值。"),
        )]);
    }
    Ok(len)
}
