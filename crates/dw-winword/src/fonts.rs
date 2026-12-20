//! Read-only local font availability inspection (Phase 5).
//!
//! Queries installed system and per-user fonts via Windows registry (`reg query`) with zero
//! external dependencies and zero `unsafe` blocks, normalizing common CJK/Latin aliases.
//! Never fails or blocks compilation; emits non-blocking `W3151` warnings for missing fonts.

use dw_model::{Diagnostic, ResolvedStyles, SourceSpan};
use std::collections::BTreeSet;

/// Collects all unique font families referenced by `styles`.
pub fn collect_required_fonts(styles: &ResolvedStyles) -> Vec<String> {
    let mut set = BTreeSet::new();
    for style in styles.roles.values() {
        for f in [
            &style.font_ascii,
            &style.font_h_ansi,
            &style.font_east_asia,
            &style.font_cs,
        ] {
            let trimmed = f.trim();
            if !trimmed.is_empty() {
                set.insert(trimmed.to_string());
            }
        }
    }
    for patch in styles.node_overrides.values() {
        for f in [
            &patch.font_ascii,
            &patch.font_h_ansi,
            &patch.font_east_asia,
            &patch.font_cs,
        ]
        .into_iter()
        .flatten()
        {
            let trimmed = f.trim();
            if !trimmed.is_empty() {
                set.insert(trimmed.to_string());
            }
        }
    }
    set.into_iter().collect()
}

/// Checks whether each requested font family is installed locally.
/// Returns `W3151` warnings for missing families; returns empty on non-Windows or if registry query fails.
pub fn check_fonts_available(required_fonts: &[String], config_path: &str) -> Vec<Diagnostic> {
    let Some(installed) = list_installed_fonts() else {
        return Vec::new();
    };
    check_fonts_against_set(required_fonts, &installed, config_path)
}

/// Pure helper checking requested fonts against a normalized set of installed font names.
pub fn check_fonts_against_set(
    required_fonts: &[String],
    installed_normalized: &BTreeSet<String>,
    config_path: &str,
) -> Vec<Diagnostic> {
    let span = SourceSpan::new(config_path, 1, 1);
    let mut warnings = Vec::new();
    for font in required_fonts {
        let trimmed = font.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !font_matches_installed(trimmed, installed_normalized) {
            warnings.push(Diagnostic::warning(
                "W3151",
                &span,
                trimmed,
                format!("本机未检测到字体 `{trimmed}`，在 Word 中打开或导出 PDF 时可能发生字体替换与排版漂移"),
                "请安装该字体，在 `docxwright.toml` / 模板覆盖中改为本机已安装字体，或在无中文字体包的 CI 环境中设置 `build.check_fonts = false`（或传入 `--no-font-check`）。",
            ));
        }
    }
    warnings
}

pub fn font_matches_installed(requested: &str, installed: &BTreeSet<String>) -> bool {
    let key = normalize_font_name(requested);
    if installed.contains(&key) {
        return true;
    }
    for alias in font_aliases(&key) {
        if installed.contains(*alias) {
            return true;
        }
    }
    false
}

pub(crate) fn normalize_font_name(raw: &str) -> String {
    let mut s = raw.trim().to_ascii_lowercase();
    for suffix in [" (truetype)", " (opentype)", " regular"] {
        if let Some(stripped) = s.strip_suffix(suffix) {
            s = stripped.trim().to_string();
        }
    }
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn font_aliases(normalized: &str) -> &'static [&'static str] {
    match normalized {
        "simsun" | "宋体" | "nsimsun" | "新宋体" => &["simsun", "宋体", "nsimsun", "新宋体"],
        "simhei" | "黑体" => &["simhei", "黑体"],
        "kaiti" | "楷体" | "kaiti_gb2312" => &["kaiti", "楷体", "kaiti_gb2312"],
        "fangsong" | "仿宋" | "fangsong_gb2312" => &["fangsong", "仿宋", "fangsong_gb2312"],
        "microsoft yahei" | "微软雅黑" | "microsoft yahei ui" => {
            &["microsoft yahei", "微软雅黑", "microsoft yahei ui"]
        }
        "dengxian" | "等线" => &["dengxian", "等线"],
        "youyuan" | "幼圆" => &["youyuan", "幼圆"],
        "lishu" | "隶书" => &["lishu", "隶书"],
        "cambria math" | "cambria" => &["cambria math", "cambria"],
        _ => &[],
    }
}

/// Parses `reg query ...\\Fonts` stdout into normalized installed font family names.
pub fn parse_reg_query_fonts(stdout: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        let Some(pos) = trimmed.find("REG_SZ") else {
            continue;
        };
        let label = trimmed[..pos].trim();
        if label.is_empty() {
            continue;
        }
        let cleaned = label
            .strip_suffix("(TrueType)")
            .or_else(|| label.strip_suffix("(OpenType)"))
            .unwrap_or(label)
            .trim();
        for part in cleaned.split('&') {
            let norm = normalize_font_name(part);
            if !norm.is_empty() {
                // Also record base family without weight suffix (e.g. "times new roman bold" -> "times new roman").
                for suffix in [" bold italic", " bold", " italic", " light", " semibold"] {
                    if let Some(base) = norm.strip_suffix(suffix) {
                        let base_t = base.trim();
                        if !base_t.is_empty() {
                            out.insert(base_t.to_string());
                        }
                    }
                }
                out.insert(norm);
            }
        }
    }
    out
}

#[cfg(windows)]
pub fn list_installed_fonts() -> Option<BTreeSet<String>> {
    use std::process::Command;

    let mut installed = BTreeSet::new();
    let mut any_ok = false;
    for key in [
        r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Fonts",
        r"HKCU\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Fonts",
    ] {
        if let Ok(output) = Command::new("reg").args(["query", key]).output() {
            if output.status.success() {
                any_ok = true;
                let text = String::from_utf8_lossy(&output.stdout);
                installed.extend(parse_reg_query_fonts(&text));
            }
        }
    }
    any_ok.then_some(installed)
}

#[cfg(not(windows))]
pub fn list_installed_fonts() -> Option<BTreeSet<String>> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_windows_reg_query_and_resolves_cjk_aliases() {
        let sample = r#"
HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Fonts
    SimSun & NSimSun (TrueType)    REG_SZ    simsun.ttc
    SimHei (TrueType)    REG_SZ    simhei.ttf
    Times New Roman Bold (TrueType)    REG_SZ    timesbd.ttf
    Cambria & Cambria Math (TrueType)    REG_SZ    cambria.ttc
    Microsoft YaHei & Microsoft YaHei UI (TrueType)    REG_SZ    msyh.ttc
"#;
        let set = parse_reg_query_fonts(sample);
        assert!(set.contains("simsun"));
        assert!(set.contains("nsimsun"));
        assert!(set.contains("times new roman"));
        assert!(set.contains("cambria math"));

        let diags = check_fonts_against_set(
            &[
                "宋体".to_string(),
                "Times New Roman".to_string(),
                "微软雅黑".to_string(),
                "NoSuchFontXYZ123".to_string(),
            ],
            &set,
            "docxwright.toml",
        );
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].code, "W3151");
        assert!(diags[0].message.contains("NoSuchFontXYZ123"));
    }
}
