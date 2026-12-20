//! Windows file-lock probing, Microsoft Word COM field refresh/PDF export,
//! and ADR-009 incremental WinRT `Windows.Data.Pdf` visual QA (Phase 4).

pub mod com;
pub mod doctor;
pub mod error;
pub mod fonts;
pub mod incremental;
pub mod lock;
pub mod pdf_render;

pub use com::{
    compute_page_fingerprints_from_texts, load_page_texts, refresh_fields_and_export_qa,
    refresh_fields_and_export_qa_detailed, refresh_fields_and_export_qa_detailed_with_backend,
    refresh_fields_and_export_qa_with_backend, refresh_fields_in_place, save_page_texts,
    MicrosoftWordBackend, PageTextEntry, WordBackend,
};
pub use doctor::{
    evaluate_fonts, run_doctor, DoctorCheckItem, DoctorFontItem, DoctorReport, DoctorStatus,
    RECOMMENDED_ACADEMIC_FONTS,
};
pub use error::WinWordError;
pub use fonts::{
    check_fonts_against_set, check_fonts_available, collect_required_fonts, list_installed_fonts,
    parse_reg_query_fonts,
};
pub use incremental::{
    compute_page_diff, expand_and_merge_ranges, is_page_in_ranges, load_page_fingerprints,
    page_png_path, save_page_fingerprints, sha256_hex,
};
pub use lock::{
    preview_fallback_path, probe_file_lock, resolve_safe_output_path, FileLockStatus,
    OutputPathResolution,
};
pub use pdf_render::{render_pdf_pages, PdfRenderOutcome};
