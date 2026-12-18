use serde::{Deserialize, Serialize};
use std::fmt;

/// Source file/line/column location used for Fail-Fast diagnostics (ADR-004).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceSpan {
    pub file: String,
    pub line: usize,
    pub column: usize,
}

impl SourceSpan {
    pub fn new(file: impl Into<String>, line: usize, column: usize) -> Self {
        Self {
            file: file.into(),
            line: line.max(1),
            column: column.max(1),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Warning,
}

/// Unified diagnostic contract emitted by parsers, validators, and builders.
///
/// Code ranges:
/// - `E0001..E0099`: project config and I/O
/// - `E1001..E1099`: source syntax parsing
/// - `W1101..W1199`: source lint warnings
/// - `E2001..E2099` / `W2001..W2099`: semantic addressing and style overrides
/// - `E3xxx`: Phase 2 academic elements (tables, figures, math, citations)
/// - `E4xxx`: Phase 3 templates and blind-review checks
/// - `E5xxx`: Phase 4 sync, conflicts, and Word COM integration
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diagnostic {
    pub code: String,
    pub severity: Severity,
    pub file: String,
    pub line: usize,
    pub column: usize,
    pub snippet: String,
    pub message: String,
    pub suggestion: String,
}

impl Diagnostic {
    #[allow(clippy::too_many_arguments)]
    pub fn error(
        code: impl Into<String>,
        span: &SourceSpan,
        snippet: impl Into<String>,
        message: impl Into<String>,
        suggestion: impl Into<String>,
    ) -> Self {
        Self {
            code: code.into(),
            severity: Severity::Error,
            file: span.file.clone(),
            line: span.line,
            column: span.column,
            snippet: snippet.into(),
            message: message.into(),
            suggestion: suggestion.into(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn warning(
        code: impl Into<String>,
        span: &SourceSpan,
        snippet: impl Into<String>,
        message: impl Into<String>,
        suggestion: impl Into<String>,
    ) -> Self {
        Self {
            code: code.into(),
            severity: Severity::Warning,
            file: span.file.clone(),
            line: span.line,
            column: span.column,
            snippet: snippet.into(),
            message: message.into(),
            suggestion: suggestion.into(),
        }
    }

    pub fn is_error(&self) -> bool {
        self.severity == Severity::Error
    }

    pub fn is_warning(&self) -> bool {
        self.severity == Severity::Warning
    }
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let sev = match self.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
        };
        write!(
            f,
            "{sev}[{}]: {} ({}:{}:{})\n  snippet: {}\n  fix: {}",
            self.code,
            self.message,
            self.file,
            self.line,
            self.column,
            self.snippet,
            self.suggestion
        )
    }
}
