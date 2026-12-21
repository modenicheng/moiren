# 08 service 重构审查

状态：只读审计，基线 main @ 625365bd（2026-12-21）
范围：`crates/app/moiren-service/**`、`crates/app/moiren-project/**`、`crates/app/moiren-app-model/**`；实测 110 文件 / ≈42.2K 行（生产口径 ≈24.5K：service src 生产文件 18.96K + tests/ 0.74K + app-model 2.0K + project 2.8K，均含文件内联测试；独立测试文件另有 17.7K，明细见 §1）

## 结论（≤10 行）

**service 不该按 crate 拆分**。三个 app 层 crate 边界干净（project 不依赖 service，Cargo 证实；app-model 的"可持久化值域"定义被每个模块遵守）。`moiren-service` 的"大"来自子域数量（graph/managed/media/exports/plugins/recording 各自完整），不是单域失控：最大生产子域 managed 仅 4.9K 行，且各子域已有清晰 mod 边界、独立内容令牌与域内测试。拆 `moiren-managed`/`moiren-media` 需要先给 `ServiceContext` 造门面（managed 子模块直接可变访问 context 约 15 个字段），而 `ManagedDriver` 只有 `start_desktop_service` 一个生产消费者——纯成本无收益。
值得排期的是 7 条文件级重构：2 条 P2（故障呈现统一 08-6、平台投影别名层 08-3 第一步）、1 条 P2 样板收拢（08-2）、4 条 S 快修（08-1/08-4/08-5/08-7）。
运行时基建质量高于 12-10 记录的暗示：快照发布是令牌门控的（非每 tick 重建），循环空闲时无限 park，`ack.rs:248` 兜底臂已改为闭合类别映射；测试 harness 共享良好，巨型测试文件的重复担忧不成立。

## 1. 规模与拆分评估

实测（pwsh 逐文件计数；"生产"含文件内 `#[cfg(test)] mod tests`，不含独立测试文件）：

| 模块 | 生产行数 | 独立测试行数 | 一句话职责 | 内聚度 | 被谁 use |
|---|---|---|---|---|---|
| service 根直属（context/core/model/publish/mailbox/jobs/runtime/startup/signals/fault_causes/plugin_cache/vad_sessions/windows/backend/scanner） | ≈4478 | publish 565 + settings 78 + jobs 64 | 循环、契约面（`AppRequest`/`AppSnapshot`/`ServiceContext`）、快照装配、故障目录 | 高 | 所有子域经 `use super::*` |
| `graph/` | 3210 | tests 5337 | 候选图事务：编辑、撤销、准备、修订 | 高 | managed（主消费）、publish、media（MediaEdit 走 app-model re-export） |
| `managed/`（含 driver/ ≈1884） | 4849 | tests 5779 | 引擎宿主适配：生命周期、ACK 屏障、观察投影、扫描/导入/录制/播放会话 | 中（聚合器，靠子模块分工弥补） | runtime 循环 |
| `media/` | 2680 | tests 1604 | 播放列表接线：sequencer、播放行状态机、导入扫描、分析缓存 | 高 | context、publish、managed |
| `exports/` | 1313 | tests 1623 | 虚拟设备导出：意图核对、运行时适配、状态/计划投影 | 高 | context、publish、managed |
| `plugins/`+plugin_cache | 1570 | tests 597 | 插件库、沙箱扫描 worker、扫描缓存 | 高 | context、managed |
| `recording/` | 856 | — | 录制会话状态、磁盘余量（唯一 unsafe 点） | 高 | context、managed |
| moiren-service `tests/` | — | 740 | 集成入口（service_jobs 等） | — | — |
| moiren-app-model | 2008 | 11 | 可持久化共享值域+单一校验源 | 高 | project、service、app |
| moiren-project | 2765 | 9 | 文档格式、迁移、原子存储、启动装配 | 高 | service、app |

**三 crate 边界**：干净，无倒挂。`moiren-project` 只依赖 app-model/i18n/core/engine（Cargo.toml:17-30）；`moiren-app-model` 的准入标准（crate guide："can be constructed, compared, validated and (de)serialized without a live service"）被实际遵守——`CompressorParameter::ALL`、`MediaEdit` 词汇、`GraphNodeState` 校验源都是持久化/校验域的正当居民，`compressor.rs:116-127` 的 `ALL` 常量表是校验遍历所需，不是杂物。`media.rs` 997 行是单一内聚域（值+可逆编辑+校验），不是杂物间。唯一边界外的轻微瑕疵：`compressor.rs:159-166` 的 `display()` 呈现格式化住在值域 crate——作为单一格式源可接受，不建议动。应下沉/上提的类型：未发现（详见 08-3 的平台透传例外）。

**service 是否过大**：生产 ≈19K 行（261 处 `.clone()`、365 个 pub 级 fn，正则计数），268→365 的差值主要是 `pub(crate)`/`pub(super)`——对外 `pub` 面实际由 mod.rs 的 re-export 白名单控制（mod.rs:60-101），面宽但有序。**不拆 managed/exports**：`ManagedDriver` 与 `ServiceContext` 是共生关系（driver/mod.rs 的 request/poll 直接改 `c.exports`、`c.media_imports`、`c.vad_route_control`、`c.plugin_live`…），拆分前必须先造 trait 门面或把 context 拆域；而 exported 类型（`ExportStatus`/`ExportReconcilePlan`）是 `AppSnapshot` 契约与 publish 去重（`small_snapshot_inputs_match`）的一部分，移动它们牵动 UI 与守卫测试。**不拆 media**：值域已在 app-model，service/media 是 2.7K 纯接线。**替代动作**（分步）：① 三个巨型测试文件按主题用 `#[path]` 子文件拆分（repo 已有模式，见 §4）；② 若未来出现第二个 ManagedDriver 消费者（headless runner），届时以 `ServiceDriver` + context 门面 trait 为界拆 `moiren-managed`——现在不动。

## 2. 发现清单（按优先级排序，≤12 条）

### 08-1 `ServiceGraph::edit` 每次编辑做三份深拷贝，其中一份纯冗余 — [P3] · [性能|简洁] · [proven]
- **证据**：`crates/app/moiren-service/src/service/graph/candidate.rs:263-268`
```rust
pub fn edit(&mut self, edit: GraphEdit) -> Result<bool, String> {
    let before = self.snapshot.clone();
    let previous = self.snapshot.graph.clone();
    let subject = edit_subject(&edit, &previous);
    let mut next = self.snapshot.clone();
    let result = edit_candidate(&mut next, edit.clone(), &self.plugin_library);
```
- **问题**：`before`（进 undo journal）与 `next`（候选事务）是必要拷贝，但 `previous` 只取 `graph` 字段，与 `before.graph` 内容完全相同——每次编辑多一次完整 `LogicalGraph` 深拷贝。图规模上限 4096 节点/16384 边（`managed.rs:282-283` 的 HostConfig），拖拽连线的连续编辑路径上这是纯浪费。（`edit.clone()` 于 candidate.rs:268 是所有权所需——`edit_candidate` 按值消费——不在此列。）
- **建议**：删掉 `previous`，改用 `&before.graph`（`edit_subject(&edit, &before.graph)`、`edit_affects_prepared_structure(&edit, &before.graph)`、`node_of_port(&before.graph, …)`）。不改任何语义。
- **工作量**：S；**风险**：低（纯借用重组，不触及真相状态）。

### 08-2 `edit_candidate` 每臂重复"查找节点状态"样板约 20 次 — [P2] · [可维护] · [proven]
- **证据**：`crates/app/moiren-service/src/service/graph/edit.rs`，同一样式出现于 186-190、233-237、296-300、316-320、334-338、356-360、394-399、410-414、485-489、493-498、593-598、605-609、613-617、632-636、643-647、659-663、666-672、674-680、691-695、725-738 等约 20 处：
```rust
next.nodes
    .iter_mut()
    .find(|entry| entry.id == node)
    .ok_or("The node does not exist")?
```
- **问题**：三行样板 × 20 臂 ≈ 60 行噪音，掩盖每个 edit 变体真正的差异（校验什么、写哪个字段）。新增变体时复制这份样板的出错面也随之增大。校验收敛已做得好（各臂末尾统一走 `validate_edited_node` → app-model `validate_node_state` 单一来源），剩下的重复只在查找上。
- **建议**：在 edit.rs 加私有 `fn node_state_mut(next: &mut GraphSnapshot, node: NodeId) -> Result<&mut GraphNodeState, String>`（4 行），各臂替换为 `node_state_mut(next, node)?.field = …`。同类可顺带收拢的还有"kind 检查"三连（`edit.rs:330、407、629、640、651、683、703`）：`fn require_kind(next, node, NodeKind::Gain, "…")`。不动 `GraphEdit` 枚举与错误字符串（它们是 i18n 目录键）。
- **工作量**：S；**风险**：低。

### 08-3 平台类型原样成为 `AppSnapshot` 字段类型（规则 4 违例，投影代价需分级） — [P2] · [架构] · [proven]
- **证据**：`crates/app/moiren-service/src/service/model.rs:272-279` 与 `400-405`；`vad_sessions.rs:10`
```rust
pub struct AppSnapshot {
    #[cfg(windows)]
    pub vad_sessions: Option<super::vad_sessions::SessionSnapshot>,
    …
    #[cfg(windows)]
    pub professional_observations: Option<ProfessionalSessionObservations>,
…
pub struct ProfessionalSessionObservations {
    pub generation: SessionGeneration,
    pub observation: moiren_windows_audio::engine_backend::ProfessionalObservationSnapshot,
}
pub type SessionSnapshot = Arc<BTreeMap<String, EndpointSessions>>; // EndpointSessions ∈ moiren-windows_audio::session_mixer
```
UI 侧直接 import 平台路径：`crates/moiren-app/src/ui/presentation.rs:33`、`388`、`526`，`ui/pages/graph/vad_sessions.rs:24、40`，共约 10 个生产文件。
- **问题**：仓库规则 4 明文"不能让平台类型成为 `AppSnapshot` 的字段类型"，现状是两个字段整体透传，且 UI 绕过 service 直接拼写 `moiren_windows_audio::…` 路径——service 的边界连命名边界都不是。真实代价目前有限（`moiren-app` 的 CI metadata 是 `platform = "windows"`，本来就不能在非 Windows 构建），但有两个具体的坏处：① `presentation.rs:392-419` 在 UI 绘制路径里用平台枚举 `StreamEndpoint::Physical(id)` 反查 `snapshot.catalog`/`exports` 做"设备名解析"——这是服务事实的投影，放 UI 层意味着每个消费者都要重做一遍；② 未来任何非 Windows 的 service 消费者（测试、headless 工具）都被迫拖入平台类型。
- **建议**：分级走，不要一步到位建镜像类型族。第一步（S）：service 对这两个字段给出投影**别名层**——在 `model.rs` 定义 `pub type VadSessions = …; pub use moiren_windows_audio::engine_backend::ProfessionalObservationSnapshot;` 并让 UI 只经 `crate::service::` 路径引用，消灭散落的平台路径拼写。第二步（M，可选）：把 `presentation.rs:392-419` 的"endpoint → 显示名"解析下沉为 service 的快照辅助方法（`AppSnapshot::stream_device_title(stream) -> Option<String>` 之类），UI 只做本地化与格式化。明确不做：不给 `ApplicationSession`/`EndpointSessions` 建 service 镜像结构——UI 按行渲染 Windows 会话语义（muted/mixed/volume/can_move），镜像是一对一字段复制，纯增维护面。
- **工作量**：第一步 S；第二步 M；**风险**：低（不触及真相状态；平台接线仍在 service/vad_sessions 不动）。

### 08-4 `vad-integration-probe` 门代码散布在生产模块内（实测 10 处） — [P3] · [架构|简洁] · [proven]
- **证据**：主代理给的"13 处"实测为 10 处：`exports.rs:38、121、167`（`ExportService.native_stamps` 字段+清理+移除）、`exports/reconcile.rs:87、279`（`ExportStatus.native_stamp` 是**发布给 UI 的字段**，仅 feature 下存在）、`exports/runtime.rs:149、207、234`（stamp 采集与准入过滤）、`managed.rs:361`（`windows_for_native_vad_probe` 构造器）、`exports/runtime/tests.rs:806`。典型块：
```rust
/// Last validated native [pdo, session, endpoint, stream, gate] observation.
/// Read-only probe evidence; it grants no readiness or gate authority.
#[cfg(feature = "vad-integration-probe")]
pub native_stamp: Option<[u64; 5]>,
```
- **问题**：探针是硬件集成验证工具，但它的状态（`native_stamps`）住在生产域对象 `ExportService` 里，它的输出（`native_stamp`）住在发布类型 `ExportStatus` 里，`complete()` 的观察采集路径被三分叉（runtime.rs:207-213、234-241）。行为本身隔离得不错（注释反复强调"grants no authority"），但代码布局把"验证工具"和"产品逻辑"缝在同一批函数里，阅读 `complete()` 这条最复杂的路径时需要脑内剔除三段 cfg。
- **建议**：不值得为此拆 crate。低成本收法：把 stamp 的准入判定（runtime.rs:207-213 的 filter 闭包）和清理（149-153、exports.rs:121-125、167-176）收拢为 `exports/probe.rs`（cfg-gated 模块）里 `impl ExportService`/`impl Runtime` 的少量 `pub(super)` 方法，调用点各留一行 cfg。`ExportStatus.native_stamp` 保留（UI 需要）。明确不做：不引入 trait/adapter 抽象来"隔离探针"——10 个小块的规模撑不起间接层。
- **工作量**：S；**风险**：低。

### 08-5 `AppSnapshot::PartialEq` 深比较图的注释假设已漂移 — [P3] · [性能|可维护] · [proven]
- **证据**：`crates/app/moiren-service/src/service/model.rs:333-334、365`
```rust
/// …The graph Arc is rebuilt per snapshot, so it
/// compares by value (small fixed topology).
    && self.graph == other.graph
```
- **问题**：mailbox.publish 的去重回退（`mailbox.rs:285-290` `previous.as_ref() == &value`）在内容令牌移动但内容等价时做全量 `PartialEq`，其中 `graph` 按"小固定拓扑"假设深比较。图早已不是固定拓扑（用户可建 4096 节点），每个 plugin knob checkpoint（`graph.rs:622-646` bump `plugin_state_generation`）触发的 publish 都要付一次 `LogicalGraph` 全等比较。触发频率低（令牌移动≠内容变化是少数情形），所以是 P3：问题在**注释把临时假设写成了不变量**，未来有人按注释优化会踩坑。
- **建议**：改注释为实际契约（"dedup 回退接受 O(图) 比较；令牌移动而内容等价是少数事件"）。若要顺手省掉：publish 时携带 `SnapshotRevision` 做快速相等路径——但收益小，不强求。
- **工作量**：S（只改注释）；**风险**：低。

### 08-6 候选编辑路径把 core `GraphError` 的 Display 文本当作用户故障文案，与引擎拒绝路径的双语类别键不一致 — [P2] · [架构|可维护] · [proven]
- **证据**：`crates/app/moiren-service/src/service/graph/edit.rs` 全文以 `.map_err(|e| e.to_string())` 收集错误（如 21-29、43-69、518、533-535、556-560），经 `candidate.rs:269-270` 直入 fault：
```rust
// edit.rs:21-29
fn add_bus_input(graph: &mut LogicalGraph, bus: NodeId) -> Result<PortId, String> {
    let node = graph.get_node(bus).map_err(|e| e.to_string())?;
    if node.kind() != NodeKind::Bus {
        return Err(moiren_core::graph::GraphError::FixedPortLayout.to_string());
    }
```
core 侧文案是开发者措辞（`crates/moiren-core/src/graph/model.rs:5-38`）：`"no such node in the graph"`、`"the connection would create a cycle"`、`"only Bus inputs can be added or removed independently, and only Plugin ports can be synced"`。而同类的引擎侧拒绝已映射为用户类别键（`managed/driver/ack.rs:248-259` → `fault_causes::graph_rejection`，键见 zh-CN.yml:1542-1552）。
- **问题**：同一个错误类（图拒绝）有两条呈现路径：engine 编译拒绝走 `GraphRejection` 类别键（已入目录、可翻译）；候选编辑失败走 core Display 原文（未入 zh-CN 目录、未入 `DYNAMIC_KEY_EXCEPTIONS`/ledger——我核对过两处均无 "no such node" 类条目），用户在 fault 气泡里看到的是目录 miss 后回退的开发者英文，且这些动态键完全绕过 i18n 守卫的双向检查——这正是例外清单持续膨胀的同一机制的更糟变体（膨胀变成了漏网）。触发是现实的：向已被占用的 input 拖线（`InputAlreadyConnected`）、对非 Bus 节点加 bus input 等。
- **建议**：给 `edit_candidate`/`ServiceGraph::edit` 的错误聚合点（candidate.rs:269-280 一处即可）加一个"core 错误 → 类别键"的收口：错误串若来自 `GraphError`（把 `map_err` 改为返回 `GraphError` 或小型 `EditError` 枚举，`Display` 分支只在 log），经 `fault_causes::graph_rejection` 投影成既有类别键；edit.rs 各臂手写的英文句子保持现状（它们本来就是目录键风格）。这同时消除 ledger 盲区：类别键已全部在目录里。
- **工作量**：M（需要把 edit.rs 内部错误类型从 `String` 换成轻量枚举或带来源标记；测试断言 cause 文案的同步）；**风险**：低-中（触及 fault 呈现文案，不触及真相状态与持久化格式）。

### 08-7 `configure_session`/`session_spec` 用 `format!("{e:?}")` 生成状态栏错误 — [P3] · [可维护] · [proven]
- **证据**：`crates/app/moiren-service/src/service/graph.rs:754、844`
```rust
spec.validate().map_err(|e| format!("{e:?}"))?;
```
`SessionSpec::validate` 返回 `Result<(), DispatchError>`（app-model/src/model.rs:36-45），Debug 文本即 `"InvalidConfig"` 这类裸枚举名。
- **问题**：错误经 `record_error` 成为 `last_error`/fault cause，UI `t!(snapshot.error.as_str())` 对 `"InvalidConfig"` 目录 miss 后原样显示枚举名。违反 fault_causes.rs 头注释自述的约定（"a stable English sentence that is itself a catalog key"）。触发窗口窄（驱动 Start 前 `driver/mod.rs:155-164` 已先挡掉 block_frames/settings 两类），但 legacy 恢复路径（context.rs:269）同样经过此处。
- **建议**：换成固定目录键（如 fault_causes 增加一条 `"The session summary is invalid"` 类文案），或让 validate 的两个失败域（source/output/增益/block）各自给键。顺手项，可与 08-6 同批做。
- **工作量**：S；**风险**：低。

## 3. 做得好、应保持的（≤5 条，带证据）

1. **令牌门控的快照发布**：每个域自带 `state_epoch`（graph.rs:594-596、core.rs:61-63、exports.rs:91-93），循环只比较 `SnapshotRevision` + `small_snapshot_inputs_match` 才重建深投影（runtime.rs:306-313、publish.rs:110-122），配 `snapshot_builds` 测试计数器断言跳过（context.rs:81-82）。"每 tick 快照重建"的担忧不成立。
2. **故障目录的闭合映射**：`fault_causes.rs` 对每个下层封闭错误枚举逐变体映射（170-189、195-239、276-324），新变体缺键是编译错误，且文件内测试逐条断言 zh-CN 目录命中（326-516）。这是"例外清单膨胀"问题的正确解法模板，08-6 只需把编辑路径接进来。
3. **unsafe 卫生**：全 crate `#[forbid(unsafe_code)]`（mod.rs 各 mod 头），仅有的 2 处 Win32 调用（`recording.rs:342-350` GetLocalTime、`recording/space.rs:220-235` GetDiskFreeSpaceExW）被 `#[allow]` 隔离并有文档。
4. **循环与并发设计**：单槽任务道 + 8 额度完成队列（jobs.rs:92-165、195-255）；空闲时无限 park、owner 存在时才 10ms 轮询（runtime.rs:325-339）；mailbox 用 try_lock + 拒绝计数进快照（mailbox.rs:127-153、model.rs:251-256）——边界都在预算内且事实可见。
5. **测试基建共享**：`Rig`（rig.rs:6-25）+ `FakeBackend`（test-support 导出，mod.rs:48-53）被 managed 全部测试与桌面测试共用；`test_harness.rs` 的 `wait_until`/`wait_for` 带超时断言；persist_tests 与 project/src/tests.rs 的覆盖分界与 crate guide 声明一致（文档行为测试 vs 运行时恢复测试，函数名清单已比对，无成片重复）。

## 4. 已知项现状（只写有变化的；没有就写"无变化"）

- **ack.rs:248 兜底臂：已改善**。现臂为 `E::Graph(reason)` → `fault_causes::graph_rejection(reason)` 类别键 + `log::warn!` 保留变体细节（ack.rs:248-259），`InvalidProcessing`/`Capacity` 也已换成目录键常量（260-269）。不再是字符串兜底。
- **例外清单**：`DYNAMIC_KEY_EXCEPTIONS` 实测 166 条字符串条目（i18n_guards.rs:720-949 区间内 `"` 开头行计数，12-10 记录为 133），仍在增长。新证据：候选编辑路径的 core Display 文本既不在目录也不在例外清单（见 08-6）——伞的覆盖存在盲区，增长问题之外又添漏网问题。
- **X5 巨型内联测试：规模略缩、未拆分**。实测 `graph/tests.rs` 5337（原记 5526）、`managed/tests.rs` 3947（原记 4088）、`persist_tests.rs` 2053（原记 2122）。新证据修正任务假设：harness 并不重复——managed 测试全部经共享 `Rig`+`FakeBackend`，graph/tests.rs 直接测 `ServiceGraph` 不建 `ServiceContext`，publish_tests 自建 `running_context` 是其测试主题本身。剩余可行动项：按主题拆子文件（repo 已有 `#[cfg(test)] #[path = "…_tests.rs"] mod tests` 模式，media/playback.rs:679-681），每个巨型文件拆 2-4 份，S 工作量、低风险。

## 5. 未覆盖 / 未核实

- 只做了头注释/统计/引用扫描、未逐行审：`plugins.rs`、`plugins/worker.rs`、`plugin_cache.rs`、`signals.rs`、`managed/{meters,lifecycle,imports,recordings,analysis,parameters}.rs`、`media/{scan,analysis,import,card}.rs`、`exports/{windows,display_name}.rs`、`graph/{mixer,revisions,sidechain}.rs`、`managed/driver/completions.rs`、`recording/space.rs`、`moiren-project/{storage,model,graph,exports}.rs` 全文。
- `moiren-windows-audio` 侧 `ProfessionalObservationSnapshot`/`EndpointSessions` 的字段构成未展开；08-3 投影代价按消费侧（presentation.rs、vad_sessions UI）评估，未核平台侧序列化/复制成本。
- 所有性能结论为静态推理，未运行测量（只读约束）；`.clone()`/pub fn 计数为正则近似（261/365），与任务给的 263/268 基线口径可能不同。
- 12-10 审计报告原文未读（不在本分片），已知项对比以任务转述数字为准。
- `DYNAMIC_KEY_EXCEPTIONS` 166 条的逐条组成未核（grep 未命中 GraphError Display 原文，但不排除其它措辞的同类键）。
- `mailbox.rs` 的 `try_request()`（mailbox.rs:237-252）生产路径未用、仅测试与桌面测试使用（moiren-app transport_tests）——按"单一消费者"标准算轻微冗余面，因涉及跨 crate 测试用法未列为发现。
