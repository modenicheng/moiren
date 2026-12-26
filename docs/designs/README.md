# Design 文档索引

`docs/designs/` 收录 Moiren 的设计文档与行为记录。状态列照抄各文件头部状态行
（2026-12-22 文档清理后的口径，不另加叙述）；「最后更新」为该文件最近一次实质
变更日期——本轮清理只回填状态头/锚点/挂链的文件记为 2026-12-22。新增或修订
设计时，请同步更新本表。

| 编号 | 标题 | 状态 | 最后更新 |
|---|---|---|---|
| [04](04-logical-graph.md) | LogicalGraph 与 Bus / Pan | 现行契约（随实现更新） | 2026-10-29 |
| [05](05-graph-compiler.md) | Graph Compiler：优化 lowering 与参考实现 | 现行设计（随实现更新，最近 2026-10-25） | 2026-10-29 |
| [06](06-compressor-plan-swap.md) | Compressor 与运行时 ExecutionPlan 切换 | 现行行为记录（已实现） | 2026-10-29 |
| [14](14-managed-routing-low-latency.md) | 托管路由与低延迟 | 已实施（2026-10-16–10-27：b0dc0183 托管多输出路由与延迟资质、1b1a8170 档位映射设备 buffer 请求；#20=88d2774b 单栈化并入 main） | 2026-12-22 |
| [15](15-gpui-ready-action-components.md) | 第一批 gpui 公共组件 | 历史记录（2026-10-14 首批 gpui 公共组件；组件与令牌已迁 `crates/desktop/moiren-ui-kit`，现行契约以 FRONTEND.md 与 ui-kit 文档为准） | 2026-12-22 |
| [16](16-render-architecture.md) | Render architecture: full-rate on demand | 已实施（部分）（2026-10-31：P1=#46（4cca5a8c）、P2=#42/#48/#50（a7eb513e/6898b8a2/c47035c0）落地；P3/P4 并入 design 17，随 #53（dc9b38af）落地） | 2026-12-11 |
| [17](17-two-tier-ui-components.md) | Two-tier UI components — hot surfaces and cached panels | 已实施（2026-10-31；#53=dc9b38af 并入 main，证据提交 6c38f30..dc9b38a） | 2026-12-22 |
| [18](18-node-cards-and-wiring.md) | Node cards and wiring interaction | 已实施（评估基线 df7d488；A 连线交互与 B 节点卡片已并入 main；B4 详情浮层已退役，现行卡片规则见 FRONTEND.md 与设计 25） | 2026-12-22 |
| [19](19-plugin-host-clap-vst.md) | 第三方插件宿主:CLAP / VST2 / VST3 | Implemented (engine + crate) / 2026-11-02；应用层已随 #248（85663db9）并入 main（2026-12-10）；`NodeKind::Plugin` 已有侧链输入端口（设计 27 §4.2） | 2026-12-22 |
| [20](20-ui-restructure.md) | UI 代码重构：结构重组与 StudioShell 瘦身 | 已实施（2026-11-08–11-21；aa571041 window→shell 改名、7dc62254 glob 环收口） | 2026-12-22 |
| [21](21-ui-conventions.md) | UI 约定与去硬编码规范 | 已实施/持续收口（2026-11-09 起战役 #144–#157；后续 #211=7fdf306b、1f66a6ec、62281748 收尾；2026-12-22 复核：§2 布局弹性已由 f6899ce5 落地，token/控件/theme 已抽到 moiren-ui-kit） | 2026-12-22 |
| [22](22-fader-feel-async-interaction.md) | Fader feel — local-first values and a revision-fenced write-back | 已实施（feat/fader-feel 已随 #165=de926079 于 2026-11-10 并入 main） | 2026-12-11 |
| [23](23-devices-page-role.md) | 设备页职能收敛：只做设备配置与监控 | 已批准并实施（2026-11-10；A=PR #167，B=影子账本删除）；2026-12-22 复核：应用回环捕获与 USB/IP 静音路由已于 2026-12-06 下架，§3.1 应用 Source 入口为历史 | 2026-12-22 |
| [24](24-devices-page-redesign.md) | 设备页整体重设计(间距、尺寸、信息架构) | 已实施（#208=d8610e05，2026-11-19 并入 main；2026-12-22 复核：分支 3ea6fc39 与 d8610e05 的树同为 ad29437，内容已含） | 2026-12-22 |
| [25](25-graph-node-controls.md) | Graph 节点卡片与操作 | 现行行为记录（2026-12-05 起，基线 main；#218=50299f50 建、#243=e2e6d0e0 更新；2026-12-22 按 HEAD 校准节点清单、EQ 与动态读数） | 2026-12-22 |
| [26](26-usbip-transport-scheduling.md) | USB/IP 传输线程调度与 XRUN | 已实施（2026-12-08，基线 main @ 39dd6407；S3.1–S3.3 在 fork 的 5528736；真机高负载验收待用户执行） | 2026-12-11 |
| [27](27-processing-node-modeling-and-sidechain.md) | 处理节点重新建模与侧链（Sidechain）架构计划 | 已实施（部分）（2026-12-12，基线 main @ 3ee39f14；2026-12-22 复核）：S0、S1、S2、S3a、S3b、S3c-1、S3c-2 与 S4a–S4c 已并入 main；S3c-3 落到底层有效检测源观测（#272）、公共分段控件与 Ducker Inspector 的 Audition / HPF / LPF / Stereo Link 控件，有效来源已用于工作点 / GR 着色；Compressor / Gate / Limiter / Expander 仍无 Inspector 侧链面板、文字来源显示与试听徽标，退出条件未满足；S5 验收矩阵已迁入 docs/validation/sidechain.md，已合入部分 2026-12-25（基线 main @ 606dd2a8）实机验收通过，随 S3c-3 的 Inspector UI 待合入后复验 | 2026-12-25 |
| [28](28-media-playlist.md) | 媒体播放列表节点：把本地音频文件当信号源 | 已实施（含 2026-12-12 迭代二的卡片改版与曲内定位，以及同日两轮实机反馈的修复；2026-12-22 复核：#303=2a05e35e 已将控制侧播放管线抽为 `crates/audio/moiren-media`）；便携门禁以 CI 为准（PR #253）；用户实机验收已通过（2026-12-25，基线 main @ 606dd2a8） | 2026-12-25 |

子目录：`screenshots/`（截图与测量证据，各子目录的生成方式见其 README，范本
[screenshots/application/README.md](screenshots/application/README.md)）、`evidence/`。
设计文档与审计记录（`docs/audit/`）均为记录，不是现行验证；现行规则见
[docs/development/README.md](../development/README.md)。
