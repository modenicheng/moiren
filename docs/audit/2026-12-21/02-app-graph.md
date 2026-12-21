# 02 app-graph 重构审查

状态：只读审计，基线 main @ 625365bd（2026-12-21）
范围：`crates/moiren-app/src/ui/pages/graph/**` + 模块头 `crates/moiren-app/src/ui/pages/graph.rs`；80 文件 / 44,891 行（生产 27,491 / 测试 17,400；任务书口径 79 文件 / 44.1K 未计入 `graph.rs`）

## 结论（≤10 行）

graph 子树（44.9K 行，其中测试 17.4K）是 app 内最大也最成熟的子系统。整体判断：**分层是真实的、内聚度高于任务书预期，"拆"的主要收益在目录组织而非模块边界**。

1. `NodeKind` 未被复制成 N 份卡片：`graph_canvas_view/nodes/` 按"卡片骨架 + 能力面"组合（meters/media/recording/chips/…），每 kind 的投影集中在 `graph_canvas.rs::positioned` 一处。这是本子系统做得最对的决定之一。
2. 缓存设计（`ControlsKey` → `WorldCache` → 热层）语义清晰、注释即证据；`ControlsKey::new` 在 observer effect 而非每帧运行，我核实后**未发现**每帧重投影或全量重建问题。
3. 真正值得动的是三件：`tests/` 媒体夹具复制 9 份；`media` 特性簇 ~5.6K 行平铺 11 文件应做目录分组；平台会话模型（`EndpointSessions`）投影半途而废（写路径已投影、读路径直通）。
4. 已缓做的 F-1（shell 上帝状态）继续恶化：`impl StudioShell` 现为 19 文件 / 22 块；graph 页贡献 5 文件，并在 shell 上持有 3 个 facet（`Selection` / `GraphInteractionState` / `GraphViewState`，合计 54 字段）。本报告给出量化边界供未来方向 C 使用。
5. 无生产 `eprintln!`/`#[allow]`；用户文本走 `t!`。测试文件规模与 12-10 基线持平（6222 / 3390），未再增长。

## 1. 规模与拆分评估

统计口径：原始行数（含空行），80 文件 = 任务书的 79 + 模块头 `pages/graph.rs`（任务书口径漏掉了它）。生产 27,491 / 测试 17,400。

| 模块簇 | 行数（生产） | 文件 | 职责 | 内聚度 | 主要被谁 use |
|---|---|---|---|---|---|
| 模块头 `graph.rs` | 819 | 1 | 页面状态类型 + shell 扩展方法 + `page()` 装配 | 中（三种职责） | shell、pages/mod |
| 页面装配 `page.rs` | 1287 | 1 | 缓存键 `ControlsKey`、`WorldCache`、`GraphViewState`、热层 paint | 高 | shell（GraphPanelHost）、graph.rs |
| 交互 `interactions.rs` | 1356 | 1 | 27 个回调 builder + 手势分支 | 高 | graph.rs |
| 库 `library.rs` | 1368 | 1 | 节点目录/插件浏览器 + 待生成 spawn + shell 扩展 | 中 | graph.rs、shell sidebar |
| 画布模型 `graph_canvas.rs` + `graph_canvas/`（除 tests） | 4,584 | 9 | 世界投影、布局、命中、相机、旋钮绘制 | 高 | view、page、interactions |
| 画布视图 `graph_canvas_view.rs` + `nodes/`（除 applications、media_tests） | 4,305 | 13 | 绘制（缓存层 + 热层共享 paint 函数） | 高 | page、tests |
| 媒体卡簇 `media_*` ×9 + `playlist_menu` + `node_inspector/media_controls.rs` | 5,591 | 11 | 媒体播放列表卡：模型、手势、热层、工具提示、滚动条、确认、inspector | 高（簇内） / 低（簇间） | page、graph.rs、shell |
| 应用行簇 `virtual_apps.rs` + `nodes/applications.rs` | 1,564 | 2 | VAD 应用行投影、手势、绘制 | 高 | page、view、frame |
| 节点目录 `node_catalog.rs` | 495 | 1 | 模板 / kind 的图标色调标题单一注册表 | 高 | canvas、library、inspector |
| 绑定 `binding_choices.rs` + `binding_menu.rs` | 865 | 2 | source/sink 选择行单一来源 | 高 | chip 菜单、inspector |
| inspector `node_inspector.rs` + 5 子模块 + `eq_editor` + `headline` + `inspector_plots` | 3,911 | 9 | 每类节点参数编辑区 | 高 | node_inspector.rs 汇总 |
| VAD 会话面板 `vad_sessions.rs` | 287 | 1 | 设备面板 + 行滑杆 | 高 | 矩阵页复用 `device_panel` |
| 其余（arrange/scroll/context_menu/card_fader/chip_menu/spectrum_controls） | 1,019 | 6 | 单一功能小模块 | 高 | — |
| 测试 `tests.rs` + `tests/` + `graph_canvas/tests.rs` + 各 `*_tests.rs` | 17,400 | 22 | 验收 + 布局/命中单测 | 中（夹具重复） | — |

行数为原始行数（含空行），分簇汇总与合计 27,491 间有 ≤0.2% 读数舍入差。

### 是否过大、怎么拆

**不该拆 crate、不该按 NodeKind 拆文件。** 页面拆独立 crate 已由 owner 拍板缓做，且本子树对 `StudioShell` facet 的读写密度（见 02-4）使任何跨 crate 拆分都要先过 facet 归属这一关——这与已登记的方向 C 是同一个前置。按 NodeKind 拆卡片是任务书里的假设，实际代码已经用能力标志组合避免了它，无需再做。

**值得做的模块级重组只有两档：**

- **目录分组（推荐，纯移动）**：`graph.rs` 的模块声明已有 27 行 `mod`/`pub use`（graph.rs:7-57）。媒体簇（11 文件 5,591 行）移入 `media/` 子目录、应用行簇移入 `applications/`（或并入 view 侧），模块头可缩到约 10 行，"媒体卡的所有面"从散在 3 个目录变成一个可导航单元。代价：一次性的 `mod` 路径调整 + `super::` 改写，无行为变化。收益随媒体功能继续生长而放大——它已是子树内最大特性簇，还在加文件（`media_clear`/`media_drop`/`media_tooltip` 都是近期形态）。
- **模块头瘦身（中优先）**：`graph.rs` 同时承担状态类型定义、`impl StudioShell`（10 个方法）和 `page()` 装配。至少把 `GraphInteractionState`/`Selection` 及其手势类型（graph.rs:59-158）挪进 `interactions.rs` 或独立 `gestures.rs`——它们只被手势代码与键比较消费。这为未来方向 C（facet 重组）准备落点，但不移动任何 facet 所有权。

**分步计划（若采纳目录分组）**：① 建 `media/` 并移动 10 个 media 文件（`media_controls` 留 inspector），改 `graph.rs` 声明；② `virtual_apps.rs` + `nodes/applications.rs` 保持原位（只有 2 文件，收益不足）；③ 同步移动对应 `tests/media_*.rs`，借机抽共享夹具（见 02-2）。

### 模块依赖图（实际 `use` 边）

名义分层是 页面壳（graph.rs/page.rs）→ 画布模型（graph_canvas）→ 视图（graph_canvas_view）→ 节点面（nodes/*），页面级手势/投影模块（interactions、virtual_apps、media_*、library）挂在页面壳旁。实际存在两条反向边形成环（详见 02-6）：

- `graph_canvas/frame.rs:416` → `graph_canvas_view`（`card_clip_hit`），而 view → canvas 全量类型导入；
- `graph_canvas/frame.rs:32/412` → `virtual_apps`（`RowControl`/`hit_row`），而 virtual_apps → canvas 布局类型。

其余方向一致：`interactions.rs` → canvas/view（回调签名）；`library.rs` → node_catalog/service presentation；`node_inspector.rs` → eq_editor/headline/binding_choices/vad_sessions（inspector 汇总点）；`nodes/` 内部是枢纽星型——`card.rs:11-20` 汇集各能力面 paint，各面 → `shared.rs`（Label/Paint 工具），`dial.rs:10` → `meters.rs`（fader clip）、`applications.rs:17/84` → `dial`/`meters`，无环。总体：**除 02-6 两条边外，目录结构与依赖方向一致**。

## 2. 发现清单（按优先级排序，≤12 条）

### 02-1 media 特性簇平铺 11 文件 ~5.6K 行 — [P2] · [架构] · [proven]
- **证据**：`graph.rs:7-57`（27 行平铺模块声明）；`media_live.rs` 1538 行、`media_tooltip.rs` 621、`media_card.rs` 577、`media_drag.rs` 527、`node_inspector/media_controls.rs` 898 等；crate 指南亦把它们列为一个单元（`docs/development/crates/moiren-app.md:16`："the canvas-drawn media playlist card and its inspector section … one set of layout constants"）。
- **问题**：媒体是子树内最大特性（约占生产行数 18%），其文件横跨页面根、`node_inspector/` 两个目录；owner 的动机"有的 crate 太大"在此的具体形态就是"这一个特性找不到边界"。每加一个媒体行为要在 3 个目录各放一个文件。
- **建议**：目录分组为 `graph/media/`（纯移动 10 文件 4,693 行：`media_card`/`media_live`/`media_drag`/`media_drop`/`media_hover`/`media_clear`/`media_seek`/`media_scrollbar`/`media_tooltip`/`playlist_menu`），`node_inspector/media_controls.rs` 保持原位（它属于 inspector 面）。不做内部重构，不合并文件。
- **工作量**：S–M；**风险**：低（移动 + `mod` 声明调整，编译器兜底）。

### 02-2 tests/ 媒体夹具复制 9 份 — [P2] · [测试] · [proven]
- **证据**：`media_card` fixture 定义于 `tests/media_scrollbar.rs:8`、`tests/media_card.rs:102`、`tests/media_seek.rs:76`、`tests/media_clear.rs:68`、`tests/media_live.rs:17`、`tests/media_cover.rs:16`、`tests/media_drag.rs:19`、`tests/media_drop.rs:17`、`tests/media_import.rs:23`（签名略异，主体同构）；`media_layout` 字节级相同至少 5 份（`media_scrollbar.rs:64`、`media_card.rs:127` 等）；`place_at` 6 份（`media_card.rs:87` 等）；`press`/`drag_to`/`up` 三件套 4 份（`media_scrollbar.rs:94-105`、`media_seek.rs:264-273`、`media_card.rs:417-426`、`media_fader.rs:130-139`）。已核对 `media_scrollbar.rs:8-59` 与 `media_card.rs:102-123`：同为 `test_shell → resize 1440×900 → 关侧栏/inspector → settle_panels → add_node(MediaPlaylist) → place(700,400) → 造 tracks`。
- **问题**：媒体夹具是本子树测试的公共前提；每改一次卡片的定位/构造约定要同步 9 处。这也是 X5"巨型测试持续增长"的增重来源之一。
- **建议**：抽 `graph/tests/media_harness.rs`（与现有子模块平级，`pub(super)`），提供 `media_card(cx, tracks)`、`media_layout`、`place_at`、`press/drag_to/up`；各模块 `use super::media_harness::*`。crate 指南已有"新测试组一个子模块文件"的先例（`tests/plugins.rs`），harness 是它的自然延伸。不做：不统一 8 个签名差异（有的要 gain 卡、有的注入 generation），harness 收敛最大公约数即可。
- **工作量**：M；**风险**：低。

### 02-3 平台会话模型投影半途而废 — [P3] · [架构] · [proven]
- **证据**：写路径已投影：`crates/app/moiren-service/src/service/model.rs:68-70` 把 `MoveStatus/MoveFailure` 重命名导出为 `VadApplicationMoveStatus/Failure`，请求体 `VadApplicationWrite` 是自有类型；读路径直通：`moiren-service/src/service/vad_sessions.rs:10` `pub type SessionSnapshot = Arc<BTreeMap<String, EndpointSessions>>`，UI 4 个生产文件直接 `use moiren_windows_audio::session_mixer::{ApplicationSession, ApplicationIcon, SessionRowKind, ApplicationMeter, EndpointSessions}`（`virtual_apps.rs:11`、`vad_sessions.rs:24/40/177/179`、`graph_canvas_view/nodes/applications.rs:14`、`nodes/shared.rs:13`），且 `moiren-app/Cargo.toml` 直接依赖 `moiren-windows-audio`。
- **问题**：消费面几乎覆盖 `ApplicationSession` 全部 12 个字段（key/kind/name/icon/instances/active/can_move/meter/volume/mixed/muted/generation）——投影层会是近 1:1 镜像。三层分离规则只约束 core/engine 公共契约，service→UI 直通不违规；但"写路径投影、读路径别名"的混合态没有文档说明，读者无法判断是有意豁免还是遗漏。
- **建议**：二选一，不新造层：a) 在 `moiren-service` 模型里把 `SessionSnapshot` 的 re-export 显式化（与 `VadApplicationMoveStatus` 同款改名导出），UI 改从 `crate::service` 取类型，平台 crate 依赖收敛到 service——半天工作量，收益是 UI 编译不再触达平台 crate；b) 在 crate 指南记一句"会话快照类型有意直通"，消灭歧义。**不推荐** app-model 建平行结构体：12 字段镜像 + 两处漂移风险 > 收益。
- **工作量**：S（a）或 XS（b）；**风险**：低。

### 02-4 F-1 现状量化：graph 页在 shell 上的占用面 — [P2] · [架构] · [proven]（证据更新，非新提议）
- **证据**：`impl StudioShell` 全 ui/ 19 文件 22 块（12-10 审计口径 16 文件），其中本分片 5 块：`graph.rs:160`（10 方法：apply_box_select/commit_node_drag/begin_pointer_session/cancel_active_gesture/clear_canvas_selection/arrange_graph/select_single_node/reveal_node/begin_node_rename/delete_graph_selection）、`media_card.rs:558`、`library.rs:1149`、`node_inspector.rs:437`、`node_inspector/media_controls.rs:763`。graph 页在 shell 上持有的 facet：`shell.selection: graph::Selection`（3 字段）、`shell.graph_gestures: graph::GraphInteractionState`（15 字段，12 个 Option 槽）、`shell.graph_view: graph::page::GraphViewState`（36 字段含 1 个 cfg 字段，`page.rs:297-383`）。`page.rs` 对 shell 的访问：字段 67 次 / 8 个 facet（graph_view 21、state 13、graph_gestures 11、metering 7、trace 6、selection 5、chrome 3、preferences 1），方法 13 次 / 8 个；装配回调 27 个（`graph.rs:649-687` `CanvasCallbacks` 字段逐一 builder）。`ControlsKey` 25 字段（`page.rs:61-120`）。
- **问题**：owner 已拍板方向 B/C 缓做，此处只补证据：facet 字段数与访问密度说明未来重组的**最小边界**应该按 facet 而非按文件——`GraphViewState` 的 36 字段里，媒体组 8 个（media_scroll/hovered_media/media_handle_fade/media_clear_confirm/media_drop/media_tooltip/media_tooltip_overlay/media_import_dialog）、菜单组 5 个、缓存组 7 个，天然分成可搬走的组；`GraphInteractionState` 的 12 个 Option 槽是同一互斥状态机的手动展开（见 02-5）。
- **建议**：不动代码。未来方向 C 启动时的边界建议：以 `GraphViewState` 字段分组为切分单位，先搬媒体组（与 02-1 目录分组同批），`ControlsKey` 随迁。明确不做：不新增跨页抽象。
- **工作量**：—（记录）；**风险**：—。

### 02-5 GraphInteractionState：12 个 Option 手势槽的互斥靠 4 处手动清单维持 — [P3] · [可维护] · [proven]
- **证据**：`graph.rs:237-261` `begin_pointer_session`、`graph.rs:275-312` `cancel_active_gesture` 各自逐字段清空；`shell.rs:1024-1037` `drag_active()` 逐一 `is_some()`；`ControlsKey`（`page.rs:143-155`）再逐一读身份。新增一个手势要同步 ≥4 处清单——`media_seek::Gesture` 与 `media_card::Gesture` 已经走了这条路（`graph.rs:91-96` 各占一槽 + cancel/begin/active/key 各一行）。
- **问题**：互斥性只存在于约定里（注释声明"手势互斥"），类型不保证；漏掉一处清单的具体故障形态是已注释过的"stale rubber band / DRAG frame demand 卡死"（`graph.rs:263-274` 的长注释即为此类故障的修复记录）。
- **建议**：归入已缓做的方向 C 一并考虑，不单独排期。未来形态：`enum ActiveGesture { NodeDrag(..), Connection(..), Knob(..), Media(media_card::Gesture), Seek(media_seek::Gesture), Pan, Band(..) }` 单字段，`take()` 天然互斥；`drag_active()` 变 `is_some()`。代价：interactions.rs 全部分支改 match，一次性 ~1-2 天。明确不做：现在就改（与缓做裁决冲突，收益也不足以单独开工）。
- **工作量**：M（未来）；**风险**：中（手势路径回归面大，需靠现有 gesture 测试群兜底）。

### 02-6 两个模块环：graph_canvas ↔ graph_canvas_view、graph_canvas/frame ↔ virtual_apps — [P3] · [架构] · [proven]
- **证据**：反向边一：`graph_canvas/frame.rs:416` `super::super::graph_canvas_view::card_clip_hit(...)`，而 `graph_canvas_view.rs:10-14` 全量导入 canvas 类型——两模块互引。反向边二：`frame.rs:32` `control: super::super::virtual_apps::RowControl`、`frame.rs:412` `use super::super::virtual_apps::hit_row`，而 `virtual_apps.rs:3` `use super::graph_canvas::{ApplicationRowLayout, CanvasFrame, FaderAxis}`——canvas 命中层与页面手势层互引。
- **问题**：环的成因是两个纯几何函数放错了层：`fader_clip_bounds`（`graph_canvas_view/nodes/meters.rs:11-29`，只依赖 theme 常量与 `FaderAxis`）和 `card_clip_hit`（同文件 129 行）是 bounds 判定，却在绘制层；`RowControl`/`hit_row`（`virtual_apps.rs:104-155`）是 `ApplicationRowLayout` 上的纯命中判定，却在页面层。结果：`graph_canvas`（名义上的底层模型）向上依赖 view 与 page 层，"画布模型 → 视图 → 页面"的分层叙述对应用行与 meter 灯不成立，新人放置新 hit 逻辑时无层可循。
- **建议**：把 4 个符号下沉——`RowControl`、`hit_row`、`fader_clip_bounds`、`card_clip_hit` 移入 `graph_canvas`（`layout.rs` 或新 `hits.rs`），`virtual_apps` 与 `nodes/meters.rs` 改为导入。此后画布子树依赖严格单向 view→canvas。明确不做：不合并模块，不改 hit 行为。
- **工作量**：S；**风险**：低（纯移动，`graph_canvas/tests.rs:82/1395/2319` 已有针对这些函数的测试）。

### 02-7 tests.rs 7 处裸 `std::thread::sleep`（3 处 900 ms）— [P3] · [测试] · [proven]
- **证据**：`tests.rs:2788`、`:2917`（后随 `:2927` sleep(20ms)、`:2941` sleep(30ms)）、`:3090`（各 900 ms，注释"let them settle before measuring"）；`tests.rs:5821-5833` `pump_until_application_rest` 以 sleep(16ms) 轮询（可接受的 deadline 形态）；`:5866` sleep(20ms)。`docs/development/app-ui.md:45` 规定"时序断言用 deadline/轮询，不用裸 sleep"。
- **问题**：900 ms 是"等面板弹簧/弹道衰减"的墙钟近似——机器慢时可能不够（flaky），机器快时纯浪费（3 处 ≈ 每次全量测试 +2.7 s）。仓库自己的 `ui_capture` harness 已示范了替代：等待"连续探测帧一致"而非固定 sleep（`docs/development/crates/moiren-app.md:51`）。
- **建议**：把 900 ms 换成"连续 N 帧无 notify / trace 计数不变"的探测循环（测试内已有 `trace.graph_frames`、`settle_panels` 可复用）；sleep(20/30ms) 的相邻帧采样改为 deadline 循环。**unverified**：弹道衰减类断言是否都能用探测帧等价替代——涉及 `meters_in_motion` 的墙钟行为，需作者确认后逐个改。
- **工作量**：M；**风险**：中（改错会把真实回归变成假绿）。

### 02-8 `NodeTemplate::icon()` 与 `kind_icon()` 重复同一映射 — [P3] · [简洁] · [proven]
- **证据**：`node_catalog.rs:129-160` `kind_icon(kind, source_class)` 与 `node_catalog.rs:297-321` `NodeTemplate::icon()` 逐项比对：21 个模板的图标与 `kind_icon(self.kind().unwrap(), self.source_class())` 的结果完全一致（Input→mic/Physical、VirtualDevice→repeat/Virtual、Tone→wave/Tone、Output→speaker/Sink、Expander→arrows-horizontal/Pan 等），无一例外。
- **问题**：同一映射维护两份，新增 kind 或换图标要改两处 match；漂移的可见症状是"库里图标与画布卡片不一致"。
- **建议**：`NodeTemplate::icon()` 改为 `self.kind().map(|kind| kind_icon(kind, self.source_class())).unwrap_or("sliders")`（Plugin 有 kind，此 fallback 实际不可达，可改为 expect 或保留文档注释）。标题同理可部分收敛：`kind_title` 的文档（`node_catalog.rs:89-94`）已声明"措辞跟随模板标题"，但只对 Source/Sink/Plugin 有意不同，其余 17 项可加一个"一致性测试"锁住或直接改为推导 + 三项例外表。**只做 icon 推导；title 保持显式**（模板名是有意的营销措辞）。
- **工作量**：S；**风险**：低。

### 02-9 `matches_in` 硬编码中文搜索别名 — [P3] · [简洁] · [proven]
- **证据**：`node_catalog.rs:337-341`：
```rust
let aliases: &[&str] = match self {
    Self::Input => &["麦克风", "microphone"],
    Self::Bus => &["总线", "mix bus"],
    _ => &[],
};
```
- **问题**：用户可见的搜索行为（中文 UI 下搜"麦克风"命中 Input）依赖源码内硬编码词表，绕过了 `locales/zh-CN.yml` 单一事实源；改中文译名时这里不会跟着改（ledger 只守 `t!` 键）。且只有 2 个模板有别名，其余模板的中文搜索完全依赖 `t!(title)` 命中——Input 的译名若不含"麦克风"就搜不到。
- **建议**：别名进 locale 键（如 `search.aliases.input`）或直接保证 zh-CN 的 `Input`/`Mix bus` 译名包含常用词后删除别名单。方向 a 更稳：在 zh-CN.yml 加一组 `library_alias.*` 键，`matches_in` 用 `t!` 取。
- **工作量**：S；**风险**：低。

### 02-10 热层绘制循环内逐节点 clone `AppSnapshot` — [P3] · [性能] · [proven]
- **证据**：`page.rs:1033-1034`（`paint_graph_meter_frame`，逐显示帧、逐 virtual_fader 卡）：
```rust
if layout.virtual_fader {
    let snapshot = shell.state.read(cx).snapshot.clone();
```
`page.rs:631`（`paint_dragged_entities`，拖拽帧逐 virtual_fader 卡）；`page.rs:924`（`paint_app_interaction`，每帧一次）。`AppSnapshot` 含 8 个 Arc 字段但还有 4 个 `Vec` 与 1 个 `BTreeMap`（`moiren-service/src/service/model.rs:271-327`），clone 每次 5+ 次堆分配。
- **问题**：meter 动画帧率下每个 virtual_fader 卡每帧 clone 一份快照；典型 1-2 张卡时成本小但完全可免——clone 只因 `paint_applications` 需要 `&AppSnapshot` 而借用无法跨 `shell.graph_view.shapes.borrow_mut()` 存活，提到循环外一次即可，语义不变。
- **建议**：三处 clone 提升到各自 paint 函数入口（循环外）；`paint_dragged_entities` 同样处理。不做结构性改动（不改 paint 签名）。
- **工作量**：S；**风险**：低。

## 3. 做得好、应保持的（≤5 条，带证据）

1. **能力标志组合消灭了 per-kind 卡片复制**。`CanvasNode` 用 knobs/chip/matrix/curve/spectrum/media/recording/virtual_fader 等能力字段描述一张卡（`graph_canvas.rs:551-644` 集中投影，如 `card.gain_reduction = matches!(kind, Compressor|Gate|Expander|Ducker|Limiter)`），`nodes/card.rs:243` `paint_node` 按能力绘制统一骨架。每 kind 的 UI 投影只在 canvas 一处 + inspector 一处，`NodeKind` 新变体的 UI 面收敛在少数穷尽 match（canvas/inspector/plots/catalog）。请保持"新能力进 `CanvasNode`，不加 kind 分支到 paint"的路线。
2. **缓存键捕获放在 observer effect 而非 render**（`shell/panel.rs:160-178`）：键比较在通知效应里做，避免"owner 每次 publish 都先作废缓存视图"的陷阱，注释把原因写成了规范。配合 `page.rs:207-216` `WorldCache` 的"每个键输入必是 ControlsKey 输入"不变量与 `world_builds` 测试计数器（`page.rs:359-362`，`tests.rs:4988` 断言 gesture 帧零重投影），性能契约是可验证的。保持。
3. **双表面单一来源**：`binding_choices.rs:1-12` 让 chip 菜单与 inspector 的 source/sink 选择行共用一份 entries + `submit`，注释明确"两表面不再漂移"；`node_catalog.rs:70-73` 把 kind 图标/色调收进"单一 presentation registry"（issue #122）。保持。
4. **显示率计算有真缓存**：`eq_editor.rs:567-622` `EqResponseCache` 以 node/settings/sample_rate/selection 为键，避免每帧重建 biquad；文件头声明 "The engine owns the response math"（`eq_editor.rs:1`），DSP 数学留在 app-model/engine，UI 只缓存与画。`page.rs:1213-1230` `copy_spectrum` 用单一 scratch 缓冲避免每帧双分配。保持。
5. **布局平移用穷举字段清单换取编译期安全**：`layout.rs:969-973` `NodeLayout::translated` 逐字段列出的注释解释了为什么不用宏——"a layout field added later cannot silently escape the drag offset"，缺字段直接编译失败。~350 行样板是买来的正确性，不是债务；不要改宏。

## 4. 已知项现状（只写有变化的；没有就写"无变化"）

- **F-1（StudioShell 上帝状态）：恶化，有新数字**。`impl StudioShell` 16 文件 → 19 文件 / 22 块；graph 分片贡献 5 块（`graph.rs:160`、`media_card.rs:558`、`library.rs:1149`、`node_inspector.rs:437`、`node_inspector/media_controls.rs:763`），并在 shell 上新增/持有 3 个 facet（`Selection` 3 字段、`GraphInteractionState` 15 字段、`GraphViewState` 36 字段，见 `shell.rs:296/311/312`）。方向 B 在 graph 页事实上已大幅发生（impl 已在页面模块内），未来方向 C 的可用边界见 02-4/02-5。
- **X5（巨型内联测试）：规模持平，增长机制有新证据**。`tests.rs` 6222 行、`graph_canvas/tests.rs` 3390 行，与 12-10 口径一致，未再增长。新证据：`tests/` 已按 crate 指南切成 16 个主题文件（`tests.rs:18-35`），但媒体夹具在 9 个文件间复制（02-2），这是下一轮增长的机制——抽 harness 比继续拆文件更能止血。
- **F-2（生产 eprintln）：本分片无变化**。graph 分片生产代码 0 处 `eprintln!`/`println!`；仅测试模块 `tests.rs:4820/4872` 2 处（test-only 文件，按其内容属诊断输出，不计入 F-2 口径）。

## 5. 未覆盖 / 未核实

- 只读审计：未运行 cargo build/test/clippy（任务约束），所有结论来自静态阅读与行数统计。
- 未逐行审：`graph_canvas_view.rs:314-638`（paint_canvas_layer）与 `:739-1226`（builder 尾段）只核了签名与结构；`media_tooltip.rs`(621)、`node_inspector/{plugins,recorder_controls,media_controls}.rs`、`media_{drag,drop,hover,clear,seek,scrollbar}.rs` 只核了导出面、行数与测试夹具；`headline.rs`、`inspector_plots.rs`、`scroll.rs`、`arrange.rs` 仅跳读。
- `CanvasWorld::positioned` 的深度计算逐节点全边扫描（`graph_canvas.rs:510-518`，O(N·E)）与 wire 构建的线性查找：已核实仅逐重建运行且有 `WorldCache` 兜底，图规模（几十节点）下不构成成本，未列发现；若图规模进入数百节点需回看。
- `ControlsKey` 与 `WorldCache` 两份键表的超集关系（`page.rs:207-216` 注释声明）无编译器保障，新增输入要人工双写——当前 8 个共享字段都同步着，未列发现；未来方向 C 动 facet 时建议一并收敛为派生关系。
- 02-7 中"探测帧可替代 900 ms sleep"对弹道衰减类断言的等价性：**unverified**，需测试作者确认。

