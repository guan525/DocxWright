# DocxWright（文匠）5 分钟快速上手

本文档帮助研究生与 AI Agent 用户从零跑通 DocxWright：获取单文件 `docxwright.exe`、体检本机环境、编译中文学位论文示例，并在主流 AI 编辑器中一键接入 `docxwright mcp`。

---

## 1. 获取 `docxwright.exe`

### 方式 A：下载 Windows Release 单文件（推荐）
前往 GitHub Releases 下载 `docxwright-x86_64-pc-windows-msvc.zip`，解压后将 `docxwright.exe` 放入任意目录（如 `D:\Tools\DocxWright\`）并加入系统 `PATH`。

> 下载后可核对包内 `SHA256SUMS.txt`：
> ```powershell
> Get-FileHash .\docxwright-x86_64-pc-windows-msvc.zip -Algorithm SHA256
> ```

### 方式 B：从源码构建
需已安装 Rust 工具链（`stable`）：
```powershell
git clone https://github.com/guan525/DocxWright.git
cd DocxWright
cargo build --release --locked -p dw-cli
# 产物位于 target\release\docxwright.exe
```

---

## 2. 一键环境自检（`doctor`）

首次使用前运行：
```powershell
docxwright doctor
```
也可输出结构化 JSON（供 AI Agent 调用）：
```powershell
docxwright doctor --format json
```
自检项目包括：操作系统与架构、Microsoft Word COM 可用性与版本（只读安全检测，不会残留后台 `WINWORD`）、WinRT `Windows.Data.Pdf` 原生渲染引擎、以及常用学术字体（`SimSun` / `SimHei` / `KaiTi` / `FangSong` / `Times New Roman` / `Cambria Math` / `Consolas`）。即使本机未安装 Microsoft Word，离线 `check` / `build` / `diff` / `sync` 仍可正常工作。

---

## 3. 5 分钟跑通中文学位论文示例

仓库自带极简纯文本示例 [`examples/zh-thesis/`](../examples/zh-thesis/)（含中英文摘要、目录、三线表、CSV 直连列对齐表、原生 OMML 公式、脚注、交叉引用、GB/T 7714 双语文献与盲审脱敏致谢）：

```powershell
# 建议先复制一份到自己的工作目录，保持仓库干净
Copy-Item -Recurse examples\zh-thesis D:\MyPaperDemo
cd D:\MyPaperDemo

# 1. 严格静态体检（语法、交叉引用、CSV 列数/对齐、字体缺失提醒）
docxwright check --strict

# 2. 查看文档大纲与隐形锚点
docxwright outline

# 3. 预览格式覆盖影响范围（防误伤）
docxwright style set --target heading.level2 --prop size --value 14pt --dry-run

# 4. 编译生成原生 .docx 并调用本机 Word 刷新目录/域/交叉引用
docxwright build --refresh-fields

# 5. 一键生成盲审匿名版（隐藏致谢并脱敏元数据）
docxwright build --blind --output output\thesis-blind.docx

# 6. 增量导出逐页 PDF/PNG（供肉眼或多模态 AI 检查排版）
docxwright inspect --render-pages
```

想体验英文顶刊模板切换？复制 [`examples/en-journal/`](../examples/en-journal/) 并按其 `README.md` 切换合成 `ieee-tpami`（双栏 Letter）与 `elsevier-nn`（单栏 A4 连续行号）预设。

---

## 4. 在 AI Agent 中接入 `docxwright mcp` 与 Skill

`docxwright mcp --dir <你的论文目录>` 启动纯 Rust stdio JSON-RPC 2.0 MCP Server，暴露 13 个高内聚省上下文工具（`dw_doctor`、`dw_outline`、`dw_read_section`、`dw_edit_section`、`dw_style_preview`、`dw_style_set`、`dw_check`、`dw_build`、`dw_template_learn`、`dw_template_list`、`dw_diff_track_changes`、`dw_sync`、`dw_inspect_pages`）。

请将下面路径替换为你本机的 `docxwright.exe` 与论文目录绝对路径（JSON 中反斜杠需双写 `\\`）。

### Antigravity（`mcp_config.json`）
```json
{
  "mcpServers": {
    "docxwright": {
      "command": "D:\\Tools\\DocxWright\\docxwright.exe",
      "args": ["mcp", "--dir", "D:\\MyPaperDemo"]
    }
  }
}
```

### Claude Code（命令行添加）
```powershell
claude mcp add docxwright -- "D:\Tools\DocxWright\docxwright.exe" mcp --dir "D:\MyPaperDemo"
```
或在项目根目录 `.mcp.json` 中写入与上方相同的 `mcpServers` JSON。

### Cursor（`.cursor/mcp.json`）
```json
{
  "mcpServers": {
    "docxwright": {
      "command": "D:\\Tools\\DocxWright\\docxwright.exe",
      "args": ["mcp", "--dir", "D:\\MyPaperDemo"]
    }
  }
}
```

### 安装随仓 Agent Skill
将仓库中的 [`skills/docxwright/SKILL.md`](../skills/docxwright/SKILL.md) 复制到你的 Agent 技能目录：
- **Antigravity**：`%USERPROFILE%\.gemini\antigravity\skills\docxwright\SKILL.md`（或工作区 `.agents\skills\docxwright\SKILL.md`）
- **Claude Code**：`%USERPROFILE%\.claude\skills\docxwright\SKILL.md`
- **Cursor**：可将内容并入项目 `.cursor\rules\docxwright.mdc`

接入后即可直接对 AI 说：
> “先用 `dw_doctor` 和 `dw_check` 检查我的论文项目，把 `data/ablation.csv` 作为 `align=l,c,c,r` 的三线表接入实验章节，编译并刷新 Word 域，然后导出页面截图帮我检查有没有爆页或排版错位。”

---

## 5. 导师返稿与修订对比小贴士

- **红线修订稿（Track Changes Diff）**：`docxwright diff --track-changes -o output\diff_review.docx`（支持表格单元格级改动标红）。
- **导师在 Word 里加批注/修改后回流**：
  1. 先只读预览：`docxwright sync --input mentor.docx`
  2. 确认**零三方冲突**后再安全写回：`docxwright sync --input mentor.docx --apply`
  3. 如检测到双方改了同一段，工具会显式报错并保持源文件一字不动，绝不静默覆盖。
