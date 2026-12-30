# Moiren App

运行 `cargo run --locked -p moiren-app` 打开原生 gpui 桌面应用。

- Graph、Mixer、Matrix、Devices 共用服务端的 LogicalGraph。Settings 从齿轮进入，返回时保留工作区与选择。
- Devices 配置各设备的流参数并查看状态。Graph 的物理输入和输出可分别选择 ASIO 或 WASAPI，同一张图支持一个 ASIO 驱动与多个 WASAPI 端点。设置里的 Windows 默认设备选项只控制无恢复项目时的自动启动，不改变已绑定的节点。
- Graph 添加、删除节点，Inspector 调参数与 Bus 输入；在 Matrix 选择端口交点并连接、断开或编辑路由增益。图编辑自动应用：兼容更新经 EngineHost 在块边界生效并保留原音频 owner，界面区分候选与引擎确认的活动 revision。设备或 IO 集合变化可以重建会话。
- Node library 覆盖全部 21 个模板：Physical input、Virtual device、Tone generator、Media playlist；Gain、Balance、Compressor、Parametric EQ、Gate、Expander、Ducker、Limiter、Delay、VST3/CLAP plug-in；Recorder、Level meter、Spectrum analyzer；Mix bus、Channel mapper、Channel Splitter；Device output。Inspector 通过服务端候选图编辑真实配置。观察节点的 recording、metering 和 spectrum 资源由托管 host 自动准备，编辑期间保持 candidate 状态。
- Routing 分组中的 Channel Splitter 默认接收立体声，并将各输入声道按顺序映射到独立的单声道端口。项目保存各边所连接的具体端口。旧项目中的 Rack 节点不再受支持，不提供自动迁移。
- EQ 侧栏可增删、旁通和精调最多 24 段，双击曲线空白可新增，拖动频段点可改频率和增益。
- Recorder 卡片与 Inspector 显示录音状态、已录时长和预计剩余时间，均隐藏文件名与路径。已录时长来自文件接收的音频帧，暂停间隔不计入。录音前和结束后按设定的目录与格式预估可录时长，录音期间按实际输出磁盘与当前文件编码估算。目录尚不存在或空间无法读取时显示 `—`。
- 虚拟播放设备的输入卡片列出该端点上的 Windows 应用会话：点击应用图标切换该应用的会话静音（静音时图标变灰，状态以 Windows 回读为准），拖动左侧手柄可把应用移到另一个虚拟输入；越过拖动阈值后整行跟随指针显示，松手才提交。
- `ui::monitoring::NodeReductions` 为 Graph 提供按 `NodeId` 查询的 Compressor / Gate / Expander / Ducker / Limiter 实时增益衰减；同模块的 `DetectorLevels` 单独提供 Ducker 的检测器峰值幅度。调用方在监控 tick 传入完整可见节点集，隐藏、最小化或离开页面时传入空集。`Some(0.0)` 表示实际测得无衰减，`None` 表示当前没有新鲜读数。
- Mixer 的推子、Balance、Mute、Dim、Mono、Swap 提交真实音频请求，反馈区分 Requested、Accepted、Applied。Peak、RMS 仅显示对应节点的真实观测。
- 项目菜单可打开、保存完整候选图和布局；加载不启动音频。延迟档位与界面语言等偏好保存在用户配置目录，项目缺失设备仍保留稳定身份。全局快捷键支持 `Ctrl+1…4` 切换工作区、`Ctrl+,` 开关 Settings、`Ctrl+O/S/Shift+S` 项目文件操作、`Ctrl+Z/Y` 图撤销/重做（文本输入框持有焦点时让渡给编辑控件）。

Windows 桌面驱动支持多输入、多输出的双声道图，以及现行节点：Input / Output、Gain、Balance（含 Mono / Swap）、Bus、Compressor、EQ、Gate、Expander、Ducker、Limiter、Delay、Channel mapper、Channel Splitter、Recorder、Media playlist、Level meter、Spectrum analyzer 与 Plugin。每个 IO 节点独立绑定资源；首个输出为 master，其余输出使用独立时钟桥。Settings 可选择 Compatible / Balanced / Low 延迟档位，保存后下次启动生效（见[托管路由与低延迟](../../docs/designs/14-managed-routing-low-latency.md)），并查看各原生流的实际周期与时钟统计；CPU、端到端延迟和 XRUN 没有对应观测时显示 `—`。

音频设置和设备覆盖配置均可单独保存。「应用音频」使用已保存的设置。设备缓冲可直接输入帧数；留空沿用原有延迟策略或驱动默认。打开设备详情后会在后台查询当前模式、采样率和格式的缓冲能力。编辑过程不拦截输入；保存或应用时才检查帧数与已知硬件约束。查不到的能力会标为未知，由实际开流确认，不当作已支持。

设备拒绝打开时，音频设置和对应的设备检查器会显示设备、方向、请求参数和失败原因。失败的输入提供静音、失败的输出丢弃数据；其余链路仍可运行。修正配置、保存并重新应用即可重试。

在 Settings → Plugins 中可管理系统默认扫描目录、自定义目录及单独导入的文件和 VST3 插件包。扫描目录会遍历各级子目录，VST3 插件包只探测对应平台的模块。桌面每次启动会在专用后台线程发起增量扫描，插件探测在子进程中执行。音频图不等待扫描完成。扫描期间，底部状态栏左侧显示阶段、已处理文件数和正在探测的模块名，点击可打开插件设置。扫描更新会复用缓存，强制全部重扫会重新探测文件，包括先前隔离的模块。插件库可以搜索和按格式筛选，也可以查看探测失败或被隔离的模块并单独重试。导入路径经服务确认后保存到应用偏好。

在 Graph 中点击 Plugin 卡片的绑定控件可打开检查器。在检查器中搜索、筛选和绑定插件，或为已绑定的插件选择预设。插件暂未验证、超出扫描范围、缺失、被隔离、总线不支持或探测失败时，检查器会显示原因并保留绑定和预设。无法打开的插件节点输出静音，其余通道可继续运行。

Graph 节点位置属于展示状态；拖动节点不会改变拓扑。`Fit` 使用实际节点边界，滚轮以光标为锚缩放，触控板双指滚动与捏合分别平移、缩放，也可用中键拖动或 Hand 工具平移。画布几何连续缩放；标签在手势中复用栅格字形，捏合结束或滚轮输入暂停后按最终显示字号重绘。字形缓存与验证边界见 [GPUI 补丁](../../docs/platform/gpui-fork.md#canvas-glyphs)。小窗口默认收起 Session / Inspector，使用页内按钮打开；Mixer 可横向滚动，Matrix 表头随滚动保持可见。

右侧检查器的分组可以独立折叠。单击分组标题，或聚焦标题后按 Enter / Space，即可展开或收起该组。多个分组可以同时展开，切换选中对象时保留当前窗口中的展开状态。

应用前端验证（共享控件另跑 [moiren-ui-kit 验证](../../docs/development/crates/moiren-ui-kit.md#verification)）：

```powershell
cargo test --locked -p moiren-app --features gpui-test
cargo run --locked -p moiren-app --features gpui-test --example ui_capture
```

`ui_capture` 的截图场景、默认输出目录与稳定性判据见 [crate 指南的 Verification 一节](../../docs/development/crates/moiren-app.md#verification)。

`--gain` 不打开 GUI，而是运行 headless 的 `OfflineApp`，默认装配软件 IO 全链路：

```text
interleaved input → AudioWriter → InputNode → Gain → OutputNode → AudioReader → interleaved output
```

在仓库根目录运行：

```sh
cargo run --locked -p moiren-app                # 打开桌面 GUI
cargo run --locked -p moiren-app -- --gain 0.25 # 离线演示，初始增益 0.25
cargo test --locked -p moiren-app
```

离线演示默认 stereo f32、48 kHz Processing SR、最大 block 256 帧和一个 planar slab；输入和输出由独立预分配 sample ring 隔离。它不打开音频设备，打印 `ProcessReport` 和输出样本。

library 的 `OfflineApp::process_interleaved` 接受等长、完整 frame 的输入/输出 slices，超过最大 block 自动拆分；空请求不推进时间。`set_gain` 经控制队列下发，`poll_applied` 返回运行确认；持续更新参数时需消费确认队列。`input_status` / `output_status` 返回有界队列中最新可用快照，队列满时的新快照可能已丢弃。

`OfflineApp` 是同步离线 owner。`stop` 在处理结束后释放 engine 与桥。每块 slab/bridge 的 sample storage 上限为 8 MiB，队列及 metadata 不计入该上限。

## 窗口与托盘

Windows 标题栏的 X 和 Alt+F4 会销毁桌面窗口、视图及 UI 仪表订阅，不是最小化；后台音频和托盘继续运行。从托盘选择 `Show Moiren`（或点击混音浮窗中的 `Open`）会打开主窗口，并恢复当前工作区、图布局和候选项目展示状态。最小化按钮仍只最小化；托盘的 `Exit` 才退出进程并回收音频服务。托盘创建失败时，关闭最后一个窗口会退出，避免留下不可访问的后台进程。

单击托盘图标打开混音浮窗。拖动浮窗左边缘或右边缘可调整宽度，同一次运行中关闭再打开会保留宽度；缩窄后仍可横向滚动。输入和输出条在节点名下方显示图中已绑定的设备或音源名，长名称悬停可查看。推子与电平表共用轨道高度，只标出 0 dB / 0 dBFS 的位置。

项目编辑停止约一秒后，应用会在后台写入恢复存档。关窗时会排入尚未保存的文档，托盘退出会等待存档队列完成。

启动时如果无法读取偏好、恢复存档或上次项目，窗口仍会打开并保持音频停止。恢复提示提供文件错误和打开其它项目的入口，也可以直接继续使用工作区。应用会保留读不出来的文件。

窗口正常位置、大小、最大化状态和工作区独立保存在 `%APPDATA%\Moiren\window.json`，关闭和退出时原子写入；不会把最小化状态当成下次启动状态。恢复时使用当前显示器工作区校正位置和尺寸。此文件不保存或自动加载音频项目，也不改变 `preferences.json` 的兼容性。

标题栏 Logo 和工作区标签两侧的空白区域可以原生拖动窗口、双击最大化或还原；项目菜单、工作区标签和操作按钮不参与拖动。最大化按钮依据 Windows 当前状态在最大化与还原之间切换，保留正常窗口的恢复位置。

托盘使用已有透明 Logo：Windows 系统浅色主题为紫色，深色主题为米白，主题切换后最多约一秒更新，与应用 UI 的主题偏好无关。应用和 EXE 图标固定使用紫色 Logo 与米白圆角背景；品牌与插件条图标由 `tools/gen-icons` 从 `assets/logos/` 与 `crates/moiren-app/assets/icons/` 的 SVG 预渲染到仓库根 `assets/generated/`（含多尺寸 `app/moiren.ico`、32 px 托盘/应用 RGBA 与 plugin-host 条图标），`build.rs` 只嵌入已生成的 ICO，不做运行时栅格化。原始品牌 SVG 保持不变。
