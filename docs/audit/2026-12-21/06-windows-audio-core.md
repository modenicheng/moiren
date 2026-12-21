# 06 windows-audio-core 重构审查

状态：只读审计，基线 main @ 625365bd（2026-12-21）
范围：`crates/moiren-windows-audio/src/*.rs` 直属（session_mixer / wasapi / bridge / engine_backend / catalog / negotiation / win32_raii / swdevice / capture* / process_loopback* / physical* / probe* / exclusive_probe* / session* / native / codec / capture_packet / buffer_support / format / asio.rs），`src/asio/`，`src/capture/`，`src/{catalog,exclusive_probe,physical,probe,process_loopback,session,session_mixer,swdevice,usbip_playback,wasapi}` 子目录，`examples/`，`tests/`；`src/engine_backend/`、`src/vad/`、`src/virtual_owner/` 不在本片（仅读依赖方向）。

（行数为非空行统计，`Measure-Object -Line`；分片范围实测 src 直属+子目录（不含 engine_backend/、vad/、virtual_owner/）+ examples/ + tests/ ≈ 96 文件 / 23.4K 行，其中 src 侧生产 ≈ 19.1K、examples 3.7K、tests/ 0.4K。）

## 结论（≤10 行）

- 未发现 P1：RT 回调路径（asio/callback.rs、bridge.rs、wasapi read/write）逐点干净；teardown/open 有界体系已落实（X13 专业路径部分已闭合）。
- crate 确实过大（src ≈ 38.7K 行），但根因不是单一 god 文件，而是**四类消费者共用一个 crate**：engine 传输、会话混音器+UI 行模型、设备目录、探针/示例。
- 建议拆 1 个 crate（session_mixer+catalog+session gate → `moiren-windows-sessions`，≈3.2K 行），探针维持 feature gate 或第二步再拆；**原生传输（asio/wasapi/capture/bridge/engine_backend ≈ 12K 生产行）不建议再切**——共享线程模型、RAII 工具箱与协商内核，切了反而更差。
- session_mixer.rs（1722 行）是最大 god 文件：worker+COM 订阅+移动编排+行分组+图标+测试同居，且行模型被 UI 直接消费。
- COM 枚举样板复制 ≥5 份；共享 helper（negotiation.rs）反被 `probe-tools` gate 锁死，生产用不上自己 crate 的抽象。
- `asio/probe.rs`（752 行示例专用逻辑）无 gate 进库，连带 `anyhow` 进了生产依赖。
- SAFETY 覆盖两极分化：RT 关键文件好，catalog.rs（4/0）与 swdevice（26/0）是缺口。

## 1. 规模与拆分评估

### 1.1 模块表（分片范围内，非空行）

| 模块 | 行数 | 文件数 | 职责 | 内聚度 | crate 内被谁 use |
|---|---|---|---|---|---|
| `session_mixer.rs`+`session_mixer/` | 2371 | 5 | COM 会话枚举/音量写/移动编排/图标/meter 行模型 | 中（worker+模型混居） | 仅 app 层（moiren-service、moiren-app 6 文件）；传输路径不用它 |
| `asio/`（+asio.rs 104） | 4826 | 12 | ASIO 注册表/能力探测/流/回调/测试 | 高（abi/driver/callback/stream 分层清晰） | engine_backend/physical、examples/asio_probe |
| `usbip_playback.rs`+dir | 2351 | 8 | USB/IP UAC2 虚拟设备、命名、PCM 桥 | 高 | vad/provider（07 片） |
| `wasapi.rs`+`wasapi/` | 1490 | 3 | WASAPI Shared/Exclusive 流 | 高（notifications、format_negotiation 已拆出） | engine_backend/physical |
| `capture.rs`+`capture/` | 967 | 6 | 共享捕获生命周期（含进程环回复用） | 高 | engine_backend（ProcessOwner）、session_mixer/meters、process_loopback |
| `process_loopback.rs`+dir | 912 | 6 | 进程环回激活/流/meter | 高 | engine_backend、session_mixer/meters |
| `bridge.rs` | 695 | 1 | RT 边界环（Ring/Src/Tone/ProcessSource） | 高 | engine_backend、wasapi、asio |
| `engine_backend.rs`（仅文件） | 657 | 1 | 后端编排（prepare/observations/absence 接线） | 高（实现都在子目录，07 片） | service 层经 EngineBackend trait |
| `catalog.rs`+`catalog/` | 712 | 2 | 设备目录快照+通知 | 中（含探针线程池） | app-service |
| `physical.rs`+dir、`exclusive_probe.rs`+dir、`probe.rs`+dir、`swdevice.rs`+dir | 2414 | 11 | probe-tools 探针（feature-gated） | 中 | 仅 w00_*/exclusive_probe 示例 |
| `negotiation.rs` | 487 | 1 | WASAPI 协商内核 | 高 | wasapi、catalog、探针栈 |
| `win32_raii.rs` | 293 | 1 | COM/句柄 RAII 工具箱 | 高 | 全部原生模块 |
| `codec.rs`/`capture_packet.rs`/`buffer_support.rs`/`format.rs`/`native.rs`/`session.rs` | 752 | 7 | 编解码/包借用/缓冲约束/流契约/激活门 | 高 | 传输路径 |
| `examples/` + `tests/` | 4145 | 24 | 硬件验收示例 + 集成测试 | — | — |

### 1.2 crate 是否过大、怎么拆

**过大。** src 全量 103 文件 / 38.7K 行（含 07 片），生产约 28K。但行数不是本质问题：`asio/`、`wasapi`、`bridge`、`negotiation`、`win32_raii` 各自内聚、按线程模型文档组织。本质问题是**消费面分裂**——grep 证实四组消费者互不重叠：

1. **engine 传输**（asio、wasapi、bridge、engine_backend、capture、process_loopback、negotiation、win32_raii、native）：消费者是 moiren-service 的 host 与 moiren-engine 契约。≈12K 生产行，围绕 `NativeStream`/`EngineBackend` 两个 trait + 一份线程模型文档，**内聚，不要再拆**。切出 asio-crate/wasapi-crate 会把 negotiation、win32_raii、bridge 挤成第四个共享 crate 或制造环依赖，收益小于成本。
2. **会话混音器 + 行模型**（session_mixer 全部 + catalog + session gate）：消费者只有 moiren-service 与 moiren-app UI；传输路径、engine_backend、asio、wasapi 均 0 引用（grep 全仓证实）。`moiren-app/Cargo.toml:32` 直接依赖本 crate，UI 6 个文件把 `ApplicationSession`/`EndpointSessions`/`ApplicationIcon`/`SessionRowKind`/`ApplicationMeter` 当视图模型（见 06-1）。
3. **探针/示例**（probe-tools 四目录 + asio/probe.rs + examples/ 3.7K）：仅开发者验收用，编译隔离已由 feature gate 解决大半。
4. **虚拟设备簇**（usbip_playback 2.4K；vad/virtual_owner 属 07 片）：自带 git fork 依赖（usbip-audio），是独立的候选边界，由 07 片定内部。

**建议分步：**

- **第一步（收益最大）：拆 `moiren-windows-sessions`**，收 session_mixer（2371）+ catalog（712）+ session/（158）≈ 3.2K 行。边界：行模型（`ApplicationSession`、`EndpointSessions`、`SessionRowKind`、`ApplicationIcon`、`ApplicationMeter`、`ApplicationWindow`、`ApplicationLevel`、`MoveStatus/MoveFailure`、`SessionWrite`、`MoveApplication`、`SessionMixer`、`CatalogSnapshot` 系）为 pub 面；COM worker（`mod native`、Subscription、Policy、icons、meters）转 pub(crate) 或私有。依赖方向处理：`ApplicationMeter` 定义移入新 crate，`process_loopback/meter.rs` 留在传输 crate 并反向依赖新 crate（audio → sessions 单向，无环）。feature gate：新 crate 无 gate；传输 crate 的 `probe-tools`/`vad-probe` 原样保留。CI 映射：`[package.metadata.moiren.ci]` tier/platform 复制一份，`features-test`/`features-lint` 随迁；`docs/development/crates/` 新增一页、`moiren-windows-audio.md` Layout 段删两行、`windows-audio-threads.md` 中 `moiren-session-mixer`/`moiren-app-meter` 行的归属更新。收益：UI/app 构建图脱离 windows 传输特性面；行模型演进不再动传输 crate；传输 crate src 减 ~8%。
- **第二步（可选，收益中等）：探针出库**成 `moiren-windows-probes`（或维持现状）。收益是擦掉 `negotiation.rs:8-11,76-115`、`win32_raii.rs:225`、`process_loopback.rs:20`、`lib.rs:82-92` 的 `#[cfg(feature)]` 散布，`anyhow` 出生产依赖（见 06-5）。代价：probe 依赖的 `win32_raii`/`negotiation` 内部项要提 pub 或复制。**不急**，gate 已把编译隔离做对。
- **明确不做**：拆原生传输；把 `engine_backend.rs`+dir 的组织打散（file+同名目录模式在全 crate 四处一致使用，见 1.3）。

### 1.3 文件+同名目录组织：清晰，保持

`wasapi.rs`+`wasapi/`、`session_mixer.rs`+`session_mixer/`、`usbip_playback.rs`+`usbip_playback/`、`engine_backend.rs`+`engine_backend/` 用同一模式：根文件承载公开类型与入口，同名目录承载拆件（`wasapi/notifications.rs`、`wasapi/format_negotiation.rs`、`session_mixer/{icons,meters,policy,meter_readings}.rs`）。`wasapi.rs:38-43` 与 `session_mixer.rs:10-19` 都有显式注释声明拆件归属。例外是 `session_mixer.rs` 根文件自己仍 1722 行（06-2）。

## 2. 发现清单（按优先级排序，≤12 条）

> P1：无（RT/COM/teardown 逐点核查未发现正确性或实时安全问题）。

### 06-1 UI 直接消费 session_mixer 行模型，平台 crate 成为 UI 依赖 — [P2] · [架构] · [proven]
- **证据**：`crates/moiren-windows-audio/src/session_mixer.rs:1437-1457`
  ```rust
  pub struct ApplicationSession {
      pub key: String,
      pub kind: SessionRowKind,
      pub name: Option<String>,
      /// Primary executable icon, when observed for an application in this row.
      pub icon: Option<Arc<ApplicationIcon>>,
      ...
      pub meter: Option<ApplicationMeter>,
  ```
  消费方：`crates/moiren-app/src/ui/shell/capture/virtual_inputs.rs:10`、`ui/pages/graph/virtual_apps.rs:11`、`ui/pages/graph/vad_sessions.rs:24-40`、`ui/pages/graph/graph_canvas_view/nodes/{applications.rs:14,shared.rs:13}`、`ui/pages/graph/tests.rs:5754`；app 层 re-export `crates/app/moiren-service/src/service/model.rs:68`；依赖声明 `crates/moiren-app/Cargo.toml:32`。
- **问题**：`ApplicationSession` 同时是 COM 观察产物（worker 从 `group_sessions` 产出）和 UI 行模型（含图标像素、meter 句柄）。UI 层演进（改行、加列、换图标缓存）必须改平台传输 crate 并过它的 CI；UI 构建图被整个 windows 传输 crate 连带。这是"crate 太大"感受的直接来源之一。
- **建议**：按 1.2 第一步拆 `moiren-windows-sessions`；行模型类型成为新 crate 的全部 pub 面，`mod native`（session_mixer.rs:72-1405）随迁并降为私有。明确不做：不改行模型字段语义、不动 `SessionMixer` 的 mailbox 协议。
- **工作量**：M；**风险**：低（控制侧、纯移动；不触及 RT/COM 线程归属，COM 对象仍在同一 MTA worker）。

### 06-2 session_mixer.rs 1722 行 god 文件：worker/订阅/移动编排/行分组同居 — [P2] · [可维护] · [proven]
- **证据**：`src/session_mixer.rs` 单文件含：`SessionMixer`+`Mailbox`+`run()`（L119-658）、移动编排 `begin_move`/`observe_move`（L660-773）、图标缓存 `update_icons`（L775-809）、meter 协调 `reconcile_meters`/`all_render_sessions`（L811-902）、COM `Subscription`/`NativeSession`（L1000-1389）、行分组与模型（L1409-1552）、6 个内联测试（L407-521、L1589-1722）。`run()` 一函数七阶段：
  ```rust
  fn run(mailbox: &Mutex<Mailbox>) {
      ...
      loop {
          let (targets, write, queued, monitoring, resets) = { ... };   // 取件
          endpoints.retain(...); entry.refresh(...);                    // 刷新
          if let Some(write) = write...entry.write(...);                // 写入
          if let Some(queued) = queued... begin_move(...);              // 移动
          moves.retain(...observe_move...); reconcile_meters(...);      // 观察/表
          update_icons(...); let rows: Sessions = endpoints...collect(); // 发布
  ```
  （`src/session_mixer.rs:523-658`，节引 L533-634）
- **问题**：任何一处改动的阅读半径是全文件；COM 订阅层（可独立测）与编排层无边界。子模块 `icons/meters/policy` 已存在，证明拆分模式可行，根文件只是没跟上。
- **建议**：拆 `session_mixer/{worker.rs, subscription.rs, move_flow.rs, rows.rs}`：worker=SessionMixer/Mailbox/run；subscription=Subscription/NativeSession/track_session/call；move_flow=QueuedMove/WaitingMove/begin_move/observe_move/policy 接线；rows=行模型+group_sessions（若 06-1 落地则 rows 进新 crate）。顺带做 06-7 的 diff-then-clone。明确不做：不改 mailbox 并发协议、不动 COM 注册/注销顺序。
- **工作量**：M；**风险**：低（控制侧；COM 所在线程不变）。

### 06-3 MMDevice/会话枚举 COM 样板复制 ≥5 份，共享 helper 被 gate 锁死 — [P2] · [架构] · [proven]
- **证据**：`src/negotiation.rs:85-99` 已有共享 helper 却仅探针可用：
  ```rust
  #[cfg(feature = "probe-tools")]
  pub(crate) fn open_endpoint_device(
      endpoint_id: &str,
  ) -> windows::core::Result<windows::Win32::Media::Audio::IMMDevice> {
      ...CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?...
      unsafe { enumerator.GetDevice(&HSTRING::from(endpoint_id)) }
  ```
  生产路径各自复制：`wasapi.rs:123-179`（resolve_endpoint）、`wasapi.rs:396-415`（open_device）、`session_mixer.rs:1028-1065`（Subscription::open）、`session_mixer.rs:904-923`（active_render_ids）、`catalog.rs:424-435`（probe_endpoint）、`catalog.rs:443-496`（snapshot_with）。会话枚举再复制两份：`catalog.rs:177-225`（sessions）与 `session_mixer.rs:1067-1090`（gather），都走 `GetSessionEnumerator`+`GetCount`+`GetSession`+裸 vtable `GetProcessId`（catalog.rs:186-190、session_mixer.rs:1304、1328）。
- **问题**：`endpoint_data_flow`/`mix_format`（negotiation.rs:76-115）同样 probe-tools-only。同一语义（打开端点→验 flow/state→取 id/名称）六处各自维护 HRESULT 分类与 NUL 校验，语义漂移只能靠测试追。
- **建议**：去掉这三个 helper 的 `#[cfg(feature = "probe-tools")]`（提为 `pub(crate)`），新增 `mmdevice.rs`：`open_device(id|default) -> (IMMDeviceEnumerator, IMMDevice)`、`ensure_active_render(device)`、session 枚举迭代器（`for_session(device, |control| ...)`）。六个调用点收口。明确不做：不改 `BackendError` 分类语义（wasapi.rs `api()` 保持 owner）。
- **工作量**：M；**风险**：低（全部控制侧 COM）。

### 06-4 SAFETY 覆盖缺口：catalog.rs 与 swdevice 0 标注 — [P2] · [可维护] · [proven]
- **证据**：`src/catalog.rs:177-179`（fn 级 unsafe，含裸 vtable）：
  ```rust
  fn sessions(device: &IMMDevice) -> Result<Vec<SessionSnapshot>> {
      unsafe {
          let manager: IAudioSessionManager2 = device.Activate(CLSCTX_ALL, None)?;
          ...
              let pid_result = (Interface::vtable(&session).GetProcessId)(
  ```
  同模式 `catalog.rs:228`（endpoint，含 `memory.0.read_unaligned()` L240/246）、`catalog.rs:428`、`catalog.rs:444`；`swdevice.rs` 9 处、`swdevice/devnode.rs` 8 处、`swdevice/lifecycle.rs` 9 处均无 SAFETY（probe-tools 门内）。抽查 ≥10 处对照：session_mixer.rs 10/11 有 SAFETY、negotiation.rs 用 `# Safety` 段（L200-207、250-253、318-321、345-348）、wasapi.rs 关键 7 处有、capture/wasapi 与 process_loopback 有——缺口集中在 catalog 与 swdevice。全 crate token 计数 513 unsafe / 110 SAFETY（含 unsafe fn 声明，方法学见第 5 节）。
- **问题**：规则 4 要求非显然 unsafe 有论证；catalog.rs 的 fn 级 unsafe 把"显然 COM 调用"与"裸 vtable/未对齐读"混在一个块里，审查时无法局部确认。
- **建议**：catalog.rs 四个函数缩窄 unsafe 到调用点并补 SAFETY（重点 L186-190 vtable 调用、L240-246 read_unaligned）；swdevice 三文件补非显然处。明确不做：不要求 obviously-safe 的 windows-rs 封装调用逐个标注。
- **工作量**：S；**风险**：低。

### 06-5 asio/probe.rs（示例专用）无 gate 进库；anyhow/serde_json 依赖错位 — [P2] · [简洁] · [proven]
- **证据**：`src/asio.rs:24-25`
  ```rust
  /// Pure acceptance-probe logic shared with the `asio_probe` example.
  pub mod probe;
  ```
  无 `probe-tools` gate（同 crate 其余探针模块 `lib.rs:82-92` 全部 gated）。`asio/probe.rs` 752 行是 CLI 解析/进度监控/serde 报告（`probe.rs:27` `pub fn parse_options`、`probe.rs:17` 硬编码 `APPROVED_DRIVER`）。依赖：`Cargo.toml:24` `anyhow` 在 `[dependencies]`，src 内 anyhow 消费者全部是探针模块（grep：exclusive_probe*、probe.rs、physical.rs、swdevice.rs、asio/probe.rs）；`Cargo.toml:27` `serde_json` 在 `[dependencies]`，src 内唯一使用点是测试文件 `asio/capability_tests.rs:368`（经 `capabilities.rs:533-534` `#[cfg(test)] #[path]` 挂载）。
- **问题**：示例逻辑进了库公共面（`moiren_windows_audio::asio::probe::parse_options` 是 pub API），生产消费者被迫编译 anyhow 与 752 行死代码路径；serde_json 冷构建白付。
- **建议**：`asio.rs` 给 `mod probe` 加 `#[cfg(all(windows, target_pointer_width = "64", feature = "probe-tools"))]`；`anyhow` 改 `probe-tools` required optional 或随第一步探针出库；`serde_json` 移 `[dev-dependencies]`。明确不做：不把 probe.rs 的纯逻辑测试搬出（capability_tests 不依赖它）。
- **工作量**：S；**风险**：低。

### 06-6 内核句柄/COM 内存 RAII 平行实现三套 — [P2] · [简洁] · [proven]
- **证据**：`win32_raii.rs:171-181` 已有 `OwnedHandle(HANDLE)`（CreateEventW+Drop CloseHandle）；`asio/stream.rs:27-41` 重复实现同语义私有类型：
  ```rust
  struct Event(HANDLE);
  impl Event {
      fn new() -> Result<Self, BackendError> {
          unsafe { CreateEventW(None, false, false, None) }...
  impl Drop for Event {
      fn drop(&mut self) { let _ = unsafe { CloseHandle(self.0) }; }
  ```
  `session.rs:21-25` 用 `std::os::windows::io::OwnedHandle` + 手动 `from_raw_handle`（第三种）；`vad/endpoint_name/windows_reader.rs:48-55` 自带 `TaskString(PWSTR)` 重复 `TaskMemory` 的 CoTaskMemFree 语义。另有 `asio/driver.rs` 独立 STA `Apartment`（COINIT_APARTMENTTHREADED，与 win32_raii::Apartment 的 MTA 同名不同义）。
- **问题**：句柄所有权审查要在四个文件间对照；`asio::driver::Apartment` 与 `win32_raii::Apartment` 同名不同 apartment 类型，易误用。
- **建议**：`asio/stream.rs::Event` 与 `session.rs` 改用 `win32_raii::OwnedHandle`（或统一 std OwnedHandle，二选一后删其余）；`TaskString` 改 `TaskMemory<u16>`；`driver.rs` 的类型改名 `StaApartment`。明确不做：不合并 MTA/STA 两种初始化语义。
- **工作量**：S；**风险**：低（句柄关闭路径不变；asio Event 不在 RT 线程 drop——由 owner Drop 链保证，改的是包装不是时机）。

### 06-7 session_mixer 每轮全量深克隆快照再比较 — [P3] · [性能] · [proven]
- **证据**：`src/session_mixer.rs:632-645`
  ```rust
  let rows: Sessions = endpoints
      .iter()
      .map(|(id, entry)| (id.clone(), entry.state.clone()))
      .collect();
  ...
      let metadata_changed = *state.snapshot != current;
      if metadata_changed {
          state.snapshot = Arc::new(current);
  ```
- **问题**：每 250ms 轮询与每事件都克隆全部 endpoint→rows（每行多个 String、icon Arc、meter 克隆）再作全等比较；行数少时无感，但这是无必要放大，且 `ApplicationMeter::PartialEq` 是 `Arc::ptr_eq`（meter_readings.rs:104-108），语义上"比较"对 meter 无意义。
- **建议**：diff-then-clone——先在 `endpoints` 与 `*state.snapshot` 间做同 `same_membership`+标量比较，仅变化时重建；与 06-2 拆分同批做。明确不做：不改 `snapshot_and_move_updates` 的 Arc 交换协议（读者侧无锁，是对的）。
- **工作量**：S；**风险**：低（控制侧）。

### 06-8 ASIO detach barrier 忙等最长 2 秒 — [P3] · [性能] · [proven]
- **证据**：`src/asio/callback.rs:131-151`
  ```rust
  let deadline = std::time::Instant::now() + crate::NATIVE_TEARDOWN_DEADLINE;
  while READERS.load(Ordering::SeqCst) != 0 {
      if std::time::Instant::now() >= deadline { ...log::error!(...); return; }
      std::thread::yield_now();
  }
  ```
- **问题**：健康路径微秒级返回（注释说明），但楔死驱动场景下控制线程在 2 秒内 100% 空转一核（`yield_now` 无等待）；Stop/退出的响应性目标本已由 deadline 保障，忙等只是烧 CPU。
- **建议**：`std::thread::sleep(Duration::from_micros(200))` 或 `park_timeout` 替代 yield_now；语义（有界+弃置）不变。明确不做：不改 barrier 的 SeqCst 协议。
- **工作量**：S；**风险**：低（控制侧 teardown；非 RT 线程）。

### 06-9 prepare_with_native 一函数五阶段（约 180 行） — [P3] · [可维护] · [proven]
- **证据**：`src/engine_backend.rs:195-376`：预算计算（L243-265）、Update 快路径校验（L207-242）、节点分派（Software/Application/Physical/Virtual，L272-333）、物理组准备+fallback（L334-346）、虚拟传输组装（L350-371）。`#[allow(clippy::too_many_arguments)]` 已出现在同文件 `prepare_process`（L468）。
- **问题**：新增一种 InputSource/OutputTarget 要读懂全函数；Update 路径与 Full 路径的校验规则（L213-236 vs L278-331）已有轻微平行，容易漂移。
- **建议**：抽 `validate_update_io(...) -> Result<(), BackendError>`、`io_budget(...)` 两个纯函数；节点分派保持。明确不做：不改 PreparedBackend/Transport 组装顺序（fallback 时序敏感）。
- **工作量**：S；**风险**：低（控制侧 prepare 线程）。

### 06-10 examples/vad_native 平行实现 exclusive WASAPI 客户端，语义双维护 — [P3] · [测试] · [proven]
- **证据**：`examples/vad_native/native.rs`（406 行）自带 exclusive 打开/格式协商/事件驱动 IO；其 BUFFER_ERROR 语义与生产 `wasapi.rs:63-68` 平行：
  ```rust
  // examples/vad_native/native.rs:32-38
  fn capture_packet_available(result: windows::core::Result<()>) -> anyhow::Result<bool> {
      match result {
          Ok(()) => Ok(true),
          Err(error) if error.code() == AUDCLNT_E_BUFFER_ERROR => Ok(false),
  ```
  与 `wasapi.rs:64-66`（`Err(error) if mode == DeviceMode::Exclusive && error.code() == AUDCLNT_E_BUFFER_ERROR => Ok(0)`）同语义两处维护。
- **问题**：探针隔离是 crate 规则刻意的（探针不得影响生产），不算债；但 exclusive 语义细节（BUFFER_ERROR、flags、对齐重试）已两份，一旦生产侧改语义，探针验收结论可能基于旧语义而不自知。
- **建议**：在两处注释互链（"语义 twin：src/wasapi.rs capture_packet_frames"）；若第二步探针出库，把 exclusive 打开序列收进共享探针 crate。明确不做：不让生产代码依赖 anyhow 探针。
- **工作量**：S；**风险**：低。

### 06-11 session_mixer 错误模型是 String，与 crate 其余路径类型化不一致 — [P3] · [可维护] · [proven]
- **证据**：`src/session_mixer.rs:1023-1025`
  ```rust
  fn call<T>(operation: &str, result: Result<T>) -> std::result::Result<T, String> {
      result.map_err(|e| format!("{operation}: {e}"))
  ```
  快照错误直达 UI：`EndpointSessions { error: Option<String>, write_error: Option<String> }`（L1460-1469）。对照：`capture.rs:15-58` 用 thiserror `CaptureError`，`wasapi.rs:71-116` `api()` 映射到 `BackendError` 三分类。
- **问题**：UI 要区分"端点失效/订阅丢失/写被拒"只能 parse 字符串或前缀匹配；i18n 与结构化遥测没有抓手。
- **建议**：快照错误改小枚举（`SessionMixerError::{EndpointLost, SubscriptionLost, WriteRejected(String)}`），Display 保留现有文案；内部日志仍可用 String。明确不做：不改 `MoveFailure`（已是类型化且够用）。
- **工作量**：S；**风险**：低（控制侧；UI 需同批小改）。

## 3. 做得好、应保持的（≤5 条，带证据）

1. **ASIO 回调路径逐点干净**：手写 `SetEvent` extern 避开 `windows::core::Result` 分配（`asio/callback.rs:41-46`）；回调内仅原子与 SPSC 环操作，重入用 CAS 拒绝（L332-339）、underrun 写静音不回放旧设备内存（L376-381）；lease 仲裁显式注释"strictly owner/control-side, never on the callback"（L31-35）。detach 有界且弃置语义写了完整论证（L128-151）。
2. **RT 故障路径的诚实标注**：`bridge.rs:311-325` 的 `unsupported` 在代码原位写明"UNPROVEN INVARIANT (audit X11)"及"Reviews must not cite fault paths as allocation-free"，与 `windows-audio-threads.md:28-36` 一一对应——注释没有漂移。
3. **有界 teardown/open 体系已落地且分层**：`lib.rs:54-71`（2s/资源 + 指向 4× budget）、`engine_backend.rs:60-67`（10s open）、`engine_backend.rs:438-453`（`ProcessOwner::join_within(deadline)` 有界 join + outcome 检查）、`callback.rs:131`（ASIO detach 用同一 deadline）、`catalog.rs:303-316`（5s 探针波 + 测试缩时）。
4. **PacketLease 的显式 fallback 契约**：`win32_raii.rs:87-136`——"Each transport states its own fallback semantics; there is deliberately no shared default"，CapturePacket/RenderSilent 两个变体把 GetBuffer 泄漏路径的静音/计数语义交回各 transport 声明。
5. **meter_readings.rs 的无锁双缓冲发布**：`session_mixer/meter_readings.rs:169-231` 单发布者契约（"one publisher per meter"）写在结构上（publisher 仅测试可构造），读侧三次重试防撕裂；`policy.rs` 把手写 WinRT ABI 风险隔离在 127 行、IID 来源与排除理由（build 26300）注释在案（L17-24）。

## 4. 已知项现状（只写有变化的；没有就写"无变化"）

- **WA-02（wasapi.rs COM 通知对象与格式矩阵同居）——已缓解**：wasapi.rs:38-43 声明并实际拆出 `wasapi/notifications.rs`（182 行，COM `IMMNotificationClient` + 每流注册）与 `wasapi/format_negotiation.rs`（355 行，`select_format`/`negotiate_exclusive`/`negotiate_shared_exact`）。wasapi.rs 现 953 行（含约 150 行测试），格式→codec 矩阵（`codec_for` L743-803、`descriptor` L728-742）仍在根文件，规模已属正常。
- **X13（虚拟边界无 deadline）——本片范围内无变化**：专业路径的有界项均已闭合（发现 3 条证据）；"stopping or retiring a VAD binding still waits for its native drain"（`windows-audio-threads.md:164-167`）指向的代码在 `vad/provider` 与 `engine_backend/virtual_io`，属 07 片，未核实内部。
- **X7（崩溃隔离仅 Rust panic 面）——无变化**（本片无新证据）。

## 5. 未覆盖 / 未核实

- `engine_backend/`（9.7K）、`vad/`（6.3K）、`virtual_owner/`（3.6K）内部不在本片（07 片）；仅核查了对它们的依赖方向（session_mixer/bridge/engine_backend.rs 引用其公开项）。
- `windows` crate 版本对 `IAudioSessionControl2::GetProcessId` 的绑定语义未核实：三处裸 vtable 调用是否为保留 `AUDCLNT_S_*` 成功码所必需（catalog.rs:185 注释声称 convenience binding 丢失成功 HRESULT），未读 vendored windows 源确认（unverified）。
- 全部行数为非空行统计（`Measure-Object -Line`），与含空行的编辑器计数有差（如 session_mixer.rs 非空 1635 / 全文 1722）；发现中的 `path:line` 均为全文行号并已逐一重开核对。
- `unsafe`/`SAFETY` 计数为 token 级（含 `unsafe fn` 声明与 `unsafe impl`），不代表每个 token 都需要 SAFETY；第 2 节 06-4 的缺口结论基于逐处抽读而非计数本身。
- `examples/vad_active_lifecycle/*`、`examples/vad_lifecycle/*`、`tests/` 四个集成测试仅列目录未通读；`asio/capability_tests.rs`、`asio/tests.rs` 仅读头部（fake IASIO driver 组织：元数据驱动 + 事件记录 + owner 线程断言，结构良好，未发现与生产重复的断言面）。
- 未运行任何构建/测试/clippy（只读约束）；`probe-tools`/`vad-probe` gate 的"有消费"结论来自 Cargo.toml `required-features` 与 grep，未实际编译验证 gate 组合。
