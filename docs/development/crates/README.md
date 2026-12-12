# Crate 指南索引

每个 crate 的局部规则（模块图、硬约束、验证命令、文档入口）。仓库级规则见 [../README.md](../README.md) 与 [AGENTS.md](../../../AGENTS.md)。

| Crate | 一句话职责 | 指南 |
|---|---|---|
| moiren-core | 可编辑 `LogicalGraph` 与控制协议（非实时、叶子） | [moiren-core.md](moiren-core.md) |
| moiren-signal | 有界 Latest/Stream 信号存储与 RT 发布所有权 | [moiren-signal.md](moiren-signal.md) |
| moiren-plugins | CLAP/VST2/VST3 ABI、扫描、实时插件实例（叶子） | [moiren-plugins.md](moiren-plugins.md) |
| moiren-engine | DSP、图编译、`EngineHost` 托管运行时 | [moiren-engine.md](moiren-engine.md) |
| moiren-audio-clock | 可移植时钟桥、伺服、SRC、延迟遥测与采集统计（`crates/audio/`） | [moiren-audio-clock.md](moiren-audio-clock.md) |
| moiren-vad-protocol | VAD 驱动 ABI v2 契约、PCM 槽位簿记与引擎桥（`crates/audio/`） | [moiren-vad-protocol.md](moiren-vad-protocol.md) |
| moiren-windows-audio | WASAPI/ASIO 后端、引擎侧 IO、VAD 传输适配、探针 | [moiren-windows-audio.md](moiren-windows-audio.md) |
| moiren-app | 应用服务、gpui 桌面 UI、CLI、持久化、i18n | [moiren-app.md](moiren-app.md) |

新增 crate 时，`.github/scripts/detect-changes.sh` 本身不用改：在该 crate 自己的 `Cargo.toml` 写 `[package.metadata.moiren.ci]`（tier 沿依赖边严格递增、platform、features-test/features-lint、miri 与 miri_suites、必要时 includes），并在 `crates/moiren-app/tests/architecture.rs` 的层表（`EXPECTED_TIERS`）登记 tier。schema、分层与可移植闭包纯净由该护栏测试在 CI 机器检查；完整清单见 [../repository.md](../repository.md) 的"新增 crate"一节。
