# 10 foundation 重构审查
状态：只读审计，基线 main @ 625365bd（2026-12-21）
范围：crates/moiren-core/**, crates/audio/moiren-audio-clock/**, crates/audio/moiren-vad-protocol/**, crates/desktop/moiren-plugin-host/**, crates/desktop/moiren-ui-kit/**, crates/foundation/moiren-i18n/**, tools/rt-check/**, tools/audio-hack-lab/lab/**, scripts/**；94 文件 / 24.0K 行（生产 ~15.9K，行数按含空行的文件行计）

## 结论（≤10 行）
- 地基簇整体健康：core 契约面、ui-kit 零业务依赖、i18n 单目录、audio-clock 模块划分都符合仓库规则，未发现 P1。
- 最值得做的两件事都在"守卫/论证缺失"而非"设计错误"：vad-protocol 的 ABI 守卫漏掉了 C 头发布的 32 条字段偏移记录（10-1）；plugin-host/win.rs 80 处 unsafe 无一 SAFETY（10-2）。
- win.rs 1594 行确实该拆，且已有清晰的分节线（10-3）；core 的 `strip_channels` 在 UI 每帧路径隐藏堆分配（10-4）。
- 三个 P3：`incoming_channels` 是只有测试在用的 pub API 而 app 手工重扫同一段逻辑（10-5）；core 的侧链语义测试在单元/集成两层近乎逐行重复（10-6）；audio-clock 两处 QPC unsafe 缺 SAFETY、与 vad-protocol 同调用不一致（10-7）。
- 12-10 已知项"rt-check 镜像常量无漂移锁"已在 12-11（cb31db8c）解决；win.rs 膨胀趋势未扭转；任务书所记 i18n `eprintln!` 在 HEAD 已不存在。

## 1. 规模与结构评估

| crate/模块 | 生产行 | 文件 | 一句话职责 | 契约面 | unsafe / SAFETY |
|---|---|---|---|---|---|
| moiren-core | ~1.4K | 5 src 文件（graph.rs 724 / model.rs 370 / protocol.rs 298 / edit.rs 24 / lib.rs 5） | 逻辑拓扑唯一真相 + 传输无关控制协议 | LogicalGraph 20 `pub fn` + 23 `pub` 类型；`port_layout` 为 `pub(super)`，单一所有权成立 | 0（`#![forbid(unsafe_code)]`） |
| moiren-audio-clock | ~2.8K | 16 src 文件（clock_bridge* 6、latency* 4、resample/servo/stats/clock/duration/lib） | 时钟桥、follower servo、windowed-sinc SRC、延迟遥测 | 模块级 pub；`shadow-rt` 仅门控 resample 4 项，消费面只有 tools/rt-check（rt-check/Cargo.toml:16） | 2 / 0（见 10-7） |
| moiren-vad-protocol | ~4.0K | 13 src 文件 | VAD ABI v2 wire 契约 + PCM 槽/桥 + cfg(windows) IO owner | `vad::*` 单点 re-export（vad.rs:32-50）；client/control_io/pcm 为 cfg(windows) | 34 / 34（全覆盖，抽查 ≥10 处均为具体论证） |
| moiren-plugin-host | ~2.2K | 4 文件（win.rs 1594 / lib.rs 433 / icons.rs 149 / stub.rs 50） | 专用 STA 线程上的插件 UI 生命周期与 Win32 编辑器嵌入 | PluginUiHost 8 `pub fn` + `PluginLiveStatus` + `STRIP_THEME_MIRRORS`；内部类型全 `pub(crate)` | 80 / 0（见 10-2） |
| moiren-ui-kit | ~3.5K | 22 src 文件 | 无业务依赖的 GPUI 控件、token、滚动策略 | 组件 pub 面；`gpui-test`/`component-gallery` 门控的仅测试/示例状态（mod.rs:29-30、actions.rs:222/370/435） | 0（forbid） |
| moiren-i18n | 0.15K（+2.7K 目录数据） | 3 src 文件 | 全 workspace 单一 locale 目录 + `t!` 宏 | `t!` / `UiLanguage` / `apply` / `current` | 0（forbid） |
| tools/rt-check | 1.2K | 1 测试文件（professional_rt.rs 1185） | 影子编译 windows-audio/bridge 模块的零分配 RT 契约测试 | `#[path]` include 8 个生产文件 + 5 个镜像常量 | 自身无 unsafe；库 unsafe 经影子编译被测 |
| tools/audio-hack-lab/lab | 0.7K | main.rs 731 | 独立 WASAPI/process-loopback 实验 CLI | 独立 workspace，依赖仅 windows 0.58，零生产 crate 依赖（Cargo.toml:8-23）→ 不消费生产 pub 面，自成一体 | ~20 处 unsafe fn/块，实验性质 |
| scripts | 0.45K | vad-soak.ps1 287 + tests/vad-soak.tests.ps1 164 | 手动 Windows guest 驱动 soak + Pester 测试 | — | — |

**core 契约面**：干净。`check_edge`（graph.rs:501-522）是唯一的连线规则，被 `connect`/`can_connect`（共用 `connection_nodes`，graph.rs:467-490）、`validate`（:672）、`set_node_channels`（:304-306）、`sync_plugin_ports`（:385/402）五处复用，没有平行实现；环检测、拓扑序均为单次 O(N+E) 的控制侧开销，节点规模下不构成问题。`port_layout` 收在 `pub(super)`（model.rs:108），外部拿不到布局真相，只能经图操作改模型——单一所有权成立。`NodeKind` 18 变体，core 内 match 只有 5 个稠密臂（validate_channels、port_layout）+ 4 个特判位（create_node splitter 预算、validate 布局 match、Bus/Plugin 特判），变体增长的成本可控。两个小项见 10-4/10-5。

**vad-protocol 守卫覆盖**：`abi_conformance.rs` 锁了 24 个标量常量、7 个 IOCTL、6 个结构 `sizeof`（借头文件自身的 `static_assert`）、`MAX_PCM_BYTES` 派生式和控制接口 GUID——这套文本守卫本身是好的。缺口是 C 头同时发布的 32 条 `VAD_OFFSET` 字段偏移记录（moiren_vad.h:181-212）完全未被解析，Rust codec 的字段偏移是内联字面量，同尺寸字段移动会静默穿透（见 10-1）。四个大文件职责边界清晰：protocol.rs（类型+codec）、client.rs（会话/超时/轮询）、control_io.rs（单文件对象+有界 overlapped 等待）、pcm.rs（直 IO owner）、pcm_slots.rs（纯槽规则，供宿主测试共享）、pcm_bridge.rs（engine 载体转换）；每个文件头一句话职责声明都成立。

**plugin-host/win.rs 拆分**：该拆。1594 行里 STA 泵/命令队列、编辑器 HWND 嵌入、caption strip UI、GDI 图标四件事正交演化，12-10 记 1430 行，现 1594，趋势未扭转；分段与拆法见 10-3。`lib.rs` 门面本身很干净（unsafe 隔离在 win.rs，其余模块 forbid；pub 面仅宿主 API + 主题镜像结构），不需要动。

**rt-check 漂移锁**：已存在且设计正确。`mirrored_constants_reconcile_with_their_truth_sources`（professional_rt.rs:127-181）`include_str!` 真源（windows-audio lib.rs + negotiation.rs），对全部 5 个镜像常量（`NATIVE_TEARDOWN_DEADLINE` + negotiation 的 4 个限制）做双向字面量断言，非 Windows 下镜像常量漂移同样会红。12-10 的缺口已闭合。`professional_rt.rs` 其余部分按"零分配路径 / 故障注入与 panic 主导权 / 激活与取消"分组，fixture 结构小而专，结构无需重构。scripts/ 仅 `vad-soak.ps1`（手动 guest 工具）+ Pester 测试，CI 与 verification.md 均不引用，仅 repository.md:29 的表格提及——手动硬件工具不进 CI 是合理的，无需动作。

## 2. 发现清单（按优先级排序，≤12 条）

### 10-1 vad-protocol ABI 守卫未消费头文件的 VAD_OFFSET 偏移记录 — P2 · 架构 · high-confidence
- **证据**：`crates/audio/moiren-vad-protocol/src/vad/protocol/abi_conformance.rs:43-57` 只解析 `static_assert(sizeof(` 前缀：
  ```rust
  fn struct_sizes() -> HashMap<String, u64> {
      ...
      let Some(rest) = line.trim().strip_prefix("static_assert(sizeof(") else {
          continue;
      };
  ```
  而 `driver/vad/include/moiren_vad.h:180-212` 另发布了 32 条字段偏移记录（`#define VAD_OFFSET(type, field, offset) static_assert(offsetof(type, field) == offset)`，如 `VAD_OFFSET(MOIREN_VAD_ENDPOINT_SNAPSHOT, StableId, 72)`），Rust 侧对应偏移全部是 codec 内联字面量（`protocol.rs:385` `bytes[72..88]`、`protocol.rs:244` `read_u64(bytes, 40)`、`PcmShape::header` `protocol.rs:612-618` 等），两处无任何机制对齐。
- **问题**：守卫自身的存在理由（文件头注释："fail whenever the Rust mirror drifts"）是阻止单侧编辑静默漂移；当前 C 侧字段在同尺寸内移动（或新增字段重排）时，`wire_struct_sizes_match_header` 依旧全绿，而 Rust codec 读错偏移只会在硬件上表现为字段错位。这是比 12-10 rt-check 缺口更核心的同族问题，且缺口尚未闭合。
- **建议**：在 `abi_conformance.rs` 增加第三个解析器：按 `normalized()` 行匹配 `VAD_OFFSET(<type>, <field>, <offset>)` 记录；Rust 侧把 `protocol.rs` 的内联偏移提升为与 C 字段同名的 `const`（或集中一张 `OFFSETS` 表），测试逐条比对。明确记录余量：头文件只对部分字段发布了偏移（snapshot 的 `packet_frames@92`、`last_status@96`、`stream_state@100`、`silence_packets@112` 无记录），无记录字段保持注释锚定并在守卫里列出白名单。不要求 C 侧补齐全部 `VAD_OFFSET`。
- **工作量**：M(1–2 天)；**风险**：低（纯测试与常量提升，不改 wire 行为、不触 ABI 语义）。

### 10-2 plugin-host/win.rs 的 80 处 unsafe 无一携带 SAFETY 论证 — P2 · 可维护 · proven
- **证据**：`crates/desktop/moiren-plugin-host/src/win.rs` 实测：`unsafe {` 块 77 处 + `unsafe extern "system" fn` 3 处，`// SAFETY` 0 条。对比 vad-protocol 同类代码 34 处 unsafe / 34 条 SAFETY（`src/vad/pcm.rs:46,53,190,219,292,...`、`src/vad/control_io.rs:82,157,253,...`）。非显然位点举例：
  ```rust
  // win.rs:1175-1177（每次消息从 GWLP_USERDATA 重建 Rc）
  let sta = unsafe {
      Rc::increment_strong_count(ptr);
      Rc::from_raw(ptr)
  };
  // win.rs:1557-1561（WM_NCDESTROY 回收 Box，且 1213 行的 `&*ptr` 仍在作用域内）
  unsafe {
      SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
      drop(Box::from_raw(ptr));
  }
  // win.rs:372（依赖 CreateDIBSection 返回的缓冲区 ≥ bgra.len()）
  unsafe { std::ptr::copy_nonoverlapping(bgra.as_ptr(), bits.cast::<u8>(), bgra.len()) };
  ```
- **问题**：仓库规则"每处非显然 unsafe 必须有 SAFETY 论证"在 vad-protocol 逐条落实，在 win.rs 完全缺席。多数单调用块（`PostMessageW`/`GetClientRect`）确实显然，不必补噪声；但 USERDATA 的 Rc/Box 往返依赖"句柄销毁前 USERDATA 恰好回收一次、强计数恰好多持一次"的隐性协议（cmd 窗口、wrapper 窗口各一套），创建失败路径（win.rs:984）的 Box 回收同理；这些不变量只存在于作者脑中，未来改动（如提前 DestroyWindow）没有文字或测试会拦住。
- **建议**：在 `WindowUserData`/`StaState` 定义处（win.rs:243-249、260-276）与三个 wndproc 头部写清 USERDATA 所有权协议（谁存、何时清、引用何时失效）；给约 6-8 处非显然位点（1173-1177、1557-1561、372、958-984、1401、1263、1468）各补一行 SAFETY 指回该协议。
- **工作量**：S(<0.5 天)；**风险**：低（纯注释；不触行为/ABI）。

### 10-3 win.rs 1594 行单文件承担四种职责，建议按既有分节拆 win/ 目录 — P2 · 可维护 · proven
- **证据**：`crates/desktop/moiren-plugin-host/src/win.rs`（1594 行）分段（逐段读过）：
  | 行区间 | 职责 |
  |---|---|
  | 1-101 | imports、常量（strip 几何 69-75、GDI 主题镜像色 77-94） |
  | 102-235 | STA 后端：WinWake/WinBackend/OleGuard、ResizeControl、HostCallbacks |
  | 237-290 | 状态结构（StaState 等）+ DPI 几何 helper |
  | 292-476 | caption strip 几何/命中测试/图标 blit + 窗口类注册 |
  | 478-569 | STA 线程入口与消息循环 |
  | 571-1151 | StaState 命令处理与编辑器生命周期（open/attach/close/timer/shutdown） |
  | 1153-1566 | 三个 wndproc（wrapper_wndproc 单函数 ~370 行：WM_SIZE/DPI/strip 鼠标/NCCALCSIZE/NCHITTEST/PAINT/CLOSE） |
  | 1568-1594 | 颜色锚定测试 |
  12-10 已知项记 1430 行（WIP），现 1594 行，11 天 +164 行，趋势未扭转。
- **问题**：窗口类注册、STA 泵/命令队列、编辑器 HWND 嵌入生命周期、caption strip UI 四件事正交演化；任何 strip 视觉改动都要在 1594 行里跨 5 个区域跳读。crate 仅 4 文件 2.2K 生产行，`lib.rs` 门面干净，痛点集中在 win.rs 单体。
- **建议**：拆成 `win/{mod.rs, editor_window.rs, caption_strip.rs}`（icons.rs 保持）：`mod.rs` 收 WinBackend/WinWake/StaState/命令 drain/线程循环（~600 行）；`editor_window.rs` 收 ResizeControl + create_wrapper_window + attach_into_existing_window + open/close 生命周期（~400 行）；`caption_strip.rs` 收 StripButton/rects/颜色/blit/WM_PAINT 与 strip 鼠标逻辑（~300 行，含颜色锚定测试）。wndproc 保持文件内 static fn，`WindowUserData` 经 `pub(super)` 共享。**不做**：不引入 trait 抽象、不把 strip 迁移到 GPUI、不改任何行为。顺带解决拆分后 `#![allow(unsafe_code)]` 的粒度。
- **工作量**：M(1–2 天)；**风险**：中（纯移动 unsafe FFI 代码；Windows-only 的真实 HWND 生命周期无 CI 自动验证，需人工过一遍插件编辑器冒烟）。

### 10-4 NodeKind::strip_channels 每次调用分配 PortLayout 的 Vec — P2 · 性能 · proven
- **证据**：`crates/moiren-core/src/graph/model.rs:97-102`：
  ```rust
  pub fn strip_channels(self, channels: usize) -> usize {
      self.port_layout(channels)
          .outputs
          .first()
          .map_or(channels, |spec| spec.constraint.channels())
  }
  ```
  `port_layout`（model.rs:108-160）每次返回含 `Vec` 的 `PortLayout`——dynamics 类即 2+1 次堆分配。消费面全在 UI 每帧渲染路径：`crates/moiren-app/src/ui/pages/mixer/page.rs:227`、`crates/moiren-app/src/ui/shell/tray_mixer.rs:282`、`crates/moiren-app/src/ui/pages/graph/node_inspector.rs:153-154`、`crates/app/moiren-service/src/service/graph/mixer.rs:46`。
- **问题**：一个"查询"API 隐藏了分配；mixer 页每个节点每帧调用一次，GPUI 重绘期间是稳定的分配抖动。非 RT、不会爆音，但与"查询不建模"的意图相悖，也让 profiler 输出混入噪声。
- **建议**：给 `NodeKind` 加一个无分配的私有匹配直接产出首输出宽度（Sink → channels；ChannelSplitter → 1；其余 → channels），`strip_channels` 改走该匹配；`port_layout` 仍保留给建港/validate。不改任何签名。
- **工作量**：S(<0.5 天)；**风险**：低。

### 10-5 LogicalGraph::incoming_channels 仅测试消费，app 手工重扫同一段逻辑 — P3 · 简洁 · proven
- **证据**：`crates/moiren-core/src/graph.rs:234-245`（doc 声称"Sidechain presentation uses it"）。全仓 grep 显示生产代码零调用，仅 `crates/moiren-core/tests/graph.rs:545-603`、`src/graph/sidechain_tests.rs` 使用；而 app 同一段"找落在该端口的边 → 取源端口宽度"被手写，如 `crates/moiren-app/src/ui/pages/graph/node_inspector.rs:343-348`：
  ```rust
  let wired = graph
      .edges()
      .iter()
      .find(|edge| edge.dst_port() == port.id())
      .and_then(|edge| graph.get_port(edge.src_port()).ok())
      .map(|source| source.channels());
  ```
  另见 `crates/moiren-app/src/ui/pages/graph/graph_canvas.rs:422,923-925`。
- **问题**：核心 crate 提供了正确抽象却没人用，UI 各自重扫 edges；sidechain 宽度语义若变化要改多处。
- **建议**：把 node_inspector / graph_canvas 的手写改为调用 `incoming_channels`；若 review 后认为该 API 语义不对，则删除它并把测试改写为对 app 侧实现的规约。二选一，不留"只有测试在用的 pub fn"。
- **工作量**：S(<0.5 天)；**风险**：低。

### 10-6 core 侧链语义测试在单元/集成两层近乎逐行重复 — P3 · 测试 · proven
- **证据**：`crates/moiren-core/tests/graph.rs:519-605`（`plugin_sidechain_inputs_accept_flex_widths_under_the_common_rules`、`plugin_sidechain_edges_follow_the_cycle_rule`）与 `src/graph/sidechain_tests.rs:16-100`（`sidechain_inputs_accept_any_upstream_width_while_main_stays_exact`、`sidechain_edges_participate_in_cycle_detection`）是同场景双写：同为 `Plugin(1)+sync_plugin_ports(1,&[2])` setup，逐条相同的断言（flex 宽接入、Exact 主输入拒绝、占用规则、`incoming_channels` 诚实性、CycleDetected、并行支路放行）。差异只有 helper 命名（`out/in0` vs `output/input`）。
- **问题**：同一公共 API（`sync_plugin_ports`/`connect` 均为 pub）跑两遍没有增量价值；语义微调时要同步改四处字符串/断言，漂移时两层断言还会给出矛盾信号。
- **建议**：保留 `sidechain_tests.rs`（单元层）为唯一事实；`tests/graph.rs` 的两个集成测试删除，或改写为单元层没有的角度（如经 `validate()` 的全图级断言组合）。**不做**：不合并整个测试文件——集成层对拓扑/校验的其余覆盖是有效的。
- **工作量**：S(<0.5 天)；**风险**：低。

### 10-7 audio-clock 的 QPC unsafe 无 SAFETY，而同仓 vad-protocol 对同一调用有 — P3 · 可维护 · proven
- **证据**：`crates/audio/moiren-audio-clock/src/latency/clock.rs:16,36` 两处 `unsafe { QueryPerformanceFrequency/Counter }` 无 SAFETY；crate 注释（lib.rs:10-12）只声明"`latency::clock` holds the only unsafe block"。同仓库 `crates/audio/moiren-vad-protocol/src/vad/pcm_bridge.rs:225` 对相同的 QPC 调用写了论证：`// SAFETY: this worker-only diagnostic owns writable counter storage.`
- **问题**：规则执行不一致；两行注释即可消除疑问（传出参数有效性、`.ok()` 已检查返回值）。顺带 lib.rs:11 的单数"block"与实际两处调用不符。
- **建议**：两处各补一行 SAFETY；把 lib.rs:11 措辞改为复数或"calls"。
- **工作量**：S(<0.5 天)；**风险**：低。

## 3. 做得好、应保持的（≤5 条，带证据）

1. **连线规则的单一所有权**：`check_edge`（`crates/moiren-core/src/graph.rs:501-522`）被 `connect`/`can_connect`/`validate`/`set_node_channels`/`sync_plugin_ports` 五处复用，`set_node_channels` 的 stranded 判断注释明确写"用 connect 的同一条规则"（graph.rs:298-300）——core 最重要的正确性设计，保持。
2. **vad-protocol 的文本守卫 + 逐位翻转测试**：`abi_conformance.rs` 的 include_str 模式与 `create_reply.rs:94-108` 的全字节翻转断言（128×8 个 bit 全试）是整个仓库协议健壮性的样板，10-1 只是扩展它而非替换它。
3. **vad-protocol 的 unsafe 纪律**：每个无 unsafe 子树都 `#[forbid(unsafe_code)]`（vad.rs:13-30），34 处 unsafe/34 条 SAFETY 一一对应且论证具体（如 pcm.rs:201-203 对槽保留期、control_io.rs:268 对 Box 钉住）——新 unsafe 的对照标准。
4. **主题镜像的漂移守卫**：`STRIP_THEME_MIRRORS`（lib.rs:24-42）把手抄色发布给唯一能同时看到两边的 app 做活体比对，win.rs:1568-1594 再用测试钉住注释里的 RGB 值——GDI 不能吃 Hsla 的约束下，这是正确的双层防漂移形态。
5. **`shadow-rt` 的最小暴露**：feature 只门控 resampler 的 `push`/`produce`/`queued_frames`/`free_frames` 四项（resample.rs:94-182），生产 owner 逐帧路径不带这些 API，消费方仅 tools/rt-check（rt-check/Cargo.toml:16）——测试面与生产面的分界清晰，保持。

## 4. 已知项现状（只写有变化的）
- **rt-check 镜像常量漂移锁**：**已解决**。cb31db8c（2026-12-11，"remediate the 2026-12-10 repo-steward audit findings"）加入 `mirrored_constants_reconcile_with_their_truth_sources`（tools/rt-check/tests/professional_rt.rs:127-181），覆盖现存全部 5 个镜像常量（`NATIVE_TEARDOWN_DEADLINE` ↔ windows-audio lib.rs；`MIN/MAX_SAMPLE_RATE_HZ`、`MAX_BUFFER_FRAMES`、`MAX_CHANNELS` ↔ negotiation.rs），且非 Windows 下镜像漂移同样会红。详见 10-3 的结构评估。
- **plugin-host/win.rs 膨胀**：**未扭转**。12-10 记 1430 行（WIP），HEAD 1594 行（11 天 +164），见 10-3 拆分建议。
- **i18n 的 `eprintln!`**：**前提已过时**。HEAD 的 `t!` 宏（src/lib.rs:31-34）仅转发 `rust_i18n::_tr!(..., _minify_key = false)`，全 crate 无 eprintln（唯一 println 是 build.rs:4 的 cargo 指令）；缺键回退=键本身，由 language.rs:59-65 的测试钉住。
- **audio-hack-lab 机器名**：按任务边界只看代码结构；`scripts/vad-soak.ps1:14` 的 `ExpectedComputer = 'DRIVER-TEST'` 为泛化默认值，未见个人机器名，不重报。

## 5. 未覆盖 / 未核实
- 只读约束下未运行任何 cargo 命令；所有"测试是否通过/覆盖"判断均来自阅读与 grep，未执行验证。
- vad-protocol 的 cfg(windows) 模块（control_io.rs 836、client.rs 645、pcm.rs 595、discovery.rs）只读了模块头、关键 unsafe 片段与 SAFETY 抽查，未逐行审 IPC 状态机与 overlapped 生命周期正确性。
- audio-clock 的测试（~3.9K 行）与 src 其余部分（clock.rs 离线拟合、stats.rs、latency/budget、telemetry）只读了模块头与职责声明。
- moiren-ui-kit 的控件实现细节（fader.rs 897、actions.rs 503、overlay_scrollbar.rs 295）只读了头部、pub 项清单与 feature 门控，未审交互逻辑正确性。
- tools/audio-hack-lab/lab/src/main.rs 只看代码结构（模块头、函数清单）；其中的实验 unsafe 未经审，也不应按生产标准审。
- scripts/vad-soak.ps1 只核对了参数头与引用面（CI/文档），287 行正文未逐行审。
- win.rs 的窗口行为正确性（真实 HWND、DPI、销毁顺序）无法静态证明；10-3 的拆分与 10-2 的协议注释都以人工冒烟为验收。
- 行数口径：正文采用含空行的文件行数（与任务书一致）；用 `Measure-Object -Line` 得到的净行数会系统性偏小（如 win.rs 1514 vs 1594），引用时注意口径。
