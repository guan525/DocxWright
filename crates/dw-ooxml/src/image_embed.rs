use crate::fields::{
    sanitize_bookmark_name, write_bookmark_end, write_bookmark_start, write_seq_field,
};
use crate::OoxmlError;
use dw_model::{
    CaptionPosition, CaptionRules, Diagnostic, FigureBlock, ImagePreflightReport, InlineNode,
    SemanticRole, SourceSpan,
};
use image::{ImageFormat, ImageReader};
use quick_xml::events::{BytesEnd, BytesStart, BytesText, Event};
use quick_xml::writer::Writer;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Cursor;
use std::path::{Component, Path, PathBuf};

/// Relationship Type for embedded raster images inside `word/media/`.
pub const IMAGE_REL_TYPE: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/image";

/// Default academic minimum print resolution warning threshold (DPI).
pub const DEFAULT_MIN_DPI: u32 = 300;

/// OOXML unit conversion constants.
const EMU_PER_INCH: f64 = 914_400.0;
const EMU_PER_TWIP: f64 = 635.0;
const MIN_IMAGE_EMU: i64 = 9_144; // ~0.01 in

#[derive(Debug, Clone)]
pub struct EmbeddedMedia {
    pub part_name: String,  // e.g. "word/media/image1.png"
    pub rel_target: String, // e.g. "media/image1.png"
    pub rel_id: String,
    pub extension: String,
    pub content_type: &'static str,
    pub bytes: Vec<u8>,
}

/// Manages sequential image allocation, deduplication, content-types, and preflight reports.
#[derive(Debug, Default)]
pub struct MediaRegistry {
    by_canonical_path: BTreeMap<PathBuf, usize>,
    pub media: Vec<EmbeddedMedia>,
    pub used_extensions: BTreeSet<String>,
    pub reports: Vec<ImagePreflightReport>,
    pub diagnostics: Vec<Diagnostic>,
    next_doc_pr_id: usize,
}

impl MediaRegistry {
    pub fn new() -> Self {
        Self {
            next_doc_pr_id: 1,
            ..Self::default()
        }
    }

    pub fn next_doc_pr_id(&mut self) -> usize {
        let id = self.next_doc_pr_id;
        self.next_doc_pr_id += 1;
        id
    }
}

/// Resolves a figure's relative path inside `project_dir`, strictly preventing path traversal.
pub fn resolve_safe_asset_path(project_dir: &Path, rel_path: &str) -> Result<PathBuf, OoxmlError> {
    if rel_path.trim().is_empty() {
        return Err(OoxmlError::UnsafeAssetPath(rel_path.to_string()));
    }
    if rel_path.contains('\0') || rel_path.contains(':') {
        return Err(OoxmlError::UnsafeAssetPath(rel_path.to_string()));
    }
    if rel_path.starts_with('/') || rel_path.starts_with('\\') {
        return Err(OoxmlError::UnsafeAssetPath(rel_path.to_string()));
    }
    let normalized = rel_path.replace('\\', "/");
    for seg in normalized.split('/') {
        if seg == ".." {
            return Err(OoxmlError::UnsafeAssetPath(rel_path.to_string()));
        }
    }
    let candidate_rel = Path::new(&normalized);
    if candidate_rel.is_absolute() {
        return Err(OoxmlError::UnsafeAssetPath(rel_path.to_string()));
    }
    for comp in candidate_rel.components() {
        match comp {
            Component::Normal(_) | Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(OoxmlError::UnsafeAssetPath(rel_path.to_string()));
            }
        }
    }

    let base_canon = fs::canonicalize(project_dir).map_err(|e| {
        OoxmlError::ImageError(format!(
            "cannot access project_dir `{}`: {e}",
            project_dir.display()
        ))
    })?;
    let full = base_canon.join(candidate_rel);
    if !full.exists() {
        return Err(OoxmlError::ImageError(format!(
            "missing image asset `{rel_path}` under `{}`",
            project_dir.display()
        )));
    }
    let full_canon = fs::canonicalize(&full).map_err(|e| {
        OoxmlError::ImageError(format!("cannot canonicalize image asset `{rel_path}`: {e}"))
    })?;
    if !full_canon.starts_with(&base_canon) {
        return Err(OoxmlError::UnsafeAssetPath(rel_path.to_string()));
    }
    if !full_canon.is_file() {
        return Err(OoxmlError::ImageError(format!(
            "image asset `{rel_path}` is not a regular file"
        )));
    }
    Ok(full_canon)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ImageMetadata {
    pub format: ImageFormat,
    pub extension: &'static str,
    pub content_type: &'static str,
    pub pixel_width: u32,
    pub pixel_height: u32,
    pub metadata_dpi_x: Option<f64>,
    pub metadata_dpi_y: Option<f64>,
}

/// Validates and inspects PNG/JPEG/TIFF bytes, reading dimensions via `image` and DPI tags directly.
pub fn inspect_image_bytes(bytes: &[u8], rel_path: &str) -> Result<ImageMetadata, OoxmlError> {
    let reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| {
            OoxmlError::ImageError(format!("cannot detect format of `{rel_path}`: {e}"))
        })?;

    let format = reader.format().ok_or_else(|| {
        OoxmlError::ImageError(format!(
            "unsupported or unrecognized image format `{rel_path}`"
        ))
    })?;
    let (extension, content_type) = match format {
        ImageFormat::Png => ("png", "image/png"),
        ImageFormat::Jpeg => ("jpeg", "image/jpeg"),
        ImageFormat::Tiff => ("tiff", "image/tiff"),
        other => {
            return Err(OoxmlError::ImageError(format!(
                "unsupported image format `{other:?}` for `{rel_path}` (supported: PNG, JPEG, TIFF)"
            )));
        }
    };

    let (pixel_width, pixel_height) = reader.into_dimensions().map_err(|e| {
        OoxmlError::ImageError(format!("corrupt or unreadable image `{rel_path}`: {e}"))
    })?;
    if pixel_width == 0 || pixel_height == 0 {
        return Err(OoxmlError::ImageError(format!(
            "image `{rel_path}` has zero dimension ({pixel_width}x{pixel_height})"
        )));
    }

    let dpi_pair = match format {
        ImageFormat::Png => parse_png_phys_dpi(bytes),
        ImageFormat::Jpeg => parse_jpeg_dpi(bytes),
        ImageFormat::Tiff => parse_tiff_dpi(bytes),
        _ => None,
    };

    Ok(ImageMetadata {
        format,
        extension,
        content_type,
        pixel_width,
        pixel_height,
        metadata_dpi_x: dpi_pair.map(|p| p.0),
        metadata_dpi_y: dpi_pair.map(|p| p.1),
    })
}

/// Parses PNG `pHYs` chunk (pixels per meter -> DPI).
fn parse_png_phys_dpi(bytes: &[u8]) -> Option<(f64, f64)> {
    const PNG_SIG: &[u8] = b"\x89PNG\r\n\x1a\n";
    if bytes.len() < 8 || &bytes[..8] != PNG_SIG {
        return None;
    }
    let mut pos = 8usize;
    while pos + 12 <= bytes.len() {
        let len = u32::from_be_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]])
            as usize;
        let chunk_type = &bytes[pos + 4..pos + 8];
        let data_start = pos + 8;
        let data_end = data_start.checked_add(len)?;
        let crc_end = data_end.checked_add(4)?;
        if crc_end > bytes.len() {
            return None;
        }
        if chunk_type == b"pHYs" && len == 9 {
            let d = &bytes[data_start..data_end];
            let ppu_x = u32::from_be_bytes([d[0], d[1], d[2], d[3]]);
            let ppu_y = u32::from_be_bytes([d[4], d[5], d[6], d[7]]);
            let unit = d[8];
            if unit == 1 && ppu_x > 0 && ppu_y > 0 {
                return Some((ppu_x as f64 * 0.0254, ppu_y as f64 * 0.0254));
            }
            return None;
        }
        if chunk_type == b"IDAT" || chunk_type == b"IEND" {
            break;
        }
        pos = crc_end;
    }
    None
}

/// Parses JPEG APP0 `JFIF\0` density or falls back to APP1 `Exif\0\0` TIFF IFD resolution tags.
fn parse_jpeg_dpi(bytes: &[u8]) -> Option<(f64, f64)> {
    if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return None;
    }
    let mut pos = 2usize;
    let mut exif_fallback: Option<(f64, f64)> = None;
    while pos + 4 <= bytes.len() {
        if bytes[pos] != 0xFF {
            return exif_fallback;
        }
        // Skip fill bytes
        while pos < bytes.len() && bytes[pos] == 0xFF {
            pos += 1;
        }
        if pos >= bytes.len() {
            break;
        }
        let marker = bytes[pos];
        pos += 1;
        if marker == 0xDA || marker == 0xD9 {
            // SOS or EOI
            break;
        }
        if (0xD0..=0xD7).contains(&marker) || marker == 0x01 {
            continue;
        }
        if pos + 2 > bytes.len() {
            break;
        }
        let seg_len = u16::from_be_bytes([bytes[pos], bytes[pos + 1]]) as usize;
        if seg_len < 2 {
            break;
        }
        let payload_start = pos + 2;
        let seg_end = pos.checked_add(seg_len)?;
        if seg_end > bytes.len() {
            break;
        }
        let payload = &bytes[payload_start..seg_end];
        if marker == 0xE0 && payload.len() >= 14 && &payload[..5] == b"JFIF\0" {
            let units = payload[7];
            let x_den = u16::from_be_bytes([payload[8], payload[9]]);
            let y_den = u16::from_be_bytes([payload[10], payload[11]]);
            if x_den > 0 && y_den > 0 {
                match units {
                    1 => return Some((f64::from(x_den), f64::from(y_den))),
                    2 => return Some((f64::from(x_den) * 2.54, f64::from(y_den) * 2.54)),
                    _ => {}
                }
            }
        } else if marker == 0xE1
            && payload.len() >= 14
            && &payload[..6] == b"Exif\0\0"
            && exif_fallback.is_none()
        {
            exif_fallback = parse_tiff_dpi(&payload[6..]);
        }
        pos = seg_end;
    }
    exif_fallback
}

/// Parses TIFF IFD0 resolution tags (`XResolution`, `YResolution`, `ResolutionUnit`).
fn parse_tiff_dpi(bytes: &[u8]) -> Option<(f64, f64)> {
    if bytes.len() < 8 {
        return None;
    }
    let little_endian = match &bytes[..2] {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let read_u16 = |off: usize| -> Option<u16> {
        let s = bytes.get(off..off + 2)?;
        Some(if little_endian {
            u16::from_le_bytes([s[0], s[1]])
        } else {
            u16::from_be_bytes([s[0], s[1]])
        })
    };
    let read_u32 = |off: usize| -> Option<u32> {
        let s = bytes.get(off..off + 4)?;
        Some(if little_endian {
            u32::from_le_bytes([s[0], s[1], s[2], s[3]])
        } else {
            u32::from_be_bytes([s[0], s[1], s[2], s[3]])
        })
    };

    if read_u16(2)? != 42 {
        return None;
    }
    let ifd_offset = read_u32(4)? as usize;
    let entry_count = read_u16(ifd_offset)? as usize;

    let mut x_res: Option<f64> = None;
    let mut y_res: Option<f64> = None;
    let mut unit: u16 = 2; // TIFF default is inches

    let read_rational = |entry_off: usize, field_type: u16, count: u32| -> Option<f64> {
        if field_type != 5 || count == 0 {
            return None;
        }
        let val_off = read_u32(entry_off + 8)? as usize;
        let num = read_u32(val_off)?;
        let den = read_u32(val_off + 4)?;
        if den == 0 {
            return None;
        }
        Some(num as f64 / den as f64)
    };

    for i in 0..entry_count {
        let e = ifd_offset + 2 + i * 12;
        if e + 12 > bytes.len() {
            break;
        }
        let tag = read_u16(e)?;
        let ftype = read_u16(e + 2)?;
        let count = read_u32(e + 4)?;
        match tag {
            0x011A => x_res = read_rational(e, ftype, count),
            0x011B => y_res = read_rational(e, ftype, count),
            0x0128 if ftype == 3 && count >= 1 => {
                unit = read_u16(e + 8)?;
            }
            _ => {}
        }
    }

    let (x, y) = (x_res?, y_res?);
    if x <= 0.0 || y <= 0.0 {
        return None;
    }
    match unit {
        2 => Some((x, y)),
        3 => Some((x * 2.54, y * 2.54)),
        _ => None,
    }
}

/// Computes target display dimensions in EMUs while respecting `width_bp`, `width`, `height`,
/// `max_height`, and `keep_aspect_ratio`.
pub fn compute_image_extent_emu(
    figure: &FigureBlock,
    meta: &ImageMetadata,
    printable_width_twips: u32,
) -> (i64, i64) {
    let max_w_emu = (f64::from(printable_width_twips) * EMU_PER_TWIP).max(EMU_PER_INCH);
    let aspect = meta.pixel_height as f64 / meta.pixel_width as f64;

    let explicit_w = figure
        .width_bp
        .map(|bp| max_w_emu * (f64::from(bp.clamp(100, 10_000)) / 10_000.0))
        .or_else(|| {
            figure
                .width
                .map(|l| f64::from(l.twips.max(20)) * EMU_PER_TWIP)
        });
    let explicit_h = figure
        .height
        .map(|l| f64::from(l.twips.max(20)) * EMU_PER_TWIP);

    let (mut cx, mut cy) = match (explicit_w, explicit_h) {
        (Some(w), Some(h)) => {
            if figure.keep_aspect_ratio {
                let scale = (w / meta.pixel_width as f64).min(h / meta.pixel_height as f64);
                (
                    meta.pixel_width as f64 * scale,
                    meta.pixel_height as f64 * scale,
                )
            } else {
                (w, h)
            }
        }
        (Some(w), None) => (w, w * aspect),
        (None, Some(h)) => (h / aspect, h),
        (None, None) => {
            let dpi_x = meta.metadata_dpi_x.filter(|&d| d > 1.0).unwrap_or(96.0);
            let dpi_y = meta.metadata_dpi_y.filter(|&d| d > 1.0).unwrap_or(dpi_x);
            let nat_w = (meta.pixel_width as f64 / dpi_x) * EMU_PER_INCH;
            let nat_h = (meta.pixel_height as f64 / dpi_y) * EMU_PER_INCH;
            if nat_w > max_w_emu {
                let scale = max_w_emu / nat_w;
                (nat_w * scale, nat_h * scale)
            } else {
                (nat_w, nat_h)
            }
        }
    };

    if let Some(max_h) = figure.max_height {
        let max_h_emu = f64::from(max_h.twips.max(20)) * EMU_PER_TWIP;
        if cy > max_h_emu && cy > 0.0 {
            let scale = max_h_emu / cy;
            cx *= scale;
            cy *= scale;
        }
    }

    (
        (cx.round() as i64).max(MIN_IMAGE_EMU),
        (cy.round() as i64).max(MIN_IMAGE_EMU),
    )
}

#[allow(clippy::too_many_arguments)]
pub fn write_figure_block<F, R>(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    figure: &FigureBlock,
    block_label: Option<&str>,
    para_id: &str,
    span: &SourceSpan,
    embed_anchors: bool,
    project_dir: Option<&Path>,
    figure_seq_num: usize,
    printable_width_twips: u32,
    caption_rules: &CaptionRules,
    media_registry: &mut MediaRegistry,
    allocate_rel_id: R,
    next_bookmark_id: &mut usize,
    mut render_inlines: F,
) -> Result<(), OoxmlError>
where
    F: FnMut(&mut Writer<Cursor<Vec<u8>>>, &[InlineNode]) -> Result<(), OoxmlError>,
    R: FnOnce() -> String,
{
    let base_dir = project_dir.ok_or_else(|| {
        OoxmlError::ImageError(format!(
            "cannot embed figure `{}` because `CompileContext.project_dir` is None",
            figure.path
        ))
    })?;
    let canon_path = resolve_safe_asset_path(base_dir, &figure.path)?;

    let bytes = fs::read(&canon_path).map_err(|e| {
        OoxmlError::ImageError(format!("failed to read image `{}`: {e}", figure.path))
    })?;
    let meta = inspect_image_bytes(&bytes, &figure.path)?;

    let (cx_emu, cy_emu) = compute_image_extent_emu(figure, &meta, printable_width_twips);
    let width_in = cx_emu as f64 / EMU_PER_INCH;
    let height_in = cy_emu as f64 / EMU_PER_INCH;
    let eff_dpi_x = meta.pixel_width as f64 / width_in.max(1e-6);
    let eff_dpi_y = meta.pixel_height as f64 / height_in.max(1e-6);
    let effective_dpi = eff_dpi_x.min(eff_dpi_y).round() as u32;

    let min_dpi = figure.min_dpi.unwrap_or(DEFAULT_MIN_DPI);
    let mut img_diags = Vec::new();
    if effective_dpi < min_dpi {
        let diag = Diagnostic::warning(
            "W3121",
            span,
            figure.path.clone(),
            format!(
                "image `{}` effective DPI is {effective_dpi} (< required {min_dpi} DPI at rendered size {:.2}x{:.2} in)",
                figure.path, width_in, height_in
            ),
            format!(
                "provide a higher-resolution asset (>= {min_dpi} DPI) or reduce display width"
            ),
        );
        img_diags.push(diag.clone());
        media_registry.diagnostics.push(diag);
    }

    let media_idx = if let Some(&existing) = media_registry.by_canonical_path.get(&canon_path) {
        existing
    } else {
        let n = media_registry.media.len() + 1;
        let rel_id = allocate_rel_id();
        let file_name = format!("image{n}.{}", meta.extension);
        let part_name = format!("word/media/{file_name}");
        let rel_target = format!("media/{file_name}");
        media_registry
            .used_extensions
            .insert(meta.extension.to_string());
        let idx = media_registry.media.len();
        media_registry.media.push(EmbeddedMedia {
            part_name,
            rel_target,
            rel_id,
            extension: meta.extension.to_string(),
            content_type: meta.content_type,
            bytes,
        });
        media_registry.by_canonical_path.insert(canon_path, idx);
        idx
    };
    let rel_id = media_registry.media[media_idx].rel_id.clone();
    let media_filename = media_registry.media[media_idx]
        .rel_target
        .rsplit('/')
        .next()
        .unwrap_or("image.png")
        .to_string();

    media_registry.reports.push(ImagePreflightReport {
        path: figure.path.clone(),
        exists: true,
        format: Some(meta.extension.to_ascii_uppercase()),
        pixel_width: Some(meta.pixel_width),
        pixel_height: Some(meta.pixel_height),
        effective_dpi: Some(effective_dpi),
        diagnostics: img_diags,
    });

    let caption_pos = figure
        .caption_position
        .unwrap_or(caption_rules.figure_position);
    let label = figure.label.as_deref().or(block_label);

    let mut bookmark_placed = false;
    if caption_pos == CaptionPosition::Above && figure.caption.is_some() {
        write_figure_caption(
            writer,
            figure.caption.as_deref().unwrap_or(&[]),
            label,
            para_id,
            embed_anchors,
            figure_seq_num,
            caption_pos,
            caption_rules,
            next_bookmark_id,
            &mut render_inlines,
        )?;
        bookmark_placed = label.is_some();
    }

    // Image paragraph
    let mut p = BytesStart::new("w:p");
    if embed_anchors && !para_id.is_empty() && figure.caption.is_none() {
        p.push_attribute(("w14:paraId", para_id));
        p.push_attribute(("w14:textId", "77777777"));
    }
    writer.write_event(Event::Start(p))?;

    writer.write_event(Event::Start(BytesStart::new("w:pPr")))?;
    if caption_pos == CaptionPosition::Below && figure.caption.is_some() {
        writer.write_event(Event::Empty(BytesStart::new("w:keepNext")))?;
    }
    let mut jc = BytesStart::new("w:jc");
    jc.push_attribute(("w:val", figure.alignment.as_ooxml()));
    writer.write_event(Event::Empty(jc))?;
    writer.write_event(Event::End(BytesEnd::new("w:pPr")))?;

    let img_bm_id = if !bookmark_placed && figure.caption.is_none() && embed_anchors {
        if let Some(lbl) = label {
            bookmark_placed = true;
            let id = *next_bookmark_id;
            *next_bookmark_id += 1;
            write_bookmark_start(writer, id, &sanitize_bookmark_name(lbl))?;
            Some(id)
        } else {
            None
        }
    } else {
        None
    };

    let doc_pr_id = media_registry.next_doc_pr_id();
    write_inline_drawing(
        writer,
        doc_pr_id,
        &rel_id,
        &media_filename,
        &figure.alt,
        cx_emu,
        cy_emu,
    )?;

    if let Some(id) = img_bm_id {
        write_bookmark_end(writer, id)?;
    }
    writer.write_event(Event::End(BytesEnd::new("w:p")))?;

    if caption_pos == CaptionPosition::Below && figure.caption.is_some() {
        write_figure_caption(
            writer,
            figure.caption.as_deref().unwrap_or(&[]),
            if bookmark_placed { None } else { label },
            para_id,
            embed_anchors,
            figure_seq_num,
            caption_pos,
            caption_rules,
            next_bookmark_id,
            &mut render_inlines,
        )?;
    }

    Ok(())
}

fn write_inline_drawing(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    doc_pr_id: usize,
    rel_id: &str,
    name: &str,
    alt: &str,
    cx_emu: i64,
    cy_emu: i64,
) -> Result<(), OoxmlError> {
    let cx_s = cx_emu.to_string();
    let cy_s = cy_emu.to_string();
    let id_s = doc_pr_id.to_string();

    writer.write_event(Event::Start(BytesStart::new("w:r")))?;
    writer.write_event(Event::Start(BytesStart::new("w:drawing")))?;

    let mut inline = BytesStart::new("wp:inline");
    inline.push_attribute(("distT", "0"));
    inline.push_attribute(("distB", "0"));
    inline.push_attribute(("distL", "0"));
    inline.push_attribute(("distR", "0"));
    writer.write_event(Event::Start(inline))?;

    let mut extent = BytesStart::new("wp:extent");
    extent.push_attribute(("cx", cx_s.as_str()));
    extent.push_attribute(("cy", cy_s.as_str()));
    writer.write_event(Event::Empty(extent))?;

    let mut eff = BytesStart::new("wp:effectExtent");
    eff.push_attribute(("l", "0"));
    eff.push_attribute(("t", "0"));
    eff.push_attribute(("r", "0"));
    eff.push_attribute(("b", "0"));
    writer.write_event(Event::Empty(eff))?;

    let mut doc_pr = BytesStart::new("wp:docPr");
    doc_pr.push_attribute(("id", id_s.as_str()));
    doc_pr.push_attribute(("name", format!("Picture {id_s}").as_str()));
    doc_pr.push_attribute(("descr", alt));
    writer.write_event(Event::Empty(doc_pr))?;

    writer.write_event(Event::Start(BytesStart::new("wp:cNvGraphicFramePr")))?;
    let mut locks = BytesStart::new("a:graphicFrameLocks");
    locks.push_attribute(("noChangeAspect", "1"));
    writer.write_event(Event::Empty(locks))?;
    writer.write_event(Event::End(BytesEnd::new("wp:cNvGraphicFramePr")))?;

    writer.write_event(Event::Start(BytesStart::new("a:graphic")))?;
    let mut gd = BytesStart::new("a:graphicData");
    gd.push_attribute((
        "uri",
        "http://schemas.openxmlformats.org/drawingml/2006/picture",
    ));
    writer.write_event(Event::Start(gd))?;

    writer.write_event(Event::Start(BytesStart::new("pic:pic")))?;
    writer.write_event(Event::Start(BytesStart::new("pic:nvPicPr")))?;
    let mut cnv_pr = BytesStart::new("pic:cNvPr");
    cnv_pr.push_attribute(("id", "0"));
    cnv_pr.push_attribute(("name", name));
    cnv_pr.push_attribute(("descr", alt));
    writer.write_event(Event::Empty(cnv_pr))?;
    writer.write_event(Event::Empty(BytesStart::new("pic:cNvPicPr")))?;
    writer.write_event(Event::End(BytesEnd::new("pic:nvPicPr")))?;

    writer.write_event(Event::Start(BytesStart::new("pic:blipFill")))?;
    let mut blip = BytesStart::new("a:blip");
    blip.push_attribute(("r:embed", rel_id));
    writer.write_event(Event::Empty(blip))?;
    writer.write_event(Event::Start(BytesStart::new("a:stretch")))?;
    writer.write_event(Event::Empty(BytesStart::new("a:fillRect")))?;
    writer.write_event(Event::End(BytesEnd::new("a:stretch")))?;
    writer.write_event(Event::End(BytesEnd::new("pic:blipFill")))?;

    writer.write_event(Event::Start(BytesStart::new("pic:spPr")))?;
    writer.write_event(Event::Start(BytesStart::new("a:xfrm")))?;
    let mut off = BytesStart::new("a:off");
    off.push_attribute(("x", "0"));
    off.push_attribute(("y", "0"));
    writer.write_event(Event::Empty(off))?;
    let mut a_ext = BytesStart::new("a:ext");
    a_ext.push_attribute(("cx", cx_s.as_str()));
    a_ext.push_attribute(("cy", cy_s.as_str()));
    writer.write_event(Event::Empty(a_ext))?;
    writer.write_event(Event::End(BytesEnd::new("a:xfrm")))?;
    let mut geom = BytesStart::new("a:prstGeom");
    geom.push_attribute(("prst", "rect"));
    writer.write_event(Event::Start(geom))?;
    writer.write_event(Event::Empty(BytesStart::new("a:avLst")))?;
    writer.write_event(Event::End(BytesEnd::new("a:prstGeom")))?;
    writer.write_event(Event::End(BytesEnd::new("pic:spPr")))?;

    writer.write_event(Event::End(BytesEnd::new("pic:pic")))?;
    writer.write_event(Event::End(BytesEnd::new("a:graphicData")))?;
    writer.write_event(Event::End(BytesEnd::new("a:graphic")))?;
    writer.write_event(Event::End(BytesEnd::new("wp:inline")))?;
    writer.write_event(Event::End(BytesEnd::new("w:drawing")))?;
    writer.write_event(Event::End(BytesEnd::new("w:r")))?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn write_figure_caption<F>(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    caption_inlines: &[InlineNode],
    label: Option<&str>,
    para_id: &str,
    embed_anchors: bool,
    seq_num: usize,
    caption_pos: CaptionPosition,
    caption_rules: &CaptionRules,
    next_bookmark_id: &mut usize,
    render_inlines: &mut F,
) -> Result<(), OoxmlError>
where
    F: FnMut(&mut Writer<Cursor<Vec<u8>>>, &[InlineNode]) -> Result<(), OoxmlError>,
{
    let mut p = BytesStart::new("w:p");
    if embed_anchors && !para_id.is_empty() {
        p.push_attribute(("w14:paraId", para_id));
        p.push_attribute(("w14:textId", "77777777"));
    }
    writer.write_event(Event::Start(p))?;

    writer.write_event(Event::Start(BytesStart::new("w:pPr")))?;
    let mut pstyle = BytesStart::new("w:pStyle");
    pstyle.push_attribute(("w:val", SemanticRole::CaptionFigure.style_id()));
    writer.write_event(Event::Empty(pstyle))?;
    if caption_pos == CaptionPosition::Above {
        writer.write_event(Event::Empty(BytesStart::new("w:keepNext")))?;
    }
    writer.write_event(Event::End(BytesEnd::new("w:pPr")))?;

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

    writer.write_event(Event::Start(BytesStart::new("w:r")))?;
    let mut t = BytesStart::new("w:t");
    t.push_attribute(("xml:space", "preserve"));
    writer.write_event(Event::Start(t))?;
    writer.write_event(Event::Text(BytesText::new(&format!(
        "{} ",
        caption_rules.figure_prefix
    ))))?;
    writer.write_event(Event::End(BytesEnd::new("w:t")))?;
    writer.write_event(Event::End(BytesEnd::new("w:r")))?;

    write_seq_field(writer, "Figure", &seq_num.to_string())?;

    // Close bookmark immediately after prefix + number so REF fields insert only e.g. `图 1`
    // rather than pulling the entire caption text into body prose.
    if let Some((id, _)) = bm_id {
        write_bookmark_end(writer, id)?;
    }

    if !caption_inlines.is_empty() {
        writer.write_event(Event::Start(BytesStart::new("w:r")))?;
        let mut t = BytesStart::new("w:t");
        t.push_attribute(("xml:space", "preserve"));
        writer.write_event(Event::Start(t))?;
        writer.write_event(Event::Text(BytesText::new("  ")))?;
        writer.write_event(Event::End(BytesEnd::new("w:t")))?;
        writer.write_event(Event::End(BytesEnd::new("w:r")))?;
        render_inlines(writer, caption_inlines)?;
    }
    writer.write_event(Event::End(BytesEnd::new("w:p")))?;
    Ok(())
}
