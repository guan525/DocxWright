pub mod bibliography;
pub mod diff;
pub mod fields;
pub mod footnotes;
pub mod image_embed;
pub mod math;
pub mod table;

pub use bibliography::{extract_bibliography_keys, BibDatabase, CitationContext};
pub use diff::{compile_track_changes_diff, TrackChangesOptions, TrackChangesReport};
pub use fields::sanitize_bookmark_name;
pub use image_embed::DEFAULT_MIN_DPI;
pub use math::{MathConverter, Tex2WordMathConverter};

use dw_model::{
    BibliographyFormat, Block, BlockKind, CaptionRules, CitationRules, CrossRefTargetKind,
    Diagnostic, Document, FootnoteDef, FootnoteRules, ImagePreflightReport, IndentValue,
    InlineNode, LineSpacing, MathDisplayMode, PageNumberFormat, PageTemplateConfig,
    ResolvedPageConfig, ResolvedStyles, RoleStyle, RoleStylePatch, SectionBreakKind, SemanticRole,
    SourceSpan, TextRun,
};
use footnotes::{
    build_footnotes_xml, write_footnote_pr, write_footnote_reference, FootnoteRegistry,
    FOOTNOTES_CONTENT_TYPE, FOOTNOTES_REL_TYPE,
};
use image_embed::{write_figure_block, MediaRegistry, IMAGE_REL_TYPE};
use math::{write_display_math_block, write_omml_raw};
use quick_xml::events::{BytesDecl, BytesEnd, BytesStart, BytesText, Event};
use quick_xml::reader::Reader;
use quick_xml::writer::Writer;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, Cursor, Read, Write};
use std::path::{Path, PathBuf};
use table::write_table_block;
use thiserror::Error;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

/// Security limits applied whenever inspecting or validating `.docx` ZIP containers (AGENTS.md).
pub const MAX_ZIP_ENTRIES: usize = 512;
pub const MAX_ENTRY_UNCOMPRESSED_BYTES: u64 = 32 * 1024 * 1024; // 32 MiB
pub const MAX_TOTAL_UNCOMPRESSED_BYTES: u64 = 128 * 1024 * 1024; // 128 MiB

const REQUIRED_PARTS: &[&str] = &[
    "[Content_Types].xml",
    "_rels/.rels",
    "word/document.xml",
    "word/styles.xml",
    "word/settings.xml",
    "word/_rels/document.xml.rels",
];

#[derive(Debug, Error)]
pub enum OoxmlError {
    #[error("XML serialization error: {0}")]
    XmlWrite(#[from] quick_xml::Error),
    #[error("XML parse error in `{part}`: {source}")]
    XmlParse {
        part: String,
        source: quick_xml::Error,
    },
    #[error("ZIP archive error: {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("Unsafe ZIP entry path rejected: `{0}`")]
    UnsafeEntryPath(String),
    #[error("ZIP security limit exceeded: {0}")]
    LimitExceeded(String),
    #[error("Missing required OOXML part: `{0}`")]
    MissingPart(String),
    #[error("Invalid table structure: {0}")]
    InvalidTable(String),
    #[error("Unsafe asset path rejected: `{0}`")]
    UnsafeAssetPath(String),
    #[error("Image embedding error: {0}")]
    ImageError(String),
    #[error("OMML math conversion failed for `{latex}`: {message}")]
    MathConversion { latex: String, message: String },
    #[error("Footnote error: {0}")]
    Footnote(String),
    #[error("Bibliography/CSL error: {0}")]
    Bibliography(String),
    #[error("Invalid OOXML relationship or content-type: {0}")]
    InvalidRelationship(String),
}

/// Compilation context carrying Phase 2 academic assets, rules, and rendering flags.
#[derive(Debug, Clone)]
pub struct CompileContext {
    pub project_dir: Option<PathBuf>,
    pub bibliography_raw: Option<(String, BibliographyFormat)>,
    pub csl_xml: Option<String>,
    pub caption_rules: CaptionRules,
    pub table_rules: TableRulesAlias,
    pub citation_rules: CitationRules,
    pub footnote_rules: FootnoteRules,
    pub embed_anchors: bool,
    pub blind_mode: bool,
}

type TableRulesAlias = dw_model::TableRules;

impl Default for CompileContext {
    fn default() -> Self {
        Self {
            project_dir: None,
            bibliography_raw: None,
            csl_xml: None,
            caption_rules: CaptionRules::default(),
            table_rules: dw_model::TableRules::default(),
            citation_rules: CitationRules::default(),
            footnote_rules: FootnoteRules::default(),
            embed_anchors: true,
            blind_mode: false,
        }
    }
}

/// Rich output produced by `compile_to_docx_bytes_with_context`.
#[derive(Debug, Clone)]
pub struct CompileReport {
    pub bytes: Vec<u8>,
    pub image_reports: Vec<ImagePreflightReport>,
    pub diagnostics: Vec<Diagnostic>,
}

/// Outcome of atomically saving a compiled `.docx` file (ADR-006).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteOutcome {
    /// Successfully replaced the requested target path atomically.
    Written { path: PathBuf },
    /// Target path was locked (e.g., opened in Microsoft Word); wrote preview fallback instead.
    WrittenPreviewFallback {
        target: PathBuf,
        written_path: PathBuf,
        reason: String,
    },
}

/// Compiles a semantic `Document` into complete, valid `.docx` bytes using resolved semantic styles.
/// Kept backward-compatible with Phase 0/1 callers.
pub fn compile_to_docx_bytes(
    doc: &Document,
    styles: &ResolvedStyles,
    embed_anchors: bool,
) -> Result<Vec<u8>, OoxmlError> {
    let ctx = CompileContext {
        embed_anchors,
        ..CompileContext::default()
    };
    let report = compile_to_docx_bytes_with_context(doc, styles, &ctx)?;
    Ok(report.bytes)
}

/// Compiles a semantic `Document` with full Phase 2 academic support (tables, images, native OMML,
/// complex fields, native footnotes, and hayagriva/citationberg bibliography + language post-processing).
pub fn compile_to_docx_bytes_with_context(
    doc: &Document,
    styles: &ResolvedStyles,
    ctx: &CompileContext,
) -> Result<CompileReport, OoxmlError> {
    let bib_db = match ctx.bibliography_raw {
        Some((ref raw, fmt)) => Some(BibDatabase::parse(raw, fmt)?),
        None => None,
    };
    let mut cite_ctx = CitationContext::new(bib_db.as_ref(), ctx.csl_xml.as_deref())?;
    let math_converter =
        Tex2WordMathConverter::new(styles.role(SemanticRole::Body).font_east_asia.clone());

    let mut all_footnote_defs: Vec<FootnoteDef> = doc.footnotes.clone();
    collect_inline_footnote_defs(&doc.blocks, ctx.blind_mode, &mut all_footnote_defs);
    let mut footnote_registry = FootnoteRegistry::new(all_footnote_defs);

    let mut diagnostics = Vec::new();
    let doc_index =
        build_document_index(&doc.blocks, ctx.blind_mode, &mut cite_ctx, &mut diagnostics)?;

    let mut media_registry = MediaRegistry::new();
    let mut rel_allocator = RelAllocator::new(); // rId1=styles, rId2=settings

    let document_xml = build_document_xml(
        doc,
        styles,
        ctx,
        &doc_index,
        &math_converter,
        &mut cite_ctx,
        &mut footnote_registry,
        &mut media_registry,
        &mut rel_allocator,
        &mut diagnostics,
    )?;

    let footnotes_xml = if !footnote_registry.is_empty() {
        let entries = footnote_registry.entries();
        let xml = build_footnotes_xml(&entries, |writer, inlines| {
            let mut dummy_fn = FootnoteRegistry::default();
            render_inlines_common(
                writer,
                inlines,
                None,
                None,
                false,
                false,
                &doc_index,
                &math_converter,
                &mut cite_ctx,
                &ctx.citation_rules,
                &mut dummy_fn,
                &ctx.caption_rules,
            )
        })?;
        Some((rel_allocator.next_id(), xml))
    } else {
        None
    };

    diagnostics.append(&mut media_registry.diagnostics);

    let content_types =
        build_content_types(&media_registry.used_extensions, footnotes_xml.is_some());
    let doc_rels = build_document_rels(
        &media_registry.media,
        footnotes_xml.as_ref().map(|(id, _)| id.as_str()),
    );
    let styles_xml = build_styles_xml(styles, &doc.language)?;
    let settings_xml = build_settings_xml(&ctx.footnote_rules)?;
    let core_props_xml = build_core_props_xml(&doc.title, &doc.language, ctx.blind_mode)?;

    let mut buffer = Cursor::new(Vec::new());
    {
        let mut zip = ZipWriter::new(&mut buffer);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

        write_part(&mut zip, "[Content_Types].xml", options, &content_types)?;
        write_part(&mut zip, "_rels/.rels", options, &build_root_rels())?;
        write_part(&mut zip, "word/_rels/document.xml.rels", options, &doc_rels)?;
        write_part(&mut zip, "word/styles.xml", options, &styles_xml)?;
        write_part(&mut zip, "word/settings.xml", options, &settings_xml)?;
        write_part(&mut zip, "word/document.xml", options, &document_xml)?;
        if let Some((_, ref fn_xml)) = footnotes_xml {
            write_part(&mut zip, "word/footnotes.xml", options, fn_xml)?;
        }
        for media in &media_registry.media {
            write_part(&mut zip, &media.part_name, options, &media.bytes)?;
        }
        write_part(&mut zip, "docProps/core.xml", options, &core_props_xml)?;
        write_part(
            &mut zip,
            "docProps/app.xml",
            options,
            &build_app_props_xml(),
        )?;
        zip.finish()?;
    }

    Ok(CompileReport {
        bytes: buffer.into_inner(),
        image_reports: media_registry.reports,
        diagnostics,
    })
}

#[derive(Debug)]
struct RelAllocator {
    next_num: usize,
}

impl RelAllocator {
    fn new() -> Self {
        // rId1 = styles.xml, rId2 = settings.xml
        Self { next_num: 3 }
    }

    fn next_id(&mut self) -> String {
        let id = format!("rId{}", self.next_num);
        self.next_num += 1;
        id
    }
}

/// Pre-pass index mapping explicit labels and block IDs to sequential display numbers
/// so `SEQ` cached placeholders and `REF` cached values are accurate before Word updates fields.
#[derive(Debug, Default)]
struct DocumentIndex {
    figure_by_id: BTreeMap<String, usize>,
    table_by_id: BTreeMap<String, usize>,
    equation_by_id: BTreeMap<String, usize>,
    label_display: BTreeMap<String, String>,
    heading_counters: [usize; 6],
}

fn collect_inline_footnote_defs(blocks: &[Block], blind_mode: bool, out: &mut Vec<FootnoteDef>) {
    for block in blocks {
        match &block.kind {
            BlockKind::Slot {
                blind_hide,
                children,
                ..
            } => {
                if blind_mode && *blind_hide {
                    continue;
                }
                collect_inline_footnote_defs(children, blind_mode, out);
            }
            BlockKind::FootnoteDefinitions(defs) => out.extend(defs.iter().cloned()),
            _ => {}
        }
    }
}

fn build_document_index(
    blocks: &[Block],
    blind_mode: bool,
    cite_ctx: &mut CitationContext<'_>,
    diagnostics: &mut Vec<Diagnostic>,
) -> Result<DocumentIndex, OoxmlError> {
    let mut index = DocumentIndex::default();
    let mut warned_no_bib = BTreeSet::new();
    let mut fig_seq = 0usize;
    let mut tbl_seq = 0usize;
    let mut eq_seq = 0usize;
    walk_for_index(
        blocks,
        blind_mode,
        &mut index,
        &mut fig_seq,
        &mut tbl_seq,
        &mut eq_seq,
        cite_ctx,
        &mut warned_no_bib,
        diagnostics,
    )?;
    Ok(index)
}

#[allow(clippy::too_many_arguments)]
fn walk_for_index(
    blocks: &[Block],
    blind_mode: bool,
    index: &mut DocumentIndex,
    fig_seq: &mut usize,
    tbl_seq: &mut usize,
    eq_seq: &mut usize,
    cite_ctx: &mut CitationContext<'_>,
    warned_no_bib: &mut BTreeSet<String>,
    diagnostics: &mut Vec<Diagnostic>,
) -> Result<(), OoxmlError> {
    for block in blocks {
        match &block.kind {
            BlockKind::Slot {
                blind_hide,
                children,
                ..
            } => {
                if blind_mode && *blind_hide {
                    continue;
                }
                walk_for_index(
                    children,
                    blind_mode,
                    index,
                    fig_seq,
                    tbl_seq,
                    eq_seq,
                    cite_ctx,
                    warned_no_bib,
                    diagnostics,
                )?;
            }
            BlockKind::Heading { level } => {
                let lvl = (*level).clamp(1, 6) as usize;
                index.heading_counters[lvl - 1] += 1;
                for c in &mut index.heading_counters[lvl..] {
                    *c = 0;
                }
                let sec_num = index.heading_counters[..lvl]
                    .iter()
                    .map(|n| n.to_string())
                    .collect::<Vec<_>>()
                    .join(".");
                if let Some(ref lbl) = block.label {
                    index.label_display.insert(lbl.clone(), sec_num);
                }
                register_inlines_citations(
                    &block.inlines,
                    &block.span,
                    cite_ctx,
                    warned_no_bib,
                    diagnostics,
                )?;
            }
            BlockKind::Figure(fig) => {
                *fig_seq += 1;
                index.figure_by_id.insert(block.id.clone(), *fig_seq);
                if let Some(lbl) = fig.label.as_ref().or(block.label.as_ref()) {
                    index.label_display.insert(lbl.clone(), fig_seq.to_string());
                }
                if let Some(ref cap) = fig.caption {
                    register_inlines_citations(
                        cap,
                        &block.span,
                        cite_ctx,
                        warned_no_bib,
                        diagnostics,
                    )?;
                }
            }
            BlockKind::Table(tbl) => {
                *tbl_seq += 1;
                index.table_by_id.insert(block.id.clone(), *tbl_seq);
                if let Some(lbl) = tbl.label.as_ref().or(block.label.as_ref()) {
                    index.label_display.insert(lbl.clone(), tbl_seq.to_string());
                }
                if let Some(ref cap) = tbl.caption {
                    register_inlines_citations(
                        cap,
                        &block.span,
                        cite_ctx,
                        warned_no_bib,
                        diagnostics,
                    )?;
                }
                for row in tbl.header_rows.iter().chain(tbl.body_rows.iter()) {
                    for cell in &row.cells {
                        register_inlines_citations(
                            &cell.inlines,
                            &cell.span,
                            cite_ctx,
                            warned_no_bib,
                            diagnostics,
                        )?;
                    }
                }
                if let Some(ref note) = tbl.note {
                    register_inlines_citations(
                        note,
                        &block.span,
                        cite_ctx,
                        warned_no_bib,
                        diagnostics,
                    )?;
                }
            }
            BlockKind::DisplayMath(math) => {
                if math.numbered {
                    *eq_seq += 1;
                    index.equation_by_id.insert(block.id.clone(), *eq_seq);
                    if let Some(lbl) = math.label.as_ref().or(block.label.as_ref()) {
                        let disp = math
                            .custom_number
                            .clone()
                            .unwrap_or_else(|| eq_seq.to_string());
                        index.label_display.insert(lbl.clone(), format!("({disp})"));
                    }
                }
            }
            BlockKind::Paragraph | BlockKind::ListItem { .. } | BlockKind::BlockQuote => {
                register_inlines_citations(
                    &block.inlines,
                    &block.span,
                    cite_ctx,
                    warned_no_bib,
                    diagnostics,
                )?;
            }
            BlockKind::TocPlaceholder { .. }
            | BlockKind::SectionBreak(_)
            | BlockKind::BibliographyPlaceholder { .. }
            | BlockKind::FootnoteDefinitions(_) => {}
        }
    }
    Ok(())
}

fn register_inlines_citations(
    inlines: &[InlineNode],
    span: &SourceSpan,
    cite_ctx: &mut CitationContext<'_>,
    warned_no_bib: &mut BTreeSet<String>,
    diagnostics: &mut Vec<Diagnostic>,
) -> Result<(), OoxmlError> {
    for node in inlines {
        if let InlineNode::Citation(group) = node {
            for item in &group.items {
                if !cite_ctx.has_database() && warned_no_bib.insert(item.key.clone()) {
                    diagnostics.push(Diagnostic::warning(
                        "W3141",
                        span,
                        format!("@{}", item.key),
                        format!(
                            "citation `@{}` encountered without a loaded bibliography database; keeping literal placeholder",
                            item.key
                        ),
                        "configure `[project].bibliography` or pass `CompileContext.bibliography_raw`",
                    ));
                }
                cite_ctx.register_key(&item.key)?;
            }
        }
    }
    Ok(())
}

/// Compiles, writes to a sibling temp file, re-validates ZIP/XML structure, and atomically replaces `target`.
/// Falls back to `<stem>.preview.docx` if Windows reports the file is locked by Word (OS error 32).
pub fn write_docx_atomic(target: &Path, bytes: &[u8]) -> Result<WriteOutcome, OoxmlError> {
    if let Some(parent) = target.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }

    let file_name = target
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("output.docx");
    let tmp_path = target.with_file_name(format!(".{file_name}.{}.tmp", std::process::id()));

    {
        let mut tmp_file = File::create(&tmp_path)?;
        tmp_file.write_all(bytes)?;
        tmp_file.sync_all()?;
    }

    if let Err(err) = validate_docx_file(&tmp_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    match replace_file_atomic(&tmp_path, target) {
        Ok(()) => Ok(WriteOutcome::Written {
            path: target.to_path_buf(),
        }),
        Err(err) if is_windows_file_lock(&err) => {
            let preview_path = preview_fallback_path(target);
            replace_file_atomic(&tmp_path, &preview_path).inspect_err(|_| {
                let _ = fs::remove_file(&tmp_path);
            })?;
            Ok(WriteOutcome::WrittenPreviewFallback {
                target: target.to_path_buf(),
                written_path: preview_path,
                reason: err.to_string(),
            })
        }
        Err(err) => {
            let _ = fs::remove_file(&tmp_path);
            Err(OoxmlError::Io(err))
        }
    }
}

/// Re-opens and validates a `.docx` file with strict ZIP security bounds and XML well-formedness checks.
pub fn validate_docx_file(path: &Path) -> Result<ValidationSummary, OoxmlError> {
    let bytes = fs::read(path)?;
    validate_docx_bytes(&bytes)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationSummary {
    pub entry_count: usize,
    pub total_uncompressed_bytes: u64,
    pub parts: Vec<String>,
}

pub fn validate_docx_bytes(bytes: &[u8]) -> Result<ValidationSummary, OoxmlError> {
    let reader = Cursor::new(bytes);
    let mut archive = ZipArchive::new(reader)?;
    let entry_count = archive.len();
    if entry_count > MAX_ZIP_ENTRIES {
        return Err(OoxmlError::LimitExceeded(format!(
            "entry count {entry_count} exceeds limit {MAX_ZIP_ENTRIES}"
        )));
    }

    let mut total_bytes: u64 = 0;
    let mut seen_parts = BTreeSet::new();
    let mut parts = Vec::with_capacity(entry_count);
    let mut xml_contents: BTreeMap<String, Vec<u8>> = BTreeMap::new();

    for i in 0..entry_count {
        let entry = archive.by_index(i)?;
        let name = entry.name().to_string();
        ensure_safe_zip_path(&name)?;

        let mut data = Vec::new();
        let mut bounded = entry.take(MAX_ENTRY_UNCOMPRESSED_BYTES + 1);
        bounded.read_to_end(&mut data)?;
        let size = data.len() as u64;
        if size > MAX_ENTRY_UNCOMPRESSED_BYTES {
            return Err(OoxmlError::LimitExceeded(format!(
                "entry `{name}` exceeds {MAX_ENTRY_UNCOMPRESSED_BYTES} bytes"
            )));
        }
        total_bytes = total_bytes.saturating_add(size);
        if total_bytes > MAX_TOTAL_UNCOMPRESSED_BYTES {
            return Err(OoxmlError::LimitExceeded(format!(
                "total uncompressed bytes exceed {MAX_TOTAL_UNCOMPRESSED_BYTES}"
            )));
        }

        if name.ends_with(".xml") || name.ends_with(".rels") {
            verify_xml_well_formed(&name, &data)?;
            if matches!(
                name.as_str(),
                "[Content_Types].xml"
                    | "word/_rels/document.xml.rels"
                    | "word/document.xml"
                    | "word/footnotes.xml"
            ) {
                xml_contents.insert(name.clone(), data);
            }
        }

        seen_parts.insert(name.clone());
        parts.push(name);
    }

    for &required in REQUIRED_PARTS {
        if !seen_parts.contains(required) {
            return Err(OoxmlError::MissingPart(required.to_string()));
        }
    }

    validate_content_types_and_rels(&seen_parts, &xml_contents)?;

    Ok(ValidationSummary {
        entry_count,
        total_uncompressed_bytes: total_bytes,
        parts,
    })
}

fn validate_content_types_and_rels(
    seen_parts: &BTreeSet<String>,
    xml_contents: &BTreeMap<String, Vec<u8>>,
) -> Result<(), OoxmlError> {
    let ct_bytes = xml_contents
        .get("[Content_Types].xml")
        .ok_or_else(|| OoxmlError::MissingPart("[Content_Types].xml".to_string()))?;
    let (default_exts, overrides) = parse_content_types(ct_bytes)?;

    for part in seen_parts {
        if part.ends_with(".xml") || part.ends_with(".rels") || part.ends_with('/') {
            continue;
        }
        let ext = Path::new(part)
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_default();
        if !default_exts.contains(&ext) && !overrides.contains(&format!("/{part}")) {
            return Err(OoxmlError::InvalidRelationship(format!(
                "part `{part}` has no matching Default extension or Override in [Content_Types].xml"
            )));
        }
    }

    let rels_bytes = xml_contents
        .get("word/_rels/document.xml.rels")
        .ok_or_else(|| OoxmlError::MissingPart("word/_rels/document.xml.rels".to_string()))?;
    let rels = parse_relationships(rels_bytes)?;
    let mut seen_rids = BTreeSet::new();
    let mut footnotes_rel_registered = false;
    for (rid, target) in rels {
        if !seen_rids.insert(rid.clone()) {
            return Err(OoxmlError::InvalidRelationship(format!(
                "duplicate relationship Id `{rid}` in word/_rels/document.xml.rels"
            )));
        }
        ensure_safe_zip_path(&target)?;
        let resolved = format!("word/{target}");
        if !seen_parts.contains(&resolved) {
            return Err(OoxmlError::InvalidRelationship(format!(
                "relationship `{rid}` points to missing part `{resolved}`"
            )));
        }
        if target == "footnotes.xml" {
            footnotes_rel_registered = true;
        }
    }

    let doc_bytes = xml_contents
        .get("word/document.xml")
        .ok_or_else(|| OoxmlError::MissingPart("word/document.xml".to_string()))?;
    let doc_footnote_refs = parse_footnote_refs(doc_bytes)?;

    if seen_parts.contains("word/footnotes.xml") {
        if !footnotes_rel_registered {
            return Err(OoxmlError::InvalidRelationship(
                "word/footnotes.xml exists but is not registered in word/_rels/document.xml.rels"
                    .to_string(),
            ));
        }
        if !overrides.contains("/word/footnotes.xml") {
            return Err(OoxmlError::InvalidRelationship(
                "word/footnotes.xml exists but has no Override in [Content_Types].xml".to_string(),
            ));
        }
        let fn_bytes = xml_contents.get("word/footnotes.xml").unwrap();
        let (fn_ids, has_sep, has_cont) = parse_footnote_ids(fn_bytes)?;
        if !has_sep || !has_cont {
            return Err(OoxmlError::Footnote(
                "word/footnotes.xml missing required separator (id=-1) or continuationSeparator (id=0)"
                    .to_string(),
            ));
        }
        for ref_id in doc_footnote_refs {
            if !fn_ids.contains(&ref_id) {
                return Err(OoxmlError::Footnote(format!(
                    "document.xml references missing footnote id `{ref_id}`"
                )));
            }
        }
    } else if !doc_footnote_refs.is_empty() {
        return Err(OoxmlError::MissingPart("word/footnotes.xml".to_string()));
    }

    Ok(())
}

fn parse_content_types(bytes: &[u8]) -> Result<(BTreeSet<String>, BTreeSet<String>), OoxmlError> {
    let mut reader = Reader::from_reader(bytes);
    let mut buf = Vec::new();
    let mut exts = BTreeSet::new();
    let mut overrides = BTreeSet::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Eof) => break,
            Ok(Event::Empty(e)) | Ok(Event::Start(e)) => {
                let local = e.local_name();
                if local.as_ref() == b"Default" {
                    for attr in e.attributes().flatten() {
                        if attr.key.as_ref() == b"Extension" {
                            if let Ok(val) = attr.unescape_value() {
                                exts.insert(val.to_ascii_lowercase());
                            }
                        }
                    }
                } else if local.as_ref() == b"Override" {
                    for attr in e.attributes().flatten() {
                        if attr.key.as_ref() == b"PartName" {
                            if let Ok(val) = attr.unescape_value() {
                                overrides.insert(val.into_owned());
                            }
                        }
                    }
                }
            }
            Ok(_) => {}
            Err(source) => {
                return Err(OoxmlError::XmlParse {
                    part: "[Content_Types].xml".to_string(),
                    source,
                });
            }
        }
        buf.clear();
    }
    Ok((exts, overrides))
}

fn parse_relationships(bytes: &[u8]) -> Result<Vec<(String, String)>, OoxmlError> {
    let mut reader = Reader::from_reader(bytes);
    let mut buf = Vec::new();
    let mut rels = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Eof) => break,
            Ok(Event::Empty(e)) | Ok(Event::Start(e)) => {
                if e.local_name().as_ref() == b"Relationship" {
                    let mut id = None;
                    let mut target = None;
                    for attr in e.attributes().flatten() {
                        match attr.key.as_ref() {
                            b"Id" => id = attr.unescape_value().ok().map(|v| v.into_owned()),
                            b"Target" => {
                                target = attr.unescape_value().ok().map(|v| v.into_owned())
                            }
                            _ => {}
                        }
                    }
                    if let (Some(i), Some(t)) = (id, target) {
                        rels.push((i, t));
                    }
                }
            }
            Ok(_) => {}
            Err(source) => {
                return Err(OoxmlError::XmlParse {
                    part: "word/_rels/document.xml.rels".to_string(),
                    source,
                });
            }
        }
        buf.clear();
    }
    Ok(rels)
}

fn parse_footnote_ids(bytes: &[u8]) -> Result<(BTreeSet<String>, bool, bool), OoxmlError> {
    let mut reader = Reader::from_reader(bytes);
    let mut buf = Vec::new();
    let mut ids = BTreeSet::new();
    let mut has_sep = false;
    let mut has_cont = false;
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Eof) => break,
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => {
                if e.local_name().as_ref() == b"footnote" {
                    let mut id = None;
                    let mut ftype = None;
                    for attr in e.attributes().flatten() {
                        match attr.key.as_ref() {
                            b"w:id" => id = attr.unescape_value().ok().map(|v| v.into_owned()),
                            b"w:type" => ftype = attr.unescape_value().ok().map(|v| v.into_owned()),
                            _ => {}
                        }
                    }
                    if let Some(i) = id {
                        if ftype.as_deref() == Some("separator") && i == "-1" {
                            has_sep = true;
                        }
                        if ftype.as_deref() == Some("continuationSeparator") && i == "0" {
                            has_cont = true;
                        }
                        ids.insert(i);
                    }
                }
            }
            Ok(_) => {}
            Err(source) => {
                return Err(OoxmlError::XmlParse {
                    part: "word/footnotes.xml".to_string(),
                    source,
                });
            }
        }
        buf.clear();
    }
    Ok((ids, has_sep, has_cont))
}

fn parse_footnote_refs(bytes: &[u8]) -> Result<Vec<String>, OoxmlError> {
    let mut reader = Reader::from_reader(bytes);
    let mut buf = Vec::new();
    let mut refs = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Eof) => break,
            Ok(Event::Empty(e)) | Ok(Event::Start(e)) => {
                if e.local_name().as_ref() == b"footnoteReference" {
                    for attr in e.attributes().flatten() {
                        if attr.key.as_ref() == b"w:id" {
                            if let Ok(v) = attr.unescape_value() {
                                refs.push(v.into_owned());
                            }
                        }
                    }
                }
            }
            Ok(_) => {}
            Err(source) => {
                return Err(OoxmlError::XmlParse {
                    part: "word/document.xml".to_string(),
                    source,
                });
            }
        }
        buf.clear();
    }
    Ok(refs)
}

fn ensure_safe_zip_path(name: &str) -> Result<(), OoxmlError> {
    if name.starts_with('/') || name.starts_with('\\') || name.contains('\\') {
        return Err(OoxmlError::UnsafeEntryPath(name.to_string()));
    }
    if name.contains(':') {
        return Err(OoxmlError::UnsafeEntryPath(name.to_string()));
    }
    for segment in name.split('/') {
        if segment == ".." {
            return Err(OoxmlError::UnsafeEntryPath(name.to_string()));
        }
    }
    Ok(())
}

fn verify_xml_well_formed(part: &str, bytes: &[u8]) -> Result<(), OoxmlError> {
    let mut reader = Reader::from_reader(bytes);
    reader.config_mut().trim_text(false);
    let mut buf = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(source) => {
                return Err(OoxmlError::XmlParse {
                    part: part.to_string(),
                    source,
                });
            }
        }
        buf.clear();
    }
    Ok(())
}

fn write_part(
    zip: &mut ZipWriter<&mut Cursor<Vec<u8>>>,
    name: &str,
    options: SimpleFileOptions,
    bytes: &[u8],
) -> Result<(), OoxmlError> {
    zip.start_file(name, options)?;
    zip.write_all(bytes)?;
    Ok(())
}

fn replace_file_atomic(tmp_path: &Path, target: &Path) -> io::Result<()> {
    fs::rename(tmp_path, target)
}

fn is_windows_file_lock(err: &io::Error) -> bool {
    matches!(err.raw_os_error(), Some(32) | Some(33) | Some(5))
}

fn preview_fallback_path(target: &Path) -> PathBuf {
    let stem = target
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("current");
    target.with_file_name(format!("{stem}.preview.docx"))
}

fn build_content_types(used_extensions: &BTreeSet<String>, has_footnotes: bool) -> Vec<u8> {
    let mut out = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>"#,
    );
    for ext in used_extensions {
        let ct = match ext.as_str() {
            "png" => "image/png",
            "jpeg" | "jpg" => "image/jpeg",
            "tiff" | "tif" => "image/tiff",
            _ => continue,
        };
        out.push_str(&format!(
            "\n  <Default Extension=\"{ext}\" ContentType=\"{ct}\"/>"
        ));
    }
    out.push_str(
        r#"
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
  <Override PartName="/word/settings.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.settings+xml"/>"#,
    );
    if has_footnotes {
        out.push_str(&format!(
            "\n  <Override PartName=\"/word/footnotes.xml\" ContentType=\"{FOOTNOTES_CONTENT_TYPE}\"/>"
        ));
    }
    out.push_str(
        r#"
  <Override PartName="/docProps/core.xml" ContentType="application/vnd.openxmlformats-package.core-properties+xml"/>
  <Override PartName="/docProps/app.xml" ContentType="application/vnd.openxmlformats-officedocument.extended-properties+xml"/>
</Types>"#,
    );
    out.into_bytes()
}

fn build_root_rels() -> Vec<u8> {
    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties" Target="docProps/core.xml"/>
  <Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/extended-properties" Target="docProps/app.xml"/>
</Relationships>"#
        .as_bytes()
        .to_vec()
}

fn build_document_rels(
    media: &[image_embed::EmbeddedMedia],
    footnotes_rel_id: Option<&str>,
) -> Vec<u8> {
    let mut out = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/settings" Target="settings.xml"/>"#,
    );
    for item in media {
        out.push_str(&format!(
            "\n  <Relationship Id=\"{}\" Type=\"{IMAGE_REL_TYPE}\" Target=\"{}\"/>",
            item.rel_id, item.rel_target
        ));
    }
    if let Some(fid) = footnotes_rel_id {
        out.push_str(&format!(
            "\n  <Relationship Id=\"{fid}\" Type=\"{FOOTNOTES_REL_TYPE}\" Target=\"footnotes.xml\"/>"
        ));
    }
    out.push_str("\n</Relationships>");
    out.into_bytes()
}

fn build_settings_xml(footnote_rules: &FootnoteRules) -> Result<Vec<u8>, OoxmlError> {
    let mut writer = Writer::new(Cursor::new(Vec::new()));
    writer.write_event(Event::Decl(BytesDecl::new(
        "1.0",
        Some("UTF-8"),
        Some("yes"),
    )))?;

    let mut root = BytesStart::new("w:settings");
    root.push_attribute((
        "xmlns:w",
        "http://schemas.openxmlformats.org/wordprocessingml/2006/main",
    ));
    writer.write_event(Event::Start(root))?;

    // Strict CT_Settings order: footnotePr precedes compat.
    write_footnote_pr(&mut writer, footnote_rules)?;

    writer.write_event(Event::Start(BytesStart::new("w:compat")))?;
    let mut cs = BytesStart::new("w:compatSetting");
    cs.push_attribute(("w:name", "compatibilityMode"));
    cs.push_attribute(("w:uri", "http://schemas.microsoft.com/office/word"));
    cs.push_attribute(("w:val", "15"));
    writer.write_event(Event::Empty(cs))?;
    writer.write_event(Event::End(BytesEnd::new("w:compat")))?;

    writer.write_event(Event::End(BytesEnd::new("w:settings")))?;
    Ok(writer.into_inner().into_inner())
}

fn build_app_props_xml() -> Vec<u8> {
    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Properties xmlns="http://schemas.openxmlformats.org/officeDocument/2006/extended-properties">
  <Application>DocxWright</Application>
</Properties>"#
        .as_bytes()
        .to_vec()
}

fn build_core_props_xml(
    title: &str,
    language: &str,
    blind_mode: bool,
) -> Result<Vec<u8>, OoxmlError> {
    let mut writer = Writer::new(Cursor::new(Vec::new()));
    writer.write_event(Event::Decl(BytesDecl::new(
        "1.0",
        Some("UTF-8"),
        Some("yes"),
    )))?;

    let mut root = BytesStart::new("cp:coreProperties");
    root.push_attribute((
        "xmlns:cp",
        "http://schemas.openxmlformats.org/package/2006/metadata/core-properties",
    ));
    root.push_attribute(("xmlns:dc", "http://purl.org/dc/elements/1.1/"));
    writer.write_event(Event::Start(root))?;

    write_text_element(&mut writer, "dc:title", title)?;
    write_text_element(&mut writer, "dc:language", language)?;
    if !blind_mode {
        write_text_element(&mut writer, "cp:lastModifiedBy", "DocxWright")?;
    }

    writer.write_event(Event::End(BytesEnd::new("cp:coreProperties")))?;
    Ok(writer.into_inner().into_inner())
}

fn build_styles_xml(styles: &ResolvedStyles, language: &str) -> Result<Vec<u8>, OoxmlError> {
    let mut writer = Writer::new(Cursor::new(Vec::new()));
    writer.write_event(Event::Decl(BytesDecl::new(
        "1.0",
        Some("UTF-8"),
        Some("yes"),
    )))?;

    let mut root = BytesStart::new("w:styles");
    root.push_attribute((
        "xmlns:w",
        "http://schemas.openxmlformats.org/wordprocessingml/2006/main",
    ));
    writer.write_event(Event::Start(root))?;

    let body = styles.role(SemanticRole::Body);

    // docDefaults
    writer.write_event(Event::Start(BytesStart::new("w:docDefaults")))?;
    writer.write_event(Event::Start(BytesStart::new("w:rPrDefault")))?;
    write_role_rpr(&mut writer, body, Some(language), false)?;
    writer.write_event(Event::End(BytesEnd::new("w:rPrDefault")))?;

    writer.write_event(Event::Start(BytesStart::new("w:pPrDefault")))?;
    writer.write_event(Event::Start(BytesStart::new("w:pPr")))?;
    write_spacing(&mut writer, body)?;
    writer.write_event(Event::End(BytesEnd::new("w:pPr")))?;
    writer.write_event(Event::End(BytesEnd::new("w:pPrDefault")))?;
    writer.write_event(Event::End(BytesEnd::new("w:docDefaults")))?;

    // Emit Normal first (default paragraph style), then every other semantic role.
    write_role_style(&mut writer, SemanticRole::Body, body, true)?;
    for &role in SemanticRole::all_style_roles() {
        if role == SemanticRole::Body {
            continue;
        }
        write_role_style(&mut writer, role, styles.role(role), false)?;
    }

    // Character style for Word native footnote markers.
    let mut fn_char = BytesStart::new("w:style");
    fn_char.push_attribute(("w:type", "character"));
    fn_char.push_attribute(("w:styleId", "FootnoteReference"));
    writer.write_event(Event::Start(fn_char))?;
    write_empty_val(&mut writer, "w:name", "footnote reference")?;
    writer.write_event(Event::Start(BytesStart::new("w:rPr")))?;
    write_empty_val(&mut writer, "w:vertAlign", "superscript")?;
    writer.write_event(Event::End(BytesEnd::new("w:rPr")))?;
    writer.write_event(Event::End(BytesEnd::new("w:style")))?;

    writer.write_event(Event::End(BytesEnd::new("w:styles")))?;
    Ok(writer.into_inner().into_inner())
}

fn write_role_style(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    role: SemanticRole,
    style: &RoleStyle,
    is_default: bool,
) -> Result<(), OoxmlError> {
    let mut elem = BytesStart::new("w:style");
    elem.push_attribute(("w:type", "paragraph"));
    if is_default {
        elem.push_attribute(("w:default", "1"));
    }
    elem.push_attribute(("w:styleId", role.style_id()));
    writer.write_event(Event::Start(elem))?;

    write_empty_val(writer, "w:name", ooxml_style_name(role))?;
    if !is_default {
        write_empty_val(writer, "w:basedOn", "Normal")?;
        if role.heading_level().is_some() {
            write_empty_val(writer, "w:next", "Normal")?;
        }
    }
    if is_default || role.heading_level().is_some() {
        writer.write_event(Event::Empty(BytesStart::new("w:qFormat")))?;
    }

    // Paragraph properties strictly following CT_PPrBase element order.
    writer.write_event(Event::Start(BytesStart::new("w:pPr")))?;
    if style.keep_next {
        writer.write_event(Event::Empty(BytesStart::new("w:keepNext")))?;
    } else if !is_default {
        write_empty_val(writer, "w:keepNext", "0")?;
    }
    write_empty_val(
        writer,
        "w:widowControl",
        if style.widow_control { "1" } else { "0" },
    )?;
    write_spacing(writer, style)?;
    write_indent(writer, style)?;
    write_empty_val(writer, "w:jc", style.alignment.as_ooxml())?;
    if let Some(lvl) = role.heading_level() {
        write_empty_val(writer, "w:outlineLvl", &(lvl - 1).to_string())?;
    }
    writer.write_event(Event::End(BytesEnd::new("w:pPr")))?;

    write_role_rpr(writer, style, None, true)?;

    writer.write_event(Event::End(BytesEnd::new("w:style")))?;
    Ok(())
}

fn ooxml_style_name(role: SemanticRole) -> &'static str {
    match role {
        SemanticRole::Heading1 => "heading 1",
        SemanticRole::Heading2 => "heading 2",
        SemanticRole::Heading3 => "heading 3",
        SemanticRole::Heading4 => "heading 4",
        SemanticRole::Heading5 => "heading 5",
        SemanticRole::Heading6 => "heading 6",
        SemanticRole::Body => "Normal",
        SemanticRole::Abstract => "Abstract",
        SemanticRole::Highlights => "Highlights",
        SemanticRole::Credit => "Credit",
        SemanticRole::Acknowledgments => "Acknowledgments",
        SemanticRole::Biographies => "Biographies",
        SemanticRole::BlockQuote => "BlockQuote",
        SemanticRole::ListItem => "ListItem",
        SemanticRole::CaptionFigure => "CaptionFigure",
        SemanticRole::CaptionTable => "CaptionTable",
        SemanticRole::Footnote => "FootnoteText",
        SemanticRole::Bibliography => "Bibliography",
    }
}

fn write_spacing(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    style: &RoleStyle,
) -> Result<(), OoxmlError> {
    let mut sp = BytesStart::new("w:spacing");
    sp.push_attribute((
        "w:before",
        style.space_before.twips.max(0).to_string().as_str(),
    ));
    sp.push_attribute((
        "w:after",
        style.space_after.twips.max(0).to_string().as_str(),
    ));
    match style.line_spacing {
        LineSpacing::Multiple { lines_240ths } => {
            sp.push_attribute(("w:line", lines_240ths.to_string().as_str()));
            sp.push_attribute(("w:lineRule", "auto"));
        }
        LineSpacing::Exact { twips } => {
            sp.push_attribute(("w:line", twips.to_string().as_str()));
            sp.push_attribute(("w:lineRule", "exact"));
        }
        LineSpacing::AtLeast { twips } => {
            sp.push_attribute(("w:line", twips.to_string().as_str()));
            sp.push_attribute(("w:lineRule", "atLeast"));
        }
    }
    writer.write_event(Event::Empty(sp))?;
    Ok(())
}

fn write_indent(writer: &mut Writer<Cursor<Vec<u8>>>, style: &RoleStyle) -> Result<(), OoxmlError> {
    let mut ind = BytesStart::new("w:ind");
    ind.push_attribute((
        "w:left",
        style.left_indent.twips.max(0).to_string().as_str(),
    ));
    ind.push_attribute((
        "w:right",
        style.right_indent.twips.max(0).to_string().as_str(),
    ));
    match style.first_line_indent {
        IndentValue::Chars(hundredths) => {
            if hundredths > 0 {
                ind.push_attribute(("w:firstLineChars", hundredths.to_string().as_str()));
            } else {
                ind.push_attribute(("w:firstLine", "0"));
                ind.push_attribute(("w:firstLineChars", "0"));
            }
        }
        IndentValue::Length(len) => {
            ind.push_attribute(("w:firstLine", len.twips.max(0).to_string().as_str()));
            ind.push_attribute(("w:firstLineChars", "0"));
        }
    }
    writer.write_event(Event::Empty(ind))?;
    Ok(())
}

fn write_role_rpr(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    style: &RoleStyle,
    east_asia_lang: Option<&str>,
    explicit_toggle_off: bool,
) -> Result<(), OoxmlError> {
    writer.write_event(Event::Start(BytesStart::new("w:rPr")))?;
    let mut rfonts = BytesStart::new("w:rFonts");
    rfonts.push_attribute(("w:ascii", style.font_ascii.as_str()));
    rfonts.push_attribute(("w:hAnsi", style.font_h_ansi.as_str()));
    rfonts.push_attribute(("w:eastAsia", style.font_east_asia.as_str()));
    rfonts.push_attribute(("w:cs", style.font_cs.as_str()));
    writer.write_event(Event::Empty(rfonts))?;

    if style.bold {
        writer.write_event(Event::Empty(BytesStart::new("w:b")))?;
        writer.write_event(Event::Empty(BytesStart::new("w:bCs")))?;
    } else if explicit_toggle_off {
        write_empty_val(writer, "w:b", "0")?;
        write_empty_val(writer, "w:bCs", "0")?;
    }
    if style.italic {
        writer.write_event(Event::Empty(BytesStart::new("w:i")))?;
    } else if explicit_toggle_off {
        write_empty_val(writer, "w:i", "0")?;
    }
    if style.small_caps {
        writer.write_event(Event::Empty(BytesStart::new("w:smallCaps")))?;
    } else if explicit_toggle_off {
        write_empty_val(writer, "w:smallCaps", "0")?;
    }
    if let Some(ref color) = style.color {
        write_empty_val(writer, "w:color", color.as_str())?;
    }
    write_empty_val(writer, "w:sz", &style.size_half_pt.to_string())?;
    write_empty_val(writer, "w:szCs", &style.size_half_pt.to_string())?;

    if let Some(lang_ea) = east_asia_lang {
        let mut lang = BytesStart::new("w:lang");
        lang.push_attribute(("w:val", "en-US"));
        lang.push_attribute(("w:eastAsia", lang_ea));
        writer.write_event(Event::Empty(lang))?;
    }

    writer.write_event(Event::End(BytesEnd::new("w:rPr")))?;
    Ok(())
}

#[derive(Debug, Clone)]
struct ActiveSection {
    page: ResolvedPageConfig,
    break_kind: Option<SectionBreakKind>,
    pg_num_fmt: Option<PageNumberFormat>,
    pg_num_start: Option<u32>,
}

fn printable_width_twips(page: &ResolvedPageConfig) -> u32 {
    let (paper_w, _) = page.paper_size.dimensions_twips();
    let usable = paper_w
        .saturating_sub(page.margins.left.twips.max(0) as u32)
        .saturating_sub(page.margins.right.twips.max(0) as u32);
    let cols = u32::from(page.columns.clamp(1, 4));
    if cols > 1 {
        let gap = page.column_gap.twips.max(0) as u32;
        usable.saturating_sub(gap * (cols - 1)) / cols
    } else {
        usable
    }
}

fn resolved_page_from_template(tpl: &PageTemplateConfig) -> ResolvedPageConfig {
    ResolvedPageConfig {
        paper_size: tpl.size,
        margins: tpl.margins,
        columns: tpl.columns,
        column_gap: tpl.column_gap,
        line_numbers: tpl.line_numbers,
        page_limit: tpl.page_limit,
    }
}

#[allow(clippy::too_many_arguments)]
fn build_document_xml(
    doc: &Document,
    styles: &ResolvedStyles,
    ctx: &CompileContext,
    doc_index: &DocumentIndex,
    math_converter: &dyn MathConverter,
    cite_ctx: &mut CitationContext<'_>,
    footnote_registry: &mut FootnoteRegistry,
    media_registry: &mut MediaRegistry,
    rel_allocator: &mut RelAllocator,
    diagnostics: &mut Vec<Diagnostic>,
) -> Result<Vec<u8>, OoxmlError> {
    let mut writer = Writer::new(Cursor::new(Vec::new()));
    writer.write_event(Event::Decl(BytesDecl::new(
        "1.0",
        Some("UTF-8"),
        Some("yes"),
    )))?;

    let mut root = BytesStart::new("w:document");
    root.push_attribute((
        "xmlns:w",
        "http://schemas.openxmlformats.org/wordprocessingml/2006/main",
    ));
    root.push_attribute((
        "xmlns:w14",
        "http://schemas.microsoft.com/office/word/2010/wordml",
    ));
    root.push_attribute((
        "xmlns:m",
        "http://schemas.openxmlformats.org/officeDocument/2006/math",
    ));
    root.push_attribute((
        "xmlns:r",
        "http://schemas.openxmlformats.org/officeDocument/2006/relationships",
    ));
    root.push_attribute((
        "xmlns:wp",
        "http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing",
    ));
    root.push_attribute((
        "xmlns:a",
        "http://schemas.openxmlformats.org/drawingml/2006/main",
    ));
    root.push_attribute((
        "xmlns:pic",
        "http://schemas.openxmlformats.org/drawingml/2006/picture",
    ));
    root.push_attribute((
        "xmlns:mc",
        "http://schemas.openxmlformats.org/markup-compatibility/2006",
    ));
    root.push_attribute(("mc:Ignorable", "w14"));
    writer.write_event(Event::Start(root))?;

    writer.write_event(Event::Start(BytesStart::new("w:body")))?;

    let mut next_bookmark_id: usize = 1;
    let mut prev_ends_with_table = false;
    let mut active_section = ActiveSection {
        page: styles.page.clone(),
        break_kind: None,
        pg_num_fmt: None,
        pg_num_start: None,
    };

    for block in &doc.blocks {
        write_block(
            &mut writer,
            doc,
            block,
            styles,
            ctx,
            doc_index,
            math_converter,
            cite_ctx,
            footnote_registry,
            media_registry,
            rel_allocator,
            &mut active_section,
            &mut next_bookmark_id,
            &mut prev_ends_with_table,
            diagnostics,
        )?;
    }

    write_sect_pr(&mut writer, &active_section, &ctx.footnote_rules)?;

    writer.write_event(Event::End(BytesEnd::new("w:body")))?;
    writer.write_event(Event::End(BytesEnd::new("w:document")))?;
    Ok(writer.into_inner().into_inner())
}

fn write_sect_pr(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    section: &ActiveSection,
    footnote_rules: &FootnoteRules,
) -> Result<(), OoxmlError> {
    let page = &section.page;
    writer.write_event(Event::Start(BytesStart::new("w:sectPr")))?;

    // Strict CT_SectPr order: footnotePr -> type -> pgSz -> pgMar -> lnNumType -> pgNumType -> cols
    write_footnote_pr(writer, footnote_rules)?;

    if let Some(kind) = section.break_kind {
        let val = match kind {
            SectionBreakKind::NextPage => "nextPage",
            SectionBreakKind::Continuous => "continuous",
            SectionBreakKind::EvenPage => "evenPage",
            SectionBreakKind::OddPage => "oddPage",
        };
        write_empty_val(writer, "w:type", val)?;
    }

    let (w, h) = page.paper_size.dimensions_twips();
    let mut pg_sz = BytesStart::new("w:pgSz");
    pg_sz.push_attribute(("w:w", w.to_string().as_str()));
    pg_sz.push_attribute(("w:h", h.to_string().as_str()));
    writer.write_event(Event::Empty(pg_sz))?;

    let m = &page.margins;
    let mut pg_mar = BytesStart::new("w:pgMar");
    pg_mar.push_attribute(("w:top", m.top.twips.max(0).to_string().as_str()));
    pg_mar.push_attribute(("w:right", m.right.twips.max(0).to_string().as_str()));
    pg_mar.push_attribute(("w:bottom", m.bottom.twips.max(0).to_string().as_str()));
    pg_mar.push_attribute(("w:left", m.left.twips.max(0).to_string().as_str()));
    pg_mar.push_attribute(("w:header", m.header.twips.max(0).to_string().as_str()));
    pg_mar.push_attribute(("w:footer", m.footer.twips.max(0).to_string().as_str()));
    pg_mar.push_attribute(("w:gutter", m.gutter.twips.max(0).to_string().as_str()));
    writer.write_event(Event::Empty(pg_mar))?;

    if page.line_numbers {
        let mut ln = BytesStart::new("w:lnNumType");
        ln.push_attribute(("w:countBy", "1"));
        ln.push_attribute(("w:restart", "continuous"));
        writer.write_event(Event::Empty(ln))?;
    }

    if section.pg_num_fmt.is_some() || section.pg_num_start.is_some() {
        let mut pn = BytesStart::new("w:pgNumType");
        if let Some(fmt) = section.pg_num_fmt {
            let val = match fmt {
                PageNumberFormat::Decimal => "decimal",
                PageNumberFormat::LowerRoman => "lowerRoman",
                PageNumberFormat::UpperRoman => "upperRoman",
                PageNumberFormat::None => "none",
            };
            pn.push_attribute(("w:fmt", val));
        }
        if let Some(start) = section.pg_num_start {
            pn.push_attribute(("w:start", start.to_string().as_str()));
        }
        writer.write_event(Event::Empty(pn))?;
    }

    let cols = page.columns.clamp(1, 4);
    let mut cols_elem = BytesStart::new("w:cols");
    if cols > 1 {
        cols_elem.push_attribute(("w:num", cols.to_string().as_str()));
    }
    cols_elem.push_attribute(("w:space", page.column_gap.twips.max(0).to_string().as_str()));
    writer.write_event(Event::Empty(cols_elem))?;

    writer.write_event(Event::End(BytesEnd::new("w:sectPr")))?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn write_block(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    doc: &Document,
    block: &Block,
    styles: &ResolvedStyles,
    ctx: &CompileContext,
    doc_index: &DocumentIndex,
    math_converter: &dyn MathConverter,
    cite_ctx: &mut CitationContext<'_>,
    footnote_registry: &mut FootnoteRegistry,
    media_registry: &mut MediaRegistry,
    rel_allocator: &mut RelAllocator,
    active_section: &mut ActiveSection,
    next_bookmark_id: &mut usize,
    prev_ends_with_table: &mut bool,
    diagnostics: &mut Vec<Diagnostic>,
) -> Result<(), OoxmlError> {
    let embed_anchors = ctx.embed_anchors;
    let col_width = printable_width_twips(&active_section.page);

    match &block.kind {
        BlockKind::Slot {
            blind_hide,
            children,
            ..
        } => {
            if ctx.blind_mode && *blind_hide {
                return Ok(());
            }
            for child in children {
                write_block(
                    writer,
                    doc,
                    child,
                    styles,
                    ctx,
                    doc_index,
                    math_converter,
                    cite_ctx,
                    footnote_registry,
                    media_registry,
                    rel_allocator,
                    active_section,
                    next_bookmark_id,
                    prev_ends_with_table,
                    diagnostics,
                )?;
            }
            Ok(())
        }
        BlockKind::FootnoteDefinitions(_) => Ok(()),
        BlockKind::SectionBreak(spec) => {
            writer.write_event(Event::Start(BytesStart::new("w:p")))?;
            writer.write_event(Event::Start(BytesStart::new("w:pPr")))?;
            write_sect_pr(writer, active_section, &ctx.footnote_rules)?;
            writer.write_event(Event::End(BytesEnd::new("w:pPr")))?;
            writer.write_event(Event::End(BytesEnd::new("w:p")))?;

            if let Some(ref cfg) = spec.page_config {
                active_section.page = resolved_page_from_template(cfg);
            }
            active_section.break_kind = Some(spec.kind);
            active_section.pg_num_fmt = spec.page_number_format;
            active_section.pg_num_start = spec.page_number_start;
            *prev_ends_with_table = false;
            Ok(())
        }
        BlockKind::Table(table) => {
            let cap_pos = table
                .caption_position
                .unwrap_or(ctx.caption_rules.table_position);
            let starts_with_tbl =
                table.caption.is_none() || cap_pos == dw_model::CaptionPosition::Below;
            let ends_with_tbl = table.note.is_none()
                && (table.caption.is_none() || cap_pos == dw_model::CaptionPosition::Above);
            if *prev_ends_with_table && starts_with_tbl {
                write_table_separator_para(writer)?;
            }
            let seq_num = doc_index.table_by_id.get(&block.id).copied().unwrap_or(1);
            write_table_block(
                writer,
                table,
                block.label.as_deref(),
                &block.para_id,
                embed_anchors,
                seq_num,
                col_width,
                &ctx.caption_rules,
                &ctx.table_rules,
                next_bookmark_id,
                |w, inlines, _align, force_bold, force_underline| {
                    render_inlines_common(
                        w,
                        inlines,
                        None,
                        None,
                        force_bold,
                        force_underline,
                        doc_index,
                        math_converter,
                        cite_ctx,
                        &ctx.citation_rules,
                        footnote_registry,
                        &ctx.caption_rules,
                    )
                },
            )?;
            *prev_ends_with_table = ends_with_tbl;
            Ok(())
        }
        BlockKind::Figure(figure) => {
            let seq_num = doc_index.figure_by_id.get(&block.id).copied().unwrap_or(1);
            write_figure_block(
                writer,
                figure,
                block.label.as_deref(),
                &block.para_id,
                &block.span,
                embed_anchors,
                ctx.project_dir.as_deref(),
                seq_num,
                col_width,
                &ctx.caption_rules,
                media_registry,
                || rel_allocator.next_id(),
                next_bookmark_id,
                |w, inlines| {
                    render_inlines_common(
                        w,
                        inlines,
                        None,
                        None,
                        false,
                        false,
                        doc_index,
                        math_converter,
                        cite_ctx,
                        &ctx.citation_rules,
                        footnote_registry,
                        &ctx.caption_rules,
                    )
                },
            )?;
            *prev_ends_with_table = false;
            Ok(())
        }
        BlockKind::DisplayMath(math) => {
            if *prev_ends_with_table && math.numbered {
                write_table_separator_para(writer)?;
            }
            let seq_num = doc_index
                .equation_by_id
                .get(&block.id)
                .copied()
                .unwrap_or(1);
            write_display_math_block(
                writer,
                math,
                block.label.as_deref(),
                &block.para_id,
                &block.span,
                embed_anchors,
                seq_num,
                col_width,
                math_converter,
                next_bookmark_id,
                diagnostics,
            )?;
            *prev_ends_with_table = math.numbered;
            Ok(())
        }
        BlockKind::TocPlaceholder { title, max_level } => {
            *prev_ends_with_table = false;
            if let Some(ref t) = title {
                write_simple_heading_like_para(writer, t, SemanticRole::Body, true)?;
            }
            let mut p = BytesStart::new("w:p");
            if embed_anchors {
                p.push_attribute(("w14:paraId", block.para_id.as_str()));
                p.push_attribute(("w14:textId", "77777777"));
            }
            writer.write_event(Event::Start(p))?;
            writer.write_event(Event::Start(BytesStart::new("w:pPr")))?;
            write_empty_val(writer, "w:pStyle", SemanticRole::Body.style_id())?;
            write_empty_val(writer, "w:jc", "left")?;
            writer.write_event(Event::End(BytesEnd::new("w:pPr")))?;
            let placeholder = if doc.language.to_ascii_lowercase().starts_with("zh") {
                "目录（请在 Microsoft Word 中右键“更新域”刷新）"
            } else {
                "Table of Contents (right-click and select Update Field in Microsoft Word)"
            };
            fields::write_toc_field(writer, *max_level, placeholder)?;
            writer.write_event(Event::End(BytesEnd::new("w:p")))?;
            Ok(())
        }
        BlockKind::BibliographyPlaceholder { title } => {
            *prev_ends_with_table = false;
            let heading = title.as_deref().unwrap_or_else(|| {
                if doc.language.to_ascii_lowercase().starts_with("zh") {
                    "参考文献"
                } else {
                    "References"
                }
            });
            write_simple_heading_like_para(writer, heading, SemanticRole::Heading1, false)?;
            let entries = cite_ctx.render_bibliography(&ctx.citation_rules)?;
            for (idx, entry_runs) in entries.into_iter().enumerate() {
                let mut p = BytesStart::new("w:p");
                if embed_anchors {
                    let pid = dw_model::deterministic_para_id(&format!("bib:{idx}"), idx);
                    p.push_attribute(("w14:paraId", pid.as_str()));
                    p.push_attribute(("w14:textId", "77777777"));
                }
                writer.write_event(Event::Start(p))?;
                writer.write_event(Event::Start(BytesStart::new("w:pPr")))?;
                write_empty_val(writer, "w:pStyle", SemanticRole::Bibliography.style_id())?;
                let mut ind = BytesStart::new("w:ind");
                ind.push_attribute(("w:left", "420"));
                ind.push_attribute(("w:hanging", "420"));
                writer.write_event(Event::Empty(ind))?;
                writer.write_event(Event::End(BytesEnd::new("w:pPr")))?;
                for run in &entry_runs {
                    write_run(writer, run, None, false, false)?;
                }
                writer.write_event(Event::End(BytesEnd::new("w:p")))?;
            }
            Ok(())
        }
        BlockKind::Heading { .. }
        | BlockKind::Paragraph
        | BlockKind::ListItem { .. }
        | BlockKind::BlockQuote => {
            *prev_ends_with_table = false;
            let node_patch = styles.node_patch(block.label.as_deref(), &block.id);

            let mut p = BytesStart::new("w:p");
            if embed_anchors {
                p.push_attribute(("w14:paraId", block.para_id.as_str()));
                p.push_attribute(("w14:textId", "77777777"));
            }
            writer.write_event(Event::Start(p))?;

            writer.write_event(Event::Start(BytesStart::new("w:pPr")))?;
            write_empty_val(writer, "w:pStyle", block.role.style_id())?;
            if let Some(ref patch) = node_patch {
                write_node_ppr_overrides(writer, patch)?;
            }
            writer.write_event(Event::End(BytesEnd::new("w:pPr")))?;

            let bookmark_id = if embed_anchors {
                block.label.as_ref().map(|label| {
                    let id = *next_bookmark_id;
                    *next_bookmark_id += 1;
                    let name = sanitize_bookmark_name(label);
                    (id, name)
                })
            } else {
                None
            };

            if let Some((id, ref name)) = bookmark_id {
                fields::write_bookmark_start(writer, id, name)?;
            }

            if let BlockKind::ListItem {
                ordered,
                index,
                level,
            } = &block.kind
            {
                let indent = "  ".repeat(usize::from(*level));
                let marker = if *ordered {
                    format!("{indent}{}. ", index.unwrap_or(1))
                } else {
                    format!("{indent}• ")
                };
                write_run(
                    writer,
                    &TextRun::plain(marker),
                    node_patch.as_ref(),
                    false,
                    false,
                )?;
            }

            render_inlines_common(
                writer,
                &block.inlines,
                node_patch.as_ref(),
                None,
                false,
                false,
                doc_index,
                math_converter,
                cite_ctx,
                &ctx.citation_rules,
                footnote_registry,
                &ctx.caption_rules,
            )?;

            if let Some((id, _)) = bookmark_id {
                fields::write_bookmark_end(writer, id)?;
            }

            writer.write_event(Event::End(BytesEnd::new("w:p")))?;
            Ok(())
        }
    }
}

fn write_simple_heading_like_para(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    text: &str,
    role: SemanticRole,
    force_bold: bool,
) -> Result<(), OoxmlError> {
    writer.write_event(Event::Start(BytesStart::new("w:p")))?;
    writer.write_event(Event::Start(BytesStart::new("w:pPr")))?;
    write_empty_val(writer, "w:pStyle", role.style_id())?;
    writer.write_event(Event::End(BytesEnd::new("w:pPr")))?;
    write_run(writer, &TextRun::plain(text), None, force_bold, false)?;
    writer.write_event(Event::End(BytesEnd::new("w:p")))?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn render_inlines_common(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    inlines: &[InlineNode],
    node_patch: Option<&RoleStylePatch>,
    _unused: Option<()>,
    force_bold: bool,
    force_underline: bool,
    doc_index: &DocumentIndex,
    math_converter: &dyn MathConverter,
    cite_ctx: &mut CitationContext<'_>,
    citation_rules: &CitationRules,
    footnote_registry: &mut FootnoteRegistry,
    caption_rules: &CaptionRules,
) -> Result<(), OoxmlError> {
    for node in inlines {
        match node {
            InlineNode::Text(run) => {
                write_run(writer, run, node_patch, force_bold, force_underline)?;
            }
            InlineNode::InlineMath(math) => {
                let res = math_converter.convert(&math.latex, MathDisplayMode::Inline)?;
                write_omml_raw(writer, &res.omml_xml)?;
            }
            InlineNode::Citation(group) => {
                let runs = cite_ctx.format_citation_group(group, citation_rules)?;
                for run in &runs {
                    write_run(writer, run, node_patch, force_bold, force_underline)?;
                }
            }
            InlineNode::CrossRef(xref) => {
                let cached =
                    format_crossref_cache(&xref.target_label, xref.kind, doc_index, caption_rules);
                fields::write_ref_field(writer, &xref.target_label, &cached, node_patch)?;
            }
            InlineNode::FootnoteRef(fref) => {
                let id = footnote_registry.register_ref(&fref.id)?;
                write_footnote_reference(writer, id)?;
            }
            InlineNode::LineBreak => {
                writer.write_event(Event::Start(BytesStart::new("w:r")))?;
                writer.write_event(Event::Empty(BytesStart::new("w:br")))?;
                writer.write_event(Event::End(BytesEnd::new("w:r")))?;
            }
        }
    }
    Ok(())
}

fn format_crossref_cache(
    label: &str,
    kind: CrossRefTargetKind,
    doc_index: &DocumentIndex,
    caption_rules: &CaptionRules,
) -> String {
    match doc_index.label_display.get(label) {
        Some(num) => match kind {
            CrossRefTargetKind::Figure => format!("{} {num}", caption_rules.figure_prefix),
            CrossRefTargetKind::Table => format!("{} {num}", caption_rules.table_prefix),
            CrossRefTargetKind::Equation => format!("式 {num}"),
            CrossRefTargetKind::Section => num.clone(),
            _ => num.clone(),
        },
        None => label.to_string(),
    }
}

fn write_node_ppr_overrides(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    patch: &RoleStylePatch,
) -> Result<(), OoxmlError> {
    if let Some(keep_next) = patch.keep_next {
        write_empty_val(writer, "w:keepNext", if keep_next { "1" } else { "0" })?;
    }
    if let Some(widow) = patch.widow_control {
        write_empty_val(writer, "w:widowControl", if widow { "1" } else { "0" })?;
    }
    if patch.space_before.is_some() || patch.space_after.is_some() || patch.line_spacing.is_some() {
        let mut sp = BytesStart::new("w:spacing");
        if let Some(before) = patch.space_before {
            sp.push_attribute(("w:before", before.twips.max(0).to_string().as_str()));
        }
        if let Some(after) = patch.space_after {
            sp.push_attribute(("w:after", after.twips.max(0).to_string().as_str()));
        }
        if let Some(ls) = patch.line_spacing {
            match ls {
                LineSpacing::Multiple { lines_240ths } => {
                    sp.push_attribute(("w:line", lines_240ths.to_string().as_str()));
                    sp.push_attribute(("w:lineRule", "auto"));
                }
                LineSpacing::Exact { twips } => {
                    sp.push_attribute(("w:line", twips.to_string().as_str()));
                    sp.push_attribute(("w:lineRule", "exact"));
                }
                LineSpacing::AtLeast { twips } => {
                    sp.push_attribute(("w:line", twips.to_string().as_str()));
                    sp.push_attribute(("w:lineRule", "atLeast"));
                }
            }
        }
        writer.write_event(Event::Empty(sp))?;
    }
    if patch.left_indent.is_some()
        || patch.right_indent.is_some()
        || patch.first_line_indent.is_some()
    {
        let mut ind = BytesStart::new("w:ind");
        if let Some(left) = patch.left_indent {
            ind.push_attribute(("w:left", left.twips.max(0).to_string().as_str()));
        }
        if let Some(right) = patch.right_indent {
            ind.push_attribute(("w:right", right.twips.max(0).to_string().as_str()));
        }
        if let Some(first) = patch.first_line_indent {
            match first {
                IndentValue::Chars(hundredths) => {
                    if hundredths > 0 {
                        ind.push_attribute(("w:firstLineChars", hundredths.to_string().as_str()));
                    } else {
                        ind.push_attribute(("w:firstLine", "0"));
                        ind.push_attribute(("w:firstLineChars", "0"));
                    }
                }
                IndentValue::Length(len) => {
                    ind.push_attribute(("w:firstLine", len.twips.max(0).to_string().as_str()));
                    ind.push_attribute(("w:firstLineChars", "0"));
                }
            }
        }
        writer.write_event(Event::Empty(ind))?;
    }
    if let Some(align) = patch.alignment {
        write_empty_val(writer, "w:jc", align.as_ooxml())?;
    }
    Ok(())
}

fn write_run(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    run: &TextRun,
    node_patch: Option<&RoleStylePatch>,
    force_bold: bool,
    force_underline: bool,
) -> Result<(), OoxmlError> {
    let segments: Vec<&str> = run.text.split('\n').collect();
    for (idx, seg) in segments.iter().enumerate() {
        writer.write_event(Event::Start(BytesStart::new("w:r")))?;

        let is_bold = run.style.bold || force_bold;
        let is_underline = run.style.underline || force_underline;
        let has_inline_props = is_bold
            || run.style.italic
            || run.style.code
            || run.style.superscript
            || run.style.subscript
            || is_underline
            || run.style.strikethrough
            || run.style.small_caps
            || run.style.color.is_some();
        let has_node_rpr = node_patch.is_some_and(|p| {
            p.font_ascii.is_some()
                || p.font_h_ansi.is_some()
                || p.font_east_asia.is_some()
                || p.font_cs.is_some()
                || p.size_half_pt.is_some()
                || p.bold.is_some()
                || p.italic.is_some()
                || p.small_caps.is_some()
                || p.color.is_some()
        });

        if has_inline_props || has_node_rpr {
            writer.write_event(Event::Start(BytesStart::new("w:rPr")))?;
            if run.style.code {
                let mut rfonts = BytesStart::new("w:rFonts");
                rfonts.push_attribute(("w:ascii", "Consolas"));
                rfonts.push_attribute(("w:hAnsi", "Consolas"));
                rfonts.push_attribute(("w:eastAsia", "Consolas"));
                rfonts.push_attribute(("w:cs", "Consolas"));
                writer.write_event(Event::Empty(rfonts))?;
            } else if let Some(patch) = node_patch {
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

            if is_bold {
                writer.write_event(Event::Empty(BytesStart::new("w:b")))?;
                writer.write_event(Event::Empty(BytesStart::new("w:bCs")))?;
            } else if let Some(b) = node_patch.and_then(|p| p.bold) {
                write_empty_val(writer, "w:b", if b { "1" } else { "0" })?;
                write_empty_val(writer, "w:bCs", if b { "1" } else { "0" })?;
            }
            if run.style.italic {
                writer.write_event(Event::Empty(BytesStart::new("w:i")))?;
            } else if let Some(i) = node_patch.and_then(|p| p.italic) {
                write_empty_val(writer, "w:i", if i { "1" } else { "0" })?;
            }
            if run.style.small_caps {
                writer.write_event(Event::Empty(BytesStart::new("w:smallCaps")))?;
            } else if let Some(sc) = node_patch.and_then(|p| p.small_caps) {
                write_empty_val(writer, "w:smallCaps", if sc { "1" } else { "0" })?;
            }
            if run.style.strikethrough {
                writer.write_event(Event::Empty(BytesStart::new("w:strike")))?;
            }
            if let Some(color) = run
                .style
                .color
                .as_ref()
                .or_else(|| node_patch.and_then(|p| p.color.as_ref()))
            {
                write_empty_val(writer, "w:color", color.as_str())?;
            }
            if let Some(sz) = node_patch.and_then(|p| p.size_half_pt) {
                write_empty_val(writer, "w:sz", &sz.to_string())?;
                write_empty_val(writer, "w:szCs", &sz.to_string())?;
            }
            if run.style.code {
                let mut shd = BytesStart::new("w:shd");
                shd.push_attribute(("w:val", "clear"));
                shd.push_attribute(("w:color", "auto"));
                shd.push_attribute(("w:fill", "F2F2F2"));
                writer.write_event(Event::Empty(shd))?;
            }
            if is_underline {
                write_empty_val(writer, "w:u", "single")?;
            }
            if run.style.superscript {
                write_empty_val(writer, "w:vertAlign", "superscript")?;
            } else if run.style.subscript {
                write_empty_val(writer, "w:vertAlign", "subscript")?;
            }
            writer.write_event(Event::End(BytesEnd::new("w:rPr")))?;
        }

        if idx > 0 {
            writer.write_event(Event::Empty(BytesStart::new("w:br")))?;
        }
        if !seg.is_empty() {
            let mut t = BytesStart::new("w:t");
            t.push_attribute(("xml:space", "preserve"));
            writer.write_event(Event::Start(t))?;
            writer.write_event(Event::Text(BytesText::new(seg)))?;
            writer.write_event(Event::End(BytesEnd::new("w:t")))?;
        }

        writer.write_event(Event::End(BytesEnd::new("w:r")))?;
    }
    Ok(())
}

/// Inserts a tiny empty paragraph between adjacent `<w:tbl>` elements so Microsoft Word
/// never silently merges two consecutive tables (e.g. a data table followed by a numbered equation).
fn write_table_separator_para(writer: &mut Writer<Cursor<Vec<u8>>>) -> Result<(), OoxmlError> {
    writer.write_event(Event::Start(BytesStart::new("w:p")))?;
    writer.write_event(Event::Start(BytesStart::new("w:pPr")))?;
    let mut sp = BytesStart::new("w:spacing");
    sp.push_attribute(("w:before", "0"));
    sp.push_attribute(("w:after", "0"));
    sp.push_attribute(("w:line", "40"));
    sp.push_attribute(("w:lineRule", "exact"));
    writer.write_event(Event::Empty(sp))?;
    writer.write_event(Event::End(BytesEnd::new("w:pPr")))?;
    writer.write_event(Event::End(BytesEnd::new("w:p")))?;
    Ok(())
}

fn write_empty_val(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    tag: &str,
    val: &str,
) -> Result<(), OoxmlError> {
    let mut elem = BytesStart::new(tag);
    elem.push_attribute(("w:val", val));
    writer.write_event(Event::Empty(elem))?;
    Ok(())
}

fn write_text_element(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    tag: &str,
    text: &str,
) -> Result<(), OoxmlError> {
    writer.write_event(Event::Start(BytesStart::new(tag)))?;
    writer.write_event(Event::Text(BytesText::new(text)))?;
    writer.write_event(Event::End(BytesEnd::new(tag)))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use dw_model::{
        deterministic_para_id, FontConfig, InlineNode, RgbColor, RunStyle, SourceSpan,
        SpecialSlotKind, TextAlignment,
    };

    fn sample_doc() -> Document {
        Document {
            title: "测试论文".to_string(),
            language: "zh-CN".to_string(),
            blocks: vec![
                Block {
                    id: "sec:intro".to_string(),
                    para_id: deterministic_para_id("sec:intro", 0),
                    role: SemanticRole::Heading1,
                    kind: BlockKind::Heading { level: 1 },
                    label: Some("sec:intro".to_string()),
                    inlines: vec![InlineNode::plain("引言")],
                    span: SourceSpan::new("01.md", 1, 1),
                },
                Block {
                    id: "slot-abstract-0002".to_string(),
                    para_id: deterministic_para_id("slot-abstract", 1),
                    role: SemanticRole::Abstract,
                    kind: BlockKind::Slot {
                        slot_kind: SpecialSlotKind::Abstract,
                        lang: Some("zh".to_string()),
                        blind_hide: false,
                        children: vec![Block {
                            id: "blk-0003".to_string(),
                            para_id: deterministic_para_id("abs", 2),
                            role: SemanticRole::Abstract,
                            kind: BlockKind::Paragraph,
                            label: None,
                            inlines: vec![InlineNode::plain("这是中文摘要。")],
                            span: SourceSpan::new("01.md", 4, 1),
                        }],
                    },
                    label: None,
                    inlines: Vec::new(),
                    span: SourceSpan::new("01.md", 3, 1),
                },
                Block {
                    id: "blk-0004".to_string(),
                    para_id: deterministic_para_id("01.md", 3),
                    role: SemanticRole::Body,
                    kind: BlockKind::Paragraph,
                    label: None,
                    inlines: vec![
                        InlineNode::plain("中英文混排 "),
                        InlineNode::text(
                            "DocxWright",
                            RunStyle {
                                bold: true,
                                ..RunStyle::default()
                            },
                        ),
                        InlineNode::plain(" 测试。"),
                    ],
                    span: SourceSpan::new("01.md", 7, 1),
                },
            ],
            ..Document::default()
        }
    }

    #[test]
    fn compiles_valid_docx_with_resolved_styles_columns_and_node_overrides() {
        let doc = sample_doc();
        let mut styles = ResolvedStyles::defaults_with_fonts(&FontConfig::default());
        styles.page.columns = 2;
        styles.page.line_numbers = true;
        styles.roles.get_mut(&SemanticRole::Body).unwrap().alignment = TextAlignment::Left;
        styles.node_overrides.insert(
            "sec:intro".to_string(),
            RoleStylePatch {
                color: Some(RgbColor("1F4E79".to_string())),
                alignment: Some(TextAlignment::Center),
                ..RoleStylePatch::default()
            },
        );

        let bytes = compile_to_docx_bytes(&doc, &styles, true).expect("compile");
        let summary = validate_docx_bytes(&bytes).expect("valid zip/xml");
        assert!(summary.entry_count >= 8);

        let mut archive = ZipArchive::new(Cursor::new(bytes)).unwrap();
        let mut doc_xml = String::new();
        archive
            .by_name("word/document.xml")
            .unwrap()
            .read_to_string(&mut doc_xml)
            .unwrap();
        assert!(doc_xml.contains("w14:paraId="));
        assert!(doc_xml.contains("dw_sec_intro"));
        assert!(doc_xml.contains("1F4E79"));
        assert!(doc_xml.contains("w:jc w:val=\"center\""));
        assert!(doc_xml.contains("w:cols w:num=\"2\""));
        assert!(doc_xml.contains("w:lnNumType"));
        assert!(doc_xml.contains("这是中文摘要。"));
        // Normal body paragraph must rely on styles.xml instead of hardcoded `w:jc="both"`.
        assert!(!doc_xml.contains("w:pStyle w:val=\"Normal\"/><w:jc w:val=\"both\""));

        let mut styles_xml = String::new();
        archive
            .by_name("word/styles.xml")
            .unwrap()
            .read_to_string(&mut styles_xml)
            .unwrap();
        assert!(styles_xml.contains("w:styleId=\"Abstract\""));
        assert!(styles_xml.contains("w:styleId=\"BlockQuote\""));
        assert!(styles_xml.contains("w:firstLineChars=\"200\""));
        assert!(styles_xml.contains("w:styleId=\"FootnoteReference\""));
    }

    #[test]
    fn long_bookmark_names_stay_bounded_and_unique() {
        let a = sanitize_bookmark_name("sec:very_long_academic_section_identifier_alpha");
        let b = sanitize_bookmark_name("sec:very_long_academic_section_identifier_beta");
        assert_eq!(a.len(), 40);
        assert_eq!(b.len(), 40);
        assert_ne!(a, b);
    }

    #[test]
    fn rejects_zip_path_traversal_and_missing_parts() {
        let mut buf = Cursor::new(Vec::new());
        {
            let mut zip = ZipWriter::new(&mut buf);
            let opts = SimpleFileOptions::default();
            zip.start_file("../evil.xml", opts).unwrap();
            zip.write_all(b"<x/>").unwrap();
            zip.finish().unwrap();
        }
        let err = validate_docx_bytes(&buf.into_inner()).expect_err("must reject traversal");
        assert!(matches!(err, OoxmlError::UnsafeEntryPath(_)));
    }

    #[test]
    fn rejects_zip_entry_count_bomb() {
        let mut buf = Cursor::new(Vec::new());
        {
            let mut zip = ZipWriter::new(&mut buf);
            let opts = SimpleFileOptions::default();
            for i in 0..=MAX_ZIP_ENTRIES {
                zip.start_file(format!("part_{i}.xml"), opts).unwrap();
                zip.write_all(b"<x/>").unwrap();
            }
            zip.finish().unwrap();
        }
        let err = validate_docx_bytes(&buf.into_inner()).expect_err("must reject entry bomb");
        assert!(matches!(err, OoxmlError::LimitExceeded(_)));
    }

    #[cfg(windows)]
    #[test]
    fn atomic_write_falls_back_to_preview_when_target_is_locked() {
        use std::os::windows::fs::OpenOptionsExt;

        let dir = std::env::temp_dir().join(format!("dw_lock_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let target = dir.join("current.docx");
        let styles = ResolvedStyles::defaults_with_fonts(&FontConfig::default());
        let bytes = compile_to_docx_bytes(&sample_doc(), &styles, true).unwrap();
        write_docx_atomic(&target, &bytes).expect("initial write");

        // Hold an exclusive handle (share_mode = 0) to simulate Microsoft Word locking the file.
        let lock_guard = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0)
            .open(&target)
            .expect("lock target");

        let outcome = write_docx_atomic(&target, &bytes).expect("fallback write must succeed");
        drop(lock_guard);
        match outcome {
            WriteOutcome::WrittenPreviewFallback { written_path, .. } => {
                assert!(written_path.ends_with("current.preview.docx"));
                assert!(validate_docx_file(&written_path).is_ok());
            }
            other => panic!("expected preview fallback, got {other:?}"),
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn atomic_write_replaces_and_validates() {
        let dir = std::env::temp_dir().join(format!("dw_test_{}", std::process::id()));
        let target = dir.join("out.docx");
        let styles = ResolvedStyles::defaults_with_fonts(&FontConfig::default());
        let bytes = compile_to_docx_bytes(&sample_doc(), &styles, true).unwrap();
        let outcome = write_docx_atomic(&target, &bytes).expect("write ok");
        assert_eq!(
            outcome,
            WriteOutcome::Written {
                path: target.clone()
            }
        );
        assert!(validate_docx_file(&target).is_ok());
        let _ = fs::remove_dir_all(&dir);
    }
}
