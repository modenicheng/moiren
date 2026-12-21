# 07 windows-audio-backend 重构审查

状态：只读审计，基线 main @ 625365bd（2026-12-21）
范围：`crates/moiren-windows-audio/src/engine_backend/`（含顶层 `engine_backend.rs`）、`src/vad/`（含 `vad.rs`）、`src/virtual_owner/`（含 `virtual_owner.rs`）、`driver/vad/`（不含 `build/`、`licenses/`）；实测 33 个 Rust 文件 ≈21.2K 行（生产 ≈10.8K / 测试 ≈10.4K），C++/头/文档 44 个文件 ≈8.2K 行。任务简报中的行数（owner.rs 1251、tests.rs 2473 等）以 read 工具实读为准，与 `Measure-Object` 统计略有出入，下表用实读值。

## 结论（≤10 行）

1. 三块内聚度高于 crate 平均：`vad`/`virtual_owner` 对 06 分片模块的依赖近乎为零（各 1–3 处 `use crate::`），依赖方向已是无环单向，**具备拆分前提**。
2. 拆分结论：**拆"虚拟设备栈"（`vad` + `virtual_owner`，≈10K 行）值得做；拆 `engine_backend` 不值得、也不可行**——它与 wasapi/asio/native/negotiation/bridge 焊死，拆它等于拆掉半个 crate。详见 §1。
3. 没有 P1：RT 回调路径（`boundary.rs`、`Pump::cycle`）零分配有论证，teardown 有界且有 transport 级 budget，C++ DPC 回调无分配/无堆操作。
4. 最值得做的重构是 `provider.rs` 的 `run_playback`/`run_microphone` 镜像状态机（各 ~150 行、6 处 teardown 调用点）与 `SessionState` 的裸 `AtomicU8` 魔数状态——两者叠加使"新增一个方向或一个状态"的改动面翻倍。
5. 测试侧最大成本是 `ABSENCE_PROBE_INTERVAL` 不可注入导致的 5×1.1 s 硬 sleep；`pcm_worker` 侧的注入式设计（fake clock/IO、零 sleep）是正面样板。
6. 协议双写有守卫：`abi_conformance.rs` 用 `include_str!` 直读 C 头并断言常量/IOCTL/结构尺寸/GUID 一致，机制健全。

## 1. 规模与拆分评估

| 模块 | 行数（实读） | 文件 | 一句话职责 | 内聚度 | 与 06 分片模块的 `use crate::` 引用 |
|---|---|---|---|---|---|
| `engine_backend`（含 `engine_backend.rs`） | ≈10.3K | 16 | 物理 endpoint 准入（`physical.rs`）、native worker 生命周期与 epoch（`owner.rs`）、缺席/恢复（`absence.rs`/`recovery.rs`）、观测快照（`observations.rs`）、VAD 绑定胶水（`virtual_io.rs`） | 中高（`owner.rs`/`native_owner` 单函数跨 7 个阶段） | **强**：`bridge`、`native`、`negotiation`、`resample`、`servo`、`asio`、`wasapi`、`capture`、`process_loopback`、`latency`、`win32_raii`，≈12 个引用站点（owner.rs:8-12、physical.rs:5-10、engine_backend.rs:16-18 等） |
| `vad`（含 `vad.rs`） | ≈6.4K | 9 | VAD 控制会话生命周期（`provider.rs`+`lifecycle.rs`）、PCM worker（`pcm_worker.rs`/`transport.rs`）、MMDevice 名称证据（`endpoint_name.rs`/`windows_reader.rs`） | 高 | **弱**：仅 `win32_raii::Apartment` 1 处（windows_reader.rs:4）+ 对 `virtual_owner` 3 处（provider.rs:13-16） |
| `virtual_owner`（含 `virtual_owner.rs`） | ≈3.6K | 9 | RT 边界对象（`boundary.rs`）、虚拟实时时钟（`clock.rs`/`pacer.rs`）、虚拟 owner（`owner.rs`）、provider 契约（`provider.rs`） | 高 | **弱**：`capture::CaptureSession`（owner.rs:2）、`resample`/`servo`（boundary.rs:1，均为 moiren-audio-clock 的 crate 内 re-export）、`win32_raii`、`session`（StopSignal/ActivationGate） |
| `driver/vad`（C++） | ≈8.2K | 44 | ACX/KMDF 虚拟音频设备：流/定时器 DPC（`Streams.cpp`）、共享 PCM 环（`Pcm.cpp`）、时钟数学（`Clock.h`）、控制 IOCTL（`Control.cpp`） | 高 | 协议经 `include/moiren_vad.h` ↔ `moiren-vad-protocol`，由 `abi_conformance.rs` 测试守卫（见 §3-5） |

反向引用：`usbip_playback`（06）→ `virtual_owner` 仅 1 处（usbip_playback/pcm.rs:3-4，`BoundaryProbe`/`PreparedVirtual*`）；`engine_backend` → `virtual_owner` 多处（`ProjectClock`/`VirtualPreparedTransport`/`VirtualResourceSession`/`VirtualBoundaryProvider`）；外部 `moiren-service`/`moiren-app` 共 54 处 `moiren_windows_audio::vad::`/`::engine_backend::`/`::virtual_owner::` 引用（观测类型是 UI 数据源）。

**评估：虚拟设备栈 + 引擎后端是否独立成 crate？**

- **`engine_backend`：不拆。** 它通过 `physical.rs:5-10` 直接打开 `WasapiStream`/`AsioStream`，经 `crate::native::NativeStream` trait 拥有流生命周期，并消费 `bridge`（SPSC 环、refill）、`negotiation`、`resample`、`servo`、`capture`、`process_loopback`。拆出它必须连带 native 传输栈，等于把 `moiren-windows-audio` 本身重命名。它"大"的另一原因是 47% 是测试（`tests.rs` 2473 + `recovery_host_tests.rs` 1288 + 其余），生产密度并不异常。
- **`vad` + `virtual_owner`：可以拆，收益中等，代价可控。** 候选边界是一个"虚拟音频栈"crate（暂名 `moiren-windows-virtual-audio`）：
  - **已有前提**：依赖方向 `vad → virtual_owner → {moiren-vad-protocol, moiren-audio-clock(resample/servo)}` 单向；`engine_backend`、`usbip_playback` 只消费 `virtual_owner` 的 pub 类型。测试自足（`pcm_worker/tests.rs`、`lifecycle/tests.rs`、`boundary/tests.rs` 各自模块内 fake，不依赖 `engine_backend/tests/fakes.rs`）。
  - **两条缝要处理**：(a) `virtual_owner/owner.rs:2` 的具体类型 `capture::CaptureSession`（进程环回 capture 的 join）——`engine_backend/owner.rs:74-96` 已有同形状的 `AuxiliaryOwner` 窄 trait（activate/cancel/status/join(deadline)），在 `virtual_owner` 里定义同等 trait、由 windows-audio 适配即可隔断；(b) 共享小件 `win32_raii.rs`（293 行）与 `session.rs`（StopSignal/ActivationGate，≈200 行）被三方使用——需要一个 ~500 行的共享支撑 crate，或暂时留在 windows-audio 由新 crate 反向依赖（会形成新 crate → windows-audio 的逆向边，不可取）。
  - **收益**：windows-audio 从 ≈43K 降到 ≈33K；驱动相邻代码（provider/lifecycle/pcm_worker + 协议 + `endpoint_name`）获得独立编译单元与 feature 边界（`vad-probe` 与三个 `vad_*` examples 随迁）；从注释看 2026-10 起该区域在密集迭代（night1 outage、kernel audit），独立 crate 降低与 WASAPI/ASIO 无关改动的重建面；USB/IP 与 VAD 共享的 boundary/probe 类型有了明确 owner。
  - **代价**：pub 面迁移 54 处外部引用（机械，但 `engine_backend` 的观测类型语义不能动）；共享支撑件拆分牵动 capture/engine_backend；新 crate 需要自己的 `windows` 依赖声明与 CI 配置。**无性能收益**——性能由 §2-07-9 这类内部事项决定。
  - **分步计划**：1) 先在 crate 内把 `virtual_owner → capture::CaptureSession` 收窄为 trait（S，无行为变化）；2) 移动 `vad` + `virtual_owner` 到新 crate，`engine_backend.rs`/`lib.rs` 用 `pub use` 保旧路径一个过渡版本（M）；3) `win32_raii`+`session` 上移到共享支撑 crate（可与 2 合并做）；4) **明确不做**：不迁移 `engine_backend`，不动 `native`/`wasapi`/`asio`/`bridge`。
  - **若不做**：也可接受——三块在 crate 内已是目录级模块、边界清晰，"太大"主要大在测试与协议搬运；拆分的边际收益是所有权与编译隔离，不是解耦（已经解耦了）。

## 2. 发现清单（按优先级排序，≤12 条）

### 07-1 `run_playback`/`run_microphone` 互为镜像的 ~150 行状态机 — [P2] · [可维护] · [proven]
- **证据**：`crates/moiren-windows-audio/src/vad/provider.rs:617-747`（playback）与 `:876-1024`（microphone）。骨架逐行同构，`teardown_*` 在每个分支重复调用——playback 侧 6 处调用点（641-647、688-694、703-709、713-719、722-728、738-744），microphone 侧同样 6 处：
  ```rust
  } else {
      teardown_playback(
          &mut retired,
          &mut owner,
          &mut bridge,
          &mut writer,
          &mut tickets,
      );
  }
  retired.poll();
  thread::sleep(POLL_INTERVAL);
  ```
  （provider.rs:721-731；microphone 在 provider.rs:998-1008 一字不差地重复，仅函数名不同）
- **问题**：pump 主循环的 phase 结构（poll → quiesce → admit 检查 → ensure owner/bridge → pump → wait → 错误恢复 → teardown）在两个方向各写一遍。2026-10 的 quota/retry 语义改动必须双写（pcm_worker.rs:206-219 与 280-292 的注释也成对出现）；新增第三个方向（如 loopback）要复制第三份。漏改一处 teardown 调用点就是 carrier 泄漏或 double-retire。
- **建议**：把方向差异收敛为一个小 trait（`DirectionIo`：`fn pump(...)`、`fn teardown(...)`、`fn quiesce(...)`、carrier 的 take/restore），`run_worker` 保留唯一一份循环骨架；`RetiredPcm`、`SessionState` 驱动逻辑不动。`pcm_worker.rs` 已经是方向分函数的形态，改动主要在 `provider.rs`。明确不做：不改 `PcmOwner`/协议语义、不动 `RetiredPcm` 的淘汰策略。
- **工作量**：M(1–2 天)；**风险**：低（纯控制侧 worker 重排，有 2316 行注入式测试兜底）。

### 07-2 `SessionState` 用裸魔数与布尔组合表达 owner 状态 — [P2] · [可维护] · [proven]
- **证据**：`crates/moiren-windows-audio/src/vad/provider.rs:412-425`（11 个原子/Mutex 字段），`:524-539`：
  ```rust
  fn status(&self) -> OwnerStatus {
      match self.state.status.load(std::sync::atomic::Ordering::Acquire) {
          0 => OwnerStatus::Starting,
          1 => OwnerStatus::Running,
          2 => OwnerStatus::Failed(
              ...
          ),
          _ => OwnerStatus::Starting,
      }
  }
  ```
  写入侧是 `state.status.store(1, …)`（provider.rs:637、895）与 `store(2, …)`（provider.rs:611）；`activate()` 用 `== 2` 判失败（provider.rs:497）；`prepared()` 是 4 个原子的合取（provider.rs:444-449）。
- **问题**：违反仓库"状态机用类型表达"的取向（同文件 `PcmState`/`PumpState` 都是 enum）。魔数 0/1/2 无命名，`_ => Starting` 把未来新增状态静默映射成 Starting；`prepared()`/`admitted()` 的布尔组合语义分散在三个函数里，读代码要跨 40 行拼装。
- **建议**：定义 `#[repr(u8)] enum WorkerPhase { Starting = 0, Running = 1, Failed = 2 }`，`AtomicU8<WorkerPhase>` 存取封装成两个方法；`prepared()`/`admitted()` 保持，但把判定集中到一个 `fn healthy(&self) -> bool`。明确不做：不合并 `reset_epoch`/`producer_quiesced_epoch`/`consumer_quiesced_epoch` 三元组——那是与 `boundary.rs` 握手协议对应的身份，不该动。
- **工作量**：S(<0.5 天)；**风险**：低。

### 07-3 `ABSENCE_PROBE_INTERVAL` 不可注入，测试硬 sleep ≈8.6 s — [P2] · [测试] · [proven]
- **证据**：`crates/moiren-windows-audio/src/engine_backend/absence.rs:20`：
  ```rust
  const ABSENCE_PROBE_INTERVAL: Duration = Duration::from_secs(1);
  ```
  同文件 `AbsenceMonitor` 已为 `probe_deadline` 提供了测试注入（absence.rs:233-243），唯独节流间隔是硬常量。后果在 `tests.rs`：1969-1970 注释自述"the watch probes at most once per second, so each transition waits out the throttle interval"，随后 `std::thread::sleep(Duration::from_millis(1100))` 出现 5 次（tests.rs:1973、1979、2281、2287、2407）；另有 `owner/idle_tests.rs:134` 的 3.1 s（有注释的一次性旧看门狗回归，可接受）。
- **问题**：≈8.6 s 纯墙钟 sleep 全部花在等一个本可注入的常量上；CI 变慢且对负载敏感（1.1 s 只比 1 s 多 10% 余量）。
- **建议**：给 `AbsenceMonitor` 加 `probe_interval: Duration` 字段（默认 `ABSENCE_PROBE_INTERVAL`），`ProfessionalBackend` 加 `#[cfg(test)] with_probe_interval`；测试设 20–50 ms，sleep 全部换成 deadline 轮询（`poll_resource_settled` 已有此形态）。明确不做：不改生产 1 s 节流值。
- **工作量**：S(<0.5 天)；**风险**：低。

### 07-4 `ProfessionalStreamObservation` 三处重复的 20 字段构造 — [P2] · [简洁] · [proven]
- **证据**：三份近乎相同的构造器：`physical.rs:265-294`（`fn observation`）、`engine_backend.rs:594-627`（`fn process_observation`）、`virtual_io.rs:347-384`（`fn virtual_observation`）。每份都把 11 个计数器字段写成零：
  ```rust
  dropped_frames: 0,
  silent_frames: 0,
  xruns: 0,
  native_callbacks: 0,
  native_dropped_frames: 0,
  native_silent_frames: 0,
  native_xruns: 0,
  engine_blocks: 0,
  engine_busy_100ns: 0,
  ```
  （physical.rs:278-286；另两份逐字相同）
- **问题**：给观测结构加一个字段（UI 面板常加）要同步改三处；漏一处得到静默的零值新指标，违反"Truthful state"。
- **建议**：在 `observations.rs` 加 `ProfessionalStreamObservation::baseline(node, endpoint, input, master, requested, actual) -> Self`（计数器归零），三个调用点只填差异字段（`absent`/`open_error`/`master`）。
- **工作量**：S(<0.5 天)；**风险**：低。

### 07-5 `Live<T>` 位置元组承载边界 + 三个标志 — [P3] · [可维护] · [proven]
- **证据**：`crates/moiren-windows-audio/src/engine_backend/virtual_io.rs:25`：
  ```rust
  type Live<T> = (T, Arc<AtomicBool>, Option<Arc<AtomicBool>>, Arc<AtomicU64>);
  ```
  消费点全部按位置解构/索引：`.0`/`.1`/`.2`/`.3`（virtual_io.rs:91-93、147、150-155、159-166、187、206-208），`fn failed<T>((_, failed, native_failed, _): &Live<T>)`（:159）靠弃元占位。
- **问题**：四个槽位的含义（carrier、render-liveness、native 失败旗标、timeline reset epoch）只存在于读者脑中；`block()` 里 `live.3.fetch_add(1)`（:153）这类语句需要回跳定义才能读懂。这是"状态散落在元组位置"的典型。
- **建议**：换成 4 字段命名 struct（`RetiredCarrier<T>`），`RtAudioSource`/`RtAudioSink` impl 不变。明确不做：不动 SPSC `(incoming, retired)` 双环协议。
- **工作量**：S(<0.5 天)；**风险**：低（RT 路径仅改名，无行为变化）。

### 07-6 `Admission::matches` 的双 ticket 读取是有意为之却无注释 — [P3] · [可维护] · [high-confidence]
- **证据**：`crates/moiren-windows-audio/src/vad/provider/lifecycle.rs:508-513`：
  ```rust
  pub fn matches(&self, ticket: u64, revision: u64) -> bool {
      revision != 0
          && self.ticket.load(Ordering::Acquire) == ticket
          && self.revision.load(Ordering::Acquire) == revision
          && self.ticket.load(Ordering::Acquire) == ticket
  }
  ```
- **问题**：第二个 ticket load 是 load-bearing 的（`set()` 先 `revision.store(0)` 再 CAS ticket 再写新 revision；读者若在 CAS 前读到旧 ticket、在写新 revision 后读到新 revision，第二次读 ticket 才能拒绝这次撕裂匹配）。但没有任何注释，下一个读者极可能当冗余删掉，打开"旧 revision 被新 ticket 接受"的窗口。
- **建议**：保留双检，加 why 注释说明 `set()` 的存储顺序与该窗口；或给 `set()`/`matches()` 各加一行内存序论证。
- **工作量**：S(<0.5 天)；**风险**：低（只加注释）。

### 07-7 `start_worker` 重复计算线程名与恒定分支 — [P3] · [简洁] · [proven]
- **证据**：`crates/moiren-windows-audio/src/engine_backend/owner.rs:395-415`：
  ```rust
  let (name, class) = if request.master {
      ("moiren-professional-master", moiren_engine::threads::ThreadClass::Rt)
  } else {
      ("moiren-professional-device", moiren_engine::threads::ThreadClass::Rt)
  };
  ...
  let handle = thread::Builder::new()
      .name(if request.master {
          "moiren-professional-master".into()
      } else {
          "moiren-professional-device".into()
      })
  ```
- **问题**：同名 if 写两遍（`name` 被 `register_thread` 移动导致），`class` 分支两侧相同是噪音。小但正好发生在 owner 这个核心文件里，徒增行长。
- **建议**：`let name = if request.master { "…" } else { "…" };` 计算一次，`register_thread(name, ThreadClass::Rt)` 与 `.name(name.to_owned())` 复用。同函数顺带可把 `Transport::status()`（owner.rs:1029-1046）里连续两次 `self.failure()`（两次锁 + `expect`）收敛为一次。
- **工作量**：S(<0.5 天)；**风险**：低。

### 07-8 `vad.rs` 的 39 行纯 re-export shim 过宽 — [P3] · [简洁] · [proven]
- **证据**：`crates/moiren-windows-audio/src/vad.rs:14-39`，一次性 re-export ≈50 个 `moiren_vad_protocol` 项（`IOCTL_*`、`MAX_*`、`Capabilities`、`ControlClient`、`PcmOwner`…），文件头自述目的是"keep every `crate::vad::` path … and the public surface … stable"。外部消费者里真正用到协议常量/底层 client 的只有 examples（`vad_native`、`vad_lifecycle`、`vad_active_lifecycle`、`vad_integration`）。
- **问题**：把 wire-contract 常量提升为 windows-audio 的公共 API，扩大了不必要承诺面；app/service 实际只消费 `WindowsVadProvider`、`EndpointSnapshot`、`PdoState`、`VadEndpointNameTarget` 等少量项。
- **建议**：examples 改为直连 `moiren_vad_protocol`（它们本来就是驱动验收工具，属于协议侧），`vad.rs` 收缩到传输适配器所需的 ~10 项 re-export。与 §1 的 crate 拆分互补：若拆 crate，这个 shim 自然消失。
- **工作量**：S–M；**风险**：低（examples 是 opt-in，非库 API 承诺）。

### 07-9 VAD transport worker 恒定 10 ms QUERY 轮询 — [P3] · [性能] · [high-confidence]
- **证据**：`crates/moiren-windows-audio/src/vad/provider.rs:37` `const POLL_INTERVAL = 10ms`；每个活动迭代都发一次内核 QUERY——`transport::poll(&mut control, current, state)?`（provider.rs:638、896），而 `wait_for_activity` 最长只等 `POLL_INTERVAL`（pcm_worker.rs:437-441），即稳态 PCM 泵送时每秒 ≈100 次 `IOCTL_QUERY`。未激活/未 admitted 的会话退化为 `retired.poll(); thread::sleep(POLL_INTERVAL)`（provider.rs:730-731、1007-1008）的 100 Hz sleep 轮询。
- **问题**：每个 VAD 会话一条专用线程、每 10 ms 一次内核往返。量级上（一次 QUERY 是 spinlock+拷贝）不构成 CPU 问题，但会话数增长时是线性增长的无事件唤醒；根因是协议无 gate/stream 变更通知（协议属分片 10，本次不改）。
- **建议**：短期（S）：对"非 Running 或未 admitted"状态用指数退避（10 ms → 50 ms 封顶），Running 稳态维持 10 ms 以保 reset/gate 变更的响应；长期（M，跨分片）在协议里加一个变更计数器字段，worker 只在计数变化时做完整 QUERY。
- **工作量**：S（短期）；**风险**：低（控制线程，不触 RT/COM 归属）。

### 07-10 `recovery_host_tests.rs` 与 `tests/fakes.rs` 重建同形 harness — [P3] · [测试] · [proven]
- **证据**：`engine_backend/tests/fakes.rs:203-252` 定义 `Faults`（11 个布尔注入位）与 `Gate`；`engine_backend/recovery_host_tests.rs:56-104` 定义自己的 `Fault` enum 与又一个 `Gate`（entered/released/Condvar），并另写一个 fake `NativeStream`（fakes.rs:387-446 的 `FakeNative` vs recovery_host_tests.rs 内的同角色实现）。结构性原因：recovery_host_tests.rs 由 `tools/rt-check/tests/professional_rt.rs:42-95` 以 `#[path]` 逐文件挂载，不经 crate 的 `#[cfg(test)]` 树，拿不到 `fakes.rs`。
- **问题**：两个 harness 对"注入点→owner 行为"的映射各自维护；fakes.rs 增加 注入位（如 `hang_wait`）时 recovery 侧要重写等价物。
- **建议**：把 `Faults`/`Gate`/`native_error`/`absence_error` 提到一个无 `#[cfg(test)]` 的 `engine_backend/fakes_common.rs`，`tests/fakes.rs` 与 `professional_rt.rs` 各用 `#[path]` 挂载（rt-check 已经这么挂 7 个文件，再加一个成本为零）；两个 fake `NativeStream` 保留各自实现（行为编排不同）。
- **工作量**：M(1–2 天，含 rt-check 验证)；**风险**：低。

### 07-11 `VirtualPlaybackSource`/`VirtualMicrophoneSink` 的 builder 三连与 epoch 镜像 — [P3] · [可维护] · [proven]
- **证据**：`crates/moiren-windows-audio/src/virtual_owner/boundary.rs:377-411` 与 `:698-732`：`with_reset_epoch`、`with_reset_fence`、`with_epoch_handshake` 在两个类型上逐字相同（仅文档注释不同），`synchronize_epoch` 也是镜像（:413-441 vs :734-759，方向语义相反：playback 先验 producer、microphone 先发布 producer）。
  ```rust
  pub fn with_reset_epoch(mut self, reset_epoch: Arc<AtomicU64>) -> Self {
      self.observed_reset = self.handshake.as_ref().map_or_else(
          || reset_epoch.load(Ordering::Acquire),
          |handshake| handshake.consumer.load(Ordering::Acquire),
      );
      self.reset_epoch = Some(reset_epoch);
      self
  }
  ```
- **问题**：epoch 握手是这两个类型最敏感的不变量，双写意味着修一处必须记得修另一处；`with_reset_epoch` 里对 `handshake` 的先读后覆盖顺序（先以旧 handshake 初始化 `observed_reset`，再被 `with_epoch_handshake` 重设）已经有些绕。
- **建议**：把 `reset_epoch + observed_reset + handshake` 收进共享的 `EpochState` struct（含 `synchronize_producer_first`/`synchronize_consumer_first` 两个入口），两个边界类型各持一份；builder 方法委托。明确不做：不合并两个 RT `read`/`write` 主体——它们的转发/静音语义确实不同。
- **工作量**：S–M；**风险**：低-中（触碰 RT 对象的 epoch 判定路径，但 `boundary/tests.rs` 1174 行覆盖握手）。

## 3. 做得好、应保持的（≤5 条，带证据）

1. **PCM worker 的注入式可测性**：`PcmIo` trait 抽离驱动 IO（pcm_worker.rs:7-26），`wait_for_microphone` 连 sleep 都作为参数注入（pcm_worker.rs:390-397），2316 行测试全程 fake clock、零真实 sleep。这是全仓库测试设计的正面样板，07-3 应向它看齐。
2. **absence 探测的"unknown 语义"**：off-thread sweep + 2 s deadline + 超时"abandoned as unknown"——不伪造 present/absence 判定（absence.rs:285-334），`the_probe_runs_off_the_calling_thread` 等测试直接钉住 X9 契约（absence.rs:568-589）。
3. **teardown bound 分层**：per-worker 2 s + transport 级 4× budget 共享封顶（owner.rs:47-72、1100-1129），`Worker::fence` 保证被弃 worker 的 late tail 不能再记录失败或花 recovery ticket（owner.rs:237-273）；`Opening::drop` 对未决握手逐 worker fence（owner.rs:326-333）。issue #105 的语义在这里落实得很完整。
4. **C++ DPC 回调零分配**：`VadAudioTimer` 全程栈上 `VAD_PCM_BATCH`、spinlock 内只有有界 `RtlCopyMemory`，completion 统一在锁外 `VadPcmComplete`（Streams.cpp:294-365；Pcm.cpp:262-340）；`TransferTimerSegment` 的三 span 上界有注释与 `NT_ASSERT`（Streams.cpp:256-292）。
5. **协议一致性守卫**：`moiren-vad-protocol/src/vad/protocol/abi_conformance.rs:9` 用 `include_str!` 直读 `driver/vad/include/moiren_vad.h`，断言 24 个标量常量、7 个 IOCTL、6 个结构尺寸与 GUID 逐项一致（:65-171）——C 头是 canonical，Rust 镜像漂移即测试红。双写因此不构成风险。

## 4. 已知项现状（只写有变化的；没有就写"无变化"）

- **X13（虚拟边界无 deadline）——无本质变化，补充当前证据**：`VadSession::stop_and_join`/`Drop` 的 `worker.join()` 仍无界（provider.rs:546-567）；`virtual_io::Boundary::drop` 的 worker join 无界（virtual_io.rs:168-177）；`VirtualPreparedTransport::drop` 与 `VirtualOwner::drop` 的 join/capture join 无界（virtual_owner/owner.rs:73-85、501-514）。缓解仍在：pump 内控制操作各有界、`RetiredPcm` 的 20 ms 快速收集 + 1 s 兜底 drain（provider.rs:30-36、843-857）、`VirtualOwner::stop_and_join` 对 capture 已用 `join_within(NATIVE_TEARDOWN_DEADLINE)`（virtual_owner/owner.rs:482-490）。属于文档化取舍，未见新恶化。
- **X12（prepare 非纯函数）——无变化**：`prepare_with_native` 仍做 COM/registry resolve 与 worker spawn（physical.rs:436-519），这是并行 open 设计的固有形态，且发生在 `moiren-host-prepare` 线程，非回归。
- **X7（崩溃隔离仅 Rust panic 面）——无变化**：驱动侧崩溃仍不隔离；Rust 侧仅靠 `ControlClient` 错误映射降级（provider.rs:270-293）。

## 5. 未覆盖 / 未核实

- C++ 侧仅深读 `Streams.cpp`（864 行）与 `Pcm.cpp`（340 行）；`Clock.h`（490 行调度数学）、`Circuit*.cpp`、`Children.cpp`、`Control.cpp`、`Device.cpp`、`Policy.cpp` 只确认了模块职责，未逐行审。
- 五个巨型测试文件只评估了 harness 形态与 sleep 分布，未逐测试审断言质量（`pcm_worker/tests.rs` 2316、`boundary/tests.rs` 1174、`lifecycle/tests.rs` 829 等）。
- `vad/endpoint_name/windows_reader.rs` 的 SetupAPI/CM 调用链未逐行验证正确性（仅确认 SAFETY 注释覆盖形态）。
- `moiren-vad-protocol` 内部（分片 10）只读了 `abi_conformance.rs` 守卫与其被引用的常量。
- `tools/rt-check` 本体、`driver/vad/tests/`、`STATUS.md`、`PROVENANCE.md`、`EXPERIMENTAL-AUDIO.md` 未读。
- 07-6 的双检意图是从存储顺序推导的，未找到原始设计记录佐证（标 high-confidence 而非 proven）。
