# Graph 节点卡片与操作

状态：现行行为记录（2026-12-05 起，基线 main；#218=50299f50 建、#243=e2e6d0e0 更新）

节点卡片保留通栏分类色标题、右侧纵向电平与下方端口。输入和输出带绑定选择与水平增益推子，左右声道实时电平嵌在推子轨道里。物理、虚拟、应用音频与音调采用各自的输入模板，输出选择器分别列出物理端点与虚拟麦克风。Bus 卡片提供增益；拖线到卡片本体会增加输入，落在已有输入插座上则替换连接，断线时收回对应输入。

| 节点 | 卡片操作 |
| --- | --- |
| Gain、Balance、Tone | 增益、声像、音调频率 |
| Delay、EQ | 延时时间和湿声比例，或 EQ 频率和增益 |
| Compressor、Gate、Limiter | 阈值与传递曲线，压缩器另有比率 |
| Channel Mapper | 点击矩阵单元切换对应路由，在 Inspector 调整权重 |
| Recorder | 开始、暂停、继续、停止 |
| Rack、Plugin、Meter、Spectrum | 设置入口和各自可用的链路或观测预览 |

压缩器和限幅器在双声道电平旁显示从上向下的琥珀色衰减条，量程 24 dB。读数来自当前运行处理器，压缩器取湿声通道的衰减量。等候新观测时保留空轨。网格和端口遵循 [Graph 设计约定](../../FRONTEND.md)。

设计参考包括 Ableton Live 的 Rack 宏控件、Bitwig 的设备展开视图、ACE Studio 的推子和电平表，以及 Studio One 的增益衰减显示。

## 原生截图

- [Gain 与三输入 Bus](screenshots/application/graph-node-controls/bus-73.png)在 73% 缩放下同屏展示细线圆环，以及已连接与空闲的端口。
- [增益推子](screenshots/application/graph-node-controls/gain.png)展示带中心刻线的窄白色推子帽，以及软件音源驱动的双声道电平轨道。
- 首版卡片截图记录了软件音源驱动的[压缩器](screenshots/application/graph-node-controls/compressor.png)、[限幅器](screenshots/application/graph-node-controls/limiter.png)，以及 73% 缩放下的[声道映射](screenshots/application/graph-node-controls/channel-mapper-73.png)。
