# 处理节点重新建模与侧链（Sidechain）架构计划

> 状态：已实施（2026-12-12，基线 `main @ 3ee39f14`；2026-12-26 S3c-3 收尾与 S5 文档收口完成）：S0、S1、S2、S3a、S3b、S3c-1、S3c-2、S3c-3 与 S4a–S4c 已落地，补齐 Compressor / Gate / Limiter / Expander 的 Inspector 侧链分组（三态检测源、External 未连线提示、只读有效来源、试听、HPF / LPF、Stereo Link）、Gate 的 Duck 开关、四类卡片试听徽标与 Plugin `SC` / `AUX` 总线摘要；S5 验收矩阵已迁入 [docs/validation/sidechain.md](../validation/sidechain.md)，已合入部分 2026-12-25（基线 `main @ 606dd2a8`）实机验收通过，S3c-3 新增 UI 控件待合入后真机复验\
> 范围：`moiren-core`、`moiren-plugins`、`moiren-engine`、`moiren-app`（含内置动力学处理器、第三方 VST3 / CLAP / VST2 插件与全视图 UI）

**v2 修订记录（2026-12-10，依审计反馈）**

1. **切片改为纵向**：端口模型的“机制”与“激活”分离。原 Slice 1 单独落地会让带动力学节点的图 prepare 失败、旧工程与 autosave 被拒（`validate_linked_io` 要求恰好 1 个输入；`project/graph.rs` 校验 `input_count`）。
2. **原位折叠优化移出本期**（原 §4.3.1.2）：编译器只对 `transport_interchangeable()` 为真的内核折叠，本期会加侧链口的处理器都不满足。
3. **取消 B 类插件的 `FollowConnection` 模式**与 `aux_bus_activation` 设置。
4. **热切换补上 `reservation.rs` 触点**，并校准“GUI 窗口被关闭”的表述。
5. **补全缺口**：CLAP 额外输出端口、VST2 端口角色、描述符与实例对账、声道适配单一实现、有效侧链来源观测、DSP 规格与默认值。
6. **内置状态统一的方向修正**：Gate / Limiter 学习 Compressor；Compressor 收编进 `BuiltinState` 不在本期。
7. **验证命令改为真实存在的设施**；新增 S0 探测、风险与回退、与在途工作线的关系。
8. **同日用户批注**：Limiter 不新增 Output Ceiling（D-5）；侧链语义色采用新的专用颜色（D-6）；`node-card-redesign` 按弃用处理，`media-playlist` 可并行；VST2 标签问题补充说明。

**实施记录（2026-12-12）**

- 已合并：S0 #252、S1 #251、S2 #254、S3a #256、S3b #265、S3c-1 #267、S3c-2 #271、S4a #257、S4b #261、S4c #264；本设计随 #250 入库。全部切片合并后的 main 为 `3ee39f14`。
- S3c-3（#272）只合并了公共分段控件（任务 41）与有效检测源观测的应用层接入（任务 44a）；Inspector 侧链面板（任务 42）、试听徽标（任务 43）与有效来源只读显示（任务 44b）未做，退出条件未满足。
- 未做项的登记与证据见 [docs/TODO.md](../TODO.md) 的 2026-12-12 侧链条目；S5 的 §6.2 真机验收矩阵已迁入 [docs/validation/sidechain.md](../validation/sidechain.md)，已合入部分 2026-12-25 实机验收通过，其余条目待验。

**2026-12-22 更新注记**

- **Ducker Inspector** 已有 Audition、HPF / LPF 开关与频率、Stereo Link 等侧链控件（`ui/inspector/node_inspector/ducker.rs`）；这缩小了 2026-12-12“Inspector 侧链面板未做”的范围，且只覆盖 Ducker。Ducker 没有检测源三态选择。
- **有效来源** 已随 `DynamicsPoint.source` 用于工作点与 Inspector GR 条的着色（外部来源用侧链色）；服务层的 `SignalTopics::node_effective_sources` 仍没有 UI 消费者，文字来源显示未做。
- **Compressor / Gate / Limiter / Expander** 仍无 Inspector 侧链面板、文字来源显示与试听徽标；S3c-3 验收未达成。登记见 [docs/TODO.md](../TODO.md) 的 2026-12-12 侧链条目。

**2026-12-25 更新注记**

- §6.2 真机验收矩阵迁入 [docs/validation/sidechain.md](../validation/sidechain.md)（本节保留指针）；已并入 main 的部分于 2026-12-25（基线 `main @ 606dd2a8`）实机验收通过：端口绘制与连线、Ducker Inspector 侧链控件、第三方插件侧链等。随 S3c-3 的 Inspector UI（Compressor / Gate / Limiter / Expander 的侧链面板、文字有效来源显示与试听徽标）与需第三方 CLAP 的条目仍待验；S3c-3 收口在途，结果记录见上述验收文件。

**2026-12-25 更新注记（S3c-3 收尾）**

- 四类动力学节点（Compressor / Gate / Expander / Limiter）的 Inspector 新增默认展开的「侧链」分组：检测源 `Auto` / `Internal` / `External`（公共 `SegmentedControl`）、`External` 未连线弱提示、只读「有效来源」（新监控层 `monitoring::EffectiveSources` 按可见节点订阅 `SignalTopics::node_effective_sources`，陈旧与会话栅栏同 `NodeReductions`，经 `ObservationSnapshot.effective_source` 进入检查器缓存键）、试听、HPF / LPF 开关与旋钮、Stereo Link；Ducker 的共享开关与旋钮助手迁入同一模块（`Dial::DuckerSidechain` 泛化为 `Dial::Sidechain(NodeId, DynamicsProcessor, SidechainDial)`，Ducker 的元素 id 保持不变）。
- Gate 的 Duck（反转）开关经 `GraphEdit::SetGateDuck` 下发（服务层已映射到 `Gate::DUCK` 实时参数并持久化到 `GateSettings.duck`）。
- 卡片试听徽标：`CanvasNode.audition_sidechain` 由 `GraphNodeState::sidechain(kind)` 投影，`card.rs::rail_status` 覆盖四类卡片；世界缓存以 `GraphSnapshot` 的 Arc 身份为键，切换试听即重投影。
- Plugin Inspector 在可用分配块下列出描述符声明的侧链 / Aux 输入总线（`presentation::plugins::aux_input_summary`：名称、`SC` / `AUX`、原生声道数）。
- 本次只做了静态精读与 `rustfmt`，编译 / clippy / 测试由协调器统一串行执行；§6.2 真机验收仍未做。

---

## 1. 背景与现状诊断

引入侧链（Sidechain）不是“在某几个节点上多加一个输入口”的局部补丁，而是暴露了现有处理节点与端口模型在七处的结构性局限。以下现状均已对照 `main @ 05f6d6cd` 核对。

1. **端口缺乏语义与宽度策略（`moiren-core`）**  
   [model.rs](../../crates/moiren-core/src/graph/model.rs) 中 `Port` 仅有 `id`、`channels`、`role: Input | Output`；[graph.rs](../../crates/moiren-core/src/graph.rs) 靠零散特判处理 `Bus`（`add_input_port` / `remove_input_port` / `validate`）、`ChannelSplitter`（`port_width`）与 `ChannelMapper`（`create_channel_mapper` / `set_node_channels` / `validate`），其余处理节点一律 1 入 1 出且强等宽（`check_edge`，`graph.rs:348`）。`NodeKind::Plugin` 无法按绑定的插件动态暴露侧链输入。

2. **第三方插件被扁平化为单一等宽总线（`moiren-plugins`）**  
   - [spec.rs](../../crates/moiren-plugins/src/spec.rs) 仅记录标量 `input_channels` / `output_channels`，`effect_bus_width()` 强制 `input == output`。
   - **VST3**（[vst3/mod.rs](../../crates/moiren-plugins/src/vst3/mod.rs)）：实例化时显式停用全部非 Main 音频总线（`:1281-1297`），`ProcessData.num_inputs` / `num_outputs` 写死为 `1`（`:1573-1579`）。扫描路径不实例化组件，只报立体声默认值（`:2014-2028`），总线信息只能来自沙箱探测到的实例。`setBusArrangements` 与 `activateBus` 已在 [abi.rs](../../crates/moiren-plugins/src/vst3/abi.rs) 的 vtable 中（`:349-488`）并有槽位数断言（`:908-929`），无需补全；缺的是 `BUS_TYPE_AUX`、`BUS_FLAG_DEFAULT_ACTIVE` 与 `SpeakerArrangement` 常量。
   - **CLAP**（[clap/mod.rs](../../crates/moiren-plugins/src/clap/mod.rs)）：`main_bus_widths` 只取首个带 `CLAP_AUDIO_PORT_IS_MAIN` 的端口（`:710-737`），没有任何端口带标记时得到 `(0, 0)` 并被判 `NoAudioPorts`；`ClapProcess.audio_inputs_count` / `audio_outputs_count` 写死为 `1`（`:839-840`）。
   - **VST2**（[vst2/mod.rs](../../crates/moiren-plugins/src/vst2/mod.rs)）：`numInputs != numOutputs` 的插件在实例化时被关闭并返回 `PluginError::NoAudioPorts`（`:432-442`），经典的 `4in / 2out`、`3in / 2out`、`2in / 1out` 侧链效果器全部无法加载；ABI 中没有 `effGetInputProperties` 与 `VstPinProperties`。

3. **编译器对全部输入端口一视同仁（`moiren-engine::compiler`）**  
   [plan.rs](../../crates/moiren-engine/src/compiler/plan.rs)（`:321-377`）对每个输入端口（含未连接）都分配槽位并加入 `reads`，未连接端口得到持久全零静音槽。对侧链端口，未连线必须明确区分于“连接了静音信号”。  
   存储优化器只对 `transport_interchangeable()` 为真的内核做原位折叠（[plan.rs:434](../../crates/moiren-engine/src/compiler/plan.rs#L434)），目前只有 Eq / Gain / Pan 满足；Compressor / Gate / Limiter 用默认 `false`，`PluginProcessor` 显式返回 `false`。因此 [storage.rs](../../crates/moiren-engine/src/compiler/storage.rs) 的折叠逻辑不在本期改动范围。底层 [buffer.rs](../../crates/moiren-engine/src/buffer.rs) 已支持 `InPlace` 主对与额外只读输入共存（[tests/buffer/mod.rs:198](../../crates/moiren-engine/tests/buffer/mod.rs#L198)）。

4. **运行时热切换阻断侧链热插拔（`moiren-engine::runtime`）**  
   复用判定有三处相关：宿主在 [updates.rs](../../crates/moiren-engine/src/host/supervisor/updates.rs)（`:268-300`）按“节点未变且 `NodeConfig::same_structure` 成立”决定是否预约复用；[swap.rs:725-732](../../crates/moiren-engine/src/runtime/swap.rs#L725) 要求 `a.io == b.io`；[reservation.rs:21-27](../../crates/moiren-engine/src/runtime/swap/reservation.rs#L21) 的 `ReservedProcessor::validate_io` 做全量 IO 结构相等比较。侧链插拔会改变 `PreparedIo` 的输入数，后两处都会拒绝复用，处理器被迫重建。  
   重建的代价需准确表述：音频实例重建时，[win/mod.rs:537-549](../../crates/desktop/moiren-plugin-host/src/win/mod.rs#L537) 已会把新 controller 挂回原窗口；丢失的是插件原生视图状态与 DSP 内部状态（包络、滤波器、尾音），窗口本身不关。

5. **内置动力学处理器检测源单一且控制单薄（`moiren-engine`）**  
   三个处理器分别位于 `compressor.rs` / `gate.rs` / `limiter.rs`，[dynamics.rs](../../crates/moiren-engine/src/processor/builtin/dynamics.rs) 只放共享辅助，其中 `validate_linked_io`（`:139`）要求恰好 1 个输入。检测器是全声道取最大值的单联动峰值检测，没有侧链源切换、试听、侧链滤波或链接比例。

6. **内置状态的两套建模中，债在 `BuiltinState` 一侧（`moiren-app`）**  
   `Compressor` 独立挂在 `GraphNodeState.compressor`（[app-model/graph.rs:24](../../crates/app/moiren-app-model/src/graph.rs#L24)）是**有意为之**：[preparation.rs:372-376](../../crates/app/moiren-service/src/service/graph/preparation.rs#L372) 的注释写明其目的是让参数编辑不改变 `NodeConfig`。Gate / Limiter / Eq 走 `BuiltinState`，把完整设置烤进 `NodeConfig`，参数一改 `same_structure` 就不成立，下一次结构重建会丢失处理器状态。

7. **应用层普遍按 `node.inputs()` 泛型枚举，持久化严格校验端口数（`moiren-app`）**  
   卡片高度与端口锚点（[graph_canvas.rs:205-209, 420](../../crates/moiren-app/src/ui/pages/graph/graph_canvas.rs#L205)、[layout.rs:231-243](../../crates/moiren-app/src/ui/pages/graph/graph_canvas/layout.rs#L231)）、Matrix 列（[matrix.rs:44](../../crates/moiren-app/src/ui/pages/matrix.rs#L44)）、Inspector 端口行（[node_inspector.rs:315-340](../../crates/moiren-app/src/ui/inspector/node_inspector.rs#L315)）、Mixer 输入上限与 `lowest_free_input`（[routing.rs:256, 931-945](../../crates/moiren-app/src/ui/pages/mixer/routing.rs#L931)）都会把新增端口当作普通输入；body drop 取离光标最近的输入端口（[frame.rs](../../crates/moiren-app/src/ui/pages/graph/graph_canvas/frame.rs) 的 `connection_candidate`）。[project/graph.rs:404-413](../../crates/app/moiren-project/src/graph.rs#L404) 校验 `input_count`，被拒的 autosave 只打印一行即被丢弃（[storage.rs:112-122](../../crates/app/moiren-project/src/storage.rs#L112)）。

**与在途工作线的关系**

- `feat/node-card-redesign` 有 2 个未合并提交，改的正是本计划要动的 `card.rs` / `layout.rs` / `frame.rs` / `graph_canvas.rs`。2026-12-10 用户确认该线按弃用处理，暂不清理；本计划以 main 现行节点卡片为基线（未定稿之处也在这个基线上优化），不等待该线。
- `feat/media-playlist` 新增 `NodeKind` 必然修改端口布局函数，与本计划 S1 重写的是同一处。2026-12-10 用户确认两条线可以并行：冲突点是编译强制触点，后合并的一方机械 rebase（在对方的布局函数里补上自己的变体）。
- 2026-12-10 审计 L-1 已把 `vst3/mod.rs`（2035 行）列为待拍板拆分项；本计划的新逻辑放进新模块，不增加该文件体量。

因此，本计划采用**自底向上统一重新建模**，打通“核心端口语义 → 第三方插件多总线 ABI → 引擎编译与零中断热切换 → 内置 FabFilter 风格侧链动力学 → 全视图 UI 与持久化兼容”，但按纵向切片落地（§5）：任何改变节点端口布局的 PR 都必须同时带上引擎校验、持久化兼容与 UI 处理。

---

## 2. 设计裁决

### 2.1 用户裁决

| 编号 | 日期 | 裁决结论 |
|---|---|---|
| D-1 | 2026-12-10 | **侧链允许任意非零声道数接入**：例如单声道人声/底鼓可直接接入立体声压缩器或插件的侧链端口，无需手插 `ChannelMapper`；主音频端口（`Main`）继续严格执行等宽校验，不做隐式声道转换。 |
| D-2 | 2026-12-10 | **侧链端口固定可见**：支持侧链的处理节点直接在边缘固定展示侧链三角端口，拖线即用；第三方 `Plugin` 节点按其扫描/实例真实声明的侧链总线暴露端口。 |
| D-3 | 2026-12-10 | **全范围实施，以第三方插件（VST3 / CLAP / VST2）为重头戏**：同时重构内置 `Compressor`、`Gate`、`Limiter` 以及第三方插件多总线支持。 |
| D-4 | 2026-12-10 | **内置动力学侧链对齐 FabFilter 家族（Pro-C 2 / Pro-G / Pro-L 2）**：提供内部/外部侧链源切换、侧链试听（Audition）、侧链高通/低通滤波（HPF/LPF，Compressor 可选扩展中频侧链 Bell）、立体声链接（Stereo Link）及门限扩展比/拐点增强。 |
| D-5 | 2026-12-10 | **Limiter 不新增独立的 Output Ceiling**：现有 `Threshold` 即上限。 |
| D-6 | 2026-12-10 | **侧链语义色采用新的专用颜色**：不复用现有的琥珀、青、红等语义色。具体色相建议见 §4.5.4。 |

### 2.2 v2 依审计反馈采纳的修订

> 2026-12-10 用户指示按审计反馈更新计划。以下各项采用审计给出的推荐做法，开工前可单独调整；推迟或放弃的项记录理由，不静默删除。

| 编号 | 修订内容 | 取代或来源 |
|---|---|---|
| R-1 | 切片改为纵向，端口模型的“机制”与“激活”分离；激活 PR 必须同时带上引擎校验、持久化兼容与 UI 处理 | 原 Slice 1–7 |
| R-2 | 原位折叠优化移出本期（deferred：本期没有受益的处理器） | 原 §4.3.1.2 |
| R-3 | 不做 B 类插件的 `FollowConnection` 模式与 `aux_bus_activation` 设置（wontfix，残余风险见 §8） | 原 §4.2.3 |
| R-4 | 侧链源采用 `Auto / Internal / External` 三态，默认 `Auto`；有效来源作为引擎观测发布 | 原 §7 问题 1 |
| R-5 | Compressor 侧链滤波首版只做 HPF + LPF，Mid Bell 后置 | 原 §7 问题 2 |
| R-6 | 声道适配只有一个实现，规则收敛为四条 | 原 §4.3.3 |
| R-7 | Gate / Limiter 改走 Compressor 的“静态默认配置 + DesiredParameter”模式；Compressor 收编进 `BuiltinState` 不在本期 | 原 §4.5.1 |
| R-8 | VST2 额外输入默认 `Aux`；引脚标签命中侧链字样的记为 `Sidechain`、显示 `SC`（R-q，依据 S0 实测）。额外输入仍可连线，不宣称是侧链；“不伪造端口”的承诺对 VST2 明确例外 | 原 §4.2.5 |
| R-9 | CLAP 以 index 0 为主端口；全部已声明的输出端口都提供缓冲 | 原 §4.2.4 |
| R-10 | 描述符是逻辑端口的事实源，实例不符走类型化故障；加载工程时对账 | 新增 |

---

## 3. 用户可见行为与产品边界

### 3.1 Graph 画布与端口交互

- **端口形状语义**：
  - `Main` 输入/输出沿用现有灰色圆环（已连接时圆心带点）。
  - `Sidechain` 输入在节点左边缘绘制**指向节点内部的等腰小三角形**（描边与圆环共用令牌，已连接时内部实心填充），内侧标签显示 `SC`（连线后显示实际接入声道如 `SC · 1ch` 或悬停 Tooltip 完整展示）。VST2 未经确认的剩余输入按 R-8 标 `AUX`。
- **拖拽连线规则**：
  - 端口命中优先（保持现状）。
  - 拖拽到节点本体（body drop）时：`Bus` 保持新增混音输入；其余节点只考虑 `Main` 输入，**永不自动落入侧链端口**。只有显式拖到侧链三角端口上才连入侧链，避免误连。现状是“离光标最近的输入端口”（design 18 A2），需随本计划修订。
  - 从任意输出端口拖向侧链三角端口时，只要不构成环路（DAG）即判定为 `Valid`（已有连线时为 `Displacing`），不受源输出声道数限制。
  - 环路检测同样覆盖侧链边：从节点下游回连至自身或上游的侧链端口会被 DAG 拒绝。
  - 拖拽幽灵模板的端口数与真实卡片一致（现状写死 1 个输入，[graph_canvas_view.rs:491-494, 555](../../crates/moiren-app/src/ui/pages/graph/graph_canvas_view.rs#L491)）。
- **卡片信息密度约束**（遵循 [FRONTEND.md](../../FRONTEND.md) 与 [docs/TODO.md](../TODO.md) 决议）：
  - 维持“每卡 ≤ 1 个主控 + 只读观测”的轻卡片原则，不在节点卡片上堆叠侧链旋钮；全部侧链参数放在右侧 Inspector。
  - 当节点开启侧链试听（`Audition`）时，在卡片标题或观测区显示醒目的状态徽标（`SC 试听` 文字加已登记的耳机图标），避免用户误以为音频变薄是主通路故障。徽标与侧链端口的已连接态共用侧链专用色（D-6，见 §4.5.4）。

### 3.2 Mixer / Matrix / Inspector 统一表达

- **Mixer Inputs**：真实入边列表按端口语义标注来源去向，侧链入边显式带 `SC` 标签，与主输入及 Bus 混音输入清晰区分。输入弹层与 `lowest_free_input` 不把侧链端口当作普通空闲输入。
- **Matrix**：带侧链的节点在目标列中将 `Main` 与 `SC` 呈现为可区分的独立目标端口（带 `SC` 标记），支持直接在矩阵中建立/断开侧链发送并调节发送增益/声像/Pre-Post Fader。
- **Node Inspector**：
  - 端口段清晰标注端口角色（`主输入` / `侧链输入` / `主输出`）与当前连入声道数。
  - 内置 `Compressor` / `Gate` / `Limiter` 新增可折叠的 `侧链（Sidechain）` 分组，对齐 FabFilter 交互逻辑（见 §4.4）。
  - `Plugin` 节点展示插件声明的总线摘要（主总线宽度、侧链总线名称与原生声道数、当前连接状态），当更换插件导致侧链能力消失且已有连线时，明确提示或按确认规则处理。

### 3.3 真实状态契约（Truthful State）

- 严禁把“未连接外部侧链时的静音缓冲”冒充为有效外部信号。
- 第三方插件是否展示侧链端口，完全由真实扫描/实例总线元数据决定，不为无侧链总线的插件伪造端口。**例外（R-8）**：VST2 没有总线语义，剩余输入无法可靠区分侧链与多声道输入，默认标 `AUX`，不宣称是侧链。
- 侧链发送依然是标准 `Edge`：拥有独立的 `SendParams`（增益、声像、静音、Pre/Post Fader），用户可在连线 Inspector 或 Mixer Sends 中单独调节送入侧链的电平与取样点（例如 Pre-Fader 推子前侧链闪避）。单声道侧链发送的声像在引擎侧不生效（[send.rs:114-116](../../crates/moiren-engine/src/compiler/send.rs#L114)），UI 不为它展示可调的声像控件。
- **有效侧链来源是运行事实**：`Auto` 实际解析为内部还是外部由引擎观测提供（§4.4.1），UI 不得从候选图推导；`External` 且未连线时显示弱提示“未连接外部侧链，当前检测静音”。
- **描述符是逻辑真相（R-10）**：实例的总线布局与描述符不一致时按类型化故障报告（§4.5.2），不静默降级。

### 3.4 本期非目标与未来演进预留

以下能力不在本期实施；数据模型为其预留扩展空间，不产生返工：

- 乐器插件（Synth，0 主输入 / N 输出）与非等宽主总线效果器（如 1in / 2out 立体声化插件）。
- 插件多路辅助输出（Multi-Out Aux Outputs，数据结构中预留 `aux_outputs` 元数据但不暴露为额外图端口）。
- 动态 EQ（对标 FabFilter Pro-Q 3/4 的逐频段动态增益与外部侧链频谱叠加）：待 `Eq` 升级动态段时，只需在 `NodeKind::Eq` 的声明式端口布局中启用 `Sidechain` 端口并复用共享 `SidechainConditioner` 即可。
- MIDI / Note 触发侧链。

以下为 v2 明确移出本期、已推迟或放弃的项：

- **编译器原位折叠优化**（R-2）。
- **B 类插件的 `FollowConnection` 兼容模式**（R-3）。
- **Compressor 收编进 `BuiltinState`**（R-7）。
- **Compressor 侧链 Mid Bell**（R-5）与 Limiter lookahead。

---

## 4. 分层重新建模方案

### 4.1 逻辑拓扑层（`moiren-core`）

核心目标：将端口从“匿名同宽通道数组”升级为“带语义、带宽度策略的一等模型”，并彻底消除 `graph.rs` 里对特殊节点类型的硬编码分支。

#### 4.1.1 端口与布局数据模型（`crates/moiren-core/src/graph/model.rs`）

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PortRole {
    Input,
    Output,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PortKind {
    #[default]
    Main,
    Sidechain,
    // 预留：未来多路辅助输入/输出（如 Aux）
}

/// 端口对声道数的约束策略，也是端口宽度的唯一事实源。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelConstraint {
    /// 必须严格匹配该声道数（所有 Main 输入/输出、Bus、Splitter、Mapper）。
    Exact(usize),
    /// 接受任意非零声道数（Sidechain 端口）。`nominal` 为插件声明或节点参考声道数，
    /// 恒为非零，仅作展示与默认适配提示，不限制上游连线的声道数。
    Any { nominal: usize },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Port {
    pub(super) id: PortId,
    pub(super) role: PortRole,
    pub(super) kind: PortKind,
    pub(super) constraint: ChannelConstraint,
}
```

> 实施细节：`Port` 不再持有独立的 `channels` 字段，`port.channels()` 由 `constraint` 派生（`Exact(n)` 为 `n`，`Any { nominal }` 为 `nominal`），调用面保持不变；`validate()` 现有的“`channels == 0` 非法”规则继续成立。`LogicalGraph` 提供 `incoming_channels(port_id) -> Option<usize>` 查询真实连入边的声道数，避免调用方把 `nominal` 误当成实际连入流宽度。

#### 4.1.2 声明式节点端口布局

`NodeKind` 保持闭合枚举（遵守 [architecture.md](../development/architecture.md) 决议），将 `initial_ports` + `port_width` 替换为统一的布局描述：

- `Source`：`[]` → `[Main(Exact(ch))]`
- `Sink`：`[Main(Exact(ch))]` → `[]`
- `Bus`：`dynamic_inputs(Main(Exact(ch)))` → `[Main(Exact(ch))]`
- `ChannelSplitter`：`[Main(Exact(ch))]` → `[Main(Exact(1)); ch]`
- `ChannelMapper`：`[Main(Exact(in_ch))]` → `[Main(Exact(out_ch))]`
- **`Compressor` / `Gate` / `Limiter`**：`[Main(Exact(ch)), Sidechain(Any { nominal: ch })]` → `[Main(Exact(ch))]`。**该布局在 S3c-1 才启用；S1 落地时三类节点保持 `[Main(Exact(ch))]` 不变。**
- **`Plugin`**：默认创建为 `[Main(Exact(ch))]` → `[Main(Exact(ch))]`；绑定具体插件后，通过受控拓扑原语同步为 `[Main(Exact(ch)), Sidechain(Any { nominal }) × N]`，每条 `aux_inputs` 总线对应一个侧链端口（N ≥ 1，数据模型支持多侧链；本期真机验收只覆盖单侧链插件）。
- 其余节点（`Gain`、`Pan`、`Eq`、`Delay`、`Recorder`、`Meter`、`SpectrumAnalyzer`）：`[Main(Exact(ch))]` → `[Main(Exact(ch))]`。

[architecture.md](../development/architecture.md) 的 NodeKind checklist 同步更新：第 1 条的 `initial_ports(channels)` 改为新的布局函数名。

#### 4.1.3 连接、调整宽度与插件端口同步契约（`crates/moiren-core/src/graph.rs`）

- **`check_edge(src, dst, params, dst_occupied)`**：
  - `src.role == Output && dst.role == Input`
  - 宽度判定：
    - 若 `dst.constraint == ChannelConstraint::Exact(n)`：要求 `src.channels == n`。
    - 若 `dst.constraint == ChannelConstraint::Any { .. }`：只要 `src.channels > 0` 即通过。
  - 每个输入端口最多 1 条入边；全图保持 DAG（含侧链边）。
- **`set_node_channels(node_id, new_channels)`**：
  - 仅检查节点上 `ChannelConstraint::Exact(_)` 端口关联的边是否会失配（`StrandedEdges`）。
  - `ChannelConstraint::Any`（侧链）端口上已连接的边**不受主声道数变化影响**，不会被误判为 stranded；若其 `nominal` 跟随主声道（内置动力学节点），同步更新 `nominal` 即可，端口 ID 和已有侧链连线完全保留。
- **`sync_plugin_ports(node_id, main_channels, sidechain_nominals: &[usize])`**（`NodeKind::Plugin` 专用受控原语）：
  - 校验仅允许 `NodeKind::Plugin` 调用。
  - 若已有连线会因主通道变宽或移除多余侧链端口而悬空，返回 `GraphError::StrandedEdges`（原子失败，不留半状态）；调用方（`moiren-app` 组合编辑）决定先断开不再存在的侧链边还是阻止替换。
  - 若旧插件与新插件均具备侧链端口，**原地保留对应侧链 `PortId` 与已有连线**，仅更新其 `nominal` 声道提示。
- **`LogicalGraph::validate()`**：对全部节点校验端口顺序、角色与约束，并复核边合法性。`NodeKind::Plugin` 的端口数在 core 内不可知，只校验结构良构：端口 0 必为 `Main(Exact(ch))`，其余必为 `Sidechain(Any)`。

---

### 4.2 第三方插件多总线模型与三格式 ABI 重构（`moiren-plugins`）

这是本次重构的**核心重点**。`moiren-plugins` 保持叶子 crate 定位（不依赖 `moiren-core` / `moiren-engine`）。

> 本节原有三项依赖真实插件的假设，已由 S0 探测实测确认（2026-12-10，记录见[插件总线探测](../experiments/windows/2026-12-10-plugin-bus-probe.md)）：
>
> - **A-1（已确认，第一析取支）**：目标 VST3 插件的 Aux 输入总线默认排列非空，或可经 `setBusArrangements` 协商为主总线排列。实测 10/10 带 Aux 输入总线的样本默认排列非空（stereo 2 声道）且 `default_active=true`；协商支零实测，只作兜底保留，不得作为前提。
> - **A-2（已确认）**：目标 VST2 插件的引脚属性（`effGetInputProperties`）可读，且能据 `VST_PIN_IS_STEREO` 分组。实测 12/12 可读、按立体声对分组干净；FabFilter 额外输入引脚 label 原文为 `Stereo Side Chain`。
> - **A-3（规范 + 夹具确认）**：目标 CLAP 插件的端口 0 即主端口（官方 `audio-ports.h` 规定 main port 必须在 index 0）。证据限于官方规范与自有夹具，第三方 CLAP 待用户真机验收（§6.2）。

#### 4.2.1 统一总线描述符（`crates/moiren-plugins/src/spec.rs`）

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PluginBusRole {
    Main,
    Sidechain,
    Aux,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginAudioBus {
    /// 格式原生索引（VST3/CLAP 为 bus index；VST2 为起始通道偏移）。
    pub index: u32,
    pub name: String,
    pub channels: u32,
    pub role: PluginBusRole,
    /// VST3 `kDefaultActive` 等；用于宿主诊断与激活策略。
    #[serde(default)]
    pub default_active: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginBusLayout {
    pub main_input_channels: u32,
    pub main_output_channels: u32,
    #[serde(default)]
    pub aux_inputs: Vec<PluginAudioBus>,
    #[serde(default)]
    pub aux_outputs: Vec<PluginAudioBus>,
}
```

- `PluginDescriptor` 新增 `#[serde(default)] pub buses: PluginBusLayout`（并同步填充 `input_channels` / `output_channels` 为主总线宽度，或彻底迁移为 `buses` 单一事实源并提供 `main_input_channels()` / `sidechain_inputs()` 方法，避免两份字段漂移）。
- `effect_bus_width()` 判定改为基于**主输入/主输出总线**是否非零且等宽，不再因为存在额外输入总线（尤其是 VST2 的 `4in / 2out`）而拒绝插件。
- 总线角色：VST3 / CLAP 的非主输入总线记为 `Sidechain`；VST2 剩余输入默认记为 `Aux`（R-8）。

#### 4.2.2 零分配多总线 RT 处理契约（`crates/moiren-plugins/src/instance.rs`）

将 `PluginInstance::process` 升级为显式多总线视图，保持 100% 栈上传递、零堆分配：

```rust
pub struct PluginAuxInput<'a> {
    /// 与 `PluginBusLayout::aux_inputs` 对应的逻辑序号。
    pub bus_index: usize,
    /// 长度等于该总线声明的 `channels`；已由适配层完成声道适配与 f32 转换。
    pub channels: &'a [&'a [f32]],
    /// `false` 表示逻辑图未连接该侧链端口，缓冲区内容为全零，后端需置位静音/常量掩码。
    pub connected: bool,
}

pub struct PluginProcessAudio<'a> {
    pub main_inputs: &'a [&'a [f32]],
    pub main_outputs: &'a mut [&'a mut [f32]],
    pub aux_inputs: &'a [PluginAuxInput<'a>],
}
```

同时 `PluginInstance::process(&mut self, audio: PluginProcessAudio<'_>, events: &[PluginParamEvent]) -> Result<(), PluginProcessError>` 统一驱动 VST3 / CLAP / VST2 与 `HostedPluginAudio`。

签名变更的同一提交内机械更新全部调用点（`moiren-engine` 的 `processor/plugin.rs` 与 `moiren-app` 的 `HostedPluginAudio`），保证工作区始终可编译。

#### 4.2.3 VST3 后端重构（`crates/moiren-plugins/src/vst3/`）

1. **ABI 增量（`vst3/abi.rs`）**：
   - 增加 `BUS_TYPE_AUX: i32 = 1`、`BUS_FLAG_DEFAULT_ACTIVE: u32 = 1 << 0` 与标准 `SpeakerArrangement` 位掩码（`K_SPEAKER_M` / `K_SPEAKER_STEREO` / 多声道通用掩码）。
   - `setBusArrangements` 与 `activateBus` 已在 vtable 中并有槽位数断言，不改。
2. **总线发现与分类**（新模块 `vst3/buses.rs`，不增加 `vst3/mod.rs` 体量）：
   - 遍历 `IComponent::getBusCount(MEDIA_TYPE_AUDIO, BUS_DIRECTION_INPUT/OUTPUT)`：
     - 首个 `BUS_TYPE_MAIN` 为主输入/输出总线；
     - 所有 `BUS_TYPE_AUX` 输入总线收集进 `aux_inputs`（保留原始 `bus_index`、`name`、`channel_count`、`default_active`）。S0 实测目标插件默认排列非空且默认激活，协商仅为兜底，不作为主路径；默认排列为空（0 声道）的总线先尝试 `setBusArrangements` 协商为主总线排列，协商后仍为 0 的不暴露（A-1）；
     - `BUS_TYPE_AUX` 输出总线仅记录元数据进 `aux_outputs` 并显式保持未激活（`activateBus(..., 0)`）。
3. **总线激活与 `ProcessData` 构造**：
   - **已暴露的 Aux 输入总线一律常开**：在 `setActive(true)` 前对每条已暴露的 Aux 输入总线调用 `IComponent::activateBus(MEDIA_TYPE_AUDIO, BUS_DIRECTION_INPUT, raw_idx, 1)`，必要时先完成 `setBusArrangements` 协商。
   - **`Vst3Audio` 预分配完整多总线表**：
     - `input_buses: Box<[AudioBusBuffers]>` 长度等于插件声明的音频输入总线总数 `total_in_buses`；
     - `input_ptrs: Box<[*mut f32]>` 连续平铺所有已激活输入总线的通道指针，每个 `AudioBusBuffers.channel_buffers32` 指向自己的固定切片偏移；
     - `ProcessData.num_inputs = total_in_buses as i32`。
   - **静音标记（`silence_flags`）**：
     - 当 `aux.connected == false` 时，宿主传入预分配零缓冲，并设置 `silence_flags = silence_mask(bus_channels)`（低 `ch` 位全 1，最多 64 位），让插件在 RT 层明确感知无外部输入信号。
     - 当 `aux.connected == true` 时，`silence_flags = 0`。
4. **兼容边界**：
   - 带内部 `Int / Ext` 开关的插件（FabFilter 全系、多数现代商业插件）：Aux 常开加未连线置 `silence_flags`，即可在插拔侧链线时**零音频中断、不重建实例**。
   - 依赖“总线停用”才退回内部检测的插件（纯靠 `activateBus(false)` 判断，无内部开关）：**不在本期支持范围**（R-3）。不提供 `FollowConnection` 开关，理由是该模式下“保留旧 controller 挂新音频实例”不可行：controller 与 audio 共享同一个 `Arc<Core>`，参数队列绑定其上，实际只能走现有的重建路径，而现有重建路径不需要新代码。
   - 残余风险：这类插件在 Aux 常开且未连线时可能不压缩。真机验收若发现具体插件异常，按描述符级数据登记该插件后再立项，不新增用户设置。

#### 4.2.4 CLAP 后端重构（`crates/moiren-plugins/src/clap/`）

1. **多端口探测**：
   - 遍历 `ClapAudioPorts::count(plugin, true/false)`：**index 0 为主端口**（官方 `audio-ports.h`：main port must be at index 0）。带 `CLAP_AUDIO_PORT_IS_MAIN` 标记的端口若不在 index 0，记日志但仍以 index 0 为准（A-3）。
   - 其余输入端口（`is_input == true` 且 index ≥ 1）全部收集进 `aux_inputs`（读取 `name`、`channel_count`、`port_type`）。
2. **缓冲与 `ClapProcess` 构造**：
   - 官方 `process.h` 要求传入的音频缓冲数量等于 `clap_plugin_audio_ports->count()`。`ClapAudio` 预分配 `input_buffers` 与 `output_buffers`（长度分别等于插件声明的输入、输出端口数）及平铺的指针表；
   - `ClapProcess.audio_inputs_count` / `audio_outputs_count` 取各自缓冲长度（修正原先写死 `1` 的问题）；
   - 额外的输出端口每块清零后传入，输出丢弃；未实现 `CLAP_EXT_AUDIO_PORTS_ACTIVATION`（`clap.audio-ports-activation/2`，官方 1.2.10 正式 id）的插件不能停用端口，宿主必须为全部已声明端口提供缓冲；
   - 未连接的侧链端口填零并设置 `constant_mask = silence_mask(channel_count)`；已连接时 `constant_mask = 0`。
3. **副作用**：此前因无端口带 main 标记而被判 `NoAudioPorts` 的 CLAP 插件将变为可用，验收矩阵需覆盖（§6.2）。

#### 4.2.5 VST2 后端重构（`crates/moiren-plugins/src/vst2/`）

1. **ABI 增量（`vst2/abi.rs`）**：
   - 补全 `EFF_GET_INPUT_PROPERTIES = 33` 与 `VstPinProperties` 结构体（含 `label: [c_char; 64]`、`flags: i32`、`arrangement_type: i32`、`short_label: [c_char; 8]`、`future: [u8; 48]`，常量 `VST_PIN_IS_ACTIVE = 1 << 0`、`VST_PIN_IS_STEREO = 1 << 1`）。
2. **多输入拆分规则**：
   - 当 `num_outputs > 0 && num_inputs >= num_outputs`：
     - `0..num_outputs` 为主输入总线（保证主输入与主输出等宽）；
     - 若 `num_inputs > num_outputs`：剩余输入 `num_outputs..num_inputs` 记为 `Aux` 总线（R-8）。能读到 `VstPinProperties` 时按 `VST_PIN_IS_STEREO` 分组，名称取自组内首个引脚的 `label`；读不到或标签为空时整体作为一条总线，名称回退为 `Aux`；
     - `Vst2Audio.input_ptrs` 长度等于 `effect.num_inputs`，未映射到任何总线的多余通道永远绑定到预分配的静态只读零缓冲，保证 `processReplacing` 收到的指针数组长度严格等于 `effect.num_inputs`。
3. **RT 零分配 `processReplacing`**：每次 `process` 按总线映射写入主输入与 Aux 输入指针（未连接的 Aux 指向预分配静音平面）。
4. **标签问题（R-8）**：VST2 插件只报告“几入、几出”两个数字，没有总线信息。宿主按惯例把 `0..num_outputs` 当主输入，其余当额外输入，但无法知道额外输入是不是侧链：FabFilter Pro-C 2 的 VST2 版多出的两路确实是侧链，而一个 6 入 2 出的环绕下混插件多出的四路与侧链无关。因此 VST2 的额外输入一律标为 `AUX`：可以连线，音频行为与侧链端口完全相同，只是不叫 `SC`。唯一的线索是引脚标签（`VstPinProperties.label`，由插件作者自愿填写，可能为空或只是 `Input 3`）。是否增加一条“标签含 sidechain、key 等字样时显示为 `SC`”的规则，由 S0 探测到的 FabFilter 引脚标签决定（§7）；该选择只影响标签文字，不影响音频。S0 已实测（2026-12-10，见[插件总线探测](../experiments/windows/2026-12-10-plugin-bus-probe.md)）：FabFilter 额外输入引脚 label 原文为 `Stereo Side Chain`，据此落地 R-q 规则——额外输入按 `VST_PIN_IS_STEREO` 分组后，取组内首个引脚的 `label`，去掉空格并转小写，包含 `sidechain` 则该总线角色记为 `Sidechain`、UI 标 `SC`，否则记为 `Aux`、UI 标 `AUX`；标签读不到或为空一律 `Aux`。只收录有实测证据的关键词（`side chain` / `sidechain`），`key` 等字样无样本支撑、不收录；该规则只影响标签与角色，不影响音频。

#### 4.2.6 扫描器、缓存与交叉 FFI 测试

- [sandbox.rs](../../crates/moiren-plugins/src/sandbox.rs)：`merge_probe` 完整透传 `live.buses`（含所有 `aux_inputs`），并同步更新钉住“哪些字段取自实例”的 `probe_merges_only_live_capability_fields`。
- [tests/fixtures/gain_plugin.rs](../../crates/moiren-plugins/tests/fixtures/gain_plugin.rs)：新增一个三格式同源的 **Sidechain Modulator / Ducker 测试插件**（VST3: Main 2ch + Aux 2ch；CLAP: Main 2ch + Sidechain 2ch；VST2: 4in / 2out），测试输出幅度受侧链信号实时调制、未连线时仅按主信号直通。
- **零分配证据**：`moiren-plugins` 目前没有任何分配计数设施。在 `tests/plugin_ffi.rs` 的测试二进制内新增线程局部分配计数器（镜像 `moiren-engine/tests/runtime/allocation.rs`），只统计宿主侧分配；测试插件自身链接独立的 std，其内部分配不在宿主责任范围内。
- **缓存版本**：`PluginDescriptor` 的序列化形状一变，[plugin_cache.rs](../../crates/app/moiren-service/src/service/plugin_cache.rs) 的 `CACHE_VERSION` 就在**同一个 PR** 内从 `4` 升到 `5`（旧缓存自动失效重扫），并更新 `missing_corrupt_and_obsolete_versions_are_empty` 覆盖版本 4。

---

### 4.3 引擎编译、热切换与插件桥接（`moiren-engine`）

#### 4.3.1 编译器降低：未连接端口语义（`compiler/plan.rs`）

- 遍历 `node.inputs()` 时检查 `port.kind()`：
  - `PortKind::Main` 且无入边：沿用现状，分配持久全零静音槽位并加入 `reads`。
  - `PortKind::Sidechain` 且无入边：**不分配静音槽位、不加入 `reads`**（仅当有入边时才生成 Send op 并将 `(port_index, slot)` 加入 `reads`）。
- **重要边界**：侧链输入边走标准 `Send` processor（含独立的 `gain`、`pan`、`mute`、`PreFader / PostFader` 取样点），与普通边完全一致。
- 若某 `PortId` 挂了 `input_observers`（用于调试或观测），仍为其提供实际槽位（未连线时指向静音槽位，不污染处理器的侧链连接判定）。
- **原位折叠不在本期（R-2）**：`storage.rs` 的折叠门与 `prepare_operations` 的 `PortAccess` 发射均不改。编译器只对 `transport_interchangeable()` 为真的内核折叠，Compressor / Gate / Limiter / PluginProcessor 都不满足，本期没有处理器能走到“原位主对加侧链读”这条路径。§4.4.2 需要的“`InPlace` 传输下读取侧链”是 buffer 层既有能力，由处理器级测试覆盖。

#### 4.3.2 零中断侧链热插拔（`runtime/swap.rs`、`runtime/swap/reservation.rs`、`host/supervisor/updates.rs`）

解决侧链插拔导致处理器被迫重建的问题。在 `RtProcessor` 新增控制侧声明方法（默认 `false`）：

```rust
/// 当节点除主 IO 外的可选辅助输入（如侧链端口）连接态或声道数变化时，
/// 是否允许跨 PlanSwap 直接迁移本处理器实例与内部状态。
/// 若返回 `true`，宿主仍会先用新 `PreparedIo` 调 `validate_io` 验证合法性，
/// 并且主输入/主输出端口布局与 `state_layout()` 仍必须严格一致。
fn supports_dynamic_sidechain_io(&self) -> bool {
    false
}
```

该标志由 `PlanSnapshot::capture` 记入 `ProcessorSchema`，并区分主端口签名（`main_io`）与完整 IO 签名（`io`）。放宽点共三处，缺一则候选计划在编译或发布阶段被拒：

1. [swap.rs](../../crates/moiren-engine/src/runtime/swap.rs) 的 `prepare_reuse`：标志为 `false` 时沿用 `a.io == b.io` 严格相等；为 `true` 时要求 `a.main_io == b.main_io`（`transport_interchangeable` 内核的 Separate / InPlace 差异已在捕获期归一化），并确认新 plan 编译时已通过 `validate_io(&new_io)`。
2. [reservation.rs](../../crates/moiren-engine/src/runtime/swap/reservation.rs) 的 `ReservedProcessor::validate_io`：它是复用节点在候选计划编译期的替身，同样按标志放宽为只比较主端口。
3. [updates.rs](../../crates/moiren-engine/src/host/supervisor/updates.rs) 的预约条件无需改动（侧链插拔不改变节点与 `NodeConfig`），但补用例钉住“侧链连上、断开、换声道数后节点相等且 `same_structure` 成立”。

`Compressor`、`Gate`、`Limiter`（S3a 起）与 `PluginProcessor`（S4b 起）均返回 `true`。

**效果**：在音频实时播放、用户正打开着 FabFilter Pro-C 2 原生 GUI 窗口的同时，在画布上给它连上 1ch 侧链、改连 2ch 侧链、或拔掉侧链线：`EngineHost` 经 `PlanSwap` 在块边界移交同一个处理器实例，不重置滤波器/包络状态、不重启插件、不重建插件原生视图。

#### 4.3.3 声道适配内核与插件桥接（`processor/sidechain_map.rs`、`processor/plugin.rs`）

- **声道适配只有一个实现（R-6）**：新增 `processor/sidechain_map.rs`，`PluginProcessor` 的暂存与内置处理器的检测调理都调用它。规则共四条（`src` 为上游声道数，`dst` 为总线或检测声道数）：

| `src` | `dst` | 映射 |
|---|---|---|
| 等于 `dst` | — | 逐声道 1:1 |
| 1 | ≥ 2 | 复制到全部 `dst` 声道 |
| ≥ 2 | 1 | 等权均值 `sum / src` |
| ≥ 2 且 ≠ `dst` | ≥ 2 | 按序号 1:1 拷贝前 `min(src, dst)` 个声道，不足补零、超出丢弃，不做能量折叠 |

- `PreparedPluginInstance` 携带完整 `buses: PluginBusLayout`（取代单一 `channels: usize`）。
- 预分配每个 `aux_input` 的 f32 暂存平面 `aux_stages: Vec<Vec<Vec<f32>>>`（`[bus][channel][frame]`）及指针表 `aux_tables`、`aux_views`（RT 零分配）。适配在暂存平面上进行，插件始终收到与其声明宽度一致的总线。
- `validate_io` 校验：
  - `io.output_count() == 1` 且 `io.output_channels(0) == Some(main_channels)`；
  - `io.input_channels(0) == Some(main_channels)`；
  - 对每个已连接的额外读端口 `port_idx = 1 + k`（`k < aux_inputs.len()`），仅要求通道数 ≥ 1（允许任意声道数连入）。
- `SilentPlugin` 同步放宽 `validate_io`，允许存在可选侧链输入端口，避免未绑定的带侧链插件节点触发 `InvalidIo`。

---

### 4.4 内置动力学节点重建模 —— 对齐 FabFilter（`moiren-engine`）

将现有 `Compressor`、`Gate`、`Limiter` 的检测器前级统一抽象为一个零分配的共享模块 `crates/moiren-engine/src/processor/builtin/sidechain.rs`，并在三个处理器上按 FabFilter 家族分别对齐。

#### 4.4.1 共享侧链调理内核（`builtin/sidechain.rs`）

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SidechainSource {
    /// 未连线走内部检测，连上外部侧链线后自动切外部（推荐默认，符合节点图直觉）。
    #[default]
    Auto,
    /// 强制内部侧链（忽略已连接的外部侧链，便于 A/B 对比，对齐 FabFilter `Int`）。
    Internal,
    /// 强制外部侧链（对齐 FabFilter `Ext`；未连线时真实输入静音并在 UI 提示）。
    External,
}

#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SidechainSettings {
    pub source: SidechainSource,
    /// 试听经滤波后的侧链信号（对齐 FabFilter Audition 耳机按钮）。
    pub audition: bool,
    pub hpf_enabled: bool,        // 默认 false
    pub hpf_freq_hz: f64,         // 20.0 ..= 20_000.0，默认 80.0 Hz
    pub lpf_enabled: bool,        // 默认 false
    pub lpf_freq_hz: f64,         // 20.0 ..= 20_000.0，默认 12_000.0 Hz
    /// 检测链接比例：0.0 = 逐声道独立检测，1.0 = 全声道联动（默认 1.0）。
    pub stereo_link: f64,         // 0.0 ..= 1.0
}
```

- **默认值即旧行为**：`source = Auto`、`audition = false`、两个滤波器均关闭、`stereo_link = 1.0`，默认参数下的输出必须与改造前逐样本一致（黄金回归测试，§6.1）。
- **滤波器实现**：复用 [eq/filter.rs](../../crates/moiren-engine/src/processor/builtin/eq/filter.rs) 的 `Coefficients` 与 `State`（梯形 SVF，`LowCut` / `HighCut` 的 12 dB/oct Butterworth 档位）。系数仅在频率或采样率变化时重算（与 `Eq` 相同的缓存策略）。本期只做 HPF + LPF（R-5）。
- **状态预算（RT 零分配）**：控制侧按 `main_channels`（上限 `MAX_CHANNELS`）预分配 `Box<[…]>` 的滤波器状态与逐声道包络状态，处理热路径零堆分配；内核内部 f64，f32 图在 `FrameIo` 边界转换。
- **声道适配**：外部侧链声道数与 `main_channels` 不同时，经 `sidechain_map`（§4.3.3）映射到 `main_channels` 后再滤波，滤波器与链接行为因此与外部侧链声道数解耦。
- **Audition 试听抗爆音**：`audition` 开关走实时参数通道，内部维护 5 ms 线性 crossfade，在“正常处理输出”与“适配并滤波后的侧链信号”之间切换。
- **有效来源判定与发布**：
  - `Auto`：`inputs.get(1).is_some()` 则用外部侧链，否则用主输入；
  - `Internal`：永远用主输入；
  - `External`：`inputs.get(1).is_some()` 则用外部侧链，否则用 0.0（真实静音）。
  - 有效来源（内部 / 外部 / 外部但静音）经与 Gain Reduction 相同的 `LatestValue` 发布通道输出，作为 UI 的只读观测（§3.3）。

#### 4.4.2 三个内置处理器的 FabFilter 对齐规格

| 节点 | 对标参考 | 核心参数与新增能力 | 关键说明 |
|---|---|---|---|
| **`Compressor`** | FabFilter **Pro-C 2** | 原有 10 项（Input Gain, Threshold, Ratio, Attack, Release, Hold, Knee, Makeup, Output Gain, Mix）+ 共享 `SidechainSettings`（Source, Audition, HPF On/Freq, LPF On/Freq, Stereo Link） | 保持现有 Gain Reduction 信号发布（多声道非完全链接时发布最大瞬时衰减 dB，兼容现有衰减条）。支持 Separate 与 InPlace 两种传输下读取侧链（buffer 层既有能力，处理器级测试覆盖）。侧链 Mid Bell 后置（R-5）。 |
| **`Gate`** | FabFilter **Pro-G** | 原有 5 项（Threshold, Attack, Release, Hold, Range）+ 新增 **`Ratio`**（`1.0 ..= 100.0`，默认 `100.0`）+ **`Knee`**（`0.0 ..= 60.0 dB`，默认 `0.0`）+ **`Duck`（Flip 模式）**（`bool`，默认 `false`；开启后检测电平超过阈值时衰减主信号）+ 共享 `SidechainSettings` | `Ratio` 达到上界按无穷大处理（硬门），低于上界为向下扩展，衰减量 `(阈值 − 检测电平) × (1 − 1/ratio)`，仍受 `Range` 封顶。旧项目加载音色不变由黄金回归测试证明。 |
| **`Limiter`** | FabFilter **Pro-L 2** | 原有 3 项（Threshold, Release, Input Gain）+ 共享 `SidechainSettings`（Source, Audition, HPF/LPF, Stereo Link） | 支持外部侧链触发限幅（Pro-L 2 External Sidechain Triggering）。不新增独立的 Output Ceiling，`Threshold` 即上限（D-5）。零延迟路径保持不变。 |

> 所有新增参数全部纳入各自 processor 的 `ParamSpec` 实时参数通道（`ParamDomain::Float` / `Bool` / `Discrete`），调节任意侧链开关、滤波频率、试听、链接比例均在**下一音频块生效，零图重编译**。

**DSP 规格约定**

- **参数 ID 只追加**：三个处理器的新增参数一律排在现有 ID 之后（Compressor 自 10 起、Gate 自 5 起、Limiter 自 3 起），现有 ID、定义域与默认值不变（[design 06](06-compressor-plan-swap.md) 约定）。
- **`stereo_link` 的数学定义**：在检测电平的 dB 域插值，`L_eff[c] = link · L_max + (1 − link) · L[c]`，其中 `L[c]` 为第 c 声道的检测电平，`L_max = max_c L[c]`。`link = 1` 时全声道同一电平，等价于现有的单联动包络；`link = 0` 时逐声道独立。增益计算与包络按声道进行。
- **测试锚点**：
  - `link = 0` 时仅左声道有信号，右声道衰减为 0 dB；`link = 1` 时两声道衰减相同；
  - HPF 开启且频率高于测试信号时，该信号不触发压缩；
  - `External` 且未连线时不产生衰减；`Auto` 连线后衰减跟随侧链而非主输入；
  - Audition 开关瞬间的输出无阶跃（交叉淡入淡出连续）。

---

### 4.5 应用服务、持久化与 UI 重构（`moiren-app`）

#### 4.5.1 内置节点状态与参数

- **方向修正（R-7）**：Compressor 的独立建模是正确范式，统一的方向是让 Gate / Limiter 学习它。Gate / Limiter 在 [preparation.rs](../../crates/app/moiren-service/src/service/graph/preparation.rs) 中改为“静态默认 `NodeConfig` + `DesiredParameter` 下发初值”，参数编辑不再改变 `NodeConfig`，`same_structure` 始终成立。
- Compressor 保持 `GraphNodeState.compressor` 与 `GraphEdit::SetCompressor` 不变；收编进 `BuiltinState` 不在本期（需要迁移文档字段，收益仅为存储形态统一）。
- 三个处理器的新增参数全部经 `DesiredParameter` 下发（含全部侧链参数），调节任何实时参数**均不触发结构重编译**。

#### 4.5.2 插件扫描缓存与节点绑定同步

- **扫描缓存**：[plugin_cache.rs](../../crates/app/moiren-service/src/service/plugin_cache.rs) 的 `CACHE_VERSION` 随 `PluginDescriptor` 序列化形状的变化在同一个 PR 内从 `4` 升到 `5`（§4.2.6）。
- **`GraphEdit::BindPlugin` 原子端口同步**（[edit.rs](../../crates/app/moiren-service/src/service/graph/edit.rs)）：
  - 绑定或替换插件时，根据 `entry.descriptor.buses` 调用 `LogicalGraph::sync_plugin_ports(node, main_ch, &sc_nominals)`，在同一次事务与单个 Undo 步骤中完成主声道宽度适配与侧链端口同步。
  - 若目标插件支持侧链且旧节点已有侧链连线，**保留该连线不断开**；若目标插件无侧链但旧节点侧链已连线，显式断开该侧链边（纳入同一步 Undo，撤销后连线完整恢复）或按用户确认策略提示。
- **描述符与实例对账（R-10）**：
  - 描述符是逻辑端口的事实源。实例化得到的总线布局与描述符不一致（插件升级、缓存过期）时，prepare 以类型化错误失败并沿用现有插件故障呈现，同时提示重扫，不静默降级。
  - 加载工程时，`Plugin` 节点先按文档记录的 `sidechain_inputs` 恢复端口，插件暂时缺失也能保住连线；插件可用后按描述符 `sync_plugin_ports` 对账，对不上的连线按类型化故障报告。
- **连线交互与 `Auto` 语义联动**：默认 `SidechainSource::Auto` 具备“连上线即走外部侧链，断线即回内部侧链”的语义，用户拖线到三角端口后无需额外点任何开关即可听到效果；需要对比或锁定时在 Inspector 切到 `Int` 或 `Ext`。

#### 4.5.3 项目文件向后兼容（`crates/app/moiren-project/src/graph.rs`）

- 旧项目文件中 `Compressor` / `Gate` / `Limiter` 记录的 `input_count` 为 `1`（仅 Main 输入）。
- 反序列化 `to_graph()` 时：
  - `create_node` 按新布局创建 `Main`（index 0）+ `Sidechain`（index 1）；
  - 允许旧文档的 `input_count == 1` 通过校验（仅要求 `edge.destination_input` 落在新节点合法端口范围内），旧连线 `destination_input: 0` 自动精准落到 `Main` 端口，侧链端口自然保持未连接；
  - 对 `Plugin` 节点，按文档中的 `sidechain_inputs`（新字段，默认空）恢复侧链端口。
- **兼容代码必须先于布局翻转落地（S3b），并在翻转 PR（S3c-1）中生效**：`GraphNodeDocument` 是 `deny_unknown_fields`，新增字段需带 `#[serde(default)]`；被拒的 autosave 会被丢弃（[storage.rs:112-122](../../crates/app/moiren-project/src/storage.rs#L112)），所以不能用“先翻转、后修兼容”的顺序。
- 回归测试：以改造前格式的真实 JSON 作为夹具加载；覆盖 autosave 加载路径。

#### 4.5.4 UI 设计与实现触点（严格遵守 [FRONTEND.md](../../FRONTEND.md)）

- **通用枚举点按 `PortKind` 区分**：以下位置现在都按 `node.inputs()` 泛型处理，需改为只把 `Main` 当作普通输入，`Sidechain` 单独呈现：
  - 画布：`CanvasPort`（[graph_canvas.rs](../../crates/moiren-app/src/ui/pages/graph/graph_canvas.rs)）增加 `pub kind: PortKind` 与 `pub connected_channels: Option<usize>`；卡片高度、端口锚点、`port_at` 命中、`connection_candidate`、拖拽幽灵模板。
  - Mixer（[mixer/routing.rs](../../crates/moiren-app/src/ui/pages/mixer/routing.rs)）：Inputs 上限、输入弹层、`lowest_free_input`；侧链入边渲染 `SC` 标签。
  - Matrix（[matrix.rs](../../crates/moiren-app/src/ui/pages/matrix.rs)）：列仍按输入端口生成，侧链列标注为 `<节点名> · SC`。
  - Inspector 端口段（[node_inspector.rs](../../crates/moiren-app/src/ui/inspector/node_inspector.rs)）：标注端口角色与连入声道数。
- **三角端口绘制**（[card.rs](../../crates/moiren-app/src/ui/pages/graph/graph_canvas_view/nodes/card.rs) `paint_port`）：
  - `PortKind::Main`：保持现有灰色圆环 + 连接圆点。
  - `PortKind::Sidechain`：以 `anchor` 为中心，使用 `gpui_kit::PathBuilder` 绘制向右（指向卡片内侧）的等腰三角形（尺寸与 `PORT_SOCKET` 视觉体量匹配，约 `diameter * 1.15`；底色 `WINDOW_BG`、描边 `TEXT_FAINT`；已连接时内部实心填充，颜色响应选中/拖线高亮态）；端口内侧标签显示 `SC`（悬停提示显示完整声道信息）。
  - FRONTEND.md 现行规则是“所有端口统一用细描边的灰色圆环”，需同步修订。
- **Node Inspector 侧链区**（[node_inspector/builtin_controls.rs](../../crates/moiren-app/src/ui/inspector/node_inspector/builtin_controls.rs) 与 [sections.rs](../../crates/moiren-app/src/ui/inspector/node_inspector/sections.rs)）：
  - 侧链源三态、耳机图标试听 `Audition`、HPF / LPF 开关与频率、Stereo Link 旋钮，以及 Gate 的 Ratio / Knee / Duck。
  - **Segmented Control**：仓库没有公共组件，只有设置页私有的 `segmented_group`（[settings/fields.rs:11](../../crates/moiren-app/src/ui/pages/settings/fields.rs#L11)）。先把它提升为 `widgets/` 组件，再用于 Inspector。
  - 耳机图标走 Tabler：加入 `assets/icons/` 并登记 `ActionAssets` 白名单，附回归测试，不手绘图标。
  - 有效来源作为只读观测显示（来自引擎发布，不从候选图推导）；选择了 `External` 但侧链端口未连接时，显示弱提示文案“未连接外部侧链，当前检测静音”。
- **配色（D-6）**：侧链语义色采用新的专用颜色，不复用现有的琥珀（候选与等待、衰减条）、青色（信号）、红色（错误与 Clip）。现有调色板（FRONTEND.md §5.2）的色相分布是红 0°、琥珀 43°、绿（Source 分类）160°、青 187°、蓝 214°、紫（品牌与 DSP 分类）262°，唯一较宽的空档在琥珀与绿之间，建议取黄绿（色相约 85°–95°，起点色值 `#a3e635`）。试听徽标与侧链端口的已连接态共用该色；形状（三角）与文字（`SC`）同时承载含义，不单靠颜色。S3c-2 的截图中确认它与琥珀在端口尺寸下可区分后，新增 theme token 并登记 FRONTEND.md。
- **国际化**：所有新增用户可见文案通过 `t!` 写入 [locales/zh-CN.yml](../../crates/foundation/moiren-i18n/locales/zh-CN.yml) 并通过 ledger/guard 测试；`M / S / ST / MONO / SWAP / L / R / n CH` 类术语保持英文。

---

## 5. 分阶段实施路线

每个 PR 独立可编译、可验证、可评审，并让 main 保持自洽：**任何改变节点端口布局的 PR，都必须同时带上引擎校验、持久化兼容与 UI 处理**（R-1）。机制类切片落地时不改变任何 `NodeKind` 的默认端口布局，布局翻转集中在激活步骤。

| 切片 | 目标 | 交付物 | 退出条件 |
|---|---|---|---|
| **S0 探测** | `moiren-plugins`（仅 `examples/probe.rs` 与 ABI 增量） | 扩展 probe：导出 VST3 总线（类型、排列、默认激活、`setBusArrangements` 前后）、CLAP 端口（标记、`port_type`、`in_place_pair`、输出端口数）、VST2 引脚属性；对已安装的 FabFilter 三格式实测 | 实验记录入库 `docs/experiments/`；A-1 / A-2 / A-3 逐条确认或修订 §4.2 |
| **S1 端口模型机制** | `moiren-core` | `PortKind`、`ChannelConstraint`、声明式布局、`sync_plugin_ports`；`check_edge` / `set_node_channels` / `validate` 按新模型重写。**所有 `NodeKind` 的默认端口布局不变** | core 单测（弹性侧链连接、侧链回环拒绝、插件端口同步与 `StrandedEdges` 原子回滚）；`cargo check --locked --workspace --all-targets` 与既有 engine / app 测试全绿；同步更新 architecture.md checklist 与 core crate 指南 |
| **S2 引擎编译与热切换** | `moiren-engine` | `plan.rs` 区分未连接 `Main` 与 `Sidechain`；`supports_dynamic_sidechain_io` 及其在 `ProcessorSchema`、`swap.rs`、`reservation.rs` 的放宽 | 用 `sync_plugin_ports` 构造的测试图与测试处理器验证：未连接侧链不占 `reads`、连接后经 Send 读入；复用成功与拒绝路径各有用例；侧链插拔后节点相等且 `same_structure` 成立；TLS 零分配；Miri 套件 |
| **S3 内置动力学侧链** | `moiren-engine` → `moiren-app` | 3a 引擎 DSP；3b 服务层；3c 激活组（见下） | 见各步 |
| **S4 插件多总线** | `moiren-plugins` → `moiren-engine` → `moiren-app` | 4a 插件 crate；4b 引擎适配；4c 应用层（见下） | 见各步 |
| **S5 收口** | 文档与真机验收 | 活文档收口；§6.2 验收矩阵 | 文档完成定义全部满足；验收结果记录 |

**S3 内置动力学侧链**

| 步骤 | 内容 | 退出条件 |
|---|---|---|
| 3a（engine） | `validate_linked_io` 接受可选侧链输入；`sidechain_map.rs` 与 `builtin/sidechain.rs`；三个处理器追加新参数；有效来源发布 | f32 / f64 × Separate / InPlace × 侧链 1 / 2 / 4 ch 数值单测；HPF / LPF 频率选择性；Audition 切换无阶跃；§4.4.2 测试锚点；**默认参数黄金回归**（与改造前输出逐样本一致）；Gate / Limiter 零分配测试（现无）；rt 零分配与 Miri |
| 3b-1（app service） | 内置状态新增字段（serde 默认）、`CompressorParameter` / `BuiltinParameter` 扩展、`DesiredParameter` 下发 | 服务层测试：新参数下发到引擎、零结构重编译 |
| 3b-2（app service） | Gate / Limiter 改走静态默认配置 + `DesiredParameter`（不依赖侧链，可提前） | 改参数后下一次结构重建保留处理器状态 |
| 3b-3（app service） | 持久化兼容代码：容忍旧 `input_count`、`sidechain_inputs` 字段 | 改造前格式 JSON 夹具加载回归；autosave 加载路径测试 |
| 3c-1（激活） | core 翻转三类节点布局；UI 通用枚举点只把 `Main` 当普通输入（卡片高度 / 锚点 / 命中 / body drop、Mixer 上限 / 弹层 / `lowest_free_input`、Matrix 列、Inspector 端口行）；侧链端口暂不显示 | **core 翻转、兼容代码生效、UI 守卫三者在同一个 PR**；带三类节点的图正常 prepare；旧工程与 autosave 正常加载；headless UI 验收与截图无意外变化 |
| 3c-2（呈现） | 三角端口、`SC` 标签、幽灵模板、Mixer / Matrix / Inspector 标注、i18n | 拖线到本体不落入侧链、显式命中三角端口才连入；i18n guard；1440×900 与 1024×720 截图目检 |
| 3c-3（控制） | Inspector 侧链面板与新增参数控件；试听徽标 | 全部新增参数可在 Inspector 调节并经实时通道生效；有效来源只读显示 |

3c-1、3c-2、3c-3 为堆叠 PR，按序合并。3c-2 单独存在期间侧链按 `Auto` 生效但没有控制面板，应与 3c-3 连续合并。

**S4 插件多总线**

| 步骤 | 内容 | 退出条件 |
|---|---|---|
| 4a（plugins） | ABI 增量、`PluginBusLayout`、VST3 / CLAP / VST2 多总线、`PluginInstance::process` 新签名（同一提交内更新全部调用点）、`merge_probe` 透传、`effect_bus_width` 放宽；`CACHE_VERSION` 4 → 5 | `cargo test -p moiren-plugins` 全通过（三格式真实 FFI 侧链调制、未连线静音掩码、CLAP 多输出端口、VST2 多输入分组、split GUI 生命周期、宿主侧零分配）；全仓重扫后描述符带 `buses` |
| 4b（engine） | `PreparedPluginInstance.buses`、aux 暂存（复用 `sidechain_map`）、`validate_io` / `SilentPlugin` 放宽、`PluginProcessor::supports_dynamic_sidechain_io` | 引擎级插件侧链编译与渲染测试（1ch→2ch、2ch→1ch、2ch→2ch、未连接）；运行中插拔侧链不重建插件；描述符与实例不一致时类型化失败；零分配与 Miri |
| 4c（app） | `BindPlugin` 原子 `sync_plugin_ports`；文档 `sidechain_inputs` 与加载期对账；插件节点侧链端口呈现（复用 3c 的按 `PortKind` 渲染）；Inspector 总线摘要 | 换插件保留侧链连线、换为无侧链插件时断开且 `Ctrl+Z` 恢复；插件缺失时加载工程保住连线；旧工程无损打开 |

**依赖与并行**

```text
S0 ──────────────────────────────┐
S1 ──► S2 ──┬──► S3 (3a → 3b → 3c) ──┐
            └──► S4 (4a → 4b) ───────┴──► 4c ──► S5
```

- S3 与 S4 的 4a / 4b 在 S2 之后可并行（各自独立 worktree）。
- 4c 依赖 3c-2（画布、Mixer、Matrix 的按 `PortKind` 渲染）。
- 3b-2 不依赖侧链，可随时先行。
- 与 `feat/media-playlist` 并行（2026-12-10 用户确认）：S1 改写端口布局函数，是该线的编译强制触点；S1 尽量先行以缩小冲突面。

**文档随切片走**（[documentation.md](../development/documentation.md) 的同 PR 更新规则）：

- S1：`architecture.md` 的 NodeKind checklist、`crates/moiren-core.md`。
- S3：[design 06](06-compressor-plan-swap.md) 修订注记（现行记录写着“不提供外部 sidechain”）、`crates/moiren-engine.md` 与 engine README 的内置节点行为、[design 25](25-graph-node-controls.md)、FRONTEND.md（端口形状、body drop 规则、侧链语义色）、`locales/zh-CN.yml`、根 README 的节点能力。
- S4：[design 19](19-plugin-host-clap-vst.md) 修订注记（“其余 audio 总线显式停用”、“等宽主总线才可托管”）、`crates/moiren-plugins.md`。
- S5：`docs/TODO.md` 决议、本设计状态；真机验收清单放入 `docs/validation/`。

**量化预期**

- 规模：预计 14–15 个 PR（S0 ×1、S1 ×1、S2 ×1、S3 ×7、S4 ×3、S5 ×1–2）。
- 实时成本：每条侧链边为一个既有 Send op、一次声道适配拷贝，以及开启时的两个滤波段；全部在预分配平面上进行，由 TLS 零分配测试钉住，不设新的性能预算项。

---

## 6. 验证门禁与真机插件验收清单

### 6.1 自动化验证门禁（按 [verification.md](../development/verification.md)）

每个 PR 至少通过：

```sh
cargo check --locked --workspace --all-targets
cargo fmt --all -- --check
cargo clippy -j 2 --locked --workspace --all-targets -- -D warnings
```

按改动面补跑（本机串行 `-j 2`）：

```sh
# 核心与引擎。零分配证据来自 tests/runtime/allocation.rs 的线程局部分配器，
# 随 --test runtime 与 --test compiler 套件运行，下面的全量命令已包含。
cargo test -j 2 --locked -p moiren-core -p moiren-engine -- --test-threads=2

# 插件 crate（宿主侧零分配计数器在 S4a 加入其测试二进制）
cargo test -j 2 --locked -p moiren-plugins -- --test-threads=2

# 应用与 UI 无头验收（Windows）
cargo test -j 2 --locked -p moiren-app --features gpui-test -- --test-threads=2
```

- **Miri**：Linux CI 跑 `moiren-core` / `moiren-engine`（`moiren-plugins` 因加载真实 dylib 按设计排除）。新增的编译与换图用例放进 Miri 覆盖的 `tests/compiler`、`tests/host`、`tests/runtime` 套件。
- **`tools/rt-check` 不是本计划的证据**：它的引擎图只有 Source 与 Sink，不经过内置处理器和插件适配器。本计划不改原生边界，无需为它单列门禁。
- **回归夹具**：S3a 提交改造前处理器在默认参数下的输出作为黄金样本；S3b-3 提交改造前格式的工程 JSON 夹具。

### 6.2 真机第三方插件验收矩阵（用户侧运行）

真机验收矩阵已于 2026-12-25 迁入 [docs/validation/sidechain.md](../validation/sidechain.md)，验收结果也在该文件记录：已并入 main 的部分（端口绘制与连线、Ducker Inspector 侧链控件、第三方插件侧链等）2026-12-25（基线 `main @ 606dd2a8`）实机验收通过；随 S3c-3 的 Inspector UI（Compressor / Gate / Limiter / Expander 的侧链面板、文字有效来源显示与试听徽标）与需第三方 CLAP 的条目仍待验，见该文件的「验收记录」。

---

## 7. 待确认事项

目前没有需要用户立即决定的事项。

**已定（2026-12-10）**

| 事项 | 结论 | 记录 |
|---|---|---|
| 侧链源切换 | `Auto / Internal / External` 三态，默认 `Auto`；“首次连线自动切 Ext、断线切回 Int”会让连线编辑顺带改参数，不采用 | R-4 |
| Compressor 侧链滤波 | 首版只做 HPF + LPF，Mid Bell 后置 | R-5 |
| B 类插件 | 不做 `FollowConnection` | R-3 |
| Limiter Output Ceiling | 不新增，`Threshold` 即上限 | D-5 |
| 侧链语义色 | 采用新的专用颜色，建议黄绿色相带，S3c-2 截图确认 | D-6、§4.5.4 |
| 并行线 | `node-card-redesign` 按弃用处理，暂不清理；`media-playlist` 与本计划并行 | §1 |
| VST2 标签规则 | R-q | 2026-12-10 S0 实测 |

---

## 8. 风险与回退

| 风险 | 影响 | 缓解 |
|---|---|---|
| 真实插件的总线行为与假设不符（A-1 / A-2 / A-3） | S4 返工 | S0 先探测再实现；§4.2 的实现细节以探测结果为准 |
| 存在依赖总线停用判断的 B 类插件 | 这类插件未连侧链时可能不压缩 | 真机验收第 7 项登记具体插件；按描述符级数据处置 |
| 默认参数下 DSP 输出漂移 | 旧工程音色改变 | S3a 黄金回归，逐样本比对 |
| 布局翻转与兼容代码不同步 | 旧工程拒载，autosave 被丢弃并被后续自动保存覆盖 | R-1 强制同 PR；S3b-3 夹具回归与 autosave 加载测试 |
| `vst3/mod.rs` 继续膨胀 | 加重审计 L-1 | 新逻辑进新模块 |
| 与 `feat/media-playlist` 并行时冲突 | 合并冲突 | 冲突点是编译强制触点，后合并的一方 rebase；S1 尽量先行以缩小冲突面 |

**回退**

- S1、S2、3a、3b、4a、4b 都不改变节点端口布局，可直接 revert。
- 激活 PR（3c-1）revert 后，回退前保存的工程里三类节点的 `input_count` 为 2，旧版本会拒绝加载；这些工程需手工把对应节点的 `input_count` 改回 1。这是接受的代价，发布前不为此提供迁移工具。
- 插件缓存版本回退只会触发一次重扫，无数据影响。
- 各切片按堆叠 PR 推进，合并顺序遵循 [workflow.md](../development/workflow.md) 的堆叠 PR 规则；激活组（3c）一旦开始合并应连续完成，不在中间停留。
