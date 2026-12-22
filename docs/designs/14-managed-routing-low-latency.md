# 托管路由与低延迟

状态：已实施（2026-10-16–10-27：b0dc0183 托管多输出路由与延迟资质、1b1a8170 档位映射
设备 buffer 请求；#20=88d2774b 单栈化并入 main；现行实现见
`crates/app/moiren-app-model/src/latency.rs`，档位映射由
`crates/app/moiren-service/src/service/graph/preparation.rs` 注入）

> **2026-10-27 更新**：本文原描述的 legacy 队列/库存档位模型与 `routing_probe`
> 验证工具已随单栈化（PR #20）废弃。档位语义已按下文重写为设备 buffer 请求；
> 变更背景见 professional-only 后端计划（2026-10-27；计划文档已于 2026-10-31
> 从仓库移除，见 git 历史：`git log -- docs/superpowers/plans`）。
> 本文是延迟档位语义的 canonical 文档；README 中的档位描述以本文为准。
> 现行行为是通过显式 buffer-frame 请求表达延迟意图，实现见
> `crates/app/moiren-app-model/src/latency.rs`；档位映射在
> `crates/app/moiren-service/src/service/graph/preparation.rs` 中注入
> `DeviceOptions.period_frames`。

## 生命周期与路由

桌面服务提交真实 `LogicalGraph` 对应的 `EngineProject`，由 `EngineHost`
统一管理编译、块边界更新、资源等待和控制侧回收。候选图与引擎确认的活动图
继续使用不同版本；修改候选图并不代表音频已经应用。更换设备、改变 IO 集合
等不兼容更新可以重建 transport 并推进 epoch。

每个 Source / Sink 独立绑定资源。第一个输出作为 master，其余输出为 follower；
原生适配器检查 master 唯一性和重复端点。主输出的设备 demand 驱动唯一的
Engine，其余输出通过预分配的时钟桥读取各自 Sink 的音频，不重复执行主图。
Follower 的库存、漂移修正、欠载、丢帧与重置单独观察。兼容换图必须保留所有
活动输出的唯一 writer，不能只保护 master 的 sink。

多个输入分别进行设备捕获并在 Graph 中混合。**2026-12-06 起应用回环捕获与
USB/IP 静音路由已下架**（见 [docs/TODO.md](../TODO.md) 的 2026-12-06 决议）；
旧版按进程 executable 选择源（`InputSelection::Application`）的叙述只属于历史。
现行应用音频经虚拟播放设备（Windows 应用会话）进入图，虚拟音频设备统一走
USB/IP（见[设计 26](26-usbip-transport-scheduling.md)与 TODO）。所有输入、
输出共享取消信号，必须全部确认 Start 才进入 Running；停止和任何准备失败都要
回收全部 owner。

## ASIO 与 WASAPI 混合路由

第一阶段允许一张图同时绑定一个 ASIO 驱动和多个 WASAPI 输入、输出。物理节点从所选设备取得后端：已保存的 `asio:{CLSID}` 标识 ASIO 驱动，Windows 端点 ID 标识 WASAPI。项目格式保持不变；设备暂时消失或修改自动启动偏好，都不会让已保存的绑定切换接口。应用前检查 ASIO 驱动数量；同一驱动的输入和输出共享一次会话、采样率与缓冲，每个方向仍只使用前两个通道。虚拟设备和软件音源不参与这个计数。

长期目标是**在同一张图上同时使用多个 ASIO 驱动和多个 WASAPI 端点**，各节点可以独立选设备。届时每个 ASIO 驱动需要独立的回调、缓冲、状态和故障恢复；一路停止或掉线不应迫使健康设备重启。是否用辅助进程隔离驱动，留待并行真机测试和延迟实测后决定。继续由一个时钟驱动唯一引擎，其他设备由有界队列和重采样跟随；处理长期漂移不等于多个输出对齐，不能据此承诺同步发声。

兼容性按设备组合验证：多个注册名称可能占用同一硬件，能枚举不等于能同时打开，也不承诺无限数量。先用原生 ASIO 声卡和不同硬件上的 WASAPI Shared 端点，验证两个方向持续有信号、缓冲不持续积压、正常停止和重启，并验证拔掉 WASAPI 从设备时其他路由继续；随后至少用两台独立的 ASIO 声卡加 WASAPI 重做，并验证单驱动故障隔离。精确的设备上限、同硬件跨接口并开及输出对齐均另行验收。

## 档位和数字含义

延迟档位保存的是**设备 buffer 请求**，不是 legacy 队列/库存/恢复策略：

| 档位 | 设备 buffer 请求（无显式配置时） |
| --- | --- |
| Compatible | 设备默认周期 |
| Balanced | 约 10 ms（512 帧 @ 48 kHz） |
| Low | 约 5 ms（256 帧 @ 48 kHz） |

档位映射注入 `DeviceOptions.period_frames`；显式的 per-device 或全局 buffer
请求恒优先于档位映射。native 准入只接受 2 的幂的帧数，映射因此固定在上述
预设上。档位变更在下次启动时生效（保存即刻、重启应用），诊断面板显示实际
协商 period。请求 10 ms 不代表设备实际按 10 ms 工作；实际周期、初始化
fallback 来自原生观测，请求值不是测量值。

## 验证入口

`routing_probe` 已随 legacy 栈删除（2026-10-27）。现存实机探针为
`asio_probe` / `exclusive_probe`（能力与占用诊断）和 W00 系列
（`w00_probe` / `w00_physical` / `w00_swdevice`，见
[windows-audio README](../../crates/moiren-windows-audio/README.md)）。
托管路径的连续运行资格结论保留在 2026-10-16 低延迟资格验证记录中（计划文档
已于 2026-10-31 从仓库移除，见 git 历史：`git log -- docs/superpowers/plans`）：
FreeDSP + CABLE 在 Low 连续 600 秒内发生 120 次跟随积压恢复（legacy 队列
模型下测得）；预算内 wake 间隔不保证长期消费量匹配。该组合应选择 Balanced
后在相同 IO 上重新验证，必要时再选择 Compatible。没有自动改档；healthy、
零 overflow 或零 underrun 都不能替代无恢复和可听连续性验收。

普通软件测试与硬件执行证据分别记录在 2026-10-16 托管路由验收文档中（计划文档
已于 2026-10-31 从仓库移除，见 git 历史）。音频格式边界仍为
Shared、双声道 graph、48 kHz 输出（canonical 描述见
[windows-audio README](../../crates/moiren-windows-audio/README.md)）；专业
路径使用预计算 windowed-sinc SRC，旧 Clock Bridge 路径保留线性插值基线。
