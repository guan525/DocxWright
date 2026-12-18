use dw_model::{Diagnostic, SourceSpan};

/// Parsed `{#label key=value ...}` attribute block.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ParsedAttrs {
    pub label: Option<String>,
    pub entries: Vec<(String, String)>,
}

/// Validates an academic anchor label (`sec:intro`, `fig:acc`, `tbl:main`, `eq:loss`).
pub(crate) fn validate_label(
    label: &str,
    span: &SourceSpan,
    snippet: &str,
    error_code: &str,
) -> Result<(), Box<Diagnostic>> {
    if label.is_empty()
        || !label
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '-' | '_'))
    {
        return Err(Box::new(Diagnostic::error(
            error_code,
            span,
            snippet,
            format!("非法的标签语法 `{{#{label}}}`"),
            "标签仅允许 ASCII 字母、数字、冒号 `:`、短横线 `-` 与下划线 `_`，例如 `{#sec:intro}`、`{#fig:acc}`、`{#tbl:main}`、`{#eq:loss}`。",
        )));
    }
    Ok(())
}

/// Parses a `{...}` attribute block strictly (supports `#label`, `key=value`, single/double quotes).
pub(crate) fn parse_attr_block(
    raw: &str,
    span: &SourceSpan,
    snippet: &str,
    syntax_code: &str,
    label_code: &str,
) -> Result<ParsedAttrs, Box<Diagnostic>> {
    let trimmed = raw.trim();
    if !trimmed.starts_with('{') || !trimmed.ends_with('}') {
        return Err(Box::new(Diagnostic::error(
            syntax_code,
            span,
            snippet,
            format!("属性块语法错误 `{trimmed}`"),
            "属性块须使用 `{#label key=value ...}` 格式，例如 `{#tbl:main style=three-line}`。",
        )));
    }

    let inner = &trimmed[1..trimmed.len() - 1];
    let chars: Vec<(usize, char)> = inner.char_indices().collect();
    let mut i = 0usize;
    let mut parsed = ParsedAttrs::default();
    let mut seen_keys: Vec<String> = Vec::new();

    while i < chars.len() {
        while i < chars.len() && chars[i].1.is_whitespace() {
            i += 1;
        }
        if i >= chars.len() {
            break;
        }

        let token_start = chars[i].0;
        let ch = chars[i].1;

        if ch == '#' {
            i += 1;
            let val_start = chars.get(i).map_or(inner.len(), |&(idx, _)| idx);
            while i < chars.len() && !chars[i].1.is_whitespace() {
                i += 1;
            }
            let val_end = chars.get(i).map_or(inner.len(), |&(idx, _)| idx);
            let label = &inner[val_start..val_end];
            if parsed.label.is_some() {
                return Err(Box::new(Diagnostic::error(
                    syntax_code,
                    span,
                    snippet,
                    format!("属性块中存在重复的标签 `#{label}`"),
                    "每个 `{...}` 属性块内最多只能指定一个 `{#label}`。",
                )));
            }
            validate_label(label, span, snippet, label_code)?;
            parsed.label = Some(label.to_string());
            continue;
        }

        while i < chars.len() && chars[i].1 != '=' && !chars[i].1.is_whitespace() {
            i += 1;
        }
        let key_end = chars.get(i).map_or(inner.len(), |&(idx, _)| idx);
        let key = inner[token_start..key_end].trim();

        if i >= chars.len() || chars[i].1 != '=' {
            return Err(Box::new(Diagnostic::error(
                syntax_code,
                span,
                snippet,
                format!("属性 `{key}` 缺少 `=` 值赋值"),
                "请写成 `key=value` 形式，或对标签使用 `{#label}` 前缀。",
            )));
        }
        if key.is_empty() {
            return Err(Box::new(Diagnostic::error(
                syntax_code,
                span,
                snippet,
                "属性键名不能为空",
                "请使用合法的属性名，例如 `width=0.92`、`style=three-line`。",
            )));
        }
        if seen_keys.iter().any(|k| k == key) {
            return Err(Box::new(Diagnostic::error(
                syntax_code,
                span,
                snippet,
                format!("属性块中存在重复的属性 `{key}`"),
                format!("请仅保留一个 `{key}=...` 赋值。"),
            )));
        }

        // Consume `=`.
        i += 1;
        if i >= chars.len() || chars[i].1.is_whitespace() {
            return Err(Box::new(Diagnostic::error(
                syntax_code,
                span,
                snippet,
                format!("属性 `{key}` 缺少值"),
                format!("请在 `{key}=` 后填写合法的值，例如 `{key}=value`。"),
            )));
        }

        let value = if chars[i].1 == '"' || chars[i].1 == '\'' {
            let quote = chars[i].1;
            i += 1;
            let mut val = String::new();
            let mut closed = false;
            while i < chars.len() {
                let c = chars[i].1;
                if c == '\\' && i + 1 < chars.len() {
                    let next = chars[i + 1].1;
                    if next == quote || next == '\\' {
                        val.push(next);
                        i += 2;
                        continue;
                    }
                }
                if c == quote {
                    closed = true;
                    i += 1;
                    break;
                }
                val.push(c);
                i += 1;
            }
            if !closed {
                return Err(Box::new(Diagnostic::error(
                    syntax_code,
                    span,
                    snippet,
                    format!("属性 `{key}` 的引号未闭合"),
                    format!("请在 `{key}` 的值末尾补齐 `{quote}`。"),
                )));
            }
            if i < chars.len() && !chars[i].1.is_whitespace() {
                return Err(Box::new(Diagnostic::error(
                    syntax_code,
                    span,
                    snippet,
                    format!("属性 `{key}` 引号闭合后缺少空格分隔"),
                    "不同属性之间请使用空格分隔，例如 `caption=\"标题\" style=three-line`。",
                )));
            }
            val
        } else {
            let val_start = chars[i].0;
            while i < chars.len() && !chars[i].1.is_whitespace() {
                i += 1;
            }
            let val_end = chars.get(i).map_or(inner.len(), |&(idx, _)| idx);
            inner[val_start..val_end].to_string()
        };

        seen_keys.push(key.to_string());
        parsed.entries.push((key.to_string(), value));
    }

    Ok(parsed)
}

/// Splits a trailing `{...}` attribute block from `input`, ignoring `{` inside quotes,
/// inline code spans, or `$...$` math.
pub(crate) fn split_trailing_attr_block(input: &str) -> Option<(&str, &str)> {
    let trimmed = input.trim_end();
    if !trimmed.ends_with('}') {
        return None;
    }

    let mut in_quote: Option<char> = None;
    let mut in_code: usize = 0;
    let mut in_math = false;
    let mut depth = 0usize;
    let mut top_open_idx: Option<usize> = None;

    let bytes = trimmed.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if in_code > 0 {
            if b == b'`' {
                let mut count = 0;
                while i + count < bytes.len() && bytes[i + count] == b'`' {
                    count += 1;
                }
                if count == in_code {
                    in_code = 0;
                }
                i += count;
                continue;
            }
            i += 1;
            continue;
        }
        if let Some(q) = in_quote {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == q as u8 {
                in_quote = None;
            }
            i += 1;
            continue;
        }
        if b == b'\\' && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        if b == b'`' {
            let mut count = 0;
            while i + count < bytes.len() && bytes[i + count] == b'`' {
                count += 1;
            }
            in_code = count;
            i += count;
            continue;
        }
        if b == b'$' {
            in_math = !in_math;
            i += 1;
            continue;
        }
        if in_math {
            i += 1;
            continue;
        }
        if depth > 0 && (b == b'"' || b == b'\'') {
            in_quote = Some(b as char);
            i += 1;
            continue;
        }
        if b == b'{' {
            if depth == 0 {
                top_open_idx = Some(i);
            }
            depth += 1;
        } else if b == b'}' && depth > 0 {
            depth -= 1;
            if depth == 0 && i + 1 == bytes.len() {
                let open = top_open_idx?;
                return Some((trimmed[..open].trim_end(), &trimmed[open..]));
            }
        }
        i += 1;
    }

    None
}

/// Parses a boolean attribute value strictly (`true` or `false`).
pub(crate) fn parse_bool_attr(
    key: &str,
    val: &str,
    span: &SourceSpan,
    snippet: &str,
    error_code: &str,
) -> Result<bool, Box<Diagnostic>> {
    match val {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(Box::new(Diagnostic::error(
            error_code,
            span,
            snippet,
            format!("非法的布尔属性 `{key}={val}`"),
            format!("请仅使用 `{key}=true` 或 `{key}=false`。"),
        ))),
    }
}
