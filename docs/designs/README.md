# Design 文档索引

`docs/designs/` 收录 Moiren 的设计文档与行为记录。状态列照抄各文件头部状态行
（2026-12-11 audit-remediation 整改后的口径，不另加叙述）；「最后更新」为该文件
最近一次实质变更日期——本轮整改只回填状态头/锚点/挂链的文件记为 2026-12-11。
新增或修订设计时，请同步更新本表。

| 编号 | 标题 | 状态 | 最后更新 |
|---|---|---|---|
| [00](00-architecture-draft.md) | Moiren | 历史草稿（2026-10 早期架构构思；当前结构以各 crate README 与 docs/designs/14 为准） | 2026-10-29 |
| [01](01-audio-graph.md) | Moiren 核心架构设计阶段性整理 | 历史设计记录（已实现；当前行为以代码为准） | 2026-10-29 |
| [02](02-engine-design.md) | Moiren Realtime Engine Design | 已实现（历史设计记录；当前行为以 moiren-engine 代码为准） | 2026-10-29 |
| [03](03-io-nodes.md) | 基础 Input / Output IO 节点 | 历史设计记录（已实现；IO 边界现状见 crates/moiren-windows-audio/README.md） | 2026-11-11 |
| [04](04-logical-graph.md) | LogicalGraph 与 Bus / Pan | 现行契约（随实现更新） | 2026-10-29 |
| [05](05-graph-compiler.md) | Graph Compiler：优化 lowering 与参考实现 | 现行设计（随实现更新，最近 2026-10-25） | 2026-10-29 |
| [06](06-compressor-plan-swap.md) | Compressor 与运行时 ExecutionPlan 切换 | 现行行为记录（已实现） | 2026-10-29 |
| [07](07-app-ui-design-system.md) | Moiren 应用 UI 设计规格（4 页面 · 双尺寸） | 已废弃 — Slint 已于 2026-10-14 移除；当前 UI 设计与实现见 FRONTEND.md（gpui） | 2026-10-29 |
| [08](08-figma-graph-ui-spec.md) | Moiren UI v0.1.0 — Figma "Graph" 设计规格 | 历史规格（Figma v0.1.0 时代） | 2026-10-29 |
| [09](09-figma-ui-kit-build-log.md) | Moiren UI v0.2 — Figma 构建账本（2026-10-12） | 历史账本（Figma v0.2 构建记录） | 2026-10-29 |
| [10](10-ui-round1-integration.md) | 第一轮 UI 接入：Graph、Mix 与应用骨架 | 历史记录（第一轮 Slint UI 接入；Slint 已移除，见 FRONTEND.md） | 2026-10-29 |
| [11](11-unified-topology-views-evaluation.md) | Graph、Mixer 与 Matrix 统一编辑架构评估 | 历史评估（2026-10-14；文内源码路径指向当时版本，部分文件已随重构删除） | 2026-10-29 |
| [12](12-unified-topology-backend-contract.md) | 三视图共用的后端读取与编辑契约 | 历史设计（「Slint 尚未迁移」的表述已过时；当前为 gpui，见 FRONTEND.md） | 2026-11-01 |
| [13](13-application-frontend-integration.md) | 应用前端接入 | 历史记录（2026-10-15 更新后归档） | 2026-10-29 |
| [14](14-managed-routing-low-latency.md) | 托管路由与低延迟 | 已实施（2026-10-16–10-27：b0dc0183 托管多输出路由与延迟资质、1b1a8170 档位映射设备 buffer 请求；#20=88d2774b 单栈化并入 main） | 2026-12-11 |
| [15](15-gpui-ready-action-components.md) | 第一批 gpui 公共组件 | 现行参考（gpui 组件契约；总览见 FRONTEND.md） | 2026-10-31 |
| [16](16-render-architecture.md) | Render architecture: full-rate on demand | 已实施（部分）（2026-10-31：P1=#46（4cca5a8c）、P2=#42/#48/#50（a7eb513e/6898b8a2/c47035c0）落地；P3/P4 并入 design 17，随 #53（dc9b38af）落地） | 2026-12-11 |
| [17](17-two-tier-ui-components.md) | Two-tier UI components — hot surfaces and cached panels | 已实施（2026-10-31；#53=dc9b38af 并入 main，证据提交 6c38f30..dc9b38a） | 2026-12-11 |
| [18](18-node-cards-and-wiring.md) | Node cards and wiring interaction | 提案/分批落地中（评估基线 df7d488；节点卡片部分已由后续 PR 落地） | 2026-12-11 |
| [19](19-plugin-host-clap-vst.md) | 第三方插件宿主:CLAP / VST2 / VST3 | Implemented (engine + crate) / 2026-11-02；§5 为 MVP 时点排除项，应用层已随 #248（85663db9）并入 main（2026-12-10） | 2026-12-11 |
| [20](20-ui-restructure.md) | UI 代码重构：结构重组与 StudioShell 瘦身 | 已实施（2026-11-08–11-21；aa571041 window→shell 改名、7dc62254 glob 环收口） | 2026-12-11 |
| [21](21-ui-conventions.md) | UI 约定与去硬编码规范 | 已实施/持续收口（2026-11-09 起战役 #144–#157；后续 #211=7fdf306b、1f66a6ec、62281748 收尾；未落项：布局弹性全覆盖） | 2026-12-11 |
| [22](22-fader-feel-async-interaction.md) | Fader feel — local-first values and a revision-fenced write-back | 已实施（feat/fader-feel 已随 #165=de926079 于 2026-11-10 并入 main） | 2026-12-11 |
| [23](23-devices-page-role.md) | 设备页职能收敛：只做设备配置与监控 | 已批准并实施（2026-11-10；A=PR #167，B=影子账本删除） | 2026-12-11 |
| [24](24-devices-page-redesign.md) | 设备页整体重设计(间距、尺寸、信息架构) | 已实施（#208=d8610e05，2026-11-19 并入 main）；遗留分支 feat/devices-page-redesign 的 3ea6fc39（audit minors）待并入或明弃 | 2026-12-11 |
| [25](25-graph-node-controls.md) | Graph 节点卡片与操作 | 现行行为记录（2026-12-05 起，基线 main；#218=50299f50 建、#243=e2e6d0e0 更新） | 2026-12-11 |
| [26](26-usbip-transport-scheduling.md) | USB/IP 传输线程调度与 XRUN | 已实施（2026-12-08，基线 main @ 39dd6407；S3.1–S3.3 在 fork 的 5528736；真机高负载验收待用户执行） | 2026-12-11 |
| [27](27-processing-node-modeling-and-sidechain.md) | 处理节点重新建模与侧链（Sidechain）架构计划 | 已实施（部分）（2026-12-12，基线 main @ 3ee39f14）：S0、S1、S2、S3a、S3b、S3c-1、S3c-2 与 S4a–S4c 已并入 main；S3c-3 只落地公共分段控件与有效检测源观测（#272），Inspector 侧链面板、试听徽标与有效来源显示未做，其验收未达成；S5 收口与真机验收未完成 | 2026-12-12 |
| [28](28-media-playlist.md) | 媒体播放列表节点：把本地音频文件当信号源 | 已实施（PR #253，便携门禁以 CI 为准）；用户实机验收待做 | 2026-12-11 |

子目录：`screenshots/`（截图与测量证据，各子目录的生成方式见其 README，范本
[screenshots/application/README.md](screenshots/application/README.md)）、`evidence/`。
设计文档与审计记录（`docs/audit/`）均为记录，不是现行验证；现行规则见
[docs/development/README.md](../development/README.md)。
