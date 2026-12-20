//! Pure-Rust stdio JSON-RPC 2.0 MCP Server for DocxWright (Phase 5).
//!
//! Exposes 13 high-cohesion, context-saving semantic tools (`dw_outline`, `dw_read_section`,
//! `dw_edit_section`, `dw_style_preview`, `dw_style_set`, `dw_check`, `dw_build`,
//! `dw_template_learn`, `dw_template_list`, `dw_diff_track_changes`, `dw_sync`, `dw_inspect_pages`, `dw_doctor`).

pub mod protocol;
pub mod section_io;
pub mod tools;

pub use protocol::{handle_json_rpc_line, run_stdio_server, run_stdio_with_rw, McpServer};
pub use tools::{call_tool, tool_definitions, ToolExecution};

use thiserror::Error;

/// Transport/protocol errors surfaced by `dw-mcp`.
#[derive(Debug, Error)]
pub enum McpError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),
}
