# 应用静音路由：真机验收

状态：历史记录（2026-12-06，基线 `85db9c96`）。该功能已移除。现行流程见 [虚拟播放设备与应用音量验收](vad-application-mixer.md)。

## 两条路径

- 原输出：应用 → Windows `usbaudio2.sys` → `usbip-win2` 虚拟 USB 控制器 → 本机 `127.0.0.1` TCP → 用户态 UAC2 丢弃样本。虚拟 USB 栈和网络栈都用到，不经物理网卡，也不需要监听程序。
- 监听：应用 → WASAPI Process Loopback → Moiren 采集桥和 Graph → 监听设备。图不从 USB/IP 读回 PCM。端点默认是 48 kHz 双声道 Render-only；改为 96 kHz 只改变这个端点，不改变当前 48 kHz Process Loopback 格式。

## 启动

常规运行不挂载 USB/IP 静音端点。Moiren 不写系统默认输出，但 Windows 可能在枚举新 USB 音频设备时自行将其设为默认，早于应用的首次查询。Microsoft 文档中的 [`NeverSetAsDefaultEndpoint`](https://learn.microsoft.com/windows-hardware/drivers/audio/pkey-audiodevice-neversetasdefaultendpoint) 由驱动接口的端点属性提供；此实验复用系统 UAC2 驱动，未提供该属性，事后检测不能替代枚举前的保护。

仅在能接受上述风险的机器上用 Debug 版显式开启实验。保留 Secure Boot 和 HVCI，使用现有已签名的 `usbip-win2` 安装。先记下系统三个角色（console、multimedia、communications）的默认输出和测试应用的输出偏好，用一个可随时重开的应用和已知的非零测试音频。不要先从浏览器或多进程应用开始。

```powershell
$env:MOIREN_PROCESS_CAPTURE_DEBUG = '1'
$env:MOIREN_EXPERIMENTAL_USBIP_SILENT_ENDPOINT = '1'
$env:MOIREN_SILENT_ENDPOINT_DIAGNOSTICS = '1'
cargo run --locked -j 2 -p moiren-app
```

在图里将「应用」源连接到真实监听输出，播放后选择应用，再观察 Inspector 的路由状态。已请求不等于已迁移；应用可能需要停止并重开音频流。手选固定设备、某些通讯流、共享会话以及多进程应用可能不会跟随该偏好。确认原输出上没有应用的活动流、静音端点电平有数据、图仍有信号且物理输出没有重叠。切换「保留原输出」、断开图输出、删除节点和正常退出时，检查前一个偏好是否恢复。另测手动更改 Windows 偏好、应用先退出、休眠及异常退出。按 PID 写入的是 Windows 的持久应用偏好，不一定隔离同应用的其他进程；进程先退出或 Moiren 被强退时不能保证自动恢复，在 Windows 音量混合器里手工还原该应用的输出，不要重置其他应用的设置。

## 故障恢复回归

1. 观察 Windows 音量混合器至少 30 秒。静音端点挂载后不应循环消失和重现。Windows 有时给 USB 设备分配基于位置的实例 ID；此时 Moiren 只在唯一的 USB/IP 控制器上，以已验证的导入口匹配活动端点，不按显示名认领设备。
2. 分别在应用输出为「默认」和显式指定真实设备时启动路由，再切回「保留原输出」。核对前者重新跟随 Windows 默认、后者恢复原绑定，且其他应用及系统默认没有被改写。再验证绑定期间用户手动选择的不同设备不会被恢复操作覆盖。
3. 保持另一条独立信号链在运行，退出被捕获的进程或移除目标 I/O 设备。检查受影响源输出静音、受影响输出停止送样，图仍推进且健康信号链不中止。拔掉主输出时核对 Engine 的 timeline epoch 不变且帧持续推进。重新插入时观察重新接入和可能的中断。重开应用后，显式重新选择新的进程实例。
4. 不开启实验时，选中应用后确认未出现静音设备、所有系统角色及应用输出偏好不变。开启实验时，若发现静音设备被选为任一角色的默认输出，确认路由不再使用它、关联偏好先恢复、端点被释放且不会在同一请求下反复重挂。该检查只验证冲突处理，不保证 Windows 从未短暂切换默认输出。

## 低延时和信号质量

1. 先用「驱动默认」跑基线，再逐项测 512、256、128 帧等候选。一次只改一项，固定应用、测试音、引擎和输出设置、输出设备、负载、采样率和 USB/IP 接收模式。每组记录请求值与实际值。如果实际缓冲没变，不把它当成成功缩小；Windows 不报告时记为未知。
2. 每组预热后记录稳定段。在停止采集或移除源后检查 `moiren::audio::process_capture` 汇总：唤醒/包间隔、缓冲容量、时间戳错误、采集不连续、桥队列和丢帧/欠载。`moiren::audio::silent_endpoint` 周期日志记录累计到达帧、峰值、连续/跳跃/重叠和最长回调间距；跨停播或流重启的跳跃不要混入稳态结果。调试日志不保存 PCM、不上传；与关闭遥测的重复运行对照，排除探针干扰。
3. 用带重复标记的固定信号核对漏标、重复、异常静音及波形失真。报告校准后的物理单向延时 p50/p95/p99；缓冲容量、软件时间戳、USB 回调间隔和听到的重叠都不能代替该测量。先做 2–5 分钟冒烟及 30 分钟受控负载，再做两次独立的 2 小时验证；有稳态音频故障就不提升为默认配置。
4. 确认 48 kHz 基线后，设置 `$env:MOIREN_SILENT_ENDPOINT_96K = '1'` 并重启 Debug 版。用 Windows 端点属性验证实际协商格式，重复路由、波形及延时验收。用 `Remove-Item Env:MOIREN_SILENT_ENDPOINT_96K` 恢复基线。描述符能构造不等于此 Windows 安装已通过，96 kHz 也不代表监听延迟更低。

采集桥的预充/目标水位与 Windows 缓冲是两项不同设置。默认桥目标仍为 2048 帧（48 kHz 下约 42.7 ms 音频量，并非实测延时）。基线稳定后，可保持 Windows 请求不变，用 `$env:MOIREN_PROCESS_CAPTURE_PRIME_FRAMES = '1024'` 分开测试桥目标，随后再尝试 512 或 256；容量不变。仅 Debug 版读取此开关，改值后重启。用 `Remove-Item Env:MOIREN_PROCESS_CAPTURE_PRIME_FRAMES` 恢复默认。

本清单不代表已完成真机验收。
