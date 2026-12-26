# Windows 打包与发布

## 环境要求

- Rust（stable，MSVC 工具链）+ NSH CLI 0.11（`nsh`）
- Visual Studio 2022（带 x64 C++ 工具链；VS 2026 仅 x86 时不行）
- vcpkg：`C:/Users/mei/vcpkg`（固定在 `vcpkg.json` 的 baseline `9818f30`）
- Monkey's Audio SDK：`3rdparty/monkey-sdk/`（每个工作树一份；见 `libraries/monkey-sdk-sys`）
- Inno Setup 6（`ISCC.exe`，默认在 `%LOCALAPPDATA%\Programs\Inno Setup 6\`）
- 首次在某个工作树构建前：`"$VCPKG_ROOT/vcpkg.exe" install --triplet x64-windows-static`（生成 `vcpkg_installed/`）

所有 cargo/nsh 命令前必须导出：

```sh
export VCPKG_ROOT='C:/Users/mei/vcpkg'
export VCPKG_VISUAL_STUDIO_PATH='C:\Program Files\Microsoft Visual Studio\2022\Community'
```

## 构建与检查

```sh
nsh check                                   # 工作区类型检查（约 30–45 s）
cargo test -p siv-core --lib                # 核心测试
cargo test -p siv-viewer -p siv-render -p siv-ui -p siv-tree -p siv-extras -p siv-browser --lib
cargo test -p nsh-app-nsh-image-viewer --lib
bash scripts/check-encoding.sh              # 检查常见乱码
```

## 发布脚本

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/release-windows.ps1
```

脚本依次执行：

1. `nsh package --target windows`：Rust description crate + Windows runner（fat LTO）→ `.nsh/out/nsh-image-viewer/`、`nsh-image-viewer.zip`、版本化更新包、安装脚本 `.iss`。
2. 清理暂存目录中的用户残留文件（`siv_settings.yaml`、`siv_hotkeys.yaml`、`siv_context_menu.yaml`、`siv_log.txt`、`crash_report.txt`、`*.log`、`.nsh-updater-*`）。
3. 放入 `vcomp140.dll`（LibRaw 的 MSVC OpenMP 运行时）、`LICENSE`、`THIRD-PARTY-NOTICES.md`、`README.md`。
4. 从修补后的暂存目录重建绿色 zip 和更新用版本化 zip（`nsh-image-viewer-<version>-windows-x86_64.zip`）。
5. 生成 Ed25519 签名的更新清单 `latest.json` + `latest.json.sig`（私钥默认读 `../keys/update.secret`，可用 `-UpdateKey` 指定；`-Tag` 默认 `v<version>`）。
6. 修补 `.iss` 并编译 Inno Setup 安装包：
   - 加入 GPL-3.0 许可页；
   - **本地化快捷方式**：按系统界面语言命名（简体中文「图片查看器」、繁体台湾「圖片查看器」、繁体港澳「圖片檢視器」、其他「Image Viewer」），并删除旧版 `nsh-image-viewer.lnk`。脚本保持纯 ASCII，中文名由码点拼装后写入 UTF-8(BOM) 的 `.iss`。
7. 可选代码签名（`-CertSubject` / `-PfxPath`），最后输出各产物大小与 SHA-256。

常用参数：`-SkipPackage`（复用已有 .nsh\out）、`-SkipZip`、`-SkipManifest`、`-SkipInstaller`。

### 产物（.nsh/out/）

| 文件 | 说明 |
|---|---|
| `nsh-image-viewer/` | 绿色目录，可直接运行 |
| `nsh-image-viewer.zip` | 绿色版压缩包（上传到 Release） |
| `nsh-image-viewer-<version>-windows-x86_64.zip` | 应用内更新下载的压缩包（含 vcomp140.dll、nsh/assets/nsh-updater.json） |
| `nsh-image-viewer-setup.exe` | Inno Setup 安装包（按用户安装到 `%LOCALAPPDATA%\Programs\nsh-image-viewer`） |
| `latest.json` / `latest.json.sig` | 签名更新清单（应用更新只认这 2 个文件） |

4.3.0 实测数据（最终 fat-LTO 包）：exe 61,570,560 B（无 `.debug_*` 段）、绿色 zip 32,258,714 B、版本化更新 zip 32,258,714 B、安装包 24,027,359 B；Rust description crate 约 49 秒，Windows runner fat-LTO 约 8–19 分钟（随构建机缓存负载变化），Inno 安装包约 22–41 秒。

### 打包注意事项

- `nsh package` 默认不包含 `vcomp140.dll`，必须经 `release-windows.ps1` 修补。
- `nsh-image-viewer.exe` 图标来自 `nsh.json` 的 `assets/icon.png`，同时会生成多尺寸 `nsh/icon.ico` 以供托盘/任务栏使用。
- `nsh/assets/nsh-updater.json`（由 NSH 生成）包含版本、GitHub 仓库与 Ed25519 公钥，应用从 exe 同目录读取。
- MSIX（`nsh package --format msix`）目前不可用：缺少 `vcomp140.dll`，且 `WindowsApps` 只读导致 exe 同目录的 `siv_settings.yaml` 无法保存。

## 应用内更新

- `nsh.json` 的 `updater`：`{ "github": "kingfree/nsh-image-viewer", "publicKey": "Vd2MS27y81CF6O2TrTPBG34toSR7YpXvUiaYPclzuKA=" }`。
- 私钥放在仓库外 `keys/update.secret`（已被 `.gitignore` 忽略），公钥 `keys/update.pub` 入库。更换密钥用 `nsh keygen keys/update`，并同步更新 `nsh.json`。
- 应用启动后静默检查一次，设置 → 关于 → 软件更新可手动检查/下载并重启；更新包会校验 SHA-256、大小与清单 Ed25519 签名。
- 发布新版本：修改 `nsh.json` / `Cargo.toml` 版本号 → 更新 `RELEASE_NOTES.md` → 运行发布脚本 → `git tag vX.Y.Z` → 上传 5 个资产：

```sh
gh release create vX.Y.Z --repo kingfree/nsh-image-viewer --title "nsh-image-viewer vX.Y.Z" \
  --notes-file RELEASE_NOTES.md --latest \
  .nsh/out/nsh-image-viewer.zip .nsh/out/nsh-image-viewer-X.Y.Z-windows-x86_64.zip \
  .nsh/out/nsh-image-viewer-setup.exe .nsh/out/latest.json .nsh/out/latest.json.sig
```

客户端读取 `https://github.com/kingfree/nsh-image-viewer/releases/latest/download/latest.json`；不要发布 draft / prerelease。

## 已知限制

- 仅 Windows 10 1809+ / 11 x64（DX12）。不支持 Win7。
- 无原生 HDR 交换链输出（HDR 文件解码为浮点后色调映射到 SDR）。
- 安装包未做代码签名，SmartScreen 可能提示。
