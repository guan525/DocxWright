use crate::OoxmlError;
use citationberg::{IndependentStyle, Locale, LocaleFile, Style};
use dw_model::{
    BibliographyFormat, CitationBracketMode, CitationGroup, CitationLanguagePostProcess,
    CitationRules, RunStyle, TextRun,
};
use hayagriva::io::{from_biblatex_str, from_yaml_str};
use hayagriva::types::{EntryType, MaybeTyped, PageRangesPart, Person};
use hayagriva::{
    BibliographyDriver, BibliographyRequest, CitationItem as HayagrivaCiteItem, CitationRequest,
    ElemChild, ElemChildren, Entry, Formatting, Library,
};
use std::collections::{BTreeMap, BTreeSet};

/// Extracted bibliographic metadata used by the built-in pure-Rust formatters (IEEE / GB/T 7714)
/// and by language-aware post-processing (ADR-002).
#[derive(Debug, Clone)]
struct BibRecord {
    authors: Vec<BibAuthor>,
    title: String,
    container: Option<String>,
    volume: Option<String>,
    issue: Option<String>,
    pages: Option<String>,
    year: Option<String>,
    publisher: Option<String>,
    location: Option<String>,
    doi: Option<String>,
    url: Option<String>,
    doc_type: BibDocType,
    is_cjk: bool,
}

#[derive(Debug, Clone)]
struct BibAuthor {
    family: String,
    given: Option<String>,
    literal: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BibDocType {
    JournalArticle,
    ConferencePaper,
    Book,
    Thesis,
    Report,
    Patent,
    Web,
    Other,
}

impl BibDocType {
    fn gbt_tag(self) -> &'static str {
        match self {
            Self::JournalArticle => "J",
            Self::ConferencePaper => "C",
            Self::Book => "M",
            Self::Thesis => "D",
            Self::Report => "R",
            Self::Patent => "P",
            Self::Web => "EB/OL",
            Self::Other => "Z",
        }
    }
}

/// Parsed bibliography database supporting BibTeX, Hayagriva YAML, and CSL-JSON.
#[derive(Debug)]
pub struct BibDatabase(BibDatabaseInner);

#[derive(Debug)]
enum BibDatabaseInner {
    Hayagriva {
        library: Library,
        records: BTreeMap<String, BibRecord>,
    },
    CslJson {
        items: BTreeMap<String, citationberg::json::Item>,
        records: BTreeMap<String, BibRecord>,
    },
}

/// Extracts all entry keys from a BibTeX, Hayagriva YAML, or CSL-JSON bibliography source.
/// Used by `dw-cli` to detect missing citations and uncited entries.
pub fn extract_bibliography_keys(
    raw: &str,
    format: BibliographyFormat,
) -> Result<BTreeSet<String>, OoxmlError> {
    let db = BibDatabase::parse(raw, format)?;
    Ok(db.keys())
}

impl BibDatabase {
    pub fn parse(raw: &str, format: BibliographyFormat) -> Result<Self, OoxmlError> {
        match format {
            BibliographyFormat::BibTex => {
                let library = from_biblatex_str(raw).map_err(|errs| {
                    let msg = errs
                        .into_iter()
                        .map(|e| e.to_string())
                        .collect::<Vec<_>>()
                        .join("; ");
                    OoxmlError::Bibliography(format!("failed to parse BibTeX: {msg}"))
                })?;
                let mut records = BTreeMap::new();
                for entry in library.iter() {
                    records.insert(entry.key().to_string(), record_from_hayagriva(entry));
                }
                Ok(Self(BibDatabaseInner::Hayagriva { library, records }))
            }
            BibliographyFormat::HayagrivaYaml => {
                let library = from_yaml_str(raw).map_err(|e| {
                    OoxmlError::Bibliography(format!("failed to parse Hayagriva YAML: {e}"))
                })?;
                let mut records = BTreeMap::new();
                for entry in library.iter() {
                    records.insert(entry.key().to_string(), record_from_hayagriva(entry));
                }
                Ok(Self(BibDatabaseInner::Hayagriva { library, records }))
            }
            BibliographyFormat::CslJson => {
                let parsed: Vec<citationberg::json::Item> =
                    serde_json::from_str(raw).map_err(|e| {
                        OoxmlError::Bibliography(format!("failed to parse CSL-JSON: {e}"))
                    })?;
                let mut items = BTreeMap::new();
                let mut records = BTreeMap::new();
                for item in parsed {
                    let id = item.id().map(|s| s.into_owned()).ok_or_else(|| {
                        OoxmlError::Bibliography(
                            "CSL-JSON entry is missing required `id` field".to_string(),
                        )
                    })?;
                    if items.contains_key(&id) {
                        return Err(OoxmlError::Bibliography(format!(
                            "duplicate CSL-JSON entry id `{id}`"
                        )));
                    }
                    let rec = record_from_csl_json(&id, &item);
                    items.insert(id.clone(), item);
                    records.insert(id, rec);
                }
                Ok(Self(BibDatabaseInner::CslJson { items, records }))
            }
        }
    }

    pub fn keys(&self) -> BTreeSet<String> {
        match &self.0 {
            BibDatabaseInner::Hayagriva { records, .. }
            | BibDatabaseInner::CslJson { records, .. } => records.keys().cloned().collect(),
        }
    }

    pub fn contains_key(&self, key: &str) -> bool {
        match &self.0 {
            BibDatabaseInner::Hayagriva { records, .. }
            | BibDatabaseInner::CslJson { records, .. } => records.contains_key(key),
        }
    }

    fn record(&self, key: &str) -> Option<&BibRecord> {
        match &self.0 {
            BibDatabaseInner::Hayagriva { records, .. }
            | BibDatabaseInner::CslJson { records, .. } => records.get(key),
        }
    }
}

/// Ordered citation tracker assigning stable numeric indices `[1], [2], ...` on first appearance.
#[derive(Debug, Default)]
pub struct CitationContext<'a> {
    db: Option<&'a BibDatabase>,
    csl_style: Option<IndependentStyle>,
    order: Vec<String>,
    index_by_key: BTreeMap<String, usize>,
}

impl<'a> CitationContext<'a> {
    pub fn new(db: Option<&'a BibDatabase>, csl_xml: Option<&str>) -> Result<Self, OoxmlError> {
        let csl_style = match csl_xml {
            Some(xml) if !xml.trim().is_empty() => {
                let style = Style::from_xml(xml).map_err(|e| {
                    OoxmlError::Bibliography(format!("failed to parse CSL XML: {e}"))
                })?;
                match style {
                    Style::Independent(ind) => Some(ind),
                    Style::Dependent(dep) => {
                        return Err(OoxmlError::Bibliography(format!(
                            "dependent CSL style `{}` requires an independent parent CSL XML",
                            dep.info.title.value
                        )));
                    }
                }
            }
            _ => None,
        };
        Ok(Self {
            db,
            csl_style,
            order: Vec::new(),
            index_by_key: BTreeMap::new(),
        })
    }

    pub fn has_database(&self) -> bool {
        self.db.is_some()
    }

    /// Registers a citation key (fails fast if a bibliography database is loaded and lacks it).
    pub fn register_key(&mut self, key: &str) -> Result<usize, OoxmlError> {
        if let Some(db) = self.db {
            if !db.contains_key(key) {
                return Err(OoxmlError::Bibliography(format!(
                    "citation key `@{key}` not found in bibliography"
                )));
            }
        }
        if let Some(&idx) = self.index_by_key.get(key) {
            return Ok(idx);
        }
        let idx = self.order.len() + 1;
        self.index_by_key.insert(key.to_string(), idx);
        self.order.push(key.to_string());
        Ok(idx)
    }

    /// Formats an inline citation group respecting `CitationBracketMode` and language post-processing.
    pub fn format_citation_group(
        &mut self,
        group: &CitationGroup,
        rules: &CitationRules,
    ) -> Result<Vec<TextRun>, OoxmlError> {
        if group.items.is_empty() {
            return Ok(Vec::new());
        }

        let mut resolved: Vec<(usize, &dw_model::CitationItem)> = Vec::new();
        for item in &group.items {
            let num = self.register_key(&item.key)?;
            resolved.push((num, item));
        }

        // Without database, emit a clear literal placeholder.
        let Some(db) = self.db else {
            let keys: Vec<String> = group.items.iter().map(|i| format!("@{}", i.key)).collect();
            return Ok(vec![TextRun::plain(format!("[{}]", keys.join("; ")))]);
        };

        let runs = match rules.bracket_mode {
            CitationBracketMode::Separate => {
                let parts: Vec<String> = resolved
                    .iter()
                    .map(|(num, item)| {
                        let mut inner = num.to_string();
                        if let Some(ref loc) = item.locator {
                            inner.push_str(", ");
                            inner.push_str(loc.trim());
                        }
                        if let Some(ref pre) = item.prefix {
                            if !pre.trim().is_empty() {
                                return format!("[{} {inner}]", pre.trim());
                            }
                        }
                        if let Some(ref suf) = item.suffix {
                            if !suf.trim().is_empty() {
                                return format!("[{inner} {}]", suf.trim());
                            }
                        }
                        format!("[{inner}]")
                    })
                    .collect();
                vec![TextRun::plain(parts.join(", "))]
            }
            CitationBracketMode::Merged => {
                let has_annotations = resolved
                    .iter()
                    .any(|(_, i)| i.locator.is_some() || i.prefix.is_some() || i.suffix.is_some());
                let text = if has_annotations {
                    let parts: Vec<String> = resolved
                        .iter()
                        .map(|(num, item)| {
                            let mut s = num.to_string();
                            if let Some(ref loc) = item.locator {
                                s.push_str(", ");
                                s.push_str(loc.trim());
                            }
                            s
                        })
                        .collect();
                    format!("[{}]", parts.join("; "))
                } else {
                    let mut nums: Vec<usize> = resolved.iter().map(|(n, _)| *n).collect();
                    nums.sort_unstable();
                    nums.dedup();
                    format!("[{}]", collapse_numeric_ranges(&nums))
                };
                vec![TextRun::plain(text)]
            }
            CitationBracketMode::Superscript => {
                let mut nums: Vec<usize> = resolved.iter().map(|(n, _)| *n).collect();
                nums.sort_unstable();
                nums.dedup();
                vec![TextRun {
                    text: format!("[{}]", collapse_numeric_ranges(&nums)),
                    style: RunStyle {
                        superscript: true,
                        ..RunStyle::default()
                    },
                }]
            }
            CitationBracketMode::AuthorYear => {
                let parts: Vec<String> = resolved
                    .iter()
                    .map(|(_, item)| {
                        let rec = db.record(&item.key).expect("validated key exists");
                        let year = rec.year.as_deref().unwrap_or("n.d.");
                        let base = if group.suppress_author {
                            year.to_string()
                        } else {
                            let author_lbl = format_short_author(rec, &rules.language_post_process);
                            format!("{author_lbl}, {year}")
                        };
                        match item.locator {
                            Some(ref loc) => format!("{base}, {}", loc.trim()),
                            None => base,
                        }
                    })
                    .collect();
                vec![TextRun::plain(format!("({})", parts.join("; ")))]
            }
        };

        // AuthorYear already applied per-entry language rules in `format_short_author`,
        // so mixed Chinese/English citation groups preserve `He et al., 2016; 王一等, 2025`.
        if rules.bracket_mode == CitationBracketMode::AuthorYear {
            return Ok(runs);
        }

        let any_cjk = resolved
            .iter()
            .filter_map(|(_, item)| db.record(&item.key))
            .any(|r| r.is_cjk);
        Ok(post_process_runs(
            runs,
            any_cjk,
            &rules.language_post_process,
        ))
    }

    /// Renders all cited bibliography entries in citation order (or alphabetical for AuthorYear).
    /// When `csl_style` is provided, delegates formatting to `hayagriva::BibliographyDriver`
    /// and layers language-aware post-processing on top (ADR-002).
    pub fn render_bibliography(
        &self,
        rules: &CitationRules,
    ) -> Result<Vec<Vec<TextRun>>, OoxmlError> {
        let Some(db) = self.db else {
            return Ok(Vec::new());
        };
        if self.order.is_empty() {
            return Ok(Vec::new());
        }

        if let Some(ref style) = self.csl_style {
            return self.render_with_hayagriva_csl(db, style, rules);
        }

        let mut keys = self.order.clone();
        if rules.bracket_mode == CitationBracketMode::AuthorYear {
            keys.sort_by(|a, b| {
                let ra = db.record(a);
                let rb = db.record(b);
                let fa = ra
                    .and_then(|r| r.authors.first())
                    .map(|p| p.literal.as_deref().unwrap_or(&p.family))
                    .unwrap_or("");
                let fb = rb
                    .and_then(|r| r.authors.first())
                    .map(|p| p.literal.as_deref().unwrap_or(&p.family))
                    .unwrap_or("");
                fa.cmp(fb).then_with(|| a.cmp(b))
            });
        }

        let is_ieee = rules.style.to_ascii_lowercase().starts_with("ieee");
        let mut entries = Vec::with_capacity(keys.len());
        for (i, key) in keys.iter().enumerate() {
            let rec = db.record(key).expect("registered key exists");
            let num = self.index_by_key.get(key).copied().unwrap_or(i + 1);
            let raw_runs = if is_ieee {
                format_entry_ieee(num, rec, &rules.language_post_process)
            } else {
                format_entry_gbt7714(num, rec, &rules.language_post_process)
            };
            entries.push(post_process_runs(
                raw_runs,
                rec.is_cjk,
                &rules.language_post_process,
            ));
        }
        Ok(entries)
    }

    fn render_with_hayagriva_csl(
        &self,
        db: &BibDatabase,
        style: &IndependentStyle,
        rules: &CitationRules,
    ) -> Result<Vec<Vec<TextRun>>, OoxmlError> {
        // Minimal clean English CSL locale fallback so external CSL 1.0.2 files work offline
        // without bundling CC-BY-SA locale archives (ADR-001).
        let fallback_locales = default_fallback_locales();
        let mut out = Vec::new();
        match &db.0 {
            BibDatabaseInner::Hayagriva { library, records } => {
                let mut driver = BibliographyDriver::new();
                for key in &self.order {
                    if let Some(entry) = library.get(key) {
                        driver.citation(CitationRequest::from_items(
                            vec![HayagrivaCiteItem::with_entry(entry)],
                            style,
                            &fallback_locales,
                        ));
                    }
                }
                let rendered =
                    driver.finish(BibliographyRequest::new(style, None, &fallback_locales));
                if let Some(bib) = rendered.bibliography {
                    for (idx, item) in bib.items.iter().enumerate() {
                        let is_cjk = records.get(&item.key).is_some_and(|r| r.is_cjk);
                        let mut runs = Vec::new();
                        if let Some(ref first) = item.first_field {
                            elem_child_to_runs(first, &mut runs);
                            runs.push(TextRun::plain(" "));
                        } else if !has_leading_bracket(&item.content)
                            && rules.bracket_mode != CitationBracketMode::AuthorYear
                        {
                            runs.push(TextRun::plain(format!("[{}] ", idx + 1)));
                        }
                        elem_children_to_runs(&item.content, &mut runs);
                        out.push(post_process_runs(
                            runs,
                            is_cjk,
                            &rules.language_post_process,
                        ));
                    }
                }
            }
            BibDatabaseInner::CslJson { items, records } => {
                let mut driver = BibliographyDriver::new();
                for key in &self.order {
                    if let Some(entry) = items.get(key) {
                        driver.citation(CitationRequest::from_items(
                            vec![HayagrivaCiteItem::with_entry(entry)],
                            style,
                            &fallback_locales,
                        ));
                    }
                }
                let rendered =
                    driver.finish(BibliographyRequest::new(style, None, &fallback_locales));
                if let Some(bib) = rendered.bibliography {
                    for (idx, item) in bib.items.iter().enumerate() {
                        let is_cjk = records.get(&item.key).is_some_and(|r| r.is_cjk);
                        let mut runs = Vec::new();
                        if let Some(ref first) = item.first_field {
                            elem_child_to_runs(first, &mut runs);
                            runs.push(TextRun::plain(" "));
                        } else if !has_leading_bracket(&item.content)
                            && rules.bracket_mode != CitationBracketMode::AuthorYear
                        {
                            runs.push(TextRun::plain(format!("[{}] ", idx + 1)));
                        }
                        elem_children_to_runs(&item.content, &mut runs);
                        out.push(post_process_runs(
                            runs,
                            is_cjk,
                            &rules.language_post_process,
                        ));
                    }
                }
            }
        }
        Ok(out)
    }
}

fn default_fallback_locales() -> Vec<Locale> {
    const EN_US_MINIMAL: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<locale xmlns="http://purl.org/net/xbiblio/csl" version="1.0" xml:lang="en-US">
  <terms>
    <term name="and">and</term>
    <term name="et-al">et al.</term>
    <term name="in">in</term>
    <term name="no-date">n.d.</term>
    <term name="page" form="short">
      <single>p.</single>
      <multiple>pp.</multiple>
    </term>
    <term name="volume" form="short">vol.</term>
    <term name="issue" form="short">no.</term>
    <term name="editor" form="short">
      <single>ed.</single>
      <multiple>eds.</multiple>
    </term>
  </terms>
</locale>"#;
    LocaleFile::from_xml(EN_US_MINIMAL)
        .map(Locale::from)
        .into_iter()
        .collect()
}

fn has_leading_bracket(children: &ElemChildren) -> bool {
    let mut s = String::new();
    let _ = children.write_buf(&mut s, hayagriva::BufWriteFormat::Plain);
    s.trim_start().starts_with('[')
}

fn elem_children_to_runs(children: &ElemChildren, out: &mut Vec<TextRun>) {
    for child in &children.0 {
        elem_child_to_runs(child, out);
    }
}

fn elem_child_to_runs(child: &ElemChild, out: &mut Vec<TextRun>) {
    match child {
        ElemChild::Text(formatted) => {
            if !formatted.text.is_empty() {
                out.push(TextRun {
                    text: formatted.text.clone(),
                    style: run_style_from_formatting(formatted.formatting),
                });
            }
        }
        ElemChild::Elem(elem) => elem_children_to_runs(&elem.children, out),
        ElemChild::Markup(m) => {
            if !m.is_empty() {
                out.push(TextRun::plain(m.clone()));
            }
        }
        ElemChild::Link { text, .. } => {
            if !text.text.is_empty() {
                out.push(TextRun {
                    text: text.text.clone(),
                    style: run_style_from_formatting(text.formatting),
                });
            }
        }
        ElemChild::Transparent { .. } => {}
    }
}

fn run_style_from_formatting(fmt: Formatting) -> RunStyle {
    RunStyle {
        italic: fmt.font_style == citationberg::FontStyle::Italic,
        bold: fmt.font_weight == citationberg::FontWeight::Bold,
        small_caps: fmt.font_variant == citationberg::FontVariant::SmallCaps,
        underline: fmt.text_decoration == citationberg::TextDecoration::Underline,
        superscript: fmt.vertical_align == citationberg::VerticalAlign::Sup,
        subscript: fmt.vertical_align == citationberg::VerticalAlign::Sub,
        ..RunStyle::default()
    }
}

/// Language-aware post-processor layered on top of CSL/built-in output (ADR-002).
pub fn post_process_runs(
    mut runs: Vec<TextRun>,
    is_cjk_entry: bool,
    opts: &CitationLanguagePostProcess,
) -> Vec<TextRun> {
    for run in &mut runs {
        let mut s = run.text.clone();
        if is_cjk_entry {
            s = replace_et_al_case_insensitive(&s, &opts.zh_et_al, true);
            if opts.cjk_punctuation {
                s = normalize_cjk_bib_punctuation(&s);
            }
        } else {
            // Ensure English entries standardize `et al` -> `opts.en_et_al` (e.g. `et al.`).
            s = normalize_en_et_al(&s, &opts.en_et_al);
        }
        // Collapse double spaces left by CSL templates.
        while s.contains("  ") {
            s = s.replace("  ", " ");
        }
        run.text = s;
    }
    runs
}

fn replace_et_al_case_insensitive(
    text: &str,
    replacement: &str,
    preserve_bib_period: bool,
) -> String {
    let lower = text.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    while i < text.len() {
        let rem = &lower[i..];
        let (matched_len, had_dot) = if rem.starts_with("et al.") {
            (Some(6), true)
        } else if rem.starts_with("et al") {
            let next = rem.as_bytes().get(5).copied();
            if next.is_none_or(|b| !b.is_ascii_alphanumeric()) {
                (Some(5), false)
            } else {
                (None, false)
            }
        } else {
            (None, false)
        };
        if let Some(len) = matched_len {
            let prev_ok = i == 0
                || !text[..i]
                    .chars()
                    .next_back()
                    .is_some_and(|c| c.is_ascii_alphanumeric());
            if prev_ok {
                out.push_str(replacement);
                // CSL absorbs author-suffix `.` into `et al.`; keep `.` for Chinese bibliography entries
                // when not followed immediately by another punctuation mark.
                if preserve_bib_period
                    && had_dot
                    && !replacement.ends_with('.')
                    && !replacement.ends_with('。')
                {
                    let after = text[i + len..].trim_start();
                    let next_is_punct = after.chars().next().is_some_and(|c| {
                        matches!(c, ',' | '.' | ';' | ':' | '，' | '。' | '；' | '：')
                    });
                    if !next_is_punct {
                        out.push('.');
                    }
                }
                i += len;
                continue;
            }
        }
        let ch = text[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn normalize_en_et_al(text: &str, en_et_al: &str) -> String {
    let mut s = replace_et_al_case_insensitive(text, en_et_al, false);
    // Avoid double dot if caller produced `et al..`
    let double_dot = format!("{en_et_al}.");
    if en_et_al.ends_with('.') && s.contains(&double_dot) {
        s = s.replace(&double_dot, en_et_al);
    }
    s
}

fn normalize_cjk_bib_punctuation(text: &str) -> String {
    text.replace(" ,", ",")
        .replace(" .", ".")
        .replace(" ，", "，")
        .replace(" 。", "。")
        .replace(" ；", "；")
        .replace(" ：", "：")
        .replace(",.", ".")
        .replace("..", ".")
        .replace("等..", "等.")
}

fn collapse_numeric_ranges(sorted_unique: &[usize]) -> String {
    if sorted_unique.is_empty() {
        return String::new();
    }
    let mut parts = Vec::new();
    let mut start = sorted_unique[0];
    let mut end = start;
    for &n in &sorted_unique[1..] {
        if n == end + 1 {
            end = n;
        } else {
            push_range(&mut parts, start, end);
            start = n;
            end = n;
        }
    }
    push_range(&mut parts, start, end);
    parts.join(", ")
}

fn push_range(parts: &mut Vec<String>, start: usize, end: usize) {
    if start == end {
        parts.push(start.to_string());
    } else if end == start + 1 {
        parts.push(start.to_string());
        parts.push(end.to_string());
    } else {
        parts.push(format!("{start}–{end}"));
    }
}

fn contains_cjk(s: &str) -> bool {
    s.chars().any(|c| {
        matches!(
            c as u32,
            0x3000..=0x303F
                | 0x3400..=0x4DBF
                | 0x4E00..=0x9FFF
                | 0xF900..=0xFAFF
                | 0xFF00..=0xFFEF
        )
    })
}

fn format_short_author(rec: &BibRecord, opts: &CitationLanguagePostProcess) -> String {
    let et_al = if rec.is_cjk {
        opts.zh_et_al.as_str()
    } else {
        opts.en_et_al.as_str()
    };
    match rec.authors.as_slice() {
        [] => "Anon.".to_string(),
        [a] => a.literal.clone().unwrap_or_else(|| a.family.clone()),
        [a, b] => {
            let fa = a.literal.as_deref().unwrap_or(&a.family);
            let fb = b.literal.as_deref().unwrap_or(&b.family);
            if rec.is_cjk {
                format!("{fa}、{fb}")
            } else {
                format!("{fa} & {fb}")
            }
        }
        [a, ..] => {
            let fa = a.literal.as_deref().unwrap_or(&a.family);
            if rec.is_cjk {
                format!("{fa}{et_al}")
            } else {
                format!("{fa} {et_al}")
            }
        }
    }
}

fn format_author_ieee(a: &BibAuthor) -> String {
    if let Some(ref lit) = a.literal {
        return lit.clone();
    }
    if contains_cjk(&a.family) || a.given.as_deref().is_some_and(contains_cjk) {
        return format!("{}{}", a.family, a.given.as_deref().unwrap_or(""));
    }
    match a.given.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(given) => {
            let initials: Vec<String> = given
                .split_whitespace()
                .filter_map(|tok| tok.chars().next().map(|c| format!("{c}.")))
                .collect();
            format!("{} {}", initials.join(" "), a.family)
        }
        None => a.family.clone(),
    }
}

fn format_author_gbt(a: &BibAuthor) -> String {
    if let Some(ref lit) = a.literal {
        return lit.clone();
    }
    if contains_cjk(&a.family) || a.given.as_deref().is_some_and(contains_cjk) {
        return format!("{}{}", a.family, a.given.as_deref().unwrap_or(""));
    }
    match a.given.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(given) => {
            let initials: String = given
                .split_whitespace()
                .filter_map(|tok| tok.chars().next())
                .collect();
            format!("{} {}", a.family, initials)
        }
        None => a.family.clone(),
    }
}

fn format_entry_ieee(
    num: usize,
    rec: &BibRecord,
    opts: &CitationLanguagePostProcess,
) -> Vec<TextRun> {
    let mut runs = vec![TextRun::plain(format!("[{num}] "))];
    let et_al = if rec.is_cjk {
        opts.zh_et_al.as_str()
    } else {
        opts.en_et_al.as_str()
    };

    if !rec.authors.is_empty() {
        let author_str = if rec.authors.len() > 6 {
            format!("{}, {}", format_author_ieee(&rec.authors[0]), et_al)
        } else {
            let names: Vec<String> = rec.authors.iter().map(format_author_ieee).collect();
            match names.as_slice() {
                [only] => only.clone(),
                [a, b] => format!("{a} and {b}"),
                _ => {
                    let (last, rest) = names.split_last().unwrap();
                    format!("{}, and {last}", rest.join(", "))
                }
            }
        };
        runs.push(TextRun::plain(format!("{author_str}, ")));
    }

    if rec.doc_type == BibDocType::Book {
        runs.push(TextRun {
            text: rec.title.clone(),
            style: RunStyle {
                italic: true,
                ..RunStyle::default()
            },
        });
        let mut tail = String::new();
        if let Some(ref loc) = rec.location {
            tail.push_str(&format!(". {loc}"));
            if let Some(ref p) = rec.publisher {
                tail.push_str(&format!(": {p}"));
            }
        } else if let Some(ref p) = rec.publisher {
            tail.push_str(&format!(". {p}"));
        }
        if let Some(ref yr) = rec.year {
            tail.push_str(&format!(", {yr}"));
        }
        tail.push('.');
        runs.push(TextRun::plain(tail));
    } else {
        runs.push(TextRun::plain(format!("\"{},\" ", rec.title)));
        if let Some(ref c) = rec.container {
            let venue = if rec.doc_type == BibDocType::ConferencePaper
                && !c.to_ascii_lowercase().starts_with("in ")
            {
                format!("in {c}")
            } else {
                c.clone()
            };
            runs.push(TextRun {
                text: venue,
                style: RunStyle {
                    italic: true,
                    ..RunStyle::default()
                },
            });
        }
        let mut tail = String::new();
        if let Some(ref vol) = rec.volume {
            tail.push_str(&format!(", vol. {vol}"));
        }
        if let Some(ref iss) = rec.issue {
            tail.push_str(&format!(", no. {iss}"));
        }
        if let Some(ref pages) = rec.pages {
            tail.push_str(&format!(", pp. {pages}"));
        }
        if let Some(ref yr) = rec.year {
            tail.push_str(&format!(", {yr}"));
        }
        tail.push('.');
        if let Some(ref doi) = rec.doi {
            tail.push_str(&format!(" doi: {doi}."));
        } else if rec.doc_type == BibDocType::Web {
            if let Some(ref url) = rec.url {
                tail.push_str(&format!(" [Online]. Available: {url}"));
            }
        }
        runs.push(TextRun::plain(tail));
    }
    runs
}

fn format_entry_gbt7714(
    num: usize,
    rec: &BibRecord,
    opts: &CitationLanguagePostProcess,
) -> Vec<TextRun> {
    let mut s = format!("[{num}] ");
    let et_al = if rec.is_cjk {
        opts.zh_et_al.as_str()
    } else {
        opts.en_et_al.as_str()
    };

    if !rec.authors.is_empty() {
        let displayed: Vec<String> = rec.authors.iter().take(3).map(format_author_gbt).collect();
        s.push_str(&displayed.join(", "));
        if rec.authors.len() > 3 {
            s.push_str(&format!(", {et_al}"));
        }
        s.push_str(". ");
    }

    s.push_str(&format!("{}[{}]. ", rec.title, rec.doc_type.gbt_tag()));

    match rec.doc_type {
        BibDocType::JournalArticle => {
            if let Some(ref c) = rec.container {
                s.push_str(c);
                s.push_str(", ");
            }
            if let Some(ref yr) = rec.year {
                s.push_str(yr);
            }
            if let Some(ref vol) = rec.volume {
                s.push_str(&format!(", {vol}"));
                if let Some(ref iss) = rec.issue {
                    s.push_str(&format!("({iss})"));
                }
            }
            if let Some(ref pages) = rec.pages {
                s.push_str(&format!(": {pages}"));
            }
            s.push('.');
        }
        BibDocType::ConferencePaper => {
            if let Some(ref c) = rec.container {
                s.push_str(&format!("//{c}. "));
            }
            if let Some(ref loc) = rec.location {
                s.push_str(&format!("{loc}: "));
            }
            if let Some(ref p) = rec.publisher {
                s.push_str(&format!("{p}, "));
            }
            if let Some(ref yr) = rec.year {
                s.push_str(yr);
            }
            if let Some(ref pages) = rec.pages {
                s.push_str(&format!(": {pages}"));
            }
            s.push('.');
        }
        BibDocType::Web => {
            if let Some(ref yr) = rec.year {
                s.push_str(&format!("({yr}). "));
            }
            if let Some(ref url) = rec.url {
                s.push_str(url);
                s.push('.');
            }
        }
        _ => {
            if let Some(ref loc) = rec.location {
                s.push_str(&format!("{loc}: "));
            }
            if let Some(ref p) = rec.publisher {
                s.push_str(&format!("{p}, "));
            }
            if let Some(ref yr) = rec.year {
                s.push_str(yr);
            }
            if let Some(ref pages) = rec.pages {
                s.push_str(&format!(": {pages}"));
            }
            s.push('.');
        }
    }

    if let Some(ref doi) = rec.doi {
        s.push_str(&format!(" DOI:{doi}."));
    }

    vec![TextRun::plain(s)]
}

fn record_from_hayagriva(entry: &Entry) -> BibRecord {
    let authors: Vec<BibAuthor> = entry
        .authors()
        .map(|list| list.iter().map(author_from_person).collect())
        .unwrap_or_default();

    let title = entry
        .title()
        .map(|t| t.value.to_str().into_owned())
        .unwrap_or_else(|| entry.key().to_string());

    let parent = entry.parents().first();
    let container = parent
        .and_then(|p| p.title())
        .map(|t| t.value.to_str().into_owned());
    let volume = entry
        .volume()
        .or_else(|| parent.and_then(|p| p.volume()))
        .map(format_maybe_numeric);
    let issue = entry
        .issue()
        .or_else(|| parent.and_then(|p| p.issue()))
        .map(format_maybe_numeric);
    let pages = entry.page_range().map(format_page_ranges);
    let year = entry
        .date_any()
        .or_else(|| parent.and_then(|p| p.date_any()))
        .map(|d| d.year.to_string());
    let publisher = entry
        .publisher()
        .or_else(|| parent.and_then(|p| p.publisher()))
        .and_then(|p| p.name())
        .map(|s| s.value.to_str().into_owned());
    let location = entry
        .location()
        .or_else(|| parent.and_then(|p| p.location()))
        .or_else(|| {
            entry
                .publisher()
                .or_else(|| parent.and_then(|p| p.publisher()))
                .and_then(|p| p.location())
        })
        .map(|s| s.value.to_str().into_owned());
    let doi = entry.doi().map(ToString::to_string);
    let url = entry.url_any().map(|u| u.value.to_string());

    let doc_type = match entry.entry_type() {
        EntryType::Article | EntryType::Periodical => {
            if parent.is_some_and(|p| {
                matches!(
                    p.entry_type(),
                    EntryType::Proceedings | EntryType::Conference
                )
            }) {
                BibDocType::ConferencePaper
            } else {
                BibDocType::JournalArticle
            }
        }
        EntryType::Proceedings | EntryType::Conference | EntryType::Anthos => {
            BibDocType::ConferencePaper
        }
        EntryType::Book | EntryType::Chapter | EntryType::Reference | EntryType::Anthology => {
            BibDocType::Book
        }
        EntryType::Thesis => BibDocType::Thesis,
        EntryType::Report => BibDocType::Report,
        EntryType::Patent => BibDocType::Patent,
        EntryType::Web | EntryType::Repository | EntryType::Blog | EntryType::Post => {
            BibDocType::Web
        }
        _ => BibDocType::Other,
    };

    let lang_is_zh = entry
        .language()
        .is_some_and(|l| l.language.as_str().eq_ignore_ascii_case("zh"));
    let is_cjk = lang_is_zh
        || contains_cjk(&title)
        || authors
            .iter()
            .any(|a| contains_cjk(&a.family) || a.literal.as_deref().is_some_and(contains_cjk));

    BibRecord {
        authors,
        title,
        container,
        volume,
        issue,
        pages,
        year,
        publisher,
        location,
        doi,
        url,
        doc_type,
        is_cjk,
    }
}

fn author_from_person(p: &Person) -> BibAuthor {
    BibAuthor {
        family: p.name.clone(),
        given: p.given_name.clone(),
        literal: None,
    }
}

fn format_maybe_numeric(v: &MaybeTyped<hayagriva::types::Numeric>) -> String {
    match v {
        MaybeTyped::Typed(n) => n.to_string(),
        MaybeTyped::String(s) => s.clone(),
    }
}

fn format_page_ranges(v: &MaybeTyped<hayagriva::types::PageRanges>) -> String {
    match v {
        MaybeTyped::Typed(pr) => pr
            .ranges
            .iter()
            .map(|r| match r {
                PageRangesPart::SinglePage(p) => p.to_string(),
                PageRangesPart::Range(a, b) | PageRangesPart::EscapedRange(a, b) => {
                    format!("{a}-{b}")
                }
                PageRangesPart::Ampersand => " & ".to_string(),
                PageRangesPart::Comma => ", ".to_string(),
            })
            .collect::<Vec<_>>()
            .join(", "),
        MaybeTyped::String(s) => s.clone(),
    }
}

fn record_from_csl_json(id: &str, item: &citationberg::json::Item) -> BibRecord {
    use citationberg::json::{DateValue, NameValue, Value};

    let get_str = |k: &str| {
        item.0
            .get(k)
            .and_then(Value::to_str)
            .map(|s| s.into_owned())
    };
    let authors: Vec<BibAuthor> = item
        .0
        .get("author")
        .and_then(|v| match v {
            Value::Names(ns) => Some(
                ns.iter()
                    .map(|n| match n {
                        NameValue::Literal(l) => BibAuthor {
                            family: l.literal.clone(),
                            given: None,
                            literal: Some(l.literal.clone()),
                        },
                        NameValue::Item(p) => BibAuthor {
                            family: p.family.clone(),
                            given: p.given.clone(),
                            literal: None,
                        },
                    })
                    .collect(),
            ),
            _ => None,
        })
        .unwrap_or_default();

    let title = get_str("title").unwrap_or_else(|| id.to_string());
    let year = item.0.get("issued").and_then(|v| match v {
        Value::Date(DateValue::DateParts { date_parts, .. }) => date_parts
            .0
            .first()
            .and_then(|d| d.0.first())
            .map(|y| y.to_string()),
        Value::Date(DateValue::Raw { raw, .. }) => Some(raw.start.year.to_string()),
        _ => None,
    });
    let doc_type = match get_str("type").as_deref() {
        Some("article-journal") | Some("article-magazine") | Some("article-newspaper") => {
            BibDocType::JournalArticle
        }
        Some("paper-conference") => BibDocType::ConferencePaper,
        Some("book") | Some("chapter") => BibDocType::Book,
        Some("thesis") => BibDocType::Thesis,
        Some("report") => BibDocType::Report,
        Some("patent") => BibDocType::Patent,
        Some("webpage") => BibDocType::Web,
        _ => BibDocType::Other,
    };
    let lang_is_zh = get_str("language").is_some_and(|l| l.to_ascii_lowercase().starts_with("zh"));
    let is_cjk = lang_is_zh
        || contains_cjk(&title)
        || authors
            .iter()
            .any(|a| contains_cjk(&a.family) || a.literal.as_deref().is_some_and(contains_cjk));

    BibRecord {
        authors,
        title,
        container: get_str("container-title"),
        volume: get_str("volume"),
        issue: get_str("issue"),
        pages: get_str("page"),
        year,
        publisher: get_str("publisher"),
        location: get_str("publisher-place"),
        doi: get_str("DOI"),
        url: get_str("URL"),
        doc_type,
        is_cjk,
    }
}
