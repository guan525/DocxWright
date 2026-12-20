use dw_mcp::run_stdio_with_rw;
use serde_json::{json, Value};
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

fn temp_dir(prefix: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "dw_mcp_e2e_{prefix}_{}_{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(dir.join("manuscript")).unwrap();
    fs::create_dir_all(dir.join("data")).unwrap();
    dir
}

fn send_lines(dir: &Path, requests: &[Value]) -> Vec<Value> {
    let mut input = String::new();
    for req in requests {
        input.push_str(&serde_json::to_string(req).unwrap());
        input.push('\n');
    }
    let mut output = Vec::new();
    run_stdio_with_rw(dir, Cursor::new(input.as_bytes()), &mut output).expect("stdio loop ok");
    let text = String::from_utf8(output).expect("utf8 output");
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str::<Value>(l).expect("valid json line"))
        .collect()
}

fn setup_sample_project(dir: &Path) {
    fs::write(
        dir.join("docxwright.toml"),
        r#"[project]
title = "MCP E2E Paper"
language = "zh-CN"
manuscript_dir = "manuscript"

[build]
output = "output/current.docx"
check_fonts = false
"#,
    )
    .unwrap();
    fs::write(
        dir.join("data/ablation.csv"),
        "\u{FEFF}方法,Top-1\r\nBaseline,76.2\r\n**Ours**,**79.4**\r\n",
    )
    .unwrap();
    fs::write(
        dir.join("manuscript/01.md"),
        r#"# 引言 {#sec:intro}

这是引言正文，结果见 @tbl:abl。

::: table {#tbl:abl caption="消融实验结果" style=three-line csv="data/ablation.csv"}
:::

## 实验设置 {#sec:setup}

这是实验设置段落。
"#,
    )
    .unwrap();
}

#[test]
fn stdio_jsonrpc_covers_all_12_tools_and_error_paths() {
    let dir = temp_dir("all");
    setup_sample_project(&dir);

    let responses = send_lines(
        &dir,
        &[
            // 1. initialize + notification (no response) + ping
            json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2024-11-05" } }),
            json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
            json!({ "jsonrpc": "2.0", "id": 2, "method": "ping" }),
            // 2. tools/list must advertise all 12 tools
            json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/list" }),
            // 3. dw_outline
            json!({ "jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": { "name": "dw_outline", "arguments": {} } }),
            // 4. dw_read_section
            json!({ "jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": { "name": "dw_read_section", "arguments": { "target": "#sec:setup" } } }),
            // 5. dw_edit_section
            json!({ "jsonrpc": "2.0", "id": 6, "method": "tools/call", "params": { "name": "dw_edit_section", "arguments": { "target": "#sec:setup", "new_content": "## 实验设置 {#sec:setup}\n\n已更新实验设置段落。" } } }),
            // 6. dw_style_preview ambiguity guard must reject "小标题"
            json!({ "jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": { "name": "dw_style_preview", "arguments": { "target": "小标题", "prop": "size", "value": "12pt" } } }),
            // 7. dw_style_set valid target
            json!({ "jsonrpc": "2.0", "id": 8, "method": "tools/call", "params": { "name": "dw_style_set", "arguments": { "target": "heading.level2", "prop": "size", "value": "14pt" } } }),
            // 8. dw_check (CSV table loaded cleanly)
            json!({ "jsonrpc": "2.0", "id": 9, "method": "tools/call", "params": { "name": "dw_check", "arguments": { "strict": true } } }),
            // 9. dw_build
            json!({ "jsonrpc": "2.0", "id": 10, "method": "tools/call", "params": { "name": "dw_build", "arguments": {} } }),
            // 10. dw_template_list
            json!({ "jsonrpc": "2.0", "id": 11, "method": "tools/call", "params": { "name": "dw_template_list", "arguments": {} } }),
            // 11. dw_template_learn using freshly built .docx
            json!({ "jsonrpc": "2.0", "id": 12, "method": "tools/call", "params": { "name": "dw_template_learn", "arguments": { "input": dir.join("output/current.docx").display().to_string(), "slug": "learned-sample", "extract_shell": true } } }),
            // 12. error paths: unknown method, unknown tool, missing required arg
            json!({ "jsonrpc": "2.0", "id": 13, "method": "nope/method" }),
            json!({ "jsonrpc": "2.0", "id": 14, "method": "tools/call", "params": { "name": "dw_nonexistent", "arguments": {} } }),
            json!({ "jsonrpc": "2.0", "id": 15, "method": "tools/call", "params": { "name": "dw_read_section", "arguments": {} } }),
            // 13. dw_doctor (skip Word COM in CI/unit tests)
            json!({ "jsonrpc": "2.0", "id": 16, "method": "tools/call", "params": { "name": "dw_doctor", "arguments": { "skip_word_com": true } } }),
        ],
    );

    // Notification produced no response => 16 responses total.
    assert_eq!(responses.len(), 16);
    assert_eq!(
        responses[0]["result"]["serverInfo"]["name"],
        "docxwright-mcp"
    );
    assert_eq!(responses[1]["result"], json!({}));

    let tool_names: Vec<&str> = responses[2]["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    for expected in [
        "dw_outline",
        "dw_read_section",
        "dw_edit_section",
        "dw_style_preview",
        "dw_style_set",
        "dw_check",
        "dw_build",
        "dw_template_learn",
        "dw_template_list",
        "dw_diff_track_changes",
        "dw_sync",
        "dw_inspect_pages",
        "dw_doctor",
    ] {
        assert!(tool_names.contains(&expected), "missing tool {expected}");
    }

    assert_eq!(responses[3]["result"]["isError"], false);
    assert!(
        responses[4]["result"]["structuredContent"]["section"]["content"]
            .as_str()
            .unwrap()
            .contains("这是实验设置段落。")
    );
    assert_eq!(responses[5]["result"]["isError"], false);
    assert!(fs::read_to_string(dir.join("manuscript/01.md"))
        .unwrap()
        .contains("已更新实验设置段落。"));
    // Ambiguity guard
    assert_eq!(responses[6]["result"]["isError"], true);
    assert_eq!(
        responses[6]["result"]["structuredContent"]["status"],
        "ambiguous"
    );
    // Style set persisted
    assert_eq!(responses[7]["result"]["isError"], false);
    assert!(fs::read_to_string(dir.join("docxwright.toml"))
        .unwrap()
        .contains("heading.level2.size"));
    // Check & build succeeded
    assert_eq!(responses[8]["result"]["isError"], false);
    assert_eq!(responses[9]["result"]["isError"], false);
    assert!(dir.join("output/current.docx").is_file());
    // Template list & learn succeeded
    assert_eq!(responses[10]["result"]["isError"], false);
    assert_eq!(responses[11]["result"]["isError"], false);
    assert!(dir.join("templates/learned-sample/template.toml").is_file());
    assert!(dir.join("templates/learned-sample/shell.docx").is_file());

    // Protocol error codes
    assert_eq!(responses[12]["error"]["code"], -32601);
    assert_eq!(responses[13]["error"]["code"], -32601);
    assert_eq!(responses[14]["error"]["code"], -32602);
    assert_eq!(responses[15]["result"]["isError"], false);
    assert_eq!(
        responses[15]["result"]["structuredContent"]["word_com"]["status"],
        "skipped"
    );

    // Malformed JSON line => -32700
    let mut bad_out = Vec::new();
    run_stdio_with_rw(&dir, Cursor::new(b"{not valid json\n"), &mut bad_out).unwrap();
    let bad_resp: Value = serde_json::from_slice(&bad_out).unwrap();
    assert_eq!(bad_resp["error"]["code"], -32700);

    // Edit CSV value, then run dw_diff_track_changes verifying cell-level revision count > 0
    fs::write(
        dir.join("data/ablation.csv"),
        "\u{FEFF}方法,Top-1\r\nBaseline,76.2\r\n**Ours**,**81.2**\r\n",
    )
    .unwrap();
    let diff_res = send_lines(
        &dir,
        &[
            json!({ "jsonrpc": "2.0", "id": 20, "method": "tools/call", "params": { "name": "dw_diff_track_changes", "arguments": {} } }),
        ],
    );
    assert_eq!(diff_res[0]["result"]["isError"], false);
    assert!(
        diff_res[0]["result"]["structuredContent"]["modified_blocks"]
            .as_u64()
            .unwrap()
            >= 1
    );
    assert!(
        diff_res[0]["result"]["structuredContent"]["total_revisions"]
            .as_u64()
            .unwrap()
            >= 2
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn dw_sync_preview_and_apply_blocks_conflicts() {
    let dir = temp_dir("sync");
    fs::write(
        dir.join("docxwright.toml"),
        "[project]\ntitle = \"Sync\"\nlanguage = \"zh-CN\"\nmanuscript_dir = \"manuscript\"\n\n[build]\noutput = \"output/current.docx\"\n",
    )
    .unwrap();
    let orig_md = "# 引言 {#sec:intro}\n\n原始实验段落用于测试。\n";
    fs::write(dir.join("manuscript/01.md"), orig_md).unwrap();

    // Build baseline docx
    let built = send_lines(
        &dir,
        &[
            json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": "dw_build", "arguments": {} } }),
        ],
    );
    assert_eq!(built[0]["result"]["isError"], false);

    // Mutate compiled .docx text in memory to simulate a Word edit
    let docx_bytes = fs::read(dir.join("output/current.docx")).unwrap();
    let edited_docx_path = dir.join("mentor.docx");
    rewrite_zip_document_text(
        &docx_bytes,
        &edited_docx_path,
        "原始实验段落用于测试。",
        "导师修改后的实验段落。",
    );

    // 1. Word-only edit + apply=true succeeds atomically
    let sync_ok = send_lines(
        &dir,
        &[
            json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": { "name": "dw_sync", "arguments": { "input": edited_docx_path.display().to_string(), "apply": true } } }),
        ],
    );
    assert_eq!(sync_ok[0]["result"]["isError"], false, "resp={sync_ok:?}");
    assert_eq!(
        sync_ok[0]["result"]["structuredContent"]["apply_outcome"]["status"],
        "applied"
    );
    assert!(fs::read_to_string(dir.join("manuscript/01.md"))
        .unwrap()
        .contains("导师修改后的实验段落。"));

    // 2. Now modify source independently so BOTH Source & Word diverge => conflict hard-blocks!
    let conflicting_md = "# 引言 {#sec:intro}\n\n作者本地又重写了另一版内容。\n";
    fs::write(dir.join("manuscript/01.md"), conflicting_md).unwrap();
    let sync_block = send_lines(
        &dir,
        &[
            json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": { "name": "dw_sync", "arguments": { "input": edited_docx_path.display().to_string(), "apply": true } } }),
        ],
    );
    assert_eq!(sync_block[0]["result"]["isError"], true);
    assert_eq!(
        sync_block[0]["result"]["structuredContent"]["apply_outcome"]["status"],
        "blocked_by_conflicts"
    );
    // Source file MUST remain completely untouched.
    assert_eq!(
        fs::read_to_string(dir.join("manuscript/01.md")).unwrap(),
        conflicting_md
    );

    let _ = fs::remove_dir_all(&dir);
}

fn rewrite_zip_document_text(input: &[u8], out_path: &Path, from: &str, to: &str) {
    use std::io::{Read, Write};
    let mut reader = zip::ZipArchive::new(Cursor::new(input)).unwrap();
    let mut out_buf = Cursor::new(Vec::new());
    {
        let mut writer = zip::ZipWriter::new(&mut out_buf);
        for i in 0..reader.len() {
            let mut file = reader.by_index(i).unwrap();
            let name = file.name().to_string();
            let mut data = Vec::new();
            file.read_to_end(&mut data).unwrap();
            if name == "word/document.xml" {
                let s = String::from_utf8(data).unwrap().replace(from, to);
                data = s.into_bytes();
            }
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            writer.start_file(name, opts).unwrap();
            writer.write_all(&data).unwrap();
        }
        writer.finish().unwrap();
    }
    fs::write(out_path, out_buf.into_inner()).unwrap();
}
