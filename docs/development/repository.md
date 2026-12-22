# 仓库结构与放置规则

## 定位

Moiren 是 Rust 2024 workspace，面向 Windows 实时音频：可编辑 `LogicalGraph` → 编译器产出 prepared plan → `EngineHost` 托管生命周期 → WASAPI/ASIO 等平台 transport → gpui-kit 桌面 UI。

## 目录职责

| 路径 | 职责 | 细则 |
|---|---|---|
| `crates/moiren-core` | 可编辑 `LogicalGraph` 拓扑与控制协议；非实时、无平台依赖 | [moiren-core](crates/moiren-core.md) |
| `crates/moiren-engine` | DSP 处理器、图编译、buffer、`EngineHost` 托管运行时 | [moiren-engine](crates/moiren-engine.md) |
| `crates/moiren-signal` | 有界 Latest/Stream 信号存储与发布所有权 | [moiren-signal](crates/moiren-signal.md) |
| `crates/moiren-plugins` | CLAP/VST2/VST3 ABI、扫描、实时实例（叶子 crate） | [moiren-plugins](crates/moiren-plugins.md) |
| `crates/audio/moiren-recorder` | 录制管线：格式 sink（WAV/MP3/FLAC）、`moiren-recording` worker、managed/plain reader 录制入口 | [moiren-recorder](crates/moiren-recorder.md) |
| `crates/audio/moiren-media` | 媒体播放管线：probe、decode、resample、channel mix、标签/波形分析与 playback session worker | [moiren-media](crates/moiren-media.md) |
| `crates/audio/moiren-audio-clock` | 可移植时钟桥、伺服、SRC、延迟遥测与采集统计 | [moiren-audio-clock](crates/moiren-audio-clock.md) |
| `crates/audio/moiren-vad-protocol` | VAD 驱动 ABI v2 契约、PCM 槽位簿记、引擎桥与 cfg(windows) 直连 owner | [moiren-vad-protocol](crates/moiren-vad-protocol.md) |
| `crates/moiren-windows-audio` | 专业音频后端：WASAPI Shared/Exclusive、ASIO、引擎侧 capture/render、VAD 传输适配、探针 | [moiren-windows-audio](crates/moiren-windows-audio.md) |
| `crates/moiren-windows-sessions` | 会话混音器行模型：应用会话行、可执行图标像素、无锁应用 meter 读数（叶子 crate） | [moiren-windows-sessions](crates/moiren-windows-sessions.md) |
| `crates/foundation/moiren-i18n` | 共享 `locales/zh-CN.yml` 单文件 en/zh-CN 目录、`UiLanguage` 与全仓 `t!` 入口 | [moiren-i18n](crates/moiren-i18n.md) |
| `crates/foundation/moiren-threads` | 进程级线程登记表：`register_thread`、`ThreadGuard`、`ThreadClass`、`snapshot`（依赖 `moiren-plugins` 的叶子 crate） | [moiren-threads](crates/moiren-threads.md) |
| `crates/app/moiren-app-model` | 服务/文档/UI 共用的纯值域（会话、导出、节点状态、播放列表、卡片投影） | [moiren-app-model](crates/moiren-app-model.md) |
| `crates/app/moiren-project` | 项目/偏好文档格式、版本迁移、磁盘存储、启动文档与日志路径约定 | [moiren-project](crates/moiren-project.md) |
| `crates/desktop/moiren-plugin-host` | 插件 UI 生命周期宿主：Win32 STA 线程上的原生插件编辑器窗口（其它平台为 stub 后端） | [moiren-plugin-host](crates/moiren-plugin-host.md) |
| `crates/app/moiren-service` | 候选图、操作请求、托管生命周期、后台任务与快照 | [moiren-service](crates/moiren-service.md) |
| `crates/desktop/moiren-ui-kit` | GPUI 共享主题、控件与交互辅助 | [moiren-ui-kit](crates/moiren-ui-kit.md) |
| `crates/moiren-app` | CLI、桌面壳、页面、服务投影与资源加载 | [moiren-app](crates/moiren-app.md) |
| `driver/vad` | 独立的 C++ ACX/KMDF 虚拟音频驱动实验源码（x64，VS + WDK；不随正式版发行） | `driver/README.md`、`driver/vad/STATUS.md` |
| `tools/rt-check` | 独立 Cargo workspace，用 `#[path]` 影子编译原生 RT 契约测试 | `tools/rt-check` |
| `tools/gen-icons` | 独立 Cargo workspace，把品牌 SVG 预渲染为 `assets/generated/`（自带 lock） | [moiren-app](crates/moiren-app.md) |
| `tools/audio-hack-lab` | 实验脚本与结论报告；日志不上库 | `tools/audio-hack-lab` |
| `scripts/` | 支持脚本（如 `vad-soak.ps1`） | — |
| `assets/logos/` | 共享品牌 SVG | `assets/logos/README.md` |
| `assets/generated/` | 预渲染图标产物与哈希清单（入库，漂移由测试把关） | [moiren-app](crates/moiren-app.md) |
| `docs/` | 设计、审计、验证、平台说明与开发规则 | [documentation.md](documentation.md) |
| `packaging/` | Windows 安装包脚本 | [release.md](release.md) |
| `vendor/gpui-pre` | vendored gpui 补丁 | [gpui-fork.md](../platform/gpui-fork.md) |

## crate 依赖方向

```
core, signal, plugins → engine → audio-clock / vad-protocol → windows-audio → service → app
plugins → threads → engine / plugin-host
audio-clock → windows-sessions → windows-audio
core, engine → app-model → project → service
i18n → project
core, engine, plugins, threads → plugin-host → service
i18n → ui-kit → app
engine → recorder → project / service → app
engine → media → service → app
```

`audio-clock` 与 `vad-protocol` 依赖 engine；`vad-protocol` 的契约测试套件 dev 依赖 `audio-clock`；两者都被 `windows-audio` 依赖。`windows-sessions` 只依赖 `audio-clock`（`NATIVE_SAMPLE_RATE` 常量），被 `windows-audio`、`service` 与 `app` 依赖。`threads` 只依赖 `plugins`（`ThreadGuard::enter` 的 CLAP 线程 tag 预热），被 `engine`、`plugin-host`、`windows-audio`、`service` 与 `app` 直接依赖。`recorder` 只依赖 `engine`（queue 端点）与 `threads`（worker 登记），被 `project`、`service` 与 `app` 直接依赖；engine 不重导出旧 `recorder::` worker/sink 路径。`media` 只依赖 `engine`（媒体 ring 端点）与 `threads`（worker 登记），被 `service` 直接依赖（app 经 service 传导）；engine 不重导出旧 `media::` pipeline 路径。

- `moiren-core` 是叶子，仅依赖 `thiserror`；不得引入 engine、平台或 UI 依赖。
- `moiren-signal`、`moiren-plugins` 也是叶子；`plugins` 不得依赖任何 `moiren-*` crate，由 engine 适配。
- `moiren-threads`（`crates/foundation/`）是引擎之下的叶子：只依赖 `moiren-plugins`（`ThreadGuard::enter` 为 RT 线程预热 CLAP 线程 tag 的 TLS 分配，使首块零分配；这是它唯一且有意为之的 `moiren-*` 依赖），不得依赖 engine、transport 或 UI crate；各消费方（含 engine 自身）直接依赖它，engine 不重导出旧 `threads` 路径。
- `moiren-audio-clock`、`moiren-vad-protocol` 不得依赖任何平台 transport crate；平台耦合只留在 `moiren-windows-audio`（它经再导出保持原有路径与公开面）。
- `moiren-recorder`（`crates/audio/`）只做控制侧录制管线：只依赖 `moiren-engine` 与 `moiren-threads`，不得依赖平台 transport 或 UI crate；文件 IO 只在 `moiren-recording` worker 线程上运行。
- `moiren-media`（`crates/audio/`）只做控制侧媒体播放管线：只依赖 `moiren-engine` 与 `moiren-threads`，不得依赖平台 transport 或 UI crate；decode 与文件 IO 只在 session worker 线程上运行。
- `moiren-windows-sessions` 是叶子：只依赖 `moiren-audio-clock` 与 `windows`（图标提取），不得依赖 `moiren-windows-audio`；边保持 transport → sessions 单向。
- `moiren-windows-audio` 不依赖 app；`moiren-app` 是栈顶，可依赖所有库 crate。
- `moiren-i18n`（`crates/foundation/`）与 `crates/app/` 下的 `moiren-app-model`、`moiren-project` 只做纯值与文档持久化：不依赖平台 transport，不依赖 UI crate；`i18n` 是不依赖任何 `moiren-*` crate 的叶子，`app-model` 只依赖 `core` 与 `engine`，`project` 可以引用 `core`、`engine`、`app-model`、`i18n` 与 `recorder`，不能反向依赖服务。
- `moiren-service` 依赖文档、模型、引擎和宿主的可移植接口，不依赖桌面应用或 GPUI；桌面负责投影与交互。
- `crates/desktop/` 下的 `moiren-plugin-host` 只依赖 `core`、`engine`、`plugins`、`threads`（Windows 下再加 `windows` crate）；不得依赖 service、project 文档层或任何 UI crate。
- `moiren-ui-kit` 只依赖 `gpui-kit`、`moiren-i18n` 与 `rust-i18n`，不依赖 app、服务或音频模型。
- 新增跨 crate 依赖前，先确认方向没有反向、没有把平台细节带进 core/engine。

## 代码放置

- 每个 crate 用 `src/` 放源码、`tests/` 放集成测试、`examples/` 放可运行示例（可选）。
- 模块按职责拆分，避免 God 文件；控制面与实时面、平台层与逻辑层分开。
- 共享令牌、通用控件和交互辅助放在 `crates/desktop/moiren-ui-kit/src/`；页面、壳、业务控件和资源注册留在 `crates/moiren-app/src/ui/`；Tabler 图标在 `crates/moiren-app/assets/icons/`；UI 不使用 markup 语言。
- 新增模块先找已负责该领域的父模块；不要为单实例造抽象，也不要把内聚文件按行数硬拆。

## 新增 crate / 目录 / feature gate

`crates/` 的子目录按层分组：`foundation/` 放引擎之下的叶子 crate，`audio/` 放音频时钟、VAD 协议、录音与媒体播放管线，`app/` 放应用层的可移植 crate，`desktop/` 放桌面宿主与共享 UI 库。分组目录只表达层位，层级仍以各 crate `Cargo.toml` 的 `tier` 为准。

必须同 PR 完成：

1. `Cargo.toml` workspace `members`、共享依赖与 `[lints] workspace = true`。
2. crate 自己的 `Cargo.toml`：`[package.metadata.moiren.ci]`（`tier` 沿依赖边严格递增、`platform`、`features-test`/`features-lint`、`miri` 与 `miri_suites`，必要时用 `includes` 登记 crate 外被它消费的路径）；再补 `detect-changes.test.sh` 断言与 `crates/moiren-app/tests/architecture.rs` 层表（`EXPECTED_TIERS`）行。`.github/scripts/detect-changes.sh` 由 `cargo metadata` 驱动，本身无需修改。
3. `.github/workflows/runtime-foundation.yml` 的 push-main 全量清单、必要的 Miri/feature 步骤。
4. 根 `AGENTS.md` 的 crate 列表（如仍是摘要级）、本目录的索引与本文件、对应 crate 指南。
5. crate 的 `README.md`（面向使用者）与 `docs/development/crates/<name>.md`（面向修改者）。

feature gate 的既有约定：每个 feature 都是"非默认消费面"的门控（探针、headless 测试、profiler、编码器），在 `Cargo.toml` 注释用途，示例用 `required-features` 钉住，CI 显式 lint 门控面。

## 文档入口

完整文档体系见 [documentation.md](documentation.md)；第一次接触项目建议顺序：[README.md](../../README.md) → [AGENTS.md](../../AGENTS.md) → 本目录 → 对应 crate 指南。
