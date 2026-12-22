# Moiren 历史产品需求基线（2026 早期）

> **状态：已冻结的历史文档，非现行功能/排期 truth。** 本文主体写于 2026 早期（原稿最后更新
> 2026-12-11），记录当时的产品需求、边界与原则；文中“当前 / 首阶段 / 已落地 / 规划”等措辞
> 均指写作时点。保留的核心章节为 §1–§4、§9、§14、§19–§20；§5–§8、§12–§13 的保留条目仅作
> 历史需求背景。原 §15–§18（路线图、最高优先级、未决问题、MVP 边界）及 §5.1/§5.7 应用输入与
> 文件播放器、§6.2 Mixer、§7.2 格式、§8.2 时钟、§10–§11 过期后端/自研 VAD 规划已移除
> （章节编号沿用原稿）。
>
> 现行事实与 owner：[README](../README.md)、[docs/TODO.md](TODO.md)、
> [设计 26：USB/IP 传输](designs/26-usbip-transport-scheduling.md)、
> [设计 27：处理节点与侧链](designs/27-processing-node-modeling-and-sidechain.md)、
> [设计 28：媒体播放列表](designs/28-media-playlist.md)。
> 2026-12-07 起正式版虚拟扬声器和虚拟麦克风统一走 USB/IP；自研 ACX 驱动仅研究/探针线，
> 见 [driver/README.md](../driver/README.md)。

---

## 1. 项目概述

### 1.1 项目定位

**Moiren — A real-time audio graph for Windows.**

Moiren 是面向 Windows 11 设计的开源实时音频图系统。它不试图复刻 Voicemeeter，也不直接移植 JACK 或 PipeWire；核心思路是利用 Windows 原生音频能力，从零建立一套可视化、可解释、可自由连接的实时音频路由与处理系统。

Moiren 希望解决一个长期存在的问题：Windows 可以播放、录制、混音，也允许应用选择设备，但缺少一张真正面向用户的“全局音频图”。用户很难直接回答：

```text
某个声音从哪里产生？
        ↓
经过哪些处理？
        ↓
和哪些声音混合？
        ↓
最终送到哪里？
```

Moiren 将这些关系统一表示为 Graph：

```text
Application / Device Input
          ↓
       Routing
          ↓
     DSP
          ↓
         Bus
          ↓
   Physical / Virtual Output
```

### 1.2 核心愿景

长期目标可以概括为四句话：

- 所有声音都可以看见。
- 所有路径都可以解释。
- 所有连接都可以修改。
- 内部逻辑总线无需伪装成 Windows 虚拟声卡。

Moiren 不是“另一个音量混音器”，也不是“很多虚拟 Cable 的管理器”。它应成为 Windows 桌面上统一处理应用流、硬件输入输出、Bus、DSP 与按需虚拟 I/O 的实时音频图。

---

## 2. 产品目标与非目标

### 2.1 产品目标

1. **Graph first**  
   用户直接编辑音频拓扑。Mixer、Routing Matrix 等界面只是同一份 Graph 状态的不同投影。

2. **Bus is not a device**  
   `Game Bus`、`Voice Bus`、`Stream Bus` 等对象默认只存在于 Moiren 内部。只有用户明确执行“Expose to Windows”时，相关信号才成为系统 Endpoint。

3. **Windows-native**  
   围绕 WASAPI、MMDevice、Process Loopback、MMCSS、后续 ASIO / WDK 等 Windows 能力正面设计，而不是套一层 Unix 音频模型。

4. **Realtime first**  
   实时线程不承担动态分配、设备枚举、文件 I/O、阻塞同步、Graph 修改、复杂日志或 UI 工作。

5. **Explainable routing**  
   自动 SRC、格式适配、时钟同步等行为可以自动完成，但不能悄悄发生。用户应能看到发生了什么转换、为什么发生。

6. **Progressive complexity**  
   普通用户可以通过拖线、Bus、音量等直观概念完成日常路由；专业用户可以继续控制采样率、缓冲、独占模式、多通道、时钟、ASIO 等参数。

7. **Native desktop experience**  
   第一版就是完整 GUI 应用，而不是 CLI、SDK 或 Web App。目标包括现代 HiDPI UI、较低空闲内存、快速启动，不依赖 Electron、Chromium、WebView2 或本地 HTTP 服务。

### 2.2 明确非目标

写作时点（2026 早期）不计划：

- 替代 Windows Audio Service；
- 强制所有系统音频都经过 Moiren；
- 首版直接实现内核虚拟声卡驱动；
- 首版完整覆盖 DAW 级工作站功能；
- 为了语言统一而强行使用 Rust 编写 Windows Kernel Audio Driver；
- 将 JACK2 / PipeWire 整体移植到 Windows；

---

## 3. 目标用户与核心场景

### 3.1 普通高级用户

主要包括游戏玩家、主播、录屏用户、Discord / Teams 用户、多设备用户以及希望细分系统声音的人。

典型场景：

```text
Game ─────────────→ Headphones
  └───────────────→ Recorder

Music ────────────→ Speakers

Mic → EQ → Compressor → Voice Bus ─→ Monitor
                         └────→ Virtual Mic → Discord
```

这类用户不应先学习 WDM、KS、MME、Clock Domain、ASIO Buffer、A1/B2/VAIO 等历史术语才能开始使用。

### 3.2 专业音频用户

主要包括 DAW 用户、音乐制作人、录音用户、ASIO 用户与多通道设备用户。

长期需要覆盖：

- ASIO；
- Shared / Exclusive；
- Sample Rate / Buffer Size；
- 多通道与 Channel Mapping；
- 低延迟；
- XRUN / underrun / overrun 诊断；
- 设备占用状态；
- 硬件时钟与 drift；
- 多设备同步。

Moiren 不应粗暴抢占已由 DAW 使用的专业设备。设备状态至少要能表达 `Available / Owned by Moiren / Owned externally / Unavailable` 一类语义。

---

## 4. 产品核心模型

### 4.1 LogicalGraph 是唯一用户可编辑 Graph

当时的正式模型：

```text
LogicalGraph
     │
     │ compile
     ▼
ExecutionPlan
```

`LogicalGraph` 用于：

- GUI 编辑；
- 项目持久化；
- 表达用户语义；
- 设备、Node、Port、Edge 等配置。

`ExecutionPlan` 用于：

- 实时调度；
- buffer binding；
- route binding；
- realtime parameter binding；
- latency metadata；
- format conversion metadata。

Compiler 可以使用临时 IR，但不长期维护第二张“ResolvedGraph / RealtimeGraph”。

### 4.2 Graph Primitive

核心 primitive 只保留：

```text
Node
Port
Edge
```

Bus、Channel Splitter、物理输入输出、应用输入、Recorder、Meter、Analyzer、Virtual Endpoint 等都属于不同 Node 类型，而不是新 Graph primitive。

### 4.3 Port 规则

一个 Port 表达一整条多声道音频流，而不是单独一个声道：

```text
Mono
Stereo
5.1
7.1
7.1.4
Discrete(N)
Custom(...)
```

核心不变量：

```text
Input Port  ← 0..1 Edge
Output Port → 0..N Edges
```

因此：

- fan-out 是 Graph 原生连接能力，不需要 Splitter Node；
- fan-in 由拥有多个 Input Port 的 Node 显式实现；
- 一个 Bus 可以动态增加多个独立 Input Port；
- 每条 Edge 永远连接一对明确 Port。

### 4.4 Graph Cycle

当时要求 LogicalGraph 为 DAG。

```text
LogicalGraph must be a DAG
```

Feedback 暂不通过放宽约束实现。以后如需反馈 DSP，应引入明确的 Delay Boundary、最小延迟与 feedback semantics。

---

## 5. Node 规划（历史背景）

> 历史注记：以下为 2026 早期的节点规划，不是现行节点清单；现行节点与能力见
> [README](../README.md) 与[设计 27](designs/27-processing-node-modeling-and-sidechain.md)。
> 原 5.1（Application Input / Process Loopback 与接管）和 5.7（Audio File Player）规划已移除；
> 现行媒体播放列表见[设计 28](designs/28-media-playlist.md)。

### 5.2 Physical Input Node

负责麦克风、Line In、音频接口等硬件输入。

首阶段：

- WASAPI Capture；
- 多声道描述；
- 设备格式适配；
- 输入 Meter；
- 设备失联与恢复。

后续：

- ASIO input；
- 多设备 clock adaptation；
- 更复杂硬件通道路由。

### 5.3 BusNode

Bus 是内部混音节点，不是 Windows Endpoint。

职责：

- 动态 Input Ports；
- fan-in mixing；
- routing；
- Gain / Pan / Mute；
- outgoing Sends；
- Meter。

示例：

```text
Game ─────→ Input 0 ┐
Music ────→ Input 1 ├→ [Stream Bus] ─→ Output
Mic ──────→ Input 2 ┘
```

Bus 后续可以导出到 Windows，但“导出”是独立系统集成功能，不改变 Bus 本身语义。

### 5.4 Channel Splitter 与 Channel Mapper

Channel Splitter 接收一路多声道流，将每个输入声道按顺序映射到独立的单声道输出。Channel Mapper 在单个输出流内重排或混合声道。两者均在 Routing 分组。处理器链用图中的独立 DSP 节点和连线表达。

### 5.5 Output Node

物理输出必须通过显式 Output Node 表达，不在任意 Node / Bus 属性里暗藏“输出设备”。

这样 Graph 可以直接回答“声音最终去了哪里”。

Output Node 需要逐步支持：

- 设备选择；
- WASAPI Shared / Exclusive；
- Hardware Sample Rate；
- Buffer / Period；
- 多声道；
- Clock Role；
- Device availability；
- 后续 ASIO output。

### 5.6 Utility / Recorder / Meter / Analyzer

规划中的辅助节点：

- Recorder；
- Meter；
- Spectrum Analyzer；
- Channel Mapper 与 Channel Splitter；
- Resampler / Format Adapter（多数情况下由 Compiler 隐式插入并在 UI 暴露诊断）；
- 后续其它 Utility。

---

## 6. Routing 与 Mixer 需求（历史背景）

> 历史注记：原 6.2 Mixer View 规划已移除；现行 Mixer 见 [README](../README.md) 与
> [设计 27](designs/27-processing-node-modeling-and-sidechain.md)。

### 6.1 Edge / Send

Edge 除 topology 外允许携带轻量 Send 参数：

```text
SendParameters
├─ tap: Pre-Fader | Post-Fader
├─ gain
├─ pan
└─ mute
```

默认：

```text
tap = Post-Fader
```

所有 outgoing Edge 地位相同，不存在特殊 `Main Output`。

对于具有 `Routable` 能力的 Node：

```text
Node processing result
        │
        ├── Pre-Fader Tap
        │
        ▼
       Gain
        ↓
       Pan
        │
        └── Post-Fader Tap
```

Send 参数调整属于实时参数变化，不应触发整图重新编译。

### 6.3 Routing Matrix

作为中后期 UI，为大规模路由提供紧凑视图。它必须编辑同一份 LogicalGraph / Edge 数据，不建立独立状态。

---

## 7. DSP 与格式处理（历史背景）

> 历史注记：原 7.2 Processing Sample Format 定案已移除；现行 Engine 处理精度（f32/f64）与
> 节点能力见 [README](../README.md)。

### 7.1 内置 DSP

建议按实际需求逐步加入：

- Gain；
- Pan；
- Mute；
- Channel Mixer / Mapper；
- EQ；
- Gate；
- Compressor；
- Limiter；
- Delay；
- Resampler；
- Meter；
- Spectrum Analyzer。

不要求 MVP 一次完成全部 DSP。早期优先做验证 Graph、buffer、实时参数与节点调度所需最小集合。

### 7.3 Format Conversion

兼容转换允许自动执行，例如：

```text
44.1 kHz → SRC → 48 kHz
```

但必须可见：

- Graph Edge / Node 状态标记；
- Inspector 中显示输入、输出格式；
- 解释由谁插入何种 converter。

存在明显语义损失的 channel conversion，例如 `5.1 → stereo`，默认不应悄悄完成。用户必须明确选择 Downmix / Channel Mapper 策略。

---

## 8. Processing Sample Rate 与时钟（历史背景）

> 历史注记：原 8.2 Clock 模型候选已移除；现行时钟与托管路由见
> [设计 14](designs/14-managed-routing-low-latency.md) 与 [README](../README.md)。

### 8.1 Processing Sample Rate

用户侧名称统一为：

```text
Processing Sample Rate
Processing SR
```

模式：

- `Auto`：跟随 Master Device；
- `Manual`：使用用户指定 SR，设备边界执行 SRC。

---

## 9. 实时引擎约束

### 9.1 RT Thread 禁止项

实时路径原则上禁止：

- 动态内存分配 / free / resize；
- 阻塞 Mutex；
- 文件 I/O；
- 设备枚举；
- Graph mutation；
- 同步 IPC；
- UI callback；
- 复杂日志格式化；
- 不可预测长耗时操作。

### 9.2 Buffer 模型

当时的已收敛方案：

```text
ExecutionPlan
└── BufferArena<S>
    ├── BufferSlot<S>
    │   └── Box<[S]>  // planar: ch0 | ch1 | ...
    ├── BufferSlot<S>
    └── ...
```

所有权：

```text
ExecutionPlan
    owns BufferArena
        owns BufferSlot[]
            owns audio memory

AudioBlock / AudioBlockMut
    only borrow
```

要求：

- BufferSlot 在 prepare 后尺寸冻结；
- RT 中 0 allocation / 0 free / 0 resize；
- 每个 Slot 使用 planar 连续布局；
- Port 不等于物理 Buffer；
- BufferPlanner 根据 logical signal lifetime 复用 Slot；
- fan-out 应尽量 zero-copy；
- 支持安全条件下 in-place processing；
- Send gain / pan 可以融合进 Bus accumulation；
- Ring Buffer 与普通 working BufferSlot 使用不同数据结构。

### 9.3 Processor I/O

Processor 不直接获得 `&mut BufferArena`。

目标结构：

```text
ExecutionPlan
      ↓
Executor
      ↓
ProcessIo
      ↓
Processor
```

多 Slot borrow 如确实需要 `unsafe`，应只存在于经过验证的 Buffer Resolver 小边界内。Processor、DSP 与绝大多数代码保持 safe Rust。

### 9.4 Block Size

仍待最终验证：

- 跟随设备 callback frame count；
- 固定 quantum；
- Variable Block Engine。

当时偏向 Variable Block：

```text
process(frames)
1 <= frames <= MAX_BLOCK_SIZE
```

但正式决定前必须同时验证 WASAPI Shared / Exclusive、ASIO、CLAP/VST3 block 约束、buffer planner 与 latency。

---

## 10. Windows 音频后端规划（已移除）

早期按 WASAPI P0、ASIO P1/P2、MME/DirectSound/KS 兼容层排期的规划已过时，不再保留。
现行后端能力见 [README](../README.md) 与
[Windows 音频后端说明](../crates/moiren-windows-audio/README.md)。

---

## 11. 虚拟音频设备与系统集成（历史注记）

### 11.1 核心原则（保留）

Virtual Endpoint 是 Graph 的导出机制，不是 Graph 本身。

```text
Voice Bus
   ↓
Expose to Windows
   ↓
Moiren Voice
   ↓
Discord / OBS / Game
```

取消 expose 后，对应 Endpoint 应可以消失，避免长期堆积十几个固定虚拟设备。

### 11.2–11.3 早期 VAD 规划（已移除）

早期“首版不开发 VAD”、自研 ACX VAD 与 VAD ASIO 接口的规划已过时并移除。
2026-12-07 决议：正式版虚拟扬声器和虚拟麦克风统一走 USB/IP；自研 ACX 驱动不随正式版分发、
不作为运行时后备，仅保留研究/探针线（[driver/README.md](../driver/README.md)）。
决议见 [docs/TODO.md](TODO.md) 的 2026-12-07 条目；USB/IP 传输设计见
[设计 26](designs/26-usbip-transport-scheduling.md)。

---

## 12. GUI 功能规划（历史背景）

> 历史注记：以下为 2026 早期的界面规划，不代表现行界面；现行界面见 [README](../README.md)、
> [设计 27](designs/27-processing-node-modeling-and-sidechain.md) 与
> [设计 28](designs/28-media-playlist.md)。原 12.6 File Player 编辑器规划已移除。

### 12.1 Graph View — P0

核心界面，需要支持：

- 创建 / 删除 Node；
- 拖拽连接 Port；
- fan-out；
- Bus 动态输入；
- 选中 Edge 修改 Send 参数；
- Node Inspector；
- 转换 / 错误 / 设备异常状态可视化；
- 基本 Meter；
- 保存与恢复 Graph。

Graph 始终是 canonical topology。

### 12.2 Mixer View — P1

用于快速批量调节：

- Meter；
- Gain；
- Pan；
- Mute；
- Sends。

不折叠 DSP 链，不成为另一份状态。

### 12.3 DSP 编辑

在 Graph 中连接独立 DSP 节点，在 Inspector 中编辑所选节点的参数。

### 12.4 Device Manager — P1

统一查看和配置：

- WASAPI devices；
- 后续 ASIO；
- Shared / Exclusive；
- Sample Rate；
- Buffer / Period；
- Channel Layout；
- Clock Role；
- Latency；
- Device ownership / availability；
- 后续 Virtual Endpoints。

### 12.5 Routing Matrix — P2

面向复杂场景提供大规模连接总览与快速编辑。

---

## 13. 状态、配置与持久化（历史背景）

> 历史注记：以下为 2026 早期的持久化需求；现行工程格式与媒体播放列表见
> [README](../README.md) 与[设计 28](designs/28-media-playlist.md)。

### 13.1 Project / Graph State

需要持久化：

- Node 与 Port；
- Edge；
- Send parameters；
- Bus 配置；
- 各 DSP 节点的配置；
- Output / Input 设备绑定；
- Processing SR；
- UI 布局中真正影响工作流的必要状态。

### 13.2 已移除的处理器机架

旧项目若含 Rack 节点则不再受支持，不提供迁移。

### 13.3 Scene / Profile

早期产品规划中已列入需求，但具体语义尚未收敛。

后续需要区分：

- `Scene`：一组实时参数 / routing 状态；
- `Profile / Project`：完整 Graph 与设备配置。

在数据模型明确前，不应让这两个概念互相覆盖。

---

## 14. 非功能需求

### 14.1 性能

目标：

- 低延迟；
- 低 jitter；
- RT thread 零动态分配；
- 充分利用 zero-copy / in-place；
- 多个 Port 不线性增加无意义 buffer；
- 默认处理精度 `f32`；
- 多声道和多设备场景保持可预测资源开销。

首轮性能指标暂不写死具体毫秒或内存数字，应先建立 benchmark 与 profiler 基线。

### 14.2 稳定性

至少需要覆盖：

- 设备热插拔；
- 应用退出 / 重启；
- 默认设备变化；
- Endpoint 不可用；
- Exclusive 设备被占用；
- Processor 失败；
- Graph compile 失败时继续运行旧 ExecutionPlan；
- 后续插件 crash isolation。

### 14.3 可诊断性

用户和开发者应能看到：

- Graph compile error；
- cycle；
- format mismatch；
- 自动 SRC；
- channel mismatch；
- device unavailable；
- xruns / underruns / overruns；
- latency；
- clock drift；
- 当前 active ExecutionPlan / revision（开发模式）。

---

## 15–18. 已移除的早期规划

原稿的 §15 分阶段功能路线图（M0–M5）、§16 最高优先级开发清单、§17 未决问题与 §18 MVP 功能边界建议已过时，随本次冻结移除。现行功能、能力和工作队列以 [README](../README.md)、[docs/TODO.md](TODO.md)、[设计 26](designs/26-usbip-transport-scheduling.md)、[设计 27](designs/27-processing-node-modeling-and-sidechain.md) 与 [设计 28](designs/28-media-playlist.md) 为准。

---

## 19. 核心验收原则

任何新功能进入稳定版本前，都应至少满足以下原则：

1. **路由可解释**：用户能指出声音来源、路径、处理与去向。
2. **Graph 唯一真相源**：其它视图不能建立第二份拓扑状态。
3. **RT 安全**：实时路径无动态分配、无阻塞 I/O、无不可控同步。
4. **错误可恢复**：Graph compile 失败不能直接摧毁当前正常播放。
5. **隐式转换可见**：自动完成不等于偷偷完成。
6. **设备不是 Bus**：内部结构不污染 Windows Endpoint 列表。
7. **复杂度渐进**：简单任务不要求理解专业音频术语。
8. **专业能力不被阉割**：高级模式仍可控制格式、通道、时钟、缓冲与独占行为。

---

## 20. 一句话项目定义

**Moiren 是一个为 Windows 11 从零设计的开源实时音频图系统：它将应用音频、硬件 I/O、Bus、DSP、Mixer 与按需虚拟 Endpoint 统一进一张可视化 Graph，同时以实时安全、低延迟、可解释路由和专业音频兼容为底层约束。**
