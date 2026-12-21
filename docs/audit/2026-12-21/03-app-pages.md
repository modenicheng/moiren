# 03 app-pages 重构审查

状态：只读审计，基线 main @ 625365bd（2026-12-21）
范围：`crates/moiren-app/src/ui/pages/*.rs` 直属、`pages/{mixer,settings,devices,matrix}/`、`crates/moiren-app/examples/**`、`crates/moiren-app/tests/**`；另读 `pages/graph.rs` 壳文件与 `pages/graph/node_inspector/*`（分片 02 领地）用于边界对比。按 `Get-ChildItem | Measure-Object -Line` 统计：57 文件 / 约 28.8K 行（生产约 12.3K、测试·示例约 16.4K；`Measure-Object -Line` 不计空行，单文件精确值以 `read` 工具为准，如 routing.rs=1399、mixer/tests.rs=5451）。

## 结论（≤10 行）

- pages 生产侧不是"crate 太大"的问题：最大单元是 3 个 1000–1400 行的文件（`mixer/routing.rs` 1399、`inspector_dials.rs` 1284、`mixer/page.rs` 1104），且各由 2–3 个可分离的职责构成，文件级拆分即可，不需要拆 crate。
- 页面骨架（page struct + CachedPanel + key 投影 + shell 同步函数）已由 `ui/shell/panel.rs` 的 trait 统一，剩余重复在更细一层：dial 双清单（03-1）、路由 verdict 双分类（03-2）、editor family retain/清编辑样板（03-4）。这三处是模块内 helper 级重构，不动页面边界。
- `examples/vad_integration`（5.3K 行）是高质量验收 harness，但含一处跨 crate `#[path]` include（03-5），且整个 harness 与 UI 无关却住在 app crate 里（03-6，权衡后列 P3）。
- 测试·示例占本分片 57% 行数；mixer/tests.rs 仍为单文件 61 测试（graph 页已有主题子模块先例），是 X5 的现状证据而非新问题（见 §4）。
- 生产代码质量整体高：`eprintln!` 在 pages 范围内为 0；`#[allow(` 在 pages 生产代码中仅 2 处且都有注释与唯一消费方说明。

## 1. 规模与拆分评估

生产代码（`Measure-Object -Line`，≈值）：

| 模块 | 行数 | 文件 | 职责 | 内聚度 | 对外耦合 |
|---|---|---|---|---|---|
| `pages/*.rs` 直属（mod/graph 壳/mixer 入口/matrix/devices/settings/inspector_dials） | ≈4.3K | 7 | 页面入口 + matrix 渲染 + inspector dial 模型 | 中（inspector_dials 自含良好；graph.rs 壳混 3 角色） | shell 状态、service 快照 |
| `pages/mixer/`（routing/page/model/strip_controls） | ≈3.0K | 4 | strip 缓存面板、热层 meter、I/O 行与输入下拉 | 高 | `ui::editors`、`ui::shell::{panel,hot}` |
| `pages/settings/`（buffer/model/fields/plugins/library/menu/persistence/transaction/open_failures） | ≈3.1K | 9 | 音频草稿两段提交 + 插件扫描 + 偏好 | 高 | service、moiren-project |
| `pages/devices/`（exports/monitor/overrides） | ≈1.1K | 3 | 设备浏览 + 虚拟设备导出 + 绑定/运行投影 | 高 | service、`ui::state` 行投影 |
| `pages/matrix/`（connection） | ≈0.5K | 1 | 三页共享的连接 inspector + verdict | 高 | `pages::inspector_dials` |
| `pages/graph/`（分片 02，本表仅对照） | ≈26K | ~40 | 画布、媒体卡、inspector、库 | — | — |

测试与示例：`pages/*/tests` ≈8.6K（graph 6069+子模块、mixer 5451、devices 1417、settings 981、matrix 850）；`tests/` ≈2.5K（i18n_ledger 924、architecture 536、icons_ledger 323…）；`examples/` ≈5.5K（vad_integration 9 文件 + 两个 4 行转发壳）。

文字评估：

- **要不要拆**：不需要拆 crate。pages 与 shell 的耦合形状是"`impl StudioShell` 分散在页面模块"——全 `ui/` 共 22 处 impl 块，其中 12 处在 `pages/`（本分片 8 处：`inspector_dials.rs:650`、`settings/{model:454,transaction:5,persistence:18,buffer:386}`、`mixer/model.rs:175`、`devices/exports.rs:109`、`graph.rs:160`）。拆 crate 意味着把这些方法改成协议或事件，正是用户已拍板缓做的方向；在现有边界内做 helper 级去重（03-1/02/04）收益更直接。
- **文件级拆分点**（未来统一重构可用证据）：`mixer/routing.rs` 的输入下拉（935–1335 行，`input_popover_overlay`/`Blocked`/`lowest_free_input`/`bus_input_probe`/`connect_blocker`/`pop_row`/`toggle_connect`）与 I/O 行（238–933 行）是两种变更原因，可拆 `input_popover.rs`；`inspector_dials.rs` 的 938–1284 行是内联单元测试（约 340 行），可按 crate 先例移入 `tests/` 子模块；`mixer/page.rs` 的热层绘制（723–1032）与缓存面板（60–337）也可分文件。这三刀都不跨页面边界。
- **`pages/graph.rs` 壳在做什么**（分片问题）：794 行 = ① 20 个子模块声明 + 转发 re-export（1–57 行）；② 手势状态类型定义（`GraphInteractionState`/`Selection`/`KnobDrag`/`ConnectionDrag`/`SelectionDrag`/`ContextMenu`，59–158 行）；③ `StudioShell` 手势生命周期（box-select 应用、拖拽提交、`cancel_active_gesture` 的 12 个字段逐一清理，160–482 行）；④ 页面装配（世界缓存、选中 id 缓存、38 个回调拼装，488–726 行）；⑤ 编辑工具栏（728–819 行）。③ 与 ④ 变更频率不同（手势协议 vs 布局），是该壳文件里唯一值得未来分开的两块。
- **inspector_dials 与 `pages/graph/node_inspector/` 的关系**（分片问题）：**不是重复，是分层**。`inspector_dials.rs` 拥有 `Dial` 枚举、`Domain`（单位/曲线/滚轮步进）、slot 同步与旋转钮渲染；`node_inspector/*` 按 NodeKind 组装段落并消费 `dial_bank`/`dial_control`（`builtin_controls.rs:16`、`sections.rs:12`、`ducker.rs:5`、`matrix/connection.rs:20`、`eq_editor.rs:6` 均引用）。依赖方向 pages::graph → pages::inspector_dials 正确（后者被 matrix 也用，放在 pages 层是对的）。真正的重叠是"哪些 dial 可见"被声明了两次，见 03-1。

## 2. 发现清单（按优先级排序）

### 03-1 Inspector dial 的"可见集合"双清单，漂移时静默消失 — [P2] · [可维护] · [proven]
- **证据**：`crates/moiren-app/src/ui/pages/inspector_dials.rs:713,727-736,697`（sync 侧逐 kind 字面列出 Delay/Gate/Limiter，Compressor 用 `ALL`）；渲染侧再写一遍：`src/ui/pages/graph/node_inspector/builtin_controls.rs:50-58,66-69,73-77`（Gate/Limiter/Delay 字面重复）、`src/ui/pages/graph/node_inspector/sections.rs:128-136`（Compressor 字面 10 项）。slot 缺失时静默退化为空 div：
  ```rust
  // inspector_dials.rs:802-804
  let Some(slot) = shell.inspector.dials.slots.get(&dial) else {
      return div();
  };
  ```
  而两份清单**今天已经不一致**：`crates/app/moiren-app-model/src/compressor.rs:116-127` 的 `ALL` 以 `InputGain` 开头，`sections.rs:130-134` 的字面清单以 `Threshold` 开头（同一 10 参数、两种顺序）。Expander/Ducker 已经用共享常量（`EXPANDER_DIALS`/`DUCKER_DIALS`，`inspector_dials.rs:58-74`，渲染端复用）证明正确形态存在，但只落实了一半。
- **问题**：渲染端新增一个 dial 而 sync 未同步时，slot 被 retain 掉（`inspector_dials.rs:766-772`），控件无声消失且无测试拦截；sync 新增而渲染未同步时出现无渲染的死 slot。影响所有 inspector 段落与 mixer 的后续参数扩展。
- **建议**：把 `GATE_DIALS`/`LIMITER_DIALS`/`DELAY_DIALS`/compressor 字面清单常量化（与 `EXPANDER_DIALS` 同型），`sync_inspector_dials` 与两个渲染文件消费同一常量；加一个守卫测试遍历每个 `BuiltinState` 变体断言"渲染端枚举 == sync 行集"。明确不做：不改 `Dial::read` 的域推导（见 03-9 可顺带）。
- **工作量**：S；**风险**：低。

### 03-2 路由可行性判定双分类 + 理由文案双写 — [P2] · [可维护] · [proven]
- **证据**：`src/ui/pages/matrix/connection.rs:88-98` 与 `src/ui/pages/mixer/routing.rs:1132-1140` 对同一个 `can_connect` 结果做几乎相同的 match：
  ```rust
  // matrix/connection.rs:88-97
  match graph.can_connect(source, destination) {
      Ok(()) => RouteVerdict::Allowed,
      Err(GraphError::CycleDetected) => RouteVerdict::Loop,
      Err(GraphError::ChannelMismatch) => RouteVerdict::Width { .. },
      Err(_) => RouteVerdict::Refused,
  }
  ```
  mixer 侧的 `Blocked`（`routing.rs:1073-1083`）少 `SelfRoute`、多 `Full`；理由文案两处各写：`"Channel counts differ (%{from} → %{to})"` 与 `"This connection is not possible"` 同时出现在 `connection.rs:61,67` 和 `routing.rs:1191-1197`。
- **问题**：`GraphError` 的分类规则（哪个错误算 Loop、哪个算 Width）是图语义，改一处漏一处会让 mixer 下拉与 matrix 面板对同一连接给出不同理由。目前两份逻辑一致，但靠人工记忆维持。
- **建议**：在 `ui::ports`（已被两页共同引用）放一个统一 verdict：`enum RouteVerdict { Allowed, SelfRoute, Loop, Width, Full, Refused }` + `reason()`，mixer 的 `connect_blocker` 改为消费它（`Full` 由 mixer 侧判断后叠加或作为变体保留），`RouteVerdict::reason()` 成为唯一文案来源。明确不做：不改 `can_connect` 本身，不把判定下沉进 service（UI 预判属于交互语义）。
- **工作量**：S–M；**风险**：低。

### 03-3 i18n 守卫存在两套独立 Rust 词法器，placeholder 校验双实现 — [P2] · [可维护] · [proven]
- **证据**：`src/i18n_guards.rs`（1111 行）自带注释/字符串/char 感知 lexer（`strip_cfg_test_items` :78-108、`scan_macro_calls` :304-366、`skip_string`/`skip_char`/`matching_delimiter`）；`tests/i18n_ledger.rs`（924 行）另写第二套（`strip_test_modules` :493-522、`matching_brace` :581-609、`end_of_string` :612-624、`literal_keys` :653-679）。两者扫同一 `SOURCE_ROOTS`（`tests/i18n_roots.rs:5-10`，这点做得对——根列表只此一份），且 placeholder 一致性在两边各实现一次（i18n_guards 头注第 3 条；i18n_ledger 头注第 4 条）。
- **问题**：Rust 语法的边角（原始字符串、lifetimes vs char、嵌套注释）每套 lexer 各自处理，两套对同一文件的接受度可能有差；修一处词法 bug 要修两处。影响的是守卫的误报/漏报行为，不影响生产。
- **建议**：把 lexer（strip_cfg_test、macro 扫描、字符串字面量提取）收敛为一个共享模块（放进已有的 `src/i18n_test_support.rs` 或新 `src/i18n_scan.rs`），`i18n_guards` 与 `i18n_ledger` 消费同一实现，各自只保留断言与表（`ALLOWED_RUNTIME_KEYS`/`DYNAMIC_KEY_EXCEPTIONS` 不动）。明确不做：不合并两个守卫本身——debug-format tripwire 与 ledger 可达性是两个正交检查，合并会削弱失败信息。此发现的落点横跨分片 01（i18n_guards 归 01），此处只登记接口与证据。
- **工作量**：M；**风险**：中（两套 lexer 行为需逐文件对齐，建议先加差分测试再切换）。

### 03-4 editor family 的 retain/清编辑样板复制六份 — [P2] · [可维护] · [proven]
- **证据**：`src/ui/pages/mixer/model.rs:189-289`：`faders/sends/send_inputs/value_inputs/balance_inputs/node_gain_inputs/node_pan_inputs` 六组 map 各写一遍 `retain(|id, _| alive)` + 对应 `editing_x.is_some_and( gone )` 清理，共约 100 行同构代码；同型逻辑又出现在 `inspector_dials.rs:766-780`（slots retain + editing 清理）：
  ```rust
  // mixer/model.rs:258-265（六份之一）
  if self.mixer.presentation.editing_value
      .is_some_and(|id| graph.node(id).is_none())
  {
      self.mixer.presentation.editing_value = None;
  }
  ```
- **问题**：每加一个编辑器家族要同步改 retain、清理、`zeroed()`、`text_input_entities()` 四处；漏一处即泄漏 entity 或残留编辑态。`sync_value_inputs`/`sync_sliders`（`ui/editors.rs:724,948`）已把"文本/滑杆同步"抽象掉了，但 retain/清理这半边没有。
- **建议**：加两个自由函数：`retain_families(map, alive)` 与 `clear_editing(editing_opt, alive)`（或一个 `EditorFamily` 小 trait 只覆盖这两步），mixer 六组与 `sync_inspector_dials` 换用。明确不做：不改 `MixerPresentation` 字段结构、不做泛型页面框架（那会滑向已缓做的页面协议）。
- **工作量**：S；**风险**：低。

### 03-5 app 例子按路径跨 crate 引入 windows-audio 的 examples 文件 — [P2] · [架构] · [proven]
- **证据**：`crates/moiren-app/examples/vad_integration.rs:23-25`：
  ```rust
  #[cfg(windows)]
  #[path = "../../moiren-windows-audio/examples/vad_native/identity.rs"]
  mod identity;
  ```
  被引入的 `crates/moiren-windows-audio/examples/vad_native/identity.rs` 是 185 行 Win32 SetupAPI/COM 设备拓扑代码（`DeviceSet`/`TaskString` RAII、`CM_Get_Parent` 链路）。
- **问题**：对方 crate 的 `examples/` 目录不是任何 Cargo target 的公共接口；windows-audio 侧重构或移动该文件会直接断掉 app 的探针编译，且 `cargo metadata`/依赖图完全看不见这条边。文件头注释 `// Reuse only read-only topology identity` 说明作者知道这是借用的。
- **建议**：二选一：(a) 把 identity 检查上移为 `moiren-windows-audio` 的 `probe-tools` feature 公共模块（该 feature 已存在，`Cargo.toml` 侧门已由 verification.md 使用），app 例子正常 `use`；(b) 复制进 `vad_integration/` 并在两处文件头互注镜像关系与漂移责任。推荐 (a)。明确不做：不让 app 依赖 windows-audio 的 examples target。
- **工作量**：S–M；**风险**：低。

### 03-6 vad_integration 验收 harness 住在 app crate 里 — [P3] · [架构] · [high-confidence]
- **证据**：`examples/vad_integration/` 9 文件 ≈5.5K 行，依赖只有 `moiren_app::service::{AppHandle, AppRequest, ManagedDriver, ServiceRuntime, SessionPhase, AppSnapshot, ServiceContext}`（`target.rs:10`、`project.rs:153,203`、`report.rs:205`）与 `moiren_windows_audio::vad`（`native.rs:8`、`validation.rs:4`）——零 GPUI。feature 链：`vad-integration-probe = ["moiren-service/vad-integration-probe"]`（app `Cargo.toml:59`），而 service 在 4 个生产文件里带 13 处 `#[cfg(feature = "vad-integration-probe")]` 块（`exports.rs`、`exports/runtime.rs`、`exports/reconcile.rs`、`managed.rs:361`）——探针行为是生产模块内的 feature 门代码，公共 API 本身未门控。
- **问题**：一个 headless CLI 验收工具迫使"深度门控"命令（verification.md:34）链接整个 GPUI 桌面 crate 才能跑 options/soak 的单元测试；`soak.rs` 内还有 700+ 行相关性对齐 DSP（`MusicSoak`/`search_alignment`/`decimate`），与 app 的域毫无关系。不算错误，但 crate 规模与测试门都被它放大。
- **建议**：未来可评估把 `vad_integration` 移成 `tools/` 下独立 crate（platform=windows，tier 介于 service 52 与 windows-audio 50 之间需取 53–54，依赖 service + windows-audio + core + engine），app 的 `[[example]]` 删除。**代价**：CI 门、文档三处（verification.md/app-ui.md/moiren-app.md）、`tools/` 布局都要动；**收益**：app crate 减 5.5K 行、探针测试不再链接 GPUI。现在不做也无害（required-features 已隔离），故列 P3 存档证据，不催办。
- **工作量**：M；**风险**：中（CI/文档面广）。

### 03-7 `input_row` 单函数 318 行、六阶段混杂 — [P3] · [可维护] · [proven]
- **证据**：`src/ui/pages/mixer/routing.rs:281-598`：签名起（281-285），无输入早退（320-344），代表边选择（350-358），cap chip 与 SC chip 构建（380-457），+/− 按钮分支（458-504），行组装与端口命名（506-597）。
- **问题**：设计 27 的 chip 语义（SC/AUX 走位、n/max cap、main-only 计数）全部内联在装配里，改 chip 行为要在 318 行里找上下文；`#[cfg(test)]` 只覆盖了 `lowest_free_input`，chip 走位逻辑只能靠 headless 大测试兜底。
- **建议**：拆出三个纯函数：`representative_edge(graph, selection, ins, side_ins)`、`input_row_chips(...)`（返回 chip/button 元素）、`port_position_text(...)`（`input_port`/`source_port` 命名，545-568 已是独立片段）。行为零变化，便于为 chip 走位补纯函数测试。明确不做：不把整个 I/O 块改成组件结构体（FRONTEND 页面自由函数约定）。
- **工作量**：S；**风险**：低。

### 03-8 matrix 全网格随每次 notify/wheel 整体重建 — [P3] · [性能] · [proven（成本未实测）]
- **证据**：`src/ui/pages/matrix.rs:2-9` 模块头明确记录放弃缓存的理由（旧缓存每 wheel 步全量重建且 header 错位）；现状仍是每次 notify（含 `notify_owner` 的每个 wheel 步，:351）重建 O(outputs×inputs) 个 cell，每 cell 分配 `format!("route-{ri}-{ci}")` id、aria `t!` 文案与按钮（:222-231），每帧重挂 `route_index` HashMap（:167-172）。
- **问题**：中等图规模（~50 端口）下一次 wheel 步约 2–3K 个元素构建+数千次小分配。文档已接受此代价；列出的目的：如果未来"图变大导致 matrix 卡"成为事实，方向是 header 与 grid 的分离式局部缓存（保持 `clamped_offset` 的 clamp 语义），而不是回到旧整页缓存。
- **建议**：暂不行动；保留 `route_index`/`armed_route`/`suffixes` 这些"每 render 一次"的预计算（已做对）。若要动手，先加 headless 帧成本探针（`gpui-test` 已有 `trace` 机制可复用）证明收益。
- **工作量**：M（若做）；**风险**：中（header 对齐是历史雷区）。

### 03-9 `Dial::read` 每次调用重建参数 spec 表 — [P3] · [性能] · [proven]
- **证据**：`src/ui/pages/inspector_dials.rs:397-399,430-432,444,455-457,471-473,487,503-505,514`：每个 builtin 参数每次 `read()` 都跑 `X::parameters(processor, settings).into_iter().find(...)` 构造并丢弃整表；`read()` 在 sync 每行一次（:754,756）、渲染每 dial 一次（:805）、编辑闭包再各一次（:852,870）。域的 min/max/default 对固定参数是静态事实。
- **问题**：inspector 只有几行 dial，量级小（每 render 十几次 Vec 构造），不构成可感知成本；但与 03-1 的常量化是同一批代码，顺手做收益免费。
- **建议**：随 03-1 重构把各参数的 `(min,max,default,units,curved,card)` 收成 `match` 返回的常量结构（spec 仅在需要校验设置值时查一次），`read()` 退化成"取常量域 + 读当前值"。明确不做：不改 wheel 步进语义（有 14 组跨面卡步进测试钉住，`inspector_dials.rs:1125-1234`）。
- **工作量**：S–M；**风险**：低（测试网密）。

### 03-10 mixer/tests.rs 单文件 61 测试、helper 分散四处 — [P3] · [测试] · [proven]
- **证据**：`src/ui/pages/mixer/tests.rs` 5451 行、61 个 `#[gpui_kit::test]`；fixture helper 分布在 `:19`（`poll`）、`:3227-3290`（`open_editor`/`type_and_commit`/`activate_window`/`type_and_blur`/`readout_of`）、`:4197-4260`（`show_mixer`/`add_node`/`open_input_dropdown`）、`:4797-4858`（`live_mixer_with_levels`/`pump_frame`）；7 处 `thread::sleep`。对照 graph 页已按 crate 规则落子模块（`pages/graph/tests/` 16 个主题文件，如 `media_card.rs` 816 行）。
- **问题**：已知项 X5 的现状而非新问题；但 crate guide 契约（moiren-app.md 规则："a new themed test group gets its own submodule file under tests/<theme>.rs … precedent: the graph page's tests/plugins.rs"）已经给出执行路径——按主题（fader 编辑/routing 行/balance/meter 缓存/input 下拉/sidechain 标签）迁出子模块是搬移而非设计，不需要等页面拆分决策。
- **建议**：增量执行：下一次触碰某主题的测试时把该簇连同其 helper 迁到 `pages/mixer/tests/<theme>.rs`，不再向单文件追加。明确不做：一次性大搬家（会和进行中的测试改动冲突）。
- **工作量**：M（分期）；**风险**：低。

## 3. 做得好、应保持的（≤5 条）

1. **strip 缓存的 key 投影只比较本 strip 内容**：`mixer/page.rs:178-201` 的 `strip_content_eq` 用 `Arc::ptr_eq` 短路 + 单节点比较 + 投影 bool，注释写明"整快照比较会把每个兄弟 strip 拖进重建"；配套测试 `mixer_publish_rebuilds_only_the_changed_strip`（tests.rs:842）。这是本仓库 UI 性能约定的范本。
2. **settings 草稿三方合并**：`settings/model.rs:305-386` `merge_value`/`rebase_audio` 把"别处已改 vs 本地改过"逐域判冲突，`DraftFeedback` 类型化存储 + paint 时翻译（:177-249）同时满足真相规则与语言切换不冻结文案，并有 `model_tests.rs` 覆盖。
3. **候选/运行事实分离的投影**：`devices/monitor.rs:44-153` `bound_nodes`（候选绑定）与 `live_nodes`（引擎观测，按 endpoint 身份归因而非绑定，:84-100）合并出 Running/NotRunning/Detached 三态，纯函数 + 平台无关测试；devices 行用 badge 分列"saved Override（保存的请求）"与"Unsaved edit（草稿）"（`devices.rs:587-608`）。
4. **文本键控的有界 shaping 缓存**：`mixer/page.rs:775-833` `ReadoutShapes` 按 dB 文本键共享 shape、2048 上限清空防无限增长，注释把"为何不用 per-track 缓存"的失败原因写全，且有 census 测试钉住"每文案一次 shape"。
5. **守卫的元数据驱动**：`tests/architecture.rs` 全部从 `cargo metadata --no-deps` 取事实（:62-78），tier 严格递增沿每条 workspace 边（:287-318）同时证明了 service→UI 零依赖与无环，新 crate 自动被覆盖、`EXPECTED_TIERS`（:23-39）要求新行"on purpose"。没有目录字面量，不存在"新目录漏扫"问题。

## 4. 已知项现状

- **F-1 StudioShell 上帝状态**：量化补充——全 `ui/` 22 处 `impl StudioShell`，其中 12 处在 `pages/`（本分片 8 处，见 §1）；页面模块通过这些 impl 块直接读写 `shell.mixer/.settings/.devices/.inspector/.graph_*`。无结构性变化，维持"立即步骤、方向 B/C 缓做"的决策。
- **X5 巨型内联测试**：有变化——graph 页已按 crate guide 规则落出 16 个主题子模块（`pages/graph/tests/media_*.rs` 等，6069 行主文件 + 子模块）；`pages/mixer/tests.rs` 仍为单文件 5451 行 / 61 测试 / helper 分散四处（见 03-10）。
- **F-2 生产 `eprintln!`**：pages 范围内现状为 **0**。全 crate 剩余输出集中在：`console.rs:39`、`main.rs:13`（日志初始化失败回退）、`shell/performance.rs:153`（ui-profiler 汇总打印，诊断用途）、`ui/monitoring/display.rs:436,487`（位于 `#[cfg(test)]` 测试内）、`shell/capture.rs` ~25 处（gpui-test 截图 harness，测试基建）。生产 UI/页面路径已无打印。

## 5. 未覆盖 / 未核实

- 仅跳读未全读：`settings/plugins.rs`、`settings/plugins/library.rs`、`settings/fields.rs`、`settings/menu.rs`、`settings/persistence.rs`、`settings/open_failures.rs`、`devices/overrides.rs`、`devices/exports.rs` 100 行以后、`matrix/{tests,sidechain_tests}.rs`、`tests/{ui_acceptance,ui_lifecycle,offline,icons_ledger,generated_assets,scanner_cli,i18n_contract,common}.rs`。这些文件的模块表行数可信，职责判断基于头注释与 grep 结构。
- `examples/vad_integration/soak.rs`、`target.rs`、`native.rs`、`validation.rs` 只读了头部与结构索引（函数/类型清单），未逐行审查 1.7K 行 DSP 与 Win32 细节；03-6 的"与 UI 无关"判断基于其 use 清单（proven），其内部正确性未核实。
- 03-8 的实际帧成本未测量（无运行环境），严重级以代码路径 + 模块头自述为据。
- `CompressorParameter::ALL` 与 `sections.rs` 顺序差异（03-1）已核对两处源码为 proven，但"顺序不同是否有意为之（同步行序 vs 渲染行序）"未找到设计记录佐证，如属有意，03-1 的守卫测试应改为集合比较而非顺序比较。
- 未运行任何 cargo 命令（任务约束），所有"编译可过/测试可跑"的判断均来自静态阅读。
