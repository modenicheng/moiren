# Moiren drivers

> 已停产品化（2026-12-07）：正式版虚拟音频统一走 USB/IP（见 [docs/TODO.md](../docs/TODO.md)
> 的 2026-12-07 条目与[设计 26](../docs/designs/26-usbip-transport-scheduling.md)）。
> `driver/vad` 的 ACX 驱动仅保留为研究/探针线，不随正式版分发，也不是运行时后备。

`vad/` is the independent x64 ACX/KMDF virtual-audio driver research/probe line.
See its [historical status](vad/STATUS.md), [control ABI](vad/ABI.md) and
[source provenance](vad/PROVENANCE.md) before using the unsigned artifacts.

From the repository root, in PowerShell with Visual C++ and WDK 10.0.28000.0:

```powershell
.\driver\vad\build.ps1
.\driver\vad\test.ps1
```

Build outputs and logs stay under `vad/build/`, which is ignored. The build
does not install a driver, sign a binary, alter boot/debug settings or access a
remote target. No Rust/Engine/application route uses this driver by default.

## Opt-in probes and continuous soak (research/probe line)

The probes and soak runner remain available for a separately installed test
driver; ordinary Cargo tests do not install drivers, open audio devices or
change defaults.

```powershell
cargo build --locked --release -p moiren-app --features vad-integration-probe --example vad_integration
Get-FileHash target/release/examples/vad_integration.exe -Algorithm SHA256
cargo run --locked -p moiren-windows-audio --example vad_lifecycle --features vad-probe -- --help
cargo run --locked -p moiren-windows-audio --example vad_native --features vad-probe,probe-tools -- --help
```

`vad_lifecycle` accepts `--exercise [--rounds=100] [--simultaneous]`; `vad_native`
accepts `--exercise [--seconds=2] [--timer]`. The `--exercise` paths need a
present, separately installed VAD driver.

Copy the reviewed `vad_integration.exe` built from a committed source state and
[`scripts/vad-soak.ps1`](../scripts/vad-soak.ps1) into the dedicated test guest.
Record the executable SHA-256 and source commit, then use a fresh output
directory:

```powershell
.\vad-soak.ps1 -Executable C:\MoirenVadTest\vad_integration.exe `
    -ExpectedSha256 <SHA256> -SourceCommit <COMMIT> `
    -OutputDirectory C:\MoirenVadTest\soak-unique-tag `
    -IdleSeconds 28800 -PcmSeconds 28800
```

`-IdleSeconds` and `-PcmSeconds` default to 28,800 seconds each (0–28,800; at
least one must be nonzero). Optional `-PcmFile <wav>` loops WAV material for
the PCM phase and requires `-PcmSeconds > 0`. The runner checks the guest name
(default `DRIVER-TEST`, override with `-ExpectedComputer`), the executable
digest and a fresh output directory, and disables guest sleep/hibernation; it
does not install a driver or change audio defaults. Rehearse with short
durations first. Keep `preflight.json`, `running.json`, `resources.jsonl`,
`stdout.log`, `stderr.log`, `probe/report.json` and `result.json`. Creating a
`cancel` file in the output directory terminates the owned probe and is recorded
as a failure to complete. A started run or short rehearsal is not a PASS; only
completed continuous phases and actual PCM/timeline evidence count, and
`result.json` still leaves `resource_growth_qualified=false` for manual review.
