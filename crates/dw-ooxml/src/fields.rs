use crate::OoxmlError;
use dw_model::RoleStylePatch;
use quick_xml::events::{BytesEnd, BytesStart, BytesText, Event};
use quick_xml::writer::Writer;
use std::io::Cursor;

/// Converts a label into a Word-safe bookmark name (<= 40 chars, ASCII identifier).
/// Long labels receive a deterministic 6-hex-digit suffix so truncation never collides.
pub fn sanitize_bookmark_name(label: &str) -> String {
    let mut name = String::from("dw_");
    for ch in label.chars() {
        if ch.is_ascii_alphanumeric() {
            name.push(ch);
        } else {
            name.push('_');
        }
    }
    if name.len() <= 40 {
        return name;
    }
    let mut hash: u32 = 0x811c_9dc5;
    for byte in label.bytes() {
        hash ^= u32::from(byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    name.truncate(33);
    format!("{name}_{:06x}", hash & 0x00ff_ffff)
}

pub fn write_bookmark_start(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    id: usize,
    name: &str,
) -> Result<(), OoxmlError> {
    let mut bm_start = BytesStart::new("w:bookmarkStart");
    bm_start.push_attribute(("w:id", id.to_string().as_str()));
    bm_start.push_attribute(("w:name", name));
    writer.write_event(Event::Empty(bm_start))?;
    Ok(())
}

pub fn write_bookmark_end(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    id: usize,
) -> Result<(), OoxmlError> {
    let mut bm_end = BytesStart::new("w:bookmarkEnd");
    bm_end.push_attribute(("w:id", id.to_string().as_str()));
    writer.write_event(Event::Empty(bm_end))?;
    Ok(())
}

/// Emits a standard OOXML complex field:
/// `fldChar(begin) -> instrText -> fldChar(separate) -> cached text run -> fldChar(end)`.
pub fn write_complex_field(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    instr: &str,
    cached_text: &str,
    dirty: bool,
    bold: bool,
    node_patch: Option<&RoleStylePatch>,
) -> Result<(), OoxmlError> {
    // begin
    writer.write_event(Event::Start(BytesStart::new("w:r")))?;
    let mut begin = BytesStart::new("w:fldChar");
    begin.push_attribute(("w:fldCharType", "begin"));
    if dirty {
        begin.push_attribute(("w:dirty", "true"));
    }
    writer.write_event(Event::Empty(begin))?;
    writer.write_event(Event::End(BytesEnd::new("w:r")))?;

    // instrText
    writer.write_event(Event::Start(BytesStart::new("w:r")))?;
    let mut it = BytesStart::new("w:instrText");
    it.push_attribute(("xml:space", "preserve"));
    writer.write_event(Event::Start(it))?;
    writer.write_event(Event::Text(BytesText::new(&format!(" {instr} "))))?;
    writer.write_event(Event::End(BytesEnd::new("w:instrText")))?;
    writer.write_event(Event::End(BytesEnd::new("w:r")))?;

    // separate
    writer.write_event(Event::Start(BytesStart::new("w:r")))?;
    let mut sep = BytesStart::new("w:fldChar");
    sep.push_attribute(("w:fldCharType", "separate"));
    writer.write_event(Event::Empty(sep))?;
    writer.write_event(Event::End(BytesEnd::new("w:r")))?;

    // cached display value
    writer.write_event(Event::Start(BytesStart::new("w:r")))?;
    let has_patch_rpr = node_patch.is_some_and(|p| {
        p.font_ascii.is_some()
            || p.font_east_asia.is_some()
            || p.size_half_pt.is_some()
            || p.color.is_some()
            || p.bold.is_some()
    });
    if bold || has_patch_rpr {
        writer.write_event(Event::Start(BytesStart::new("w:rPr")))?;
        if let Some(patch) = node_patch {
            if patch.font_ascii.is_some()
                || patch.font_h_ansi.is_some()
                || patch.font_east_asia.is_some()
                || patch.font_cs.is_some()
            {
                let mut rfonts = BytesStart::new("w:rFonts");
                if let Some(ref f) = patch.font_ascii {
                    rfonts.push_attribute(("w:ascii", f.as_str()));
                }
                if let Some(ref f) = patch.font_h_ansi {
                    rfonts.push_attribute(("w:hAnsi", f.as_str()));
                }
                if let Some(ref f) = patch.font_east_asia {
                    rfonts.push_attribute(("w:eastAsia", f.as_str()));
                }
                if let Some(ref f) = patch.font_cs {
                    rfonts.push_attribute(("w:cs", f.as_str()));
                }
                writer.write_event(Event::Empty(rfonts))?;
            }
        }
        if bold || node_patch.and_then(|p| p.bold).unwrap_or(false) {
            writer.write_event(Event::Empty(BytesStart::new("w:b")))?;
        }
        if let Some(color) = node_patch.and_then(|p| p.color.as_ref()) {
            let mut c = BytesStart::new("w:color");
            c.push_attribute(("w:val", color.as_str()));
            writer.write_event(Event::Empty(c))?;
        }
        if let Some(sz) = node_patch.and_then(|p| p.size_half_pt) {
            let sz_s = sz.to_string();
            let mut sz_el = BytesStart::new("w:sz");
            sz_el.push_attribute(("w:val", sz_s.as_str()));
            writer.write_event(Event::Empty(sz_el))?;
            let mut sz_cs = BytesStart::new("w:szCs");
            sz_cs.push_attribute(("w:val", sz_s.as_str()));
            writer.write_event(Event::Empty(sz_cs))?;
        }
        writer.write_event(Event::End(BytesEnd::new("w:rPr")))?;
    }
    let mut t = BytesStart::new("w:t");
    t.push_attribute(("xml:space", "preserve"));
    writer.write_event(Event::Start(t))?;
    writer.write_event(Event::Text(BytesText::new(cached_text)))?;
    writer.write_event(Event::End(BytesEnd::new("w:t")))?;
    writer.write_event(Event::End(BytesEnd::new("w:r")))?;

    // end
    writer.write_event(Event::Start(BytesStart::new("w:r")))?;
    let mut end = BytesStart::new("w:fldChar");
    end.push_attribute(("w:fldCharType", "end"));
    writer.write_event(Event::Empty(end))?;
    writer.write_event(Event::End(BytesEnd::new("w:r")))?;
    Ok(())
}

/// Emits a `TOC \o "1-N" \h \z \u` complex field with a human-readable placeholder cache.
pub fn write_toc_field(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    max_level: u8,
    cached_text: &str,
) -> Result<(), OoxmlError> {
    let level = max_level.clamp(1, 9);
    let instr = format!(r#"TOC \o "1-{level}" \h \z \u"#);
    write_complex_field(writer, &instr, cached_text, true, false, None)
}

/// Emits a `SEQ <identifier> \* ARABIC` field (`Figure`, `Table`, or `Equation`).
pub fn write_seq_field(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    identifier: &str,
    cached_number: &str,
) -> Result<(), OoxmlError> {
    let instr = format!(r"SEQ {identifier} \* ARABIC");
    write_complex_field(writer, &instr, cached_number, false, false, None)
}

/// Emits a `REF dw_<label> \h` hyperlinked cross-reference field aligned with bookmark naming.
pub fn write_ref_field(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    target_label: &str,
    cached_text: &str,
    node_patch: Option<&RoleStylePatch>,
) -> Result<(), OoxmlError> {
    let bm = sanitize_bookmark_name(target_label);
    let instr = format!(r"REF {bm} \h");
    write_complex_field(writer, &instr, cached_text, false, false, node_patch)
}
