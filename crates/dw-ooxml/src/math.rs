use crate::fields::{
    sanitize_bookmark_name, write_bookmark_end, write_bookmark_start, write_seq_field,
};
use crate::OoxmlError;
use dw_model::{
    Diagnostic, DisplayMathBlock, MathDisplayMode, MathFallbackPolicy, OmmlConversionResult,
    SourceSpan,
};
use quick_xml::events::{BytesEnd, BytesStart, BytesText, Event};
use quick_xml::writer::Writer;
use std::io::{Cursor, Write};

const XML_NS: &str = "http://www.w3.org/XML/1998/namespace";

/// Trait converting LaTeX mathematical expressions into native Word OMML (`m:oMath` / `m:oMathPara`).
/// Implementations MUST NOT silently downgrade formulas to raster screenshots (ADR-003).
pub trait MathConverter {
    fn convert(
        &self,
        latex: &str,
        mode: MathDisplayMode,
    ) -> Result<OmmlConversionResult, OoxmlError>;
}

/// Native pure-Rust LaTeX -> OMML converter powered by `tex2word-math` (MIT).
/// Strictly avoids `tex2word_math::imagemath`.
#[derive(Debug, Clone)]
pub struct Tex2WordMathConverter {
    pub east_asia_font: String,
}

impl Default for Tex2WordMathConverter {
    fn default() -> Self {
        Self {
            east_asia_font: "SimSun".to_string(),
        }
    }
}

impl Tex2WordMathConverter {
    pub fn new(east_asia_font: impl Into<String>) -> Self {
        Self {
            east_asia_font: east_asia_font.into(),
        }
    }
}

impl MathConverter for Tex2WordMathConverter {
    fn convert(
        &self,
        latex: &str,
        mode: MathDisplayMode,
    ) -> Result<OmmlConversionResult, OoxmlError> {
        let trimmed = latex.trim();
        if trimmed.is_empty() {
            return Err(OoxmlError::MathConversion {
                latex: latex.to_string(),
                message: "empty LaTeX math expression".to_string(),
            });
        }

        let is_display = mode == MathDisplayMode::Display;
        let normalized = preprocess_latex(trimmed);
        let mut elem =
            tex2word_math::omml::latex_to_omml(&normalized, is_display).map_err(|e| {
                OoxmlError::MathConversion {
                    latex: latex.to_string(),
                    message: e.to_string(),
                }
            })?;
        tex2word_math::omml::tag_cjk_runs(&mut elem, &self.east_asia_font);

        let mut writer = Writer::new(Cursor::new(Vec::new()));
        let mut stack = vec![(&elem, false)];
        while let Some((node, is_end)) = stack.pop() {
            if !node.is_element() {
                continue;
            }
            let tag = match &node.prefix {
                Some(p) => format!("{p}:{}", node.local),
                None => node.local.clone(),
            };
            if is_end {
                writer.write_event(Event::End(BytesEnd::new(tag.as_str())))?;
                if let Some(ref tail) = node.tail {
                    if !tail.is_empty() {
                        writer.write_event(Event::Text(BytesText::new(tail)))?;
                    }
                }
                continue;
            }
            let attrs_owned: Vec<(String, String)> = node
                .attrs
                .iter()
                .map(|attr| {
                    let key = if attr.ns.as_deref() == Some(XML_NS) {
                        format!("xml:{}", attr.local)
                    } else if let Some(ref p) = attr.prefix {
                        format!("{p}:{}", attr.local)
                    } else {
                        attr.local.clone()
                    };
                    (key, attr.value.clone())
                })
                .collect();
            let mut start = BytesStart::new(tag.as_str());
            for (k, v) in &attrs_owned {
                start.push_attribute((k.as_str(), v.as_str()));
            }
            if node.text.is_none() && node.children.is_empty() {
                writer.write_event(Event::Empty(start))?;
                if let Some(ref tail) = node.tail {
                    if !tail.is_empty() {
                        writer.write_event(Event::Text(BytesText::new(tail)))?;
                    }
                }
            } else {
                writer.write_event(Event::Start(start))?;
                if let Some(ref text) = node.text {
                    writer.write_event(Event::Text(BytesText::new(text)))?;
                }
                stack.push((node, true));
                for child in node.children.iter().rev() {
                    stack.push((child, false));
                }
            }
        }
        let omml_xml = String::from_utf8(writer.into_inner().into_inner()).map_err(|e| {
            OoxmlError::MathConversion {
                latex: latex.to_string(),
                message: format!("invalid UTF-8 in OMML output: {e}"),
            }
        })?;

        // Check for any suspicious empty output
        if !omml_xml.contains("m:oMath") {
            return Err(OoxmlError::MathConversion {
                latex: latex.to_string(),
                message: "converter produced no `<m:oMath>` element".to_string(),
            });
        }

        Ok(OmmlConversionResult {
            omml_xml,
            engine: "tex2word-math/2.4.0".to_string(),
            warnings: Vec::new(),
        })
    }
}

/// Lightweight preprocessing for common academic LaTeX idioms before handing to `tex2word-math`.
fn preprocess_latex(input: &str) -> String {
    // Strip outer `\[ ... \]` or `$$ ... $$` if a caller passes them wrapped.
    let s = input
        .strip_prefix("$$")
        .and_then(|t| t.strip_suffix("$$"))
        .or_else(|| {
            input
                .strip_prefix(r"\[")
                .and_then(|t| t.strip_suffix(r"\]"))
        })
        .unwrap_or(input)
        .trim();
    s.to_string()
}

/// Writes raw pre-validated OMML XML bytes directly into the current `quick-xml` writer stream.
pub fn write_omml_raw(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    omml_xml: &str,
) -> Result<(), OoxmlError> {
    writer.get_mut().write_all(omml_xml.as_bytes())?;
    Ok(())
}

/// Strips an outer `<m:oMathPara>...</m:oMathPara>` wrapper (preserving inner `<m:oMath>`)
/// so display-style equations (`undOvr` limits, full fractions) sit cleanly inside `<w:p>`
/// in borderless layout table cells without baseline/indent quirks in Microsoft Word.
fn unwrap_omath_para(omml_xml: &str) -> &str {
    let trimmed = omml_xml.trim();
    if let Some(after_open) = trimmed.strip_prefix("<m:oMathPara>") {
        if let Some(inner) = after_open.strip_suffix("</m:oMathPara>") {
            return inner.trim();
        }
    }
    trimmed
}

fn write_eq_para_ppr(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    align: &str,
    space_before: &str,
    space_after: &str,
) -> Result<(), OoxmlError> {
    writer.write_event(Event::Start(BytesStart::new("w:pPr")))?;
    let mut sp = BytesStart::new("w:spacing");
    sp.push_attribute(("w:before", space_before));
    sp.push_attribute(("w:after", space_after));
    sp.push_attribute(("w:line", "240"));
    sp.push_attribute(("w:lineRule", "auto"));
    writer.write_event(Event::Empty(sp))?;
    let mut ind = BytesStart::new("w:ind");
    ind.push_attribute(("w:left", "0"));
    ind.push_attribute(("w:right", "0"));
    ind.push_attribute(("w:firstLine", "0"));
    ind.push_attribute(("w:firstLineChars", "0"));
    writer.write_event(Event::Empty(ind))?;
    let mut jc = BytesStart::new("w:jc");
    jc.push_attribute(("w:val", align));
    writer.write_event(Event::Empty(jc))?;
    writer.write_event(Event::End(BytesEnd::new("w:pPr")))?;
    Ok(())
}

/// Writes a display equation block. Numbered equations use a borderless 3-column layout table
/// ("left spacer | centered OMML | right-aligned `(SEQ Equation)` with bookmark").
#[allow(clippy::too_many_arguments)]
pub fn write_display_math_block(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    math: &DisplayMathBlock,
    block_label: Option<&str>,
    para_id: &str,
    span: &SourceSpan,
    embed_anchors: bool,
    eq_seq_num: usize,
    printable_width_twips: u32,
    converter: &dyn MathConverter,
    next_bookmark_id: &mut usize,
    diagnostics: &mut Vec<Diagnostic>,
) -> Result<(), OoxmlError> {
    let omml_res = match converter.convert(&math.latex, MathDisplayMode::Display) {
        Ok(res) => Some(res),
        Err(err) => match math.fallback_policy {
            MathFallbackPolicy::StrictError => return Err(err),
            MathFallbackPolicy::AllowFallbackNote => {
                diagnostics.push(Diagnostic::warning(
                    "W3131",
                    span,
                    math.latex.clone(),
                    format!("OMML conversion failed for display equation; emitted explicit fallback note: {err}"),
                    "rewrite the LaTeX expression into supported AMS-LaTeX syntax",
                ));
                None
            }
        },
    };

    let label = math.label.as_deref().or(block_label);

    if !math.numbered {
        let mut p = BytesStart::new("w:p");
        if embed_anchors && !para_id.is_empty() {
            p.push_attribute(("w14:paraId", para_id));
            p.push_attribute(("w14:textId", "77777777"));
        }
        writer.write_event(Event::Start(p))?;
        write_eq_para_ppr(writer, "center", "120", "120")?;

        let bm_id = if embed_anchors {
            label.map(|lbl| {
                let id = *next_bookmark_id;
                *next_bookmark_id += 1;
                (id, sanitize_bookmark_name(lbl))
            })
        } else {
            None
        };
        if let Some((id, ref name)) = bm_id {
            write_bookmark_start(writer, id, name)?;
        }

        if let Some(res) = omml_res {
            write_omml_raw(writer, &res.omml_xml)?;
        } else {
            write_fallback_note_run(writer, &math.latex)?;
        }

        if let Some((id, _)) = bm_id {
            write_bookmark_end(writer, id)?;
        }
        writer.write_event(Event::End(BytesEnd::new("w:p")))?;
        return Ok(());
    }

    // Borderless 3-column layout table: 10% | 80% | 10% (min 900 twips for number column)
    let total_w = printable_width_twips.max(3000);
    let side_w = (total_w / 10).max(900);
    let mid_w = total_w.saturating_sub(side_w * 2);

    writer.write_event(Event::Start(BytesStart::new("w:tbl")))?;
    writer.write_event(Event::Start(BytesStart::new("w:tblPr")))?;
    let mut tbl_w = BytesStart::new("w:tblW");
    tbl_w.push_attribute(("w:w", total_w.to_string().as_str()));
    tbl_w.push_attribute(("w:type", "dxa"));
    writer.write_event(Event::Empty(tbl_w))?;

    let mut tbl_ind = BytesStart::new("w:tblInd");
    tbl_ind.push_attribute(("w:w", "0"));
    tbl_ind.push_attribute(("w:type", "dxa"));
    writer.write_event(Event::Empty(tbl_ind))?;

    writer.write_event(Event::Start(BytesStart::new("w:tblBorders")))?;
    for edge in [
        "w:top",
        "w:left",
        "w:bottom",
        "w:right",
        "w:insideH",
        "w:insideV",
    ] {
        let mut b = BytesStart::new(edge);
        b.push_attribute(("w:val", "none"));
        writer.write_event(Event::Empty(b))?;
    }
    writer.write_event(Event::End(BytesEnd::new("w:tblBorders")))?;

    let mut layout = BytesStart::new("w:tblLayout");
    layout.push_attribute(("w:type", "fixed"));
    writer.write_event(Event::Empty(layout))?;

    writer.write_event(Event::Start(BytesStart::new("w:tblCellMar")))?;
    for (side, val) in [
        ("w:top", "0"),
        ("w:left", "0"),
        ("w:bottom", "0"),
        ("w:right", "0"),
    ] {
        let mut el = BytesStart::new(side);
        el.push_attribute(("w:w", val));
        el.push_attribute(("w:type", "dxa"));
        writer.write_event(Event::Empty(el))?;
    }
    writer.write_event(Event::End(BytesEnd::new("w:tblCellMar")))?;
    writer.write_event(Event::End(BytesEnd::new("w:tblPr")))?;

    writer.write_event(Event::Start(BytesStart::new("w:tblGrid")))?;
    for w in [side_w, mid_w, side_w] {
        let mut gc = BytesStart::new("w:gridCol");
        gc.push_attribute(("w:w", w.to_string().as_str()));
        writer.write_event(Event::Empty(gc))?;
    }
    writer.write_event(Event::End(BytesEnd::new("w:tblGrid")))?;

    writer.write_event(Event::Start(BytesStart::new("w:tr")))?;
    writer.write_event(Event::Start(BytesStart::new("w:trPr")))?;
    writer.write_event(Event::Empty(BytesStart::new("w:cantSplit")))?;
    writer.write_event(Event::End(BytesEnd::new("w:trPr")))?;

    // Col 1: left spacer (explicit zero indent to avoid inheriting Normal's 2-char firstLineChars)
    write_eq_cell_start(writer, side_w)?;
    writer.write_event(Event::Start(BytesStart::new("w:p")))?;
    write_eq_para_ppr(writer, "left", "80", "80")?;
    writer.write_event(Event::End(BytesEnd::new("w:p")))?;
    writer.write_event(Event::End(BytesEnd::new("w:tc")))?;

    // Col 2: centered formula (`<m:oMath>` unwrapped from `<m:oMathPara>` for clean table-cell alignment)
    write_eq_cell_start(writer, mid_w)?;
    let mut p_mid = BytesStart::new("w:p");
    if embed_anchors && !para_id.is_empty() {
        p_mid.push_attribute(("w14:paraId", para_id));
        p_mid.push_attribute(("w14:textId", "77777777"));
    }
    writer.write_event(Event::Start(p_mid))?;
    write_eq_para_ppr(writer, "center", "80", "80")?;

    if let Some(res) = omml_res {
        write_omml_raw(writer, unwrap_omath_para(&res.omml_xml))?;
    } else {
        write_fallback_note_run(writer, &math.latex)?;
    }
    writer.write_event(Event::End(BytesEnd::new("w:p")))?;
    writer.write_event(Event::End(BytesEnd::new("w:tc")))?;

    // Col 3: right-aligned equation number with native bookmark + SEQ Equation
    write_eq_cell_start(writer, side_w)?;
    writer.write_event(Event::Start(BytesStart::new("w:p")))?;
    write_eq_para_ppr(writer, "right", "80", "80")?;

    let bm_id = if embed_anchors {
        label.map(|lbl| {
            let id = *next_bookmark_id;
            *next_bookmark_id += 1;
            (id, sanitize_bookmark_name(lbl))
        })
    } else {
        None
    };
    if let Some((id, ref name)) = bm_id {
        write_bookmark_start(writer, id, name)?;
    }

    write_plain_run(writer, "(")?;
    if let Some(ref custom) = math.custom_number {
        write_plain_run(writer, custom)?;
    } else {
        write_seq_field(writer, "Equation", &eq_seq_num.to_string())?;
    }
    write_plain_run(writer, ")")?;

    if let Some((id, _)) = bm_id {
        write_bookmark_end(writer, id)?;
    }
    writer.write_event(Event::End(BytesEnd::new("w:p")))?;
    writer.write_event(Event::End(BytesEnd::new("w:tc")))?;

    writer.write_event(Event::End(BytesEnd::new("w:tr")))?;
    writer.write_event(Event::End(BytesEnd::new("w:tbl")))?;
    Ok(())
}

fn write_eq_cell_start(writer: &mut Writer<Cursor<Vec<u8>>>, width: u32) -> Result<(), OoxmlError> {
    writer.write_event(Event::Start(BytesStart::new("w:tc")))?;
    writer.write_event(Event::Start(BytesStart::new("w:tcPr")))?;
    let mut tc_w = BytesStart::new("w:tcW");
    tc_w.push_attribute(("w:w", width.to_string().as_str()));
    tc_w.push_attribute(("w:type", "dxa"));
    writer.write_event(Event::Empty(tc_w))?;
    let mut va = BytesStart::new("w:vAlign");
    va.push_attribute(("w:val", "center"));
    writer.write_event(Event::Empty(va))?;
    writer.write_event(Event::End(BytesEnd::new("w:tcPr")))?;
    Ok(())
}

fn write_plain_run(writer: &mut Writer<Cursor<Vec<u8>>>, text: &str) -> Result<(), OoxmlError> {
    writer.write_event(Event::Start(BytesStart::new("w:r")))?;
    let mut t = BytesStart::new("w:t");
    t.push_attribute(("xml:space", "preserve"));
    writer.write_event(Event::Start(t))?;
    writer.write_event(Event::Text(BytesText::new(text)))?;
    writer.write_event(Event::End(BytesEnd::new("w:t")))?;
    writer.write_event(Event::End(BytesEnd::new("w:r")))?;
    Ok(())
}

fn write_fallback_note_run(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    latex: &str,
) -> Result<(), OoxmlError> {
    writer.write_event(Event::Start(BytesStart::new("w:r")))?;
    writer.write_event(Event::Start(BytesStart::new("w:rPr")))?;
    let mut color = BytesStart::new("w:color");
    color.push_attribute(("w:val", "B45309"));
    writer.write_event(Event::Empty(color))?;
    writer.write_event(Event::End(BytesEnd::new("w:rPr")))?;
    let mut t = BytesStart::new("w:t");
    t.push_attribute(("xml:space", "preserve"));
    writer.write_event(Event::Start(t))?;
    writer.write_event(Event::Text(BytesText::new(&format!(
        "[OMML conversion fallback: {latex}]"
    ))))?;
    writer.write_event(Event::End(BytesEnd::new("w:t")))?;
    writer.write_event(Event::End(BytesEnd::new("w:r")))?;
    Ok(())
}
