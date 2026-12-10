# 26 USB/IP 传输线程调度与 XRUN

状态：已实施（2026-12-08，基线 main @ `39dd6407`；S3.1–S3.3 在 fork 的 `5528736`；
真机高负载验收待用户执行）

范围：只覆盖 **USB/IP 虚拟设备**这条路径（`crates/moiren-windows-audio/src/usbip_playback/`
与 `usbip-audio` 依赖）的线程调度与 XRUN 问题。UAC2 描述符、`usbip-win2` 内核驱动、
ASIO/ACX VAD 不在本文范围。

## 问题

高负载下 USB/IP 虚拟设备出现可听的 XRUN（爆音、断音），怀疑 USB/IP 相关线程调度
优先级不足。本文把**已确认的代码事实**、**待测假设**、**已落地的改动**和**验收**分开
记录，避免把推测当成结论。

## 链路与线程

每个 USB/IP 虚拟设备启动一个 `Server`（[usbip_playback.rs:541](../../crates/moiren-windows-audio/src/usbip_playback.rs#L541)），
每个 `Server` 有四个线程：

| 线程 | 创建点 | 职责 |
|---|---|---|
| `usbip-listener` | `Server::start` | 接受连接 |
| `usbip-client` | 连接建立后 | 读 URB submit、解析、入队 |
| `usbip-iso` | 导入后 | 按 125 µs/1 ms 节拍完成等时传输，**写 PCM 到 carrier** |
| `usbip-interrupt` | 导入后 | connector 中断 |

`usbip-iso` 是关键线程：它调用 `Streams::playback`/`capture`
（[pcm.rs:272](../../crates/moiren-windows-audio/src/usbip_playback/pcm.rs#L272)），把 PCM 写入 Moiren 的
有界 carrier；carrier 的另一端由 Engine render 线程无锁读取。

## 已确认的代码事实

1. **USB/IP 线程原本是普通优先级，没有 MMCSS。** `usbip-audio` 的线程创建后没有
   `SetThreadPriority`、`AvSetMmThreadCharacteristics` 或 `SetPriorityClass`。相比之下
   Moiren 自己的音频线程都注册了 `Mmcss::audio()`：master owner
   （[owner.rs:453](../../crates/moiren-windows-audio/src/engine_backend/owner.rs#L453)）、virtual owner、
   VAD PCM worker（[provider.rs:529](../../crates/moiren-windows-audio/src/vad/provider.rs#L529)）、共享捕获。
2. **等待粒度是 1 ms，而 USB 的节拍是 125 µs。** 完成线程用
   `Condvar::wait_timeout` 等 `due - now`；Rust std 在 Windows 上把亚毫秒时长向上取整到
   1 ms（`dur2timeout`）。一个 8 包/1 ms 的 URB 可以接受，但任何调度延迟都会直接叠在
   完成时间上。
3. **`timeBeginPeriod(1)` 正常路径是成对的。** `Server::start` 申请、`Server::drop`
   释放；唯一的漏洞是 `Server::start` 在 listener 线程创建失败提前返回时不会走到
   `Drop`，那一次请求会留给进程。本次改动把它换成 RAII guard，顺带覆盖该路径。
4. **每个 URB 都有堆分配。** 读线程的 payload、`iso_out` 的 samples、完成线程的
   data/reply 都在热路径上分配；1000 次/秒量级。
5. **完成线程上做阻塞 socket 写。** `Connection::send` 持 `writer` 互斥锁 `write_all`；
   客户端读得慢时完成线程停在这里。
6. **carrier 只有约 2 个引擎块的余量。** USB/IP 侧 `capacity = transfer + 960 = 1249`
   帧、servo 目标 `480` 帧（约 10 ms，[usbip_playback.rs:454-458](../../crates/moiren-windows-audio/src/usbip_playback.rs#L454-L458)、
   [boundary.rs:93-104](../../crates/moiren-windows-audio/src/virtual_owner/boundary.rs#L93-L104)）；Engine 按 256 帧
   （5.33 ms）一块消费。
7. **已知的反转点（本轮不修）。** `Streams::prepare` 在持有 `state` 锁时调用
   `audio_bridge` 分配 carrier（[pcm.rs:98-115](../../crates/moiren-windows-audio/src/usbip_playback/pcm.rs#L98-L115)）；
   重新准备期间 `usbip-iso` 会阻塞在一次堆分配上。

## 待测假设

| 编号 | 假设 | 判据 |
|---|---|---|
| H1 | 普通优先级在高负载下被同级线程抢占，一个 quantum（约 15.6 ms）就足以造成欠载 | MMCSS 上线后的高负载 XRUN 计数与听感 |
| H2 | 1 ms 定时器粒度 + 调度延迟超过 carrier 余量 | 需要晚到计数；当前只能间接判断 |
| H3 | 每 URB 分配与阻塞写在压力下产生毫秒级抖动 | 需要分配/写延迟直方图；尚未实现 |
| H4 | 丢失发生在 Moiren 之下（`usbaudio2`、Windows 音频引擎、USB 栈） | `Bridge counters` 的 XRUN 不增长但仍有爆音 |

现有可观察量：设备时序面板的 `Bridge counters`（carrier 电平 + graph boundary XRUN，
[presentation.rs:409-426](../../crates/moiren-app/src/ui/presentation.rs#L409-L426)）、面板新增的
`USB/IP transport` 行（USB/IP 侧迟到与回复写耗时，见下）和性能面板的 `over-budget` 计数。
三者可把"USB 侧迟到"和"引擎算不过来"分开。

## 改动

### 依赖侧：`usbip-audio` 的 fork

MMCSS 的注册 API 只对**调用线程**生效，而这两个线程由 `usbip-audio` 自己创建，宿主
无法从外部注册；因此修复放在依赖里，而不是 Moiren 里。

- fork：`modenicheng/usbip-audio`，分支 `feat/iso-completion-stats`，当前 pin 的提交
  `5528736`；上游仍是 `network-audio/usbip-audio@58032ab`。
- `usbip-iso` 与 `usbip-client` 在进入线程体时注册 MMCSS `Audio`；MMCSS 不可用时
  回退为 `THREAD_PRIORITY_HIGHEST`，退出时 `AvRevertMmThreadCharacteristics`。
- `timeBeginPeriod(1)` 改成 `TimerResolution` guard，`Server` 持有一个；`Drop` 不再
  直接调用 `timeEndPeriod`。
- 不在 `usbip-interrupt` 上注册：它只报告 connector 状态，不承载 PCM。
- **S3.1 迟到计数**（`8996206`）：完成线程用 relaxed 原子按流记录等时完成迟到量
  （`late`、`late_250us`、`late_1ms`、`late_5ms`、`max_late_ns`、`max_queued`）与回复写
  耗时（`writes`、`write_1ms`、`max_write_ns`）；无分配、无等待，不改变行为。
- **S3.2 零分配流式**（`8b79f88`）：连接复用 scratch 缓冲与已完成传输的缓冲池，设备填充
  server 提供的 `IsoBuffers`；计数分配器测试在 TCP loopback 稳态测得零分配。
- **S3.3 写线程解耦**（`35dd12a` + `4a9f9ac`）：iso、控制与 unlink 回复先进有界 outbox，
  由 `usbip-writer` 线程按序写出；上限 256 条或 256 KiB，写满即关闭连接（Windows 看到设备
  重插），完成线程不再被客户端阻塞写拖住。写线程归还缓冲，完成线程仍不分配。
- 取样接口（`7a607df`）：`Server::stats()` 与 `Server::stats_handle()` 让控制线程在设备
  运行时反复取 `StatsSnapshot`，另有 `max_outbox_bytes` 反映客户端反压。

### Moiren 侧

依赖从 `network-audio@58032ab` 换到 fork 的 `5528736`（含上面的 MMCSS 修复与 S3），并更新
`Cargo.lock` 与 `tools/rt-check/Cargo.lock`；**不在 Moiren 侧做线程枚举/提优先级**：
线程调度由 fork 内部唯一管理，避免两套机制。

USB/IP 计数器通过 carrier probe 上屏，不新增音频线程读取：

- `Attached::start` 在 `Server::start` 之后把 `server.stats_handle()` 交给该设备的
  `Streams`（[usbip_playback.rs](../../crates/moiren-windows-audio/src/usbip_playback.rs)），
  由它挂到当前与后续 lease 的 `BoundaryProbe` 上；probe 仍按 lease 新建，graph boundary
  XRUN 的语义不变，传输计数则始终来自同一个 server。
- `BoundaryProbe::snapshot()` 在控制侧取 `StatsSnapshot`，填进 `BoundaryProbeSample.transport`；
  observe/record 路径（音频线程）没有新增锁。
- 设备时序面板在 `Bridge counters` 之后多一行 `USB/IP transport`：所选方向（输入流看
  `capture`，否则看 `playback`）的 `late/transfers`、超过 1 ms 的次数、最长迟到（ms，一位小数），
  以及所有回复写里超过 1 ms 的次数与最长写耗时（ms）。

## 验收

- fork：`cargo test`（18 个库测试 + 5 个协议测试）、`cargo clippy --all-targets -- -D warnings`。
- Moiren：`cargo fmt --all -- --check`、`cargo check`、`cargo test -p moiren-windows-audio`、
  `cargo clippy -p moiren-windows-audio --all-targets -- -D warnings`。
- 真机（用户执行）：高负载 30 分钟，对照改动前后的 XRUN 计数与听感；确认
  `usbip-iso` 在线程列表中的优先级/MMCSS 状态；记录 CPU、电源计划、设备格式与 buffer。
- **明确未做**：去掉每 URB 分配、写线程解耦、独立进程、MMCSS 不可用时的实测量化。

## 风险

- MMCSS 不可用时只剩优先级回退，调度类别与时间片不如 MMCSS；需要在目标机上确认
  注册成功（现有代码失败即回退，不会阻断）。
- `pending`/`state` 锁上的反转仍在（事实 7），本轮没有改变分配与锁结构。
- 只解决调度延迟，不解决定时器粒度、分配抖动和 `usbaudio2` 自身缓冲。
- 不是 XRUN-free 承诺；没有真机前后对照前，不把本改动写成"已修复"。

## 后续

| 阶段 | 内容 | 前置 |
|---|---|---|
| S3 | fork 内去掉每 URB 分配、把 socket 写移出完成线程 | H1 真机结果 |
| S4 | USB/IP server 独立进程，优先级类独立 | S3 |
| S5 | 自研 UAC2 server，替换线程/缓冲模型 | 产品决策 |
| 96 kHz 参数化 | **未开始**：USB/IP 端点采样率参数化（`Uac2Config.sample_rate` 改每端点值、`prepare_streams` transfer 计算、SRC 方向），2026-12-07 交接文档 §7 独立线迁入此处跟踪 | 独立线；需真机验证 `usbaudio2.sys` 对 96 kHz UAC2 描述符的枚举 |

S3 的现状：S3.1（迟到/写耗时计数）、S3.2（零分配流式）与 S3.3（写线程解耦）都已在 fork
实现并随 `5528736` 进入本仓库；完成线程不再写 socket（事实 5 已消解）。S3.1 的计数器现在
显示在设备时序面板，H2/H3 的判据因此有了直接读数。

## 验证记录

- 2026-12-07：fork 的库/协议测试与严格 clippy 通过；Moiren 侧依赖升级后按上面命令
  复验。真机高负载对照尚未执行，等用户在本机 main 验收。
- 2026-12-08（S3 记录）：`usbip-audio` 升到 `5528736`（S3.1–S3.3），两个 `Cargo.lock`
  同步刷新；`BoundaryProbe` 汇报 USB/IP 计数器并在设备时序面板显示。`cargo fmt --all -- --check`、
  `cargo check --locked -p moiren-windows-audio --all-targets`、
  `cargo test --locked -p moiren-windows-audio`、`cargo test --locked -p moiren-app`、
  `cargo clippy --locked -p moiren-windows-audio -p moiren-app --all-targets -- -D warnings`
  全部通过；真机高负载对照仍未执行。
