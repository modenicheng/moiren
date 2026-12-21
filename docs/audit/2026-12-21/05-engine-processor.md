# 05 engine-processor 重构审查

状态：只读审计，基线 main @ 625365bd（2026-12-21）

范围：`crates/moiren-engine/src/processor/**`（含 `#[cfg(test)]` 内联测试）、`crates/moiren-engine/tests/runtime/**`、`crates/moiren-engine/tests/host/**`，另读 `tests/{tests.rs,audio_config/,buffer/}` 与 `tests/common/mod.rs`（仅判断 harness 复用，不评估其本身）。自统计口径：`src/processor/**` 35 文件 / 16.3K 行（生产 7.8K + 内联测试 8.5K）；`tests/runtime/**` 15 文件 / 7.6K；`tests/host/**` 15 文件 / 4.7K；顶层 3 文件 / 0.4K。合计约 68 文件 / 29.0K（任务口径 66 / 28.6K，差异来自是否计入顶层三件，不影响结论）。

## 结论（≤10 行）

- **无 P1**。未发现 RT 违规：动力学核与 plugin 宿主在 `process` 路径上无分配/锁/日志；堆区域全部在构造期建立；错误枚举类型化；unsafe 仅在 `plugin.rs::render` 且 SAFETY 论证完整。
- 分片核心问题是**两类结构重复**：(a) compressor/gate/limiter 的侧链参数 schema/validate/decode/resolve 四段 ≈460 行近逐字重复；(b) 三份 sidechain 测试文件各重建一套 ≈200 行 harness（`render` ≈165 行 ×3 ≈95% 相同），合计 ≈750 行测试重复。
- 共享组件判断：检测器/包络/增益计算机**不需要**新的跨核抽象——目标律差异是真实 DSP 差异，且 Expander 已是 Gate 的薄包装；应抽的是控制侧 schema 组件（≥3 稳定实现、零 RT 风险）与 `process_linked` 的检测前置骨架（黄金测试保护位等价）。
- 性能主项：动力学核在参数静止时仍每样本重算 `exp_m1`/`powf`/`ceil`（ducker 甚至每帧重建 `Timing`，含 2 次 `powf`）；`FloatRamp::constant_value` 注释明说为此而设，但只有 eq/plugin/mix 用了。
- 测试覆盖：`sidechain_alloc.rs` 是零分配范本，覆盖 5 个动力学核；其余核的零分配证据只以整图形式存在。
- 已知项 X5（巨型内联测试）在本分片持续：三份 sidechain 测试 4882 行、compressor.rs 内联测试段 771 行；engine String 错误在 `processor/plugin.rs:698` 再证实一处生产实例。

## 1. 规模与结构评估

### builtin/ 处理器清单（生产代码，行数为实测）

| 文件 | 行数 | 职责 | 侧链 | 与其他动力学核重复度 |
|---|---|---|---|---|
| `builtin/compressor.rs` | 1430 | feedforward 峰值压缩（软膝、hold、mix、makeup） | 有（SC_* 17 参数） | 高（schema/validate/decode/骨架 ×3 之一） |
| `builtin/gate.rs` | 837 | 硬门 + 连续 expander + duck（Expander 复用） | 有（SC_* 15 参数） | 高（同上）；文件内部还有检测器段 ×2 |
| `builtin/limiter.rs` | 570 | 零延迟峰值限制（即时 attack、release 滑翔） | 有（SC_* 10 参数） | 高（同上） |
| `builtin/ducker.rs` | 484 | 外部触发 ducking（滞回、固定深度） | 有（外部专用 14 参数） | 中（conditioner/骨架共享，检测律独立） |
| `builtin/expander.rs` | 224 | 下扩：`Expander(Gate)` 薄包装 + 独立曲线 | 有（复用 Gate schema） | 低（复用 Gate 实现本体） |
| `builtin/sidechain.rs` | 452 | 共享检测前端：源选择/HPF/LPF/audition/link 混合 | — | （本身即共享层） |
| `builtin/dynamics.rs` | 432 | 共享支撑：发布、`smooth`、`db_to_gain`、schema/IO 校验 | — | （本身即共享层） |
| `builtin/eq.rs` + `eq/filter.rs` | 367+242 | 参数 EQ（24 带，系数缓存） | 无 | 低 |
| `builtin/delay.rs` | 260 | 有界环形延迟 | 无 | 低 |
| `builtin/strip.rs` | 278 | 通道条（gain/balance/mode/mute） | 无 | 低 |
| `builtin/pan.rs` | 175 | 立体声 balance（send 共享系数） | 无 | 低 |
| `builtin/channel_mapper.rs` | 131 | 静态矩阵重排/混合 | 无 | 低 |
| `builtin/gain.rs` | 84 | 线性增益 | 无 | 低 |
| `builtin/mod.rs` | 114 | `linked_io!` 宏 + 导出 | — | （共享传输分派） |
| `builtin/channel_splitter.rs` | 56 | 多通道拆 mono 端口 | 无 | 低 |
| `builtin/sum.rs` | 44 | 求和总线（`Bus`） | 无 | 低 |
| `builtin/passthrough.rs` | 46 | 观测直通 | 无 | 低 |
| `plugin.rs` | 1092 | 插件宿主适配器（f32 staging、aux 总线、参数边沿推送） | 有（aux 输入总线） | 低（自成一体） |
| `sidechain_map.rs` | 186 | 共享通道适配核（检测器 + 插件桥共用） | — | （共享层） |
| `mod.rs` | 283 | `RtProcessor`/`RtObserver` 契约、`WindowContinuity` | — | — |

### 结构评估

**processor 模块结构总体合理。** trait 面 (`mod.rs:52-109`) 收敛在 9 个方法、6 个带默认实现，`validate_io`/`validate_parameters`/`process` 分离彻底；控制侧查询（`transport_interchangeable`、`supports_dynamic_sidechain_io`）与 RT 路径严格隔离，注释明确了 "Control-side query only; process never branches on it"。`linked_io!` 宏把"两种传输、一个 kernel"的分派写成单一展开点，dynamics 核的 `process_linked` 因此不再有 per-transport 分支——这是本分片最值得保持的设计。

**已存在的共享层比任务假设的多**：`SidechainConditioner`（检测源选择/滤波/audition/link）、`sidechain_map::adapt_frame`（通道适配单一实现）、`dynamics.rs`（`smooth`/`db_to_gain`/`float_specs`/`validate_sidechain_io`/`resolve_*`/`DynamicsSignals`/`BlockPoint`）、`linked_level_db`/`linked_amplitude`（link 混合的 dB/线性两种域）、双 golden（`tests/golden.rs` 425 行 + `golden_legacy.rs` 300 行冻结前侧链核）。因此"抽 Detector/Envelope/GainComputer"的问题要按残余重复来回答，见 05-k2/05-k3。

**残余重复集中在四处**（量化见发现清单）：侧链参数 schema 块（`parameters()` 内 ≈44 行 ×3）、`validate_parameters` 侧链半段（≈36 行 ×3）、`process()` 离散解码块（≈30 行 ×3）、`process_linked` 骨架（≈75 行 ×3）。差异点只有：核心 float 参数个数（10/7/3）、sidechain ID 偏移（10/8/3，gate 在中间插 DUCK）、检测域（compressor 在 dB 域经 `log10`，gate/limiter 在线性幅值域）、link 混合域（dB vs 幅值）、limiter 的输入增益折入、gain 数学本体。

**测试 harness 结构**：`tests/runtime/**` 与 `tests/host/**` 复用 `tests/common`（`test_engine`/`compile_config`/`pump`/`assert_samples_*`）与 `tests/host/support.rs`（`FakeBackend`/`project()`/`wait_*`），复用是真实的；`src/processor/tests/**` 因 cfg(test) 模块无法导入集成测试而维护平行 harness（`tests/common/mod.rs:9-12` 有说明），但**同一模块树内部**的三份 sidechain 文件没有再共享，各自重建（05-k4）。

## 2. 发现清单（按优先级排序）

### 05-k1 动力学核在参数静止时仍每样本重算常量（ducker 每帧重建 Timing）— [P2] · [性能] · [proven]

- **证据**：`crates/moiren-engine/src/processor/builtin/ducker.rs:330`（帧循环内）：

  ```rust
  let timing = Timing::new([threshold, attack, release, hold, hysteresis], rate);
  ```

  `Timing::new`（`ducker.rs:69-78`）每次做 `db_to_gain` ×2（即 `10f64.powf`，`dynamics.rs:231-233`）+ `ceil` + 2 次除法。`gate.rs:354,364,369`（硬门，每样本每通道）：`sanitize_sample_rate(sr)`、`db_to_gain(threshold_db)`、`(hold_ms * sample_rate / 1_000.0).ceil()`；`gate.rs:470,484,489`（expander 路径同款 ×3）；`compressor.rs:378,383-384`：每样本 `(values[5] * (sr / 1000.0)).ceil()` + `db_to_gain` ×2；`limiter.rs:291`：每样本 `db_to_gain(values[0])`。平滑系数本身每样本 `exp_m1`（`dynamics.rs:252-258`）。而提升所需的接缝已存在且注释点名此用途——`src/control/ramp.rs:17-21`：

  ```rust
  /// DSP kernels may hoist completed ramps out of their sample loop. An
  /// active ramp still uses interpolation, including its rounding behavior.
  pub(crate) fn constant_value(self) -> Option<f64> {
      (self.elapsed >= self.duration).then_some(self.target)
  }
  ```

  先例在 `builtin/eq.rs:270-278`（静止带整块跳过 update）与 `runtime/mix.rs:74,110`；compressor/gate/limiter/ducker 均未使用。
- **问题**：无自动化（绝大多数运行时间）时，每帧每检测通道仍支付 1–4 次超越函数 + 除法 + `ceil`。ducker 尤其无谓：`Timing` 只依赖本帧 ramp 值，静止时逐帧重算同一组 `powf`。影响所有含动力学核的图的 RT 余量；不付代价的改法（`constant_value` 快路径）机制已就绪。不改的代价：通道数或核数上涨时余量线性恶化，且"接缝已存在但无人用"会误导后续开发者。
- **建议**：为四个核各加"block 级预计算"：帧循环前对每个核心 ramp 取 `constant_value()`，全静止则一次性构造与 `Timing`/阈值增益/hold 帧数/平滑系数等价的 block 常量，帧内走常量路径；任一 ramp 活动则维持现逐帧路径。数值契约：静止路径必须与逐帧路径**位等价**（`FloatRamp::sample` 在 ramp 完成时返回裸 target，`ramp.rs:22-25` 已保证），用现有 golden 测试验证。明确不做：不给 `smooth` 增加系数缓存表（活动 ramp 时 ms 每帧变化，缓存无意义）；不改逐帧路径的运算顺序。
- **工作量**：M（1–2 天，四核 + golden 复核）；**风险**：中（触及 RT 数值路径，但有位等价金标准；先做 ducker 单核最安全）。

### 05-k2 compressor/gate/limiter 的侧链参数 schema 四段近逐字重复 ≈460 行 — [P2] · [架构] · [proven]

- **证据**：① `parameters()` 内的 sidechain spec 块：`compressor.rs:224-266`、`gate.rs:240-287`、`limiter.rs:186-228`（各 ≈44 行，仅 SC_* ID 偏移不同；gate 多插一个 `DUCK` Bool）。② `validate_parameters` 侧链半段：`compressor.rs:556-590`、`gate.rs:713-748`、`limiter.rs:468-502`（各 ≈36 行，逐字同构）：

  ```rust
  for (id, expected) in [
      (Self::SC_SOURCE, ParamDomain::Int { min: 0, max: 2 }),
      (Self::SC_AUDITION, ParamDomain::Bool),
      (Self::SC_HPF_ENABLED, ParamDomain::Bool),
      (Self::SC_LPF_ENABLED, ParamDomain::Bool),
  ] { ... }
  let (freq_min, freq_max) = FREQUENCY_RANGE;
  for (id, (supported_min, supported_max)) in [
      (Self::SC_HPF_FREQ, (freq_min, freq_max)), ...
  ```

  ③ `process()` 离散解码块：`compressor.rs:600-633`、`gate.rs:773-812`、`limiter.rs:512-545`（各 ≈30 行；ducker `ducker.rs:401-419` 是变体，用 `matches!` 而非 `expect` 解码）。④ `resolve_settings` 的 sidechain 重建：`compressor.rs:317-329`、`gate.rs:332-344`、`limiter.rs:269-281`（逐字同）。合计 ≈460 行。
- **问题**：这是 repo 规则 3"并行结构"教训在核内的重现——三个核各自维护同一 schema 的事实副本，一次语义修改（如 SC_LINK 域收紧）要同步 3–4 处；ducker 的 `matches!` 解码与兄弟核的 `expect` 已经出现风格分叉。不改的代价：新增动力学核要再抄 ≈150 行，且漂移概率随核数上升。
- **建议**：在 `builtin/sidechain.rs`（或 `dynamics.rs`）抽三个控制侧函数：`sidechain_specs(first: ParameterId, &SidechainSettings) -> [ParamSpec; 7]`；`validate_sidechain_schema(params, ids: SidechainParamIds) -> Result<(), ProcessorError>`；`decode_sidechain_controls(params, ids) -> SidechainControls`（统一用 `expect`，ducker 顺势对齐）。ID 偏移用入参表达；gate 的 `DUCK` 插位留在 gate 本地拼装。明确不做：不改 17/15/10 个 ID 的公开编号（app 按位置读表，`limiter.rs:99` 注释已冻结）；不合并三个核的 `parameters()` 本体。
- **工作量**：S（<0.5 天）；**风险**：低（纯控制侧，schema 表逐字节可由现有 `parameter_table_publishes_*` 测试锁定）。

### 05-k3 `process_linked` 三胞胎骨架 ≈75 行 ×3，增益数学才是真差异 — [P2] · [架构] · [high-confidence]

- **证据**：帧循环骨架逐段同构：主信号拷贝 + 喂入拷贝（`compressor.rs:428-438` ≡ `gate.rs:581-591` ≡ `limiter.rs:347-357`）、ramp 采样 + `conditioner.frame(...)` 调用（`compressor.rs:439-455` ≡ `gate.rs:592-608` ≡ `limiter.rs:358-374`）、link≥1 快路径 / 撤出链接时的种子拷贝 + `was_linked` 簿记（`compressor.rs:456-483` ≡ `gate.rs:609-639` ≡ `limiter.rs:376-398`，种子拷贝三处逐字）：

  ```rust
  if self.was_linked {
      let seed = self.envelopes[0];
      self.envelopes.fill(seed);
  }
  self.was_linked = false;
  ```

  峰值 fold（`compressor.rs:461-462,486-487` ≡ `gate.rs:616-617,643-644` ≡ `limiter.rs:381-383,402-404`）、gains 回填 + 写回/audition 循环（`compressor.rs:508-518` ≡ `gate.rs:665-675` ≡ `limiter.rs:419-429`）。每核真正的差异只有增益函数调用与 `point.observe` 实参。
- **问题**：≈225 行同构骨架使得"检测先于写回"这一 in-place 正确性约束在三处各自维护；一次传输语义修改（如写回顺序）需三处同改。这与 05-k2 不同：骨架在 RT 路径上，抽象的收益必须对冲位等价风险。
- **建议**：抽**检测前置**而非整个循环：一个 `SidechainDetection<'a>` 状态结构持有 `main_frame`/`side_frame`/gains/`was_linked`，提供 `begin_block(sample_rate)`、`frame(io, frame, side_ramps, controls) -> (DetectorFrame, [f64; N] core_values, link)`，各核在其返回后只写自己的增益段（调用各自的 `*_gain` 与 `point.observe`），最后调用共享的 `commit(io, sc, gains[..])` 完成写回/audition。核数 ×3 是真实多实现压力，不属"单实现抽象"；但**明确不做**：不合并增益数学本身（软膝 dB 律 / open-hold 律 / 即时 attack 律是真差异），不引入每样本动态分发（全部泛型/单态化，与 `linked_io!` 同级）。
- **工作量**：M–L（1–3 天）；**风险**：中（RT 行为；golden（`tests/golden.rs:380-412`）+ 传输对称测试（如 `compressor_sidechain.rs:1013`）覆盖位等价与 in-place 读序，是本项的安全网）。

### 05-k4 三份 sidechain 测试文件各自重建 harness ≈750 行 — [P2] · [测试] · [proven]

- **证据**：`prepared_io` 逐字 ×3：`tests/compressor_sidechain.rs:16-43` ≡ `tests/gate_sidechain.rs:21-48` ≡ `tests/limiter_sidechain.rs:16-43`（28 行 ×3）。`render` ≈165 行 ×3：`compressor_sidechain.rs:601-764`、`gate_sidechain.rs:682-845`、`limiter_sidechain.rs:605-768`——arena 布局、种子写入、`PortAccess` 装配、参数通道提交、`next_segment_end` 分段渲染、读回逐字相同，差异仅 settings/参数表/构造器类型与 compressor 的事件三元组（ramp 恒 0）。小助手：`assert_equal` ×3（`compressor_sidechain.rs:581-593` ≡ `gate_sidechain.rs:661-673` ≡ `limiter_sidechain.rs:584-596`）、`db` ×4（另 `tests/compressor.rs:50-52`）、`close` ×4、`immediate()` ×4、`seeded` ×3、`published_around_the_link_return` ×3、`paired_source_reading` ×2。合计 ≈750 行重复（占三文件 4882 行的 ≈15%）。
- **问题**：harness 修改（如 arena 预算、事件提交断言）要三处同步；`render` 的分段渲染循环是实现最精巧的部分，恰恰复制了三份。文件已 2123 行（gate），继续加场景只会更长（X5 的直接成因之一）。
- **建议**：在同一 `mod tests` 树内建 `src/processor/tests/sidechain_harness.rs`（`pub(super)`）：`prepared_io`、`assert_equal`、`db`/`close`/`seeded` 原样上移；`render` 泛化为 `render_kernel<S, P>(processor, specs, main, side, chunks, in_place, events: &[(ParameterId, u64, ParamValue, u32)], sr)`——把 compressor 的三元组调用方升级为显式 `ramp_frames: 0` 四元组（测试内行为不变）。场景级重复（`the_sidechain_hpf_removes_low_energy_before_detection` ×3 等）先不动：它们的断言值是每核合同，合并会损失可读性。明确不做：不触碰 `tests/common`（分片 04 范围），不为 src 内联测试引入对集成测试的依赖。
- **工作量**：S–M（≈1 天）；**风险**：低（纯测试搬运；以测试全绿为验收）。

### 05-k5 gate.rs 内部"包络跟随 + open/hold 判定"逐字重复 ×2 — [P2] · [可维护] · [proven]

- **证据**：`gate.rs:359-375`（`envelope_gain`）与 `gate.rs:479-495`（`expander_gain`）为同一段 ≈17 行：

  ```rust
  if peak >= envelope.envelope {
      envelope.envelope = smooth(envelope.envelope, peak, attack_ms, sample_rate);
  } else {
      envelope.envelope = smooth(envelope.envelope, peak, release_ms, sample_rate);
  }
  let threshold = db_to_gain(threshold_db);
  if envelope.envelope >= threshold {
      envelope.open = true;
      envelope.hold_elapsed_frames = 0;
  } else if envelope.open { ... hold 递减 ... }
  ```

  两处仅 `sanitize_sample_rate` 的调用时机不同（354 行函数头 vs 470 行）。
- **问题**：检测器状态机是 gate 最敏感的状态；两份副本意味着 hold 语义修改（如 R-cv 类调整）必须双改，`expander.rs` 与 duck 模式都继承这段。文件内重复，无跨核抽象风险。
- **建议**：抽私有 `advance_detector(envelope, peak, threshold_db, attack_ms, release_ms, hold_ms, sr)`，两个增益函数调用之；顺带把 `sanitize_sample_rate` 与 `hold_frames` 计算上移到 block 边界（与 05-k1 合并实施更划算）。明确不做：不动两条路径的目标增益与时间常数选择律（注释 `gate.rs:418-452` 是合同）。
- **工作量**：S；**风险**：低（hard-gate 路径有 golden 锁定）。

### 05-k6 sidechain_alloc 的零分配证据覆盖 5 个动力学核，其余核仅有整图级证据 — [P3] · [测试] · [proven]

- **证据**：`tests/runtime/sidechain_alloc.rs` 覆盖：Compressor（`plain_*:299`、`wired_*:434`、`link_switch:808`）、Gate（`:351,:542,:837,:890` expander/duck）、Limiter（`:393,:632,:865`）、Ducker（`:950,:981`）、Expander（`:1025`），每个用例 `track_heap(|| engine.render(count))` 逐块断言 `(0,0,0)`（`:267-274`）且带行为断言防死核。缺口：Eq/Delay/Pan/Strip/Sum/ChannelMapper/ChannelSplitter 无同级别"带自动化 + 逐块 heap 断言"的核级用例；它们的零分配证据只存在于整图渲染中（`tests/compiler/nodes.rs:25,234` 的 `track_heap(|| compiled.engine.render(4))` 覆盖 Eq/Gate/Limiter/Delay/ChannelMapper/ChannelSplitter/Recorder/Meter；Pan/Bus 在 `compiler/optimization.rs:138`、`optimized_mix.rs:163,246`）。Plugin 由 `runtime/plugin.rs:118`、`plugin_reuse.rs:254`、`plugin_sidechain.rs:178` 覆盖（非 Miri）。
- **问题**：整图断言对"哪个核漏了分配"定位弱；Strip/Mapper 在换宽/换 mode 时的分配风险没有核级证据。漏的代价：未来在这些核加懒分配不会被 CI 拦住。
- **建议**：沿用 `sidechain_alloc.rs` 的 `rig` + `render_and_drain` 范本补 2 个用例：Delay（delay/feedback/mix 自动化跨块）与 Eq（band 参数 ramp + band 使能切换），各自断言行为 + `(0,0,0)`。Strip 属 host 降级路径，可缓。明确不做：不为每个核复制整份 1000 行文件，往现文件追加。
- **工作量**：S；**风险**：低。

### 05-k7 `reconcile_plugin_buses` 以 `Result<(), String>` 作为生产 API 错误 — [P3] · [简洁] · [proven]

- **证据**：`crates/moiren-engine/src/processor/plugin.rs:695-698`：

  ```rust
  pub fn reconcile_plugin_buses(
      scanned: &moiren_plugins::spec::PluginDescriptor,
      instance: &moiren_plugins::spec::PluginDescriptor,
  ) -> Result<(), String> {
  ```

  错误文本由 `mismatch(format!(...))` 拼装（`:699-740`），调用方 `host/preparation.rs:485` 直接下沉为展示消息。同 crate `host.rs:249` 等十余处 `Result<_, String>` 是已知项 X5 的存量。
- **问题**：调用方无法区分"总线不匹配"与其他失败；消息字符串被测试逐句钉死（`plugin.rs:862-912`），改文案即碎测试。控制侧路径，无 RT 影响。
- **建议**：`pub enum PluginBusMismatch { MainInput{..}, MainOutput{..}, AuxBusCount{..}, AuxBusIndex{..}, AuxBusChannels{..} }` + thiserror，`Display` 保留现有文案；测试改断言枚举变体。明确不做：不在本分片清理 host 侧其余 String 错误（属 host 分片）。
- **工作量**：S；**风险**：低。

### 05-k8 写回循环对同一样本的第二次 `io.read` 可用已检测的 `main_frame` 替代 — [P3] · [性能] · [high-confidence]

- **证据**：检测阶段把样本拷入 `main_frame`（`compressor.rs:430-432`），写回阶段再读一次 IO（`compressor.rs:509`）：

  ```rust
  let out = io.read(channel, frame) * self.gains[channel];
  ```

  同款 `gate.rs:666`、`limiter.rs:420`（后者 `io.read(...) * input_gain * gains`）。`main_frame[channel]` 持有同一值（写回发生在同帧检测之后、下一帧检测之前），第二次 read 是纯冗余的一次下标访问 + `to_f64`。
- **问题**：每帧每通道多一次带界检查的读取；更重要的是写回值与检测值出现两个来源，读序耦合（"先检测后写"约束）要靠注释维持。in-place 传输下 `io.read` 读的是即将被覆写的存储，来源统一后该约束自然消失一半。
- **建议**：写回循环改用 `self.main_frame[channel]`；行为位等价（同一 f64 值）。随 05-k3 一并做或单做皆可。明确不做：不动 audition 混合表达式。
- **工作量**：S；**风险**：低（golden + 传输对称测试保护）。

### 05-k9 `dynamics.rs` 模块文档漏列 ducker/expander（注释漂移） — [P3] · [可维护] · [proven]

- **证据**：`crates/moiren-engine/src/processor/builtin/dynamics.rs:1-3`：

  ```rust
  //! Shared support for the fixed-schema float builtin kernels (compressor,
  //! gate, limiter, EQ). Every helper is a pure computation ...
  ```

  实际消费方含 `ducker.rs:5-8`（`resolve_bool`/`validate_sidechain_io`/`sanitize_sample_rate` 等）与经 gate 的 expander；`SidechainSettings` 相关的类型又住在 `sidechain.rs:1-5`（其文档列了 Compressor/Gate/Ducker/Limiter 四家）。
- **问题**：两份模块文档对"谁在共享"给出不一致清单，新核作者无从判断该把 helper 放哪。repo 规则 4：注释解释"为什么"，且不得漂移。
- **建议**：两处文档改为同一份消费方清单（compressor、gate/expander、limiter、ducker、EQ（仅 schema/IO 助手）），或把"哪个 helper 服务谁"收敛到 `dynamics.rs` 一处、`sidechain.rs` 只链接。S；风险低。

### 05-k10 `PluginProcessor::specs` 与 `PluginSettings::specs` 近重复 — [P3] · [简洁] · [proven]

- **证据**：`plugin.rs:72-87`（settings 版，initial 取 `parameter.default`）与 `plugin.rs:361-377`（实例版，initial 取 `initial_values`），两段映射体仅 initial 来源不同。
- **问题**：`ParamDomain`/key 装配逻辑双份；参数表构造规则变化时两处同改。
- **建议**：提私有 `fn parameter_specs(parameters: &[PluginParameterSpec], initial: impl Fn(&PluginParameterSpec, usize) -> f64, id: ProcessorId) -> Vec<ParamSpec>`，两个公开入口调用之。S；风险低（两处输出由既有测试覆盖）。

### 05-k11 `ChannelStrip::process` 每样本 match mode，mode 为块级常量 — [P3] · [性能] · [proven]

- **证据**：`crates/moiren-engine/src/processor/builtin/strip.rs:256-273`：内层逐样本循环里

  ```rust
  let value = match mode {
      ChannelMode::Normal => input.channel(channel)[frame].to_f64(),
      ChannelMode::Swap => input.channel(self.channels - channel - 1)[frame].to_f64(),
      ChannelMode::Solo(selected) => input.channel(selected)[frame].to_f64(),
      ChannelMode::Mono => input.channels().map(...).sum(),
  };
  ```

  `mode` 来自 `params.discrete(Self::MODE)`（块边界生效，`:249-252`），却每 (channel, frame) 分派一次；Mono 分支每样本对全通道做除法求和。
- **问题**：分派可整块提升；Mono 的 `/ channels as f64` 可提为块级倒数乘法（注意：改除为乘非位等价，需 golden 式断言或保留除法）。影响混条节点（常驻节点）的每样本成本。
- **建议**：把 match 提到 frame 循环外，按 mode 走四个专门化通道循环；Mono 保留除法（位等价优先），仅提升不变量。S；风险低。

## 3. 做得好、应保持的

1. **单一检测前端 + 单一通道适配核**：`SidechainConditioner`（`sidechain.rs:211-441`）与 `sidechain_map::adapt_frame`（`sidechain_map.rs:24-44`，模块头明言"the one implementation of that mapping so the rules cannot drift"）把最容易漂移的侧链规则收敛为一处，四个动力学核 + 插件桥全部复用。
2. **`linked_io!` 宏**（`builtin/mod.rs:14-65`）：把双传输分派写成一个展开点，kernel 只实现 `process_linked`，`expect` panic 消息带核名；render 路径零动态分发。
3. **冻结基线双 golden**：`tests/golden_legacy.rs` 内嵌前侧链核的逐字复刻，`tests/golden.rs:380-412` 断言三核在多采样率/多分块下位等价——这是本分片一切 RT 重构可以安全进行的前提，也是 05-k1/k3/k8 的验收工具。
4. **`sidechain_alloc.rs` 的"分配断言 + 行为断言"配对**（文件头 `:1-30` 明言"heap counter alone would pass a dead kernel"）：每个零分配用例都同时钉住该路径的行为效果，是 `moiren-signal` 范本的正确延续。
5. **参数通道与设置的双向锚定**：`resolve_settings` 按具名常量回填（`compressor.rs:295-301` 注释点名防"positional backfill"漂移）、`parameters()` 与 `prepare()` 同源（`:276-293`）、`Eq::state_layout` 把布局指纹随核走（`eq.rs:306-322`）——schema 与核不可漂移的机制是完整的。

## 4. 已知项现状（只写有变化的）

- **X5 巨型内联测试持续增长**：持续。三份 sidechain 测试现合计 4882 行（gate 2123 / limiter 1520 / compressor 1239），compressor.rs 单文件 1430 行（测试段 `:660-1430` ≈771 行）。成因之一是 05-k4 的 harness 三重复制；先做 05-k4 再谈拆分收益最大。
- **engine String 错误变体未完全类型化**：本分片新增一处生产实例证据——`processor/plugin.rs:698`（05-k7）；`host.rs`/`host/signals.rs` 另有十余处 `Result<_, String>`（host 分片范围，此处仅登记）。未类型化状态不变。

## 5. 未覆盖 / 未核实

- `tests/host/recording.rs`（878）、`tests/runtime/{signals.rs 1703, update.rs 1069, swap.rs 818, plugin_reuse_host.rs 758}` 只抽读了头部与 harness 段，未逐行审；它们的 harness 复用判断（复用 `tests/common` / `host/support.rs`）基于抽样而非全量。
- 未运行 `cargo build/test/clippy`（按约束）；所有性能结论为静态路径阅读，无基准数据支撑"每次 powf 约多少纳秒"级别的量化。
- `moiren-plugins` 的 `PluginInstance` trait 契约与 FFI 边界（分片 09）未读，`plugin.rs` 的 SAFETY 论证只核对了 engine 侧假设的完备性，未核对插件侧是否兑现"输出切片独占一次调用"的契约。
- golden 测试在 Miri 下的浮点行为（`assert_equal` 的 `cfg!(miri)` 容差分支）仅从测试注释推断，未复现验证。
- `Strip`/`ChannelStrip` 的实际降级路径在 host/preparation 层，本分片只审了核本体。
