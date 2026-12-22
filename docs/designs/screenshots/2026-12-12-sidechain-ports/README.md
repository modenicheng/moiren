# Sidechain port screenshots (2026-12-12)

内容：侧链输入端口的呈现（设计 27 切片 S3c-2）落地后的截图 5 张：
`graph-ports-unwired.png`（未连接：空心三角与 `SC`）、`graph-ports-wired.png`（已连接：实心
三角与 `SC · 2ch`；Input 同时接 Compressor 的主输入与侧链输入，Compressor 接 Gate 的侧链
输入）、`graph-ports-compact.png`（画布缩放 0.68）、`matrix-sidechain-columns.png`（Matrix 的
侧链列与列头小标记）、`mixer-sidechain-tags.png`（Mixer 的 Inputs 标签与 Sends 标记）。

来源：随 #271（2026-12-12，feat(ui): present the sidechain input ports）一并提交；现行规则见
仓库根 [`FRONTEND.md`](../../../../FRONTEND.md) 的 §7.1 / §7.2 / §7.3，侧链语义色
`sidechain/active` 登记在同一文件的 §5.2。

生成方式：`ui_capture` 的侧链场景 `MOIREN_CAPTURE_GRAPH_SIDECHAIN=<free|wired>`（紧凑图另设
`MOIREN_CAPTURE_GRAPH_ZOOM=0.68`），在 CI 的 Windows 运行器上采集；运行器的屏幕把窗口钳在
1024 × 720，所以两档图只差缩放。场景的造图见
[`capture/scenes_pages.rs`](../../../../crates/moiren-app/src/ui/shell/capture/scenes_pages.rs)。

说明：上面五个文件名是 #271 提交时的采集产物；当前同一场景按
`graph-sidechain-{mode}.png`、`matrix-sidechain-{mode}.png`、
`mixer-sidechain-{mode}.png` 命名输出（紧凑图仍设 `MOIREN_CAPTURE_GRAPH_ZOOM=0.68`）。
