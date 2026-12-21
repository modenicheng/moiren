# 01 app-shell-infra 重构审查

状态：只读审计，基线 main @ 625365bd（2026-12-21）
范围：`crates/moiren-app/src/*.rs`（lib/main/system/console/i18n_guards 等）、`src/ui/*.rs` 直属文件、`src/ui/monitoring/`、`src/ui/presentation/`、`src/ui/state/`、`src/ui/widgets/`、`src/ui/shell/`（含 `capture/`、`project/`、`sidebar/`、`status/`、`tray_mixer/`、`performance/`）。不含 `src/ui/pages/**`（另一分片）。
规模：63 文件 / 33,557 行。其中：具名测试文件 ~5,230 行（`tests.rs`/`*_tests.rs`），内联 `#[cfg(test)] mod tests` ~4,750 行，gpui-test/ui-profiler 门内 harness（`capture.rs` 系列、`test_harness.rs`、`performance.rs`）~3,180 行，其余生产代码 ~20,400 行。

## 结论（≤10 行）

- 本分片整体质量高：实时安全、可观测订阅生命周期、两层组件模型（panel/hot）、编辑内核都做得干净，没有发现 RT 违规或热路径分配问题。
- `moiren-app` 不需要拆 crate：UI 层与 service/project/engine 类型交织，拆出去只会把耦合变成 `pub` 面。真正的问题是**文件级**的：三个超大文件（`capture.rs` 2419、`shell/tests.rs` 3100、`shell.rs` 1839）各有明确、低风险的拆分边界。
- F-1（StudioShell 上帝状态）现状比 12-10 审计时**更大**：`impl StudioShell` 从 16 文件增长到 **19 文件 / 22 个 impl 块 / 146 个方法**。facet 化已完成约六成（13 个 facet 结构体），剩余证据已量化在 §1，供未来统一重构使用。
- `capture.rs` 是 dev-only 截图 harness（gpui-test 门内），不是生产代码；但 fixture/场景/runner 三种职责混在一个文件、`run_ui_capture` 单函数 ~950 行，值得按既有子模块风格拆分。
- 发现 8 条（P2×4、P3×4），无 P1：没有正确性或实时安全风险。

## 1. 规模与拆分评估

### 1.1 模块表

| 模块 | 行数 | 文件 | 一句话职责 | 内聚度 | 对外耦合（被谁 use） |
|---|---|---|---|---|---|
| `src/` 根 | 2,265 | 6 | CLI 入口、OfflineApp 示例、OS 采样（`system.rs`）、i18n 守卫（test-only） | 高 | `system` 被 `monitoring/perf`、`shell/status` use；`i18n_guards` 是 `#[cfg(test)]` |
| `ui/` 直属 | 7,405 | 12 | 模块图根、编辑内核（`editors.rs`）、监控根（`monitoring.rs`）、文本投影（`presentation.rs`）、shell 定义（`shell.rs` 1,839） | 中 | 全 crate 的枢纽；`shell.rs` 被 pages/shell 子模块 `use super::*` 依赖 |
| `ui/shell/` | 16,214 | 28 | 窗口宿主：desktop/poll、chrome、cached panel、hot layer、autosave、project IO、sidebar、status、tray、capture harness | 中（见下） | 被 pages、`ui/editors`、`ui/monitoring/observation` use |
| `ui/monitoring/` | 4,952 | 9 | 订阅表、电平/频谱投影、ballistics、runtime/perf 模型 | 高 | 被 `UiState`、shell、pages（经 shell 转出口）use |
| `ui/state/` | 526 | 2 | 仅 `state.rs` 的测试（`tests.rs`/`transport_tests.rs`） | 高 | `#[cfg(test)]` |
| `ui/widgets/` | 1,826 | 5 | 本地控件（plot/meters/rotary）+ kit 转出口 + `ActionAssets` 字体/图标 | 高 | 被 pages、shell、editors use |
| `ui/presentation/` | 369 | 1 | 插件扫描阶段的文本投影 | 高 | 被 `shell/status` use |

### 1.2 是否过大、该不该拆

**crate 级：不拆。** 依赖方向是单向的（ui → service/project/engine/i18n/ui-kit），没有平台类型泄漏进公共契约；拆出 `moiren-app-shell` 之类只会迫使 shell 的 24 个字段全部 `pub(crate)` 跨 crate 化，失去 `pub(super)` 的收窄能力。仓库 owner 的"有的 crate 太大了"在本分片的答案落在**文件级**：

1. **`shell/capture.rs`（2,419 行）— 建议拆，代价 S。** 职责构成已核实（`capture.rs:1` "Developer-only capture of the production shell"）：① 服务 fixture（`meter_service`、`CaptureCatalog`、`audio_recovery_fixture`、`capture_eq`、媒体 fixture，~970 行）；② 场景脚本（`media_scenes` 1027-1371，346 行）；③ 探针与 settle 机制（`echo_probe`、`sweep_fader`/`sweep_frame`、`settle`、`await_catalog`，~380 行）；④ `run_ui_capture` 主 runner（1373-2419，单 async 块 ~950 行内联 25+ 个镜头）。四种职责边界清晰、彼此只通过 `capture`/`settle` 闭包交互，拆成 `capture/{fixtures.rs, scenes_media.rs, scenes_pages.rs, probes.rs, mod.rs(run)}` 是纯移动（全部已在 `#[cfg(feature = "gpui-test")]` 门内，`shell.rs:1400-1401`），`use super::*` 不变。收益：加新镜头不再往 2,400 行文件尾部堆；diff/评审粒度恢复。
2. **`shell/tests.rs`（3,100 行，43 个 `#[gpui_kit::test]`）— 建议拆，代价 S。** 一个文件平铺混了 ≥5 个主题：poll/可见性（447-702）、偏好/退出（703-920）、settings（958-1677）、undo/编辑器焦点（1678-2246）、statusbar/库（2284-3100）。crate 指南（`docs/development/crates/moiren-app.md` §Contracts "Where new tests go"）已规定新主题组放 `tests/<theme>.rs`，且本 crate 有三个现成先例（`project/tests.rs`、`sidebar/tests.rs`、`tray_mixer/tests.rs`）。拆成 `shell/tests/{poll,preferences,settings,undo,statusbar}.rs` 是纯移动。
3. **`shell.rs`（1,839 行）— 部分拆，随 F-1 统一重构做，不单独立即执行。** 见 1.3。
4. **`monitoring.rs`（1,419 行）— 建议拆测试与 legacy 路径，代价 S。** 见发现 01-8。

**不建议拆**：`editors.rs`（1,429 行）虽大但高度内聚——它是全 crate 唯一的 slider/click-to-type 内核，135 行测试是纯逻辑单测；拆掉只会让"每面一个步进函数"的防漂移设计（`editors.rs:1-13` 模块文档）失效。`monitoring/spectrum.rs`（1,520 行，668 行测试）同理：投影数学 + 订阅 payload 是一件事。`presentation.rs`（1,014 行，243 行测试）是纯文本投影函数集，条目式组织，无需动。

### 1.3 StudioShell：字段清单与 impl 块清单（F-1 量化证据，供未来统一重构）

**字段清单**（`shell.rs:293-376`，24 个字段）。facet 结构体（13 个）：
`chrome: ShellChrome`（17 字段，`chrome.rs:260-292`，含 status 面板状态机 6 字段 + perf 模型）、`metering: MeteringInfra`（10 字段，`shell.rs:261-291`）、`settings: SettingsPageState`、`preferences: PreferenceStore`、`autosave: Autosave`、`devices: DevicesPageState`、`project_io: ProjectIo`、`graph_gestures: GraphInteractionState`、`graph_view: GraphViewState`（30+ 字段）、`matrix: MatrixPageState`、`inspector: InspectorState`（18 字段，`sidebar.rs:720-766`）、`library: LibraryState`（15 字段，`sidebar.rs:784-800`）、`mixer: MixerPageState`。
裸字段（9 个）：`state: Entity<UiState>`、`selection: graph::Selection`、`press: PressTracker`、`presentation: WindowPresentation`、`desktop: Option<WeakEntity<Desktop>>`、`window_state: WindowState`、`touchpad`（windows）、`trace`/`test_page`（gpui-test）。
**facet 化已完成约六成**：状态重组（方向 C）的"提取结构体"一步在 `inspector`/`library`/`project_io`/`devices`/`settings`/`mixer`/`graph_view` 上已落地。

**impl 块清单**（22 个块 / 19 文件 / 146 方法，按方法数排序；* 为本分片内）：

| 文件 | 块 | 方法数 | 管什么 |
|---|---|---|---|
| *`ui/shell.rs` | 3 | 35 | 构造/装配、pump tick、meter 泵、渲染根、页面切换、undo/redo、焦点 |
| *`ui/shell/status.rs` | 2 | 13 | status 面板状态机 + perf 采样任务 |
| *`ui/shell/project.rs` | 1 | 10 | 项目文档/保存/打开/恢复 |
| `ui/pages/settings/buffer.rs` | 1 | 12 | 缓冲编辑器 + probe |
| `ui/pages/settings/persistence.rs` | 1 | 12 | 偏好保存、录像设置 |
| *`ui/shell/plugin_actions.rs` | 1 | 7 | 插件扫描/导入动作 |
| *`ui/shell/autosave.rs` | 1 | 6 | 恢复自动保存轮询/写入 |
| `ui/pages/graph/library.rs` | 1 | 5 | 节点/插件生成 |
| `ui/pages/settings/transaction.rs` | 1 | 5 | 音频设置事务 |
| `ui/pages/graph.rs` | 1 | 10 | 画布手势/选择/重命名/删除 |
| `ui/pages/settings/model.rs` | 1 | 11 | settings 页开合、语言/密度等草稿 |
| `ui/pages/devices/exports.rs` | 1 | 3 | 导出控件同步 |
| `ui/pages/graph/node_inspector.rs` | 1 | 3 | 节点重命名 |
| *`ui/shell/sidebar.rs` | 1 | 4 | 危险操作两步确认 |
| `ui/pages/graph/node_inspector/media_controls.rs` | 1 | 4 | 播放列表重命名 |
| *`ui/monitoring/observation.rs` | 1 | 2 | 节点 meter 泵 + inspector 观测采样 |
| `ui/pages/inspector_dials.rs` | 1 | 2 | dial 提交/同步 |
| `ui/pages/mixer/model.rs`、`media_card.rs` | 2 | 2 | mixer 控件同步、媒体导入 |
| `ui/pages/settings/persistence.rs` 之外的尾差 | — | — | 合计核对：2+35+13+10+12+12+7+6+5+5+10+11+3+3+4+4+2+2+2 = 148−2（`status.rs` 两块计入 13）＝ 146 ✓ |

**直接字段触碰耦合点数**（`self.<field>`/`shell.<field>` 计数，不含测试）：本分片内 `sidebar.rs` 99 次×11 个字段、`project.rs` 69 次×11（其中 37 次是自己的 `project_io`）、`desktop.rs` 57 次×13、`status.rs` 46 次×3（集中在 `chrome`）、`autosave.rs` 39 次×7（跨 `graph_view`/`mixer`/`library` 读布局）、capture（dev harness）143 次×14。pages 侧 12 个文件的 impl 块同样直连字段。

**三套会话状态手工镜像（未来 facet 重组的核心证据）**：同一批布局事实（camera、`node_positions`、`mixer_order`、library 宽度、workspace 页）由三处各自手工采集/比对——
- `AutosaveStamp::capture`/`matches`（`autosave.rs:51-73`、`121-142`，9 项 ×2）；
- `PresentationSnapshot::capture`/`restore`（`desktop.rs:61-103`，16 项 ×2，hide-to-tray 用）;
- `project_document`（`project.rs:77-132`，持久化用）。
新增一个持久化布局 facet 需要同步改 5 个位置（capture+matches、capture+restore、document），漏一处即静默丢状态/autosave 误判无变化。这属于已缓做的方向 C，此处只登记证据；建议的重组边界是"一个 `SessionLayoutView` 读取器 + 三消费者"。

**缓存面板 key 的耦合面**：`InspectorKey` 单 key 40 字段（`sidebar.rs:105-157`），投影 10+ 个 facet；`LibraryKey`/`TrayKey`/`StatusbarKey` 类似。漏一个输入 = 面板冻结（`panel.rs:80-83` 文档已写明这是刻意权衡），现状没有防漏机制（测试靠逐例覆盖）。

### 1.4 `use super::*` 环境导入面

`shell.rs:8-28` 顶部一整块 `pub(crate) use`（gpui prelude、`gpui_kit::*`、`t`、pages 的 4 个页模块、widgets、service 类型）是 16 个 shell 子模块文件（`autosave`/`chrome`/`capture`/`desktop`/`controls`/`hot`/`fault_popover`/`panel`/`plugin_actions`/`project`/`sidebar`/`status`/`tray_mixer` + `status/panels`、`project/menu`、`capture/mixer_states`）的隐式 prelude——它们全部以 `use super::*;` 开头；整个 `ui` 树共 86 处。代码自身已有反例与理由：`shell.rs:26-28` "The shared slider/click-to-type editing kernel (private import: shell is a consumer, not a forwarding station, for it)"。这条转出口使 `shell.rs` 的 import 块成为全子树的单点依赖面：删一个 re-export 可能击穿不相关子模块，模块间真实依赖边不可见。收敛属于大范围机械改动（86 文件），**建议与 F-1 统一重构一并做，不单独排期**；边界建议：`shell.rs` 只保留 `shell.rs` 自身用到的 import，子模块直接 `use crate::ui::…` 定义处（`editors` 已示范）。

## 2. 发现清单（按优先级排序）

### 01-1 shell.rs 结构体上的孤儿文档注释堆 — [P2] · [可维护] · [proven]
- **证据**：`crates/moiren-app/src/ui/shell.rs:313-325`（13 行 doc 挂在 `matrix` 字段上）、`shell.rs:342-368`（27 行 doc 挂在 `desktop` 字段上）。
  ```rust
  /// Multi-selection on the graph canvas; `selected_node` is the primary
  /// (last-clicked) member that drives the inspector.
  /// Active rubber-band drag; see [`graph::SelectionDrag`].
  /// The open canvas context menu, over a node or the background.
  ...
  /// Active card-knob value drag: node, control, press y, press value.
  pub(crate) matrix: matrix::MatrixPageState,
  ```
  与
  ```rust
  /// The graph canvas's most recent projected frame, shared with the meter
  /// frame's overlay paint. ...
  /// Where the inspector's meter tracks sit; registered by the inspector's
  /// canvases each frame and read by the sidebar hot layer.
  /// Screen-space anchor of an active pan drag (window coordinates).
  ...
  pub(crate) desktop: Option<WeakEntity<desktop::Desktop>>,
  ```
- **问题**：这 40 行 doc 描述的是已经迁入 `graph_gestures`/`graph_view`/`metering`/`selection`/`press` 的 ~18 个字段（facet 化时注释没有随字段走），现在 Rust 把它们当作 `matrix` 和 `desktop` 的文档。任何人读结构体都会以为 shell 仍直接持有 selection-multi/context-menu/pan-anchor 等字段；`desktop` 的文档变成一段与其职责（窗口宿主句柄）无关的杂记。
- **建议**：把每条注释归还给真实字段——`selection_drag`/`pan_grab` 等归 `GraphInteractionState`（`pages/graph/interactions.rs`），`context_menu`/`binding_menu`/`overlays`/`hovered_node`/`canvas_frame` 归 `GraphViewState`（`pages/graph/page.rs`），spectrum 副本/`frame_demand` 归 `MeteringInfra`，`press` 留在 `shell.rs`。纯注释移动，不改代码。
- **工作量**：S（<0.5 天）；**风险**：低。

### 01-2 capture.rs 三种职责混在一个 2,419 行文件 — [P2] · [规模] · [proven]
- **证据**：`crates/moiren-app/src/ui/shell/capture.rs:1`（"Developer-only capture"）；`meter_service` 97-243、`CaptureCatalog` 250-296、媒体 fixture 650-882、`inject_*` 883-1004；`media_scenes` 1027-1371；`run_ui_capture` 1373-2419（单 async 块，`capture.rs:1472` 起）。
  ```rust
  pub fn run_ui_capture() -> anyhow::Result<()> {
      ...
      gpui_kit::application()
          .with_assets(ActionAssets)
          .run(move |cx| {
              ...
              cx.spawn(async move |cx| {
                  // Shared screenshot block: draw the current frame, save it, and
                  // flag the run as failed without aborting the remaining pages.
                  let capture = |cx: &mut AsyncApp, path: std::path::PathBuf| {
  ```
- **问题**：回答任务问题——它既不是生产采集也不是测试 harness，而是 `ui_capture` **截图 harness**（gpui-test 门内，`shell.rs:1400-1401`；crate 指南的验收流程依赖它）。四种职责（服务 fixture、注入 fixture、场景脚本、主 runner+探针）边界清晰却叠在一个文件里，每次新增截图都把 `run_ui_capture` 的 async 块继续拉长（已 ~950 行、25+ 镜头，含 virtual-inputs/媒体/sidechain/recovery/设备覆盖/settings/inspector 等），定位与评审成本持续上升。
- **建议**：按既有子模块风格拆 `capture/{mod.rs(run_ui_capture+settle+capture 闭包), fixtures.rs(CaptureCatalog/meter_service/媒体 fixture+inject_*), scenes_media.rs(media_scenes), scenes_pages.rs(页面镜头), probes.rs(echo_probe/sweep_*)}`。全部留在 gpui-test 门内，`pub(crate)` 面不变，纯移动。明确不做：不改任何镜头语义、不动 `MOIREN_CAPTURE_*` 环境变量契约（crate 指南的截图字节稳定性依赖它）。
- **工作量**：S–M（机械移动 + import 调整）；**风险**：低（不进生产构建）。

### 01-3 shell/tests.rs 3,100 行平铺 43 个测试混 ≥5 主题 — [P2] · [测试] · [proven]
- **证据**：`crates/moiren-app/src/ui/shell/tests.rs`（3,100 行；统计 43 个 `#[gpui_kit::test]`，0 个 `#[test]`）。主题段：poll/可见性 447-702（`poll_heals_a_stale_visibility_flag_and_repaints_once` 等 3 个）、偏好/退出 703-920、settings 958-1677（含 `SettingsConfirmationDriver` 1419）、undo/编辑器焦点 1678-2246、statusbar/库/托盘 2284-3100。而 crate 指南规定："a new themed test group gets its own submodule file under `tests/<theme>.rs` beside it … is not appended flat into the page-level `tests.rs`"，且 `shell/project/tests.rs`、`shell/sidebar/tests.rs`、`shell/tray_mixer/tests.rs`（582/502/445 行）已经按主题拆出。
- **问题**：新测试继续平铺进这个文件会复制 pages 巨型测试文件（`pages/graph/tests.rs` 6,069 行，X5 已知项）的增长路径；共享 fixture（`desktop_window`、`cached_frame`、`settle`、`notify_counter`、`Rebuilds`）与五个主题的断言混在一起，改 chrome 行为时难以圈定受影响测试。
- **建议**：把主题段拆为 `shell/tests/{poll_visibility.rs, preferences_quit.rs, settings.rs, undo_editors.rs, statusbar_library.rs}`，共享 fixture 留在 `tests.rs` 顶部或 `tests/support.rs`。纯移动，不改断言。与 pages 巨型测试文件的收敛（另一分片）无关，本条只覆盖本分片。
- **工作量**：S；**风险**：低。

### 01-4 `use super::*` 环境导入面：shell.rs 是全子树的隐式 prelude — [P2] · [可维护] · [high-confidence]
- **证据**：`crates/moiren-app/src/ui/shell.rs:8-28`：
  ```rust
  pub(crate) use gpui_kit::prelude::*;
  pub(crate) use gpui_kit::*;
  pub(crate) use moiren_i18n::t;
  pub(crate) use super::actions;
  ...
  pub(crate) use super::pages::{self, Page, WorkspaceView};
  pub(crate) use super::pages::{devices, graph, matrix, mixer, settings};
  ```
  shell 子目录 16 个非测试文件全部以 `use super::*;` 开头（`autosave.rs:13`、`desktop.rs:1`、`sidebar.rs:8`、`status.rs:28` 等）；整个 `ui` 树 86 处。对照自身立的规则 `shell.rs:26-28`："shell is a consumer, not a forwarding station"（editors 因此改成了私有导入）。
- **问题**：`shell.rs` 的 import 块实际是 16 个子模块 + pages 侧的环境命名空间：真实依赖边不可见、删除任一 re-export 的影响面无法局部判断、`shell.rs` 里任何 import 调整都会造成全子树重编译。这是 F-1 各 facet 文件能"随手"直连任何字段的结构性放大器。
- **建议**：与 F-1 统一重构合并执行，不单独排期。目标形态：每个子模块显式 `use` 其用到的符号（定义处优先），`shell.rs` 的 `pub(crate) use` 收缩到 `shell.rs` 本体所需；`gpui prelude` 可以下沉到一个 `shell/prelude.rs` 显式命名物。明确不做：不改任何运行行为、不为此单独发 PR（避免 86 文件的纯 churn PR 与正在进行的 UI 工作冲突）。
- **工作量**：L（>2 天，机械但面广）；**风险**：低（纯 import），建议拆 3-4 个子目录分批。

### 01-5 i18n 守卫对全源树的重复扫描 — [P3] · [性能（测试时长）/可维护] · [proven]
- **证据**：`crates/moiren-app/src/i18n_guards.rs:568`（`collect_literal_t_calls` 读取并 lex **全部 5 个 SOURCE_ROOTS**，含整个 `moiren-engine/src`），被三个测试各自调用：`:691`（`every_t_literal_key_exists_in_the_zh_cn_catalog`）、`:954`（`every_zh_cn_key_is_referenced_by_a_literal_or_exempted`）、`:997`（`placeholders_agree_between_call_sites_and_the_catalog`）；第四个测试 `debug_format_does_not_reach_ui_text`（`:502-509`）又独立收集并 lex ui+kit；`parse_zh_cn_catalog`（`:665`）也被解析 3 次。另有 `tests/i18n_ledger.rs` 集成测试再扫一遍。
- **问题**：同一次 `cargo test -p moiren-app` 内，全源树被"读取+strip+normalize+lex"≥4 次、目录解析重复 3 次；两个收集点（`collect_literal_t_calls` 的 SOURCE_ROOTS 与 debug guard 的手工 ui+kit 列表）将来可能漂移（后者已自带 `assert!(controls.contains(&kit.join("widgets/fader.rs")))` 这类防呆补丁，`i18n_guards.rs:508`）。
- **建议**：用 `std::sync::OnceLock` 缓存两个产物（`calls` 表与 catalog 表），三个 ledger 测试共享；debug guard 的文件集改为从同一 SOURCE_ROOTS 过滤（保留 `SOURCE_ROOTS` 与 ui+kit 的差集断言）。scanner 自检测试（`:1042`、`:1062`）不受影响。明确不做：不改扫描算法本身。
- **工作量**：S；**风险**：低（test-only 模块）。

### 01-6 editors.rs 五个同构 commit 函数 — [P3] · [简洁] · [proven]
- **证据**：`crates/moiren-app/src/ui/editors.rs:767-847`，`commit_mixer_gain`（767）/`commit_mixer_balance`（780）/`commit_node_gain`（793）/`commit_node_pan`（811）/`commit_send_gain`（829）五连：
  ```rust
  pub(crate) fn commit_mixer_gain(shell: &mut StudioShell, id: &NodeId, text: &str, cx: &mut App) {
      if shell.mixer.presentation.editing_value != Some(*id) {
          return;
      }
      shell.mixer.presentation.editing_value = None;
      if let Some(gain) = parse_gain_db(text) { ... }
  }
  ```
- **问题**：五个函数共享同一"守卫 → 清 flag → 解析 → 构造请求"骨架，仅 parse 函数与请求构造不同（~90 行里逻辑重复 ~60 行）。新增第 6 个可编辑族（历史趋势如此）会再复制一份。注意这不是隐式状态机——家族枚举 `EditableValueFamily::parts/commit`（`editors.rs:466-505`）已经是显式调度，send 家族因 `EdgeId` 键被刻意留白（`:877-878` 注释）。
- **建议**：收敛为一个泛型助手 `fn commit_edit<K: Ord>(shell, flag: &mut Option<K>, id: &K, text: &str, parse: impl Fn(&str) -> Option<f64>, build: impl FnOnce(f64) -> AppRequest)`，五个现有函数变成一行转发（保留各自名字与 doc，调用点不变）；send 家族的 `EdgeId` 键类型差异用同一泛型即可覆盖，`commit_active_editor` 的显式 send 分支可以并入或保留。明确不做：不改解析语义与"无效输入只关编辑器"的规则。
- **工作量**：S；**风险**：低（纯重构，`sync_value_inputs` 的订阅闭包签名不变）。

### 01-7 `ui::monitoring` 与 `ui::presentation` 的 `pub` 无 crate 外消费者 — [P3] · [简洁] · [high-confidence]
- **证据**：`crates/moiren-app/src/ui/mod.rs:13` `pub mod monitoring;`、`:16` `pub mod presentation;`。全仓 grep `moiren_app::ui::monitoring|moiren_app::ui::presentation` 零命中；crate 的集成测试只用 `moiren_app::ui::{UiState, Page, PageCell, shell_for_tests}`（`crates/moiren-app/tests/ui_acceptance.rs:19-20,35`），examples 只用 `moiren_app::service`。
- **问题**：这两个模块（连同 `monitoring.rs:55-58` 转出口的 `NodeSpectra`/`OctaveGrid`/`SpectrumViewOptions` 等 `pub use`）构成无人消费的 crate 公共面；宽 `pub` 让后续重构（如 01-8 的文件拆分）必须维持本可以自由改变的对外形状。
- **建议**：`pub mod monitoring` → `pub(crate) mod monitoring`、`pub mod presentation` → `pub(crate) mod presentation`（`mod.rs:16`），并核对 `monitoring.rs` 内部 `pub` 项降级。先跑 `cargo check` 确认 examples/tests 无引用（本次审计已 grep 证实为零）。
- **工作量**：S；**风险**：低。

### 01-8 monitoring.rs 根文件：内联测试 + legacy 订阅路径与泛型表并行 — [P3] · [规模/简洁] · [proven]
- **证据**：`crates/moiren-app/src/ui/monitoring.rs`（1,419 行）：`MeterSubscriptions`（125-323，legacy I/O 双订阅）自带一套与 `table.rs` 的 `SubscriptionTable` 平行的生命周期逻辑（session fence 236-244、可见性 256-273、wake 规则 274-293——`:274-281` 注释明言"The legacy path shares the NodeMeters wake policy"，即两处手工保持一致）；`#[cfg(test)] mod tests` 从 696 行起占 725 行。
  ```rust
  } else if let Some(spec) = snapshot.desired.as_ref() {
      if self.session.as_ref().is_none_or(|(generation, source)| {
          *generation != snapshot.generation || *source != spec.source
      }) {
          self.clear();
          self.session = Some((snapshot.generation, spec.source.clone()));
      }
  ```
- **问题**：① 725 行测试内联使生产段（~695 行）与测试段在单文件里对半，翻阅成本高；② `MeterSubscriptions::update_points_at`（210-314）与 `SubscriptionTable::update_at`（`table.rs:92-143`）是同一概念（订阅生命周期：generation 重置、可见性、wake 规则）的两个实现，修改 wake 规则要记得两处（`shell.rs:1076` 的 pump 同帧调用两者）。
- **建议**：分两步、各 S：⑴ 测试移到 `monitoring/subscriptions_tests.rs`（指南的 `*_tests.rs` 形态）；⑵ 评估把 legacy 双点并入 `SubscriptionTable<MeterSubscription>`（demand key 用 `LevelSource`，`input`/`output` 各一个固定键；`Stopped`/`Hidden`/`NotAvailable` 状态推导保留在 shell 侧读取处）。若团队已有退役 legacy 路径的计划（`shell.rs:1084-1090` 注释显示其存在理由正在收窄为"managed strip 未覆盖的回退"），则优先登记退役、不再合并。明确不做：不改变订阅语义与 grace 常量。
- **工作量**：S + M（第⑵步）；**风险**：低（不触 RT；meter 订阅语义有测试覆盖）。

## 3. 做得好、应保持的

1. **控制泵单一定义**：`pump_tick`（`shell.rs:897-934`）把 desktop poll（`desktop.rs:486-545`）与 headless `spawn_poll`（`shell.rs:875-895`）的每 tick 序列收敛为一处，"defined once so the two loops cannot drift apart again"；`pump_wait` 的 publish-early-wake（`shell.rs:190-196`）让编辑回显不等满 tick。
2. **缓冲复用纪律（HC-14）贯穿热路径**：`application_views`/`application_seen` 复用（`shell.rs:1124-1131`）、观测点集合直借不克隆（`observation.rs:113-118`）、订阅表 seen 直借（`table.rs:124-126`）、spectrum 的 `scratch`/`prefix` 复用（`spectrum.rs:440-451,743-747`）、面板 key 的 `Arc::ptr_eq` 快路径（`panel.rs:17-19,60-64`）。
3. **FFT 留在引擎侧，UI 只做有界投影**：`spectrum.rs:1-9` 模块契约写明订阅引擎 FFT 窗口；投影用前缀和把每带积分降为两次查表（`spectrum.rs:250-321`），静息时帧循环靠 `at_rest`（`spectrum.rs:510-512`）与 `FrameDemand` 仲裁（`hot.rs:23-50`）完整 stands down——空闲窗口零动画帧（`shell.rs:1470-1472` iconic 早退也是同一纪律）。
4. **两层组件模型的机制单点实现**：`panel.rs` 的 `CachedPanel`/`PanelHost` 与 `hot.rs` 的 `HotSurface`/`HotLayerView` 把 key diff/嵌套订阅/无命中画布各写一次；chrome 不 splice 的坑（拖拽区注册随帧清空）连同原因记录在 `chrome.rs:295-303`。
5. **编辑内核的显式状态机与围栏**：`DispatchGate`（`editors.rs:152-215`）帧界合并拖拽 Changes、`SliderSlot::leads` 修订围栏（`editors.rs:74-88`）、取消拖拽的 SD-7/#81 语义（`editors.rs:58-72`），且门逻辑纯函数化可测（`editors.rs:1072-1204` 的 gate 单测）。

## 4. 已知项现状（只写有变化的）

- **F-1 StudioShell 上帝状态：有变化（更大）。** `impl StudioShell` 12-10 审计为 16 文件，现为 **19 文件 / 22 个 impl 块 / 146 个方法**（分片内 7 文件 10 块 77 方法；pages 侧 12 文件 12 块 69 方法）。facet 化已完成约六成（13 个 facet 字段组，裸字段剩 9 个）；新证据：① 两处孤儿文档注释堆（发现 01-1）；② 会话布局事实的三套手工镜像（§1.3，`AutosaveStamp`/`PresentationSnapshot`/`project_document`）；③ `InspectorKey` 单 key 40 字段的投影面（§1.3）。未来统一重构的现成边界：按 facet 归属 impl 块（pages 侧 12 个块收归各 facet 文件）、`SessionLayoutView` 合并三镜像。
- **X5 巨型内联测试：本分片内有新证据。** pages 的两个巨型文件（`pages/graph/tests.rs` 6,069、`pages/mixer/tests.rs` 5,335）属另一分片；本分片的对应实例是 `shell/tests.rs`（3,100 行 / 43 测试平铺，发现 01-3）；正面进展是 `project`/`sidebar`/`tray_mixer` 的主题测试文件已按指南拆出。
- **F-2 生产 `eprintln!`：有变化（基本清零）。** UI 生产路径已无 `eprintln!`/`println!`。现存：`main.rs:13,30,50` 与 `console.rs:39` 共 4 处，均为 CLI demo/启动期文件日志失败输出（可辩护的 CLI 通道）；`capture.rs` 24 处与 `performance.rs:153` 全部在 gpui-test/ui-profiler 门内（`shell.rs:1400-1401,1411-1412`）；`monitoring/display.rs:436,487` 在 `#[cfg(test)]` 内。生产路径改用 `log` 宏的纪律已落实（如 `autosave.rs:116,169`、`desktop.rs:424`）。
- **GraphFault 伞例外清单 / cause String：不在本分片范围，无观察。**

## 5. 未覆盖 / 未核实

- `src/ui/pages/**`（约 27K 行）不在本分片：shell↔pages 的耦合只从 shell/monitoring 侧观察，pages 内部职责未审。
- 未运行 `cargo build/test/clippy`（任务约束）：所有"能编译/测试通过"的判断基于静态阅读，重构建议落地时仍需过验证门。
- `ui_capture` 的"同 commit 重截字节一致"声称、`gpui-test` headless 行为未实际运行验证（引用自 crate 指南与 `chrome.rs` 注释）。
- `vendor/gpui-pre`（禁触）：cached panel splice、`PanelHost` 与 gpui-fast 的交互细节只能依据 `panel.rs`/`chrome.rs` 的注释，未核对 kit 源码。
- `touchpad.rs` 的 Win32 subclass 生命周期、`tray_mixer/resize.rs` 与 `console.rs` 的 unsafe 细节只做了结构级阅读，未逐行审 unsafe 契约。
- 行数统计来自 `(Get-Content).Count` 与读取器行数（两者对文件尾换行的处理可能有 ±1 行差异；文中引用的大文件行数以读取器为准：`shell.rs` 1,839、`capture.rs` 2,419、`spectrum.rs` 1,520、`monitoring.rs` 1,419、`editors.rs` 1,429、`i18n_guards.rs` 1,111、`shell/tests.rs` 3,100）。
