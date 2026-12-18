use crate::OoxmlError;
use dw_model::{FootnoteDef, FootnoteNumberFormat, FootnoteRestartMode, FootnoteRules, InlineNode};
use quick_xml::events::{BytesDecl, BytesEnd, BytesStart, BytesText, Event};
use quick_xml::writer::Writer;
use std::collections::BTreeMap;
use std::io::Cursor;

/// Content-Type for `word/footnotes.xml`.
pub const FOOTNOTES_CONTENT_TYPE: &str =
    "application/vnd.openxmlformats-officedocument.wordprocessingml.footnotes+xml";
/// Relationship Type for `word/footnotes.xml`.
pub const FOOTNOTES_REL_TYPE: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/footnotes";

/// Registry assigning positive OOXML footnote IDs (`1, 2, ...`) in reference order.
/// IDs `-1` (`separator`) and `0` (`continuationSeparator`) are reserved by ECMA-376.
#[derive(Debug, Default)]
pub struct FootnoteRegistry {
    defs_by_key: BTreeMap<String, FootnoteDef>,
    assigned_ids: BTreeMap<String, usize>,
    ordered: Vec<(usize, String)>,
}

impl FootnoteRegistry {
    pub fn new(defs: impl IntoIterator<Item = FootnoteDef>) -> Self {
        let mut defs_by_key = BTreeMap::new();
        for def in defs {
            defs_by_key.entry(def.id.clone()).or_insert(def);
        }
        Self {
            defs_by_key,
            assigned_ids: BTreeMap::new(),
            ordered: Vec::new(),
        }
    }

    /// Registers a footnote reference and returns its assigned positive OOXML `w:id`.
    /// Fails fast if the footnote key has no matching definition.
    pub fn register_ref(&mut self, key: &str) -> Result<usize, OoxmlError> {
        if let Some(&id) = self.assigned_ids.get(key) {
            return Ok(id);
        }
        if !self.defs_by_key.contains_key(key) {
            return Err(OoxmlError::Footnote(format!(
                "missing definition for footnote reference `[^{key}]`"
            )));
        }
        let id = self.ordered.len() + 1;
        self.assigned_ids.insert(key.to_string(), id);
        self.ordered.push((id, key.to_string()));
        Ok(id)
    }

    pub fn is_empty(&self) -> bool {
        self.ordered.is_empty()
    }

    pub fn entries(&self) -> Vec<(usize, &FootnoteDef)> {
        self.ordered
            .iter()
            .filter_map(|(id, key)| self.defs_by_key.get(key).map(|d| (*id, d)))
            .collect()
    }
}

/// Emits `<w:footnotePr>` valid in both `w:settings` and `w:sectPr`.
pub fn write_footnote_pr(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    rules: &FootnoteRules,
) -> Result<(), OoxmlError> {
    let num_fmt = match rules.number_format {
        FootnoteNumberFormat::Decimal => "decimal",
        FootnoteNumberFormat::LowerRoman => "lowerRoman",
        FootnoteNumberFormat::Symbol => "chicago",
        FootnoteNumberFormat::CircledDecimal => "decimalEnclosedCircle",
    };
    let num_restart = match rules.restart_mode {
        FootnoteRestartMode::Continuous => "continuous",
        FootnoteRestartMode::EachPage => "eachPage",
        FootnoteRestartMode::EachSection => "eachSect",
    };

    writer.write_event(Event::Start(BytesStart::new("w:footnotePr")))?;
    let mut fmt_el = BytesStart::new("w:numFmt");
    fmt_el.push_attribute(("w:val", num_fmt));
    writer.write_event(Event::Empty(fmt_el))?;

    let mut restart_el = BytesStart::new("w:numRestart");
    restart_el.push_attribute(("w:val", num_restart));
    writer.write_event(Event::Empty(restart_el))?;
    writer.write_event(Event::End(BytesEnd::new("w:footnotePr")))?;
    Ok(())
}

/// Writes an inline `<w:footnoteReference w:id="N"/>` run.
pub fn write_footnote_reference(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    id: usize,
) -> Result<(), OoxmlError> {
    writer.write_event(Event::Start(BytesStart::new("w:r")))?;
    writer.write_event(Event::Start(BytesStart::new("w:rPr")))?;
    let mut rstyle = BytesStart::new("w:rStyle");
    rstyle.push_attribute(("w:val", "FootnoteReference"));
    writer.write_event(Event::Empty(rstyle))?;
    writer.write_event(Event::End(BytesEnd::new("w:rPr")))?;

    let mut fref = BytesStart::new("w:footnoteReference");
    fref.push_attribute(("w:id", id.to_string().as_str()));
    writer.write_event(Event::Empty(fref))?;
    writer.write_event(Event::End(BytesEnd::new("w:r")))?;
    Ok(())
}

/// Builds a complete, ECMA-376 compliant `word/footnotes.xml` part including the mandatory
/// `separator` (`id="-1"`) and `continuationSeparator` (`id="0"`) elements.
pub fn build_footnotes_xml<F>(
    entries: &[(usize, &FootnoteDef)],
    mut render_inlines: F,
) -> Result<Vec<u8>, OoxmlError>
where
    F: FnMut(&mut Writer<Cursor<Vec<u8>>>, &[InlineNode]) -> Result<(), OoxmlError>,
{
    let mut writer = Writer::new(Cursor::new(Vec::new()));
    writer.write_event(Event::Decl(BytesDecl::new(
        "1.0",
        Some("UTF-8"),
        Some("yes"),
    )))?;

    let mut root = BytesStart::new("w:footnotes");
    root.push_attribute((
        "xmlns:w",
        "http://schemas.openxmlformats.org/wordprocessingml/2006/main",
    ));
    root.push_attribute((
        "xmlns:m",
        "http://schemas.openxmlformats.org/officeDocument/2006/math",
    ));
    root.push_attribute((
        "xmlns:r",
        "http://schemas.openxmlformats.org/officeDocument/2006/relationships",
    ));
    writer.write_event(Event::Start(root))?;

    // Required separator (id="-1")
    write_special_footnote(&mut writer, "separator", "-1", "w:separator")?;
    // Required continuationSeparator (id="0")
    write_special_footnote(
        &mut writer,
        "continuationSeparator",
        "0",
        "w:continuationSeparator",
    )?;

    for (id, def) in entries {
        let mut fn_el = BytesStart::new("w:footnote");
        fn_el.push_attribute(("w:id", id.to_string().as_str()));
        writer.write_event(Event::Start(fn_el))?;

        writer.write_event(Event::Start(BytesStart::new("w:p")))?;
        writer.write_event(Event::Start(BytesStart::new("w:pPr")))?;
        let mut pstyle = BytesStart::new("w:pStyle");
        pstyle.push_attribute(("w:val", "FootnoteText"));
        writer.write_event(Event::Empty(pstyle))?;
        writer.write_event(Event::End(BytesEnd::new("w:pPr")))?;

        // Footnote mark
        writer.write_event(Event::Start(BytesStart::new("w:r")))?;
        writer.write_event(Event::Start(BytesStart::new("w:rPr")))?;
        let mut rstyle = BytesStart::new("w:rStyle");
        rstyle.push_attribute(("w:val", "FootnoteReference"));
        writer.write_event(Event::Empty(rstyle))?;
        writer.write_event(Event::End(BytesEnd::new("w:rPr")))?;
        writer.write_event(Event::Empty(BytesStart::new("w:footnoteRef")))?;
        writer.write_event(Event::End(BytesEnd::new("w:r")))?;

        // Single separating space
        writer.write_event(Event::Start(BytesStart::new("w:r")))?;
        let mut t = BytesStart::new("w:t");
        t.push_attribute(("xml:space", "preserve"));
        writer.write_event(Event::Start(t))?;
        writer.write_event(Event::Text(BytesText::new(" ")))?;
        writer.write_event(Event::End(BytesEnd::new("w:t")))?;
        writer.write_event(Event::End(BytesEnd::new("w:r")))?;

        render_inlines(&mut writer, &def.inlines)?;

        writer.write_event(Event::End(BytesEnd::new("w:p")))?;
        writer.write_event(Event::End(BytesEnd::new("w:footnote")))?;
    }

    writer.write_event(Event::End(BytesEnd::new("w:footnotes")))?;
    Ok(writer.into_inner().into_inner())
}

fn write_special_footnote(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    fn_type: &str,
    id: &str,
    marker_tag: &str,
) -> Result<(), OoxmlError> {
    let mut fn_el = BytesStart::new("w:footnote");
    fn_el.push_attribute(("w:type", fn_type));
    fn_el.push_attribute(("w:id", id));
    writer.write_event(Event::Start(fn_el))?;

    writer.write_event(Event::Start(BytesStart::new("w:p")))?;
    writer.write_event(Event::Start(BytesStart::new("w:pPr")))?;
    let mut sp = BytesStart::new("w:spacing");
    sp.push_attribute(("w:after", "0"));
    sp.push_attribute(("w:line", "240"));
    sp.push_attribute(("w:lineRule", "auto"));
    writer.write_event(Event::Empty(sp))?;
    writer.write_event(Event::End(BytesEnd::new("w:pPr")))?;

    writer.write_event(Event::Start(BytesStart::new("w:r")))?;
    writer.write_event(Event::Empty(BytesStart::new(marker_tag)))?;
    writer.write_event(Event::End(BytesEnd::new("w:r")))?;
    writer.write_event(Event::End(BytesEnd::new("w:p")))?;
    writer.write_event(Event::End(BytesEnd::new("w:footnote")))?;
    Ok(())
}
