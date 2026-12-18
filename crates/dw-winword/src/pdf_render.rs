//! Zero-external-dependency WinRT `Windows.Data.Pdf` page-to-PNG renderer (ADR-009).
//!
//! Only pages covered by `PageDiffResult::ranges_to_render` are rasterized; unchanged pages
//! are reported with `re_rendered = false` while keeping their previous PNG path.
//! If WinRT is unavailable or fails to initialize (e.g. headless CI or non-Windows OS),
//! rendering degrades gracefully to [`PdfRenderOutcome::DegradedPdfOnly`] without panicking.

use crate::incremental::{is_page_in_ranges, page_png_path};
use dw_model::sync::{PageDiffResult, PageImageArtifact};
use std::fs;
use std::path::Path;

const DEFAULT_DPI: u32 = 150;
const MAX_DPI: u32 = 600;
const DIP_PER_INCH: f64 = 96.0;

/// Outcome of rendering selected PDF pages to PNG images.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PdfRenderOutcome {
    /// Selected pages were successfully rendered (and unchanged pages retained).
    Rendered {
        pages: Vec<PageImageArtifact>,
        total_pdf_pages: u32,
    },
    /// WinRT PDF rendering could not run; the exported PDF remains available on disk.
    DegradedPdfOnly {
        reason: String,
        total_pdf_pages: Option<u32>,
        pages: Vec<PageImageArtifact>,
    },
}

/// Renders only the inclusive page ranges specified in `diff.ranges_to_render` into `output_dir`.
///
/// Unchanged pages (outside `diff.ranges_to_render`) are not re-rendered and are returned with
/// `re_rendered = false` preserving their existing PNG path.
pub fn render_pdf_pages(
    pdf_path: &Path,
    output_dir: &Path,
    diff: &PageDiffResult,
    dpi: u32,
) -> PdfRenderOutcome {
    let clamped_dpi = normalize_dpi(dpi);

    if let Err(err) = fs::create_dir_all(output_dir) {
        return PdfRenderOutcome::DegradedPdfOnly {
            reason: format!(
                "failed to create PNG output directory '{}': {err}",
                output_dir.display()
            ),
            total_pdf_pages: None,
            pages: Vec::new(),
        };
    }

    // No pages require rasterization; preserve previous artifacts without spinning up WinRT.
    if diff.ranges_to_render.is_empty() {
        let pages = collect_unchanged_artifacts(output_dir, diff.total_pages_after, diff);
        return PdfRenderOutcome::Rendered {
            pages,
            total_pdf_pages: diff.total_pages_after,
        };
    }

    render_pdf_pages_platform(pdf_path, output_dir, diff, clamped_dpi)
}

fn normalize_dpi(dpi: u32) -> u32 {
    if dpi == 0 {
        DEFAULT_DPI
    } else {
        dpi.clamp(36, MAX_DPI)
    }
}

pub(crate) fn compute_render_width_px(page_width_dip: f32, dpi: u32) -> u32 {
    let raw = (f64::from(page_width_dip) * f64::from(dpi)) / DIP_PER_INCH;
    if raw.is_finite() && raw >= 1.0 {
        raw.round() as u32
    } else {
        1
    }
}

pub(crate) fn parse_png_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    const PNG_SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    if bytes.len() < 24 || &bytes[0..8] != PNG_SIG || &bytes[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    Some((width, height))
}

fn existing_png_dimensions(path: &Path) -> (u32, u32) {
    let mut header = [0u8; 24];
    let Ok(mut file) = fs::File::open(path) else {
        return (0, 0);
    };
    use std::io::Read;
    if file.read_exact(&mut header).is_err() {
        return (0, 0);
    }
    parse_png_dimensions(&header).unwrap_or((0, 0))
}

fn unchanged_artifact(output_dir: &Path, page_number: u32) -> PageImageArtifact {
    let path = page_png_path(output_dir, page_number);
    let (width_px, height_px) = existing_png_dimensions(&path);
    PageImageArtifact {
        page_number,
        png_path: path.to_string_lossy().into_owned(),
        width_px,
        height_px,
        re_rendered: false,
    }
}

fn collect_unchanged_artifacts(
    output_dir: &Path,
    total_pages: u32,
    diff: &PageDiffResult,
) -> Vec<PageImageArtifact> {
    (1..=total_pages)
        .filter(|&p| !is_page_in_ranges(p, &diff.ranges_to_render))
        .map(|p| unchanged_artifact(output_dir, p))
        .collect()
}

#[cfg(windows)]
pub(crate) fn strip_verbatim_prefix(path: &Path) -> String {
    let s = path.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        s.into_owned()
    }
}

#[cfg(windows)]
fn render_pdf_pages_platform(
    pdf_path: &Path,
    output_dir: &Path,
    diff: &PageDiffResult,
    dpi: u32,
) -> PdfRenderOutcome {
    let pdf_path = pdf_path.to_path_buf();
    let output_dir = output_dir.to_path_buf();
    let diff = diff.clone();

    // Run WinRT async `.join()` calls on a dedicated MTA worker thread to avoid deadlocking
    // callers that initialized their own thread as STA, and catch any unexpected unwind.
    let handle = std::thread::Builder::new()
        .name("dw-winrt-pdf-render".to_string())
        .spawn(move || {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                render_pdf_pages_winrt(&pdf_path, &output_dir, &diff, dpi)
            }))
        });

    match handle {
        Ok(join_handle) => match join_handle.join() {
            Ok(Ok(outcome)) => outcome,
            Ok(Err(_)) => PdfRenderOutcome::DegradedPdfOnly {
                reason: "WinRT Windows.Data.Pdf worker panicked; degraded to PDF-only output"
                    .to_string(),
                total_pdf_pages: None,
                pages: Vec::new(),
            },
            Err(_) => PdfRenderOutcome::DegradedPdfOnly {
                reason: "WinRT Windows.Data.Pdf worker thread terminated unexpectedly".to_string(),
                total_pdf_pages: None,
                pages: Vec::new(),
            },
        },
        Err(err) => PdfRenderOutcome::DegradedPdfOnly {
            reason: format!("failed to spawn WinRT PDF worker thread: {err}"),
            total_pdf_pages: None,
            pages: Vec::new(),
        },
    }
}

#[cfg(windows)]
fn render_pdf_pages_winrt(
    pdf_path: &Path,
    output_dir: &Path,
    diff: &PageDiffResult,
    dpi: u32,
) -> PdfRenderOutcome {
    use std::io::Write;
    use windows::core::HSTRING;
    use windows::Data::Pdf::{PdfDocument, PdfPageRenderOptions};
    use windows::Graphics::Imaging::BitmapEncoder;
    use windows::Storage::StorageFile;
    use windows::Storage::Streams::{DataReader, InMemoryRandomAccessStream};
    use windows::Win32::Foundation::{RPC_E_CHANGED_MODE, S_FALSE, S_OK};
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};

    struct ComGuard {
        should_uninit: bool,
    }
    impl ComGuard {
        fn init_mta() -> Result<Self, String> {
            let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            if hr == S_OK || hr == S_FALSE {
                Ok(Self {
                    should_uninit: true,
                })
            } else if hr == RPC_E_CHANGED_MODE {
                Ok(Self {
                    should_uninit: false,
                })
            } else {
                Err(format!(
                    "CoInitializeEx(COINIT_MULTITHREADED) failed: HRESULT 0x{:08X}",
                    hr.0 as u32
                ))
            }
        }
    }
    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.should_uninit {
                unsafe { CoUninitialize() };
            }
        }
    }

    let unchanged_fallback = collect_unchanged_artifacts(output_dir, diff.total_pages_after, diff);
    let _com = match ComGuard::init_mta() {
        Ok(guard) => guard,
        Err(reason) => {
            return PdfRenderOutcome::DegradedPdfOnly {
                reason,
                total_pdf_pages: None,
                pages: unchanged_fallback,
            };
        }
    };

    let absolute_pdf = match fs::canonicalize(pdf_path) {
        Ok(p) => strip_verbatim_prefix(&p),
        Err(err) => {
            return PdfRenderOutcome::DegradedPdfOnly {
                reason: format!(
                    "failed to resolve absolute PDF path '{}': {err}",
                    pdf_path.display()
                ),
                total_pdf_pages: None,
                pages: unchanged_fallback,
            };
        }
    };

    let inner = (|| -> Result<(u32, Vec<PageImageArtifact>), String> {
        let storage_file = StorageFile::GetFileFromPathAsync(&HSTRING::from(absolute_pdf))
            .map_err(|e| format!("StorageFile::GetFileFromPathAsync failed: {e}"))?
            .join()
            .map_err(|e| format!("StorageFile::GetFileFromPathAsync wait failed: {e}"))?;

        let pdf_doc = PdfDocument::LoadFromFileAsync(&storage_file)
            .map_err(|e| format!("PdfDocument::LoadFromFileAsync failed: {e}"))?
            .join()
            .map_err(|e| format!("PdfDocument::LoadFromFileAsync wait failed: {e}"))?;

        let total_pages = pdf_doc
            .PageCount()
            .map_err(|e| format!("PdfDocument::PageCount failed: {e}"))?;

        let png_encoder_id = BitmapEncoder::PngEncoderId()
            .map_err(|e| format!("BitmapEncoder::PngEncoderId failed: {e}"))?;

        let mut pages = Vec::with_capacity(total_pages as usize);
        for page_number in 1..=total_pages {
            if !is_page_in_ranges(page_number, &diff.ranges_to_render) {
                pages.push(unchanged_artifact(output_dir, page_number));
                continue;
            }

            let page = pdf_doc
                .GetPage(page_number - 1)
                .map_err(|e| format!("PdfDocument::GetPage({page_number}) failed: {e}"))?;
            let size = page
                .Size()
                .map_err(|e| format!("PdfPage::Size({page_number}) failed: {e}"))?;
            let dest_width = compute_render_width_px(size.Width, dpi);

            let options = PdfPageRenderOptions::new()
                .map_err(|e| format!("PdfPageRenderOptions::new failed: {e}"))?;
            options
                .SetDestinationWidth(dest_width)
                .map_err(|e| format!("SetDestinationWidth failed: {e}"))?;
            options
                .SetBitmapEncoderId(png_encoder_id)
                .map_err(|e| format!("SetBitmapEncoderId(PNG) failed: {e}"))?;

            let stream = InMemoryRandomAccessStream::new()
                .map_err(|e| format!("InMemoryRandomAccessStream::new failed: {e}"))?;

            page.RenderWithOptionsToStreamAsync(&stream, &options)
                .map_err(|e| format!("RenderWithOptionsToStreamAsync({page_number}) failed: {e}"))?
                .join()
                .map_err(|e| {
                    format!("RenderWithOptionsToStreamAsync({page_number}) wait failed: {e}")
                })?;

            let stream_size = stream
                .Size()
                .map_err(|e| format!("InMemoryRandomAccessStream::Size failed: {e}"))?;
            let total_bytes = usize::try_from(stream_size).map_err(|_| {
                format!("rendered PNG for page {page_number} exceeds address space")
            })?;

            let input = stream
                .GetInputStreamAt(0)
                .map_err(|e| format!("GetInputStreamAt(0) failed: {e}"))?;
            let reader = DataReader::CreateDataReader(&input)
                .map_err(|e| format!("DataReader::CreateDataReader failed: {e}"))?;

            let mut png_bytes = Vec::with_capacity(total_bytes);
            let mut remaining = total_bytes;
            while remaining > 0 {
                let chunk = u32::try_from(remaining.min(u32::MAX as usize)).unwrap_or(u32::MAX);
                let loaded = reader
                    .LoadAsync(chunk)
                    .map_err(|e| format!("DataReader::LoadAsync failed: {e}"))?
                    .join()
                    .map_err(|e| format!("DataReader::LoadAsync wait failed: {e}"))?;
                if loaded == 0 {
                    break;
                }
                let mut buf = vec![0u8; loaded as usize];
                reader
                    .ReadBytes(&mut buf)
                    .map_err(|e| format!("DataReader::ReadBytes failed: {e}"))?;
                png_bytes.extend_from_slice(&buf);
                remaining = remaining.saturating_sub(loaded as usize);
            }

            let _ = reader.Close();
            let _ = input.Close();
            let _ = stream.Close();

            let (width_px, height_px) = parse_png_dimensions(&png_bytes).ok_or_else(|| {
                format!("rendered stream for page {page_number} is not a valid PNG")
            })?;

            let out_path = page_png_path(output_dir, page_number);
            let tmp_path =
                output_dir.join(format!(".page-{page_number:04}.{}.tmp", std::process::id()));
            let write_res = (|| -> std::io::Result<()> {
                let mut file = fs::File::create(&tmp_path)?;
                file.write_all(&png_bytes)?;
                file.flush()?;
                file.sync_all()?;
                drop(file);
                fs::rename(&tmp_path, &out_path)?;
                Ok(())
            })();
            if let Err(err) = write_res {
                let _ = fs::remove_file(&tmp_path);
                return Err(format!(
                    "failed to write PNG '{}': {err}",
                    out_path.display()
                ));
            }

            pages.push(PageImageArtifact {
                page_number,
                png_path: out_path.to_string_lossy().into_owned(),
                width_px,
                height_px,
                re_rendered: true,
            });
        }

        Ok((total_pages, pages))
    })();

    match inner {
        Ok((total_pdf_pages, pages)) => PdfRenderOutcome::Rendered {
            pages,
            total_pdf_pages,
        },
        Err(reason) => PdfRenderOutcome::DegradedPdfOnly {
            reason: format!("WinRT Windows.Data.Pdf rendering unavailable: {reason}"),
            total_pdf_pages: None,
            pages: unchanged_fallback,
        },
    }
}

#[cfg(not(windows))]
fn render_pdf_pages_platform(
    _pdf_path: &Path,
    output_dir: &Path,
    diff: &PageDiffResult,
    _dpi: u32,
) -> PdfRenderOutcome {
    PdfRenderOutcome::DegradedPdfOnly {
        reason: "WinRT Windows.Data.Pdf renderer is only available on Windows".to_string(),
        total_pdf_pages: None,
        pages: collect_unchanged_artifacts(output_dir, diff.total_pages_after, diff),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dw_model::sync::PageRange;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(prefix: &str) -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock ok")
            .as_nanos();
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "dw-winword-pdf-{prefix}-{}-{nanos}-{seq}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    fn minimal_png_header(width: u32, height: u32) -> Vec<u8> {
        let mut buf = Vec::with_capacity(24);
        buf.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        buf.extend_from_slice(&13u32.to_be_bytes());
        buf.extend_from_slice(b"IHDR");
        buf.extend_from_slice(&width.to_be_bytes());
        buf.extend_from_slice(&height.to_be_bytes());
        buf
    }

    #[test]
    fn compute_render_width_px_scales_from_dips() {
        // A4 width (~793.7 DIP) at 150 DPI -> ~1240 px.
        assert_eq!(compute_render_width_px(793.7, 150), 1240);
        assert_eq!(compute_render_width_px(96.0, 96), 96);
        assert_eq!(compute_render_width_px(0.0, 150), 1);
    }

    #[test]
    fn parse_png_dimensions_validates_ihdr() {
        let header = minimal_png_header(1240, 1754);
        assert_eq!(parse_png_dimensions(&header), Some((1240, 1754)));
        assert_eq!(parse_png_dimensions(b"not a png"), None);
    }

    #[cfg(windows)]
    #[test]
    fn strip_verbatim_prefix_handles_standard_and_unc_paths() {
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"\\?\C:\docs\paper.pdf")),
            r"C:\docs\paper.pdf"
        );
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"\\?\UNC\server\share\paper.pdf")),
            r"\\server\share\paper.pdf"
        );
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"C:\docs\paper.pdf")),
            r"C:\docs\paper.pdf"
        );
    }

    #[test]
    fn empty_diff_skips_winrt_and_preserves_existing_png_paths() {
        let dir = temp_dir("empty-diff");
        let existing = page_png_path(&dir, 1);
        fs::write(&existing, minimal_png_header(800, 1000)).expect("write stub png");

        let diff = PageDiffResult {
            total_pages_before: Some(2),
            total_pages_after: 2,
            full_render_required: false,
            reason: "no page content changes detected".to_string(),
            ranges_to_render: Vec::new(),
        };

        let outcome = render_pdf_pages(&dir.join("missing.pdf"), &dir, &diff, 150);
        match outcome {
            PdfRenderOutcome::Rendered {
                pages,
                total_pdf_pages,
            } => {
                assert_eq!(total_pdf_pages, 2);
                assert_eq!(pages.len(), 2);
                assert!(!pages[0].re_rendered);
                assert_eq!(pages[0].width_px, 800);
                assert_eq!(pages[0].height_px, 1000);
                assert_eq!(pages[0].png_path, existing.to_string_lossy());
                assert!(!pages[1].re_rendered);
            }
            other => panic!("expected Rendered without invoking WinRT, got {other:?}"),
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_pdf_degrades_gracefully_without_panicking() {
        let dir = temp_dir("missing-pdf");
        let diff = PageDiffResult {
            total_pages_before: None,
            total_pages_after: 1,
            full_render_required: true,
            reason: "first run".to_string(),
            ranges_to_render: vec![PageRange {
                start_page: 1,
                end_page: 1,
            }],
        };

        let outcome = render_pdf_pages(&dir.join("does-not-exist.pdf"), &dir, &diff, 150);
        match outcome {
            PdfRenderOutcome::DegradedPdfOnly { reason, .. } => {
                assert!(!reason.is_empty());
            }
            other => panic!("expected DegradedPdfOnly, got {other:?}"),
        }

        let _ = fs::remove_dir_all(&dir);
    }
}
