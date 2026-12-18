# 新会话启动提示词（Phase 1~4 最终版）

请将新会话的工作区直接设为 **`d:\Code\antigravity_agent\work\DocxWright`**。

> **重要提醒**：斜杠命令（如 `/plan`、`/swarm`、`/teamwork`）必须由**你在输入框最开头手动输入**才会真正触发对应模式——仅写在提示词正文中，AI 无法替你执行斜杠命令。下面已按阶段拆成 **两段即拷即用提示词**。

---

## 第一步：启动 Phase 1（已完成：`v0.2.0-phase1` ✅）

> Phase 1 验收与 `dw-model`（`SCHEMA_VERSION = "1.0"`）公共契约冻结已完成，可直接跳至下方“第二步”启动 Phase 2~4 并行 Swarm 开发。

```text
/plan 我们正在仓库 d:\Code\antigravity_agent\work\DocxWright 中继续开发 DocxWright（文匠）。
Phase 0（v0.1.0-phase0）已完成并通过本机 Microsoft Word 16 验通。请先完整阅读：
1. AGENTS.md（最高优先级开发铁律与 DoD）
2. docs/ADR-BEST-PRACTICES.md（含 ADR-001 ~ ADR-009，尤其是增量视觉质检与 Zotero/EndNote 防误伤）
3. docs/ARCHITECTURE.md
4. docs/SPEC_SOURCE_SYNTAX.md
5. docs/ROADMAP.md

本阶段目标（单主控模式，暂不开并行 Swarm）：
完成 **Phase 1（语义寻址、防改错、规则覆盖与扩展 check）**，并**同时冻结 Phase 2~4 所需的 `dw-model` 公共 IR 契约**（表格/合并单元格、图片、OMML 公式、脚注、引用、模板规则包、基线映射、增量视觉质检与批注/冲突类型），为下一步并行开发锁死接口。

硬性要求：
- 先检查 `git status`、`git tag` 与本机 Rust 工具链（`%USERPROFILE%\.cargo\bin`；注意全局 `.gitconfig` 若指向未启动的 `127.0.0.1:7897` 代理，不要擅自改动全局配置）。
- 先给出 Phase 1 实现计划与拟冻结的 `dw-model` 契约清单，等我确认后再写代码。
- 每个独立子模块完成并全部通过 `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 及真实 Word 16 COM 校验后，再做 1 次原子 Conventional Commit；Phase 1 全部收官打 Tag `v0.2.0-phase1` 并推送。
- 严禁把官方受版权保护的 IEEE/Elsevier/高校 `.docx` 模板提交入库。
```

---

## 第二步：启动 Phase 2~4 并行开发（Phase 1 收官打标后，在消息最开头手动输入 `/swarm` 或 `/teamwork`）

```text
/swarm Phase 1（v0.2.0-phase1）已收官，`dw-model` 公共契约已冻结。请严格遵守 AGENTS.md 与 docs/ADR-BEST-PRACTICES.md（ADR-001 ~ ADR-009），在本仓库 d:\Code\antigravity_agent\work\DocxWright 中并行推进 Phase 2 → Phase 4。

并行分工与工作区隔离（各作者负责互不重叠的 crate，使用独立 share/branch 工作区避免冲突）：
- 作者 A（`dw-ooxml`）：三线表与 `::: table` 合并单元格、图片插入与 DPI 预检、`MathConverter` trait（首选评估 MIT 协议的 `tex2word-math`）转 Word 原生可编辑 OMML、原生域 `TOC`/`SEQ`/`REF`、原生脚注（`footnotes.xml`，支持每页重编）、`hayagriva` + `citationberg`（不默认启用 `archive` 特性）叠加 GB/T 7714 双语后处理与 IEEE `[1], [5]` 引用、按需 `<w:ins>`/`<w:del>` Track Changes Diff。
- 作者 B（`dw-template`）：`.docx` 模板解剖器、`shell.docx` 外壳复用、`template.toml` 规则合并与冲突提示、基于合成等价样本验证 IEEE TPAMI 与 Elsevier Neural Networks 双试金石、第三方文献域（`ADDIN ZOTERO_ITEM` / `ADDIN EN.CITE`）检测提醒、`--blind` 盲审脱敏与元数据扫描。
- 作者 C（`dw-winword`）：Windows 文件锁探测（预览副本兜底）、Word COM 域刷新、**增量页面视觉质检**（ADR-009：默认仅重渲染变动页区间及邻页，`--all-pages` 支持全量导出）、COM 超时与弹窗异常安全释放；依赖本机 Word 的测试统一标 `#[ignore = "requires local Microsoft Word"]`。
- 作者 D（`dw-sync`）：`w14:paraId` 主锚点 + 显式引用原生书签 + 文本指纹模糊对齐兜底、Word/WPS 批注提取、Base/Source/Word 三方合并冲突显式报告（绝不静默覆盖）。
- 独立 Verifier（只读审校 + 测试验收，不写业务代码）：构造极端边缘测试（合并表非法重叠/列数不齐、中文标点紧邻引用、低 DPI/缺图、WPS 重存导致 paraId 变更、文件锁、ZIP 炸弹/路径穿越、盲审元数据残留），并运行 `cargo fmt`、`clippy -D warnings`、`cargo test --workspace` 与本机 Word COM `#[ignore]` 实测。

推进与提交铁律：
- 严格按阶段收官合并（先验通合并 Phase 2 并打标 `v0.3.0-phase2`，再 Phase 3 `v0.4.0-phase3`，再 Phase 4 `v0.5.0-phase4`）。
- 严禁提交半成品或未经 Verifier 全绿验收的代码；严禁提交官方版权模板到仓库（仅放已忽略的 `tests/fixtures/local/`）。
- 每次合入与阶段收官时，简洁汇报完成项、测试与 Word 实测证据、已知限制与下一步动作。
```
