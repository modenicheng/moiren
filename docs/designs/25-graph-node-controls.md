# Graph 节点卡片与操作

状态：现行行为记录（2026-12-05 起，基线 main；#218=50299f50 建、#243=e2e6d0e0 更新；2026-12-22 按 HEAD 校准节点清单、EQ 与动态读数）

节点卡片保留通栏分类色标题、右侧纵向电平与下方端口。输入和输出带绑定选择与水平增益推子，左右声道实时电平嵌在推子轨道里。Source 分物理输入、虚拟输入与音调三种模板（应用音频不再是 Source 模板），Sink 的输出选择器分别列出物理端点与虚拟麦克风；虚拟输入卡列 Windows 应用会话并带总增益，音调卡带频率旋钮。Bus 卡片提供增益；拖线到卡片本体会增加输入，落在已有输入插座上则替换连接，断线时收回对应输入。Compressor、Gate、Limiter、Ducker、Expander 与声明侧链的 Plugin 另有侧链输入端口（指向卡片内侧的三角，标 `SC` 或 `AUX`）；body drop 只连主输入，侧链必须显式命中端口，规则见 [FRONTEND.md](../../FRONTEND.md) 与[设计 27](27-processing-node-modeling-and-sidechain.md)。

| 节点 | 卡片操作 |
| --- | --- |
| Source（物理输入 / 虚拟输入 / 音调）、Sink | 绑定选择与水平增益推子；音调另有频率旋钮；虚拟输入列应用会话与总增益 |
| Gain、Balance | 增益、声像 |
| Bus | 增益；拖线到卡片本体增加输入，落到已有输入端口则替换连接 |
| Delay | 延时时间与湿声比例 |
| EQ | 只读频率响应缩略图（静态曲线，不启动 FFT）；参数在 Inspector 编辑 |
| Compressor、Expander | 阈值、比率旋钮；静态传递曲线 |
| Gate、Limiter | 阈值旋钮；静态传递曲线 |
| Ducker | 阈值、深度旋钮；固定深度阶梯曲线（横轴侧链电平、纵轴主信号增益） |
| Channel Mapper | 矩阵预览；点击矩阵单元切换对应路由，「Edit routing」在 Inspector 调整权重 |
| Channel Splitter | 每声道一路单声道输出 |
| Recorder | 开始、暂停、继续、停止 |
| MediaPlaylist | 正在播放控制台、曲目窗口与音量推子；见[设计 28](28-media-playlist.md) |
| Plugin | 「Choose plugin」/「Open UI」入口（打开插件编辑器或 Inspector） |
| Meter、Spectrum | 「Settings」入口与各自可用的观测预览 |

Compressor、Gate、Expander、Ducker、Limiter 都在双声道输出电平轨紧邻处显示从上向下的琥珀色实际衰减条：无底轨、无峰值灯，量程 24 dB，读数来自当前运行处理器发布的观测；没有有效观测或实测衰减为 0 时不画。曲线上的工作点是热层实测点（本块最强有效检测值与该检测电平对应的同声道实际衰减，Ducker 纵轴为实际增益），不从静态曲线推导；静音、缺少侧链或缺测时没有点。静态曲线只表示设置；检测电平、有效来源与实际衰减的观测读数以 [FRONTEND.md](../../FRONTEND.md) 与[设计 27](27-processing-node-modeling-and-sidechain.md) 为准。网格和端口遵循 [Graph 设计约定](../../FRONTEND.md)。

设计参考包括 Ableton Live 的 Rack 宏控件、Bitwig 的设备展开视图、ACE Studio 的推子和电平表，以及 Studio One 的增益衰减显示。

## 原生截图

- [Gain 与三输入 Bus](screenshots/application/graph-node-controls/bus-73.png)在 73% 缩放下同屏展示细线圆环，以及已连接与空闲的端口。
- [增益推子](screenshots/application/graph-node-controls/gain.png)展示带中心刻线的窄白色推子帽，以及软件音源驱动的双声道电平轨道。
- 首版卡片截图记录了软件音源驱动的[压缩器](screenshots/application/graph-node-controls/compressor.png)、[限幅器](screenshots/application/graph-node-controls/limiter.png)，以及 73% 缩放下的[声道映射](screenshots/application/graph-node-controls/channel-mapper-73.png)。
