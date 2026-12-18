//! Windows file-lock probing and `.preview.docx` fallback resolution (ADR-006).

use std::path::{Path, PathBuf};

/// Result of probing whether a target file is missing, writable, or locked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileLockStatus {
    /// Target file (or one of its parent directories) does not exist.
    NotFound,
    /// Target file exists and can be opened with exclusive read/write access.
    Available,
    /// Target file is locked by another process (e.g. `ERROR_SHARING_VIOLATION` / `ERROR_LOCK_VIOLATION`).
    Locked {
        os_code: Option<u32>,
        reason: String,
    },
    /// Opening failed due to access control or read-only restrictions (distinct from sharing locks).
    AccessDenied {
        os_code: Option<u32>,
        reason: String,
    },
    /// Another unexpected OS error occurred while probing the file.
    Error {
        os_code: Option<u32>,
        reason: String,
    },
}

impl FileLockStatus {
    pub fn is_locked(&self) -> bool {
        matches!(self, Self::Locked { .. })
    }

    pub fn is_available(&self) -> bool {
        matches!(self, Self::Available)
    }

    pub fn is_not_found(&self) -> bool {
        matches!(self, Self::NotFound)
    }
}

/// Safe output target resolution returned by [`resolve_safe_output_path`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutputPathResolution {
    /// The original target path is not locked and may be used directly.
    Direct { path: PathBuf },
    /// The original target path is locked; callers should write to `fallback_path` instead.
    PreviewFallback {
        target: PathBuf,
        fallback_path: PathBuf,
        os_code: Option<u32>,
        reason: String,
    },
}

impl OutputPathResolution {
    /// Returns the path that should actually be written.
    pub fn path(&self) -> &Path {
        match self {
            Self::Direct { path } => path,
            Self::PreviewFallback { fallback_path, .. } => fallback_path,
        }
    }

    /// Returns `true` if a `.preview.docx` fallback path was selected.
    pub fn is_fallback(&self) -> bool {
        matches!(self, Self::PreviewFallback { .. })
    }

    /// Returns a human-readable explanation when falling back to a preview copy.
    pub fn notice(&self) -> Option<String> {
        match self {
            Self::Direct { .. } => None,
            Self::PreviewFallback {
                target,
                fallback_path,
                os_code,
                reason,
            } => Some(format!(
                "Target '{}' is locked ({}{}); writing preview copy to '{}'. Close the file in Word/WPS to overwrite directly.",
                target.display(),
                os_code.map(|c| format!("OS error {c}: ")).unwrap_or_default(),
                reason,
                fallback_path.display()
            )),
        }
    }
}

/// Computes the ADR-006 preview fallback path (`<stem>.preview.docx`) sibling to `target`.
pub fn preview_fallback_path(target: &Path) -> PathBuf {
    let stem = target
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("document");
    target.with_file_name(format!("{stem}.preview.docx"))
}

/// Resolves a safe output path: returns `target` directly unless Windows reports it is locked,
/// in which case `<stem>.preview.docx` is returned alongside a clear explanation.
pub fn resolve_safe_output_path(target: &Path) -> OutputPathResolution {
    match probe_file_lock(target) {
        FileLockStatus::Locked { os_code, reason } => OutputPathResolution::PreviewFallback {
            target: target.to_path_buf(),
            fallback_path: preview_fallback_path(target),
            os_code,
            reason,
        },
        FileLockStatus::NotFound
        | FileLockStatus::Available
        | FileLockStatus::AccessDenied { .. }
        | FileLockStatus::Error { .. } => OutputPathResolution::Direct {
            path: target.to_path_buf(),
        },
    }
}

/// Probes whether `path` is missing, exclusively lockable, or currently locked by another handle.
#[cfg(windows)]
pub fn probe_file_lock(path: &Path) -> FileLockStatus {
    use std::fs::OpenOptions;
    use std::os::windows::fs::OpenOptionsExt;
    use windows::Win32::Foundation::{
        ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_LOCK_VIOLATION, ERROR_PATH_NOT_FOUND,
        ERROR_SHARING_VIOLATION,
    };
    use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_NORMAL, FILE_SHARE_NONE};

    if path.as_os_str().is_empty() {
        return FileLockStatus::NotFound;
    }
    if path.is_dir() {
        return FileLockStatus::Error {
            os_code: None,
            reason: "target path is a directory".to_string(),
        };
    }

    // Delegates directly to Win32 CreateFileW with GENERIC_READ | GENERIC_WRITE,
    // FILE_SHARE_NONE (0), and OPEN_EXISTING — zero unsafe and no Win32_Security feature needed.
    let result = OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(FILE_SHARE_NONE.0)
        .attributes(FILE_ATTRIBUTE_NORMAL.0)
        .open(path);

    match result {
        Ok(_file) => FileLockStatus::Available,
        Err(err) => {
            let win32_code = err.raw_os_error().map(|c| c as u32);
            let reason = err.to_string();

            match win32_code {
                Some(c) if c == ERROR_FILE_NOT_FOUND.0 || c == ERROR_PATH_NOT_FOUND.0 => {
                    FileLockStatus::NotFound
                }
                Some(c) if c == ERROR_SHARING_VIOLATION.0 => FileLockStatus::Locked {
                    os_code: Some(c),
                    reason: if reason.is_empty() {
                        "ERROR_SHARING_VIOLATION: file is open in another process".to_string()
                    } else {
                        reason
                    },
                },
                Some(c) if c == ERROR_LOCK_VIOLATION.0 => FileLockStatus::Locked {
                    os_code: Some(c),
                    reason: if reason.is_empty() {
                        "ERROR_LOCK_VIOLATION: file range is locked by another process".to_string()
                    } else {
                        reason
                    },
                },
                Some(c) if c == ERROR_ACCESS_DENIED.0 => FileLockStatus::AccessDenied {
                    os_code: Some(c),
                    reason: if reason.is_empty() {
                        "ERROR_ACCESS_DENIED".to_string()
                    } else {
                        reason
                    },
                },
                other => FileLockStatus::Error {
                    os_code: other,
                    reason,
                },
            }
        }
    }
}

/// Non-Windows fallback lock probe based on metadata and read/write open checks.
#[cfg(not(windows))]
pub fn probe_file_lock(path: &Path) -> FileLockStatus {
    use std::fs::OpenOptions;
    use std::io::ErrorKind;

    match OpenOptions::new().read(true).write(true).open(path) {
        Ok(_) => FileLockStatus::Available,
        Err(err) if err.kind() == ErrorKind::NotFound => FileLockStatus::NotFound,
        Err(err) if err.kind() == ErrorKind::PermissionDenied => FileLockStatus::AccessDenied {
            os_code: err.raw_os_error().map(|c| c as u32),
            reason: err.to_string(),
        },
        Err(err) => FileLockStatus::Error {
            os_code: err.raw_os_error().map(|c| c as u32),
            reason: err.to_string(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(prefix: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock ok")
            .as_nanos();
        let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "dw-winword-{prefix}-{}-{nanos}-{seq}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn preview_fallback_path_uses_stem_and_docx_ext() {
        assert_eq!(
            preview_fallback_path(Path::new(r"C:\paper\thesis.docx")),
            PathBuf::from(r"C:\paper\thesis.preview.docx")
        );
        assert_eq!(
            preview_fallback_path(Path::new(r"C:\paper\draft")),
            PathBuf::from(r"C:\paper\draft.preview.docx")
        );
    }

    #[test]
    fn probe_reports_not_found_for_missing_file() {
        let dir = temp_dir("missing");
        let target = dir.join("does-not-exist.docx");
        assert_eq!(probe_file_lock(&target), FileLockStatus::NotFound);

        let resolution = resolve_safe_output_path(&target);
        assert_eq!(resolution, OutputPathResolution::Direct { path: target });
        assert!(!resolution.is_fallback());
        assert!(resolution.notice().is_none());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn probe_reports_available_for_unlocked_file() {
        let dir = temp_dir("unlocked");
        let target = dir.join("paper.docx");
        fs::write(&target, b"placeholder").expect("write test file");

        assert_eq!(probe_file_lock(&target), FileLockStatus::Available);

        let resolution = resolve_safe_output_path(&target);
        assert_eq!(
            resolution,
            OutputPathResolution::Direct {
                path: target.clone()
            }
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn probe_detects_windows_sharing_violation_and_falls_back_to_preview() {
        use std::os::windows::fs::OpenOptionsExt;

        let dir = temp_dir("locked");
        let target = dir.join("manuscript.docx");
        fs::write(&target, b"locked-content").expect("write test file");

        // Hold an open handle with FILE_SHARE_READ (1), simulating Word keeping the file open.
        let held = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(1)
            .open(&target)
            .expect("open with read sharing");

        let status = probe_file_lock(&target);
        match &status {
            FileLockStatus::Locked { os_code, reason } => {
                assert_eq!(*os_code, Some(32));
                assert!(!reason.is_empty());
            }
            other => panic!("expected Locked(32), got {other:?}"),
        }

        let resolution = resolve_safe_output_path(&target);
        assert!(resolution.is_fallback());
        assert_eq!(resolution.path(), dir.join("manuscript.preview.docx"));
        let notice = resolution.notice().expect("fallback notice");
        assert!(notice.contains("manuscript.preview.docx"));
        assert!(notice.contains("32"));

        drop(held);

        // Once the handle is released, probing must report Available again.
        assert_eq!(probe_file_lock(&target), FileLockStatus::Available);

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn probe_detects_exclusive_windows_handle_lock() {
        use std::os::windows::fs::OpenOptionsExt;

        let dir = temp_dir("exclusive");
        let target = dir.join("exclusive.docx");
        fs::write(&target, b"exclusive-content").expect("write test file");

        // FILE_SHARE_NONE (0) simulates an exclusive lock holder.
        let held = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0)
            .open(&target)
            .expect("open exclusively");

        match probe_file_lock(&target) {
            FileLockStatus::Locked { os_code, .. } => assert_eq!(os_code, Some(32)),
            other => panic!("expected Locked(32), got {other:?}"),
        }

        drop(held);
        let _ = fs::remove_dir_all(&dir);
    }
}
