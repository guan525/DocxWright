# 新会话启动提示词（循序渐进开发专用）

将下面的提示词**完整复制**到新会话中即可开始开发 DocxWright。它明确约束了**先读文档、先规划、严格按阶段垂直切片推进、每步实测验收后再往下走**。

---

```text
我们要在这个仓库中正式开发 DocxWright（文匠）——一个专为 AI Agent 打造的 Rust 原生 Word（.docx）排版、模板学习与双向协同引擎。

请先完整阅读以下前置文档（不要跳过，也不要重新发明已经定好的设计）：
1. README.md
2. docs/ARCHITECTURE.md
3. docs/PRODUCT_SCENARIOS.md
4. docs/SPEC_SOURCE_SYNTAX.md
5. docs/ROADMAP.md

硬性约束与工作方式：
- 目标平台优先聚焦 Windows + Microsoft Word，引擎核心 100% 本地离线运行。
- 严格遵循“循序渐进、垂直切片”原则：一次只推进当前这一个 Phase（从 Phase 0 开始），不要一口气把所有模块空架子全部搭出来。
- 在开始写任何 Phase 的代码前，先简要给出本 Phase 的具体实现计划、拟选用的 Rust crate 依赖（如 quick-xml、zip、pulldown-cmark、serde/toml 等，并说明选型理由），等我确认（或按最小稳健方案直接启动 Phase 0）。
- 每完成一个 Phase 的核心功能，必须：
  1. 编写单元/集成测试并运行 `cargo test` 确保全绿；
  2. 实际运行 CLI 生成真实的 `.docx` 文件，校验 ZIP/OOXML 结构合法性（条件允许时用 Word COM 或检查工具验证可无警告打开）；
  3. 简要总结本阶段完成了什么、验证结果、已知限制与下一步建议，停下来等我确认再进入下一 Phase。
- 严禁编写占位 mock 糊弄关键链路，遇到 OOXML 或 Rust 生态限制（例如 GB/T 7714 引用库、LaTeX 转 OMML 覆盖面）要如实说明并给出务实方案。
- 遇到文件操作、外部模板读取（ZIP 解压）时默认做好字节/条目上限与路径安全校验；写入 `.docx` 采用原子替换并考虑 Windows 文件锁。

现在请先检查本机 Rust 工具链（rustc / cargo / git）与仓库状态，通读上述 5 份文档，然后给出 **Phase 0（仓库骨架与端到端最小通路）** 的详细执行计划与 crate 选型建议，确认后我们立刻开干！
```
