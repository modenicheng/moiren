# Windows 安装与发行

## 下载与验证

- GitHub Releases 存放正式的 `Moiren-<版本>-windows-x64-setup.exe` 和同名 `.sha256` 文件。
- 合并到 `main`、Release Please 版本 PR 更新及留空 `release_tag` 的手动触发会构建安装包，并在 Actions 运行详情中提供 `Moiren-Windows-x64`，保留 14 天；普通 PR 不构建安装包。
- 安装包面向 Windows 11 x64，以当前用户权限安装到 `%LOCALAPPDATA%\Programs\Moiren`，并创建开始菜单入口。设置中的「已安装的应用」可卸载程序，用户数据保留。
- 当前安装包未配置 Authenticode 签名。Windows 可能显示发布者未知。安装包不含内核音频驱动；虚拟设备由用户安装 `usbip-win2`，自研 ACX 驱动仅为实验源码，不随正式版发行。
- **许可与第三方合规说明**：Moiren 本体以 MIT 许可发布（见根目录 `LICENSE`），安装包附带完整第三方许可声明 `THIRD-PARTY-LICENSES.txt`（亦可在应用内「设置 → 第三方许可」查阅）。录音 MP3 编码路径依赖 `mp3lame-sys` / `mp3lame-encoder`（静态链接 LAME，LGPL-2.0 / LGPL-3.0）；对外发布二进制安装包时，发布说明须注明该 LGPL 依赖并提示用户可依据本仓库对应版本源码、Cargo 锁文件及工具链说明自行替换 LAME 版本后重新构建与重链接。

用 `Get-FileHash -Algorithm SHA256 .\Moiren-<版本>-windows-x64-setup.exe` 计算哈希，与 `.sha256` 文件首列比对。

## 本地打包

Windows 上准备 Rust/MSVC 工具链、PowerShell 7 和 Inno Setup 6.5.4。从仓库根目录运行：

```powershell
.\packaging\windows\build-installer.ps1 -Iscc 'C:\Program Files (x86)\Inno Setup 6\ISCC.exe'
```

产物位于 `target/installer/`。在没有现有 Moiren 安装的干净 Windows 会话执行冒烟测试：

```powershell
$version = (Get-Content version.txt -Raw).Trim()
.\packaging\windows\test-installer.ps1 -Installer "target/installer/Moiren-$version-windows-x64-setup.exe"
```

该测试覆盖当前用户安装、同版本覆盖安装、安装后运行插件扫描子进程和离线音频示例，以及卸载。桌面交互和音频硬件验收仍在实际目标机上进行。

## 自动发版

1. 合并到 `main` 的 Conventional Commits 由 Release Please 汇入版本 PR。该 PR 更新 `CHANGELOG.md`、`version.txt`、桌面 crate 版本和根 `Cargo.lock`。
2. 按普通 PR 流程检查并合并版本 PR。Release Please 创建 `v<版本>` tag 和对应的 Release 草稿。
3. 同一次 workflow 从 tag 指向的提交构建，验证安装并上传 Actions 产物。发布 job 检查 tag 和 SHA-256，再上传两个文件并公开草稿。
4. 打包或上传失败时，草稿保留。在 `main` 上重新运行失败 job，或手动运行 **Windows installer and release** 并填写草稿的 `release_tag`。留空时生成当前选中分支的 Actions 安装包。

默认使用 `GITHUB_TOKEN`。仓库管理员需在 Settings → Actions → General 启用 **Allow GitHub Actions to create and approve pull requests**，维护者随后在版本 PR 上批准运行检查。需要让版本 PR 自动触发检查时，可配置仓库 secret `RELEASE_PLEASE_TOKEN`，使用仅限此仓库并具有 Contents、Issues、Pull requests 写权限的 GitHub App 安装令牌或个人访问令牌。实际打包和发布在同一 workflow 内执行。
