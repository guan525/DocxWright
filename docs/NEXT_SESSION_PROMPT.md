# 新会话启动提示词（Phase 1~4 开发专用）

Phase 0（`v0.1.0-phase0`）已完成并通过真实 Microsoft Word 16 打开验证。打开工作区为 `d:\Code\antigravity_agent\work\DocxWright`，复制下面这段话即可在新会话启动 **Phase 1~4**（支持先单主控锁契约，再切 Swarm / `/teamwork` 并行加速）：

---

```text
我们正在仓库 d:\Code\antigravity_agent\work\DocxWright 中继续开发 DocxWright（文匠）。
Phase 0（v0.1.0-phase0）已完成并验证通过，请先完整阅读以下文档（不要重新发明已定好的契约）：
1. AGENTS.md（最高优先级开发铁律与完成定义 DoD）
2. docs/ADR-BEST-PRACTICES.md（已锁定的最佳实践与依赖策略）
3. docs/ARCHITECTURE.md
4. docs/SPEC_SOURCE_SYNTAX.md
5. docs/ROADMAP.md

本会话目标：循序渐进推进 Phase 1 → Phase 4。

协作与提交铁律：
- 严格遵守 AGENTS.md：每次完美完成一个独立子模块并全部通过 `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`（涉及 `.docx` 产物须追加真实 Microsoft Word 16 COM 校验），才允许做 1 次原子 Conventional Commit；每个 Phase 收官打 Tag（如 `v0.2.0-phase1`）。
- 并行策略建议：
  1. 先由主控完成 Phase 1（语义寻址、`style set --dry-run` 影响预览、规则覆盖、扩展 `check`）并锁定 `dw-model` 的新增公共 IR（表格/合并单元格/图片/公式/脚注/引用/模板规则/基线映射），提交并打标。
  2. 契约锁死后，如启用 Swarm / `/teamwork` 多 Agent 并行，按独立工作区拆分为互不踩脚的模块：
     - 作者 A：`dw-ooxml`（三线表、合并单元格 `::: table`、图片与 DPI 检查、OMML 公式评估接 `tex2word-math`、原生域 `TOC`/`SEQ`/`REF`、原生脚注、`hayagriva`+`citationberg` 引用与 GB/T 7714 后处理、按需 `<w:ins>`/`<w:del>` Diff）
     - 作者 B：`dw-template`（`.docx` 模板解剖、`shell.docx` 复用、`template.toml` 规则合并、TPAMI 与 Neural Networks 合成等价双试金石验证、第三方 Zotero/EndNote 域检测、`--blind` 盲审脱敏）
     - 作者 C：`dw-winword`（文件锁探测、Word COM 自动刷新域、导出 PDF/逐页 PNG 截图供视觉质检；COM 测试标记 `#[ignore = "requires local Microsoft Word"]`）
     - 作者 D：`dw-sync`（`w14:paraId` + 书签 + 文本指纹模糊对齐回流、批注提取、三方合并冲突检测）
     - 独立 Verifier：不写业务代码，专门构造极端边界测试（合并表非法重叠、中文标点紧邻引用、低 DPI/缺图、WPS 重存、文件锁、ZIP 炸弹）并跑真实 Word 打开核验，全绿后才准合入 `main`。
- 严禁提交官方受版权保护的 IEEE/Elsevier/高校 `.docx` 模板到仓库（本地验证统一放 `tests/fixtures/local/`）。
- 本机注意事项：`rustc` / `cargo` 位于 `%USERPROFILE%\.cargo\bin`；全局 `.gitconfig` 若仍指向未启动的 `127.0.0.1:7897` 代理，不要擅自修改全局配置，先检查代理状态或临时按需处理。

现在请先检查 `git status`、`git tag` 和本机工具链，通读上述 5 份文档，然后给出 Phase 1 的实现计划与拟冻结的 `dw-model` 契约清单，确认后立刻开干！
```
