# Moiren VAD driver status

> 历史记录（研究/探针线，最后更新 2026-10-27）。2026-12-07 起正式版虚拟音频统一走
> USB/IP（见 [docs/TODO.md](../../docs/TODO.md) 的 2026-12-07 条目与
> [设计 26](../../docs/designs/26-usbip-transport-scheduling.md)）；自研 ACX 驱动不随
> 正式版分发，也不是运行时后备。本文不再维护现行 gate 状态，也不作为发布依据。

## 可考的历史结论

- **8 小时 idle soak 通过**（2026-10-22，探针 EE66F090）：28,730/28,800 个验证窗口，
  zero epochs，资源趋势平坦。该结论只覆盖 idle 相位；VM 整机冻结时观察器与渲染一起
  冻结，窗口 gate 看不见这种冻结（`maximum_advance_gap_ms=1336` 仍全部通过）。
- **8 小时 music 相位未通过，完整 16 小时未通过**。2026-10-22 的 music 相位在 22.5 分钟因
  一个 480 帧推断捕获缺口触发 zero-discontinuity gate，相关性 376/1,348 窗口（27.9%），
  远低于 gate；后续 2026-10-22/23 夜间与 2026-10-24 的重复 8h music 运行也未取得通过记录
  （2026-10-24 最后一轮的结果在原台账中未记录）。
- **有界目标机结果（2026-10-21）**：在验证过的 production child binding 下，exclusive
  event-mode 8/8 PCM case 通过；`native-timer-production-phase` 也通过 8/8 exclusive timer
  case。这些是有界运行，不是 sustained、repeatability 或发布资格。早期 event-mode 曾记录
  microphone 21–32 dropped packets/s；half-period pacing 后改善，但历史 long-stall epoch
  mismatch 仍保留在证据里。
- **源码/host 与构建**：五组 host suites（lifecycle、audio、ownership、timer、cleanup）与
  WDK analyzed build 曾通过，只对当时检查的源码版本成立。测试签名包曾在 VMware Windows 11
  目标机安装并做过有界 raw-PDO/lifecycle 检查；标准用户目标机验收、fresh-OS 安装、
  Driver Verifier、production signing、100 轮生命周期与长期稳定性均未取得资格。
- 控制访问边界（AU `GRGW` SDDL、单 owner、非应用身份隔离）见 [ABI.md](ABI.md)。

## 文件

- 构建、测试与仍可用的探针/soak 操作：[driver/README.md](../README.md)
- 控制/PCM ABI 契约：[ABI.md](ABI.md)
- 来源与许可：[PROVENANCE.md](PROVENANCE.md)
