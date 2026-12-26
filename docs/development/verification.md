# 验证与 CI

本文是"声明已完成"之前的检查单。原则：**说法要有可复现的证据；便携测试、CI、硬件验收分开记录。**

## 常用命令

```sh
cargo build --locked --workspace
cargo check --locked --workspace --all-targets
cargo test --locked --workspace
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo run --locked -p moiren-app
cargo run --locked -p moiren-app -- --gain 0.25   # 离线音频演示，不打开设备
python scripts/generate-third-party-licenses.py --check   # THIRD-PARTY-LICENSES.txt 与 Cargo.lock 无漂移
```

普通测试不打开音频设备；`moiren-app` 的 headless UI 验收需要 Windows，不包含下表中的 `moiren-ui-kit` 单元测试：

```sh
cargo test --locked -p moiren-app --features gpui-test
```

## 功能门控与独立 harness

`cargo test --workspace` 只是便携基线，不是完整门禁。按改动面补跑：

| 面 | 命令 |
|---|---|
| 录音编码器与 worker | `cargo test --locked -p moiren-recorder --features mp3,flac --lib`；`cargo test --locked -p moiren-recorder --features mp3,flac --test host_recording` |
| 媒体播放管线 | `cargo test --locked -p moiren-media --lib`；`cargo test --locked -p moiren-engine --lib media`（engine 侧 ring/RT source 传输测试） |
| windows-audio VAD 探针 | `cargo test --locked -p moiren-windows-audio --features vad-probe,probe-tools --example vad_lifecycle --example vad_native --example vad_active_lifecycle` |
| windows-audio 探针示例 | `cargo build --locked -p moiren-windows-audio --examples --features probe-tools` |
| 应用服务（Linux / Windows） | `cargo nextest run --locked -p moiren-service --features vad-integration-probe`；桌面测试通过 `test-support` 使用假后端，不打开真实设备 |
| 共享 UI 控件（Windows） | `cargo nextest run --locked -p moiren-ui-kit --features gpui-test`；`cargo clippy --locked -p moiren-ui-kit --all-targets --features gpui-test,component-gallery -- -D warnings` |
| app 深度门控 | `cargo test --locked -p moiren-app --features gpui-test,vad-integration-probe`；`cargo test --locked -p moiren-app --features gpui-test,vad-integration-probe --example vad_integration` |
| app profiler 代码 | `cargo clippy --locked -p moiren-app --all-targets --features ui-profiler -- -D warnings` |
| rt-check 影子测试 | `cargo test --locked --manifest-path tools/rt-check/Cargo.toml` |
| VAD driver 便携测试 | `bash driver/vad/test-portable.sh` |
| VAD driver 构建/测试 | Windows + Visual C++ + WDK 10.0.28000.0：`.\driver\vad\build.ps1`、`.\driver\vad\test.ps1` |
| Windows 安装与发行 | `actionlint .github/workflows/windows-release.yml`、锁定依赖的 x64 release 构建、静默安装/覆盖安装/离线运行/卸载、Release 资产 SHA-256 校验。命令见[安装与发行](release.md) |

## CI 机制

- 运行时门禁由 `.github/workflows/runtime-foundation.yml` 执行。安装包构建与发版由 `.github/workflows/windows-release.yml` 执行。
- PR 由 `.github/scripts/detect-changes.sh` 把 diff 映射到测试面并生成动态 Miri 矩阵；push 到 main 恒全量。映射从 `cargo metadata --no-deps` 派生：每个 crate 的 CI 事实（`tier`、`platform`、`features-test`/`features-lint`、`miri` 与 `miri_suites`、`includes`）写在该 crate 自己 `Cargo.toml` 的 `[package.metadata.moiren.ci]`，依赖闭包取真实 manifest 边（normal/build/dev 都算）；仅测试/示例/文档改动只保留该 crate 自身测试面、不再扇出到依赖方（`tests/fixtures/**` 除外，fixture 被跨 crate 消费）；crate 目录之外被它消费的路径用 `includes` 登记（如 VAD driver 之于 `moiren-vad-protocol`）。这些事实的 schema、分层与依赖方向由 `crates/moiren-app/tests/architecture.rs` 护栏测试在 CI 机器把关。
- 门禁包含：fmt、Linux（仅便携 crate）与 Windows 并行分片（`test-windows-core` 覆盖便携/Windows 核心 crate 与 `rt-check`，`test-windows-app` 覆盖 `platform = "windows"` 的 `moiren-ui-kit` 与 `moiren-app` 及其 headless 测试）的 `cargo-nextest` 测试与 clippy（编解码与音频仿真 crate（`flacenc`/`claxon`/`mp3lame-sys`/`moiren-media`/`moiren-engine`/`moiren-audio-clock`/`moiren-windows-audio`）在 dev/test profile 以 `opt-level = 2` 编译）、含可移植 `unsafe` 契约的 3 个 crate 的 Miri（`moiren-signal` 按两种模型各拆 2 个并行 hash 分片、`moiren-engine` unsafe/RT 契约、`moiren-vad-protocol` `vad_pcm_bridge` 契约与 `vad::pcm` 模块过滤，stacked 与 Tree Borrows 两种）、rt-check、VAD driver 便携测试。
- Windows clippy 对同一组 crate 跑两遍：带 `features-lint` 的 `--all-targets` 配置，再跑一遍无 feature、仅 lib/bin 的发行配置（与安装包一致）。`--all-targets` 会把 `cfg(test)`/feature 门控的调用者编进每个 crate，掩盖只有它们才触达的死代码；发行配置那一遍专门抓这类漂移（先例：#307 把 `OctaveGrid::twelfth` 收窄为 `pub(crate)` 后 PR 全绿、仅 main 运行的 installer 失败）。
- 缓存新鲜度由 `.github/scripts/sync-cache-mtimes.py` 维护：与 `Swatinem/rust-cache` 伴随保存源文件的 SHA-256 与 mtime 清单；命中缓存后未改动文件恢复已记录的 mtime，有改动（含堆叠 PR 或回退提交导致的较早提交时间）或新增文件强制设为严格晚于 `target/` 产物的时间戳，避免复用过期 `.rlib`。
- `moiren-core` 和 `moiren-ui-kit` 通过 `#![forbid(unsafe_code)]` 在编译期静态证明安全，不进 Miri；`moiren-plugins` 与 `moiren-app` 也不进 Miri（前者测试 spawn rustc 并加载真实 dylib，后者需要桌面栈）。
- 注意：**crate 目录内的文档（含 `crates/*/AGENTS.md`）会触发该 crate 的测试面**；根级 docs 通常不触发。文档 PR 也可能跑全 crate 测试，这是映射的既有设计，不是异常。
- 未知路径与根 manifest/lock/toolchain/workflow/CI 脚本变化会保守回退到全量。

## 本地/跨机环境

个人机器、辅助测试机、代理、ssh 别名、线程数、TEMP 绕法、本机 cargo/Miri 坑属于本地信息，见未跟踪的 `docs/development/local/`（模板见 [local.example.md](local.example.md)）。不存在时按本文件门禁在本机串行执行，并先向用户确认；不要假设某台机器一定可用。

通用要求：重命令一次一个、降低并发避免降频；Windows 本地 Miri 的 std 分配器误报不能当回归，以 Linux CI 为准；时序脆弱测试用"隔离单跑 + CI 是否复现 + 对照 main 同条件"判定。

Miri 浮点断言：Miri 默认随机化浮点——NaN 离开任何浮点运算或 float→float 转换（含 `f32 as f64` 拓宽）后符号与载荷随机，libm 类不精确函数（`sin`/`cos`/`exp`/`log`/`pow*`）带 ±4 ULP 随机误差，`mul_add` 是否融合与 `min`/`max` 平局取哪边同样随机；普通 `+ - * /` 对非 NaN 值仍确定，CI 不设 `-Zmiri-deterministic-floats`，照默认跑。因此 NaN 的位型断言必须在样本自身类型上用 `to_bits()` 比较，中间不得经过任何浮点运算或类型转换（先例：`crates/moiren-engine/src/processor/sidechain_map.rs` 测试模块的 `assert_bits`）；libm 与 `mul_add` 的结果在 Miri 下只做容差比较，原生逐位、`cfg!(miri)` 才放宽（先例：processor golden 测试的 `cfg!(miri)` 容差分支）。Miri 下「两值只差符号」「libm 结果末位抖动」是随机现象，不是顺序依赖，不要按顺序脆弱测试的方式处置。

## 硬件与 soak

- 真机验收由用户按清单执行（设备切换、拔卡、卡死复现、插件扫描、VAD、ASIO、soak 等）；agent 不代替用户做硬件结论。
- 证据位置：`docs/validation/`（验收契约）、`docs/experiments/`（按日期的实验 JSON/日志）、`docs/designs/screenshots/`（UI 截图）、`docs/designs/evidence/`（soak/测量证据）；个人过夜 soak 数据放本地未跟踪目录。
- 硬件验收与便携测试分开报告：不要说"测试全绿"而实际只跑了便携部分；也不要把一次真机结果外推成长期稳定性。

## 完成定义

一次改动可以报告"完成"，至少满足：

1. 改动面对应的 fmt/clippy/test 已通过；Miri/rt-check/feature gate 按本文件"功能门控与独立 harness"一节补跑。
2. CI 对本次 PR 的检查通过（或有明确证据说明为何某面不适用）。
3. 行为变化已更新对应文档/截图/设计状态（见 [documentation.md](documentation.md)）。
4. 需要实机验收的项在报告里明确标为"待用户执行"，并列出验收点。
5. 没有用旧截图/旧命令输出冒充本次证据。
