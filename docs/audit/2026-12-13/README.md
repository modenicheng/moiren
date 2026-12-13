# 桌面工作站专业性与一致性审查

基线 `b149560e`，修改见 [PR #295](https://github.com/modenicheng/moiren/pull/295)。覆盖 Graph、Mixer、Matrix、Devices、Settings、检查器、状态栏、托盘及共享组件。本文记录证据和待决问题；现行设计规则归 [FRONTEND](../../../FRONTEND.md)，不从历史设计稿直接推导新交互。

## 已修复

P1 指操作失效、数值误导或跨窗口状态污染；P2 指交互不一致和维护风险。源码路径在 [桌面 UI](../../../crates/moiren-app/src/ui/) 或 [共享控件](../../../crates/desktop/moiren-ui-kit/src/widgets/) 下。

| 级别 | 证据与影响 | 修复及验证 |
| --- | --- | --- |
| P1 | `presentation::dbfs_text` 将最小正 f32 格式化为 −897.1 dBFS；`monitoring::REST_DB` 早已让表头在 −96 dBFS 静止。 | Peak / RMS 到静止阈值显示 `−∞ dBFS`。覆盖最小正值、边界两侧、正余量、有限增益。`widgets/meters` 删除重复尾段计算，复用 `FaderScale`，保留标记与零点测试。 |
| P1 | `graph_canvas/knob` 把水平推子的可拖下限当成静音，−60、−120 dB 和零增益无法分辨。 | 快照读数从真实增益格式化；手势范围不变。两类增益分别测三个值。 |
| P1 | `graph/scroll` 把三行滚轮事件当三档；声像实测一步 0.075，检查器一步 0.025。 | 复用 `scroll_step::line_notches`，同一 GPUI 事件现为 0.025。未改变列表、相机或像素手势。 |
| P1 | `editors::start_value_edit` 预填后直接输入 −6 未生效；同时打开 Mixer 与检查器，测试发现同一实体有两处 `editable-editor`。 | 进入数字编辑时全选。推子和平衡编辑按发起面挂载，缓存键同源；用模拟输入和双面板点击复验。两个面读同一快照，不能仅凭局部 ID 相同断言 GPUI 焦点冲突。 |
| P1 | `TrayMixer::new` 重新加载全局主题，测试中主色变为近白色。 | 两窗口共用 `theme::install`，测试主色、焦点环和危险色。 |
| P1 | `status/panels::engine` 运行中显示 Stop，但 `UiState::toggle_transport` 和已有测试明确没有停止请求。 | 只在空闲和失败时显示可用操作。覆盖空闲、启动、运行和失败；未增加服务或硬件操作。 |
| P2 | `status` 未观测即报 XRUN 0，时钟漏查 ASIO；失去节点的设备流回退到 Debug ID。 | 未开始用 `—`，已观测的零保留；设备、时钟、绑定复用借用式目录查询，失联节点不暴露内部 ID。合成快照和统计窗口测试覆盖。 |
| P2 | 发送提示写 −60，但 `commit_send_gain` 接受 −120 至 +24 dB；重复选择当前设置也推进草稿版本。 | 提示取解析器常量；重复选项不写草稿，下拉仍关闭。测试复选版本不变，改选只推进一次。 |
| P2 | 多页复制选择色、输入框、分段、菜单定位和回调，按颜色区分动作与选择。 | 扩展 `ActionButton`，保留普通选择、低强调选择和方角拼接；M/S、DIM 公开开关状态，模式循环不是开关。普通命令没有勾选状态。共用 `text_input`、设置字段和 Graph 下拉；替换取消图标及托盘提示本地化。 |

−96 dBFS 是本产品显示下限，不是音频门限或强制行业数值。[JUCE Decibels](https://raw.githubusercontent.com/juce-framework/JUCE/master/modules/juce_audio_basics/utilities/juce_Decibels.h) 允许指定负无穷下限，[Audacity](https://manual.audacityteam.org/man/interface_preferences.html) 提供可选表头范围。信号、Clip、编辑参数和缺测状态不套用显示下限。

## 待产品确认（未实施）

下列是设计分歧或待核实线索，不是全部已复现的缺陷。P2 影响解释或操作，P3 主要影响视觉与维护。按编号可独立决定。

| 编号 | 位置与分歧 | 可选方向及代价 |
| --- | --- | --- |
| D1 · P2 | `graph_canvas_view/nodes/applications` 的 Windows 会话用 dB，`vad_sessions` 用百分比。 | 全部用 % 与系统音量一致；或保留卡片 dB 并补 % 提示。两者都不能写作实测 dBFS。 |
| D2 · P2 | `graph/scroll`、`virtual_apps`：应用行推子与列表争用滚轮；媒体列表有连续偏移与整行停靠两种预期。 | 悬停推子即微调，或优先滚列表以免误改音量；鼠标按行、触控板连续，还是都停靠整行？ |
| D3 · P2 | `inspector_dials` 与卡片对部分效果参数采用比例步进和物理单位步进；Pan 和声道 Balance 也可能同名。 | 为相同参数统一单位步长和名称，或保留快调与精调差别。需确定增益、阈值、频率、声像各自的手感。 |
| D4 · P2 | `shell/status` 空闲显示请求配置、运行显示实测；`devices/overrides` 徽标和摘要的草稿来源不同。 | 显式并列请求与实际，或在紧凑栏标来源、详情并列；设备是否要加“未保存”第三态？ |
| D5 · P2 | `theme` 与设计稿的行高、细线色、危险按钮文字对比和 9 px 密集刻度存在差异。 | 以设计稿为目标逐项校准，或保留密集例外。危险底色上改深色字或压暗底色应先看双语对比样张。 |
| D6 · P2 | `navigation`、`devices`、`status`、`mixer/routing` 的页签、图标与小命中区不完全一致。 | 统一图标按钮和 Tab 顺序、扩大命中区，或为调音台保留高密度例外。明确设备页签是否沿用工作区样式。 |
| D7 · P2 | `mixer/model` 停靠宽度是会话状态；规范另有通道宽度调整、持久化和窄屏抽屉设想。 | 保留当前布局并修订规格，或另做可调宽度、持久化和窄屏抽屉。后者涉及项目兼容和焦点管理。 |
| D8 · P2 | `matrix`、连接检查器、`fault_popover` 的连接操作、危险确认和故障入口与旧规格不完全一致。 | 确定单击选择与双击连断、是否确认、是否恢复三行错误定位，以及设备目录错误是否只留本页。 |
| D9 · P3 | `media_live` 长曲目采用累计分钟，检查器时长带小时；频率轴、通道及帧单位也有紧凑写法。 | 统一长时钟及单位，或保留窄位短格式并在提示展示完整值。需验证长时钟容器宽度。 |
| D10 · P3 | `settings` 启动策略借用后端字段；`shell/project` 消息槽、保存指示和快捷键入口各有历史约定。 | 是否单独迁移启动策略、拆分偏好与项目消息、常驻保存状态、增设快捷键页？不以本次样式重构改变保存行为。 |

后续工程核查：对照两套画布滚动条的状态所有权再抽取；删除通用推子纵向分支前确认没有画布外使用者；验证小尺寸控件键盘可达性和焦点描边位移。未将这些静态线索当作已证实故障。

## 验证边界

使用锁定依赖，运行 `cargo fmt --all -- --check`，桌面与组件库的全目标 Clippy、GPUI 测试、语言目录测试、VAD 示例测试和 `ui_capture` 默认场景。应用库 695 项通过、2 项忽略；组件库 35 项单测及 2 项集成测试通过。原生截图来自夹具，不代表实机声音、驱动或屏幕阅读器验收。目检 [混音器与检查器](../../designs/screenshots/application/ui-consistency-mixer-inspector.png) 的拼接按钮、读数和未知态。未执行硬件验收，未改实时处理路径。
