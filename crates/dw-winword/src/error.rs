use dw_model::diagnostic::{Diagnostic, SourceSpan};
use std::io;
use std::path::PathBuf;
use thiserror::Error;

/// Errors produced by Windows file-lock probing, Word COM automation,
/// or page fingerprint baseline persistence (`dw-winword`).
#[derive(Debug, Error)]
pub enum WinWordError {
    #[error("I/O error at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },

    #[error("file not found: {0}")]
    FileNotFound(PathBuf),

    #[error("file is locked by another process: {target} ({message})")]
    FileLocked {
        target: PathBuf,
        code: Option<u32>,
        message: String,
    },

    #[error("invalid visual QA request: {0}")]
    InvalidRequest(String),

    #[error("failed to parse or serialize JSON at {path}: {source}")]
    Json {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },

    #[error("Microsoft Word is not available: {0}")]
    WordNotAvailable(String),

    #[error("Microsoft Word COM timed out after {timeout_secs}s: {message}")]
    WordTimeout {
        timeout_secs: u64,
        killed_pids: Vec<u32>,
        message: String,
    },

    #[error("Microsoft Word automation failed (exit={exit_code:?}): {message}")]
    WordAutomation {
        exit_code: Option<i32>,
        message: String,
    },

    #[error("unsupported platform operation: {0}")]
    UnsupportedPlatform(String),
}

impl WinWordError {
    /// Converts the error into a structured `Diagnostic` in the `E51xx` range (ADR-004, ADR-009).
    pub fn to_diagnostic(&self, file: &str) -> Diagnostic {
        let span = SourceSpan::new(file, 1, 1);
        match self {
            Self::Io { path, source } => Diagnostic::error(
                "E5101",
                &span,
                path.display().to_string(),
                self.to_string(),
                format!("Check file permissions and available disk space ({source})."),
            ),
            Self::FileNotFound(path) => Diagnostic::error(
                "E5102",
                &span,
                path.display().to_string(),
                self.to_string(),
                "Verify the target .docx path exists before invoking Word automation.",
            ),
            Self::FileLocked {
                target,
                code,
                message,
            } => Diagnostic::error(
                "E5103",
                &span,
                target.display().to_string(),
                format!(
                    "target file is locked ({}{})",
                    code.map(|c| format!("OS error {c}: ")).unwrap_or_default(),
                    message
                ),
                "Close the document in Microsoft Word/WPS or write to the .preview.docx fallback copy.",
            ),
            Self::InvalidRequest(reason) => Diagnostic::error(
                "E5104",
                &span,
                reason.clone(),
                self.to_string(),
                "Fix the PageRenderRequest fields and retry.",
            ),
            Self::Json { path, .. } => Diagnostic::error(
                "E5105",
                &span,
                path.display().to_string(),
                self.to_string(),
                "Delete or regenerate the corrupted page fingerprint baseline JSON file.",
            ),
            Self::WordNotAvailable(reason) => Diagnostic::error(
                "E5106",
                &span,
                reason.clone(),
                self.to_string(),
                "Install Microsoft Word locally on Windows or run in dry/OOXML-only mode.",
            ),
            Self::WordTimeout {
                timeout_secs,
                killed_pids,
                ..
            } => Diagnostic::error(
                "E5107",
                &span,
                format!("timeout={timeout_secs}s killed_pids={killed_pids:?}"),
                self.to_string(),
                "Ensure no modal Word dialog (activation, repair, or macro prompt) is blocking startup, or increase WordComOptions.timeout_secs.",
            ),
            Self::WordAutomation { exit_code, .. } => Diagnostic::error(
                "E5108",
                &span,
                format!("exit_code={exit_code:?}"),
                self.to_string(),
                "Inspect the Word COM error message and confirm the .docx opens cleanly in Microsoft Word.",
            ),
            Self::UnsupportedPlatform(reason) => Diagnostic::error(
                "E5109",
                &span,
                reason.clone(),
                self.to_string(),
                "Run Microsoft Word COM automation on Windows.",
            ),
        }
    }
}
