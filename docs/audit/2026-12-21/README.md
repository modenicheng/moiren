# 2026-12-21 全仓重构审查

- **状态**：初审与主代理亲证已完成（2026-12-21）。
- **基线**：`main` @ `625365bd`（2026-12-21）。
- **性质**：只读审计，零代码改动；本目录为唯一产出。未经用户要求不入库、不提交。
- **触发**：用户要求完整审查代码库，找出值得重构的地方（更好的架构、性能、可维护性、更简洁的实现）。用户明确动机：**部分 crate 过大**（`moiren-app` ≈103K 行、`moiren-engine` ≈58K、`moiren-windows-audio` ≈43K、`moiren-service` ≈42K），想知道该不该拆、怎么拆。
- **方法**：按行数切 10 个分片（813 文件 / ≈320K 行），每片 1 名 `glm-5.3-flash` 初审代理，并发 ≤5（用户要求控制代理数量）。初审直接把报告写入本目录；主代理对**每片的 P1 与前两条 P2 逐条重开文件亲证**（共 20 条，零误报）。与 2026-12-10 审计（本地未跟踪记录）的 a/b/verify 三代理协议相比，本轮按用户要求改为「单初审 + 主代理亲证」，未派独立复核代理——单源结论在 §亲证覆盖 中逐条标明。
- **过程注记**：4 次代理因 API 限流（429）在收尾时中断（02 首派、04、05、07），均靠「先写骨架、逐条追加」的指令保住了完整报告；02 重派后完成。
- **不重复**：12-10 审计已定性的卫生/文档/输出方向不重做；已知结构项（见下）只记现状变化。

## 审查口径

子代理按仓库自己的规则判断"值得重构"，而不是通用口味：

- 实时安全（音频线程零分配/零锁/零阻塞/零系统调用；控制侧准备、RT 只拷贝计算）、三层分离（`LogicalGraph` / compiler+host plan / 平台传输，平台类型不进 core/engine 公共契约）、`NodeKind` 闭合枚举（2026-11-09 裁决，不改运行时注册表）、请求→接受→应用三段语义、真相状态（Unknown/`—`，候选≠活动）、`t!` + `zh-CN.yml` 单一目录、可见性最小化、库层类型化错误、运行期不用 `println!/eprintln!`。
- 用户已拍板的约束：2026-12-13 页面拆分暂缓（#281，页面宿主协议须先经用户批准）；2026-12-11 StudioShell 上帝状态只做立即步骤，方向 B/C 缓做；2026-11-08 节点工作台弃用、轻卡片路线为基线。子代理**不**把这些重构本身当新发现，只评估现状并给出供未来统一重构用的耦合证据。

## 范围与分片（按行数，含测试/示例）

| # | 分片 | 范围 | 文件 | 总行 | 生产 | 测试/示例 |
|---|---|---|---|---|---|---|
| 01 | app-shell-infra | `moiren-app/src/*`、`src/ui/*`（直属）、`ui/{monitoring,presentation,state,widgets,shell}` | 63 | 33.6K | 28.3K | 5.2K |
| 02 | app-graph | `moiren-app/src/ui/pages/graph/**` | 79 | 44.1K | 26.7K | 17.4K |
| 03 | app-pages | `pages/*`（graph 除外：mixer、settings、devices、matrix…）、`moiren-app/examples`、`moiren-app/tests` | 57 | 29.9K | 12.8K | 17.1K |
| 04 | engine-host | `moiren-engine/src/*`、`{host,runtime,compiler,media,recorder,…}/**`、examples、`tests/{compiler,common,…}` | 105 | 32.0K | 19.9K | 12.1K |
| 05 | engine-processor | `moiren-engine/src/processor/**`、`tests/{runtime,host}` | 66 | 28.6K | 7.8K | 20.8K |
| 06 | windows-audio-core | `moiren-windows-audio/src/*`、`{asio,capture,usbip_playback,session_mixer,wasapi,…}`、examples、tests | 96 | 24.5K | 18.4K | 6.1K |
| 07 | windows-audio-backend | `moiren-windows-audio/src/{engine_backend,vad,virtual_owner}`、`driver/`（C++ VAD 驱动） | 87 | 31.9K | 18.6K | 13.3K |
| 08 | service | `crates/app/**`（`moiren-service`、`moiren-project`、`moiren-app-model`） | 107 | 44.2K | 24.4K | 19.8K |
| 09 | plugins-signal | `moiren-plugins`、`moiren-signal` | 59 | 27.8K | 16.7K | 11.0K |
| 10 | foundation | `moiren-core`、`crates/audio/**`、`moiren-plugin-host`、`moiren-ui-kit`、`moiren-i18n`、`tools/`、`scripts/` | 94 | 24.0K | 15.9K | 8.1K |

排除：`vendor/gpui-pre`（vendored fork）、`target*/`、`.worktrees/`、`docs/development/local/`、`driver/vad/build/`（未入库产物）。唯一未覆盖的源码树是 `crates/moiren-app/.tmp/pylibs/`（gitignored 本地临时库）。

## 部分与文件

| # | 分片 | 初审报告 | 发现 | 主代理亲证 |
|---|---|---|---|---|
| 01 | app-shell-infra | [01-app-shell-infra.md](01-app-shell-infra.md) | P2×4 P3×4 | 01-1 |
| 02 | app-graph | [02-app-graph.md](02-app-graph.md) | P2×3 P3×7 | 02-3、02-6（部分） |
| 03 | app-pages | [03-app-pages.md](03-app-pages.md) | P2×5 P3×5 | 03-1、03-5 |
| 04 | engine-host | [04-engine-host.md](04-engine-host.md) | **P1×1** P2×4 P3×3 | 04-1 |
| 05 | engine-processor | [05-engine-processor.md](05-engine-processor.md) | P2×5 P3×6 | 05-k1、05-k5 |
| 06 | windows-audio-core | [06-windows-audio-core.md](06-windows-audio-core.md) | P2×6 P3×5 | 06-4、06-5 |
| 07 | windows-audio-backend | [07-windows-audio-backend.md](07-windows-audio-backend.md) | P2×4 P3×7 | 07-2 |
| 08 | service | [08-service.md](08-service.md) | P2×3 P3×4 | 08-6 |
| 09 | plugins-signal | [09-plugins-signal.md](09-plugins-signal.md) | **P1×1** P2×3 P3×3 | 09-k3、09-k4 |
| 10 | foundation | [10-foundation.md](10-foundation.md) | P2×4 P3×3 | 10-1、10-2、10-4 |

合计 **90 条**：P1×2、P2×41、P3×47。

## 主代理跨层度量（基线证据）

生产文件口径：排除 `tests/`、`examples/`、`tests.rs`、`*_tests.rs`；**不**排除内联 `#[cfg(test)] mod tests`，所以 `unwrap`、`clone` 列偏高，只用于跨 crate 横向比较。

| crate | 生产行 | 文件 | `pub fn` | `pub` 类型 | `unsafe` | `#[allow]` | `.clone()` | `Arc<Mutex/RwLock>` | `unwrap/expect` | `print!/eprint!` | `Box<dyn>` |
|---|---|---|---|---|---|---|---|---|---|---|---|
| moiren-core | 1.4K | 5 | 47 | 23 | 0 | 0 | 3 | 0 | 15 | 0 | 0 |
| moiren-signal | 5.8K | 19 | 161 | 101 | 14 | 12 | 37 | 2 | 355 | 0 | 4 |
| moiren-plugins | 10.9K | 22 | 55 | 112 | 771 | 0 | 47 | 0 | 36 | 4 | 11 |
| moiren-engine | 27.7K | 87 | 515 | 272 | 24 | 0 | 81 | 3 | 373 | 0 | 38 |
| moiren-audio-clock | 2.9K | 16 | 59 | 41 | 5 | 0 | 1 | 0 | 25 | 0 | 0 |
| moiren-vad-protocol | 4.2K | 13 | 64 | 23 | 38 | 1 | 0 | 0 | 68 | 0 | 0 |
| moiren-windows-audio | 28.5K | 86 | 247 | 153 | 389 | 9 | 293 | 10 | 326 | 0 | 15 |
| moiren-i18n | 0.2K | 3 | 4 | 1 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| moiren-app-model | 2.2K | 13 | 54 | 29 | 0 | 0 | 7 | 0 | 18 | 0 | 0 |
| moiren-project | 2.0K | 9 | 45 | 24 | 0 | 0 | 20 | 0 | 17 | 0 | 0 |
| moiren-service | 20.1K | 59 | 268 | 117 | 3 | 2 | 263 | 6 | 159 | 2 | 8 |
| moiren-plugin-host | 2.2K | 4 | 16 | 10 | 82 | 1 | 10 | 0 | 10 | 0 | 4 |
| moiren-ui-kit | 3.6K | 18 | 86 | 26 | 0 | 1 | 15 | 0 | 2 | 0 | 4 |
| moiren-app | 67.8K | 138 | 593 | 226 | 49 | 18 | 735 | 3 | 289 | 34 | 3 |

读数：

- `moiren-app` 是唯一在 `.clone()`（735）、`#[allow]`（18）、`print!/eprint!`（34，经 01/03 核实全在 CLI/启动/测试 harness，生产 UI 路径为 0）三项上都遥遥领先的 crate；它直接依赖 **10 个**内部 crate，是依赖图里扇入最宽的节点。
- `moiren-engine` 公开面最大（515 `pub fn` / 272 `pub` 类型 / 38 `Box<dyn>`），是拆分评估的主要对象。
- `moiren-signal` 生产文件 355 处 `unwrap/expect`——09 分桶后生产面仅 ≈44 处且全为带不变量消息的 `expect`（真隐患 0）。
- Cargo.lock 重复版本：`windows` ×4（0.57/0.58/0.61/0.62）、`windows-sys` ×5、`windows-core` ×4、`thiserror` ×2、`syn` ×3、`rand` ×3；多为传递依赖（gpui-pre-windows、插件 ABI sys crate），workspace 自身已 pin `=0.62.2`。只作观察。
- feature gate 面很窄（engine `mp3`/`flac`；audio-clock `shadow-rt`；windows-audio `probe-tools`/`vad-probe`；service `test-support`/`vad-integration-probe`；ui-kit `gpui-test`/`component-gallery`；app 4 个），不是膨胀问题。

跨层直接引用（`moiren-app/src`，不含测试文件）：

| 被引用 crate | 引用数 | 文件数 | 用到的符号 |
|---|---|---|---|
| moiren-core | 310 | 65 | `NodeKind` 等（正常的共享词汇） |
| moiren-engine | 72 | 36 | 设置类型 `DuckerSettings`/`EqSettings`/`DelaySettings`/`RecorderSettings`/`MediaSettings`、`audio_config::*`、`node::VirtualEndpointId`、`spectrum::SpectrumAnalysis::new`、`threads::{register_thread, snapshot}` |
| moiren-windows-audio | 17 | 8 | `session_mixer::{ApplicationSession, ApplicationIcon, SessionRowKind}`（6 个文件直接当视图模型）、`engine_backend::{ProfessionalObservationSnapshot, ProfessionalStreamObservation, StreamEndpoint}`、`virtual_owner::TransportStats`、`buffer_support::query_buffer_support`（设置页 worker 线程直查平台） |
| moiren-plugins | 9 | 7 | `spec::{PluginFormat, PluginBusLayout, PluginBusRole}`、`scanner` |
| moiren-service | 3 | 2 | 仅 `lib.rs` 的 `pub use moiren_service::{scanner, service}` 门面 |

## 执行摘要

### 一句话结论

代码库的**实时内核与架构纪律是健康的**（RT 路径逐点核查无违规、三层分离与闭合枚举触点成立、既往整改真实落地）；"太大"的问题真实存在但**不是行数问题，而是三个 crate 各装了 2–3 个领域**：engine 多装了媒体管线、windows-audio 多装了会话模型与虚拟设备栈、app 把 17K 行测试 harness 与截图工具装进了生产 crate。**该拆的只有这两处 crate 边界 + 一处叶子 crate**；`moiren-app` 与 `moiren-service` 三个初审独立得出"不拆 crate"的结论。其余价值在 41 条 P2：6 条安全网小修（各 ≤0.5 天）、≈15 处控制侧/测试 harness 的三倍重复、≈6 处每样本/每帧的无谓开销。

### Crate 拆分矩阵（回答"该不该拆"）

| crate | 生产行 | 结论 | 依据与方案 | 来源 |
|---|---|---|---|---|
| moiren-engine | 27.7K | **该拆 media/recorder** | 媒体管线（media 4.5K + recorder 1.9K 生产，≈10K 含测试）与 RT 内核只经 4 个类型交接（`ProcessorError`/`MAX_CHANNELS`/`threads`/`RtAudioSource`）；反向引用仅 2 处（`compiler/bindings.rs:279` 端点工厂、`host/signals.rs:19-22,564` 录制 worker）。四步零循环：threads.rs→core；迁出 `record_*` 测试专用家族（04-6）；`moiren-recorder`（mp3/flac feature 与 LAME/flacenc 依赖随迁）；`moiren-media`（symphonia 离开 engine 硬依赖）。RT 端点留 engine。RT 内核 + compiler/host 内聚不拆。 | 04-2、§1.2 |
| moiren-windows-audio | 28.5K | **三段式拆分** | ① `moiren-windows-sessions`（session_mixer 2.4K + catalog 0.7K + session ≈3.2K）：近叶子（只用 `NATIVE_SAMPLE_RATE`，crate 内无人引用），消费者只有 service 与 UI；`ApplicationMeter` 定义移入，`process_loopback/meter.rs` 反向依赖（无环）。② 虚拟设备栈 `vad` + `virtual_owner`（≈10K 含测试）：对 06 模块依赖 1–3 处，`engine_backend` 只取其 4 个类型（BoundaryProbe 等）。③ 原生传输 + engine_backend（≈12K 生产）：与 asio/wasapi/native/bridge/clock/servo 焊死，**不拆**。探针出库为可选第二步。 | 06 §1.2、07 §1 |
| moiren-app | 67.8K | **不拆 crate**（与 12-13 决议一致） | 三初审独立同结论：UI→service/project/engine 单向依赖，拆 crate 只会把 `pub(super)` 变成跨 crate 公共面。"大"的落点在文件级（`capture.rs` 2419、`shell/tests.rs` 3100、`mixer/tests.rs` 5451、`graph/tests.rs` 6222、`monitoring.rs` 1419）与模块内重复；`impl StudioShell` 已 19 文件 / 22 块 / 146 方法，facet 化约六成——证据已量化，归已缓做的统一重构。 | 01 §1、02 §1、03 §1 |
| moiren-service | 20.1K | **不拆** | `managed`/`exports` 与 `ServiceContext` 共生（driver 直接改 ~15 个字段、`ExportStatus` 是 `AppSnapshot` 契约一部分）；`ManagedDriver` 仅 1 个生产消费者；media 值域已在 app-model，service/media 只是 2.7K 接线。三 crate 边界干净（project 无 service 依赖）。 | 08 §1 |
| moiren-plugins | 10.9K | 不拆；内部补齐 clap 拆分 | vst3 拆分已落地（L-1 解决：2035→1130 行）；`clap/mod.rs` 仍 1580 行单文件六职责，应跟进同构拆法（09-k2）；三格式 RT 管道/aux 零平面重复 → `plumbing` 层（09-k1）。 | 09 §1 |
| moiren-signal | 5.8K | 不拆 | 几乎无可挑：生产 `unwrap` 全为不变量 `expect`、测试零 sleep、12 处 `#[allow]` 理由成立。 | 09 §1 |
| moiren-core / audio-clock / vad-protocol / ui-kit / i18n | 1.4K–4.2K | 不拆 | core 契约面干净（`check_edge` 单一规则 5 处复用、`port_layout` 单一所有权）；ui-kit 零业务类型；仅 `strip_channels` 分配（10-4）、`incoming_channels` 死 API（10-5）、守卫未锁字段偏移（10-1）。 | 10 §1 |
| moiren-plugin-host | 2.2K | 不拆 crate；拆 `win.rs` | `lib.rs` 门面干净；`win.rs` 1594 行（12-10 记 1430，趋势未扭转）四职责有清晰分节线，80 处 `unsafe` 零 SAFETY（10-2、10-3）。 | 10 §1 |

### P1（2 条，均为安全网缺口，修复各 ≤0.5 天）

| ID | 发现 | 证据 | 亲证 |
|---|---|---|---|
| 04-1 | `_ => unreachable!()` 把 `NodeConfig` 新变体的编译期穷尽检查降级为运行期 panic（panic 被 prepare worker 捕获后 fault latch，宿主停机）。这是 7 处 `NodeKind`↕`NodeConfig` 投影中唯一把编译错误换成运行期故障的地方，使 NodeKind 检查清单的"新增变体 = 编译错误"论证失效。 | `host/preparation.rs:504`（兜底臂）、`:256-262`（前置过滤让兜底只覆盖已排除的三个变体） | ✅ 重开核对 |
| 09-k4 | VST3 宿主回调 `perform_edit`/`restart_component` 用阻塞 `Mutex::lock`；同位的 VST2（`try_lock`）与 CLAP（原子 + "RT-safe" 注释）证明作者已意识到风险，VST3 是遗漏。插件若从 process 内调用（违规但宿主不能假设），RT 线程会阻塞在与控制线程竞争的锁上。 | `vst3/host_objects.rs:158,165-169` vs `vst2/mod.rs:75` | ✅ 重开核对。**主代理改判 P2→P1**：触及不可违反规则 1（音频线程零锁） |

### P2 主题归类（41 条）

**A. 安全网与契约小修（6 条，各 S）**：04-1 `unreachable!`；09-k4 阻塞锁→`try_lock`；09-k3 CLAP `thread_local!` 非 const 初始化使 RT 线程首块惰性 TLS 分配（`clap/mod.rs:42-44`、`:963-967`；现有零分配测试因同线程预热测不出）；06-4 SAFETY 缺口集中在 `catalog.rs`（4/0）与 swdevice 三文件（26/0）；10-2 `plugin-host/win.rs` 80 处 `unsafe` 零 SAFETY（对比 vad-protocol 34/34）；06-5 `asio/probe.rs` 752 行示例逻辑无 gate 进库，连带 `anyhow` 进生产依赖、`serde_json` 只被测试用却在 `[dependencies]`。

**B. 用户可见文案与 i18n 盲区（3 条）**：08-6 候选编辑路径把 core `GraphError` 的开发者措辞（"no such node in the graph"）经 `e.to_string()` 直入 fault cause，不在 `zh-CN.yml` 也不在例外清单，绕过 i18n 守卫双向检查；08-7 `format!("{e:?}")` 生成裸枚举名进状态栏；02-9 搜索别名硬编码中文。

**C. 控制侧三倍重复（≈12 条，多为 S，零 RT 风险）**：05-k2 compressor/gate/limiter 侧链 schema 四段 ≈460 行近逐字重复（抽 `sidechain_specs`/`validate_sidechain_schema`/`decode_sidechain_controls`）；05-k3 三核 `process_linked` 骨架 ≈75 行×3（只抽检测前置状态结构，增益数学留各核）；05-k5 `gate.rs:359-375` 与 `:479-495` 逐字重复；04-3 dynamics 五节点在 lowering/preparation 五重重复（~150 行）；09-k1 三格式 RT 管道构造 ~100 行/格式 + aux 零平面 ~50 行/格式且防御写法已漂移；03-1 Inspector dial 可见集合双清单（sync 侧字面 vs 渲染侧字面，**今天已不一致**：`CompressorParameter::ALL` 以 InputGain 开头、`sections.rs:131` 以 Threshold 开头；slot 缺失时静默返回空 div）；03-2 路由 verdict 双分类（matrix 与 mixer 各写一套 `match can_connect`）；03-4 editor family retain/清编辑样板 ×6（≈100 行）；08-2 `edit.rs` 查找节点样板 ≈20 臂（≈60 行）；07-1 `run_playback`/`run_microphone` 互为镜像 ~150 行、teardown 6 处双写；07-4 `ProfessionalStreamObservation` 三处重复 20 字段零值构造；01-6 `editors.rs` 五个同构 `commit_*`。

**D. 每样本/每帧无谓开销（6 条，golden 保护）**：05-k1 动力学核参数静止时仍每样本 `exp_m1`/`powf`/`ceil`，ducker 每帧重建 `Timing`（含 2 次 `powf`）——`FloatRamp::constant_value` 接缝已存在但四核未用；05-k11 `strip.rs` 每样本 match 块级常量 mode；10-4 `NodeKind::strip_channels` 为读 `.outputs.first()` 构造带 `Vec` 的 `PortLayout`，被 5 处 UI 渲染路径逐节点调用；02-10 热层逐卡 clone `AppSnapshot`；07-9 VAD transport worker 恒定 10 ms 轮询；04-7 supervisor 每 tick 重建快照对象。另 03-8 matrix 整网格重建属模块头已文档化的权衡，只登记。

**E. 测试结构与时长（8 条）**：05-k4 三份 sidechain 测试各重建 ≈200 行 harness（`render` 165 行×3 ≈95% 相同，共 ≈750 行）；02-2 媒体测试夹具三件套复制 9 份；07-3 `ABSENCE_PROBE_INTERVAL` 不可注入致 5×1.1 s 硬 sleep（≈8.6 s 墙钟）；02-7 `graph/tests.rs` 7 处裸 sleep（3×900 ms，与 app-ui.md 规则冲突）；01-5 i18n 守卫对全源树（含整个 engine/src）重复 lex ≥4 次；03-3 i18n 守卫两套独立 Rust lexer（`i18n_guards.rs` 1111 行 vs `i18n_ledger.rs` 924 行）；01-3 `shell/tests.rs` 3100 行 43 测试混 ≥5 主题（违反 crate 指南自己的 `tests/<theme>.rs` 规则）；03-10 `mixer/tests.rs` 5451 行 61 测试单文件。

**F. God 文件 / 状态机（7 条）**：06-2 `session_mixer.rs` 1722 行（worker + COM 订阅 + 移动编排 + 行分组 + 图标 + 测试同居）；09-k2 `clap/mod.rs` 1580 行六职责；09-k5 `vst3::instantiate_split_typed` 552 行七阶段、8 处手工 unwind 传参（COM 泄漏高危样板）；04-4 `host/signals.rs` 1754 行四族混居；01-2 `capture.rs` 2419 行 dev-only 截图 harness 四职责、单 async 块 ~950 行；07-2 `SessionState` 用裸 `AtomicU8` 魔数 0/1/2 + `_ => Starting`；02-1 media 特性簇 11 文件 5591 行平铺 3 个目录。

**G. 跨层边界（4 条，三源互证）**：平台类型进 UI——`AppSnapshot` 字段类型就是平台 crate 类型（`model.rs:272-279/400-405`），UI ≈10 个生产文件直接拼写 `moiren_windows_audio` 路径；读路径是"半投影"混合态（写路径已改名投影 `VadApplicationMoveStatus`，读路径 `SessionSnapshot` 直通 `EndpointSessions`）；UI 消费 `ApplicationSession` 全部 12 字段。**综合裁决见批次 6**。另：03-5 app 示例用 `#[path]` 跨 crate 引入 windows-audio 的 `examples/vad_native/identity.rs`（185 行 Win32，对方目录无 target owner，重构即断）；03-6/08-4 `vad_integration` 5.5K 行验收 harness 零 GPUI 却住在 app crate（P3 存档）。

**H. 协议守卫缺口（1 条）**：10-1 `abi_conformance.rs` 只锁 sizeof/IOCTL/GUID/常量，C 头发布的 32 条 `VAD_OFFSET` 字段偏移 static_assert（`moiren_vad.h:181-212`）未被 Rust 侧消费——同尺寸字段移动会静默穿透守卫。

### 已知项现状（相对 12-10）

- **F-1 StudioShell 上帝状态**：**在扩大**——16 → 19 文件 / 22 impl 块 / 146 方法；24 字段中 13 个已 facet 化（约六成）；会话布局事实由 `AutosaveStamp`、`PresentationSnapshot`、`project_document` 三套手工镜像各自采集/比对（新增一个 facet 需同步 5 处）。证据齐全，归已缓做的统一重构（01 §1.3、02-4）。
- **L-1 `vst3/mod.rs` 膨胀**：**已解决**——拆成 `mod/abi/host_objects` 后 2035 → 1130 行；但 `clap/mod.rs` 1580 行未跟进同构拆法（09-k2）。
- **X5 巨型内联测试**：graph 页已拆 16 个主题子模块、engine 侧 harness 复用良好（08/05 核实三份 service 巨型测试**无** fixture 重复）；`mixer/tests.rs`、`shell/tests.rs`、三份 sidechain 测试仍是单文件。
- **F-2 生产 `eprintln!`**：UI 生产路径已清零（01/02/03 三片核实）；剩余 `main.rs` 3 处 + `console.rs` 1 处为 CLI/启动输出，`capture.rs` 24 处在 gpui-test 门内；plugins 仍 4 处（scanner 两处是死投递）；i18n crate 的那 1 处在 HEAD 已不存在（10 核实）。
- **GraphFault 伞**：例外清单 133 → **166** 继续膨胀；`ack.rs:248` 兜底臂已改善为闭合类别映射；engine `BackendError` 已部分类型化（closed kind 集合），残余 String 面量化为 host 门面 16 处 `Result<_, String>` + `Diagnostic::Compile/Fault` + `HostError::Worker`（04-5）+ `plugin.rs:698`（05-k7）。
- **X13 虚拟边界无 deadline**：专业路径已闭合（06），仅剩 VAD native drain（07 补证据）。**WA-02**：已通过拆出 `wasapi/notifications.rs` + `format_negotiation.rs` 缓解。**rt-check 镜像常量无漂移锁**：**已解决**（cb31db8c，`professional_rt.rs:127-181` include_str! 真源）。
- **X12 prepare 非纯函数**：无变化（`runtime.rs:204-366` 仍查询活体 processor）。

### 主代理改判与跨报告修正

- **改判 01 §1.2 "没有平台类型泄漏"→ 不成立**：`ui/presentation.rs:33` 直接以 `moiren_windows_audio::engine_backend::ProfessionalObservationSnapshot` 为返回类型，来源是 `AppSnapshot` 字段；02-3、06-1、08-3 三片独立印证。
- **改判 09-k4 P2 → P1**：理由见 P1 表。
- **主代理假设被初审否定**：我在派单前假设"service 每 tick 整份重建快照"，08 实测快照发布是令牌门控（`publish.rs SnapshotRevision` + 各域 `state_epoch`），不成立；假设 "i18n crate 有 1 处 eprintln"，10 核实在 HEAD 不存在。
- **06 与 07 的拆分建议表面不同、实际互补**：06 拆会话叶子、07 拆虚拟设备栈，两者都认为 `engine_backend` 与原生传输不可拆；主代理用 `crate::` 引用图核实（`session_mixer` 近叶子、`vad`/`virtual_owner` 近叶子、`engine_backend` 引用 asio/native/bridge/clock/servo），合并为三段式。
- **02-6 部分亲证**：`graph_canvas/frame.rs:416` 从画布层反向引用视图层 `card_clip_hit` 属实；四个几何函数的完整环路径未逐一追。

### 建议批次（供排期，非工单）

| 批 | 内容 | 工作量 | 风险 | 需拍板 |
|---|---|---|---|---|
| 1 | **安全网小修**：04-1、09-k4、09-k3、06-4 SAFETY 补齐、10-2 SAFETY 补齐、06-5 依赖错位（`anyhow`/`serde_json`）、08-7。每条独立提交，一个 PR。 | 6×S ≈ 2 天 | 低（09-k3 需确认 std TLS 语义；其余纯控制侧/注释） | 否 |
| 2 | **控制侧去重包**：05-k2+k5（同文件）、03-1+03-9、03-2、03-4、08-2、01-6、07-2、07-4、05-k10、10-4。全部零 RT 风险，可按 crate 并行。 | ≈9×S + 2×M | 低 | 否 |
| 3 | **用户可见文案收口**：08-6（core 错误→类别键收口）+ 02-9 + plugins F-2 剩余 4 处。 | M + 2×S | 低-中（触及 fault 呈现文案） | 否 |
| 4 | **RT 性能包**：05-k1（先 ducker 单核）、05-k8、05-k11、02-10、07-9、04-7。验收靠 golden 位等价 + `sidechain_alloc` 零分配断言。 | ≈3×M | 中（RT 数值路径，有 golden） | 否 |
| 5 | **测试结构与时长**：05-k4 harness、02-2 media harness、07-3 注入 interval、02-7 去 sleep、01-5 OnceLock、03-3 lexer 收敛（先加差分测试）、01-3/03-10 按主题增量迁出、09-k6 fixture `include!`。 | ≈4×M | 低 | 否 |
| 6 | **平台类型与 UI 边界**（三源综合）：① 06 的 `moiren-windows-sessions` 叶子 crate（`session_mixer`+`catalog`+`session`）；② 08-3 的 service 别名层随①同车（UI 改 `use crate::service::{ApplicationSession,…}`，**不建镜像结构体**）；③ 可选把 `presentation.rs:392-419` endpoint→设备名解析下沉 service；④ 03-5 `#[path]` 跨 crate 引用改 `probe-tools` 公共模块。 | L（①）+ S（②）+ M（③） | 中（CI metadata tier、`docs/development/crates/` 新页、线程地图更新） | **是**：新 crate 名与 tier |
| 7 | **engine 媒体管线出 crate**（04-2 四步）：threads.rs→core；04-6 迁出 `record_*` 家族；`moiren-recorder`；`moiren-media`。每步独立可合入。 | L（4 步各 S/M） | 中（≈20 文件 import 路径、feature 透传、CI metadata） | **是**：crate 名、是否接受 service 透传 feature |
| 8 | **windows-audio 虚拟设备栈出 crate**（07）：`vad`+`virtual_owner` → 新 crate；共享小件（`NATIVE_SAMPLE_RATE`/`NATIVE_TEARDOWN_DEADLINE`/`StopSignal`/`win`）需一个不反向依赖传输 crate 的落点；`CaptureSession` 收窄成 trait。建议在批次 6 之后做。 | L | 中 | **是**：crate 名；与批次 6/7 的先后 |
| 9 | **大文件拆分（纯移动）**：06-2 `session_mixer`（随批次 6）、09-k2 `clap/mod.rs`（照 vst3 拆 `abi`/`host_objects`）、09-k5 `instantiate` 提函数 + RAII 回卷、04-4 `host/signals.rs` 按四族拆目录、01-2 `capture.rs`、02-1 media 目录分组、10-3 `win.rs` 拆 `editor_window`/`caption_strip`。 | ≈7×S–M | 低 | 否 |
| — | **不排期，只保留证据**（已拍板缓做）：F-1 StudioShell 统一重构（方向 B/C）、01-4 `use super::*` 收敛（86 文件，随 F-1）、02-5 手势 12 个 Option 槽、03-6 `vad_integration` 出 app crate、06 探针出库、03-8 matrix 缓存。 | — | — | 已有决议 |

### 亲证覆盖与未核实

- **主代理重开文件亲证 20 条**（每片 P1 + 前两条 P2）：01-1、02-3、02-6（部分）、03-1、03-5、04-1、05-k1、05-k5、06-4、06-5、07-2、08-6、09-k3、09-k4、10-1、10-2、10-4，以及跨层的 `presentation.rs:33`、`edit.rs:22`、`zh-CN.yml` 无 "no such node" 条目。**零误报**；两处需修正措辞（01 的"无平台类型泄漏"、i18n eprintln 计数）。
- **单源未亲证**：除上述亲证条目外，其余 P2/P3 只有初审证据（每条都带 `路径:行号` 与代码引用，但未由第二人重开）。按 ID 在各分片报告 §2 可查；整改前按整改批次逐条重开核对即可。
- **全部为静态阅读**：未运行 `cargo build/test/clippy`（按只读约束与本机负载偏好）；所有性能结论无基准数据，"每次 `powf` 约多少纳秒"级别的量化未做。
- **09-k3 的 TLS 惰性分配**依赖 std 既定行为，未实验复现（初审已标 unverified 部分）。
- 各分片 §5 列出了未逐行精读的文件清单（主要是测试文件与算法主体）。

### 与既往审计的关系

- 12-10 审计的 P2 结构债（F-1、L-1、X5）本轮逐项对账：L-1 解决、F-1 扩大、X5 部分改善；F-2 的 UI 面清零。
- 12-10 的"三轮审计共同未解主线"GraphFault 伞：本轮补充了两条更具体的证据——08-6（候选编辑路径的 core Display 直入 fault 且绕过守卫）与 04-5（engine 残余 String 面的精确清单）——建议并入伞的收口一并处理（批次 3）。
- 11-09 "明确不建议"项与 11-11 冻结项：本轮未触碰；所有拆分建议都明确写了"不做什么"。

## 整改对账（2026-12-21，分支 `refactor/audit-1221`，57 提交，未推送）

整改在 worktree 分支上按 ID 原子提交（Conventional Commits，正文引用审计 ID）；每波结束串行跑门：`cargo fmt --check`、`cargo clippy --all-targets -D warnings`（engine `mp3,flac`、service `test-support,vad-integration-probe`、windows-audio `vad-probe,probe-tools`、app `vad-integration-probe,ui-profiler,component-gallery`）、`cargo test --workspace --exclude moiren-app`、`cargo test -p moiren-app --features gpui-test,vad-integration-probe`（773 + 42 + 示例 58）、`tools/rt-check`（109）、`.github/scripts/detect-changes.test.sh`（229）。本地构建须把 `CARGO_TARGET_DIR` 放到工作区外（DSH 沙箱把工作区树标为 Low IL，`target/` 内的 build script 拉不起 `cl.exe`，MSVC D8050）。

状态：✅ 已整改 · ⏸ 按既有决议缓做 · ❌ 前提不成立/不做 · 🔵 未排期（P3，记录）。

| 分片 | ✅ | ⏸ / ❌ / 🔵 |
|---|---|---|
| 01 | 01-1、01-2、01-3、01-5、01-6、01-7（UiState 暴露的 4 个类型保持 `pub`，`raw_levels` 改 `cfg(test)`）、01-8（测试迁出；`MeterSubscriptions` 有 shell/mixer 消费者，保留） | ⏸ 01-4（随 F-1） |
| 02 | 02-1、02-2、02-3（经 sessions 叶子 crate，无镜像结构体）、02-6、02-7、02-8、02-9、02-10 | ⏸ 02-4、02-5（F-1 证据） |
| 03 | 03-1、03-2、03-3（差分 427 文件零差异后合并 lexer）、03-4、03-5、03-7、03-9、03-10 | ⏸ 03-6（存档）、03-8（已文档化权衡） |
| 04 | 04-1、04-2（#306/#302/#303）、04-3、04-4、04-5、04-6（#302 `claim_lease` 倒置）、04-7、04-8 | — |
| 05 | k1（四核块级常量，golden 位等价 + 新测试）、k2、k3、k4、k5、k6、k7、k8、k9、k10、k11 | — |
| 06 | 06-1（行模型迁入 `moiren-windows-sessions`，COM worker 留 audio，见下）、06-2、06-3、06-4、06-5、06-6、06-7、06-9、06-11 | 🔵 06-8（ASIO detach 忙等 2 s）、06-10（示例平行客户端） |
| 07 | 07-1、07-2、07-3、07-4、07-5、07-6、07-7（+ 回归修复）、07-8、07-10、07-11 | 🔵 07-9（10 ms QUERY 轮询，事件化需重新设计） |
| 08 | 08-1、08-2、08-3（UI 直接依赖 sessions crate）、08-4、08-5、08-6、08-7 | — |
| 09 | k1、k2、k3、k4、k5、k6、k7 | — |
| 10 | 10-1（32/32 偏移）、10-2（80/80 SAFETY）、10-3、10-4、10-5、10-6、10-7 | — |

**实施中对审计前提的修正**（主代理裁决）：

- **06 §1.2 "session_mixer 传输路径 0 引用"不成立**：worker/meters/move/catalog/session gate 反向依赖 `win32_raii`、`process_loopback`、`negotiation` 共 5 条边。实际拆出的 `moiren-windows-sessions`（tier 49，portable）只含行模型 + meter readings + icons（≈736 行）；UI 的全部 session 类型消费已脱离传输 crate（主目标达成）。全量迁出需先设 `win32_raii` 基座 crate + meter spawn 注入——未排期。
- **04-6 原方案"迁出 `record_*` 家族可行"不成立，改由 #302 `claim_lease` 依赖倒置解决**：`RecorderReader::record_rebindable` 无条件 `skip_queued()` 且会话结束后不归还 hub slot，`tests/host/recording.rs` 的多条断言会失效。实际未按原方案原样保留；#302 将编码器、worker、`RecordingSession` 与 plain 测试族迁入 `moiren-recorder`，engine 保留 RT 环/reader/`RecorderLease` 契约，录制入口经 `claim_lease` 倒置实现。04-6 由此解决，04-2 也随 #306 → #302 → #303 完成。
- **07-7 引入回归，rt-check 抓到**：`Transport::status` 两次读 `failure()` 是有意的（`cancel()` 可能在辅助 cancel 钩子里 panic，panic 要成为上报的失败）。已恢复并加注释说明。
- **06-5 审计证据偏差**：`examples/asio_probe.rs` 原本缺 `required-features`；`vad_*` 示例用 anyhow，需进 dev-deps。均已修正。

**未做与待拍板**：

- 批次 7（engine 媒体管线出 crate）：**已完成**，以 stacked PR 落地：#306 `moiren-threads`（tier 35，仅依赖 plugins 以在 `ThreadGuard::enter` 预热 CLAP 线程 tag）→ #302 `moiren-recorder`（tier 42；engine 保留 RT 环/reader/`RecorderLease` 契约，encoders + worker + `RecordingSession` + plain 测试族经 `claim_lease` 倒置迁出——04-6 由此解决）→ #303 `moiren-media`（tier 43；symphonia 随 6.6K 行管线离开 engine）。收益口径：热缓存下改一行 media/vad 整链 `cargo check` 仅 5–6 s，编译时间不是理由；拆分的收益是边界与依赖清晰（engine 回到 RT 执行 + 编译 + 宿主的本职，`mp3`/`flac` feature 随实现者走）。
- 批次 8（虚拟设备栈出 crate）：**不做**。画清边界需要先设 `moiren-win32` 基座 crate 再迁 vad/virtual_owner 与会话 worker（3 个新 crate、≈13K 行搬迁、COM 线程地图重写），而 windows-audio 的下游只有 service/app，编译隔离收益不成比例；06 §1.2 的"零引用"前提已被证伪，收益不足以支付代价。若未来 VAD 独立演进（如跨平台虚拟设备），再以基座 crate 为第一步重启。
- 07-9、06-8、06-10：P3，记录不排期。

## 批次日志

| 批 | 代理 | 状态 |
|---|---|---|
| 1 | 01–05 初审（并发 5） | ✅ 02 首派 429 中断未落盘→重派；04/05 收尾 429 但报告完整 |
| 2 | 06–10 初审（随完成补位，并发 ≤5） | ✅ 07 收尾 429 但报告完整 |
| 3 | 主代理亲证 | ✅ 20 条，零误报 |
| 4 | 汇总 | ✅ 本文件 |
