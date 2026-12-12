# 插件总线探测：VST3 Aux 总线 / CLAP 端口 / VST2 引脚（设计 27 S0）

日期：2026-12-10。设计 27 在实现多总线宿主（[计划 §4.2](../../designs/27-processing-node-modeling-and-sidechain.md)）之前，用真实插件核实三条假设 A-1 / A-2 / A-3。探测代码（`moiren-plugins` 的 `examples/probe.rs` 与各格式的只读诊断模块）随本记录所在的 PR 入库；其中 CLAP 激活扩展 id 在评审修复轮改为官方 1.2.10 的 `clap.audio-ports-activation/2`，夹具重测读数不变。原始日志留在本地不入库，本记录只保存整理后的表格，它是本次探测唯一的入库证据。

## 目的与范围

- 计划 §4.2 的实现依赖三条必须先用真实插件核实的假设：**A-1**（目标 VST3 的 Aux 输入总线默认排列非空，或可经 `setBusArrangements` 协商为主总线排列）、**A-2**（目标 VST2 引脚属性可读，且能按 `VST_PIN_IS_STEREO` 分组）、**A-3**（CLAP 主端口在 index 0）。
- 范围是**只读诊断**：探测例程只枚举总线、端口与引脚，不激活、不渲染、不改任何宿主行为。结论只覆盖样本插件（FabFilter 一家 + 自建夹具），不外推到所有第三方插件。

## 方法

- 命令：`cargo run -p moiren-plugins --example probe -- --buses <目录>`（`--buses` 为 S0 专用探测模式，跳过渲染；S4 之后由正式总线发现替换）。
- 每个插件单独进程，`timeout 120` 秒；全部探测 exit 0。插件逐一放入独立目录再传入，保证一个进程只见到一个插件。
- 三格式的诊断路径：
  - **VST3**：枚举 `getBusCount` / `getBusInfo` 两个方向的音频总线（类型、名称、声道数、default_active、排列 `getBusArrangement`）；仅当存在排列为空的 Aux 输入总线时做一次性 `setBusArrangements` 协商实验并重枚举。生命周期到 `initialize` 为止，不 `setupProcessing`、不激活。
  - **VST2**：读效果头部 `num_inputs` / `num_outputs`，再逐引脚 `effGetInputProperties` / `effGetOutputProperties`（label、flags、arrangement_type）。不激活、不渲染。
  - **CLAP**：加载模块 → 创建插件 → init → 查询 `clap.audio-ports` 与激活扩展（正式 id `clap.audio-ports-activation/2`）→ 两个方向 `count` / `get` 并记录 main 标记的首个下标；插件从不 activate。
- 样本：VST3 11 个、VST2 12 个（均 FabFilter，含 `(SC)` 变体与 One / Simplon 对照）；CLAP 仅有自建增益夹具（rustc 现编 cdylib 走真实加载路径），第三方 CLAP 未实测。

## 结果

### VST3（11 个，逐插件独立进程）

| 插件 | Main 输入 | Main 输出 | Aux 输入总线数 | Aux 默认排列/声道 | Aux default_active | 协商 | Aux 输出总线数 |
|---|---|---|---|---|---|---|---|
| Pro-C 2 | 2ch (stereo) | 2ch | 1（"Stereo Side Chain"） | 0x3 (stereo) / 2 | true | 未触发 | 0 |
| Pro-G | 2ch | 2ch | 1（"Stereo Side Chain"） | 0x3 (stereo) / 2 | true | 未触发 | 0 |
| Pro-L 2 | 2ch | 2ch | 1（"Stereo Side Chain"） | 0x3 (stereo) / 2 | true | 未触发 | 0 |
| Pro-MB | 2ch | 2ch | 1（"Stereo Side Chain"） | 0x3 (stereo) / 2 | true | 未触发 | 0 |
| Pro-Q 3 | 2ch | 2ch | 1（"Stereo Side Chain"） | 0x3 (stereo) / 2 | true | 未触发 | 0 |
| Pro-Q 4 | 2ch | 2ch | 1（"Stereo Side Chain"） | 0x3 (stereo) / 2 | true | 未触发 | 0 |
| Pro-DS | 2ch | 2ch | 1（"Stereo Side Chain"） | 0x3 (stereo) / 2 | true | 未触发 | 0 |
| Saturn 2 | 2ch | 2ch | 1（"Stereo Side Chain"） | 0x3 (stereo) / 2 | true | 未触发 | 0 |
| Timeless 3 | 2ch | 2ch | 1（"Stereo Side Chain"） | 0x3 (stereo) / 2 | true | 未触发 | 0 |
| Volcano 3 | 2ch | 2ch | 1（"Stereo Side Chain"） | 0x3 (stereo) / 2 | true | 未触发 | 0 |
| Pro-R 2 | 2ch | 2ch | **0（无 Aux 输入总线）** | — | — | 未触发 | 0 |

全部插件的输出侧都只有一条 Main 总线（"Stereo Out"，2ch，0x3，default_active=true）。「未触发」指样本内没有排列为空的 Aux 输入总线，协商实验按触发条件跳过；协商前后总线表逐行相同。

### VST2（12 个，逐插件独立进程）

引脚查询全部 `query=1`（插件填了结构体）；`arrangement_type` 全系 `0x1`（kSpeakerArrStereo）；每个引脚 `active=true`；stereo 引脚 flags `0x3`（ACTIVE|STEREO），配对第二引脚 `0x1`（ACTIVE）；全系不填 shortLabel。第一轮日志以十进制打印该值（`arrangement=1`），修复轮起改十六进制，数值不变。

| 插件 | numInputs | numOutputs | 输入引脚 label / flags（按 index） | 按 VST_PIN_IS_STEREO 分组 | R-q 判定 |
|---|---|---|---|---|---|
| Pro-C 2 | 4 | 2 | 0/1 `Stereo Input`，2/3 `Stereo Side Chain`；0x3/0x1 | 是（偶数 index 带标记） | 命中 → Sidechain（SC） |
| Pro-G | 4 | 2 | 同 Pro-C 2 | 是 | 命中 → SC |
| Pro-L 2 | 4 | 2 | 同 Pro-C 2 | 是 | 命中 → SC |
| Pro-MB | 4 | 2 | 同 Pro-C 2 | 是 | 命中 → SC |
| Pro-Q 3 | 4 | 2 | 同 Pro-C 2 | 是 | 命中 → SC |
| Pro-DS | 4 | 2 | 同 Pro-C 2 | 是 | 命中 → SC |
| Timeless 2 | 2 | 2 | 0/1 `Stereo Input` | 是 | 无额外输入 |
| Timeless 2 (SC) | 4 | 2 | 同 Pro-C 2 | 是 | 命中 → SC |
| Volcano 2 | 2 | 2 | 0/1 `Stereo Input` | 是 | 无额外输入 |
| Volcano 2 (SC) | 4 | 2 | 同 Pro-C 2 | 是 | 命中 → SC |
| One（合成器对照） | 0 | 2 | 无输入引脚；输出 `Stereo Out` | —（无输入） | — |
| Simplon（对照） | 2 | 2 | 0/1 `Stereo Input` | 是 | 无额外输入 |

label 均为原文照抄（含空格、Title Case）。`(SC)` 文件名后缀与 4 入形态一致对应：非 SC 变体 2 入、SC 变体 4 入。R-q 规则见「结论」；命中判据：组内首个引脚 label 去空格转小写后含 `sidechain`（`Stereo Side Chain` → `stereosidechain`）。

### CLAP（仅自建夹具；第三方 CLAP 未实测）

夹具（自建增益插件，走真实加载 → 创建 → init → 枚举 → 销毁路径）的端口报告：

- `audio-ports extension: yes`；`audio-ports-activation extension: no`（夹具未实现该扩展；查询用官方 id `clap.audio-ports-activation/2`，2026-12-11 修复轮重测，读数不变）。
- `port in[0] id=1 main=true ch=2 type=stereo flags=0x1`；`port out[0] id=2 main=true`（同参数，name 为空、in_place_pair=0）。
- `main flag index: in 0, out 0`——主端口恰在 index 0，与官方规定一致。

同一日志的 VST2 段是夹具（dispatcher 未实现引脚 opcode）：4 个引脚全部 `query=0`、字段零值——「dispatcher 返回 0 = 插件没填」的负路径得到验证。

**第三方 CLAP 未实测**（本机没有安装）：A-3 的插件侧证据限于官方头文件规定 + 自有夹具，真机验证转入计划 §6.2 验收矩阵。

## 结论

- **A-1 成立（第一析取支）**：10 个带 Aux 输入总线的 VST3 插件，Aux 默认排列一律非空（0x3 stereo、2 声道）且 `default_active=true`（10/10）；协商支零实测（样本内无空排列 Aux）。S4 以「默认排列 + Aux 常开」为主路径，协商只作兜底保留，不得作为前提。附带事实：插件请求宿主默认激活侧链总线，而当前宿主路径停用全部非 Main 总线，两者相反——支持 §4.2「已暴露 Aux 一律常开」。无 Aux 总线的插件（Pro-R 2）按既有条款不暴露侧链。
- **A-2 成立**：12/12 插件引脚属性可读，8 个带额外输入的插件全部能按 `VST_PIN_IS_STEREO` 干净分组（每对首引脚带标记、无反例）；FabFilter 额外输入引脚 label 原文为 `Stereo Side Chain`（主输入 `Stereo Input`、输出 `Stereo Out`）。
- **A-3 成立（证据限于规范 + 夹具）**：官方 `audio-ports.h`（CLAP 1.2.10）明文 main port 必须在 index 0；夹具吻合。第三方 CLAP 未实测，转用户真机验收（§6.2）。

对计划的影响（已按裁决回写计划）：

1. §4.2 假设块改为「S0 已实测确认（2026-12-10）」，本记录为其证据。
2. §4.2.3 的协商路径降级为兜底，不再作为前提。
3. **R-q（VST2 标签规则，取代 §7 待定项）**：VST2 额外输入按 `VST_PIN_IS_STEREO` 分组后，组内首个引脚 `label` 去掉空格并转小写，包含 `sidechain` 则该总线角色记为 `Sidechain`（UI 标 `SC`），否则记为 `Aux`（UI 标 `AUX`）；标签读不到或为空一律 `Aux`。只影响标签与角色，不影响音频。只收录有实测证据的关键词（`side chain` / `sidechain`）；`key` 之类字样无样本支撑，不收录。
4. CLAP 激活扩展的正式 id 是 `clap.audio-ports-activation/2`（CLAP 1.2.10），S4 端口停用按此查询。
5. A-3 的第三方插件验证转入 §6.2 真机验收矩阵。

## 局限

- 样本只有 FabFilter 一家（VST3 11 个、VST2 12 个）；其他厂商未测，结论不外推。
- `setBusArrangements` 协商支零实测：其真实返回行为没有数据。
- 第三方 CLAP 缺失：A-3 只有规范与夹具证据。
- `initial_delay` 是激活前读数（探测生命周期止于 open + 采样率/块大小设置，未调 mainsChanged/startProcess）：Pro-L 2 = 3115、Pro-MB = 960、Pro-DS = 720，其余 0。与宿主激活后读数语义不同，仅供参考。
- 探测在「初始化后、激活前」状态读取总线排列；`getBusArrangement` 调用失败与真空排列在探测输出上同值（本样本所有调用成功，未触发该歧义）。
