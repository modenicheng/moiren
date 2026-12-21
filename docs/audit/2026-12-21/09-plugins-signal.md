# 09 plugins-signal 重构审查

状态：只读审计，基线 main @ 625365bd（2026-12-21）
范围：`crates/moiren-plugins/**`、`crates/moiren-signal/**`；59 文件 / 27,758 行（生产 16,717 / 测试 11,041）

## 结论（≤10 行）

- 两个 crate 的内部结构总体健康：plugins 的 vst3 已完成子模块拆分（abi/buses/controller/host_objects/message），guarded panic 守卫覆盖全部控制侧调用（34 处、catch_unwind 仅 guard.rs），SAFETY 论证覆盖率高（src 286 处 SAFETY / 441 个 unsafe 块，抽查 12+ 处全部有本地论证或宏级统一契约）；extern 回调内未发现可 panic 的构造（锁毒化均 `unwrap_or_else(into_inner)`，索引全部先做界检查）。
- 主要欠账集中在**三格式样板重复**（RT 管道构造 + aux 零平面替换三份实现）与 **clap/mod.rs 1580 行未按 vst3 先例拆分**；另有一个真实的 RT 漏点（CLAP RT 线程首块惰性 TLS 分配）与一个 RT 锁不对称（VST3 `performEdit` 阻塞锁 vs VST2/CLAP 的 try/原子）。
- moiren-signal 结构几乎没有可挑的：634 处 unwrap/expect 中生产面仅 ≈44 处（7%）且全部是带不变量消息的 `expect`（锁毒化 13 处 30% / 内部状态机不变量 31 处 70%），RT 发布路径零 expect；测试零 sleep、barrier+channel 范本成立；12 处 `#[allow]` 全部有注释理由；4 处 `Box<dyn>` 均不在分配路径上。
- 沙箱残留簇部分清理：legacy 两个包装已删，`probe_candidates_sandboxed` 降为 `#[doc(hidden)]` 测试面且误导文档已修正；scanner 子进程的 `eprintln!` 死投递仍在（父进程 stderr=null）。

## 1. 规模与结构评估

### moiren-plugins（生产 10,929 行 / 测试与示例 7,074 行，共 28 文件）

| 模块 | 行数 | 职责 | 内聚度 | unsafe 块/fn/impl · SAFETY |
|---|---|---|---|---|
| `lib.rs` | 108 | 入口 + 三格式 instantiate 分派（单一 guard 帧） | 高 | 0 · 0 |
| `spec.rs` | 353 | 跨 crate 契约：descriptor/参数/错误/总线布局 | 高（窄面、serde 兼容注释齐） | 0 · 0 |
| `instance.rs` | 128 | `PluginInstance` trait + 多总线 process 视图 | 高 | 0 · 3(类型别名) |
| `guard.rs` | 137 | 控制侧 catch_unwind → `PluginPanic` | 高 | 1(doc) · 0 |
| `module.rs` | 71 | 每路径一个动态库句柄 + CLAP init/deinit 一次性 | 高 | 2/0/2 · 1 |
| `editor.rs` | 169 | Audio/Controller 分离契约、rtrb 通道 | 高 | 0/0/1 · 1 |
| `scan.rs` | 351 | 文件系统候选发现（无插件代码执行） | 高 | 0 · 0 |
| `sandbox.rs` | 871 | 子进程批探测 + 二分隔离 + 文件报告协议 | 高（测试 200 行） | 0 · 0 |
| `scanner.rs` | 186 | 扫描子进程入口（STA + `--probe-files`） | 高 | 2 · 2 |
| `vst2/{abi,mod,pins}` | 198/1053/365 | 声明 / 生命周期+实例+控制器 / pin 布局 | 高 | 0·50·7 · 0/24/8 |
| `vst3/{abi,mod,buses,controller,host_objects,message}` | 1018/1130/584/458/665/421 | ABI / 生命周期+RT 实例 / 总线发现 / 控制器 / 宿主 COM 对象 / 消息 | **已拆分，各文件职责清晰** | 92·55 · 37/46 等 |
| `clap/{abi,ports,mod}` | 576/502/1580 | ABI / 端口发现 / **回调+生命周期+控制器+状态流+扫描未拆** | mod.rs 中 | 19·80 · 19/44 等 |

unsafe 合计：`unsafe` 关键字 771（块 441 / fn 213 / impl 13 / 其余为类型别名与文档）；SAFETY 注释 286 处。抽查（vst3/mod.rs 全文、clap/mod.rs 全文、host_objects.rs 全文、module.rs、scanner.rs、vst2/mod.rs 共 12+ 处）：每处 unsafe 块都有本地 SAFETY 行或落在声明的统一契约下（`vst3/abi.rs:247-251` 宏级契约 + 每个 wrapper 的 `# Safety` rustdoc）；`vst2/abi.rs` 纯声明零 unsafe 块，0 SAFETY 属正常。**跨 FFI panic 面**：三类宿主回调（被插件调用）逐一核对——CLAP `events_size/get`、`out_events_try_push`、timer/params/gui、VST2 `audio_master`、VST3 host_objects 全部 vtable——均为空指针检查 + 界检查 + `lock().unwrap_or_else(into_inner)` 毒化恢复，无索引越界、无裸 unwrap；`host_objects.rs` 所有权模型（`SELF_FREEING=false` + owner Drop 释放、引用计数永不触发删除）在模块头一次声明、处处遵守。

**共享层评估**：三种格式之间存在 ≥3 处同构实现，共享层压力成立——①RT 管道（指针表/零平面/aux 替换，见 09-k1）；②`instantiate`/`instantiate_split`/`instantiate_parts` 三件套（每格式三函数同形）；③参数扫描循环（`clap/mod.rs:905-936` vs `vst3/mod.rs:728-754` vs `vst2/mod.rs:262-287`，各自 ~30 行同构）。**边界**：`spec.rs` 是唯一跨 crate 面，353 行且 serde 兼容注释完整，不需要收窄；ABI 声明层（vst3/clap/vst2 的 `abi.rs`）必须保持每格式独立转录（字节契约），不应抽象。共享层只应取"宿主侧的通用编排"（09-k1 的 plumbing），不碰声明。

### moiren-signal（生产 5,788 行 / 测试与示例 3,967 行，共 31 文件；内联 `#[cfg(test)]` 区含在模块行数内）

| 模块 | 行数 | 职责 | 内聚度 |
|---|---|---|---|
| `types.rs` | 467 | 形状类型 + `sealed::Sealed` 双分发 | 高 |
| `registry.rs` | 676（测试 39） | `Bus` 目录：注册/订阅编排/pump 轮询 | 高（`subscribe_latest`/`subscribe_stream` 平行编排，见 09-k7） |
| `host/mod.rs` | 802（生产 ≈505，内联测试 ≈295） | RtHost/激活事务/准备门 | 高 |
| `host/binding.rs` | 434 | 绑定键/Prepared/发布句柄 | 高 |
| `host/scope.rs` | 186 | 作用域守卫（!Send/!Sync compile_fail 锁定） | 高 |
| `host/slot.rs` | 214 | 生产者 cell（`Box<dyn ErasedCell>` 仅 vtable 间接） | 高 |
| `transport/latest.rs` | 571（测试 ≈380） | Latest 三缓冲 + 写守卫 | 高 |
| `transport/stream.rs`(+tests 503) | 290 | Stream 有界池 | 高 |
| `dispatcher.rs`(+tests.rs 704) | 274 | pump 扇出/退休回收 | 高（两个 Storage 的 step 共享 `Fanout::reclaim_retired` 前奏） |
| `demand.rs` | 196 | demand 缓存/代际 | 高 |
| `budget.rs` | 269 | 字节预算 + Charge 退款 | 高 |
| `storage.rs` | 431 | 模板/池/退休 | 高 |
| `subscriber.rs` | 391 | 订阅者读侧 | 高 |
| `lifecycle.rs`/`sequence.rs`/`error.rs`/`test_alloc.rs` | 219/80/141/102 | 生命周期/序号/错误/TLS 计数分配器 | 高 |

**unwrap 分桶结论**（全 crate 634 处 `unwrap()/expect(`，按生产/测试区域切分）：生产路径 ≈44 处（7%），**全部是带不变量消息的 `expect`，零裸 `unwrap`**（唯一例外是 `#[cfg(test)]` 的 `test_alloc.rs` 与文档示例）；测试/示例 ≈590 处（93%）。生产 44 处再分桶：**锁毒化断言** 13 处（30%，`expect("<gate> poisoned")`——毒化意味着对端线程在临界区内 panic，属 RT 不变量断言，语义正确）；**内部状态机不变量** 31 处（70%，如 "staged sole lease owner"/"snapshotted sender"/"validated prepared table"——均由上文 fallible 校验建立，属合法断言）。**真隐患：0 处**。`host/scope.rs` 的 22 处"unwrap"全部在 compile_fail 文档示例里。RT 发布路径（`scope.rs`/`slot.rs`）零 expect。

**TLS 分配器**（`test_alloc.rs`）：`const { Cell::new(None) }` 常量初始化（:15,24），钩子不分配、不递归；`record` 用 `try_with` 吞掉 TLS 析构竞态；`Frees` 记录前 256 次 dealloc 并带线程 id（供 owner 析构线程断言）。**误报面**：只统计调用 `measure()/frees()` 的线程——其他线程并发分配不计入（有意为之，与 plugins 侧计数器一致）；窗口内 >256 次 dealloc 会在 dealloc 钩子里 `assert!` 失败（`test_alloc.rs:57`）——由测试窗口小保证，是一个隐性上界而非 bug。计数窗口由 `Stop` Drop guard 收口（:68-72,87-92），异常路径也不泄漏启用状态。

**锁/原子**：`host/mod.rs` 的 `slots: Mutex`（准备门）+ `gate: Mutex`（生命周期租约）都只在控制侧触碰；RT 路径只有原子（`demand`/`attempt_sequence`/`retired_receivers`/`host_owner`/`basis`）与 rtrb，无锁。`dispatcher.rs` 零锁零线程，全靠目录所有权 + 原子位图。**`Box<dyn>` 4 处**：`registry.rs:94`（目录 storage，非 RT）、`subscriber.rs:109`（订阅读侧，非 RT）、`host/slot.rs:73`（RT 发布路径会经 vtable 间接调用一次，无分配，可接受）、`registry.rs:235` 返回 `&mut dyn`（非 RT）。**12 处 `#[allow]`**：`types.rs` 5×`private_interfaces`（sealed Shape 分发的必要代价）、`storage.rs` 3×`dead_code`（:110 注释"由后续 transport/dispatcher 消费"）、`test_alloc.rs` 2×`dead_code`（:16-18 注释集成测试场景）、`subscriber.rs` 2×`should_implement_trait`（`next()` 有意与 Iterator 区分）——全部有注释理由，成立。

## 2. 发现清单（按优先级排序，≤12 条）

### 09-k1 — 三格式重复实现 RT 管道构造与 aux 零平面替换 — [P2] · [架构] · [proven]
- **证据**：`crates/moiren-plugins/src/vst3/mod.rs:766-772`、`clap/mod.rs:651-656`、`vst2/mod.rs:514-519`（同一 offsets/指针表构造写三遍）；process 内替换循环 `vst3/mod.rs:1044-1052`、`clap/mod.rs:1021-1029`、`vst2/mod.rs:726-734`：
  ```rust
  // vst3/mod.rs:766-771（clap/mod.rs:651-655 逐行同构）
  let mut aux_input_offsets = Vec::with_capacity(bus_layout.aux_inputs.len());
  for bus in &bus_layout.aux_inputs {
      aux_input_offsets.push(input_slots);
      input_slots += bus.channels as usize;
  }
  ```
- **问题**：同一"主宽度 + aux 总线 → 槽位表 + 每总线零平面 + 连接时指向调用方/否则指向零平面"的逻辑在三个 backend 各写一遍（构造约 80-120 行/格式，process 替换约 50 行/格式），且已出现措辞级漂移：VST3 折叠进 `silenceFlags`、CLAP 折叠进 `constant_mask`、VST2 无标志仅靠真零数据；out-of-range 防御三处写法不同（`vst3/mod.rs:1036` `input_buses.get_mut(native)`、`clap/mod.rs:1013` 同型、`vst2/mod.rs:716-722` `checked_add` 变体）。改一处易漏两处；design 27 的 R-be 语义变更需要三次同步移植。
- **建议**：新增 crate 内部模块 `src/plumbing.rs`：`ChannelPlan::from_layout(main_channels, &layout, max_block_frames)` 产出 offsets + 零平面集合，`refresh_connected(...)`/`refresh_disconnected(...)` 统一替换逻辑，各 backend 用一个 5-10 行闭包把统一的 entry 写进自己的 ABI 结构（`AudioBusBuffers`/`ClapAudioBuffer`/裸指针行）。不动 `abi.rs` 声明与 `spec.rs` 契约；现有 per-format 测试（含零分配测试）保持为行为护栏。
- **工作量**：M(1–2 天)；**风险**：中（触及 RT 路径，必须保持逐块零分配与 `debug_assert` 语义不变；有现成零分配测试兜底）。

### 09-k2 — clap/mod.rs 1580 行单文件承担六种职责，vst3 已示范的正确拆法未跟进 — [P2] · [可维护] · [proven]
- **证据**：`crates/moiren-plugins/src/clap/mod.rs`（1580 行）：41-303 宿主回调与扩展分发（thread-check/gui/timer/params + `ClapHostState`）；281-348 事件队列；350-936 模块加载与实例生命周期、参数收集；938-1115 `ClapAudio::process`；1117-1189 测试实例；1191-1485 `PluginController` 实现；1487-1534 `istream/ostream`；1536-1580 `scan_descriptors`。对照 `vst3/mod.rs:1-7` 的模块文档：vst3 已拆出 `host_objects`/`controller`/`message`/`buses`，mod.rs 只剩生命周期 + RT 实例。
  ```rust
  // vst3/mod.rs:2-7 —— clap 缺这一层的对应物
  //! Split across submodules: `host_objects` holds the preallocated host-side
  //! COM objects ..., `controller` the control-side editor/state surface ...
  ```
- **问题**：本分片基线里"clap/mod.rs 1580 行单文件"问题仍在：宿主回调对象（与 vst3 `host_objects.rs` 完全同构的概念）、控制器实现、状态流、扫描入口混在一个文件，改控制器时要穿过 300 行 FFI 回调；新格式（或复读代码）无法从文件结构读出边界。vst3 的拆分证明本仓库已有可循先例，不拆是惯性而非约束。
- **建议**：镜像 vst3 布局：`clap/host_objects.rs`（thread-check/gui/timer/params 回调、`ClapHostState`、`EventQueue`/`OutEventQueue`、`istream_read`/`ostream_write`）、`clap/controller.rs`（`ClapController` 及其 `PluginController` impl）、`clap/mod.rs` 保留 `load_module`/`instantiate_parts`/`ClapAudio::process`/`scan_descriptors`（或把 scan 并入既有 `clap/ports.rs`）。纯移动，不改任何 FFI 语义与符号可见性。
- **工作量**：M(1–2 天，其中大半是机械搬移)；**风险**：低（不触 FFI 语义，静态可见性不变）。

### 09-k3 — CLAP RT 线程首块发生一次惰性 TLS 堆分配 — [P2] · [性能/RT] · [high-confidence]
- **证据**：`crates/moiren-plugins/src/clap/mod.rs:42-47`：
  ```rust
  thread_local! {
      static THREAD_TAG: u64 = NEXT_THREAD_TAG.fetch_add(1, Ordering::Relaxed);
  }
  ```
  非 `const {}` 初始化 → 每线程首次访问惰性分配 TLS 存储；`clap/mod.rs:963-967` 在 `process` 首块调用：
  ```rust
  if !self.processing_started {
      let host_state = unsafe { &*self.core.host_state };
      host_state
          .audio_thread_tag
          .store(current_thread_tag(), Ordering::Relaxed);
  ```
- **问题**：生产路径上 `instantiate` 在控制线程、`process` 在 RT 线程，两个线程的 TLS 互不相通：RT 线程的第一个 audio block 会触发一次 TLS 存储堆分配，与本 crate "host plumbing per call 零分配"的契约相悖。`tests/plugin_ffi.rs` 的零分配测试测不出来，因为测试在同一线程上先跑 `instantiate`（`clap/mod.rs:531` `main_thread_tag: AtomicU64::new(current_thread_tag())` 已预热该线程 TLS），而生产里恰好是两个不同线程。影响：每个 RT 线程生命周期一次的分配——量小，但它是 RT 契约里唯一已知的漏点，且下次有人复制这个 thread_local 模式时会跟着错。
- **建议**：二选一：① engine 在 RT 线程 boot（加载 plan 前）调用一个 `moiren_plugins` 导出的 `prime_rt_thread_tags()`（内部就是一次 `current_thread_tag()`），把分配挪出块路径；② 把 `THREAD_TAG` 改成可 const 初始化的方案（例如 per-thread tag 由宿主显式传递）。明确不做：不给 CLAP 之外的格式引入线程注册机制（VST2/VST3 无 thread-check 需求）。
- **工作量**：S(<0.5 天)；**风险**：低（不触 FFI 语义；②涉及 std TLS 语义需确认）。unverified 部分：TLS 惰性存储经全局分配器分配是 std 的既定行为，本审计未做实验复现。

### 09-k4 — VST3 宿主回调在插件可触路径上用阻塞锁，CLAP/VST2 同位回调却是原子/try_lock — [P2] · [RT] · [proven]
- **证据**：`crates/moiren-plugins/src/vst3/host_objects.rs:148-169`（`performEdit`，可被插件在任意线程调用）：
  ```rust
  if let Ok(mut tx) = handler.ui_to_rt.lock() {   // :158 阻塞锁
      let _ = tx.push(PluginParamEvent { parameter: id, value });
  }
  ...
  let cb = handler.callbacks.lock().unwrap_or_else(|p| p.into_inner()).clone();  // :165-169
  ```
  对照 `vst2/mod.rs:75` `if let Ok(mut tx) = ctx.ui_to_rt.try_lock()`（VST2 `audioMasterAutomate` 特意用 try）；`clap/mod.rs:259-264` `host_request_callback` 只用原子并有注释 "RT-safe: sets a single atomic flag without allocating, locking, or syscalls"。
- **问题**：三个格式的"插件回调宿主"路径里，只有 VST3 的 `performEdit`/`restartComponent` 用阻塞 `Mutex::lock`。若插件从 process 内调用（违反 VST3 规范，但宿主不能假设插件守规范），RT 线程会阻塞在与控制线程竞争的互斥锁上，最坏情形是一次 RT 超限。VST2/CLAP 的同位代码证明作者已意识到该风险，VST3 是遗漏而非决策。
- **建议**：`perform_edit` 的 `ui_to_rt.lock()` 改 `try_lock()`（满/争用时丢弃事件——本来就 `let _ = push` 丢弃，语义不变），`callbacks` 锁改 `try_lock` 跳过 `mark_dirty`（dirty 位已单独存储，`dirty.store` 在锁外）；`restart_component` 同型处理。加一行注释说明"可自 RT 线程触达，禁止阻塞"。
- **工作量**：S(<0.5 天)；**风险**：低（不触 FFI ABI；只改宿主自身锁策略）。

### 09-k5 — 超长实例化函数阶段混杂：vst3 `instantiate_split_typed` 552 行、clap `instantiate_parts` 343 行 — [P3] · [可维护] · [proven]
- **证据**：`crates/moiren-plugins/src/vst3/mod.rs:388-939`（模块加载→COM 生命周期→总线发现→控制器配对→激活→参数扫描→RT 管道七个阶段在一个函数）；`clap/mod.rs:487-830` 同样七阶段。失败回卷重复 8 个调用点：`vst3/mod.rs:441-461` 定义 `unwind` 闭包，`:468/:489/:557/:622/:694/:706/:716/:790` 手工传全部指针：
  ```rust
  // vst3/mod.rs:468-475（同类调用共 8 处）
  return Err(unwind(
      audio,
      component,
      std::ptr::null_mut(),
      std::ptr::null_mut(),
      std::ptr::null_mut(),
      PluginError::Init(format!("IComponent::initialize returned 0x{result:08X}")),
  ));
  ```
- **问题**：每个新失败点都要人工枚举"当前已持有哪些指针"，`:488`（terminate 后 unwind）这类组合顺序一旦排错就是 COM 引用计数泄漏或 double-release；8 个调用点 × 6 参数是高危样板。函数过长也使 bus 激活循环、参数扫描等阶段无法单测。
- **建议**：按函数内既有的注释分界提子函数（`create_component`、`pair_controller`、`activate_buses_and_setup`、`collect_parameters`、`build_rt_plumbing`）；回卷用 RAII guard（构造即登记已获取资源，`Drop` 释放，成功路径 `disarm()`）替换 8 处手工 `unwind` 调用。明确不做：不改 COM 调用顺序，不合并 `main_audio_channels`/`first_main_bus_index` 的查询次数。
- **工作量**：M(1–2 天)；**风险**：中（FFI 资源生命周期重排，需逐点核对 acquire/release 顺序；成功路径行为必须逐字节不变）。

### 09-k6 — 两个 fixture 插件复写同一份 ABI 骨架：ducker 1597 行中 869 行与 gain 逐行相同 — [P3] · [测试] · [proven]
- **证据**：`crates/moiren-plugins/tests/fixtures/ducker_plugin.rs`（1597 行）与 `gain_plugin.rs`（2367 行）——本审计逐行比对：ducker 中 **869 行（54%）与 gain 文件中的行文本相同**，集中在 CLAP/VST3/VST2 三套 ABI 结构转录、工厂与入口导出样板（如两文件都有完整的 `ClapEntry`/`ClapPluginDescriptor`/`ClapHost`/`ClapPlugin` 声明，`gain_plugin.rs:32-110` ≈ `ducker_plugin.rs` 对应段）。两文件的模块文档都声明"deliberately an independent ABI transcription (no moiren-plugins dependency)"（`gain_plugin.rs:4-7`、`ducker_plugin.rs:21-23`）。
- **问题**：独立性论据针对的是**宿主 crate**（第二实现对拍宿主镜像），不是两个 fixture **彼此**。ABI 骨架的任何修正（补字段、修槽位序）要人肉同步两份 + `plugin_ffi.rs` 的布局断言，漏一份就是静默的对拍失效（两个错误互相一致时测试仍绿）。这不是宿主侧 stub 重复——宿主侧没有重复——重复的是 fixture 之间的转录骨架。
- **建议**：抽 `tests/fixtures/common/`（如 `abi_clap.rs`/`abi_vst3.rs`/`abi_vst2.rs` + 工厂样板），两个 fixture 用 `include!("common/abi_clap.rs")` 拼入（rustc 单文件编译下 `include!` 可用），DSP 逻辑与各格式 process 适配保持各自独立；不引入对 moiren-plugins 的依赖，独立性声明仍然成立。明确不做：不把宿主侧 ABI 移过来共享（那会破坏对拍）。
- **工作量**：S–M(<1 天)；**风险**：低（纯测试代码；产物字节级不变——`include!` 展开等价）。

### 09-k7 — signal `subscribe_latest`/`subscribe_stream` 平行编排 ~60 行同构；host/mod.rs 内联测试 295 行 — [P3] · [可维护] · [proven]
- **证据**：`crates/moiren-signal/src/registry.rs:273-326` 与 `:338-401`——两条订阅路径按同一步骤序列推进：`demand.check_add` → `retired_slot_snapshot` → `next_sender_slot` → 预算字节 → `reserve_subscription_bytes` → 重建 storage 借用 → 建 transport → `SubscriptionLease::staged` → `demand.add` → `Arc::get_mut(...).expect("staged sole lease owner")` → `reclaim_retired_and_clear_adopted` → 安装 sender → `occupied |=` → `Subscriber::new`。最容易错的中段（退休回收 + 位清除）已经抽成单一权威函数 `reclaim_retired_and_clear_adopted`（`:49-67` 文档明确"the single authority for the ordering invariant shared by"两者），剩下的重复是这条线性序列本身。
- **问题**：排序不变量的责任面分散在两条路径的排列里；新增一步 fallible 校验（历史上已发生过——`reserve_subscription_bytes` 的"reservation precedes reclamation"规则，`:50-57` 文档整段在讲这个）需要同时改两处并保持相对次序。另：`host/mod.rs:507-802` 内联测试 295 行与 `dispatcher/tests.rs`（独立文件）的组织方式不一致。
- **建议**：把公共序列提为 `subscribe_common`（枚举 Latest/Stream 差异点：深度校验、transport 构造、lease 类型），两条路径各剩 ~15 行差异段；`host/mod.rs` 的内联测试移到 `host/tests.rs`（`#[cfg(test)] mod tests;`），与 dispatcher 一致。明确不做：不动 `reclaim_retired_and_clear_adopted` 的现有地位，不合并 Latest/Stream 的 sender 结构。
- **工作量**：S(<0.5 天)；**风险**：低（非 RT 控制面；ordering 断言测试齐全兜底）。

## 3. 做得好、应保持的（≤5 条，带证据）

1. **FFI panic 守卫纪律统一且论证诚实**：`guarded(` 34 处覆盖三格式全部控制侧调用（lib.rs:72/102 的 instantiate 整帧、各 controller 的每个插件调用点），`catch_unwind` 全 crate 只出现在 `guard.rs`；`guard.rs:24-40` 的 `AssertUnwindSafe` 合法性论证与 `:124-136` 的经验边界记录（cdylib 外部异常不可捕获）是范本级注释。
2. **SAFETY 覆盖可审计**：src 286 处 SAFETY / 441 个 unsafe 块，抽查 12+ 处全部有本地论证或声明级统一契约（`vst3/abi.rs:247-251`）；`host_objects.rs:4-12` 用模块头一段话锁死"宿主对象永不因引用计数释放"的所有权模型，全文遵守。
3. **moiren-signal 的 RT 面干净**：生产路径零裸 unwrap、RT 发布路径零 expect（分桶见 §1）；测试零 `sleep`（两 crate grep：仅 `plugins/src/sandbox.rs:603` 的子进程看护轮询一处，属合理使用）；`tests/concurrency.rs` 用 Barrier + mpsc + 有界 pump（`tests/common/mod.rs:19-26` 超限 panic 而非挂死）。
4. **零分配契约带可执行证据**：`tests/plugin_ffi.rs:44-49` 记录与 engine 计数器的镜像同步义务及"叶子 crate 不能依赖引擎"的原因；`test_alloc.rs` const-init TLS 不递归；`host/mod.rs:513-594` 用 `DropProbe` 证明 retired owner 在控制线程析构——三处共同把"文档声明"变成"CI 断言"。
5. **沙箱协议设计成熟**：file-based JSON 报告 + 心跳文件 + 批二分隔离（`sandbox.rs:419-470`）+ `EXPECTED_FAILURE_EXIT_CODE` 诊断码与 `Crashed` 的显式区分（`sandbox.rs:610-623`，"a lost record cannot soften a dead child"）——崩溃/超时/自诊失败三类语义不混淆。

## 4. 已知项现状（只写有变化的；没有就写"无变化"）

- **L-1 vst3/mod.rs 膨胀**：**有变化，已解决**。mod.rs 从单文件拆出 5 个子模块（`abi.rs` 1018 声明、`buses.rs` 584 总线发现/协商、`controller.rs` 458 编辑器/状态、`host_objects.rs` 665 宿主 COM 对象、`message.rs` 421 消息），mod.rs 余 1130 行且职责收敛为"生命周期 + RT 实例"（模块文档 `vst3/mod.rs:1-13` 明确分工）；拆分后唯一残留是 `instantiate_split_typed` 552 行长函数（见 09-k5）。同类问题在 clap 仍在（09-k2）。
- **X7 崩溃隔离仅 Rust panic 面**：无变化。`guard.rs` 与 crate 文档的 honest boundary 表述一致（宿主运行时内的 unwind 可捕获；独立 cdylib 外部异常/SEH/段错误不可）；进程内实例化未变，out-of-process 实例化仍是后续战役线。
- **F-2 plugins 4 处生产 `eprintln!`**：无变化，仍 4 处：`scanner.rs:129,138`（子进程，且父进程 `sandbox.rs:561` 设 `stderr(Stdio::null())`，属死投递）、`clap/mod.rs:573`、`vst3/mod.rs:516`（宿主进程内，GUI 程序 stderr 通常不可见）。修复方向未变：后两处并入描述符/结果或改 `log`；scanner 两处可随死投递一并删除或把文本并入持久化的 `ScannerFailure`。
- **沙箱残留簇**：**部分有变化**。`scan_sandboxed`/`scan_root_sandboxed` 两个旧协议包装**已删除**（全仓 grep 零命中，仅历史审计文档提及）；`probe_candidates_sandboxed` 保留但已加 `#[doc(hidden)]` 且文档改为"Test convenience surface…Hosts and new callers must use `ScannerInvocation::probe_candidates`"（`sandbox.rs:380-394`）——12-10 指出的误导文档已修正，剩余的只是"仅测试消费的便利面"这个接受态。**scanner eprintln 死投递仍在**（见 F-2 条）。

## 5. 未覆盖 / 未核实

- 未运行 `cargo build/test/clippy`（本审计只读约束）；布局断言测试（`vst2/abi.rs:190-197`、vst3 vtable 槽位断言）的存在已确认，但其通过状态未验证。
- `vst3/abi.rs`/`clap/abi.rs`/`vst2/abi.rs` 的槽位序与字段偏移未逐字节比对官方头文件——依赖其内部注释（转录来源已写明）与编译期/运行期布局断言，未独立复核。
- engine 侧消费面（`crates/moiren-engine/src/processor/plugin.rs` 对 `spec` 类型与 `PluginInstance` 的使用）属其他分片，未审；因此"`spec` 面宽是否恰好满足唯一消费者"只从 plugins 侧评估。
- `signal/src/transport/stream.rs`、`budget.rs`、`storage.rs`、`subscriber.rs` 只做了职责/锁/unwrap 维度的跳读，未逐行审算法正确性（Miri 与并发测试的存在部分兜底）。
- `signal/tests/registry.rs`（1473 行）只做了 helper 函数名重复统计与抽样，未逐行读；`plugins/tests/sandbox.rs`（546 行）只确认了 `probe_candidates_sandboxed` 的消费面。
- 09-k3 的"TLS 惰性存储经全局分配器分配"是 std 既定行为的引用而非本机实验复现，故标 high-confidence；其修复方案①（RT 线程预热入口）需要 engine 配合，未评估 engine 侧改动面。
- `examples/probe.rs`（497 行）与 `examples/custom_block.rs`（95 行）仅粗读结构，未审输出契约。

