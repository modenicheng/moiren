# 04 engine-host 重构审查

状态：只读审计，基线 main @ 625365bd（2026-12-21）
范围：`crates/moiren-engine/src/*.rs` 直属（`runtime.rs`、`lib.rs`、`threads.rs`、`audio_config.rs` 等）、`src/host/`（含 `host/supervisor/`）、`src/runtime/`（含 `swap/`）、`src/compiler/`、`src/media/`、`src/recorder/`、`src/{boundary,buffer,control,meter,node,signal,spectrum}`、`examples/`、`tests/{compiler,common,buffer,io,audio_config}` 与 `tests/*.rs` 直属；共 105 文件 / 32.0K 行（生产 19.9K / 测试·示例 12.1K）。`src/processor/**` 与 `tests/{runtime,host}` 属分片 05。实测口径：全 crate 141 文件 / 60.5K 行（含 processor 与 05 分片测试），与本分片声明一致。

## 结论（≤10 行）

1. engine 的 RT 内核（`runtime`/`swap`/`control`/`buffer`/`boundary`）是我审过的最干净的实时代码：全部分配/锁/`format!` 都在控制侧，swap 四阶段与退役回收完全符合仓库规则，无一处 RT 违规。
2. crate 过大的结论成立，但过大的是"一个 crate 装了三个领域"：RT 内核 + 编译/宿主（内聚，不应拆）+ media/recorder 媒体管线（10.0K 行，19%，接缝干净，应拆）。
3. media/recorder 拆分可行，但有两个前置耦合必须先解开：`moiren_engine::threads`（被 5+ 外部 crate 依赖）与 engine→recorder worker 的反向引用（`host/signals.rs:20-21,564`）。分步方案见 04-2。
4. `NodeKind`↔`NodeConfig` 并行枚举在 engine 侧有 7 处投影，是闭合枚举裁决的已知成本；真正可削减的是两处：`preparation.rs:504` 的 `_ => unreachable!()` 把编译期穷尽性检查降级成运行期宿主致命故障（04-1），以及 dynamics 五节点在 plan/preparation 两处的五重重复（04-3）。
5. `Binding<S>` 泛型不过度（仅 3 个变体真正 S-typed）；backend trait（prepare/attach/activate/stop_and_join，共 8 个方法）不宽——生产实现 1 个、fake 5 个测的是真边界。
6. String 错误面仍集中在 host 门面（`Result<_, String>` ×16、`Diagnostic::Compile/Fault(String)`、`HostError::Worker(String)`）；`BackendError` 已部分补救（closed kind 集合），见 04-5。
7. 大文件（signals.rs 1754、session.rs 1795、swap.rs 901）都有清晰内部接缝；signals.rs 值得机械拆目录（04-4），session.rs 拆 Worker（04-8），swap.rs **不建议**再拆——四阶段结构已是最优形态。
8. 无 TODO/FIXME；`format!` ×29 全部在控制侧；测试结构（merged tests binary + `common` + `Rig` fixture）良好，应保持。

## 1. 规模与拆分评估

### 1.1 模块表（实测行数，ReadAllLines 口径）

| 模块 | 行数（生产/测试） | 文件 | 一句话职责 | 内聚度 | 对外耦合 |
|---|---|---|---|---|---|
| `host/` + `host.rs` | 5944（全生产） | 14 | 生命周期、编辑事务、参数路由、prepare/cleanup 双 lane、信号 hub | 高（一个协调状态机，文件按职责切好） | 依赖 compiler/runtime/media/recorder/signal 全部 |
| `runtime.rs` + `runtime/` | 2113（1722/391） | 5 | 线性执行器、plan 切换四阶段、参数运行时 | 高 | 只依赖 buffer/control/processor/signal |
| `compiler/` + `compiler.rs` | 1837（全生产） | 7 | lowering、in-place 优化、兼容更新编译 | 高 | 依赖 runtime/buffer/control/processor/media/recorder（仅工厂） |
| `media/` | 7234（4478/2756） | 11 | 播放 ring（RT）+ 解码/重采样/定位/会话 worker + 标签/波形分析 | 高（mod.rs 头注释明确分层） | 生产侧仅 `processor::{ProcessorError, builtin::MAX_CHANNELS}`、`threads`、`boundary` trait；外部被 service/app/project 消费 |
| `recorder/` + `recorder.rs` | 3236（1874/1362） | 11 | SPSC 录制 ring + RtObserver + WAV/MP3/FLAC sink + 录制 worker | 高 | 生产侧 `buffer`+`processor::RtObserver`+`threads`；外部被 service/app/project 消费 |
| `node/` + `node.rs` | 1049（503/546） | 5 | 预备 IO 节点与遥测 | 高 | buffer/boundary |
| `spectrum`（含 `spectrum.rs`） | 1040（410/630） | 3 | RT 窗口 ring + 离线 FFT | 高 | processor/signal |
| `buffer`（含 `buffer.rs`） | 613（全生产） | 2 | slab arena、 PreparedIo、unsafe 视图 | 高 | 无（叶子） |
| `meter/` + `meter.rs` | 548（全生产） | 3 | 电平观察者 + 轮询定时器 | 高 | signal/processor |
| `control/` + `control.rs` | 448（全生产） | 6 | 参数 SPSC 通道、ramp、schema | 高 | 无（叶子） |
| `boundary`（含 `boundary.rs`） | 528（448/80） | 3 | RT 源/汇契约 + 定容桥 | 高 | buffer/processor |
| `threads.rs` | 317 | 1 | 进程级线程注册表 | 高 | 无（叶子；被 engine 外 5+ crate 直接依赖） |
| `signal/` | 185 | 3 | `PreparedSignalPlan`/`ProcessSignals` 适配 | 高 | moiren-signal |
| `audio_config.rs` / `sample.rs` / `lib.rs` | 313 | 3 | 配置校验 / sample trait / 入口 | — | — |
| `tests/`（本分片部分）+ `examples/` | ≈5.3K | 22 | compiler/common/buffer/io/audio_config + 6 个示例 | — | — |

### 1.2 engine 是否过大、media/recorder 该不该独立

**结论：该拆，且只有 media/recorder 该拆。**

- engine 全 crate 60.5K 行，其中本分片生产 19.9K + processor 7.8K = 27.7K 生产（README 度量表口径）。真正围绕"实时执行契约"的内聚核心是 `runtime`/`compiler`/`host`/`control`/`buffer`/`boundary`/`signal` ≈ 12.5K 生产行；media（4.5K 生产）+ recorder（1.9K 生产）+ 各自测试 ≈ 10.0K 行是叠加在上面的**媒体管线领域**，与实时内核只通过 4 个类型交接（见下）。
- media 内部再拆（session/decode/analyze 分 crate）**不必要**：`media/session.rs` 的解码/重采样/定位/会话看似混合，实际是单一 worker 状态机（`Worker` + `Shared` 邮箱 + `Track` 管线），1795 行的头注释把 position 锚定/drain/reattach 协议写成了规范；模块头（`media/mod.rs:1-9`）已声明"ring+RT source 在本模块，管线在 sibling modules 且永不上音频线程"。内聚，不拆内部。
- **依赖面证据（拆分可行性）**：
  - media 生产代码对 engine 内部类型的全部依赖（含多行 `use crate::{...}` 展开）：`mod.rs:18` `processor::{ProcessorError, builtin::MAX_CHANNELS}`；`probe.rs:21` `MAX_CHANNELS`；`session.rs:70-71` `MAX_CHANNELS` + `threads::{ThreadClass, register_thread}`；`source.rs:6-11` `boundary::{BoundaryReport, RtAudioSource}`。没有引用 plan/host/SignalHub/LogicalGraph 的任何类型。
  - recorder 生产代码：`recorder.rs:12-16` `buffer`+`processor::{ProcessContext, ProcessorError, RtObserver}`+`sample`；`recorder/session.rs:426` `threads`。
  - **反向引用（循环点）**：engine 不是纯消费者——`compiler/bindings.rs:279` 调 `media::media_source`（RT 端点工厂），`host/signals.rs:19-22,564` 调 `recorder::{WavRecording, Mp3Recording, FlacRecording, spawn_recording, RecordingSession}`（录制 worker 与编码器）。这是拆分唯一真正的结构性障碍。
  - 外部消费面：`moiren-service`（`managed/playback.rs:21` PlaybackSession、`managed/analysis.rs:13` analyze、`media/import.rs:9-10` probe、`managed/recordings.rs` 全套 recorder）、`moiren-project/model.rs:431-432` 与 `moiren-app` 设置页（`Mp3Encoding`/`FlacEncoding`/`RecorderSettings`/`MediaSettings`）。拆分后这些 import 改 crate 名，API 不变。
- **现状不对称**：engine 需要的是 media/recorder 的 **RT 端点**（`MediaSource`/`MediaFeed`、`Recorder`/`RecorderReader`，因 `bind_media_source`/`bind_recorder` 在编译期接入 plan）；service/app 需要的是 **控制侧管线**（PlaybackSession、probe、analyze、RecordingSession、编码器）。两端点类型必须留在 engine（实现 `RtAudioSource`/`RtObserver`，随 plan 迁移），而 worker/解码/编码器可以走。

**拆分契约（推荐 Option A：端点留 engine，管线出 crate，零循环）**：

1. 前置 0：`threads.rs`（317 行，无内部依赖）移入 `moiren-core`（或独立 `moiren-threads`）。动机：它被 `moiren-app` UI、`moiren-plugin-host`、`moiren-windows-audio`（10 处）、`moiren-service`（4 处）直接调用，语义是"进程线程面板"而非引擎；且是新 crate 的依赖前置。代价：全 workspace import 改路径，机械。S。
2. 前置 1（即 04-6）：把 `host/signals.rs:423-512` 的 `record_wav/_now/mp3_now/flac_now/with_writer` 测试专用家族迁出（生产路径已是 `record_rebindable_now` + `claim_reader`，`recordings.rs:92,274` 证明可行）。此后 engine→recorder 的引用只剩 `spawn_recording`，它随 worker 一起搬走。M（主要是 `tests/host/recording.rs` 878 行改调用）。
3. 步骤 2：`moiren-recorder` crate = `recorder/{session,wav,mp3,flac,sink}` + 对应测试（≈3.0K 行）；`mp3`/`flac` feature 与 `mp3lame-encoder`（C 源码 cc 构建）、`flacenc`、`claxon` 依赖整体迁移。engine 保留 `recorder.rs`（ring + `RtObserver` + settings）。`moiren-service` 加 `mp3 = ["moiren-recorder?/mp3"]` 式透传 feature。M。
4. 步骤 3：`moiren-media` crate = `media/{session,decode,resample,probe,analyze,mix}` + 测试（≈6.6K 行）；symphonia（engine Cargo.toml 里目前是**非 optional 硬依赖**，`Cargo.toml:25-34`）整体迁出——engine 默认构建不再编译 symphonia 及其传递依赖。engine 保留 `media/mod.rs`（ring/gate/factory）与 `media/source.rs`（`RtAudioSource`）。`MAX_CHANNELS` 在新 crate 里本地化常量或提升到 `moiren-core`。M。

**收益**：(a) engine 缩到 ≈50K（含测试），symphonia/LAME/flacenc 离开 engine 依赖树，`moiren-windows-audio` 等中间层构建不再携带它们；(b) 媒体/录制改动不再触发 engine（60.5K）+ windows-audio（43K）重编译，只重编译新 crate + service + app 下游；(c) feature（CI `features-test=mp3,flac`）跟着使用者走，engine 的 Miri 套件本就不含 recorder 逻辑；(d) 为分片 05 的 processor 评估先验证了"trait 内核留在 engine"的模式。
**代价**：公共 API 路径变更波及 service/app/project 的 import（约 20 文件，机械）；`[package.metadata.moiren.ci]` 需为新 crate 补 tier/miri 条目（`detect-changes.sh` schema，engine 现有 `tier=40` 复制即可）；两个新 crate 的 README/crate-guide 文档；feature 透传。总工作量 L 分三步，每步独立可合入、无 RT 风险（端点不动）。
**明确不做**：不把 `RtProcessor`/`RtObserver`/`ProcessContext`/`PreparedIo` 抽到更低 crate（Option B）——那会触及 processor/** 16K 行与 windows-audio 全部 import，收益只有"端点也搬出 engine"这一项，等 processor 分片结论后再议。

### 1.3 并行枚举与泛型盘点（任务问到的三处）

- **`NodeKind`↔`NodeConfig` 重复度**：engine 侧 7 处投影——`host/project.rs:241-261`（kind 映射，21 臂）、`project.rs:279-314`（有效性）、`project.rs:186-204`（`node_specs`）、`project.rs:498-510`（`parameter_values` 选 specs）、`compiler/plan.rs:162-359`（lowering，~200 行）、`host/preparation.rs:297-505`（bind 分发）、`host/signals.rs:69-79`（`ReductionKind::of`）。这是 2026-11-09 闭合枚举裁决的固有成本，每处各有不同职责，**不该**用宏统一成一个表（会掩盖各投影的真实差异）；可削减的只有 04-1 的兜底臂和 04-3 的 dynamics 五连。
- **`Binding<S>` 泛型不过度**：`compiler/bindings.rs:54-89` 的 17 个变体中仅 `Io`/`Plugin`/`Observed` 三类真正 S-typed（`PluginProcessor<S>`、`RtObserver<S>` 是泛型内在要求），其余全是 settings/publisher；`S` 无法去掉，`Box<dyn>` 已用在可去的地方。
- **backend trait 不宽**：`host/backend.rs:307-324`（`EngineBackend`：`prepare` + 默认 `poll_resource`）、`:347-354`（`PreparedTransport::attach`，消费 `Box<Self>`）、`:380-388`（`BackendOwner` 5 方法，`stop_and_join` 保所有权归还）。生产实现 1 个（`moiren-windows-audio` `ProfessionalBackend` + 2 对 transport/owner），fake 5 个（engine 测试 ×3、service 测试 ×1、windows-audio 测试 ×1、example ×1）——fake 通过真 supervisor 状态机驱动真 `Engine`，是真实边界测试，不是为接口而接口。

## 2. 发现清单

### 04-1 `_ => unreachable!()` 把 NodeConfig 穷尽性检查降级为运行期宿主致命故障 — [P1] · [架构/可维护] · [proven]
- **证据**：`crates/moiren-engine/src/host/preparation.rs:297-505` 的 20 臂 match 以兜底臂收尾：
```rust
            NodeConfig::SilentPlugin => bindings.bind_silent_plugin(node, None),
            _ => unreachable!(),
        };
        result.map_err(|error| Diagnostic::Compile(error.to_string()))?;
```
  前置过滤在 `preparation.rs:256-262`（`Input/Output/Bus` 已 `continue`），所以 `_` 只覆盖这三个已被排除的变体——但**新增变体**（NodeKind 检查清单第 4 条的编译触点）会静默落入 `_`，编译通过、运行时 panic。panic 被 prepare worker 捕获（`preparation.rs:95-98` → `Diagnostic::Fault("preparation worker panicked")`），再经 `supervisor/updates.rs:81-83` 写入 `self.fault`；`supervisor.rs:203-204` 的 run 循环见 `fault.is_some()` 即 `stop_active()` 且 `schedule()` 永不再调度（`updates.rs:239`）——**宿主永久停机**，直到 drop。
- **问题**：闭合枚举裁决的安全性论证依赖"新增变体 = 编译错误"；这里是 7 处投影中唯一把编译错误换成运行期致命故障的地方。检查清单靠人记，一个变体加进 core 而 preparation 忘改，症状是"开宿主即 fault"，排障路径绕 worker panic → fault latch 三层。
- **建议**：删除 `_ => unreachable!()`，改为显式臂 `(NodeConfig::Input(_) | NodeConfig::Output(_) | NodeConfig::Bus) => continue`，并删除 `preparation.rs:256-262` 的前置过滤（或保留过滤、让三臂 `continue` 后不再有兜底）。新增变体从此在此文件得到编译错误，与检查清单的其余触点一致。不动任何行为。
- **工作量**：S（<0.5 天）；**风险**：低（纯控制侧，match 改写）。

### 04-2 media/recorder 独立成 crate：前置耦合未解，分三步可零循环拆出 — [P2] · [架构] · [proven]
- **证据**：循环点 1——engine 反向引用 recorder worker：`host/signals.rs:19-22`
```rust
    recorder::{
        RecorderReader, RecorderState, RecorderStats, RecordingSession, RecordingSource,
        WavRecording, spawn_recording,
    },
```
  与 `signals.rs:564` `SessionSpawn::Plain => spawn_recording(lease, sink)`。循环点 2——`moiren_engine::threads` 被外部 crate 直接依赖（`moiren-app/src/ui/shell.rs:82`、`moiren-plugin-host/src/win.rs:17`、`moiren-windows-audio` 10 处、`moiren-service` 4 处），而 `media/session.rs:511`、`recorder/session.rs:426` 的 worker 也要用它。循环点 3——symphonia 是 engine 硬依赖（`Cargo.toml:25`，非 optional），仅为 media 管线服务。生产路径已经解耦的证明：service 只走 `record_rebindable_now`（`recordings.rs:92`）与 `claim_reader`（`recordings.rs:274`），`ManagedRecorderReader::claim_reader`（`signals.rs:518-523`）正是为绕开 lease 家族准备的出口。
- **问题**：见 §1.2。不改的代价：engine 持续为媒体管线背负 symphonia/LAME 构建与 60.5K 单编译单元；媒体改动联动 windows-audio 重编译。
- **建议**：按 §1.2 的 Option A 四步（threads → core；04-6 迁出 record 家族；`moiren-recorder`；`moiren-media`）。每步独立提交。明确不做：RT 端点（`MediaSource`/`MediaFeed`/`Recorder`/`RecorderReader`）不搬，`RtProcessor` trait 内核不抽。
- **工作量**：L（>2 天，分四步各 S/M）；**风险**：中（公共 API 路径迁移、CI metadata、feature 透传；无 RT/数据安全风险）。

### 04-3 dynamics 五节点在 lowering 与 preparation 两处五重重复（~150 行） — [P2] · [可维护] · [proven]
- **证据**：`compiler/plan.rs` 中 Compressor/Gate/Limiter 三臂逐字同构（仅内核类型不同），如 `plan.rs:205-221`：
```rust
                let kernel = match signals {
                    Some(DynamicsBinding {
                        reduction,
                        effective_source: Some(source),
                    }) => Compressor::with_signals(
                        channels,
                        DynamicsPublishers {
                            reduction,
                            effective_source: source,
                        },
                    ),
```
  五臂位置：Compressor `plan.rs:196-223`、Ducker `:233-247`、Expander `:248-260`、Gate `:261-286`、Limiter `:287-312`。同一模式在 `host/preparation.rs:305-376` 再次五连（`resolve_settings` + `prepare_dynamics_publishers` + `bind_*_with_signals`，Ducker 多一步 detector-level）。
- **问题**：design 27 的 signal 绑定协议每演进一次（上一次就加了 effective-source 配对），要同步改 2 文件 ×5 臂；Gate 与 Expander 共享检测器（crate 指南第 26 条）这类跨节点事实在重复代码里无处安放。
- **建议**：加一个 crate 内 dynamics 统一入口——或在 `DynamicsBinding` 上实现 `fn wire<K: DynamicsKernel>(kernel, channels, binding, work_point) -> kernel`（kernel 侧已有 `prepare`/`with_signals`/`with_signal`/`with_point` 命名一致的族），或对两处各用一个 `macro_rules!` 展开 5 臂。**保持 NodeKind match 臂显式存在**（每变体一行调用共享入口），不违反闭合枚举触点规则；`Binding::Ducker` 的 detector-level 差异留在其显式臂。不引入运行时注册表。
- **工作量**：M（1–2 天，含测试）；**风险**：低（控制侧编译路径，golden/等价测试覆盖在 `tests/compiler/dynamics_sidechain.rs`、`compressor.rs`）。

### 04-4 `host/signals.rs` 1754 行四族混居：按"订阅句柄 / dynamics 源 / recorder lease / media lease / hub"拆目录 — [P2] · [可维护] · [proven]
- **证据**：文件构成（行号实测）：订阅句柄类型 `:31-45`；dynamics 读写端 `ManagedReductionSource`/`ManagedEffectiveSource`/`ManagedPointSubscription`/`ManagedReductionSubscription` + `ReductionKind` `:49-289`；recorder lease 与 record 家族 `:291-608`（`RecorderLease`/`RecorderEndpoint`/`claim_and_record`/`record_*`）；media lease `:610-761`（`ManagedMediaFeed`/`MediaEndpoint`/`claim_feed`/`release_feed`）；`SignalHub`+`Directory`+topic 注册/订阅/prune/pump `:763-1367`；泛型 slot 助手 `:1369-1531`；测试 `:1533-1754`。`ReductionKind` 还被 `preparation.rs:21` 导入（`pub(crate)`，目录内移动零波及）。
- **问题**：四族各自有独立的失效协议（topic 代际、reader 代际 + `alive` 身份旗、endpoint 身份旗），混在一个 `Directory`（`:774-791`，13 个字段）里，改任何一族都要在 1754 行里定位；新人无法从文件名判断"信号自动挂接"改哪段。职责本身是内聚的（一个 hub），坏的是单文件。
- **建议**：目录化 `host/signals/`：`mod.rs`（`SignalHub`+`Directory`+`prepare_*`/`subscribe_*`/`activate`/`prune`/`pump`）、`reduction.rs`（dynamics 读写端 + `ReductionKind`）、`recorder_reader.rs`（`ManagedRecorderReader` + lease + record 家族）、`media_feed.rs`（`ManagedMediaFeed`）、`slots.rs`（`install_slots`/`clear_slots`/`reader_handle` 等 K/T 泛型助手）。纯移动 + `pub(super)` 调整，对外 `pub use` 面不变。**不拆** `SignalHub` 本身（`Directory` 的字段间有 `prune` 的交叉不变量，`:1310-1366` 的拆借注释说明这些字段必须同锁可见）。
- **工作量**：M（1 天内，机械移动）；**风险**：低（纯结构，无 RT 触点）。

### 04-5 String 错误面清单：host 门面 16 处 `Result<_, String>`、`Diagnostic`/`HostError::Worker` 未类型化 — [P2] · [可维护] · [proven]
- **证据**（grep 全量，2026-12-21 基线）：
  - `host.rs:249,363,383,389,395,398` + `signals.rs:110,116,125,146,249,963,1074,1090,1115,1244`——订阅/取句柄 API 全部 `Result<_, String>`；错误构造是散落的字符串字面量（`signals.rs:118` `"detector level is only available on Ducker"`、`:147` `"gain reduction owner is closed"` 等）。
  - `host/model.rs:31-33` `Diagnostic::Compile(String)/Fault(String)`、`HostError::Worker(String)`；`preparation.rs:506` 等处 `error.to_string()` 把类型化 `CompileError` 拍扁成 String。
  - 已补救部分（12-10 审计后的变化）：`backend.rs:88-229` 的 `UnavailableKind`/`AbsentKind`/`UnsupportedKind` closed 集合 + `detail` String 明确 log-only（`:90-91` 注释），`BackendError::Failed(String)` 只剩兜底。
- **问题**：service 的 `fault_causes.rs` 要为每个 String 语义做字符串匹配投影（该文件 `media_error()` 已按枚举逐变体映射，engine 侧却是字符串）；`Diagnostic::Fault(String)` 同时承载内部不变量断言（`updates.rs:16` `"retirement has no matching candidate"`）与可上报诊断，调用方无法程序化区分。
- **建议**：新增 `host::SubscriptionError`（`Closed` / `NotPrepared` / `NotActive` / `NotSupported { topic }` / `Bus(moiren_signal::SubscribeError)`），替换 16 处 `String`；`Diagnostic::Compile` 改持 `Arc<CompileError>` 或专设 `CompileReason` 枚举（CompileError 本身 `Clone+Copy` 的占多数）；`HostError::Worker(io::Error)`。**明确不做**：`BackendError::detail` 保持 String（设计如此，log-only）；不动 RT 路径（音频线程本就禁止构造错误字符串，现状合规）。
- **工作量**：M（1–2 天，波及 service 匹配点）；**风险**：低。

### 04-6 `record_*` 隐藏家族：4 个 `#[doc(hidden)]` 入口 + `SessionSpawn::Plain` 仅存于测试 — [P3] · [简洁] · [proven]
- **证据**：`signals.rs:422-423,457-458,477-479,499-501`——`record_wav`/`record_wav_now`/`record_mp3_now`/`record_flac_now` 全部标注 "Retained for the host recording tests and hidden from docs; production recording goes through `record_rebindable_now`"；`record_with_writer`（`:438`）同样只有测试调用（grep 全仓：`tests/host/recording.rs` 31 处、`recorder/*/tests.rs` 若干，生产仅 `recordings.rs:92,274` 走 rebindable/claim）。`SessionSpawn::Plain` 分支（`:369-372,563-564`）与 `claim_and_record` 的 `skip_queued` 参数（`:556-562`）只为该家族服务。`recorder/session.rs:278-379` 的 `RecordingSession::record_wav/_now/mp3_now/flac_now/with_writer` 五入口同构重复。
- **问题**：~130 行双份 API（hub 侧 + session 侧）+ 一个枚举变体仅为测试存在；`tests/host/recording.rs` 878 行测的是非生产入口，生产 rebindable 路径的覆盖反而靠 `recordings.rs` 的 service 测试。12-10 之后这是最明确的死公共面。
- **建议**：测试迁移到 `record_rebindable_now(sink_factory)`（它是超集：sink 失败退 lease、`skip_queued` 已内含 preroll 丢弃语义——`claim_and_record` 的 `skip_queued=true` 对应 `_now` 家族，rebindable 版本传 `false`，如需保留 `_now` 语义给 `record_rebindable_now` 加一个 `skip_queued: bool` 参数即可），随后删除四个 hidden 入口与 `SessionSpawn`；`recorder/session.rs` 同步收敛为 `record_rebindable` + `reattach` 两入口。此步同时是 04-2 前置 1。
- **工作量**：M（主要是测试改写）；**风险**：低（控制侧；lease 时序语义有 `install_slots`/claim 测试钉住）。

### 04-7 supervisor 每 tick 无条件重建快照对象（1–5ms 周期的控制侧小分配） — [P3] · [性能] · [proven]
- **证据**：`supervisor.rs:244-245` 每轮循环调用 `publish_snapshot()`；`supervisor/snapshot.rs:77-86` 无条件执行 `fault.clone()`（含 String）、`plugin_faults: ...collect()`（每 tick 新 `BTreeMap`）、`plugin_init_failures().clone()`；循环以 `poll_interval`（默认 5ms，有信号需求时 1ms，`signals.rs:1293-1302`）等待，即空闲时每秒 ~200 次重建。观察端 `.read()`（`host.rs:336-342`）再整体 clone 一次 `HostSnapshot`（含两个 `BTreeMap` 与 String）。
- **问题**：纯控制侧，量级微小（微秒级），不构成热点；但它使"快照未变则引用相等" impossible，UI 侧只能靠 `Arc<EngineProject>` 的指针比较（`snapshot.rs:47-54` 已对项目做了这层优化，元数据层没做）。
- **建议**：`publish_snapshot` 先在栈上组装，与 `snapshot.state` 逐字段比较后再写回；`plugin_faults` 为空且旧值也为空时跳过 collect。低优先级，顺手做。
- **工作量**：S；**风险**：低。

### 04-8 `media/session.rs` 1795 行：公共 API/Shared 与 Worker 状态机同居，拆 `session/worker.rs` — [P3] · [可维护] · [proven]
- **证据**：`session.rs:480-763` 是 `PlaybackSession` 公共 API + `Shared` 邮箱 + Drop 协议；`:765-1757` 是 `Worker`（命令处理 `:904-1004`、load/seek/drain 协议 `:1011-1505`、管线 `fill`/`step_track` `:1510-1662`）。测试已用 `#[path]` 拆到 `session_tests.rs`（`:1793-1795`）。两者经 `Shared`（私有字段）耦合，但 Worker 从不触碰公共类型之外的东西。
- **问题**：改 seek 协议和改 `status()` 快照在同一文件两端；1795 行超出单屏导航能力。**不拆 Worker 内部状态机**（`begin_load`/`complete_seek`/`swap_feed` 的锁序契约在注释里成篇，拆函数会破坏阅读连贯性）。
- **建议**：目录化 `media/session/`：`mod.rs`（API + `Shared` + `Command`/`place`）、`worker.rs`（`Worker` + `Track` + `convert_batch`/`flush_resampler`）、`tests.rs` 保留 `#[path]`。纯移动。若 04-2 落地则在新 crate 内做。
- **工作量**：S；**风险**：低。

## 3. 做得好、应保持的（≤5 条）

1. **RT 入口零违规（全量核查）**：`Engine::render`（`runtime.rs:511-593`）只有 rtrb pop/atomic load/有界拷贝；`apply_pending_plan` 四阶段（`swap.rs:737-901`）全部 `mem::swap` 指针搬移 + 预留槽 push；`ParameterRuntime::next_segment_end`/`advance`（`control/runtime.rs:81-123`）、`with_io`（`buffer.rs:288-332`）、`MediaSource::read`（`media/source.rs:35-116`）、`Recorder::observe`（`recorder.rs:345-384`）、`SignalLevelMeter::observe`（`meter/signal.rs:118-162`）、`RtHost::scope`/`begin_block`（`moiren-signal/src/host/mod.rs:480-489`、`slot.rs:196-205`）逐一验证无分配/锁/syscall。`format!` ×29、全部 `Mutex` ×55 处均在控制侧。这套纪律有测试背书（`tests/runtime/allocation.rs`、`sidechain_alloc.rs`、Miri 套件）。
2. **退役回控制侧的完整闭环**：`RetiredPlan` 携带 `_signals: Option<RetiredHostUpdate>` 与 `_prepared_signals`（`swap.rs:563-568`）离场；`retirement.rs:97-207` 的 cleanup lane 集中做 `stop_and_join` → drain → `reject_pending` → drop，含 wedged owner 分支（`:146-166`）也不在 RT 销毁。
3. **swap.rs 的结构本身就是答案**：`swap_rejection` 单一来源三处复用（`swap.rs:117-141`，控制侧 publish、RT 侧 apply、reuse basis 三道闸刻意双检并有注释说明为何保留两道）；四阶段函数带 `#[inline]` 与阶段注释。901 行（含 ~190 行测试）不建议再拆。
4. **单点真相的参数 schema**：`project.rs:186-204` `node_specs` 强制"validate/validate_parameter/parameter_values 路由内核自己的 parameters 构造器"（`:181-185` 注释），kernels 加参数不会与 host 校验漂移；`Router`（`parameters.rs`）的 fan-out/`followup`/StaleRevision 重提交协议（`:218-236`）与三段语义严丝合缝。
5. **文档即规范**：`media/session.rs:1-50`、`threads.rs:1-27`、`swap.rs` 各阶段注释把并发协议写成可审计文本；`lib.rs:1-9` 用 `#[forbid(unsafe_code)]` 把 unsafe 面钉死在四个声明过的模块。测试结构（merged `tests/tests.rs` + `common`，`session_tests.rs` 的 `Rig` fixture + 纯函数 mailbox 单测）应作为后续分片的模板。

## 4. 已知项现状（只写有变化的）

- **engine String 错误变体未完全类型化——有变化（局部好转）**：`BackendError` 三个高频变体已换成 closed kind 集合 + log-only `detail`（`host/backend.rs:88-229`，注释标注 "audit remediation"）；残余 String 面已收敛并量化为 04-5 的清单（host 门面 16 处 `Result<_,String>`、`Diagnostic::Compile/Fault`、`HostError::Worker`）。仍未类型化，方向未变。
- **X12 prepare 非纯函数——无变化**：`ExecutionPlan::prepare_inner`（`runtime.rs:204-366`）仍查询活体 processor（`signal_bindings()`、`validate_io`、`validate_parameters`，`:256-263`）。
- **GraphFault 伞 / `ack.rs:248` 兜底臂——不属本分片**（moiren-service，分片 08）；engine 侧对应物是 04-1 的 `unreachable!()`，为新增证据。
- 其余已知项（F-1/F-2/L-1/X5/WA-02）不在本分片范围，未核查。

## 5. 未覆盖 / 未核实

- 仅结构级浏览、未逐行精读：`media/{resample,probe,analyze,mix,decode 的算法主体}.rs`、`recorder/{wav,mp3,flac,sink}.rs`、`node/{config,virtual_endpoint}.rs`、`buffer/view.rs` 的 unsafe 论证、`control/{ramp,view,schema}.rs`、`meter/polling.rs`、`spectrum/{fft,tests}.rs`、`compiler/send.rs`、`audio_config.rs`、`tests/{buffer,io,audio_config}`、6 个 `examples/`。
- `tests/{runtime,host}`（含 `tests/host/recording.rs` 的迁移成本）属分片 05，其内部 fixture 重复度未评估；04-6 的工作量估计以文件行数为准。
- `moiren-signal` 内部（`Bus`/`dispatcher`/`budget`）属分片 09；本报告只验证了 engine 调用侧的 RT 安全（`scope`/`activation`/`refresh` 无分配无锁）。
- 拆分后的精确增量编译收益未实测（无构建；`Measure` 级别数字来自文件行数推算）；CI `detect-changes.sh` 对新 crate 的实际接入成本未读该脚本（不在分片清单内）。
- 未运行任何 cargo 命令；所有"编译会怎样"的论断基于读取的源码与注释声明，标 proven 的条目均有行号证据，其余未标。
