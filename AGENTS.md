# nsh-image-viewer 开发说明

SimpleImageViewer v3.1.7 的 NSH（Rust 模式）移植版。许可证：GPL-3.0-only。
上游镜像分支 `main`（跟踪 `upstream/main`，不要提交）；移植集成分支 `nsh`。

## 关键约定

- 保留 GPL-3.0-only 许可与全部上游功能；只把 egui / eframe / egui-wgpu 换成 NSH。
- **引擎/界面线程保持轻量**：解码、目录扫描、YAML 写入、缩略图、GPU 上传不得在组件体或事件处理器里同步执行；GPU 工作交给渲染线程（`CanvasRenderer: GpuRenderer`），通过 `CanvasBridge` / `GpuWaker` 唤醒。
- 仅 Windows x64（Win10 1809+ / Win11，DX12）。不支持 Win7；无原生 HDR 交换链输出（HDR 解码为浮点后 SDR 色调映射）。
- 上游文件迁入 `crates/siv-core` 后保持模块路径不变，便于合并上游；改动处加 `// nsh-image-viewer: 说明`。
- 新文件头部加 `// SPDX-License-Identifier: GPL-3.0-only`；移植自 VeloFiles（MIT）的代码注明出处。
- 文档只保留中文（`README.md`、`docs/*.md`、本文件、`CHANGELOG.md`、`RELEASE_NOTES.md`）；`LICENSE` 与 `THIRD-PARTY-NOTICES.md` 作为法律文本保留英文。
- 不要引入 `egui` / `eframe` / `egui_wgpu`；wgpu 类型来自 `nsh_gpu::wgpu`（wgpu 30）。
- NSH crate 版本 0.11.0；`nsh-platform-windows` 必须带 `shader` 特性（`app/Cargo.toml`）。
- 运行 cargo/nsh 前导出 `VCPKG_ROOT` 与 `VCPKG_VISUAL_STUDIO_PATH`（见 `docs/PACKAGING.md`）。

## 目录

| 路径 | 内容 |
|---|---|
| `app/` | NSH Rust 应用（`nsh-app-nsh-image-viewer`）：窗口/托盘/单实例、布局、输入与快捷键、OSD、设置面板、对话框、右键菜单、i18n、音频服务、目录树与图片列表、缩略图、自动更新 |
| `crates/siv-core/` | 与 egui 无关的上游核心（lib 名 `simple_image_viewer`）：加载池、各格式解码、WIC、HDR/PSB/RAW、扫描器、目录缓存、设置、音频、快捷键/右键菜单模型、打印核心、目录树位置、崩溃 SEH |
| `crates/siv-viewer/` | 无界面 `ViewerCore`：文件列表、导航、加载门控、图片安装、预加载/缓存、视图变换、分片、HDR、动画、幻灯片、过渡状态机 |
| `crates/siv-render/` | `CanvasBridge` + `CanvasRenderer: GpuRenderer`（SDR/HDR、分片、转场、计算任务、惰性管线、上传预算） |
| `crates/siv-tree/` | 无界面目录树模型（位置/磁盘/网络、排序、过滤、工作线程） |
| `crates/siv-extras/` | EXIF/XMP、像素源、文件操作、壁纸、打印封装、Windows 文件关联 |
| `crates/siv-browser/` | VeloFiles 移植的浏览器条目/排序/过滤/监听/导航历史 |
| `crates/siv-ui/` | 设计令牌与控件（`src/theme.json`） |
| `libraries/*-sys`、`vcpkg*` | vcpkg 静态库绑定（libtiff、libjpeg-turbo、libraw、openexr、libavif、libheif、libjxl、Monkey's Audio） |
| `locales/`、`assets/`、`docs/`、`scripts/` | 界面翻译；图标/ICC；中文文档；发布与基准脚本 |

## 验证命令

```sh
export VCPKG_ROOT='C:/Users/mei/vcpkg'
export VCPKG_VISUAL_STUDIO_PATH='C:\Program Files\Microsoft Visual Studio\2022\Community'
nsh check
cargo test -p siv-core --lib
cargo test -p siv-viewer -p siv-render -p siv-ui -p siv-tree -p siv-extras -p siv-browser --lib
cargo test -p nsh-app-nsh-image-viewer --lib
bash scripts/check-encoding.sh
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/release-windows.ps1
```

## 已知限制

- 仅 Windows x64；无原生 HDR 输出；无 Win7/macOS/Linux。
- 大目录的远端递归扫描已改为顺序 BFS + 缓存列表；本地递归仍用 jwalk。
- 远端读取暂无 Overlapped I/O 取消与断线重试熔断（列为后续项，见调研文档）。
- 目录树与图片列表的缩略图目前仍只为光栅格式生成真实缩略图，其余显示格式徽章。
