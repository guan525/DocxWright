//! Microsoft Word COM automation isolated inside a PowerShell subprocess with hard timeout,
//! dialog suppression, and safe orphan cleanup (ADR-009).

use crate::error::WinWordError;
use crate::incremental::compute_page_diff;
use crate::lock::{
    probe_file_lock, resolve_safe_output_path, FileLockStatus, OutputPathResolution,
};
use crate::pdf_render::{render_pdf_pages, PdfRenderOutcome};
use dw_model::diagnostic::{Diagnostic, SourceSpan};
use dw_model::sync::{PageFingerprint, PageRenderRequest, VisualQaReport, WordComOptions};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

/// Per-page extracted text payload returned by Word COM for real per-page fingerprinting
/// and Response Letter page/line backfill (Phase 5).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PageTextEntry {
    pub page_number: u32,
    pub text: String,
}

/// Computes real per-page SHA-256 fingerprints from extracted Word page texts.
pub fn compute_page_fingerprints_from_texts(pages: &[PageTextEntry]) -> Vec<PageFingerprint> {
    pages
        .iter()
        .map(|entry| {
            let normalized: String = entry
                .text
                .replace("\r\n", "\n")
                .replace('\r', "\n")
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .collect::<Vec<_>>()
                .join("\n");
            PageFingerprint {
                page_number: entry.page_number,
                content_hash: crate::incremental::sha256_hex(normalized.as_bytes()),
                block_ids: Vec::new(),
            }
        })
        .collect()
}

/// Loads cached per-page extracted texts from JSON.
pub fn load_page_texts(path: &Path) -> Result<Vec<PageTextEntry>, WinWordError> {
    let raw = fs::read_to_string(path).map_err(|source| WinWordError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    serde_json::from_str(dw_model::strip_utf8_bom(&raw)).map_err(|err| {
        WinWordError::InvalidRequest(format!(
            "failed to parse page texts JSON '{}': {err}",
            path.display()
        ))
    })
}

/// Atomically persists per-page extracted texts to JSON.
pub fn save_page_texts(path: &Path, pages: &[PageTextEntry]) -> Result<(), WinWordError> {
    use std::io::Write;
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|source| WinWordError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }
    }
    let json = serde_json::to_vec_pretty(pages).map_err(|err| {
        WinWordError::InvalidRequest(format!("serialize page texts failed: {err}"))
    })?;
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    let write_res = (|| -> std::io::Result<()> {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(&json)?;
        f.flush()?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, path)?;
        Ok(())
    })();
    if let Err(source) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(WinWordError::Io {
            path: path.to_path_buf(),
            source,
        });
    }
    Ok(())
}

/// Abstraction over a Word-compatible layout/field engine (reserving future LibreOffice fallback).
pub trait WordBackend {
    /// Updates all fields (including headers/footers) and tables of contents in place and saves.
    fn refresh_fields_in_place(
        &self,
        docx_path: &Path,
        options: &WordComOptions,
    ) -> Result<(), WinWordError>;

    /// Updates all fields and tables of contents, optionally saves `docx_path`, and exports PDF.
    fn refresh_fields_and_export_pdf(
        &self,
        docx_path: &Path,
        pdf_path: &Path,
        options: &WordComOptions,
    ) -> Result<(), WinWordError>;

    /// Updates fields, exports PDF, and optionally extracts per-page text for incremental diffing.
    fn refresh_fields_export_pdf_and_pages(
        &self,
        docx_path: &Path,
        pdf_path: &Path,
        options: &WordComOptions,
    ) -> Result<Vec<PageTextEntry>, WinWordError> {
        self.refresh_fields_and_export_pdf(docx_path, pdf_path, options)?;
        Ok(Vec::new())
    }
}

/// Local Microsoft Word COM backend running via an isolated PowerShell subprocess.
#[derive(Debug, Default, Clone, Copy)]
pub struct MicrosoftWordBackend;

impl MicrosoftWordBackend {
    pub fn new() -> Self {
        Self
    }
}

/// Refreshes all fields and tables of contents inside `docx_path` using local Microsoft Word.
///
/// Fails fast if `docx_path` does not exist or is currently locked by another process.
pub fn refresh_fields_in_place(
    docx_path: &Path,
    com_options: &WordComOptions,
) -> Result<(), WinWordError> {
    ensure_unlocked_existing_docx(docx_path)?;
    MicrosoftWordBackend::new().refresh_fields_in_place(docx_path, com_options)
}

/// Refreshes fields, exports PDF via local Microsoft Word, and renders only changed pages
/// via WinRT `Windows.Data.Pdf` (ADR-009).
pub fn refresh_fields_and_export_qa(
    request: &PageRenderRequest,
    current_fingerprints: &[PageFingerprint],
) -> Result<VisualQaReport, WinWordError> {
    refresh_fields_and_export_qa_with_backend(
        &MicrosoftWordBackend::new(),
        request,
        current_fingerprints,
    )
}

/// Same as [`refresh_fields_and_export_qa`] using a caller-supplied [`WordBackend`].
/// Honors caller-supplied `current_fingerprints` directly without overriding them via page text extraction.
pub fn refresh_fields_and_export_qa_with_backend<B: WordBackend>(
    backend: &B,
    request: &PageRenderRequest,
    current_fingerprints: &[PageFingerprint],
) -> Result<VisualQaReport, WinWordError> {
    let started = Instant::now();
    if request.docx_path.trim().is_empty() {
        return Err(WinWordError::InvalidRequest(
            "docx_path must not be empty".to_string(),
        ));
    }
    if request.output_dir.trim().is_empty() {
        return Err(WinWordError::InvalidRequest(
            "output_dir must not be empty".to_string(),
        ));
    }
    let docx_path = Path::new(&request.docx_path);
    let output_dir = Path::new(&request.output_dir);
    if !docx_path.exists() {
        return Err(WinWordError::FileNotFound(docx_path.to_path_buf()));
    }
    fs::create_dir_all(output_dir).map_err(|source| WinWordError::Io {
        path: output_dir.to_path_buf(),
        source,
    })?;

    let diff = compute_page_diff(
        &request.previous_fingerprints,
        current_fingerprints,
        request.all_pages,
        request.neighbor_padding,
    );
    let mut warnings = Vec::new();
    let working_docx = stage_working_docx(docx_path, &request.docx_path, &mut warnings)?;
    let stem = docx_path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("document");
    let pdf_path = output_dir.join(format!("{stem}.pdf"));

    backend.refresh_fields_and_export_pdf(&working_docx, &pdf_path, &request.com_options)?;
    let pages = render_with_warnings(
        &pdf_path,
        output_dir,
        &diff,
        request.com_options.dpi,
        &mut warnings,
    );
    let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    Ok(VisualQaReport {
        pdf_path: Some(pdf_path.to_string_lossy().into_owned()),
        diff,
        pages,
        elapsed_ms,
        warnings,
    })
}

fn stage_working_docx(
    docx_path: &Path,
    display_path: &str,
    warnings: &mut Vec<Diagnostic>,
) -> Result<PathBuf, WinWordError> {
    match resolve_safe_output_path(docx_path) {
        OutputPathResolution::Direct { path } => Ok(path),
        OutputPathResolution::PreviewFallback {
            target,
            fallback_path,
            os_code,
            reason,
        } => {
            fs::copy(&target, &fallback_path).map_err(|err| WinWordError::FileLocked {
                target: target.clone(),
                code: os_code,
                message: format!(
                    "{reason}; failed to stage preview copy '{}': {err}",
                    fallback_path.display()
                ),
            })?;
            let notice = OutputPathResolution::PreviewFallback {
                target: target.clone(),
                fallback_path: fallback_path.clone(),
                os_code,
                reason,
            }
            .notice()
            .unwrap_or_default();
            warnings.push(Diagnostic::warning(
                "W5102",
                &SourceSpan::new(display_path.to_string(), 1, 1),
                fallback_path.display().to_string(),
                notice,
                "Close the locked document in Word/WPS when you want fields refreshed in place.",
            ));
            Ok(fallback_path)
        }
    }
}

fn render_with_warnings(
    pdf_path: &Path,
    output_dir: &Path,
    diff: &dw_model::PageDiffResult,
    dpi: u32,
    warnings: &mut Vec<Diagnostic>,
) -> Vec<dw_model::PageImageArtifact> {
    match render_pdf_pages(pdf_path, output_dir, diff, dpi) {
        PdfRenderOutcome::Rendered { pages, .. } => pages,
        PdfRenderOutcome::DegradedPdfOnly { reason, pages, .. } => {
            warnings.push(Diagnostic::warning(
                "W5101",
                &SourceSpan::new(pdf_path.display().to_string(), 1, 1),
                "Windows.Data.Pdf",
                reason,
                "Inspect the exported PDF directly, or run visual QA on a Windows desktop session with WinRT PDF support.",
            ));
            pages
        }
    }
}

/// Refreshes fields, exports PDF, extracts real per-page texts/fingerprints, and renders only
/// changed pages via WinRT `Windows.Data.Pdf` (Phase 5 real per-page incremental QA).
pub fn refresh_fields_and_export_qa_detailed(
    request: &PageRenderRequest,
    current_fingerprints: &[PageFingerprint],
) -> Result<(VisualQaReport, Vec<PageTextEntry>, Vec<PageFingerprint>), WinWordError> {
    refresh_fields_and_export_qa_detailed_with_backend(
        &MicrosoftWordBackend::new(),
        request,
        current_fingerprints,
    )
}

/// Same as [`refresh_fields_and_export_qa_detailed`] using a caller-supplied [`WordBackend`].
pub fn refresh_fields_and_export_qa_detailed_with_backend<B: WordBackend>(
    backend: &B,
    request: &PageRenderRequest,
    current_fingerprints: &[PageFingerprint],
) -> Result<(VisualQaReport, Vec<PageTextEntry>, Vec<PageFingerprint>), WinWordError> {
    let started = Instant::now();
    if request.docx_path.trim().is_empty() {
        return Err(WinWordError::InvalidRequest(
            "docx_path must not be empty".to_string(),
        ));
    }
    if request.output_dir.trim().is_empty() {
        return Err(WinWordError::InvalidRequest(
            "output_dir must not be empty".to_string(),
        ));
    }

    let docx_path = Path::new(&request.docx_path);
    let output_dir = Path::new(&request.output_dir);
    if !docx_path.exists() {
        return Err(WinWordError::FileNotFound(docx_path.to_path_buf()));
    }

    fs::create_dir_all(output_dir).map_err(|source| WinWordError::Io {
        path: output_dir.to_path_buf(),
        source,
    })?;

    let mut warnings = Vec::new();
    let working_docx: PathBuf = match resolve_safe_output_path(docx_path) {
        OutputPathResolution::Direct { path } => path,
        OutputPathResolution::PreviewFallback {
            target,
            fallback_path,
            os_code,
            reason,
        } => {
            fs::copy(&target, &fallback_path).map_err(|err| WinWordError::FileLocked {
                target: target.clone(),
                code: os_code,
                message: format!(
                    "{reason}; failed to stage preview copy '{}': {err}",
                    fallback_path.display()
                ),
            })?;
            let notice = OutputPathResolution::PreviewFallback {
                target: target.clone(),
                fallback_path: fallback_path.clone(),
                os_code,
                reason,
            }
            .notice()
            .unwrap_or_default();
            warnings.push(Diagnostic::warning(
                "W5102",
                &SourceSpan::new(request.docx_path.clone(), 1, 1),
                fallback_path.display().to_string(),
                notice,
                "Close the locked document in Word/WPS when you want fields refreshed in place.",
            ));
            fallback_path
        }
    };

    let stem = docx_path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("document");
    let pdf_path = output_dir.join(format!("{stem}.pdf"));

    let page_texts = backend.refresh_fields_export_pdf_and_pages(
        &working_docx,
        &pdf_path,
        &request.com_options,
    )?;
    let effective_fps = if !page_texts.is_empty() {
        compute_page_fingerprints_from_texts(&page_texts)
    } else {
        current_fingerprints.to_vec()
    };

    let diff = compute_page_diff(
        &request.previous_fingerprints,
        &effective_fps,
        request.all_pages,
        request.neighbor_padding,
    );

    let pages = match render_pdf_pages(&pdf_path, output_dir, &diff, request.com_options.dpi) {
        PdfRenderOutcome::Rendered { pages, .. } => pages,
        PdfRenderOutcome::DegradedPdfOnly { reason, pages, .. } => {
            warnings.push(Diagnostic::warning(
                "W5101",
                &SourceSpan::new(pdf_path.display().to_string(), 1, 1),
                "Windows.Data.Pdf",
                reason,
                "Inspect the exported PDF directly, or run visual QA on a Windows desktop session with WinRT PDF support.",
            ));
            pages
        }
    };

    let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    Ok((
        VisualQaReport {
            pdf_path: Some(pdf_path.to_string_lossy().into_owned()),
            diff,
            pages,
            elapsed_ms,
            warnings,
        },
        page_texts,
        effective_fps,
    ))
}

fn ensure_unlocked_existing_docx(docx_path: &Path) -> Result<(), WinWordError> {
    match probe_file_lock(docx_path) {
        FileLockStatus::NotFound => Err(WinWordError::FileNotFound(docx_path.to_path_buf())),
        FileLockStatus::Locked { os_code, reason } => Err(WinWordError::FileLocked {
            target: docx_path.to_path_buf(),
            code: os_code,
            message: reason,
        }),
        FileLockStatus::AccessDenied { os_code, reason } => Err(WinWordError::FileLocked {
            target: docx_path.to_path_buf(),
            code: os_code,
            message: reason,
        }),
        FileLockStatus::Error { reason, .. } => Err(WinWordError::InvalidRequest(format!(
            "cannot inspect '{}': {reason}",
            docx_path.display()
        ))),
        FileLockStatus::Available => Ok(()),
    }
}

/// Snapshot of a running `WINWORD.EXE` process used for safe orphan cleanup after timeout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WordProcessInfo {
    pub pid: u32,
    pub main_window_title: String,
}

/// Selects ONLY newly launched headless `WINWORD` processes (absent before automation started
/// AND with an empty `MainWindowTitle`), guaranteeing we never kill a user's open Word window.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn filter_orphan_pids(
    pre_existing_pids: &std::collections::BTreeSet<u32>,
    candidates: &[WordProcessInfo],
) -> Vec<u32> {
    candidates
        .iter()
        .filter(|proc_info| {
            !pre_existing_pids.contains(&proc_info.pid)
                && proc_info.main_window_title.trim().is_empty()
        })
        .map(|proc_info| proc_info.pid)
        .collect()
}

#[cfg(windows)]
mod win_impl {
    use super::{filter_orphan_pids, WordBackend, WordProcessInfo};
    use crate::error::WinWordError;
    use dw_model::sync::WordComOptions;
    use std::collections::BTreeSet;
    use std::fs;
    use std::io::Read;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::thread;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    static SCRIPT_SEQ: AtomicU64 = AtomicU64::new(0);

    // Pure-ASCII script so PowerShell 5.1 reads it identically regardless of ANSI codepage;
    // all Unicode paths and flags are injected via process environment variables.
    const WORD_COM_SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8

$docxPath = $env:DW_DOCX_PATH
$pdfPath = $env:DW_PDF_PATH
$pageTextsPath = $env:DW_PAGE_TEXTS_PATH
$saveDocx = ($env:DW_SAVE_DOCX -eq '1')
$exportPdf = ($env:DW_EXPORT_PDF -eq '1')
$exportPageTexts = (-not [string]::IsNullOrEmpty($pageTextsPath))
$displayAlerts = if ($env:DW_DISPLAY_ALERTS -eq '1') { -1 } else { 0 }
$openAndRepair = ($env:DW_OPEN_AND_REPAIR -eq '1')

$prePids = @(Get-Process -Name 'WINWORD' -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Id)
Write-Output ("DW_PRE_PIDS=" + ($prePids -join ','))

$word = $null
$doc = $null
try {
    $word = New-Object -ComObject Word.Application
    $word.Visible = $false
    $word.DisplayAlerts = $displayAlerts
    try { $word.AutomationSecurity = 3 } catch {}

    $readOnly = [bool](-not $saveDocx)
    $doc = $word.Documents.Open($docxPath, $false, $readOnly, $false, '', '', $false, '', '', 0, 0, $false, $openAndRepair)

    $null = $doc.Fields.Update()
    foreach ($toc in @($doc.TablesOfContents)) {
        if ($null -ne $toc) { $toc.Update() }
    }
    foreach ($tof in @($doc.TablesOfFigures)) {
        if ($null -ne $tof) { $tof.Update() }
    }
    foreach ($section in @($doc.Sections)) {
        try {
            foreach ($hdr in @($section.Headers)) {
                if ($null -ne $hdr -and $null -ne $hdr.Range) { $null = $hdr.Range.Fields.Update() }
            }
            foreach ($ftr in @($section.Footers)) {
                if ($null -ne $ftr -and $null -ne $ftr.Range) { $null = $ftr.Range.Fields.Update() }
            }
        } catch {}
    }

    if ($saveDocx) {
        $doc.Save()
    }
    if ($exportPageTexts) {
        try {
            $doc.Repaginate()
            $pageMap = @{}
            $pageCount = [int]$doc.ComputeStatistics(2)
            if ($pageCount -lt 1) { $pageCount = 1 }
            foreach ($para in $doc.Paragraphs) {
                if ($null -eq $para -or $null -eq $para.Range) { continue }
                $pno = [int]$para.Range.Information(3) # wdActiveEndPageNumber
                if ($pno -lt 1) { $pno = 1 }
                $txt = [string]$para.Range.Text
                if ($pageMap.ContainsKey($pno)) {
                    $pageMap[$pno] = $pageMap[$pno] + "`n" + $txt
                } else {
                    $pageMap[$pno] = $txt
                }
            }
            $pageItems = @()
            for ($p = 1; $p -le $pageCount; $p++) {
                $t = if ($pageMap.ContainsKey($p)) { $pageMap[$p] } else { '' }
                $pageItems += [pscustomobject]@{ page_number = $p; text = $t }
            }
            $jsonText = ConvertTo-Json -InputObject @($pageItems) -Depth 3 -Compress
            [System.IO.File]::WriteAllText($pageTextsPath, $jsonText, (New-Object System.Text.UTF8Encoding($false)))
        } catch {
            # Non-fatal fallback: keep PDF export succeeding even if Word omits page text stats.
        }
    }
    if ($exportPdf) {
        $doc.ExportAsFixedFormat($pdfPath, 17)
    }
} finally {
    $saveChanges = 0
    if ($null -ne $doc) {
        try {
            $doc.Close([ref]$saveChanges)
        } catch {
            try { $doc.Close($false) } catch {}
        }
        try { [void][System.Runtime.InteropServices.Marshal]::FinalReleaseComObject($doc) } catch {}
        $doc = $null
    }
    if ($null -ne $word) {
        try {
            $word.Quit([ref]$saveChanges)
        } catch {
            try {
                $word.Quit([ref]$false)
            } catch {
                try { $word.Quit() } catch {}
            }
        }
        try { [void][System.Runtime.InteropServices.Marshal]::FinalReleaseComObject($word) } catch {}
        $word = $null
    }
    [GC]::Collect()
    [GC]::WaitForPendingFinalizers()
    [GC]::Collect()
    [GC]::WaitForPendingFinalizers()
}
"#;

    struct TempScriptGuard(PathBuf);
    impl TempScriptGuard {
        fn create(contents: &str) -> Result<Self, WinWordError> {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let seq = SCRIPT_SEQ.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "dw-word-com-{}-{nanos}-{seq}.ps1",
                std::process::id()
            ));
            fs::write(&path, contents.as_bytes()).map_err(|source| WinWordError::Io {
                path: path.clone(),
                source,
            })?;
            Ok(Self(path))
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for TempScriptGuard {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }

    fn list_winword_processes() -> Vec<WordProcessInfo> {
        let output = Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Get-Process -Name 'WINWORD' -ErrorAction SilentlyContinue | ForEach-Object { '{0}|{1}' -f $_.Id, ($_.MainWindowTitle -replace '[\\r\\n]+',' ') }",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .output();

        let Ok(out) = output else {
            return Vec::new();
        };
        let text = String::from_utf8_lossy(&out.stdout);
        text.lines()
            .filter_map(|line| {
                let (pid_str, title) = line.split_once('|')?;
                let pid = pid_str.trim().parse::<u32>().ok()?;
                Some(WordProcessInfo {
                    pid,
                    main_window_title: title.to_string(),
                })
            })
            .collect()
    }

    fn kill_pid(pid: u32) -> bool {
        let cmd = format!("Stop-Process -Id {pid} -Force -ErrorAction Stop");
        Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", &cmd])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }

    fn absolute_path_string(path: &Path) -> String {
        let abs = if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::env::current_dir()
                .map(|cwd| cwd.join(path))
                .unwrap_or_else(|_| path.to_path_buf())
        };
        let raw = abs.to_string_lossy();
        if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
            format!(r"\\{rest}")
        } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
            rest.to_string()
        } else {
            raw.into_owned()
        }
    }

    fn run_word_script(
        docx_path: &Path,
        pdf_path: Option<&Path>,
        page_texts_path: Option<&Path>,
        save_docx: bool,
        options: &WordComOptions,
    ) -> Result<(), WinWordError> {
        let script = TempScriptGuard::create(WORD_COM_SCRIPT)?;
        let pre_existing_pids: BTreeSet<u32> = list_winword_processes()
            .into_iter()
            .map(|p| p.pid)
            .collect();

        let timeout_secs = options.timeout_secs.max(1);
        let timeout = Duration::from_secs(timeout_secs);

        let mut cmd = Command::new("powershell.exe");
        cmd.args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
        ])
        .arg(script.path())
        .env("DW_DOCX_PATH", absolute_path_string(docx_path))
        .env("DW_SAVE_DOCX", if save_docx { "1" } else { "0" })
        .env("DW_EXPORT_PDF", if pdf_path.is_some() { "1" } else { "0" })
        .env(
            "DW_DISPLAY_ALERTS",
            if options.display_alerts { "1" } else { "0" },
        )
        .env(
            "DW_OPEN_AND_REPAIR",
            if options.open_and_repair { "1" } else { "0" },
        )
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

        if let Some(pdf) = pdf_path {
            cmd.env("DW_PDF_PATH", absolute_path_string(pdf));
        }
        if let Some(pt) = page_texts_path {
            cmd.env("DW_PAGE_TEXTS_PATH", absolute_path_string(pt));
        }

        let mut child = cmd.spawn().map_err(|err| {
            WinWordError::WordNotAvailable(format!("failed to launch powershell.exe: {err}"))
        })?;

        let stdout_pipe = child.stdout.take();
        let stderr_pipe = child.stderr.take();
        let stdout_reader = thread::spawn(move || {
            let mut buf = String::new();
            if let Some(mut pipe) = stdout_pipe {
                let _ = pipe.read_to_string(&mut buf);
            }
            buf
        });
        let stderr_reader = thread::spawn(move || {
            let mut buf = String::new();
            if let Some(mut pipe) = stderr_pipe {
                let _ = pipe.read_to_string(&mut buf);
            }
            buf
        });

        let start = Instant::now();
        let status = loop {
            match child.try_wait() {
                Ok(Some(exit_status)) => break exit_status,
                Ok(None) => {
                    if start.elapsed() >= timeout {
                        let _ = child.kill();
                        let _ = child.wait();
                        let _ = stdout_reader.join();
                        let _ = stderr_reader.join();

                        let mut killed_pids = Vec::new();
                        if options.kill_orphan_on_timeout {
                            let candidates = list_winword_processes();
                            for pid in filter_orphan_pids(&pre_existing_pids, &candidates) {
                                if kill_pid(pid) {
                                    killed_pids.push(pid);
                                }
                            }
                        }

                        return Err(WinWordError::WordTimeout {
                            timeout_secs,
                            killed_pids,
                            message: "PowerShell Word COM subprocess exceeded timeout and was terminated; pre-existing or visible WINWORD windows were left untouched.".to_string(),
                        });
                    }
                    thread::sleep(Duration::from_millis(100));
                }
                Err(err) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(WinWordError::WordAutomation {
                        exit_code: None,
                        message: format!("failed while waiting for PowerShell subprocess: {err}"),
                    });
                }
            }
        };

        let _stdout = stdout_reader.join().unwrap_or_default();
        let stderr = stderr_reader.join().unwrap_or_default();

        if !status.success() {
            let trimmed = stderr.trim();
            return Err(WinWordError::WordAutomation {
                exit_code: status.code(),
                message: if trimmed.is_empty() {
                    "Word COM script exited with a non-zero status".to_string()
                } else {
                    trimmed.to_string()
                },
            });
        }

        Ok(())
    }

    impl WordBackend for super::MicrosoftWordBackend {
        fn refresh_fields_in_place(
            &self,
            docx_path: &Path,
            options: &WordComOptions,
        ) -> Result<(), WinWordError> {
            run_word_script(docx_path, None, None, true, options)
        }

        fn refresh_fields_and_export_pdf(
            &self,
            docx_path: &Path,
            pdf_path: &Path,
            options: &WordComOptions,
        ) -> Result<(), WinWordError> {
            if let Some(parent) = pdf_path.parent() {
                if !parent.as_os_str().is_empty() {
                    fs::create_dir_all(parent).map_err(|source| WinWordError::Io {
                        path: parent.to_path_buf(),
                        source,
                    })?;
                }
            }
            run_word_script(docx_path, Some(pdf_path), None, true, options)
        }

        fn refresh_fields_export_pdf_and_pages(
            &self,
            docx_path: &Path,
            pdf_path: &Path,
            options: &WordComOptions,
        ) -> Result<Vec<super::PageTextEntry>, WinWordError> {
            if let Some(parent) = pdf_path.parent() {
                if !parent.as_os_str().is_empty() {
                    fs::create_dir_all(parent).map_err(|source| WinWordError::Io {
                        path: parent.to_path_buf(),
                        source,
                    })?;
                }
            }
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let seq = SCRIPT_SEQ.fetch_add(1, Ordering::Relaxed);
            let page_texts_path = std::env::temp_dir().join(format!(
                "dw-page-texts-{}-{nanos}-{seq}.json",
                std::process::id()
            ));
            let res = run_word_script(
                docx_path,
                Some(pdf_path),
                Some(&page_texts_path),
                true,
                options,
            );
            let parsed = if res.is_ok() && page_texts_path.is_file() {
                super::load_page_texts(&page_texts_path).unwrap_or_default()
            } else {
                Vec::new()
            };
            let _ = fs::remove_file(&page_texts_path);
            res?;
            Ok(parsed)
        }
    }
}

#[cfg(not(windows))]
impl WordBackend for MicrosoftWordBackend {
    fn refresh_fields_in_place(
        &self,
        _docx_path: &Path,
        _options: &WordComOptions,
    ) -> Result<(), WinWordError> {
        Err(WinWordError::UnsupportedPlatform(
            "Microsoft Word COM automation is only supported on Windows".to_string(),
        ))
    }

    fn refresh_fields_and_export_pdf(
        &self,
        _docx_path: &Path,
        _pdf_path: &Path,
        _options: &WordComOptions,
    ) -> Result<(), WinWordError> {
        Err(WinWordError::UnsupportedPlatform(
            "Microsoft Word COM automation is only supported on Windows".to_string(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::incremental::sha256_hex;
    use dw_model::sync::PageRange;
    use std::collections::BTreeSet;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(prefix: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock ok")
            .as_nanos();
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "dw-winword-com-{prefix}-{}-{nanos}-{seq}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    struct StubBackend;

    impl WordBackend for StubBackend {
        fn refresh_fields_in_place(
            &self,
            _docx_path: &Path,
            _options: &WordComOptions,
        ) -> Result<(), WinWordError> {
            Ok(())
        }

        fn refresh_fields_and_export_pdf(
            &self,
            _docx_path: &Path,
            pdf_path: &Path,
            _options: &WordComOptions,
        ) -> Result<(), WinWordError> {
            fs::write(pdf_path, b"%PDF-1.4\n%stub\n").map_err(|source| WinWordError::Io {
                path: pdf_path.to_path_buf(),
                source,
            })
        }
    }

    #[test]
    fn filter_orphan_pids_never_kills_existing_or_visible_word_windows() {
        let mut pre_existing = BTreeSet::new();
        pre_existing.insert(1001);
        pre_existing.insert(1002);

        let candidates = vec![
            WordProcessInfo {
                pid: 1001,
                main_window_title: String::new(), // Pre-existing headless -> KEEP
            },
            WordProcessInfo {
                pid: 1002,
                main_window_title: "Thesis.docx - Word".to_string(), // Pre-existing visible -> KEEP
            },
            WordProcessInfo {
                pid: 2003,
                main_window_title: "UserDraft.docx - Word".to_string(), // New visible -> KEEP
            },
            WordProcessInfo {
                pid: 2004,
                main_window_title: String::new(), // New headless orphan -> KILL
            },
            WordProcessInfo {
                pid: 2005,
                main_window_title: "   ".to_string(), // Blank title orphan -> KILL
            },
        ];

        assert_eq!(
            filter_orphan_pids(&pre_existing, &candidates),
            vec![2004, 2005]
        );
    }

    #[test]
    fn qa_orchestration_computes_diff_and_warns_when_pdf_is_invalid_for_winrt() {
        let dir = temp_dir("qa-stub");
        let docx = dir.join("paper.docx");
        let out_dir = dir.join("qa");
        fs::write(&docx, b"stub-docx").expect("write stub docx");

        let prev = vec![
            PageFingerprint {
                page_number: 1,
                content_hash: sha256_hex(b"p1"),
                block_ids: vec!["b1".to_string()],
            },
            PageFingerprint {
                page_number: 2,
                content_hash: sha256_hex(b"p2"),
                block_ids: vec!["b2".to_string()],
            },
            PageFingerprint {
                page_number: 3,
                content_hash: sha256_hex(b"p3"),
                block_ids: vec!["b3".to_string()],
            },
        ];
        let mut curr = prev.clone();
        curr[0].content_hash = sha256_hex(b"p1-changed");

        let req = PageRenderRequest {
            docx_path: docx.to_string_lossy().into_owned(),
            output_dir: out_dir.to_string_lossy().into_owned(),
            all_pages: false,
            previous_fingerprints: prev,
            neighbor_padding: 0,
            com_options: WordComOptions::default(),
        };

        let report =
            refresh_fields_and_export_qa_with_backend(&StubBackend, &req, &curr).expect("qa ok");
        assert_eq!(
            report.pdf_path.as_deref(),
            Some(out_dir.join("paper.pdf").to_string_lossy().as_ref())
        );
        assert!(!report.diff.full_render_required);
        assert_eq!(
            report.diff.ranges_to_render,
            vec![PageRange {
                start_page: 1,
                end_page: 1
            }]
        );
        // Stub PDF bytes are not a valid PDF document, so WinRT must degrade cleanly with W5101.
        assert!(report.warnings.iter().any(|w| w.code == "W5101"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn qa_orchestration_uses_preview_copy_when_target_docx_is_locked() {
        use std::os::windows::fs::OpenOptionsExt;

        let dir = temp_dir("qa-locked");
        let docx = dir.join("thesis.docx");
        let out_dir = dir.join("qa");
        fs::write(&docx, b"stub-docx").expect("write stub docx");

        let held = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(1)
            .open(&docx)
            .expect("hold read-shared lock");

        let req = PageRenderRequest {
            docx_path: docx.to_string_lossy().into_owned(),
            output_dir: out_dir.to_string_lossy().into_owned(),
            all_pages: false,
            previous_fingerprints: Vec::new(),
            neighbor_padding: 1,
            com_options: WordComOptions::default(),
        };

        let report =
            refresh_fields_and_export_qa_with_backend(&StubBackend, &req, &[]).expect("qa ok");
        assert!(report.warnings.iter().any(|w| w.code == "W5102"));
        assert!(dir.join("thesis.preview.docx").exists());

        drop(held);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn per_page_texts_produce_targeted_incremental_render_ranges() {
        struct PageTextStub(Vec<PageTextEntry>);
        impl WordBackend for PageTextStub {
            fn refresh_fields_in_place(
                &self,
                _docx_path: &Path,
                _options: &WordComOptions,
            ) -> Result<(), WinWordError> {
                Ok(())
            }
            fn refresh_fields_and_export_pdf(
                &self,
                _docx_path: &Path,
                pdf_path: &Path,
                _options: &WordComOptions,
            ) -> Result<(), WinWordError> {
                fs::write(pdf_path, b"%PDF-1.4\n%stub\n").map_err(|source| WinWordError::Io {
                    path: pdf_path.to_path_buf(),
                    source,
                })
            }
            fn refresh_fields_export_pdf_and_pages(
                &self,
                docx_path: &Path,
                pdf_path: &Path,
                options: &WordComOptions,
            ) -> Result<Vec<PageTextEntry>, WinWordError> {
                self.refresh_fields_and_export_pdf(docx_path, pdf_path, options)?;
                Ok(self.0.clone())
            }
        }

        let dir = temp_dir("page-fp");
        let docx = dir.join("paper.docx");
        fs::write(&docx, b"stub").unwrap();
        let initial_pages = vec![
            PageTextEntry {
                page_number: 1,
                text: "Page one".to_string(),
            },
            PageTextEntry {
                page_number: 2,
                text: "Page two".to_string(),
            },
            PageTextEntry {
                page_number: 3,
                text: "Page three".to_string(),
            },
            PageTextEntry {
                page_number: 4,
                text: "Page four".to_string(),
            },
            PageTextEntry {
                page_number: 5,
                text: "Page five".to_string(),
            },
        ];
        let prev_fps = compute_page_fingerprints_from_texts(&initial_pages);
        let mut modified_pages = initial_pages;
        modified_pages[2].text = "Page three edited".to_string();

        let req = PageRenderRequest {
            docx_path: docx.display().to_string(),
            output_dir: dir.join("out").display().to_string(),
            all_pages: false,
            previous_fingerprints: prev_fps,
            neighbor_padding: 1,
            com_options: WordComOptions::default(),
        };
        let (report, texts, new_fps) = refresh_fields_and_export_qa_detailed_with_backend(
            &PageTextStub(modified_pages),
            &req,
            &[],
        )
        .expect("qa detailed ok");
        assert_eq!(texts.len(), 5);
        assert_eq!(new_fps.len(), 5);
        assert!(!report.diff.full_render_required);
        assert_eq!(
            report.diff.ranges_to_render,
            vec![PageRange {
                start_page: 2,
                end_page: 4
            }]
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
