# 架构与最佳实践决策记录（ADRs）

本文档锁定 DocxWright 开工前的关键技术决策，避免后续开发（尤其是多 Agent 并行期）反复争论或选型漂移。

---

## ADR-001：许可证与依赖合规策略
- **决策**：继续采用 **MIT License**（最利于科研工具与开源社区传播）。
- **依赖红线**：引入任何 crate 时优先 MIT / Apache-2.0；若未来接入 `hayagriva`，默认**不开启**打包 CSL 文件的 `archive` 特性（含 CC-BY-SA 3.0 协议），改为按需外部加载或显式单独归档署名。

## ADR-002：参考文献与 CSL 引擎（Phase 2 落地）
- **决策**：采用 **Typst 同源的 `hayagriva` + `citationberg`**（MIT / Apache-2.0）作为核心 BibTeX/YAML 解析与 CSL 格式化引擎，**不从零重复造 CSL 轮子**。
- **已知现实限制与补强**：社区常见的部分定制 GB/T 7714 CSL 样式依赖 CSL-M 多语言扩展（如中文自动用“等”、英文自动用“et al.”），而 `citationberg`/`hayagriva` 原生面向标准 CSL 1.0.2。因此在其上设计一层**轻量的语言感知后处理器**，专门负责：
  1. 中英文混排条目（`等` vs `et al.`、全角/半角标点微调）；
  2. 特定期刊引用呈现（如 IEEE TPAMI 独立方括号 `[1], [5]`、Nature/部分医学期刊上标数字）；
  3. 同步保留 `references.bib` / CSL-JSON 兼容，无缝对接 **Zotero / EndNote / NoteExpress** 导出的文献库。

## ADR-003：LaTeX → Word 原生公式 OMML（Phase 2 落地）
- **决策**：在 `dw-ooxml` 中先定义清晰的 `MathConverter` trait（输入 LaTeX 字符串 + 行内/块级标记 → 输出合规 OMML `<m:oMath>` / `<m:oMathPara>` XML）。
- **首选候选**：优先评估纯 Rust、MIT 协议的 **`tex2word-math`**（源自 `yfyang86/rstex2word`）；在 Phase 2 验收中用高频学术公式集（分式、积分、求和、矩阵、`cases` 分段函数、多行对齐、希腊字母、上下标、矢量/帽号、中文 `\text{}`）实测打分。
- **兜底方案**：若个别复杂 LaTeX 语法覆盖不足，明确报错并提示改写或对缺失节点补充局部转换器，**绝不偷偷把公式降级成模糊截图假装原生对象**（除非用户显式选择 fallback）。

## ADR-004：源语法错误策略（Fail-Fast）
- **决策**：采用**严格报错 + 精确修复建议**（而非静默猜着排）。
- **诊断契约**：所有解析/校验错误统一输出 `Diagnostic` 结构：`code`（如 `E1001`）、`severity`、`file`、`line`、`column`、`snippet`、`message`、`suggestion`。CLI 支持人类可读文本与 `--format json` 双模式，便于 AI Agent 精准自修。

## ADR-005：隐形锚点与双向回流策略（Phase 4 落地）
- **决策**：采用 **“标准 `w14:paraId` 主锚点 + 文本指纹模糊对齐兜底 + 显式交叉引用原生书签”** 的混合最佳实践：
  1. **普通段落/标题**：默认只写入 Word 2010+ 原生标准的 `w14:paraId`（8 位十六进制唯一 ID，零肉眼干扰、不污染自定义 XML 命名空间），在 `.docxwright/baseline/` 中记录 `block_id ↔ w14:paraId ↔ content_hash`；
  2. **显式交叉引用目标**（`{#sec:...}` / `{#fig:...}` / `{#tbl:...}` / `{#eq:...}`）：直接复用 Word 原生书签（`w:bookmarkStart` / `w:bookmarkEnd`）供 `REF` 域引用，兼作强锚点；
  3. **失配兜底**：用户删段重写、拆分/合并、粘贴或 WPS 重存导致 `w14:paraId` 丢失时，自动触发规范化文本指纹 + 序列 Diff 对齐；若置信度不足或与底稿发生同段冲突，**明确报三方合并冲突（Base / Source / Word）**，绝不静默覆盖任何一方的改动。

## ADR-006：原子写入与 Windows 文件锁策略（Phase 0 起生效）
- **决策**：
  1. 编译产物先写入同目录临时文件 `.<name>.<pid>.tmp`，关闭流后重新校验 ZIP 结构及核心 XML（`[Content_Types].xml`、`_rels/.rels`、`word/document.xml`、`word/styles.xml`）完整合法，再执行原子替换；
  2. 在 Windows 上检测到目标 `.docx` 被 Word 独占锁定（`ERROR_SHARING_VIOLATION` / OS error 32）时，自动输出至预览副本（如 `current.preview.docx`）并返回清晰提示，不破坏当前正在阅读的文档。

## ADR-007：版权卫生与分层 CI 验收
- **决策**：
  - 公开仓库 `tests/fixtures/` **严禁提交**任何官方版权受限的期刊/学校 `.docx` 模板；本地下载验证放 `tests/fixtures/local/`（已在 `.gitignore` 中排除）。
  - GitHub Actions（`windows-latest`）自动运行纯 Rust/OOXML 结构测试、格式检查与 Clippy；依赖本机 Microsoft Word COM 的测试统一标记 `#[ignore = "requires local Microsoft Word"]`，由本机验收时执行 `cargo test -- --ignored`。

## ADR-008：第三方文献管理域代码互操作（防误伤）
- **决策**：部分研究生原本使用 Zotero / EndNote / NoteExpress 在 Word 中自动插文献引用。这不影响 DocxWright 自身开发（导入其导出的 `.bib` / `.csljson` 纯文本即可正常使用）；但未来在 `dw-template` 解剖与 `dw-sync` 回流时，需主动识别 `ADDIN ZOTERO_ITEM` / `ADDIN EN.CITE` 等第三方自动引用标记，检测到时发出清晰提醒而不是悄悄抹掉。

## ADR-009：增量页面视觉质检与 Word COM 超时/异常兜底（Phase 4 落地）
- **决策**：
  1. **增量视觉质检**：修改正文后，避免每次将整篇 80 页毕业论文全部导出 PNG 喂给多模态 AI（耗时高且浪费 Token）。默认比对上一次页码与内容哈希，**仅重渲染发生变化的页区间及其前后相邻页**（如总页数发生变化或用户显式传 `--all-pages` 时才全量导出）。
  2. **Word COM 韧性保护**：调用本机 Word COM 刷新域或导出 PDF 时，必须禁用交互弹窗（`DisplayAlerts = 0`、`OpenAndRepair = false`）、设置明确超时上限并确保异常路径安全释放 COM/关闭无窗口 `WINWORD` 进程；若触发弹窗卡死、Word 未响应或权限异常，立即返回可读错误指引，不挂死 Agent。
