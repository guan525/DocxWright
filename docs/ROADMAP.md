# DocxWright 循序渐进开发路线图

虽然架构设计在第一天就画全了核心机制（单真相源、模板包 Schema、隐形锚点、基线快照），但**代码实现严格采用垂直切片（Vertical Slice）、步步验收**的方式推进：每个阶段结束时都必须有可运行、可自动测试、且能用 Microsoft Word 实际打开核验的成果，绝不一口气铺开导致半成品烂尾。

---

## Phase 0：仓库骨架与端到端最小通路（Hello `.docx`）— ✅ 已完成（`v0.1.0-phase0`）
- **目标**：搭好 Rust workspace（`dw-model`、`dw-source`、`dw-ooxml`、`dw-cli`），打通 `init → check → build` 最小闭环。
- **已完成与验收结果**：
  - `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings` 零警告；
  - `cargo test --workspace` 全绿（8/8 通过，含词内上下标 `H~2~O` / `x^2^`、非法标签/HTML 严格报错、ZIP 路径穿越拦截、原子写入校验、`w14:paraId` 合法性）；
  - 真实 CLI `init → check → build` 生成 `.docx`，经本机 **Microsoft Word 16 COM（`OpenAndRepair=false`）** 干净打开，识别出 8 个段落与原生样式 `标题 1`。
  - 附带完成：`AGENTS.md`、`.github/workflows/ci.yml`、`docs/ADR-BEST-PRACTICES.md`、`tests/fixtures/README.md` 与版权忽略策略。

## Phase 1：语义寻址、防改错与规则覆盖引擎 — ✅ 已完成（`v0.2.0-phase1`）
- **目标**：落实语义角色寻址（`heading.level1..6` / `body` / `abstract` / `caption`）、`docxwright.toml` 临时覆盖、`--dry-run` 影响范围预览与基础 `check`，并同时冻结 Phase 2~4 所需的 `dw-model` 公共 IR 契约。
- **已完成与验收结果**：
  - `dw-model` 契约冻结（`SCHEMA_VERSION = "1.0"`，仅依赖 `serde`）：拆分为 `diagnostic.rs`、`document.rs`、`academic.rs`、`config.rs`、`template.rs`、`sync.rs`，锁死表格/合并单元格、图片、OMML 公式、脚注、引用与第三方文献域（Zotero/EndNote/NoteExpress）、模板规则包、基线映射、增量视觉质检（ADR-009）、批注与三方合并冲突契约；`Block.runs` 一次性迁移为 `Block.inlines: Vec<InlineNode>`。
  - `dw-source` 增强：支持 `::: abstract` / `highlights` / `credit` / `acknowledgments` / `biographies` 语义槽位（`E1005` 严格报错）、`>` 引文块、`ensure_unique_para_ids`、4 层规则合并与覆盖强校验（`E2001..E2006` / `W2001`）、中英文模糊目标拦截与候选枚举、以及扩展静态 `check`（`E1006` 空标题、`W1101` 标题跳级、`W1102` 残留占位、`W1103` 低误报中英文标点混用）。
  - `dw-ooxml` 增强：完整消费 `ResolvedStyles` 渲染 `Normal` / `Heading1..6` / `Abstract` / `BlockQuote` / `ListItem` / `CaptionFigure` / `CaptionTable` 等原生样式、动态页尺寸/边距/分栏/行号、单节点覆盖与长书签哈希防截断冲突。
  - `dw-cli` 增强：新增 `outline`、`style set|list|unset`（含 `--dry-run` 与模糊词拒绝），升级 `check --strict` 与 `build --dry-run --override KEY=VALUE`。
  - 实测门槛：`cargo fmt --all -- --check` 零差异、`cargo clippy --workspace --all-targets -- -D warnings` 零警告、`cargo test --workspace` 全绿（25/25 通过，2 项 `#[ignore]` Word 测试另行通过），本机 **Microsoft Word 16 COM（`OpenAndRepair=false`）** 干净打开双栏/颜色/居中覆盖产物并确认无残留 `WINWORD.EXE` 进程。

## Phase 2：学术核心元素（表格、图片、公式、域与交叉引用、脚注）— ✅ 已完成（`v0.3.0-phase2`）
- **目标**：啃下学术论文真正难搞的原生 Word 元素。
- **已完成与验收结果**：
  - `dw-source` 增强：支持 `Table:` 三线管道表、`::: table` 跨行/跨列合并单元格（严格 `validate_table_grid` 校验重叠/列数不齐/越界）、独立图片块 `![alt](path){#fig:... width=... min-dpi=...}`、行内 `$...$` 与块级 `$$...$$ {#eq:...}` 公式（不误伤价格与 `\$`）、原生脚注 `[^fn]`（含跨文件重复拦截）、`@ref` 与 `[@cite]`（精准兼容中文全角标点紧邻）、`::: toc` / `::: references` 占位符及扩展体检（`E3001..E3052`、`W3101..W3104`）。
  - `dw-ooxml` 增强：三线表/网格表/合并单元格（`w:gridSpan`、`w:vMerge`、`w:tblHeader`、`w:cantSplit`、相邻 `<w:tbl>` 自动插 2pt `<w:p>` 防 Word 合并）、PNG/JPEG/TIFF 图片嵌入与 `pHYs`/JFIF/Exif/IFD0 DPI 预检（低 DPI 报 `W3121`）、`MathConverter` trait + MIT 协议 `tex2word-math` 原生 OMML（14/14 高频学术公式零降级、严禁 `imagemath` 截图）、原生 `TOC`/`SEQ`/`REF` 域、原生 `footnotes.xml`（含 `separator`/`continuationSeparator` 与每页重编 `EachPage`）、`hayagriva`+`citationberg`（**禁用 `archive` 特性**）叠加 GB/T 7714 双语后处理（`等`/`et al.`）与 IEEE `[1], [5]`。
  - `dw-cli` 接入：`check`/`build` 联动缺图/路径穿越（含 symlink 逃逸校验）、文献库双向检查（`E3052`/`W3142`）与 `CompileContext` 编译管线。
  - 实测门槛：`cargo fmt --all -- --check` 零差异、`cargo clippy --workspace --all-targets -- -D warnings` 零警告、`cargo test --workspace` **48/48 通过**，本机 **Microsoft Word 16 COM（`OpenAndRepair=false`）** 串行 3/3 通过且无 `WINWORD` 残留，零二进制入库。

## Phase 3：模板学习与双顶刊试金石（TPAMI + Neural Networks）— ✅ 已完成（`v0.4.0-phase3`）
- **目标**：实现 `dw-template`（`.docx` 模板解剖 + `shell.docx` 外壳复用 + `template.toml` 记忆包 + 必选结构槽位检查）。
- **已完成与验收结果**：
  - `dw-template` 落地：`.docx` 模板解剖器（带 512 条目 / 32 MiB / 128 MiB / 防穿越 ZIP 安全边界，提取几何/字体/样式/编号/页眉页脚）、`shell.docx` 外壳提取与正文注入、规则合并与规范冲突检测（`TemplateConflict`）、必选槽位检查（`E4010`/`W4110`）、第三方文献域（`ADDIN ZOTERO_ITEM` / `EN.CITE` / `NE.Ref` / `Mendeley`）跨部件识别与 `W4101` 提醒、以及 `--blind` 元数据剥离与嵌套文本框敏感词扫描。
  - `dw-cli` 接入：新增 `template learn`（可选 `--extract-shell`）与 `template preset`（合成非版权等价 `ieee-tpami` / `elsevier-nn` 预设），`check`/`build` 自动安全加载模板包并支持 `--blind`。
  - 实测门槛：`cargo fmt --all -- --check` 零差异、`cargo clippy --workspace --all-targets -- -D warnings` 零警告、`cargo test --workspace` **59/59 通过**，本机 **Microsoft Word 16 COM（`OpenAndRepair=false`）** 串行 4/4 通过（含同一份底稿切换 TPAMI 双栏 Letter 与 Neural Networks 单栏 A4 连续行号样稿，`WINWORD` 零残留），零二进制与零受版权模板入库。

## Phase 4：Windows Word COM 闭环、隐形锚点回流与按需修订 Diff — ✅ 已完成（`v0.5.0-phase4`）
- **目标**：真正补齐“人机协同”与“视觉质检”最后两块拼图。
- **已完成与验收结果**：
  - `dw-winword` 落地：零 `unsafe` Windows 文件锁探测与 `.preview.docx` 副本兜底、`MicrosoftWordBackend`（PowerShell 子进程隔离、`DisplayAlerts=0`、`AutomationSecurity=3`、`OpenAndRepair=false`、13 参数兼容签名、超时仅清理新起无窗口标题的 `WINWORD` 进程）、`WordBackend` trait、ADR-009 增量页面区间 diff 计算器，以及零外部依赖 WinRT `Windows.Data.Pdf` 逐页 PNG 渲染器（失败优雅降级 PDF-only `W5101`）。
  - `dw-sync` 落地：`.docxwright/baseline/latest.json` 原子基线快照、安全 ZIP/XML 解压、`w14:paraId` → 原生书签 → 规范化指纹模糊对齐兜底（兼容 WPS 清空/替换 `paraId`）、批注/`commentsExtended.xml`/修订 `<w:ins>`/`<w:del>` 提取、三方合并冲突显式报告（绝不静默覆盖）、第三方文献域（Zotero/EndNote/NoteExpress/Mendeley）检测提醒 `W5001` 与 Response Letter 草稿。
  - `dw-ooxml` + `dw-cli` 接入：新增按需 `<w:ins>`/`<w:del>` Track Changes Diff 生成器（中英混排 token 级对比 + `<w:trackRevisions/>`）、`sync`、`diff --track-changes`、`inspect --render-pages`、`build --refresh-fields`，并补齐盲审 `E4020` 敏感词残留写盘阻断与 Windows 文件锁回退单测。
  - 实测门槛：`cargo fmt --all -- --check` 零差异、`cargo clippy --workspace --all-targets -- -D warnings` 零警告零 manifest hint、`cargo test --workspace` **93/93 通过**，本机 **Microsoft Word 16 COM + WinRT `Windows.Data.Pdf`** 串行 **6/6 通过**（含 4 页 PDF → PNG 与仅重渲染 `[1..=2]` 页增量断言，`WINWORD` 零残留），零二进制与零官方版权模板入库。

## Phase 5：MCP Server 封装与研究生杀手级体验 — ✅ 已完成（`v0.6.0-phase5`）
- **目标**：让主流 AI Agent（如 Antigravity / Claude / Cursor 等）即插即用。
- **已完成与验收结果**：
  - `dw-mcp` 纯 Rust stdio JSON-RPC 2.0 MCP Server（零新增外部依赖，经 `docxwright mcp [--dir .]` 启动），暴露 12 个高内聚省上下文语义工具：`dw_outline`、`dw_read_section`、`dw_edit_section`、`dw_style_preview`、`dw_style_set`、`dw_check`、`dw_build`、`dw_template_learn`、`dw_template_list`、`dw_diff_track_changes`、`dw_sync`、`dw_inspect_pages`。
  - `sync --apply` 安全原子写回：仅在零冲突时写回“仅 Word 端修改”的安全补丁（保留 UTF-8 BOM 与 CRLF/LF），任一三方冲突立即硬拦截且不触碰源文件；同时结合 `inspect` 缓存的逐页文本回填 Response Letter 页码/行号。
  - CSV 直连三线表：`::: table {#tbl:... caption="..." style=three-line csv="data/ablation.csv"}`（纯 Rust RFC 4180 解析器、BOM 剥离、行内样式、`canonicalize` 防穿越与 symlink 逃逸校验、缺失/畸形 Fail-Fast 报错）。
  - 本机 Windows 字体可用性检测（只读查询 HKLM/HKCU 注册表 + 中英文别名字典，缺失发非阻断警告 `W3151`）。
  - `inspect` 升级为 Word COM 真实逐页文本指纹映射（`page_texts.json` + `page_fingerprints.json`），编辑单页仅重渲染变动页及邻页区间。
  - 随仓附带精简 Agent Skill（`skills/docxwright/SKILL.md`）与 stdio JSON-RPC E2E 集成测试。

## Phase 6：工程打磨与开源推广准备 — ✅ 已完成（`v0.7.0-phase6`）
- **目标**：降低非程序员研究生的使用门槛。
- **已完成与验收结果**：
  - `docxwright doctor` 与 MCP `dw_doctor` 一键只读环境自检（OS/架构、Word COM 版本探测且零进程残留、WinRT `Windows.Data.Pdf` 可用性、常用学术字体核对与修复建议，支持文本与 `--format json`）。
  - CSV 直连三线表支持可选逐列对齐 `align=l,c,c,r`（兼容 `left`/`center`/`right`），非法值报 `E3016`、列数不齐报 `E3014`，并同步更新 `docs/SPEC_SOURCE_SYNTAX.md`。
  - 新增两套零二进制纯文本开箱示例：[`examples/zh-thesis/`](../examples/zh-thesis/) 与 [`examples/en-journal/`](../examples/en-journal/)（均经集成测试验证 `check --strict`、`build`、`--blind` 与双顶刊合成预设切换）。
  - 新增 [`docs/QUICKSTART.md`](QUICKSTART.md)（含 Antigravity / Claude Code / Cursor 一键 MCP JSON 配置与 Skill 安装指引），更新 `README.md` / `README.en.md`。
  - 根 `Cargo.toml` 配置 `[profile.release]`（`lto = "thin"`、`codegen-units = 1`、`strip = "symbols"`），新增 `.github/workflows/release.yml` 自动打包 `docxwright-x86_64-pc-windows-msvc.zip` + `SHA256SUMS.txt` 并发布 GitHub Release。
  - **可选后续规划**：轻量桌面外壳（Tauri）将在收集真实社区反馈后视需求评估，本阶段暂不引入。
