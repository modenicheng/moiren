# 桌面工作站专业性与一致性审查

基线 `b149560e`，修改见 [PR #295](https://github.com/modenicheng/moiren/pull/295)。覆盖 Graph、Mixer、Matrix、Devices、Settings、检查器、状态栏、托盘及共享组件。本文记录证据、已确认的处理范围和后续事项；现行设计规则归 [FRONTEND](../../../FRONTEND.md)，不从历史设计稿直接推导新交互。

## 已修复

P1 指操作失效、数值误导或跨窗口状态污染；P2 指交互不一致和维护风险。源码路径在 [桌面 UI](../../../crates/moiren-app/src/ui/) 或 [共享控件](../../../crates/desktop/moiren-ui-kit/src/widgets/) 下。

| 级别 | 证据与影响 | 修复及验证 |
| --- | --- | --- |
| P1 | `presentation::dbfs_text` 将最小正 f32 格式化为 −897.1 dBFS；原表头在 −96 dBFS 静止，本轮按确认意见将电平与频谱阈值分开。 | Peak / RMS 到静止阈值显示 `−∞ dBFS`。覆盖最小正值、边界两侧、正余量、有限增益。`widgets/meters` 删除重复尾段计算，复用 `FaderScale`，保留标记与零点测试。 |
| P1 | `graph_canvas/knob` 把水平推子的可拖下限当成静音，−60、−120 dB 和零增益无法分辨。 | 快照读数从真实增益格式化；手势范围不变。两类增益分别测三个值。 |
| P1 | `graph/scroll` 把三行滚轮事件当三档；声像实测一步 0.075，检查器一步 0.025。 | 复用 `scroll_step::line_notches`，同一 GPUI 事件现为 0.025。未改变列表、相机或像素手势。 |
| P1 | `editors::start_value_edit` 预填后直接输入 −6 未生效；同时打开 Mixer 与检查器，测试发现同一实体有两处 `editable-editor`。 | 进入数字编辑时全选。推子和平衡编辑按发起面挂载，缓存键同源；用模拟输入和双面板点击复验。两个面读同一快照，不能仅凭局部 ID 相同断言 GPUI 焦点冲突。 |
| P1 | `TrayMixer::new` 重新加载全局主题，测试中主色变为近白色。 | 两窗口共用 `theme::install`，测试主色、焦点环和危险色。 |
| P1 | `status/panels::engine` 运行中显示 Stop，但 `UiState::toggle_transport` 和已有测试明确没有停止请求。 | 只在空闲和失败时显示可用操作。覆盖空闲、启动、运行和失败；未增加服务或硬件操作。 |
| P2 | `status` 未观测即报 XRUN 0，时钟漏查 ASIO；失去节点的设备流回退到 Debug ID。 | 未开始用 `—`，已观测的零保留；设备、时钟、绑定复用借用式目录查询，失联节点不暴露内部 ID。合成快照和统计窗口测试覆盖。 |
| P2 | 发送提示写 −60，但 `commit_send_gain` 接受 −120 至 +24 dB；重复选择当前设置也推进草稿版本。 | 提示取解析器常量；重复选项不写草稿，下拉仍关闭。测试复选版本不变，改选只推进一次。 |
| P2 | 多页复制选择色、输入框、分段、菜单定位和回调，按颜色区分动作与选择。 | 扩展 `ActionButton`，保留普通选择、低强调选择和方角拼接；M/S、DIM 公开开关状态，模式循环不是开关。普通命令没有勾选状态。共用 `text_input`、设置字段和 Graph 下拉；替换取消图标及托盘提示本地化。 |

−120 dBFS 是确认后的电平显示下限，频谱仍用 −96 dB 下限；两者均是显示约定，不是音频门限或强制行业数值。[JUCE Decibels](https://raw.githubusercontent.com/juce-framework/JUCE/master/modules/juce_audio_basics/utilities/juce_Decibels.h) 允许指定负无穷下限，[Audacity](https://manual.audacityteam.org/man/interface_preferences.html) 提供可选表头范围。信号、Clip、编辑参数和缺测状态不套用显示下限。

## 已确认的处理范围

同步至 `96feca22`（#296）后重新核对 Expander 和 Ducker。决定沿用首轮编号，区分本次改动与未获授权的扩展。

| 编号 | 本次处理 | 边界 |
| --- | --- | --- |
| D1–D2 | Graph 与应用会话列表统一报 Windows 音量百分比。指向推子才调整音量，其余区域滚动列表。 | 触控板的惯性滚动不接管相邻推子；不改变媒体列表停靠方式。 |
| D3 | 同一参数共用物理步长，覆盖新加入的闪避器与扩展器。 | 保留不同控件各自的可调范围；声像和声道平衡不是同一个参数。 |
| D4 | 设备行和检查器区分保存的覆盖与未保存编辑。状态栏区分设备实测、运行会话已生效和已保存请求。 | 仅有请求时不声称设备已应用；修改草稿不更改设备探测策略。 |
| D5–D6 | 统一字号层级、危险底色上的文字、选择态、图标操作提示与键盘焦点。复用本地 Tabler 图标并登记 Iconify 来源。 | 保留品牌、专有控件及密集刻度；不替换自绘端口。 |
| D7 | 保留通道条和右侧停靠区现有行为，只纠正规范中尚未实现的描述。 | 不新增单条调宽、拖拽热区、抽屉或项目持久化。 |
| D8 | Matrix 单击选择，双击空位尝试连接，双击已有连接进入确认。检查器断开与删除节点共用确认状态。 | 800 ms 内屏蔽连击，3 s 到期；目标变更、消失均撤销。未改故障提示入口。 |
| D9 | 播放位置、曲目总时长和波形提示共用时钟。 | 满一小时才增加小时位；不改录制时钟或其他单位。 |
| D10 | 分开偏好写盘与项目操作消息，测试排队、成功与失败路径。 | 不变更项目格式、启动或保存策略。 |

## 为什么频谱看起来不平滑

原先的 1/12 倍频程显示每个频带只取一个中心。窄峰经过两个频带的交界时，两边各计入一部分能量，连线再光滑也补不回峰高。[跨频带回归](../../../crates/moiren-app/src/ui/monitoring/spectrum.rs) 用引擎自己的 Hann FFT 测试 48 kHz、1024 点、幅度 0.5 的正弦：约 4117 Hz 的峰比 4 kHz 中心峰低超过 2 dB。现在仍积分同样的带宽，每隔 1/48 倍频程投影一次，交界和两侧的峰值相对中心欠读均小于 0.25 dB。这个结果只针对该测试信号，不是全频段的精度承诺。

- **采集与测量**：EQ 和独立分析器沿用同一套按需窗口和离线程 FFT。默认窗口 8192 帧、步长 1024 帧；独立分析器仍可选其他配置。48 kHz 的默认 FFT 频点间隔约 5.86 Hz。121 → 481 是显示采样点数的改变，不是 FFT 频率分辨率的改变。每个订阅复用一份功率前缀和缓冲，声道间复用；不在回调里计算 FFT。
- **绘制**：[共用绘图模块](../../../crates/moiren-app/src/ui/widgets/plot.rs) 统一底板、网格、坐标映射、裁剪和圆点。谱线在对数频率上做分段单调三次插值，穿过测量点，填充和轮廓使用同一批顶点；静音处断笔。保留原有按时间释放，不用额外延迟掩盖波动。EQ 响应另采精确频段中心，避免窄峰落在绘图采样点之间。
- **观测与设置**：EQ 检查器叠加推子后实测频谱与候选响应，分别使用 dBFS 和 dB。仅显示 EQ 缩略图时无需 FFT。Ducker、Compressor、Gate、Limiter 和 Expander 的圆点均由实测检测电平与实际衰减定位，并随真实电平移动（#295/#297）。观测缺失、过期或失效不画点。

### 离线原生截图

[EQ 叠图](../../designs/screenshots/application/ui-consistency-eq.png) · [独立频谱仪](../../designs/screenshots/application/ui-consistency-spectrum.png) · [Ducker](../../designs/screenshots/application/ui-consistency-ducker.png) · [压缩器](../../designs/screenshots/application/ui-consistency-compressor.png) · [混音器与检查器](../../designs/screenshots/application/ui-consistency-mixer-inspector.png)

重现：`ui_capture` 使用 `gpui-test,vad-integration-probe`。设置 `MOIREN_CAPTURE_GRAPH_LIVE=1`、`MOIREN_CAPTURE_GRAPH_INSPECTOR=1`，用 `MOIREN_CAPTURE_GRAPH_CARDS=Eq,SpectrumAnalyzer,Compressor,Ducker,Expander,Gate,Limiter` 采集 440 Hz 场景。另加 `MOIREN_CAPTURE_GRAPH_BROADBAND=1` 并选择 `Eq,SpectrumAnalyzer`，信号改为 110、440、1760 Hz 和固定种子的宽带噪声。信号由测试后端生成，经过实际处理链，采集等待有效观测，不使用默认展示场景的注入曲线。两张截图并非同一音频窗口。

## D10 独立后续事项

启动策略从后端配置中迁出涉及旧项目兼容与默认值迁移；自动保存是否需要常驻“已保存”指示，取决于写盘确认和失败后的重试语义；快捷键页需要先梳理命令、上下文和冲突检测。这三项未随反馈拆分一起实施。四类动态处理器（Compressor、Gate、Limiter、Expander）的圆点随后已由 #295/#297 落到传输曲线，并跟随实测检测电平与衰减移动。

## 验证边界

锁定依赖运行工作区格式检查、桌面/组件库/服务/引擎全目标 Clippy（各自功能组合、`-D warnings`）与 `cargo test`。桌面库 762 项、集成 42 项、VAD 示例 58 项，组件库 41 项、语言目录 7 项、引擎 589 项（含文档测试）、服务 474 项通过。独立 `rt-check` 影子测试 108 项通过。设备测试保留主线对原生输入初始化可能多刷新一次的限制，另核对无编辑通知不再重建，以及保存前后的来源标签。

未运行默认忽略的两个原生窗口交互、两项计时基准和一项需真实设备的启动测试。原生截图与离线回归不能替代实机声卡、驱动、屏幕阅读器验收，亦不能证明不同显卡或刷新率下的帧耗时。
