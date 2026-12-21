# Crate 指南索引

每个 crate 的局部规则（模块图、硬约束、验证命令、文档入口）。仓库级规则见 [../README.md](../README.md) 与 [AGENTS.md](../../../AGENTS.md)。

| Crate | 一句话职责 | 指南 |
|---|---|---|
| moiren-core | 可编辑 `LogicalGraph` 与控制协议（非实时、叶子） | [moiren-core.md](moiren-core.md) |
| moiren-signal | 有界 Latest/Stream 信号存储与 RT 发布所有权 | [moiren-signal.md](moiren-signal.md) |
| moiren-plugins | CLAP/VST2/VST3 ABI、扫描、实时插件实例（叶子） | [moiren-plugins.md](moiren-plugins.md) |
| moiren-threads | 进程级线程登记表：`register_thread`、`ThreadGuard`、`ThreadClass`、`snapshot`（`crates/foundation/`，依赖 `moiren-plugins`） | [moiren-threads.md](moiren-threads.md) |
| moiren-engine | DSP、图编译、`EngineHost` 托管运行时 | [moiren-engine.md](moiren-engine.md) |
| moiren-recorder | 录制管线：格式 sink、worker session、managed/plain reader 录制入口（`crates/audio/`，依赖 `moiren-engine`） | [moiren-recorder.md](moiren-recorder.md) |
| moiren-media | 媒体播放管线：probe、decode、resample、channel mix、标签/波形分析与 playback session worker（`crates/audio/`，依赖 `moiren-engine`） | [moiren-media.md](moiren-media.md) |
| moiren-audio-clock | 可移植时钟桥、伺服、SRC、延迟遥测与采集统计（`crates/audio/`） | [moiren-audio-clock.md](moiren-audio-clock.md) |
| moiren-vad-protocol | VAD 驱动 ABI v2 契约、PCM 槽位簿记与引擎桥（`crates/audio/`） | [moiren-vad-protocol.md](moiren-vad-protocol.md) |
| moiren-windows-audio | WASAPI/ASIO 后端、引擎侧 IO、VAD 传输适配、探针 | [moiren-windows-audio.md](moiren-windows-audio.md) |
| moiren-windows-sessions | 会话混音器行模型：应用会话行、图标像素、无锁应用 meter 读数（叶子） | [moiren-windows-sessions.md](moiren-windows-sessions.md) |
| moiren-i18n | 共享 locale 目录、`UiLanguage` 与全仓 `t!` 入口 | [moiren-i18n.md](moiren-i18n.md) |
| moiren-app-model | 服务/文档/UI 共用的纯值域 | [moiren-app-model.md](moiren-app-model.md) |
| moiren-project | 项目/偏好文档格式与存储、启动文档、日志路径约定 | [moiren-project.md](moiren-project.md) |
| moiren-plugin-host | 插件 UI 生命周期宿主（Win32 STA 线程上的原生编辑器窗口，其它平台为 stub） | [moiren-plugin-host.md](moiren-plugin-host.md) |
| moiren-service | 候选图、托管运行、快照和扫描任务 | [moiren-service.md](moiren-service.md) |
| moiren-ui-kit | GPUI 共享主题、控件与交互辅助 | [moiren-ui-kit.md](moiren-ui-kit.md) |
| moiren-app | 桌面壳、页面、服务投影与 CLI | [moiren-app.md](moiren-app.md) |

新增 crate 时，`.github/scripts/detect-changes.sh` 本身不用改：在该 crate 自己的 `Cargo.toml` 写 `[package.metadata.moiren.ci]`（tier 沿依赖边严格递增、platform、features-test/features-lint、miri 与 miri_suites、必要时 includes），并在 `crates/moiren-app/tests/architecture.rs` 的层表（`EXPECTED_TIERS`）登记 tier。schema、分层与可移植闭包纯净由该护栏测试在 CI 机器检查；完整清单见 [../repository.md](../repository.md) 的"新增 crate"一节。
