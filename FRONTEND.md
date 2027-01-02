# Moiren 前端设计与协作要求

本文件面向后续修改 Moiren UI 的开发者和设计会话，集中记录公共设计要求、资源入口、数据语义与协作约束。更新日期：2026-12-27。

**2026-10-14 UI 框架迁移完成：Slint 已完全移除，桌面 UI 改为 gpui-kit 0.7.3（纯 Rust）。** 下文的 Slint 组件/断点描述是历史设计参考；现行实现见 [moiren-ui-kit](crates/desktop/moiren-ui-kit/src/)（令牌与公共控件）和 [moiren-app](crates/moiren-app/src/ui/)（页面与壳）。设计令牌与配色语义已 1:1 移植。Slint 时代的验收方式作废，控件与应用的 headless 测试分别见[验证门禁](docs/development/verification.md)。

**2026-10-15 应用框架接入：Graph、Mixer、Matrix、Devices 和 Settings 共用 gpui 组件与服务快照。** 页面按工作站需求重新组织，不直接复制 Figma。服务拥有候选 LogicalGraph，支持真实拓扑事务、编译启动、Gain / Balance / Mono / Swap、输入与输出观测，以及项目和偏好保存。当前音频驱动支持多输入、多输出：每个 Source、Sink 独立绑定，多个输入可经 Bus 混合到多个输出；首个输出驱动主时钟，其余输出经有界时钟桥跟随，原生图 IO 为双声道。具体边界见 [Windows 音频后端说明](crates/moiren-windows-audio/README.md)。

使用时按以下顺序判断：用户最新明确要求 → 本文件中的已确认要求 → 当前任务指定的 Figma 设计 → 对应设计文档 → 现有试验实现。仓库工程约束以 [AGENTS.md](AGENTS.md) 与 [开发与协作细则](docs/development/README.md) 为准。设计示例、历史验收记录和助手先前的完成声明不能代替当前验证。

### 2026-10-16 范围更正与实现边界

- 所有 UI 隐藏 revision、候选/活动图版本、请求编号、内部 Session 编号和节点/端口 ID。用户只需要节点名称、音频参数、连接关系和必要的执行结果；内部确认机制保留在服务和状态模型中。
- Graph 节点用通栏分类色标题、左对齐操作、右侧纵向电平和靠下的连接端口。每张卡只放高频操作，细调留在 Inspector。画布网格跟随平移与缩放，降低对比度，缩小时淡出细线。
- 节点卡片与 Inspector 共用旋钮外观；卡片保留高频操作。Compressor、Gate、Ducker、Expander、Limiter 的实际衰减用紧贴输出电平轨的窄黄条显示，无底轨、无峰值灯；静态传输曲线裁切在各自图框内。闪避（Ducker）的卡片保留阈值和深度，画布与 Inspector 共用固定深度阶梯曲线。横轴为侧链电平（dBFS），纵轴为主信号目标增益（dB），Inspector 明示两轴。电平上升达到阈值时，目标增益从 0 dB 降至负深度；阈值移动台阶，深度改变落差。图框、阈值线、TRACK_FILL 与裁切沿用其他动态处理器，以水平 0 dB 为参考。静态曲线不表示时间包络或实测值；检测电平和实际衰减分别来自引擎观测。
- 录音器卡片和 Inspector 的操作随会话状态变化；显示已录时长和磁盘预计剩余时长，未知显示 `—`，不展示文件名或路径。
- 动力学节点（Compressor、Gate、Expander、Ducker、Limiter）开启侧链试听（Audition）后，卡片第二轨右半边以侧链语义色显示 `试听侧链` 徽标（设计 27 §3.1），让听出声音变薄的用户知道原因；Ducker 的旁通徽标优先于它，其余动力学卡片不试听时该半边留空。徽标是请求的投影，不是观测。
- Graph 的横向增益推子采用窄白色圆角滑块，中心细线标出当前值，0 dB 刻线放在双声道电平轨道外侧。点击轨道可定位，抓住滑块拖动时保留鼠标偏移。滚轮微调，双击回到 0 dB。虚拟输入总控沿用 Graph 卡片的细电平柱，旁边配细滑杆，两者等高并共用 Mixer 的增益标尺。应用行使用横向合一控件和应用回环读数。两处 Clip 都只从电平高端的灯条复位。
- Graph 触控板双指滚动按起点分配给画布或控件，不锁定画布平移方向。同一次平移可以斜移或转弯，不必抬手。只有在旋钮、推子或可滚动列表上以纵向为主起手，才由该控件接收这次手势。平移途中经过控件（包括惯性阶段）不调值、不滚动列表。横向起手仍平移；Hand 工具、Shift 滚动和 Ctrl 缩放不调值。
- 虚拟输入和播放列表的右侧细推子保留细轨和窄手柄，交互与 Mixer 竖推子一致：触控板按实际轨道长度跟手，滚轮每格 1 dB，拖动时手柄与读数同步，双击回到 0 dB。
- 左侧接输入，右侧接输出。主端口用细描边的灰色圆环，已连接时圆心显示小圆点；侧链输入端口用指向卡片内侧的等腰小三角，体量与圆环相当，未连接时沿用同样的描边与底色，已连接时内部实心填充并用侧链语义色 `sidechain/active`（见 §5.2）。端口内侧显示声道数；侧链形状的端口显示称呼（术语保持英文）：声明过的侧链显示 `SC`，未经确认的额外输入显示 `AUX`（设计 27 R-8：只有内置动力学节点的端口布局与插件描述符里角色为侧链的总线称 `SC`；`AUX` 可连线、音频行为相同，只是不叫侧链，形状与 `SC` 相同），连线后附实际接入的声道数（如 `SC · 1ch`、`AUX · 2ch`）；形状与文字同时表达角色，不单靠颜色。连线与命中共用锚点。
- 向 Bus 卡片本体拖入连线会新建输入，直接落在已有输入端口上则保留原端口并替换连线。删除或拖走连线时一并移除失去连接的 Bus 输入；替换与撤销不拆成两步。Mixer 的输入选择器同样随连接增删 Bus 输入。
- 画布支持从输入或输出端口开始拖线，显示预览，在相反方向的有效端口松手后提交真实拓扑事务。Escape、空白处或画布外松手取消；Backspace/Delete 删除选中节点及关联连线，也可删除选中连线。输入框获得焦点时沿用文本编辑键，不触发图删除。
- 拖线落到节点本体只会连到主输入；侧链输入必须显式命中端口。
- 点击连线后使用独立高亮，Inspector 展示该连线的起点、终点和发送参数。平移画布（空白处拖动、中键、Hand 工具、触控板滚动）保留节点/连线选择及 Inspector 的开关状态；空白处单击在松手后才清除选择。
- 节点库参考 v0.1.2 Graph 页 `3:4` 及 v0.1.0 `3:5604` 的主体和页脚，提供分类、搜索、点击/拖放创建、当前项目节点列表。Appbar 保留已有带图标的导航，不照搬新版纯文字版本。本地 Tabler 图标可替代手绘图标，不依赖临时远端资源。
- **Inspector 展示当前选中节点或连线，不负责整条链路。整体不采用 v0.1.2 `3:4` 的 Inspector 设计，至多局部参考。** 节点使用独立的低对比属性面板：名称、资源绑定、DSP 参数、Channel Strip 控制、端口和删除操作。连线复用 Graph/Matrix 的属性面板，无选择时显示空态。
- Mixer 视觉参考 v0.1.0 `100:339`（实际 frame `109:330`）及 Studio One 的竖向 Strip。每个真实节点有独立推子、Mute/Solo，声道按钮循环 `N CH → MONO → 各声道 ONLY → SWAP`，不再只控制链路中的第一个 Gain。通道条使用方角外框；Inputs、Sends 标题按钮贴合边框并使用方角；M/S 与 Mode/Dim 组成紧凑的田字格。Dim 激活只改变状态样式，不改写 `DIM` 文本。
- Channel Strip 是逻辑节点的显式处理配置，不插入伪造的图节点。`ONLY` 将所选声道复制到所有输出以便监听；`MONO` 为所有声道平均；`SWAP` 反转声道顺序。Solo 保留所选节点的上游和下游路径，静音平行分支，不改写用户的发送音量或发送静音配置。
- Sends 对应实际出边，音量独立可调，单个 PRE/POST 按钮切换取样点。有 Strip 时 PRE 位于节点 DSP 之后、Strip 推子之前，仍受 Mute/Solo 和声道模式影响；POST 位于推子之后。没有 Strip 的底层 Gain 仍可在其输入取样，其他未定义取样点不能冒充支持。
- Bus/Output 默认停靠右侧并独立横向滚动。通道条保持固定宽度，右停靠区沿用分隔条调整；停靠宽度是会话显示状态，不写入项目。布局不改变逻辑拓扑顺序。
- 电平使用各节点独立的真实推子后 Sample Peak/RMS、三色分区（低于 −6 dBFS、−6 至 0 dBFS、0 dBFS 以上）和逐声道 Clip 保持，内部浮点信号保留正值余量；点击电平区域复位 Clip。可见 Strip 才订阅对应节点，滚出视口、隐藏和停止后释放；未绑定、未运行或候选尚未确认时显示未知，不复制别的节点读数。频谱仪和 EQ 检查器只绘制本节点的实测频谱，未观测时不补造 FFT。
- 所有编辑直接生效，没有 Apply 步骤。Strip 增益/平衡/模式/静音/独奏/Dim 与发送音量/声像/静音走实时参数通道（下一音频块生效，零重编译）；结构性编辑（增删节点/连线、PRE/POST 切换、绑定等）与 undo/redo 在 200ms 尾沿防抖后自动重建并原子切换，失败时继续运行旧图并在下一次编辑时重试。普通参数修改不触发重建；未准备好的 EQ 参数走重建例外。电平表跟随运行中的会话而不是版本号，编辑与重建切换期间不熄灭。

本文区分 3 类信息：公共要求包括功能保留、组件复用、语义变量和最新范围更正；目标设计规格包括导航、框架与密度方案；当前资源快照包括色值、字体、尺寸和节点 ID。后两类为设计与实现提供基准，可以随新设计更新，不应因写入本文而变成不可调整的要求。

## 1. 必须先记住的要求

- 设计应专业、简约、现代、紧凑，适合长时间音频路由与监听工作。丰富功能通过清晰层级表达，不靠增加装饰或堆叠卡片。
- 所有页面共享主题变量、组件、图标和状态语义。可配置的颜色、圆角、padding、间距、尺寸、描边、字体与透明度应进入公共设计系统。
- 相关内容使用自动布局（Auto Layout）。保持随内容、密度和窗口尺寸变化的能力，不能只在截图尺寸下成立。
- **该用按钮组件就用按钮组件。** 复用组件实例，不能用普通 Frame、Rectangle 和文字手绘一个外观相似的按钮。
- 先在组件库中新建设计 Frame，完成零件、组件与整体试样的验证，再替换现有组件及页面实例。
- 用户指定了局部范围，就只修改该范围。不要把「某个表格去圆角、去边框」扩大为整个页面、组件库 Section 或全局主题的样式清理。
- **Matrix 只有内部表格采用直角、无边框。外部容器、筛选、按钮、搜索框、摘要与 Inspector 保留各自的圆角和边框。**
- Mixer 采用已授权旧设计的竖向通道条、细轨推子、刻度和电平表语言；保留 Mono、Swap、Dim 等功能。底部 3 张目的地卡片可以取消。
- 不把未知实时数据画成 0，不把候选配置标成活动配置，不把 Accepted 当成 Applied，不把原型控件表示成已接入运行时。
- Figma 设计任务与源码实现任务分开。只要求改设计时，不顺手修改 Rust 源码。
- 每个小组件与有意义的设计块都要实际导出并目视检查，发现问题先修复，再组装下一层。
- 永远不自己绘制 Icon ，要么使用 Figma 自带的， 要么去 Iconify 下载 Apache/MIT 协议的开源图标（优先 Material 系列）

## 2. 产品定位与共享模型

Moiren 是 Windows 原生实时音频路由与监听工作站。现行实现是 Rust + gpui-kit；设计通过原生组件、布局和轻量绘制实现，不以浏览器技术、Electron 或 WebView 为前提。

Graph、Mixer、Matrix 展示同一份音频图：

| 视图 | 主要职责 |
| --- | --- |
| Graph | 节点、端口、拓扑和信号流，解释连接关系 |
| Mixer | 通道或节点的参数、增益结构、电平与监听控制 |
| Matrix | 大规模输出侧到输入侧的连接关系、选中交点和路由详情 |
| Devices | 设备目录、每设备的流配置与运行监控（含虚拟设备与时钟总览） |
| Settings | 音频、界面、插件与诊断等应用偏好 |

共享的是图对象身份、Session、资源、参数、请求与确认状态。各视图的相机、排序、筛选、折叠和滚动属于展示状态，不应产生另一份拓扑权威。不能将「共享 LogicalGraph」解释成「只有 Graph 页面可以编辑」。多视图统一编辑以服务侧候选 LogicalGraph 为准，规则见 [app-ui.md](docs/development/app-ui.md)。

「仿专业 DAW」指 Mixer 的布局、控制精度与信息密度。当前产品范围不包含时间线、编曲、波形编辑、MIDI、自动化轨道或插件市场；Mixer 以真实 Inputs 取代 Insert 区域。

统一视图保留 NodeId、PortId、EdgeId 身份：Mixer Strip 展示现有节点及其显式处理配置；Matrix 表达直接连接，不混同间接可达关系；多个 Sink 不合并成特殊 Master。端口承载完整多声道流，输入最多连接 1 条边，输出可扇出，连接受 DAG 与声道数校验约束。PreFader 的具体边界见本文件 2026-10-16 更正，不暗示隐式混音或声道数转换。

## 3. Figma 与参考资源

### 3.1 工作文件与允许的参考范围

主工作文件为 [Moiren UI v0.1.2](https://www.figma.com/design/dnmEP4We8cGHc0GK33mOeg/Moiren-UI-v0.1.2)，file key 为 `dnmEP4We8cGHc0GK33mOeg`。

最初的独立重设计要求只读取 [Logo 参考节点](https://www.figma.com/design/axX8ZopKhTi9XfcfoLotiP/Moiren?node-id=20-613)，避免旧 UI 干扰。之后用户明确授权了特定旧设计的移植和参考。这个授权限于指定节点及理解其内容所需的子树，不代表可以扫描所有旧文件。

| 参考资源 | 范围与用途 |
| --- | --- |
| [Logo：20:613](https://www.figma.com/design/axX8ZopKhTi9XfcfoLotiP/Moiren-UI-v0.1.0?node-id=20-613) | 品牌来源；其余同文件内容没有自动获得参考授权 |
| [Graph v0.1.1：5:5](https://www.figma.com/design/U0TbolCFMgquGCzZhlCwiV/Moiren-UI-v0.1.1?node-id=5-5) | 已授权节点对比参考：保留有意义的颜色区分，解决内部 Port 占空间与几何风格不统一的问题 |
| [Graph v0.1.0：3:5661](https://www.figma.com/design/axX8ZopKhTi9XfcfoLotiP/Moiren-UI-v0.1.0?node-id=3-5661) | 已授权对比参考：改善信息不足、缺少图标与颜色区分缺乏语义的问题 |
| [Graph 手绘版本：5:977](https://www.figma.com/design/axX8ZopKhTi9XfcfoLotiP/Moiren-UI-v0.1.0?node-id=5-977) | 已授权参考 Meter 细节；节点整体仍需提升差异表达与易用性 |
| [用户修改的 Node Header：316:23](https://www.figma.com/design/dnmEP4We8cGHc0GK33mOeg/Moiren-UI-v0.1.2?node-id=316-23) | 用户要求将该 Header 移植到其他新节点；后续任务先核对其当前内容与引用 |
| [旧 Matrix：27:15644](https://www.figma.com/design/7SkG0urUPleASo1WHZW2k9/Moiren?node-id=27-15644) | 已授权组件化移植、主题化并替换工作文件中的 Matrix |
| [旧 Mixer：27:14931](https://www.figma.com/design/7SkG0urUPleASo1WHZW2k9/Moiren?node-id=27-14931) | 已授权沿用布局与绘制语言，保留新设计的丰富控制功能 |
| [旧 Compact 布局：27:16749](https://www.figma.com/design/7SkG0urUPleASo1WHZW2k9/Moiren?node-id=27-16749) | 用户指定的紧凑排版参考，限于该节点与相应布局用途 |

本地品牌资产位于 [assets/logos/](assets/logos/)。直接复用 Moiren 标志及对应尺寸资源，不重画或以通用图标替代品牌。

### 3.2 文件结构

| 页面 | 内容 |
| --- | --- |
| `00 Foundations` | Logo、基础变量、文字样式与层级 |
| `01 Components` | 公共组件、变体、组件预览及 Slint 实现索引 |
| `02 Shell` | 应用框架 |
| `03 Graph` | Graph 页面 |
| `04 Mixer` | Mixer 页面 |
| `05 Matrix` | Matrix 页面 |
| `06 Devices` | Devices 页面 |
| `07 Settings` | Settings 页面 |
| `08 Prototype` | 交互原型、状态展示与 QA 组合 |

组件库按 `00 Icons`、`01 Navigation & Actions`、`02 Fields & Parameters`、`03 Feedback & Overlays`、`04 Shell & Panels`、`05 Monitoring`、`06 Graph`、`07 Mixer`、`08 Matrix`、`09 Devices & Diagnostics`、`10 Slint Implementation Index` 分区。

### 3.3 常用入口

下表是 2026-10-14 的只读核对结果。节点可能被移动、替换或删除；组件名称与所属页面用于重新定位，ID 不能当作永久 API。

| 资源 | 工作文件入口 |
| --- | --- |
| Logo 与品牌 | [00 Foundations / Brand：4:77](https://www.figma.com/design/dnmEP4We8cGHc0GK33mOeg/Moiren-UI-v0.1.2?node-id=4-77) |
| 图标库 | [Library / 00 Icons：96:6034](https://www.figma.com/design/dnmEP4We8cGHc0GK33mOeg/Moiren-UI-v0.1.2?node-id=96-6034) |
| 导航与按钮 | [Library / 01 Navigation & Actions：96:6035](https://www.figma.com/design/dnmEP4We8cGHc0GK33mOeg/Moiren-UI-v0.1.2?node-id=96-6035) |
| 参数控件 | [Library / 02 Fields & Parameters：96:6036](https://www.figma.com/design/dnmEP4We8cGHc0GK33mOeg/Moiren-UI-v0.1.2?node-id=96-6036) |
| Graph 组件 | [Library / 06 Graph：96:6040](https://www.figma.com/design/dnmEP4We8cGHc0GK33mOeg/Moiren-UI-v0.1.2?node-id=96-6040) |
| Graph 大 / 小窗口 | [181:23](https://www.figma.com/design/dnmEP4We8cGHc0GK33mOeg/Moiren-UI-v0.1.2?node-id=181-23) / [190:316](https://www.figma.com/design/dnmEP4We8cGHc0GK33mOeg/Moiren-UI-v0.1.2?node-id=190-316) |
| Mixer v2 设计板 | [390:52](https://www.figma.com/design/dnmEP4We8cGHc0GK33mOeg/Moiren-UI-v0.1.2?node-id=390-52) |
| Mixer v2 通道条 / Master | [411:12564](https://www.figma.com/design/dnmEP4We8cGHc0GK33mOeg/Moiren-UI-v0.1.2?node-id=411-12564) / [408:23](https://www.figma.com/design/dnmEP4We8cGHc0GK33mOeg/Moiren-UI-v0.1.2?node-id=408-23) |
| Mixer 大 / 小窗口 | [192:23](https://www.figma.com/design/dnmEP4We8cGHc0GK33mOeg/Moiren-UI-v0.1.2?node-id=192-23) / [193:561](https://www.figma.com/design/dnmEP4We8cGHc0GK33mOeg/Moiren-UI-v0.1.2?node-id=193-561) |
| Matrix 组件区 | [Library / 08 Matrix：96:6042](https://www.figma.com/design/dnmEP4We8cGHc0GK33mOeg/Moiren-UI-v0.1.2?node-id=96-6042) |
| Matrix 内部路由表格 | [Matrix Routing Grid：356:23](https://www.figma.com/design/dnmEP4We8cGHc0GK33mOeg/Moiren-UI-v0.1.2?node-id=356-23) |
| Matrix 总组件 | [Matrix Workspace：357:247](https://www.figma.com/design/dnmEP4We8cGHc0GK33mOeg/Moiren-UI-v0.1.2?node-id=357-247) |
| Matrix 大 / 小窗口 | [195:23](https://www.figma.com/design/dnmEP4We8cGHc0GK33mOeg/Moiren-UI-v0.1.2?node-id=195-23) / [196:251](https://www.figma.com/design/dnmEP4We8cGHc0GK33mOeg/Moiren-UI-v0.1.2?node-id=196-251) |

## 4. 公共布局与视觉语言

### 4.1 应用框架

- 顶部只有 1 层应用栏，目标高度为 44 px。左侧放 Logo 与 Project / Session 菜单；中部放工作区导航；右侧放引擎操作、Settings 和窗口按钮。
- Graph、Mixer、Matrix、Devices 是 4 个平级工作区。Settings 从窗口按钮左侧的齿轮进入，不是第 5 个平级页签。
- 导航使用文字与克制的紫色下划线，避免厚重按钮包围和额外导航栏。
- 底部 28 px 状态栏集中表达详细引擎信息，如格式、块大小、延迟、时钟、CPU、XRUN、保存状态与错误入口。顶部与底部不要重复堆放诊断信息。
- 页内工具放在对应内容区。页面控件不得再增加第 2 条全宽应用栏。
- 当前无 Scene 切换菜单；Project / Session 菜单承接新建 / 打开 / 保存与恢复入口。
- App Toolbar、Engine Status Bar 和窗口按钮在所有页面复用公共组件，不逐页重画。

### 4.2 密度与响应式

目标验收尺寸为 1440 × 900 和 1024 × 720。同一套组件与统一设计密度，靠窗口自适应（而非两套密度变量）适配两种尺寸。窄窗断点为 `NARROW_WINDOW_BREAKPOINT = 1200 px`，窗口下限 `940 × 600`；2026-12-27 起不再提供 Comfortable / Compact 密度模式与 Settings 密度开关（见 [docs/TODO.md](docs/TODO.md) 当日决议）。

- 优先保证画布、通道条、表格等主要工作面。小窗口使用滚动、抽屉、折叠和文本优先级调整，不将所有控件等比缩小。
- 项目名称、设备名称应有约束宽度、换行或省略策略，不能裁掉一半字符。必要时通过 Tooltip 显示完整内容。
- Library 与 Inspector 在窄窗布局中使用行内弹簧折叠侧栏（非浮层抽屉），互斥展开避免同时挤压画布；设备详情沿用窄窗响应式折叠。
- Mixer 通道区可横向滚动；Matrix 支持两轴滚动与冻结表头。
- 保持可用点击区域、键盘焦点和数值可读性。先隐藏低优先级说明，再考虑收起关键读数或状态。
- 世界坐标、窗口逻辑尺寸与截图物理像素分开处理；高 DPI 不应改变端口与连线的对应位置。

### 4.3 视觉层级

目标设计采用深色工作站：石墨与近黑工作面，紫色品牌交互，青色输入信号，蓝色输出，琥珀色候选与等待，红色错误与 Clip。Graph 节点另有分类色，见第 5 节。这些映射来自设计规格与当前变量；用户对 Graph 颜色的直接要求是区分有意义、统一且可读，没有规定整卡必须使用彩色背景，也没有规定连线按源端口着色或具体方向配色。

层级主要由亮度、间距、细边框与受控背景色建立。避免玻璃效果、大面积装饰渐变、过量发光和粗大胶囊控件。圆角与边框是否存在取决于组件职责；Matrix 的内部表格例外不能扩展为全局规则。

正文对比度达到 WCAG 2.1 AA；状态同时通过文本、图标或形状表达。动效短且服务于操作反馈与空间关系，不干扰电平、数值和长时间工作。

## 5. 主题、变量与排版

### 5.1 变量结构

Figma 的公共变量分为以下集合：

| 集合 | 用途 | 当前模式 |
| --- | --- | --- |
| `Moiren / Primitives` | 基础调色板，语义颜色的别名来源 | Value |
| `Moiren / Color` | 背景、文字、描边、状态、信号与节点分类 | Dark |
| `Moiren / Spacing` | padding 与间距 | 单模式（统一设计密度，2026-12-27 起） |
| `Moiren / Geometry` | 圆角与描边宽度 | Value |
| `Moiren / Size` | 控件、图标、工具栏与点击区域尺寸 | 单模式（统一设计密度，2026-12-27 起） |
| `Moiren / Alpha` | tint 透明度 | 单模式 |

代码侧由 [theme.rs](crates/desktop/moiren-ui-kit/src/theme.rs) 统一组织，按 Primitives → Semantic Tokens 分层（参考 shadcn/ui 与 Material 3）：Primitives 含 `space`、`radius`、`stroke`、`size`、`alpha`、`typography`（新增 `TextStyle { family, size, line_height, weight }` 结构体与角色常量）；Semantic Tokens 含 `surface`、`fg`、`border`、`accent`、`status`、`signal`、`node` 颜色角色，以及独立的 `meter` 调色板。`meter` 与 `status/*` 彻底解耦，电平表、Clip 灯、红区、衰减条与 Peak Zone 一律取 `meter/*`，不得借用 `status` 令牌。旧顶层扁平常量名（如 `WINDOW_BG`、`SURFACE`、`TEXT`、`BORDER`、`WARNING`、`DANGER`、`SIDECHAIN_ACTIVE`、`METER_PEAK_ZONE`、`NODE_SOURCE` 等）保留为指向新语义令牌的别名，未迁移调用点零破坏；公共控件的令牌入口见 [theme/controls.rs](crates/desktop/moiren-ui-kit/src/theme/controls.rs)。

当前 Figma 颜色集合只有 Dark，不能声称 Light 已完成。主题化要求组件引用语义变量并能统一调整；实现其他主题时同样遵守这些角色与对比度要求。

颜色从 Primitives 经语义别名进入组件。页面不要自行复制 HEX；实现应提供对应的 Theme token（[theme.rs](crates/desktop/moiren-ui-kit/src/theme.rs)），并在公共组件中使用。下表 HEX 仅用于核对当前设计，不是要求到处写死。侧链语义色（`sidechain/active`）是独立的新增颜色，不复用琥珀（候选与等待、卡片窄衰减条）、青（信号）或红（错误与 Clip）；试听徽标、侧链端口的已连接态、外部侧链检测工作点、Ducker 的增益衰减（GR）条与检测电平条共用它。色值 `#a3e635` 已在截图里确认与琥珀可区分（2026-12-12：1024 × 720 窗口，画布缩放 0.68 / 1 / 2，含三角形紧贴琥珀色卡片描边的最不利情形；截图见 `docs/designs/screenshots/2026-12-12-sidechain-ports/`），登记见下表；1440 × 900 下的目检并入实机验收。

### 5.2 当前颜色参考

| 角色 | Token 与 Dark 值 | 代码常量（`moiren_ui_kit::theme::`） |
| --- | --- | --- |
| 工作面 | `bg/canvas`：`#090b0f` | `surface::CANVAS` |
| 工具栏 / 面板 | `bg/toolbar`、`bg/panel`：`#11151b` | `surface::PANEL` |
| 浮层 | `bg/overlay`：`#11151b` | `surface::OVERLAY` |
| 弱面板 / 抬升控件 / 输入 | `bg/panel-subtle`、`bg/raised`、`bg/input`：`#1b2028` | `surface::RAISED` / `surface::INPUT` |
| 悬停 / 按下控件面（代码专有） | `#2a3238` | `surface::INTERACTIVE` |
| 禁用控件底（代码专有） | `#0e1015` | `surface::DISABLED` |
| 推子 / 滑杆轨道填充（代码专有） | `#434d5b` | `surface::TRACK` |
| 分隔线（代码专有） | `#1b2226` | `border::HAIRLINE` |
| 弱描边 | `border/subtle`：`#1b2028` | `border::SUBTLE` |
| 默认描边 | `border/default`：`#2a303a` | `border::DEFAULT` |
| 强描边 | `border/strong`：`#303a40` | `border::STRONG` |
| 卡片描边 / 滚动条把手（代码专有） | `#49525a` | `border::GRIP` |
| 焦点描边 | `border/focus`：`#a985f0` | `border::FOCUS` |
| 主文字 | `text/primary`：`#f6f8fa` | `fg::PRIMARY` |
| 次要文字 | `text/secondary`：`#b4bcc8` | `fg::SECONDARY` |
| 弱化文字 | `text/muted`：`#8c96a6` | `fg::MUTED` |
| 禁用文字 | `text/disabled`：`#3a424e` | `fg::DISABLED` |
| 页签禁用文字（代码专有） | `#6e7887` | `fg::TAB_DISABLED` |
| 品牌填充上的文字 | `text/on-accent`：`#ffffff` | `fg::ON_ACCENT` |
| 亮状态填充上的深墨 `text/on-warning` / `text/on-danger` / `text/on-info` / `text/on-success`（代码专有，WCAG AA 对比度契约） | `#090b0f` | `fg::ON_WARNING` / `fg::ON_DANGER` / `fg::ON_INFO` / `fg::ON_SUCCESS` |
| 品牌主色 | `accent/primary`：`#7549c6` | `accent::DEFAULT` |
| 品牌悬停 | `accent/hover`：`#8158d9` | `accent::HOVER` |
| 品牌按下 | `accent/pressed`：`#6232a6` | `accent::PRESSED` |
| 品牌弱化底 | `accent/muted`：`#35165f` | `accent::MUTED` |
| 输入信号 | `signal/input`：`#22d3ee` | `signal::INPUT` |
| 输出信号 | `signal/output`：`#60a5fa` | `signal::OUTPUT` |
| 活动信号 | `signal/active`：`#a985f0` | `signal::ACTIVE` |
| 非活动信号 | `signal/inactive`：`#3a424e` | `signal::INACTIVE` |
| 通用信息状态 | `status/info`：`#60a5fa` | `status::INFO` |
| 成功状态 | `status/success`：`#22d3ee` | `status::SUCCESS` |
| 警告状态 | `status/warning`：`#fbbf24` | `status::WARNING` |
| 危险状态 | `status/danger`：`#f87171` | `status::DANGER` |
| 危险态悬停 / 按下 / 禁用 / 淡红底（代码专有） | `#f97e7e` / `#d05f5f` / `#52262b` / `#f87171 @ 0.12` | `status::DANGER_HOVER` / `status::DANGER_PRESSED` / `status::DANGER_DISABLED` / `status::DANGER_WASH` |
| 窗口关闭按钮按下（代码专有） | `#b2333d` | `status::CLOSE_PRESSED` |
| 业务状态 | `state/pending`：`#fbbf24`；`state/unavailable`：`#667080`（仅图标/边框/禁用格，文本可读性用 `fg::MUTED`）；`state/prototype`：`#c6a9f7` | `state::PENDING` / `state::UNAVAILABLE` / `state::PROTOTYPE` |
| 芯片成对色（代码专有） | `NEUTRAL` / `SELECTED` / `ACCENT` / `WARNING` / `DANGER` / `SIDECHAIN` | `chip::{NEUTRAL, SELECTED, ACCENT, WARNING, DANGER, SIDECHAIN}` |
| 侧链 | `sidechain/active`：`#a3e635` | `signal::SIDECHAIN` |

2026-12-27 拍板：`border/strong` 以代码值 `#303a40` 为准；`moiren-app` 与 `moiren-ui-kit` 组件代码统一引用上述语义模块路径（`surface`/`fg`/`border`/`accent`/`status`/`state`/`signal`/`node`/`chip`/`meter`），旧扁平别名仅在 `moiren_ui_kit::theme` 暂作兼容导出，由源码守卫测试阻止重新引入。

电平表、Clip 灯、红区、衰减条与 Peak Zone 使用独立的 `meter` 调色板：

| 角色 | Token 与 Dark 值 | 代码常量（`moiren_ui_kit::theme::`） |
| --- | --- | --- |
| 电平安全区 | `meter/safe`：`#22d3ee` | `meter::SAFE` |
| 电平高区 | `meter/high`：`#fbbf24` | `meter::HIGH` |
| 电平削波 | `meter/clip`：`#ef4444` | `meter::CLIP` |
| Clip 灯静息（代码专有） | `#49525a` | `meter::CLIP_IDLE` |
| Peak Zone（代码专有） | `#000000 @ 0.45` | `meter::PEAK_ZONE` |
| 卡片 / 检查器增益衰减条 | `meter/reduction`：`#fbbf24` | `meter::REDUCTION` |
| 侧链电平 | `meter/sidechain`：`#a3e635` | `meter::SIDECHAIN` |
| 电平轨道底（代码专有） | `#090b0f` | `meter::TRACK` |

独立调色板：与 `status/danger #f87171` 明确分离，电平表 / Clip 灯 / 红区 / 衰减条 / Peak Zone 一律取 `meter/*`。

Graph 分类有独立语义，不与 Selected、Pending 或实时电平混为一谈：

| 分类 | 主色 Token | 主色 | 代码常量（`moiren_ui_kit::theme::`） | tint / chip 值 |
| --- | --- | --- | --- | --- |
| Source | `node/source` | `#34d399` | `node::SOURCE` | `#065f46` / `#047857` |
| DSP | `node/dsp` | `#a985f0` | `node::DSP` | `#4a2281` / `#6232a6` |
| Sink | `node/sink` | `#fbbf24` | `node::SINK` | `#92400e` / `#b45309` |
| Analysis | `node/analysis` | `#22d3ee` | `node::ANALYSIS` | `#155e75` / `#0e7490` |
| Utility | `node/utility` | `#8c96a6` | `node::UTILITY` | `#3a424e` / `#667080` |

卡片标题底色统一经 `node::header_tint(color)`（`alpha::TINT = 0.25`），专门的 tint / chip HEX 暂无代码常量（规划中）。分类背景分别引用 `node/<category>/tint`、`node/<category>/chip`。透明度引用 `alpha/tint-10`、`alpha/tint-16`、`alpha/tint-25`、`alpha/tint-40`，分别为 0.10、0.16、0.25、0.40；代码对应 `alpha::SELECTION`（0.10）、`alpha::SOFT`（0.16）、`alpha::TINT`（0.25）、`alpha::STRONG_TINT`（0.40）。不要用父级整体 opacity 代替完整的 Disabled / Unavailable 配色。

### 5.3 间距与尺寸

| Spacing Token | px |
| --- | --- |
| `spacing/1` | 4 |
| `spacing/2` | 8 |
| `spacing/3` | 12 |
| `spacing/4` | 16 |
| `spacing/5` | 20 |
| `spacing/6` | 24 |
| `spacing/8` | 32 |
| `spacing/10` | 40 |
| `spacing/12` | 48 |

| Size Token | px |
| --- | --- |
| `size/control-sm` | 28 |
| `size/control-md` | 32 |
| `size/control-lg` | 36 |
| `size/toolbar` | 44 |
| `size/statusbar` | 28 |
| `size/icon` | 16 |
| `size/panel-header` | 36 |
| `size/hit-target` | 32 |

Geometry：`radius/xs = 2`、`radius/sm = 4`、`radius/md = 6`、`radius/lg = 8`、`radius/full = 999`；`stroke/thin = 1`、`stroke/accent-bar = 2`、`stroke/focus = 2`，单位为 px。控件尺寸阶梯单套（`Xs` 28 px 高 / 6 px 内边距、`Small` 28 / 8、`Medium` 32 / 12、`Large` 36 / 16），不再有 Comfortable / Compact 两套内边距。

这些是设计系统标尺，不意味着每个角色都使用同一圆角。新增几何参数先查可复用变量；没有合适角色时集中新增，不在多个零件内复制魔数。图形自身需要固定几何时，集中定义，并保持外层布局可适应内容。

### 5.4 字体与文字样式

当前 Figma 使用 Inter 与 Cascadia Mono。早期文档出现 Segoe UI Variable、JetBrains Mono 或旧配色，不能混合为新的统一规格。Windows 字体回退与实际渲染应在实现阶段验证。

Figma 侧的文字样式：

| 样式 | 字体与字重 | 字号 / 行高，px |
| --- | --- | --- |
| `UI/Title` | Inter，600 | 20 / 26 |
| `UI/Heading` | Inter，600 | 15 / 20 |
| `UI/Body` | Inter，400 | 13 / 18 |
| `UI/Label` | Inter，500 | 12 / 16 |
| `UI/Label Small` | Inter，500 | 11 / 14 |
| `UI/Caption` | Inter，400 | 10 / 14 |
| `Mono/Metric` | Cascadia Mono，400 | 11 / 14 |
| `Mono/Metric Small` | Cascadia Mono，400 | 10 / 12 |
| `Mono/Value` | Cascadia Mono，600 | 12 / 16 |

代码侧以排印角色为准（`moiren_ui_kit::theme::TextRole`，`RoleText::text_role` 一次应用字族、字号、行高与字重，调用点不再拼四个松散常量）：

| 角色 | 字体与字重 | 字号 / 行高，px | 用途 |
| --- | --- | --- | --- |
| `Title` | Inter，700 | 20 / 26 | 预留，仅画廊 |
| `Heading` | Inter，700 | 15 / 20 | 页面 / 设备 / 托盘标题、空态标题 |
| `Body` | Inter，400 | 13 / 18 | 根正文、Large 按钮；卡片内分组标题（`SectionTitle::group`）以 700 渲染 |
| `Label` | Inter，400 | 12 / 16 | 标签、Small / Medium 按钮、名称、路由行名、状态栏项、弹层行、录入被拒提示行 |
| `LabelStrong` | Inter，700 | 12 / 16 | 条名、节 / 组标题、kicker、caption、徽标、强调页签 |
| `LabelSm` | Inter，400 | 11 / 14 | 仅托盘绑定行与 `ControlSize::Xs` 紧凑控件例外 |
| `MetricXs` | Cascadia Mono，400 | 10 / 12 | 推子尺标、通道标签、混音底读数 / 发送读数、芯片 / 端口提示、Matrix 列头 SC / AUX |
| `MetricSm` | Cascadia Mono，400 | 11 / 14 | 画布旋钮读数、只读属性行的等宽值 |
| `Metric` | Cascadia Mono，400 | 12 / 16 | 状态栏只读读数、面板线程率 / CPU、媒体计时 |
| `Value` | Cascadia Mono，600 | 12 / 16 | 拨盘 / 推子值、录制时钟、混音条增益 |

规则：Inter 只用 400 / 700——Microsoft YaHei 回退没有 500 / 600 档，500 会吸附到 400、600 到 700，同一行中英混排会因此出现两种字重；Cascadia Mono 只用 400 / 600，全仓字重三档。中文 ≥12 px（仅托盘绑定行 11 px 例外），ASCII / 数字地板 10 px；等宽只用于数字、单位与短标签。Inter 与 Cascadia Mono 都内嵌于应用并在同一次 `add_fonts` 注册（`crates/moiren-app/assets/fonts/`，SIL OFL 1.1，随附许可证），组件几何与等宽列不依赖系统已装字体（Windows 10 没有 Cascadia Mono，gpui 的字族回退也不会落到另一款等宽字体）。

数值使用等宽字体，避免电平、dB、Hz、revision 和 frame 更新时横向跳动。显示单位与正负号，并区分 `−∞`（增益为零，或实测电平已到显示下限）与 `—`（未知）。移植旧设计时不机械保留过小字号；在 100% 下检查标签与刻度可读性。

## 6. 组件、图标与交互复用

### 6.1 公共组件

已有组件适用时使用实例和属性覆盖，保持与母版的关系。Figma 与 gpui 实现都应遵守这个原则。

| 需求 | Figma 组件 / 集合 | 当前 ID |
| --- | --- | --- |
| 主操作 / 危险操作 | `Button / Filled`，Primary / Danger | `49:238` |
| 次操作 / 轻操作 | `Button / Quiet`，Secondary / Ghost | `51:358` |
| 图标按钮 | `Icon Button / Standard` | `52:448` |
| 可选中图标按钮 | `Icon Button / Toggle` | `54:488` |
| 窗口操作 | `Window Button` | `56:512` |
| 文本 / 搜索 / 下拉 | `Text Field` / `Search Field` / `Select` | `64:806` / `64:929` / `65:864` |
| 数值与选择 | `Numeric Field` / `Checkbox` / `Switch` / `Segmented Control` | `68:1461` / `65:974` / `66:944` / `111:6447` |
| 框架 | `App Toolbar` / `Engine Status Bar` | `82:2929` / `82:3143` |
| 面板与抽屉 | `Dock Panel` / `Panel Header` / `Side Drawer` / `Bottom Drawer` | `81:2402` / `81:2250` / `81:2669` / `82:2670` |

标准按钮包括 Small / Medium / Large，以及 Default、Hover、Pressed、Focus、Disabled 等适用变体。选择状态、错误状态、Tooltip、Menu、Dialog、Toast、Empty / Loading / Error 等使用各自公共组件。

**桌面实现约定（GPUI）**：先找 [共享控件](crates/desktop/moiren-ui-kit/src/widgets/)，缺少表现形式先扩展原组件。页面负责数据、动作、可用条件与布局，不再按页面复制颜色、焦点环和按下态。主窗口和托盘都通过 [同一主题入口](crates/moiren-app/src/ui/theme.rs) 初始化；切换基础主题后须重新应用工作站配色。

**布局原语（`moiren_ui_kit::widgets::layout`）**：阅读列、卡片壳、节标题、只读属性行与浮层壳是 kit 的纯视觉 `IntoElement`——`ReadingColumn`、`CardShell::{stack, group}`、`SectionTitle::{group, rail, caption}`、`PropertyRow`、`PopoverSurface::{panel, menu}`——零事件回调、零 `ScrollHandle`、不读应用状态、不在根上带 `flex_1` 或尺寸；每个元素原语实现 `Styled`，调用方用 `.gap(px(..))`、`.pb(..)` 在角色默认值之上精修。事件必须留在同一元素上的位点用皮肤函数（状态栏项的 `status_item_skin(el, open, fill)`：id、hover / click 与 150 / 220 / 140 ms 状态机仍在调用方元素上）。规则：左轨只有两级，16（`RAIL_PAD`，面板直属的按钮 / caption / 空态）与 24（`RAIL_CONTENT`，节标题与节正文），Library 的 gutter 同为 16、模板卡自留 8 使正文落 24；680（`READING_COLUMN`）是唯一版心，Devices 的四个页签在页面左侧的 `SideRail` 内，内容列（`ReadingColumn`）在主区内限宽并水平居中；卡片只有 `Stack`（四边 16）与 `Group`（px16 pt12 pb4 gap10）两种内边距，r6 + 1px `border/hairline` + `surface/panel`；只读属性行 `PropertyRow` 固定 88 px 标签列、最小高 28 px，`Text` 左对齐与 `.mono()` 等宽右对齐共用同一值列起点，Settings 的交互表单行保留独立小令牌 `FIELD_ROW_PAD_Y = 7`，两者不合并；浮层壳两型——`Panel`（p12 gap8）与 `Menu`（p4 gap2，裁切到圆角）——r6 + 1px `border/strong` + `surface/overlay`，Tray 是独立顶层窗口不套；定位、`under_anchor` / `occluding_page` / Escape / 关闭计时器全部留在调用方的定位元素上，浮层壳只管壳。单一滚动域：每个表面只有一个页面级滚动容器，overlay 滚动条是它的兄弟——Inspector 由 `InspectorView` 独占滚动条与缓存键里的 offset，`panel_host` 只是定宽列，不再包第二层 `scroll_region`。滚轮按格滚动（离散滚轮事件）在所有滚动容器中带短动画；触控板/精细像素增量与弱动效（reduce-motion）保持原生瞬时滚动。平滑物理移植自上游 zed-industries/gpui PR #357（Apache-2.0，截至 2027-01-03 仍 open；本地副本 `crates/desktop/moiren-ui-kit/src/widgets/scroll_physics.rs`），上游合并并随 gpui-pre 发布后删除本地副本、改用 `gpui::scroll_physics`。

**共享导航、推子与控件扩展（`moiren_ui_kit::widgets` / `theme`）**：`SideRail`（`navigation.rs`）是 Settings 与 Devices 共用的左侧导航容器（标题、分割线、可配置宽度，以及 `header_action` / `nav` 槽位）；`RailNavItem` 是其可聚焦导航行，带图标、选中强调条、可选计数徽标与 `tab()` 语义；`linear_slider`（`fader.rs`）是 0–1 的横向推子，`None` 表示未知或混合读数（不画手柄，也不以滚轮写值）；`SegmentedControl`（`segmented.rs`）的 `fill` 等分撑满父宽、`wrap` 在窄宽下换行、`columns(n)` 排成等宽多行、`quiet` 使用低强调选中皮肤，单个选项由 `Segment::{new, id, icon, tooltip}` 描述；`PopoverSurface::menu_metrics()`（`layout.rs`）返回 `menu` 的默认 `(padding, gap)`，供调用方在绘制前估算高度；`theme::blend_opaque(fg, bg, alpha)` 返回 `fg` 按 `alpha` 合成到 `bg` 上的不透明色，`theme::contrasting_inks(bg)` 在当前节点色板与深色面板底色上选达标的 primary / secondary 墨水，其他背景由调用方校验（中亮度背景如 `#787878` 两种候选都低于 4.5:1）。

| 意图 | 实现与边界 |
| --- | --- |
| 执行一次命令 | `ActionButton` 用 `variant` 表达主次与危险程度。主操作不等于已选中。纯图标操作提供本地化名称；`icon_only` 默认以名称作提示，必要时覆盖说明。 |
| 表示持久选择 | `choice` 表示常规选择，`quiet_choice` 保留导航与筛选的低强调外观；两者都暴露选中与未选中状态。互斥分段复用 `SegmentedControl`。重复选择当前配置不产生草稿修改。 |
| 下拉列表 | 选项用 `ActionButton::menu_item`，普通命令传 `None`，不把“新建”当成未选中的选项。Graph 的绑定和播放列表共享弹层定位与关闭逻辑；业务提交仍由各菜单负责。 |
| 拼接与自绘 | Mixer 与检查器的 M/S、模式、DIM 使用 `group_cell`，父级负责外框和分隔线。模式是循环命令而非二态开关。Matrix 表格、窗口控制和画布命中仍遵守各自几何约束，不机械套上独立按钮的边框。 |
| 搜索、名称与配置 | 有框输入用 `text_input`，业务校验可覆盖错误边框。数字读数用 `editable_value` / `underline_editor`，单击后在原位全选预填值。同一参数可在多处显示，但一次只在点击处挂载输入框。 |

同一参数的鼠标滚轮档位复用 `scroll_step`：整行事件不按系统的滚动行数成倍调整，细分滚轮保留分数。卡片与检查器共用物理步长，分别在各自范围内限幅。应用行推子优先处理指向它的音量调整，列表其余区域负责滚动；不让惯性滚动跨入相邻推子。Windows 会话音量使用百分比，不以 dBFS 表示。实测 Peak / RMS 读数使用等宽数字；显示下限只适用于表头，不能据此改写参数。卡片推子的可拖范围也不决定有限增益的显示值。

**图表与实时反馈**

- 频谱、EQ 和动态传输曲线共用绘图区、底色、裁剪、主次网格、曲线和标记绘制。卡片与检查器可按空间减少次刻度，但同一物理量的坐标方向、曲线含义和色彩角色不变。不可将频谱或工作点绘制到图框、标签或操作区之外。
- 频谱仪、EQ 缩略图和检查器使用同一条 20 Hz–20 kHz 对数横轴。低采样率只截短实测数据，不把奈奎斯特频率拉伸到右端。EQ 检查器从后往前画本节点推子后频谱（−96 到 0 dBFS）、候选滤波响应和频段手柄。响应纵轴默认 ±12 dB，可切换 ±6 / ±12 / ±24 dB；频段参数域仍为 ±24 dB，超出当前量程的手柄钳在图框边缘以保持可点。手柄只表示设置值。EQ 缩略图只画响应，不因卡片可见就启动 FFT。
- 检查器频谱仪（SpectrumAnalyzer 节点）在同一横轴上画本节点实测频谱与峰值保持线，纵轴 −96 到 0 dBFS。悬停探针读出频率（附最近音名）与该处的真实状态：测得电平写 dBFS 值，实测静音写 `−∞ dBFS`（U+2212 减号），未测频段（如低采样率的奈奎斯特以上）或无实时曲线写 `— dBFS`；只有测得电平才画跟踪圆点与电平定位线，其余情况参考线停在指针处。
- EQ 使用频谱仪的默认 FFT 配置；独立频谱仪保留项目指定的窗口和步长。两者共用 Hann 窗、幅度标定、频带功率投影和显示衰减。测量带宽为 1/12 倍频程，最窄不小于该窗的等效噪声带宽；每 1/48 倍频程采一个显示点。显示采样加密不等于提高 FFT 分辨率。填充与轮廓共用保形曲线，保留窄峰，不在静音区沿下边缘画亮线。
- EQ 与频谱仪共用本次会话的显示设置。默认快速响应，下降 30 dB/s；可选 100 ms 或 300 ms 功率平均。峰值保持默认关闭，开启后用独立细线保持 500 ms 再以 30 dB/s 下降。显示选项不修改工程或 FFT。展开 EQ 或检查器频谱仪只临时加宽当前检查器，不创建第二张图或修改混音台布局偏好；两者共用同一展开状态，在 Graph、Mixer、Matrix 的节点检查器上有效；选中改为连线、关闭参数区、切到这三个页面之外或按 Escape 即恢复。
- Matrix 选中节点且未选中连线时，节点检查器与 Graph / Mixer 一样显示该节点的电平表与运行观测，并按可见性订阅其电平；连线检查器、无选中和 Devices 页不挂电平表面。Graph 与 Mixer 页面自带电平层，Matrix 只经由检查器挂，因此「页面是否有实时表面」由同一条规则决定帧循环与隐藏电平泵，避免逐帧释放再订阅。
- 动态圆点取本节点每块最强的有效检测值和**同一声道、同一采样**的实际衰减及增益。横轴是折回输入增益之前的检测电平，Gate、Expander 使用驱动阈值的包络。纵轴是该检测电平对应的湿路电平，计入实际输入、补偿和输出增益，不含干湿混合或监听。Ducker 纵轴单独表示实际增益，阶梯线表示目标。外部旁链用旁链色，不代表主输入或主输出电平。
- 阈值线是参考，不固定圆点横坐标。启动、保持和释放期间允许偏离静态曲线。不得把块尾衰减表和另一次检测读数拼成圆点；实测零衰减仍有点，静音、缺失旁链或缺测时无点。
- 静态参数曲线与实时信号分层。尚无完整窗口、节点未确认、订阅失效、数据陈旧或已停止时，移除实时层，保留可编辑的静态曲线；不能拿另一节点、上一项目或模拟数据填充。只有可见且需要观测的界面才持续订阅。FFT 和绘图不在音频回调内执行。
- 播放时钟、曲目时长和波形定位提示共用 `media_duration_text`：不足一小时 `m:ss`，满一小时 `h:mm:ss`，总长未知时保留已知的当前位置；录制时钟保留固定小时位。

**图标来源**：普通交互图标优先复用本地资源。缺图时优先从 Iconify 的 Tabler 同一图标集获取，沿用 24 × 24 视框和 2 单位描边，登记来源、版本、授权和校验值，随应用离线分发。保留品牌标识、已批准的专用符号和端口几何，不为同一语义重复引入不同字形。

自绘画布上的悬停提示没有元素可挂 `.tooltip`，同样走公共的托管提示层：由画布的命中跟踪驱动页面自挂的同类型实例，不在画布上自绘提示面板，延迟、样式、层级与窗口里其它提示一致。画布的指针监听只在悬停命中时触发，指针移出画布后再没有事件——所以画布上的悬停状态与提示都要在画布的 hover-out 收尾，不能指望「最后一次移动事件」落在画布外。

卡片内固定行数的列表在内容溢出时露出下一行的一部分（媒体曲目窗口是半行），让卡片自己说明「下面还有、可以滚动」，不指望只在悬停 / 滚动时才出现的滚动条。滚动仍按整行停靠，不因为露出的部分让偏移停在半行上。

卡片里一下就生效、代价又高的动作（清空列表一类）用原位两段式确认：第一次点击只把按钮变成警示色填充的确认文案，并设一个防连点的死区；死区过后再点一次才执行；一段时间没有动作自动复原。确认面不占别的位置，所以文案必须整条放得下原按钮——被省略的确认问题等于没问；放不下就换更短的说法，不挤占相邻控件。不在自绘画布上另开确认对话框。

故障按可否定位分别呈现：可定位到节点或连线的错误挂在 Graph 节点卡片或 Mixer 通道条的红色 `!` 徽标上（卡片同时带危险色描边与淡红底），点击徽标在该对象下方锚定 popover 并只列出该对象的错误，不选中对象；悬停卡片或通道条也显示其错误提示。不可定位的错误在状态栏显示红色 `!` 与首条摘要，点击打开图级 popover，列图级故障、队列降级计数与其余未定位诊断。popover 中每条故障以红色显示原因，有提示时下一行给出修法；整组错误在下一次成功编辑或激活确认时清除（插件准备类错误由准备流程单独维护），错误组消失时 popover 自动收起。错误文案只说哪里错了、怎么改；禁止出现「图」「引擎」「会话」「plan」「编译」等实现层词汇，也不描述软件内部状态。

2026-10-14 首批源码实现：Filled / Quiet、Standard / Toggle Icon Button、Window Button、Workspace Tab 已移植为 gpui 公共组件，现由 `moiren_ui_kit::widgets` 实现，`moiren_app::ui` 继续导出。令牌位于 [theme.rs](crates/desktop/moiren-ui-kit/src/theme.rs) 与 [theme/controls.rs](crates/desktop/moiren-ui-kit/src/theme/controls.rs)，原生预览与状态边界见 [第一批 gpui 公共组件](docs/designs/15-gpui-ready-action-components.md)。其他组件仍按当前母版逐批实现。

- 「Show in Graph」使用 `Button / Quiet` 实例。
- 替换时同时核对标签、图标、尺寸、对齐和回调。母版默认的 Plus 图标不能无条件保留到所有操作上；图标必须符合操作语义。
- 页面切换、浮层关闭和窗口宽度跨越窄窗断点不能无故重置相机、选择、参数或滚动位置。
- 目标交互包括可见键盘焦点、Escape 关闭最上层浮层、参数键盘调整与重置；`Ctrl+1…4` 切换工作区，`Ctrl+,` 打开 Settings。关闭窗口、隐藏到托盘、显式退出应用的语义需清楚区分，不能让窗口关闭行为与音频生命周期脱节。重写时明确列出尚未实现的交互。

### 6.2 图标

先用 `Library / 00 Icons` 中的图标实例。节点类型、设备类型、监听操作与 Insert 等语义优先使用图标，不以 `IN`、`APP`、`FX`、`Σ` 等短文本充当图标。

图标不足时，用户允许使用 Iconify 或 Figma 内置图标。补充图标先成为库组件，再用于页面，统一基准尺寸、描边和变量配色。当前图标主要为 16 × 16 基准，节点和按钮中可按角色缩放。

常用图标：Input `42:69`、Output `43:70`、Application `44:71`、Clock `45:74`、Mute `36:60`、Dim `37:61`、Mono `38:63`、Swap `39:64`、Search `24:43`、Graph `9:25`、Effect `377:6057`。`Icon/Effect` 表达效果处理，适用于 Insert 等位置。

保留有意义的文字、数值和声道标识。按钮 `1` / `2`、`Mono` / `Swap` 等不因图标化而丢失功能解释。移除容器边框时尤其不能删除矢量图标自身的 strokes。

## 7. 各工作区的专项规则

### 7.1 Graph

- 保持简约专业，节点内部的参数、信号和状态具有清晰的信息密度。类别与状态各有表达，不复制旧卡片的视觉问题。
- 节点类型用图标与有意义的分类色区分。Source、DSP、Routing、Output、Analysis 等复用公共节点与端口组件。
- 绑定虚拟扬声器的输入卡片直接列出 Windows 应用会话。左侧展示 Windows 应用图标，点击图标切换该应用的 Windows 会话静音（静音时图标变灰，卡片行读数显示「已静音」，检查器应用音量行显示 `已静音 · <当前音量>`，状态以 Windows 回读为准，请求发出后不抢先改样式），悬停图标显示指针光标与点击含义；独立手柄负责拖放：越过拖动阈值后整行离开列表，作为跟随指针的幻影显示（保持抓取点相对行的偏移，尺寸随画布缩放），原位只留一个细描边空槽；提示说明松手结果（移到某个输入 / 放回原处 / 拖到其他输入），目标节点保持焦点色高亮。悬停可拖动手柄为张开手形光标，拖动中为抓取手形。应用名与横向电平轨左缘对齐，节点总增益位于右栏顶部，与设备下拉框顶边对齐，电平柱和推子底端与应用列表底边对齐。普通行不铺底色，悬停或操作时突出显示；拖动手柄是六点图标。列表溢出时复用公共浮层滚动条。应用电平由独立的 Windows 进程回环测量，每个原生包发布一窗；显示层与节点电平共用同一套弹道、峰值保持、RMS 积分、Clip 锁存与陈旧判定（见上节），只是陈旧阈值取 100 ms——回环每约 10 ms 一包，停发即进程退出或失联，而非静音。有声时跟随显示帧，静止即停帧，会话未运行时同样生效；不重建会话快照。轨道和 Clip 条各自处理增益和复位，Hand 工具优先平移画布。只有已就绪的其他虚拟输入可以接收应用。等待切换时源行标出进度，失败时用红色描边和状态图标提示，归属跟随 Windows 实际会话。
- 媒体播放列表卡内是「正在播放控制台 + 曲目窗口（五行整行加露出的半行）+ 底部操作一行」，右栏是电平表与音量推子。推子与虚拟输入卡的右栏同款，读写同一个条线增益（见上条）。控制台：圆角方形封面位（无封面时是默认音乐图标）、过长省略的标题、艺术家副标题、与封面底边对齐的走带与模式按钮、右端时间、封面之下横贯正文的波形进度条——已播部分用分类色，未播部分用低对比灰白，没有峰值数据时退化为细进度线；在它上面单击或拖动是曲内定位。曲目行普通态不铺底色，当前曲用分类色淡底，行的左缘不画色条（那里是把手槽位，与播放动画同位）；六点把手与播放动画共用一个图标位（曲名一律左对齐），悬停时两者交叉淡入淡出，移除按钮同样只在悬停时出现；悬停底色垫在行内容之下，并严格裁进列表窗口。时间、播放动画、波形进度是逐帧值，只走热层；封面、标题、艺术家随离散快照进缓存键，只在分析结果落地时重建。操作卡内控件（推子、波形条、行把手）不触发卡片拖拽与画布平移。曲目窗口上的滚轮滚动列表、不平移画布，列表溢出时底部露出下一行的上半截；「清空列表」走上面说的两段式确认；拖拽排序时画布让位并显示落点线；外部文件拖到卡上时卡片高亮，落下即导入。本卡按用户 2026-12-10 的指令承载内联可编辑列表，是「每卡 ≤1 个主控」约束（[docs/TODO.md](docs/TODO.md) 2026-11-08 教训）的**经裁决例外**，不构成其他卡片的先例。
- Port 不占用节点卡片内部正文区域；放在边缘并与连接端点对齐。
- 侧链输入端口可以显式命中并连线，接受任意非零声道数的源（按端口的宽度策略判定兼容，不要求等宽）；候选高亮与不兼容的反馈沿用主端口的规则。节点库拖出节点时的幽灵卡与真实卡片的端口数一致：Compressor、Gate、Expander、Ducker、Limiter 为 1 主输入 + 1 侧链输入，Plugin 为 1 主输入 + 其声明的侧链输入数。
- 连线使用单线贝塞尔曲线，选中线具有独立高亮；静音和不可用保持可辨认，不展示内部图版本。
- Inspector 显示当前选中节点或连线的属性；连线展示起点、终点、声道数和发送参数，与 Matrix 共用连接属性面板。节点的端口段为每个端口标注角色（主输入 / 侧链输入 / Aux 输入 / 主输出）：主输入与主输出显示端口宽度；侧链输入与未经确认的 Aux 输入（设计 27 R-8：可连线、音频行为相同，只是不叫侧链）都显示实际连入的声道数，未连接时显示「未连接」，不显示伪造的数字。
- 相机与节点位置属于展示状态。Fit 使用实际节点边界；缩放保持锚点；节点拖动后端口和曲线同步，不改动拓扑。
- 支持 Select / Hand、Fit、缩放与 Minimap 的目标设计。拖入创建、端口连线、批量选择等涉及后端能力时，通过真实事务接入或明确标记原型。

当前公共 Graph 组件包含 `Graph Node / Source`、`Graph Node / DSP`、`Graph Node / Routing`、`Graph Node / Output`、`Graph Node / Analysis`、`Graph Port`、`Graph Cable`、`Canvas Toolbar`、`Minimap` 与 `Inspector Section`。

### 7.2 Mixer

2026-10-25 的实现以 Studio Pro 8 的信息布局为参考，沿用 Moiren 的扁平样式。纵向顺序为分类色条 → Inputs → Sends → 立体声 Balance → M/S → Mode/Dim → 增益读数 → 共用刻度的电平与推子 → 底部标题行（名称、编号 · 类型 · 声道数；故障时附 `!` 徽标）。省略录制、反听、插件和自动化区域。

- Inputs 区域当前以单行摘要呈现真实入边与目的端口（含侧链/Aux `SC` / `AUX` 指示），点击选择对应连接 Inspector；Source 的外部资源单独标记。有已接侧链形状入边时，行上常显可点小标签，文字按称呼写 `SC` 或 `AUX`（设计 27 R-8：只有声明过的侧链——内置动力学节点的端口布局、插件描述符里角色为 `Sidechain` 的总线——称 `SC`；未经确认的额外输入，今天只来自 VST2，标 `AUX`：可连线、音频行为相同，只是不叫侧链）：行站在侧链形状入边上时点亮、否则静息，点标签按端口顺序走到下一条侧链路线并打开连接 Inspector，悬停提示报「点一下会选中的那条路线」及其来源。上限、`n/max` 与空闲判定只数主输入口，侧链入边不占普通输入的名额；「添加输入」只面向主输入，侧链连接在画布或 Matrix 里建立，Mixer 内点标签选中侧链路线后行尾 `−` 可断开它（只有侧链入边的行尾仍是 `+`，这类断开走连接 Inspector、画布或 Matrix）。Sends 显示所有真实出边，落在侧链形状输入上的发送在目的名后带静息小标记，同样按称呼写 `SC` / `AUX`（区分同一源同时接同一节点主输入与额外输入的两行同名）；发送可启停、拖动电平、单击数值精确输入（−120 至 +24 dB，或 `-inf`）；最右侧 PRE/POST 始终可见。关闭发送保留增益，双击轨道复位至 0 dB。
- Inputs、Sends 的高度和折叠状态跨通道共享，列表内部滚动；不同路由数量不改变电平区域的对齐。标题按钮为贴边方角，顶部分类色条铺满通道宽度。通道条固定宽 160 px；标题行本身即水平重排拖动目标（无独立手柄，横向越过 6 px 阈值才进入拖动，通道条本体随指针实时换位，无独立幽灵副本；通道区与 Bus/Sink 停靠区各自排序）。保留 Bus/Sink 右侧停靠及分隔调整；适配 1440 × 900 和 1024 × 720。
- M/S 与 Mode/Dim 紧贴组成方角的田字形按钮组。立体声模式按 `ST → MONO → L → R → SWAP` 循环；Dim 为 −12 dB，激活后保留 `DIM` 文本。Balance 使用独立的中心定位控件，不复用通用数值 Slider；双击归中，仅立体声显示。该参数作用于 Strip，与显式 Balance 节点的 DSP 参数分别显示。
- 推子是平面长矩形手柄。纯 `FaderScale` 同时决定刻度、电平高度、手柄中心和拖动反算；主要锚点为 `+12 / +6 / 0 / −6 / −12 / −24 / −36 / −48 / −60 / −72 / −∞`，0 dB 位于距顶部 24% 处。低于 −72 dB 的有限增益沿末段按幅度线性移动并保留增益读数，最底端才写入零。推子单位为增益 dB，电平为 dBFS。Mixer 和检查器的 Peak / RMS 数字在电平表静止阈值（≤ −120 dBFS）显示 `−∞ dBFS`，不截断音频或改写推子与发送增益。
- 按实际声道数绘制 Sample Peak/RMS 与逐声道 Clip，不复制单声道读数。峰值即时上升，按幅度指数衰减，默认 40 dB/s、保持 500 ms；在设置中选择 `20 / 40 / 60 dB/s` 和 `Off / 0.5 / 1 / 2 s`，存入全局展示偏好。采用 Ardour 的 DAW 数字峰值下降速率惯例；Studio Pro 未公开精确下降算法，不声称完全复刻或满足 IEC PPM、True Peak、LUFS 标准。
- 原生动画帧驱动读取和衰减，跟随显示刷新率。隐式 UI 测量窗为 `max(1, floor(sample_rate / 240))`，显式 Meter 节点窗长保持原设置。存在订阅需求时，引擎泵和兼容桥分别使用 1 ms 轮询预算；无需求时恢复空闲节奏。峰值保持仅由实际收到的新窗续期，Latest 覆盖的未收到峰值无法恢复；较大音频回调会成批产出测量窗。
- 节点电平与应用回环电平共用一套显示弹道（`ui/monitoring/display.rs`）：瞬升、偏好衰减、峰值保持、150 ms RMS 积分、逐声道 Clip 锁存与 300 ms 复位抑制、陈旧后显示 `—`。RMS 的积分权重取距上一接受窗口的墙钟时长而非窗长，所以窗长（引擎约 4.17 ms、回环约 10 ms）与泵频都不改变尾巴；同一窗重读不推进积分。节点陈旧阈值 500 ms，应用 100 ms，各有一条有理由的常量，一套实现。Clip 锁存属于显示它的那一侧（节点表 / 应用行），不随订阅或可见性消失；点击同时清来源侧锁存与显示侧锁存。
- 主 Mixer 与托盘的 Strip 参数实时生效。PRE 位于节点 DSP、声道模式、静音/独奏门控和 Balance 之后、增益与 Dim 之前；POST 位于增益与 Dim 之后。

实现细节、参考来源与验证要求原记录于 Mixer 推子改造计划（2026-10-25；计划文档已于
2026-10-31 从仓库移除，见 git 历史：`git log -- docs/superpowers/plans`）。原 Figma v2 组件仅作为历史参考，不再定义当前通道顺序。

### 7.3 Matrix：范围必须准确

内部表格与外部 UI 分别遵守其规则：

| 区域 | 圆角 | 边框与层级 |
| --- | --- | --- |
| 路由格、表格内行列 Header、内部表格拼接 | 直角，`radius/none` | 当前实现以 `border::HAIRLINE` 1 px 细线分隔行列与表头，内部格配合 `surface::CANVAS` / `surface::PANEL` / `surface::RAISED` 填充亮度、文本、状态标记与选中背景区分 |
| 包围表格的页面或工作区容器 | 保留公共容器规格 | 保留适用的容器边框 |
| Filter Chip、Button、Search Field | 使用对应组件规格 | Default / Active / Focus 等状态保留 |
| Selection Summary、Routing Note、Inspector | 保留各自圆角 | 保留原本适用的边框与背景；不凭「恢复」给所有内部节点补同一描边 |
| 图标矢量 | 保留图形自身几何 | 图标的 strokes 不是容器边框，不能批量删除 |

不能遍历整个 `Library / 08 Matrix` 把所有 radius 和 strokes 清零；也不能在修复时给所有后代统一加圆角或边框。

- 路由表格的行、列与交点明确，冻结 Header，支持滚动与大矩阵。
- 侧链形状的输入各占一列（声明的侧链与未经确认的 Aux 输入，设计 27 R-8），列头为节点名加一枚不参与截断的小标记 `SC` / `AUX`：名字过长先截名字，标记不消失；路线身份与格子的无障碍标签共用同一后缀（如英文下的 `Source to Compressor · SC: —`），同一节点的各列可分辨。其单元格的选中、连接与断开与主输入列一致。
- 已连接、未连接、自路由禁止、不可用等语义可识别。选中格在无边框风格下仍需清晰反馈。
- 连接值与源推子独立；单元格显示的 dB 不能冒充源的 Fader 值。
- 单击交点只选中并打开检查器。双击未连接的交点尝试连接；若有自连、回路或声道数冲突，显示原因，不提交无效编辑。双击已连接的交点进入断开确认；确认期间只接受同一目标的再次操作。连接检查器的断开和节点检查器的删除沿用同一规则，屏蔽连击，并在超时或目标变化后取消确认。
- Filter / Search / Show in Graph 等动作复用组件，不能借紧凑样式取消标准交互状态。

当前表格 `Matrix Routing Grid` 为 `356:23`，Route Cell 集为 `352:33`；外部 Filter Chip `353:38`、Selection Summary `353:39`、Routing Note `353:47`、Filters `355:26`、Inspector Summary `93:5852`。此分组用于定位改动范围，不表示未来结构必须照搬。

### 7.4 Devices 与 Settings

Devices 区分 Inputs、Outputs、Virtual devices、Clock。它只回答三件事：有哪些设备、每台设备用什么流参数打开、每台设备此刻实际跑成什么样（设备行的使用/绑定徽标、详情页的使用者三态与流明细）。绑定只有一个入口族：Graph 的 IO 节点（画布 chip 下拉与节点 Inspector）；Devices 页没有任何路由或走带控制。应用音源不是设备，在 Source 节点下拉里选。设备消失后保留稳定身份与不可用原因；刷新失败保留最后一次成功数据。

四个页签位于页面左侧的 `SideRail` 内，设备主区只放限宽内容列：`ReadingColumn` 在主区内水平居中，窄窗下内容列随主区收缩。Devices 与 Settings 共用左侧 `SideRail` + `RailNavItem` 导航；窄窗下 rail 使用紧凑宽度。设备页和 Graph 绑定入口都消费服务自动更新的目录快照。设备行按已保存请求展示覆盖标记，草稿另标未保存。状态栏优先显示设备流实测值，其次是运行会话已生效的设置，最后才是已保存请求，并注明来源。偏好写盘反馈与项目读写消息互不覆盖。

Settings 负责 Audio、Interface、Plugins、Diagnostics 四个页签对应的应用偏好。关闭后回到原工作区并恢复选择、相机与面板状态。设备选择、路由与 Session 参数留在各自工作区，避免重复入口。

### 7.5 2026 年 10 月下旬落地的交互形态

- **全局检查器侧栏**：Graph、Mixer、Matrix、Devices 共用右侧检查器。对象身份置顶，操作与只读观察用细横线分组，不再包卡片；各组可独立展开或收起，互不排斥，初次打开默认展开（Ducker 的 Advanced 分组除外，默认折叠）。删除和断开置于末尾。Graph 与 Mixer 的节点检查器先显示独立通道条：纵向电平与推子共用标尺，立体声声像使用有中心基准的旋钮，M/S、模式和 DIM 放在同组；处理器参数、绑定、运行观察和端口不混进通道条。Ducker 常显旁通、阈值、深度、起音/保持/释放、固定深度阶梯曲线、增益衰减与检测电平、侧链输入来源和试听；Advanced 放迟滞、立体声链接、侧链高通/低通开关与截止频率。Compressor、Gate、Expander、Limiter 另有默认展开的「侧链」分组（折叠时摘要显示当前请求的检测源）：检测源用公共 Segmented Control 三态切换 `Auto` / `Internal` / `External`；选了 `External` 而侧链输入端口未连线时显示弱提示「未连接外部侧链，当前检测静音」；只读「有效来源」行只显示引擎观测（Internal / External / External (silent)），无观测显示 `—`，绝不从候选图推导；之后是试听开关、侧链高通/低通开关与截止频率旋钮、立体声链接旋钮，全部经实时参数通道生效。Gate 的参数组在旋钮下另有 Duck（反转）开关。Plugin 节点绑定可用插件后，除主总线宽度外逐条列出描述符声明的侧链 / Aux 输入总线：总线名、称呼 `SC` / `AUX`（按描述符角色，设计 27 R-8）与原生声道数；没有额外输入的插件不显示该段。连接检查器在 Graph、Mixer、Matrix 复用，发送电平和声像用旋钮。连续参数拖动或滚动调整，双击恢复默认；数值标签单击后才显示内联编辑。Devices 将请求配置和实际使用者分组，保留固定保存区。
- **全局快捷键**：`Ctrl+1…4` 切换工作区、`Ctrl+,` 开关 Settings、`Ctrl+O/S/Shift+S` 项目文件操作、`Ctrl+Z/Y` 图撤销/重做；可见且已聚焦的文本输入框持有焦点时，快捷键让渡给编辑控件（已折叠或已切走页面的隐藏句柄不再吞键）。
- **图撤销/重做与自动应用**：结构编辑、参数修改与 undo/redo 共用服务侧同一份日志；结构编辑（含 PRE/POST 切换等）与 undo/redo 经 200ms 尾沿防抖自动重建并原子切换，普通参数修改走实时通道不重建（未准备好的 EQ 参数例外，经同一防抖重建）。编辑即自动应用，失败保持旧图不断信号。文本输入框持有焦点时 Ctrl+Z 归文本编辑，不作用于图日志。
- **图标化画布工具栏**：画布编辑工具栏以 Tabler 图标替代文字按钮，图标必须登记 ActionAssets 白名单后经 `assets/icons/` 加载。

## 8. 数据、运行与工程契约

这些 UI 专属约束应在重写后继续满足，与现有页面的结构无关；候选图唯一真相、Requested → Accepted → Applied、未知读数、订阅生命周期与局部错误等服务与数据语义以 [app-ui.md](docs/development/app-ui.md) 为准。

- 路由的真相只有一份：候选图。绑定只在 IO 节点上编辑；任何页面不得维护第二份选择账本或在启动时回写绑定。运行事实以引擎观测为准，配置事实以已保存请求为准，两者并排展示而不互相冒充。
- Peak、RMS、LUFS、相关度、CPU、延迟和 XRUN 各自需要真实来源。不能将已有 Source / Sink 观测伪装成每个处理节点的独立测量。
- 页面局部错误在对应区域说明；不能因此清空其他仍有效的图、资源或读数。刷新失败保留最后成功结果，并标明其状态。
- UI 通过应用服务提交请求并消费快照、model 或信号。禁止在音频线程分配、回收或阻塞；图、缓冲区、信号绑定与旧执行计划的回收在控制侧完成。
- UI 展示状态与逻辑拓扑、执行计划、平台音频传输分离。绘制不拥有另一份业务状态。
- 实际资源身份、请求确认和订阅生命周期不能因重写被简化成不真实的占位逻辑。
- 设计中的示例数值可以用于明确标识的样例或 Preview，不能流入生产 UI 成为假观测。

## 9. 跨会话修改流程与验收

### 9.1 开始任务

1. 阅读本文件、[AGENTS.md](AGENTS.md)、[开发与协作细则](docs/development/README.md) 和当前任务对应的设计入口。
2. 判断任务是 Figma 设计、组件库调整、源码实现还是技术验证。只做用户授权的阶段与范围。
3. 修改前查看目标、所属母版、变体和调用实例。源码任务先查工作区状态，保留用户已有改动。
4. 按节点与属性列出目标范围；需要修改全局 Theme 或共享母版时，先判断哪些页面会被影响。
5. 读取实时设计核对名称与 ID。禁止把临时状态账本、旧 node ID 或历史完成声明当作唯一依据。

### 9.2 设计与替换

1. 查找现有组件、图标、语义变量和文字样式，能复用就使用。
2. 在对应组件库分区先建新的设计 Frame，先形成整体结构，再制作与验证零件。
3. 为相关内容保留 Auto Layout，明确 FIXED / HUG / FILL、padding、间距和裁剪责任。
4. 配置适用变体与属性；组件说明包含用途、gpui（公共控件见 `moiren_ui_kit::widgets`）对应属性 / callback，以及 Runtime-ready / Prototype 边界。
5. 验证后替换实例，保存文字覆盖、图标、选择状态、尺寸、回调和内容语义。
6. 删除旧母版前确认引用已迁移，包括组件库 Review、页面、Prototype 和 QA 缩略图。仍有引用时保留并标明旧版，不制造孤立实例。
7. 整理设计板，保证完整内容不重叠、不越出画板、不因父级裁剪丢失按钮或脚注。

设计要求不能因为旧组件缺少变量或使用绝对定位而放宽。当前部分 Figma 组件仍是 `layoutMode=NONE`，部分数值未完整变量化；它们是后续对齐对象，不是已完成 Auto Layout 的证明。

### 9.3 视觉与结构检查

- 每个足够小的组件先截图检查，再检查组合和完整页面。
- 在 100% 下核对层级、对齐、密度、对比度、状态、长文本、数值更新和点击区域。
- 核对 1440 × 900 与 1024 × 720；多通道、较大 Matrix 与短窗口使用滚动，不挤坏控件。
- 检查 Selected、Pending、Unavailable、Disabled、Clip、空数据和错误状态。
- 查变量绑定与实际解析结果：背景、文字、描边、圆角、padding、间距和尺寸。只统计 SOLID 颜色不等于所有参数都已变量化。
- 查按钮、图标与其他可复用控件是否仍是实例，主组件是否存在，覆盖是否正确。
- 查所有裁剪祖先，而不只查有问题的子节点。子节点尺寸正确仍可能被默认 100 px 的父级 Frame 裁掉。
- 导出后实际查看图像。调用截图 API 成功或结构数据正确，不代表视觉验收完成。

### 9.4 Figma 操作经验

- 每次 `use_figma` 调用都显式切到目标页面；工具的 current page 可能重置。组合变体前确认节点与父级在同一页面。
- `getNodeByIdAsync` 允许返回 null；读取节点专属属性前按类型判断。TEXT 没有 `findAll`；COMPONENT 没有 `mainComponent`。
- 实例通过 `component.createInstance()` 创建。优先使用属性、变体或 swap；不要强行增删实例后代或改不可覆盖的相对位置。
- 修改文本前加载其实际字体并等待完成。字体 style 名从现有样式或字体列表读取，不猜测 `SemiBold` / `Semi Bold`。
- `setBoundVariableForPaint` 返回新 Paint，需要捕获并重新赋值；`boundVariables.color` 是带 `id` 的别名对象，不是数组。
- 复制 Paint 时显式保留别名和 opacity，再核对绑定与解析后的颜色。不要把历史「JSON 深拷贝必然破坏绑定」的诊断当成 API 规则。
- `resize()` 可能重置布局尺寸模式，先设几何再设最终 HUG / FILL / FIXED。文本换行与容器裁剪都要单独验证。
- 工具报错可能已经部分修改画布。先查受影响节点，再做定点恢复，不反复盲目重跑整段批处理。
- 若外部账本或文件操作被拒绝，不通过改路径、换工具或其他会话绕过权限。

### 9.5 源码验证

只写文档或只改 Figma 时，不需要编译整个 Rust workspace。实现阶段按变更范围验证，并提供真实应用截图；硬件音频验收与便携测试分开。

完整验证命令集（check、build、test、fmt、clippy 与 gpui-test 验收等）见[开发与协作细则](docs/development/verification.md)。历史接入文档中的命令与截图只证明当时的状态，执行前核对当前工具、构建入口与测试用途；涉及声源或实际设备的验收要明确其运行范围。

## 10. 资料索引与维护

### 10.1 设计资料

| 文档 | 使用方式 |
| --- | --- |
| 2026-10-12 Figma 构建计划（已移除，见 git 历史） | 历史实施顺序与验收目标，不当作当前完成状态 |

早期设计规格、评估与构建记录已从仓库移除，不再作为当前依据；保留的设计记录见 [设计文档索引](docs/designs/README.md)。

### 10.2 技术入口

当前源码入口如下；前文 Slint 组件与文件名只保留作历史设计背景。

| 路径 | 用途 |
| --- | --- |
| [src/ui/shell.rs](crates/moiren-app/src/ui/shell.rs) 与 [src/ui/shell/](crates/moiren-app/src/ui/shell/) | 公共 shell、各工作区、Settings、项目文件操作与 native capture |
| [kit/theme.rs](crates/desktop/moiren-ui-kit/src/theme.rs) 与 [theme/controls.rs](crates/desktop/moiren-ui-kit/src/theme/controls.rs) | 共享语义令牌（Primitives → Semantic Tokens，含独立 `meter` 调色板）、字体与控件尺寸阶梯；[app/theme.rs](crates/moiren-app/src/ui/theme.rs) 转导出并校验插件栏配色 |
| [kit/widgets/](crates/desktop/moiren-ui-kit/src/widgets/) | 按钮、导航、推子、分段控件、弹层、滚动条、布局原语（`layout.rs`）与 `ActionIcon` 路径 |
| [app/widgets/](crates/moiren-app/src/ui/widgets/) | 图标资源与字体注册、真实电平组件、旋钮 |
| [src/ui/state.rs](crates/moiren-app/src/ui/state.rs) | 服务快照投影、候选资源、请求与确认反馈 |
| [src/ui/monitoring.rs](crates/moiren-app/src/ui/monitoring.rs) | 按窗口、页面、滚动可见性管理独立输入/输出订阅与节点电平表 |
| [src/ui/monitoring/display.rs](crates/moiren-app/src/ui/monitoring/display.rs) | 节点与应用行共用的电平显示通道：弹道、陈旧判定、序列栅栏与 Clip 锁存 |
| [src/service/graph.rs](crates/app/moiren-service/src/service/graph.rs) | 真实 LogicalGraph 权威、事务、候选与活动 revision |
| [moiren-project](crates/app/moiren-project/) | 项目与偏好 JSON，原子保存、版本与结构校验 |
| [README](crates/moiren-app/README.md) | 运行、实际交互与验证命令 |

未接入的 CPU、端到端延迟、XRUN 等读数保持未知。Compressor 的全部 10 项参数在所选节点 Inspector 中使用旋钮，单击数值可精确输入，按引擎参数域校验、持久化，并沿实时参数确认通道更新；时间与比率旋钮采用非线性映射以保留小值精度。切换拓扑由服务自动重建并在成功后原子切换。载入项目不启动音频，且候选节点不能因 NodeId 数值复用而控制旧活动会话。

### 10.3 后续维护

- 新的公共要求、参考授权、状态语义或用户更正，直接更新对应章节，移除冲突表述；不要在文末无限追加聊天记录。
- 新增或替换公共组件时更新名称与入口，注明仍使用旧母版的范围。
- 尚未确认的方向标为方案或评估，不混入强制要求。Figma 设计状态与运行时能力分别记录。
- 临时截图 URL、用户机器的 Temp 路径、工具失败记录与批处理次数不作为跨会话依赖。
- 本文只整理公共前端约束。具体任务的计划、实验结果与验收证据进入对应设计或实现文档。
