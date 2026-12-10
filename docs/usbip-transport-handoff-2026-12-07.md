# Moiren USB/IP 传输交接：2026-12-07

状态：交接快照（2026-12-07，基线 `main @ 1f9b5e83`，PR #233 已合并）。
真机高负载验收尚未执行；S3（去分配、写线程、晚到计数）与 96 kHz 参数化未开始。

> **Update（2026-12-11）**：S3.1–S3.3 已随依赖 rev `5528736` 落地，见
> [26-usbip-transport-scheduling.md](designs/26-usbip-transport-scheduling.md)（design 26）；
> §7 的 96 kHz 参数化仍未开始，已迁入 design 26 S 表作为 owner。

本文是交接下来的人/会话用的完整上下文：做完了什么、现在卡在哪、下一步按什么顺序做、
哪些结论是代码事实、哪些只是假设。设计与事实的 owner 是
[26-usbip-transport-scheduling.md](designs/26-usbip-transport-scheduling.md)；
本文是带日期的快照，冲突时以代码和设计文档为准。

## 1. 接手时的结论

- 用户报告：高负载下 USB/IP 虚拟设备出现可听 XRUN，怀疑 `usbip` 线程优先级不足。
- 已确认：`usbip-audio` 自己创建的 `usbip-iso` / `usbip-client` 线程原本是普通优先级、
  没有 MMCSS；宿主无法从外部替它们注册。
- 已修复：fork `usbip-audio`，两个线程在**线程内**注册 MMCSS `Audio`，失败回退
  `THREAD_PRIORITY_HIGHEST`；`timeBeginPeriod` 改成 RAII。Moiren 只升依赖。
- 未解决：MMCSS 只解决“能不能按时被调度”，不解决**每 URB 堆分配**和**完成线程上的阻塞
  socket 写**；这两项是 S3。真机是否仍有 XRUN，还没有数据。
- 不要现在重写 server：先做 S3 和 96 kHz；重写只在“能力被卡住”或 S3 后仍是瓶颈时，
  按第 8 节的 timeboxed spike 立项。

## 2. 仓库、分支与依赖现状

| 项 | 现状 |
|---|---|
| `origin/main` | `1f9b5e83`，PR #233 的 squash 合并提交 |
| 已合并的工作分支 | `.worktrees/usbip-transport-scheduling` 的 `fix/usbip-transport-scheduling`，本地 tip `59882248`。已被 squash 合并，**不是 main 的祖先**，不要再拿它开 PR |
| 设计记录 | `docs/designs/26-usbip-transport-scheduling.md`（已随 PR 合入） |
| 依赖 | `usbip-audio = { git = "https://github.com/modenicheng/usbip-audio", rev = "3a24adda55676a3b4cc9faf1a547227ae6a04d05" }` |
| fork | `modenicheng/usbip-audio`，分支 `feat/audio-thread-scheduling`，提交 `3a24add` |
| 锁文件 | 根 `Cargo.lock` 与 `tools/rt-check/Cargo.lock` 都已指向 fork；漏掉后者会让 `--locked` 的 CI 失败 |
| 本地 main | `D:\coding\moiren` 仍在 `7ddc04f7`，比 `origin/main` 落后一个 squash；拉取用 `git pull --ff-only` |
| 远端分支 | `origin/fix/usbip-transport-scheduling` 可能仍在；合并时 `--delete-branch` 因本地 main 被占用而中断 |
| 临时目录 | fork 的临时克隆已删除；没有未推送的 fork 工作 |

注意：主工作区 `D:\coding\moiren` 可能同时被另一个会话使用；动它之前先看
`git -C D:\coding\moiren status --short`，不要清理其中未跟踪的 `.wt-*.json`。

## 3. 已落地的改动（PR #233）

提交内容（squash 前）：

1. `docs(audio): record USB/IP transport scheduling and XRUN plan` —— 新增设计 26。
2. `fix(audio): schedule USB/IP transport threads with MMCSS` —— 依赖升级 +
   `docs/platform/windows-audio-threads.md` + crate 指南。
3. `fix(ci): refresh the rt-check lockfile for the forked dependency` ——
   第一次 CI 就败在 `tools/rt-check` 的 `--locked`，这是修复。

fork 里的实际 patch（`3a24add`）：

- `AudioThread::enter()`：`AvSetMmThreadCharacteristicsW("Audio")`，失败则
  `SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST)`；`Drop` 调
  `AvRevertMmThreadCharacteristics`。用在 `usbip-iso` 与 `usbip-client` 两个线程，
  `usbip-listener` / `usbip-interrupt` 不动。
- `TimerResolution::begin()`：把 `timeBeginPeriod(1)` 变成 RAII；`Server` 持有，
  `Drop` 自动配对。原实现的 `timeEndPeriod` 在 `Server::drop` 里，正常路径成对，
  但 `Server::start` 在 listener 线程创建失败提前返回时会漏还。
- 新增 2 个测试；`cargo test` 18 库 + 5 协议测试，clippy `-D warnings` 通过。

未进入 main 的尝试：曾在 Moiren 侧加过 `usbip_playback/priority.rs`
（枚举线程、提优先级）作为 stopgap；MMCSS 落地后已删除，**不要在 main 上找它**。

CI 证据：

- 运行 `47832167244`：fmt、clippy（Ubuntu 3m38s / Windows 6m44s）、test
  （Ubuntu 7m2s / Windows 15m14s，含 rt-check）、全部 Miri 套件（host tree 26m56s）、
  VAD driver host 全绿。
- 运行 `47832167413`：installer 通过；release-please / publish 为跳过。
- 更早的 `47827559392` 失败仅因 rt-check 锁文件，已由第 3 个提交修复。

## 4. 问题模型（当前认知）

### 线程与数据流

每个虚拟设备一个 `Server`（[usbip_playback.rs:541](../crates/moiren-windows-audio/src/usbip_playback.rs#L541)），
四个线程：

| 线程 | 职责 |
|---|---|
| `usbip-listener` | accept |
| `usbip-client` | 读 URB submit、解析、入队 |
| `usbip-iso` | 到点完成等时传输，写/读 PCM 到 carrier |
| `usbip-interrupt` | connector 中断 |

`usbip-iso` 调 `Streams::playback`/`capture`（[pcm.rs:272](../crates/moiren-windows-audio/src/usbip_playback/pcm.rs#L272)）；
carrier 另一端由 Engine render 线程无锁读取。

### 已确认的代码事实

1. MMCSS 之前，两个线程是普通优先级；Moiren 自己的音频线程都注册 `Mmcss::audio()`
   （[owner.rs:453](../crates/moiren-windows-audio/src/engine_backend/owner.rs#L453)、
   [vad/provider.rs:529](../crates/moiren-windows-audio/src/vad/provider.rs#L529)）。
2. 完成线程用 `Condvar::wait_timeout` 等 `due - now`；Rust std 在 Windows 上把亚毫秒
   时长向上取整到 1 ms，而 USB 微帧是 125 µs。
3. `timeBeginPeriod(1)` 正常路径由 `Server::start` / `Server::drop` 配对；漏洞只在
   `Server::start` 的提前返回路径。fork 已改成 guard。
4. 每 URB 有 5–7 次堆分配：读线程的 payload / iso 描述符 / `descriptors` /
   `out_lengths`；设备层的 `samples` Vec；完成线程的 `data`、`ret_submit` 的 48 字节 Vec、
   `reply` 的可能再分配。
5. 完成线程用 `Connection::send`（`writer` 互斥锁 + `write_all`）写回复；客户端读得慢时
   它会阻塞，且没有超时。
6. carrier 只有约 2 个引擎块的余量：`capacity = transfer + 960 = 1249` 帧、
   servo 目标 480 帧（约 10 ms，[usbip_playback.rs:454-458](../crates/moiren-windows-audio/src/usbip_playback.rs#L454-L458)、
   [boundary.rs:93-104](../crates/moiren-windows-audio/src/virtual_owner/boundary.rs#L93-L104)）；
   Engine 按 256 帧（5.33 ms）一块消费。
7. 已知反转点：`Streams::prepare` 在持有 `state` 锁时调用 `audio_bridge` 分配 carrier
   （[pcm.rs:98-115](../crates/moiren-windows-audio/src/usbip_playback/pcm.rs#L98-L115)）。

### 待测假设

| 编号 | 假设 | 现状 |
|---|---|---|
| H1 | 普通优先级被同级线程抢占造成欠载 | MMCSS 已上线，**真机未测** |
| H2 | 1 ms 定时器 + 调度延迟超过 carrier 余量 | 需要晚到计数，未实现 |
| H3 | 每 URB 分配/阻塞写产生毫秒级抖动 | 需要分配/写延迟直方图，未实现 |
| H4 | 丢失发生在 Moiren 之下（`usbaudio2`、Windows 音频引擎、USB 栈） | 用 Bridge counters 是否增长区分 |

## 5. 观测手册

- 设备时序面板的 `Bridge counters`：carrier 电平 + graph boundary XRUN
  （[presentation.rs:409-426](../crates/moiren-app/src/ui/presentation.rs#L409-L426)）。
  - XRUN 涨、电平接近 0 → 引擎读空（USB 侧迟到或引擎块被抢占）；
  - XRUN 涨、电平接近容量 → USB 侧写满（引擎消费慢或时钟偏快）；
  - XRUN 不涨但仍有爆音 → 损失在 Moiren 之下。
- 性能面板的 `over-budget`（`!N`）：DSP 超预算。
- Process Explorer → `moiren-app.exe` → Threads：`usbip-iso` 的优先级是否已不在 8；
  MMCSS 注册成功后应看到更高基优先级。
- LatencyMon / `xperf -on PROC_THREAD+LOADER+DPC+INTERRUPT`：高负载 DPC/ISR 是否超过 1–2 ms。
- 电源计划、核心停泊、混合架构的 E-core 归属都要记录，避免把环境差异当成改动效果。

## 6. S3：下一步的具体工作

顺序：**先晚到计数，再去分配，最后写线程**。每一步单独 fork 提交；Moiren 的依赖可以
每个 PR 升一次，也可以三项合成一个 PR（review 负担更大）。

### 6.1 晚到计数（0.5 天，先做）

在 `complete_iso` 弹出 URB 后记录 `now - due`：

- 计数：总 URB、晚到 > 0、> 250 µs、> 1 ms、> 5 ms、最大晚到；
- 直方图/原子计数，热路径只做 relaxed 原子操作；
- 暴露：先每 N 秒打一条聚合日志，或在 `Server` 上给只读快照；Moiren 侧以后可接进
  `PlaybackObservation`。
- 同时记录 `send` 前后的耗时与队列深度（写线程落地后再细化）。
- 验收：空闲时为 0；高负载时能观察到分布；不改变任何行为。

### 6.2 去分配（1–2 天）

目标：稳态热路径 0 次堆分配。

- `read_urbs` 的 payload / iso 描述符 / `descriptors` / `out_lengths` 改成每连接 scratch
  （`clear()` + 预留）；
- `Uac2Streams` 从“返回新 Vec”改成“填调用方 slice/Vec”（`iso_out_into` / `iso_in_into`），
  同步改 `uac1`/`uac2` 与测试；
- `ret_submit` 写进复用回复缓冲；
- 容量按真实上限预留：高速 USB 每微帧 ≤ 3072 B；48 kHz 立体声 24-in-32 的 8 包 URB
  只有 384 B 载荷，96 kHz 翻倍；每连接几十 KB 的 scratch 足够，**不需要“巨大缓冲”**。
- 验收：计数分配器下的稳态循环 0 分配；协议测试全过。
- 风险：API 改动波及 `uac1`/`uac2`；跨线程借用只能归单线程。

### 6.3 写线程解耦（2–3 天）

- 新增 `usbip-writer` 线程 + 有界 FIFO；iso 回复、控制回复、unlink ACK 全部入队；
  完成线程只 enqueue（move，零拷贝）后立即返回；
- 队列按字节设上限（例如 64 条 × 4 KiB = 256 KiB）；满 = 客户端不在消费 → 关闭连接，
  Windows 看到设备重连，而不是无限阻塞；
- 写线程归还缓冲到 buffer pool，与 6.2 的 scratch 合成一套；
- 关闭顺序：读线程退出 → 关闭 socket 唤醒写线程 → 有界 join；
- 验收：注入慢 `Write` 时完成线程仍按时完成；永久阻塞的 `Write` 在队列上限处只关闭一次；
- 风险：并发与生命周期、顺序、关闭语义；放在去分配之后做。

### 6.4 与重写的关系

S3 做完后，如果真机 XRUN 消失，重写的唯一理由就只剩“所有权/长期维护”，可以慢慢评估；
如果仍以 USB 侧晚到为主，再进入第 8 节的 spike。

## 7. 96 kHz 参数化（独立线，3–7 天）

现状：USB/IP 端点固定 48 kHz，图内可以 96 kHz 并通过边界 SRC 适配；ACX 路径的
`MOIREN_VAD_SAMPLE_RATE` 是内核常量，另算。

USB/IP 路径要改的点：

1. `Uac2Config.sample_rate` 从 `NATIVE_SAMPLE_RATE` 改成每端点值
   （[usbip_playback.rs:482-498](../crates/moiren-windows-audio/src/usbip_playback.rs#L482-L498)）。
   crate 的 `validate()` 已允许 8 k–768 k；96 k 立体声每微帧 96 B，远低于 3072。
2. `NATIVE_SAMPLE_RATE` 参数化：`prepare_streams` 的 transfer 计算
   （[usbip_playback.rs:454-458](../crates/moiren-windows-audio/src/usbip_playback.rs#L454-L458)）、
   `drift_transfer` 与 SRC 方向（[boundary.rs:114-123](../crates/moiren-windows-audio/src/virtual_owner/boundary.rs#L114-L123)）、
   虚拟观测（[virtual_io.rs:362](../crates/moiren-windows-audio/src/engine_backend/virtual_io.rs#L362)）。
3. 引擎侧已支持 96 kHz（`SAMPLE_RATES`）与 8 k–384 k SRC；端点 96 k + 引擎 48 k 可直接用
   现有 SRC，端点与引擎都 96 k 则无 SRC 但 CPU 翻倍。
4. 验收：Windows 设备属性显示 96 k/24-bit；共享/独占都能开；30 分钟无 XRUN；
   48 k 应用经 Windows 重采样可用；CPU/温度记录。
5. 未核实：`usbaudio2.sys` 在本机 96 kHz UAC2 描述符下的枚举；必须真机验证。

ACX 路径的 96 kHz/24-bit 另算：要动 `Formats.cpp`、`MOIREN_VAD_SAMPLE_RATE`、ABI、
页对齐包形状（24-in-32 可行，packed 24 会被 `size % align` 卡住）与重新签名，
不在本轮范围。

## 8. 自研 server 的评估（暂不启动）

### 账本

48 kHz 立体声 24-in-32：1 ms URB 载荷 384 B，每秒 384 KB；当前拷贝链约 1.5 MB/s；
每 URB 5–7 次分配、每秒 1k–8k URB。真正的开销是**分配与阻塞写**，不是拷贝字节数。
内核/socket 拷贝与 i32→f32 转换无法通过重写消除；重写最多省掉中间 `samples` 一趟
转换和分配。

### 成本与收益

- 重写要重做：USB/IP 协议、UAC2 描述符、等时节奏、attach/detach、多设备、unlink、
  挂起恢复、协议测试与 Windows 真机兼容矩阵；MVP 3–6 周，可替代 2–3 个月。
- 收益：代码所有权、一处转换、可定制的缓冲布局；不改变 `usbaudio2` 和 Windows 引擎的行为。
- 触发条件：需要 USB/IP 给不了的能力（进程内共享内存零拷贝、自定义通道/多设备同步、
  96 k 以外格式）、上游停更/许可问题、或 S3 后仍是瓶颈。

### 如果启动 spike

- 范围：只实现 DEVLIST/IMPORT/SUBMIT/UNLINK + iso，复用现有 crate 的协议测试当一致性套件；
  与 fork 版并行跑，feature flag 切换。
- 一致性矩阵：枚举、2–64 通道、44.1/48/96 kHz、attach/detach、unlink、多设备、挂起、
  8 小时 soak。
- Kill criterion：2 周内枚举 + 48 kHz 立体声播放不稳就停，保留 fork。

## 9. 真机验收清单（用户执行）

1. `git -C D:\coding\moiren pull --ff-only`，确认到 `1f9b5e83`。
2. 高负载 30 分钟（例如 N-1 核忙循环），播放已知素材；记录 `Bridge counters` 的 XRUN、
   carrier 电平、`over-budget`、听感。
3. 对照：同一条件、同一素材、同一设备，记录改动前（`7ddc04f7`）与改动后（`1f9b5e83`）。
4. 记录 `usbip-iso` 的优先级/MMCSS 状态、CPU、电源计划、设备格式与 buffer。
5. 若仍有 XRUN，用第 5 节判据区分是 USB 侧晚到还是 Moiren 之下，再决定 S3 的优先级。

## 10. 未决问题与风险

- 没有真机数据；MMCSS 是否在目标机注册成功未确认。
- MMCSS 失败的优先级回退没有量化。
- 每 URB 分配、完成线程阻塞写、`prepare` 锁内分配仍在。
- 96 kHz 在 `usbaudio2.sys` 上的枚举未验证。
- fork 的长期维护：是否给上游提 PR、是否固定 rev、是否 vendor，未定。
- 本地 main 未同步；远端分支可能未删。
- fork 的 Actions 可能未启用，本次没有依赖 fork CI；Moiren 的 CI 只覆盖依赖解析与编译，
  不执行 `usbip-audio` 自身的测试。

## 11. 证据与命令

- PR：<https://github.com/modenicheng/moiren/pull/233>（squash `1f9b5e83`）。
- Fork：<https://github.com/modenicheng/usbip-audio>，`feat/audio-thread-scheduling@3a24add`。
- 设计：[26-usbip-transport-scheduling.md](designs/26-usbip-transport-scheduling.md)。
- 本地验证：

```sh
cargo fmt --all -- --check
cargo check --locked -p moiren-windows-audio --all-targets
cargo test --locked -p moiren-windows-audio
cargo clippy --locked -p moiren-windows-audio --all-targets -- -D warnings
cargo test --locked --manifest-path tools/rt-check/Cargo.toml
```

- CI 观察：`gh pr checks 233 --json name,state`；单 job：`gh api repos/modenicheng/moiren/actions/jobs/<id>`。
