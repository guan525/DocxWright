<div align="center">

# DocxWright · 文匠

**The Playwright for Word Documents**

**专为 AI Agent 打造的 Rust 原生 Word（`.docx`）排版、模板学习与双向协同引擎**

[简体中文](README.md) · [English](README.en.md)

[![Status](https://img.shields.io/badge/status-phase%206%20complete%20%28v0.7.0%29-brightgreen)](#当前状态)
[![Language](https://img.shields.io/badge/engine-Rust-orange)](#技术栈与环境)
[![Platform](https://img.shields.io/badge/platform-Windows%20%2B%20Word-0078D4)](#技术栈与环境)
[![License](https://img.shields.io/badge/license-MIT-green)](LICENSE)

</div>

---

> **一句话定位**：让 AI Agent 告别硬啃脆弱冗长的 OOXML，在干净的语义源码上高效创作与精准手术；编译出的依然是 **100% 原生标准 `.docx`**，用 Microsoft Word 打开即可提交，且支持人机双向回流与按需生成红线修订对比稿（Track Changes Diff）。

## 当前状态

**Phase 0 ~ Phase 6（`v0.7.0-phase6`）全部完成并通过真实 Microsoft Word 16、MCP stdio E2E 与 Release 单文件实测验收！** 现已提供单文件 Windows Release 自动打包工作流、`docxwright doctor` / `dw_doctor` 环境自检、13 工具纯 Rust MCP Server、两套纯文本开箱示例（[`examples/zh-thesis/`](examples/zh-thesis/) 与 [`examples/en-journal/`](examples/en-journal/)）、CSV 直连列对齐三线表（`align=l,c,c,r`）、本机字体缺失警告（`W3151`）、真实逐页指纹增量视觉质检、`sync --apply` 安全写回与表格单元格级 Track Changes Diff。

> 5 分钟上手、Release 安装与 Antigravity / Claude Code / Cursor MCP 接入配置请见 **[`docs/QUICKSTART.md`](docs/QUICKSTART.md)**（桌面端 Tauri 外壳作为未来社区反馈后的可选规划，本阶段暂不引入）。

---

## 为什么需要 DocxWright？

在高校、科研院所与日常办公场景中，**提交 `.docx` 依然是刚性要求**，但现有的工作流普遍痛点明显：

| 痛点 | 传统做法 | DocxWright 的解法 |
| :--- | :--- | :--- |
| **AI 直接改 `.docx` 易崩** | 脚本暴力操作碎裂的 `<w:r><w:t>` XML，动辄丢样式、错列宽、爆页 | **单真相源语义层**：内容存干净增强版 Markdown，AI 通过 Rust CLI / MCP 做强类型局部手术 |
| **换期刊/毕业论文排版崩溃** | LaTeX/Typst 强在 PDF，转 Word 残缺；Pandoc 对精细学术排版控制弱 | **可学习、可记忆的模板包**：解剖 `.docx` 样张 + AI 理解 PDF/文字规范，沉淀可复用样式规则 |
| **不知道 AI 到底改了哪里** | 每次全量覆盖出一个新 Word，只能肉眼对比，还占一堆硬盘空间 | **轻量纯文本基线 + 按需修订 Diff**：平时只存纯文本差异，需要时一键生成带 `<w:ins>`/`<w:del>` 的修订版 |
| **导师在 Word 里加批注后断链** | 人工改完 Word 再交回 AI，要么覆盖导师改动，要么重头来过 | **隐形锚点 + 三方合并回流**：编译时埋入原生锚点，精准提取手改内容与批注，冲突显式提示 |
| **“改一下小标题”容易误伤** | 靠字面搜索或猜哪行加粗像标题，经常改漏或改错正文 | **语义角色寻址 + 干跑预览**：区分 `heading.level1~6` / `body` / `caption`，修改前可预览影响范围 |

---

## 核心架构

```text
  [可读语义底稿 (增强版 Markdown)]  +  [模板记忆包 (styles/structure)]  +  [assets/ 图片单份存放]
                 │                                │
                 └───────────────┬────────────────┘
                                 ▼
              ┌─────────────────────────────────────┐
              │    DocxWright Rust 核心引擎          │  ◀── CLI / MCP 工具集（供 AI Agent 调用）
              │  • 语义读写 / 校验 / 影响范围预览    │
              │  • .docx 模板解剖 & 规范规则合并     │
              │  • 原生 OOXML 编译（隐形锚点）       │
              │  • 反向回流 / 批注提取 / 三方合并    │
              │  • 按需生成红线修订版 (Track Changes)│
              └──────────────────┬──────────────────┘
                                 │  Windows + Word COM（刷新目录/引用域 + 导出截图质检）
                                 ▼
             [标准原生 .docx] ──▶ Microsoft Word 直接查看 / 批注 / 交付提交
                      │
                      └── 人工微调 / 导师修订与批注 ──▶ 锚点 + 文本指纹兜底回流进底稿
```

### 三条核心设计原则

1. **单真相源，双入口**：底层只维护一份人类与 AI 都能轻松读写的项目目录；CLI/MCP 工具和文本编辑器操作的是同一份真相源，避免状态漂移。
2. **模板是“学出来的”，不是“写死的”**：支持上传参考 `.docx` 模板（Rust 精确提取 XML 确定性参数）和/或 PDF/文字规范（AI 理解并校验入库），记忆成可移植的独立模板包；同时支持**不套模板、直接通过自然语言覆盖任意格式规则**。
3. **100% 本地优先，极致克制**：核心引擎纯本地离线运行，保障未发表论文与涉密课题隐私；果断砍掉 SmartArt、艺术字、VBA 宏、自由画布等非学术包袱，把 95% 正式文档与学术论文能力做到原生极致。

---

## 文档导航

- 🚀 [5 分钟快速上手与 MCP 接入指南](docs/QUICKSTART.md) — 单文件下载/构建、`doctor` 自检、示例跑通与 Antigravity / Claude Code / Cursor 配置
- 📐 [架构设计蓝图](docs/ARCHITECTURE.md) — 单真相源结构、模板学习引擎、隐形锚点、三方合并、Word COM 集成与安全策略
- 🎓 [研究生全场景产品评估](docs/PRODUCT_SCENARIOS.md) — 站在文科/理工/生医/硕博毕业/中英文投稿/导师协同/盲审等视角的产品检视
- 📝 [源语法与项目布局草案](docs/SPEC_SOURCE_SYNTAX.md) — 增强版 Markdown 标记、公式、三线表、交叉引用与模板包结构
- 🗺️ [循序渐进开发路线图](docs/ROADMAP.md) — Phase 0 ~ Phase 6 垂直切片里程碑与验收门槛
- 🚀 [新会话启动提示词](docs/NEXT_SESSION_PROMPT.md) — 复制即可在新会话中开启渐进式开发

---

## 设计试金石（首批验证目标规范）

开发阶段将以两套差异极大的计算机/机器学习顶刊规范作为交叉检验标准，确保引擎不是为单一格式“硬编码”：

- **IEEE TPAMI**（双栏紧凑排版、罗马数字一级标题、图下表上题注、独立方括号引用 `[1], [5]`、正刊目标 12 页含作者简介；参见官方 [IEEE Article Templates](https://journals.ieeeauthorcenter.ieee.org/create-your-ieee-article/use-authoring-tools-and-ieee-article-templates/ieee-article-templates/)）
- **Elsevier *Neural Networks***（单栏宽松审稿排版、连续行号、强制 `Highlights` 核心要点与 `CRediT` 作者贡献声明、录用后转 Vancouver 编号引用）

---

## 常用 CLI 命令示例

```bash
# 初始化论文项目
docxwright init my-paper

# 查看文档大纲与语义锚点
docxwright outline --dir my-paper

# 从学校/期刊模板样本学习并记忆成可复用模板包
docxwright template learn --input path/to/template.docx --slug my-journal --extract-shell

# 校验引用、图表标签与模板结构约束（AI 自修闭环）
docxwright check --dir my-paper --strict

# 预览格式修改的影响范围（防改错）
docxwright style set --target heading.level3 --prop font.east_asia --value SimHei --dry-run --dir my-paper
docxwright style set --target heading.level3 --prop size --value 12pt --dry-run --dir my-paper

# 编译生成带隐形锚点的原生 .docx，并调用 Word COM 刷新目录/域
docxwright build --dir my-paper --refresh-fields

# 按需生成带 Word 原生修订痕迹（Track Changes，含表格单元格级）的对比稿
docxwright diff --track-changes --dir my-paper -o output/diff_review.docx

# 将导师在 Word 中的手改与批注精准回流进语义底稿（预览；无冲突可加 --apply 安全写回）
docxwright sync --input mentor_annotated.docx --dir my-paper

# 导出各页 PDF/PNG 截图，供多模态 AI 进行排版与爆页视觉质检（真实逐页增量指纹）
docxwright inspect --dir my-paper --render-pages

# 首次使用先跑只读环境自检（OS / Word COM 版本 / WinRT PDF / 常用学术字体）
docxwright doctor

# 启动纯 Rust stdio JSON-RPC 2.0 MCP Server（暴露 13 个语义工具）
docxwright mcp --dir my-paper
```

### MCP 客户端接入片段（复制即用）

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

---

## 技术栈与环境

- **核心语言**：Rust（高类型安全性、解析/编译可靠性、单文件零依赖分发）
- **目标平台**：优先聚焦 **Windows + Microsoft Word**（通过 Word COM 自动刷新域与导出高清视觉截图，后续预留 LibreOffice 退路）
- **Agent 接入**：同时支持 **CLI** 与 **MCP Server**（按章节/段落局部读写，节省上下文预算）
- **底层方向**：`quick-xml` + `zip` 原生 OOXML 操控（无损保壳）、`pulldown-cmark` 扩展解析、CSL/BibTeX 引用管线调研复用（兼顾 GB/T 7714 国标与国际期刊格式）

---

## 许可证

本项目采用 [MIT License](LICENSE) 开源协议。
