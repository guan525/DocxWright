<div align="center">

# DocxWright · 文匠

### The Playwright for Word Documents

**专为 AI Agent 打造的 Rust 原生 Word（`.docx`）排版、模板学习与双向协同引擎**

[![Release](https://img.shields.io/github/v/release/guan525/DocxWright?style=flat-square&color=2ea44f&label=Release)](https://github.com/guan525/DocxWright/releases/latest)
[![CI](https://img.shields.io/github/actions/workflow/status/guan525/DocxWright/ci.yml?style=flat-square&label=CI)](https://github.com/guan525/DocxWright/actions/workflows/ci.yml)
[![Rust](https://img.shields.io/badge/Rust-Single%20Binary-orange?style=flat-square&logo=rust)](Cargo.toml)
[![MCP](https://img.shields.io/badge/MCP-13%20Tools%20Ready-6f42c1?style=flat-square)](#-ai-agent-接入mcp--skill)
[![Platform](https://img.shields.io/badge/Platform-Windows%20%2B%20Word-0078D4?style=flat-square)](#环境与隐私)
[![License](https://img.shields.io/github/license/guan525/DocxWright?style=flat-square&color=blue)](LICENSE)

[**简体中文**](README.md) · [**English**](README.en.md)

[快速开始](#-30-秒快速上手) · [为什么选它](#-为什么是-docxwright) · [语法一览](#-15-行看懂它有多干净) · [MCP 接入](#-ai-agent-接入mcp--skill) · [架构原理](#-工作原理) · [文档导航](#-文档与示例)

</div>

---

> **告别让 AI 硬啃脆弱冗长的 OOXML。**
> 用 **DocxWright**，你和 AI Agent 在干净清爽的增强版 Markdown 上高效写作与精准手术；Rust 引擎毫秒级编译出 **100% 原生标准 `.docx`**（可编辑 OMML 公式、自动目录、三线表、双语国标参考文献、交叉引用），用 Microsoft Word 打开即可直接提交——同时支持**导师 Word/WPS 批注双向回流**、**表格单元格级红线修订对比**、**一键盲审脱敏**与**逐页增量视觉质检**。

> [!TIP]
> **100% 本地离线运行，零遥测、零云端上传。** 你的未发表论文、实验数据与涉密课题全程留在自己电脑里。

---

## ✨ 核心亮点

- 🎯 **语义寻址 + 干跑防改错**：每个标题、正文、摘要、公式、图/表题注都自带明确语义角色；输入模糊指令（如“改一下小标题”）自动拦截并列出候选层级，支持 `--dry-run` 预览影响范围。
- 🧩 **模板是“学出来的”，不是“写死的”**：用 Rust 解剖官方 `.docx` 模板提取精确样式与封面外壳（`shell.docx`），结合 AI 理解投稿规范保存为可复用的模板记忆包；同一篇论文几毫秒在 **IEEE 双栏** 与 **Elsevier 单栏连续行号** 间无痛切换，也支持不套模板直接微调任意规则。
- 📊 **原生学术硬能力一次配齐**：LaTeX → Word 原生可编辑 **OMML 公式**（绝不截图糊弄）、**CSV 直连列对齐三线表**（`align=l,c,c,r`，告别手工抄数）、复杂跨行跨列合并表、原生脚注（支持每页重编）、自动目录 `TOC` 与精炼交叉引用（`表 1` / `图 1` / `(1)`）、**GB/T 7714 中英双语自动区分 `等.` / `et al.`** 与 IEEE `[1], [5]`。
- 🔄 **导师批注回流 + 三方冲突守护**：编译时埋入隐形 `w14:paraId` 锚点 + 文本指纹模糊兜底（兼容 WPS 重存），提取导师批注生成待办与 **Response Letter 草稿**；`sync --apply` 仅写回无冲突改动，保护公式/引用域不被误覆盖，同段冲突显式报错绝不静默覆盖。
- 🖍️ **按需红线修订（Track Changes Diff）**：历史版本仅存轻量纯文本（图片单份存放，绝不囤积一堆几十 MB 的 `.docx`），需要交返修稿时一键生成带 Word 原生 `<w:ins>`/`<w:del>` 标记的对比稿（含表格单元格级数值修改）。
- 🕶️ **毕业论文盲审一键脱敏（`--blind`）**：自动隐藏作者/致谢/基金槽位、剥离文档作者元数据，并扫描正文与嵌套文本框中的敏感词残留。
- 👁️ **零外部依赖的增量视觉质检**：通过本机 Microsoft Word COM 刷新全部域与页码、导出 PDF，再调用 Windows 系统自带 **WinRT `Windows.Data.Pdf`** 仅重渲染变动页区间及邻页为高清 PNG，喂给多模态 AI 自动查爆页与断行。
- 🤖 **原生 13 工具纯 Rust MCP Server**：开箱直连 Antigravity / Claude Code / Cursor，支持按章节局部读写，再长的博士论文也不撑爆上下文。

---

## ⚖️ 为什么是 DocxWright？

| 维度 | 直接让 AI 改 `.docx` (`python-docx`) | Pandoc | LaTeX / Typst | **DocxWright（文匠）** |
| :--- | :---: | :---: | :---: | :---: |
| **最终产物 100% 原生 `.docx`** | ⚠️ 极易改坏样式/XML | ⚠️ 复杂学术排版拧巴 | ❌ 原生面向 PDF，转 Word 残缺 | ✅ **OOXML 原生一等公民** |
| **AI 精准局部修改 / 防误伤** | ❌ 碎裂 XML，常改错地方 | ⚠️ 缺乏语义寻址 | ⚠️ 宏复杂度高 | ✅ **语义角色 + 干跑预览 + MCP** |
| **同一底稿切换多期刊/毕业模板** | ❌ 基本重排 | ⚠️ 需写复杂 Lua Filter | ✅ 极强（限 PDF） | ✅ **可学习模板包 + 外壳复用** |
| **导师 Word 批注回流 & 防覆盖** | ❌ 易覆盖导师改动 | ❌ 单向导出 | ❌ 无法回流 Word | ✅ **隐形锚点 + 三方冲突检测** |
| **红线修订对比稿（含表格改数）** | ❌ 难以稳定生成 | ❌ 不支持 | ❌ 不支持 | ✅ **按需 `<w:ins>`/`<w:del>`** |
| **毕业论文一键盲审脱敏** | ❌ 手工逐项排查 | ❌ 手动维护双份 | ⚠️ 需改宏条件 | ✅ **`--blind` 隐藏槽位 + 扫元数据** |
| **多模态 AI 逐页视觉质检** | ❌ 盲写盲改 | ❌ 无内置闭环 | ⚠️ 需配外部渲染 | ✅ **Word COM + WinRT 增量 PNG** |

---

## 📝 15 行看懂它有多干净

你和 AI 只需要维护这样一份极简底稿（[`examples/zh-thesis/manuscript/01-main.md`](examples/zh-thesis/manuscript/01-main.md)）：

```markdown
::: abstract {lang=zh}
本文以纯文本增强型 Markdown 作为单一真相源，编译输出原生 Microsoft Word 文档。
:::

::: toc {depth=3}
:::

# 方法与实验 {#sec:method}

核心对比见 @tbl:ablation，优化目标见式 @eq:loss，相关研究见文献 [@he2016deep; @zhang2025doc][^fn1]。

$$
\mathcal{L}(\theta) = \frac{1}{N} \sum_{i=1}^{N} (y_i - f_\theta(x_i))^2
$$ {#eq:loss}

::: table {#tbl:ablation caption="消融实验结果（%）" style=three-line csv="data/ablation.csv" align=l,c,c,r}
:::

::: references
:::

::: acknowledgments {blind-hide=true}
感谢导师与课题组支持。（执行 `--blind` 盲审构建时自动隐藏并清理元数据）
:::
```

**编译后在 Microsoft Word 中直接获得**：中英分离字体（宋体 + Times New Roman） · 自动更新页码的原生目录 · 居中且右对齐 `(1)` 的可编辑 OMML 公式 · 外部 CSV 直连且按列对齐的学术三线表 · 自动区分 `等.` / `et al.` 的双语参考文献 · 页底原生脚注 · 可一键脱敏的盲审稿。

---

## 🚀 30 秒快速上手

### 1. 安装单文件 `docxwright.exe`（Windows，零外部依赖）

- **方式 A（推荐，直接下载）**：前往 [**GitHub Releases**](https://github.com/guan525/DocxWright/releases/latest) 下载 `docxwright-x86_64-pc-windows-msvc.zip`（约 5 MB），解压并将 `docxwright.exe` 加入 `PATH`。
- **方式 B（从源码编译）**：
  ```powershell
  git clone https://github.com/guan525/DocxWright.git
  cd DocxWright
  cargo build --release --locked -p dw-cli
  # 单文件产物位于 target\release\docxwright.exe
  ```

### 2. 体检本机环境 & 跑通中文论文示例

```powershell
# 一键检测 Word COM、WinRT PDF 渲染与常用学术字体（只读安全检测）
docxwright doctor

# 复制自带中文学位论文示例并编译
Copy-Item -Recurse examples\zh-thesis D:\MyThesisDemo
cd D:\MyThesisDemo

docxwright check --strict                                      # 严格静态体检
docxwright build --refresh-fields                              # 编译原生 .docx 并自动刷新目录/域
docxwright build --blind --output output\thesis-blind.docx     # 一键生成匿名盲审稿
docxwright inspect --render-pages                              # 增量导出 PDF/PNG 供视觉检查
```

> 完整上手教程（含英文双顶刊 IEEE TPAMI ↔ Elsevier *Neural Networks* 模板切换演示）见 [**`docs/QUICKSTART.md`**](docs/QUICKSTART.md)。

---

## 🤖 AI Agent 接入（MCP + Skill）

DocxWright 内置纯 Rust **stdio JSON-RPC 2.0 MCP Server**（`docxwright mcp`），并随仓附带最佳实践技能文件 [`skills/docxwright/SKILL.md`](skills/docxwright/SKILL.md)。

### 1. 配置 MCP Server

将路径替换为你的 `docxwright.exe` 绝对路径（省略 `--dir` 时，每次工具调用可自动按当前工作区或传参指定论文目录）：

- **Antigravity**（`~/.gemini/config/mcp_config.json`） / **Cursor**（`.cursor/mcp.json`）：
  ```json
  {
    "mcpServers": {
      "docxwright": {
        "command": "D:\\Tools\\DocxWright\\docxwright.exe",
        "args": ["mcp"]
      }
    }
  }
  ```
- **Claude Code**：
  ```powershell
  claude mcp add docxwright -- "D:\Tools\DocxWright\docxwright.exe" mcp
  ```

### 2. 安装随仓 Skill（推荐）

将 [`skills/docxwright/SKILL.md`](skills/docxwright/SKILL.md) 复制到你的 Agent 技能目录（如 Antigravity 的 `~/.agents/skills/docxwright/SKILL.md` 或 Claude Code 的 `~/.claude/skills/docxwright/SKILL.md`）。

接入后，直接用自然语言指挥你的 AI：
> “用 DocxWright 检查我的论文，把所有三级标题改成黑体小四前先预览影响范围，把 `data/ablation.csv` 作为 `align=l,c,c,r` 的三线表插进实验章节，编译刷新目录后看图检查有没有爆页。”

<details>
<summary><b>展开查看全部 13 个原生 MCP 工具一览</b></summary>

| MCP 工具 | 用途 |
| :--- | :--- |
| `dw_doctor` | 只读体检本机 OS、Word COM、WinRT PDF 与学术字体 |
| `dw_outline` | 读取文档大纲与语义锚点（省上下文） |
| `dw_read_section` | 按章节/标签/节点 ID 局部读取源码 |
| `dw_edit_section` | 按章节局部安全改写底稿 |
| `dw_style_preview` | 干跑预览样式改动影响范围（内置模糊目标拦截） |
| `dw_style_set` | 持久化更新明确的语义样式规则 |
| `dw_check` | 严格静态体检（语法、引用、图片 DPI、字体、槽位） |
| `dw_build` | 编译原生 `.docx`（支持 `blind`、`refresh_fields`、临时覆盖） |
| `dw_template_learn` | 从参考 `.docx` 解剖提取样式与外壳生成模板包 |
| `dw_template_list` | 列出项目可用模板记忆包 |
| `dw_diff_track_changes` | 按需生成含表格单元格级改动的原生红线修订 `.docx` |
| `dw_sync` | 提取 Word/WPS 改动与批注、生成 Response Letter（无冲突可 `apply: true`） |
| `dw_inspect_pages` | 触发 Word COM + WinRT 逐页增量 PNG 渲染供多模态看图质检 |

</details>

<details>
<summary><b>展开查看常用 CLI 命令速查</b></summary>

```powershell
docxwright doctor                                                          # 环境自检
docxwright init my-paper                                                   # 初始化项目
docxwright outline --dir my-paper                                          # 查看语义大纲
docxwright template learn --input ref.docx --slug my-univ --extract-shell  # 学习参考模板
docxwright template preset --name ieee-tpami --slug tpami --output-dir my-paper\templates
docxwright check --dir my-paper --strict                                   # 严格体检（CI 可加 --no-font-check）
docxwright style set --target heading.level3 --prop font.east_asia --value SimHei --dry-run --dir my-paper
docxwright build --dir my-paper --refresh-fields                           # 编译并刷新 Word 域
docxwright build --dir my-paper --blind -o output\blind.docx               # 匿名盲审构建
docxwright diff --track-changes --dir my-paper -o output\diff_review.docx  # 生成红线修订对比稿
docxwright sync --input mentor.docx --dir my-paper                         # 预览导师改动与批注
docxwright sync --input mentor.docx --dir my-paper --apply                 # 零冲突时安全写回
docxwright inspect --dir my-paper --render-pages                           # 增量视觉质检（全量加 --all-pages）
docxwright mcp                                                             # 启动 stdio MCP Server
```

</details>

---

## 🏗️ 工作原理

```mermaid
flowchart LR
    subgraph SSOT["单一真相源 (纯文本 · Git 友好)"]
        MD["增强版 Markdown 底稿 (manuscript/*.md)"]
        TPL["可学习模板记忆包 (template.toml + shell.docx)"]
        DATA["素材单份存放 (assets/ · .bib · .csv)"]
    end

    subgraph ENGINE["DocxWright Rust 核心引擎 (100% 本地离线)"]
        SRC["dw-source / dw-model: 语义解析与严格报错"]
        OOXML["dw-ooxml / dw-template: 原生 OOXML · OMML · 盲审 · Diff"]
        SYNC["dw-sync: 锚点/指纹对齐与三方冲突守护"]
        WIN["dw-winword: 文件锁探测 · Word COM · WinRT PNG"]
    end

    AGENT["AI Agent (CLI / 13 工具 MCP)"] <-->|"局部读写 · 干跑预览 · 看图质检"| ENGINE
    SSOT --> SRC --> OOXML --> WIN
    WIN -->|"刷新目录/域 + 增量 PNG"| DOCX["100% 原生 .docx (Microsoft Word 打开提交)"]
    DOCX -->|"人工微调 / 导师批注 (Word & WPS)"| SYNC
    SYNC -->|"零冲突安全写回 + Response Letter"| SSOT
```

### 双顶刊压力测试试金石

为杜绝“硬编码单一格式”，引擎在研发全过程以两套差异极大的计算机/机器学习顶刊规范作为交叉校验标准（均已通过合成等价样本 + 本机 Word 16 实测）：

- **IEEE TPAMI 风格**：双栏紧凑 Letter 版心、小体大写居中标题、独立方括号引用 `[1], [5]`、图下表上题注、作者简介槽位（参见官方 [IEEE Article Templates](https://journals.ieeeauthorcenter.ieee.org/create-your-ieee-article/use-authoring-tools-and-ieee-article-templates/ieee-article-templates/)）
- **Elsevier *Neural Networks* 风格**：单栏宽松 A4 审稿排版、左栏连续行号、强制 `Highlights` 核心要点与 `CRediT` 作者贡献槽位、压缩编号引用

---

## 📚 文档与示例

| 资源 | 说明 |
| :--- | :--- |
| 🚀 [`docs/QUICKSTART.md`](docs/QUICKSTART.md) | 5 分钟上手指南、Release 校验与 Antigravity / Claude Code / Cursor 接入 |
| 🧪 [`examples/zh-thesis/`](examples/zh-thesis/) | 零二进制中文硕博学位论文可运行示例（目录/三线表/CSV 对齐/公式/脚注/国标文献/盲审） |
| 🧪 [`examples/en-journal/`](examples/en-journal/) | 零二进制英文期刊可运行示例（同一底稿切换 IEEE TPAMI 与 Elsevier *Neural Networks*） |
| 📐 [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) | 8 个 Rust Crate 模块划分、模板学习引擎、锚点与安全边界设计 |
| 🧠 [`docs/ADR-BEST-PRACTICES.md`](docs/ADR-BEST-PRACTICES.md) | 9 项架构与最佳实践决策（CSL/OMML 选型、增量质检、Zotero/EndNote 域防误伤等） |
| 📝 [`docs/SPEC_SOURCE_SYNTAX.md`](docs/SPEC_SOURCE_SYNTAX.md) | 增强版 Markdown 源语法、`::: table` 合并单元格与 `template.toml` 规范 |
| 🎓 [`docs/PRODUCT_SCENARIOS.md`](docs/PRODUCT_SCENARIOS.md) | 跨学科研究生痛点全场景分析与诚实产品边界 |
| 🗺️ [`docs/ROADMAP.md`](docs/ROADMAP.md) | Phase 0 ~ Phase 6 垂直切片验收记录与演进路线 |

---

## 🔒 环境与隐私

- **核心技术栈**：Rust（8 个 workspace crate，`quick-xml` + `zip` 原生 OOXML、`pulldown-cmark`、`tex2word-math` 原生 OMML、`hayagriva` + `citationberg` CSL 引用、`windows` WinRT `Windows.Data.Pdf`）。
- **平台支持**：优先聚焦 **Windows + Microsoft Word**（完整享受 COM 自动刷新目录/域与 WinRT 逐页截图）；即使未安装 Word，离线 `check` / `build` / `diff` / `sync` 仍可正常工作（后续规划可选 LibreOffice 退路与轻量 Tauri 桌面外壳）。
- **安全与隐私**：100% 本地离线引擎无联网遥测；读取外部 `.docx` 强制启用 ZIP 条目数、单文件/总解压上限与路径穿越拦截；写盘采用原子替换与 Windows 文件锁 `.preview.docx` 兜底；自动识别并提醒 `Zotero` / `EndNote` / `NoteExpress` / `Mendeley` 第三方引用域（`W4101`）防止误删。

---

## 🤝 参与贡献与开源协议

欢迎提交 Issue 反馈真实学校/期刊模板的排版边界问题，或提交 PR（贡献前请先阅读 [`AGENTS.md`](AGENTS.md)，并注意严禁向仓库提交受版权保护的官方 `.docx` 模板文件）。

如果 DocxWright 帮你在改论文、换期刊或应对导师批注的深夜省下了几个小时，欢迎点一颗 **Star ⭐** 支持一下！

本项目基于 [MIT License](LICENSE) 开源。
