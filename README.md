# Moiren

A real-time audio graph for Windows.

Moiren 是 Rust 2024 音频工作区。桌面界面使用 gpui-kit，Graph、Mixer 和 Matrix 读取同一份真实 `LogicalGraph`。正式 Windows 路径使用 `EngineHost` 管理图编译、兼容热更新、资源等待和控制侧回收。

## 安装

Windows 11 x64 用户可从 GitHub Releases 下载 `Moiren-<版本>-windows-x64-setup.exe`。安装到当前用户后，从开始菜单打开 Moiren。安装和卸载保留用户项目与偏好设置。版本 PR 与 `main` 的构建可从对应 Actions 运行下载 `Moiren-Windows-x64`（普通 PR 不构建安装包，见[安装与发行](docs/development/release.md)）。

应用安装包目前未签名，也不含内核音频驱动。虚拟扬声器和虚拟麦克风都需要单独安装 `usbip-win2`；自研 ACX 驱动仅为实验源码，不随正式版发行。下载校验、本地打包与发版流程见[安装与发行](docs/development/release.md)。

## 从源码运行

```powershell
cargo run --locked -p moiren-app
# 离线音频演示，不打开设备
cargo run --locked -p moiren-app -- --gain 0.25
```

Graph 中的每个 Source、Sink 独立绑定音源或设备，多个输入可通过 Bus 混合到多个输出。首个输出驱动主时钟，其他输出通过有界时钟桥跟随。Compatible 图修改在块边界更新；改变设备或 IO 集合可能重建音频 owner。界面区分候选与引擎确认的活动版本。

安装 [usbip-win2](https://github.com/vadimgrn/usbip-win2/releases) 后，在「设备 → 虚拟设备」创建扬声器或麦克风。要把游戏声音送入 Moiren，在游戏或 Windows 音量合成器里选择虚拟扬声器，再在图的输入节点选同一设备。虚拟输入节点直接列出应用及其推子。抓住应用行左侧手柄，把它拖到另一个绑定了虚拟扬声器的输入节点，即可请求 Windows 切换该应用的输出。如果应用仍在原设备播放，可在应用内重新开启音频流。要把混音送给 OBS，在图的输出节点选择虚拟麦克风，再在 OBS 中选择该麦克风。

Windows 管理系统默认输入和输出。应用拖放只请求更改该应用的播放设备偏好。

Settings 中的 Compatible、Balanced、Low 保存期望的延迟档位，保存后下次启动生效。档位映射为设备 buffer 请求（Balanced ≈ 512 帧、Low ≈ 256 帧 @ 48 kHz，无显式配置时），不是队列模型；实际设备周期和初始化 fallback 来自原生观测，请求值不代表实测延迟。档位语义的 canonical 描述见[托管路由与低延迟](docs/designs/14-managed-routing-low-latency.md)。

后端节点覆盖 Input/Output、Gain、Balance/Mono/Swap、Bus、Compressor、EQ、Gate、Ducker、Expander、Limiter、Delay、Channel Mapper、Channel Splitter、Recorder、Media Playlist、Meter、Spectrum Analyzer 和 Plugin。Channel Splitter 将输入各声道拆成可独立连接的单声道输出；Routing 节点库同时提供 Channel Mapper。当前能力边界见[引擎说明](crates/moiren-engine/README.md#builtin-nodes)。

原生图 IO 为双声道；中间 DSP 的端口宽度独立于设备限制。WASAPI Shared 采用 48 kHz 客户端输出，Windows 转换保留支持的单声道或双声道布局，多声道与非常规 mask 明确拒绝。完整边界见 [Windows 音频后端说明](crates/moiren-windows-audio/README.md)。

## 验证

```powershell
cargo build --locked --workspace
cargo test --locked --workspace
```

普通测试不打开音频设备。完整验证命令集（check、clippy、fmt、功能门控与 gpui-test 验收等）见 [开发与协作细则](docs/development/verification.md)；顶层规则见 [AGENTS.md](AGENTS.md)。有限时长的实机探针（`asio_probe`、`exclusive_probe`、W00 系列）与硬件验证记录见 [windows-audio README](crates/moiren-windows-audio/README.md)；这些探针不改变系统默认设备或音量。硬件验证与普通测试分别记录。实时路径的图、buffer 和信号绑定均在控制侧准备；音频线程不进行堆分配/回收、阻塞等待或 COM 重建。

## 当前边界

- 应用推子调节该设备上 Windows 共享模式会话的音量。节点内的应用电平来自各应用的 WASAPI 进程回环，无法归属的读数显示为空。节点通过 USB/IP 接收混合后的 PCM，使用 48 kHz，支持单声道和双声道。见 [虚拟播放设备与应用音量验收](docs/validation/vad-application-mixer.md)。
- ProfessionalBackend 支持在一张图中混用多个 WASAPI Shared/Exclusive 端点和一个立体声 ASIO 驱动，支持 f32/f64 Engine；专业路径使用预计算 windowed-sinc SRC，旧 Clock Bridge 路径仍保留原有算法。没有承诺多输出延迟补偿、物理端到端时延或长期无 XRUN。
- ASIO 已有能力查询、原生回调诊断和有界通知恢复；FL Studio ASIO 能力查询成功，但持续 IO 与正常停止验收尚未通过，不代表原生声卡已验证。CLAP/VST2/VST3 插件宿主已落地。任意多通道路由、多 ASIO 驱动并用、Named Pipe 和远程控制仍属后续能力；自研 ACX 虚拟音频驱动仅为实验源码，不随正式版发行。
- EQ 支持 24 个可增删、旁通和精调的频段；Limiter 为零前视 sample-peak；Meter 提供 Sample Peak/RMS，表底读数 `−∞ dBFS` 与无数据 `—` [含义不同](FRONTEND.md#72-mixer)，标准 LUFS/True Peak 尚未实现。Recorder 使用有界队列，托管文件线程自动排空和 finalize；慢磁盘造成的整块丢帧、写入失败和最终完成状态可查询。Media Playlist 支持 wav/flac/mp3/ogg/m4a，解码在控制侧、重采样到处理采样率。
- Compressor / Gate / Expander / Limiter 支持外部侧链（sidechain）检测：节点带一个侧链输入端口，检测源默认 Auto（连着外部侧链时走外部，未连线时走主输入）。侧链形状的输入端口已在画布、Mixer、Matrix 与 Inspector 里显示，可在画布连线、在 Matrix 建立；端口按是否声明过称 `SC` / `AUX`（设计 27 R-8）。Compressor / Gate / Expander / Limiter 的 Inspector 侧链分组已落地检测源（`Auto` / `Internal` / `External`）、有效来源观测、Audition、HPF/LPF 与 Stereo link，Gate 参数组已含 Duck（反转）；Ducker 另有独立侧链控件且固定 External。
- 向下扩展器（Expander）在较安静时按比例衰减，适合压低语句间的底噪。默认阈值 −40 dBFS、比例 2:1、最大衰减 24 dB。例如稳定输入为 −50 dBFS 且在软膝之外时，输出为 −60 dBFS。
- 闪避（Ducker）：将背景音乐接主输入，麦克风接 `SC`。侧链达到阈值（默认 −32 dBFS）后，音乐按起音时间降到固定深度（默认降低 12 dB），不会因说话更响而继续降低。低于退出阈值后先保持再恢复；断开 `SC` 时直通，不检测音乐本身。若需要同时听到人声，请把麦克风另送到混音总线。
- PreFader 支持 Gain 或已绑定 channel strip 的节点，并按各输出端口独立取 tap。

## 许可证

Moiren 以 [MIT License](LICENSE) 发布。安装包 `licenses\` 目录、应用内「设置 → 诊断 → 开源许可」以及仓库根目录的 [THIRD-PARTY-LICENSES.txt](THIRD-PARTY-LICENSES.txt) 列出随软件分发的全部第三方依赖、字体、图标与插件 ABI 声明及其许可原文。该文件由 `scripts/generate-third-party-licenses.py` 依据 `Cargo.lock` 与本地 Cargo 缓存生成：升级依赖后运行 `python scripts/generate-third-party-licenses.py` 重新生成，`--check` 只校验是否存在漂移。

## 文档

- [开发与协作细则](docs/development/README.md)（worktree、验证门禁、架构规则、文档与协作约定）
- [托管路由与低延迟](docs/designs/14-managed-routing-low-latency.md)（其验证记录原在
  superpowers 计划目录，该目录已于 2026-10-31 从仓库移除，见 git 历史）
- [EngineHost 所有权与更新](crates/moiren-engine/README.md)
- [后端节点验收（2026-10-17 历史快照）](docs/validation/backend-nodes.md)（现行节点清单见 [Engine 说明](crates/moiren-engine/README.md#builtin-nodes)）
- [Windows 音频后端、探针与硬件边界](crates/moiren-windows-audio/README.md)
- [应用服务](crates/app/moiren-service/README.md)
- [桌面共享主题与控件](crates/desktop/moiren-ui-kit/README.md)
- [桌面应用与 CLI](crates/moiren-app/README.md)
- [产品需求基线（历史）](docs/Moiren-PRD-Roadmap.md)（历史产品需求基线；当前实现与边界以本 README 和开发文档为准）
- [Graph Compiler](docs/designs/05-graph-compiler.md)、[Compressor 与 Plan swap](docs/designs/06-compressor-plan-swap.md)、[媒体播放列表](docs/designs/28-media-playlist.md)
