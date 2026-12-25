# nsh-image-viewer

[English](README.md)

**nsh-image-viewer** 是 [SimpleImageViewer](https://github.com/z16166/SimpleImageViewer) v3.1.7 的
**NSH（Native Shell）0.11 Rust 模式**移植版 —— 一个面向大型图库的快速图片查看器，支持常见与高动态
静态图、Photoshop 文档、60 余种相机 RAW、后台音乐播放、目录树导航与持久化设置。

原版的 egui / eframe / egui-wgpu 界面外壳已替换为 NSH：与 egui 无关的核心代码原样复用，查看器状态机成为
无界面的 `siv-viewer` crate，画布由 `siv-render` 在 NSH 的 `GpuRenderer` 渲染线程上绘制（wgpu 30，
DX12）。许可证：**GPL-3.0-only**。

![界面截图](assets/screenshot.jpg)

---

## 与原版的差异

| 方面 | 原版（SimpleImageViewer 3.1.7） | nsh-image-viewer（本移植版） |
|---|---|---|
| 界面外壳 | egui / eframe / egui-wgpu | NSH 0.11（Rust 模式）；控件与设计令牌位于 `crates/siv-ui` |
| GPU 渲染 | eframe/egui-wgpu + 修补后的 wgpu crate | `siv-render`（`CanvasRenderer: nsh_gpu::GpuRenderer`，wgpu 30，DX12），运行在 NSH 渲染线程 |
| 平台 | Windows（含 Win7）、macOS、Linux | **仅 Windows 10 1809+ / 11 x64**；不支持 Win7；无 macOS/Linux 构建 |
| HDR 输出 | Windows / Linux(HDR) 原生 HDR 交换链 | **仅 SDR 色调映射**：HDR 文件解码为浮点后映射到 8 位目标；保留曝光（EV）调节与 HDR gain-map SDR 显示选项 |
| 打包 | cargo + Inno Setup 发布流程 | `nsh package --target windows` + `scripts/release-windows.ps1`（见 [docs/PACKAGING.md](docs/PACKAGING.md)） |
| CI | 上游 GitHub Actions | 仓库不再附带 CI 工作流（上游 egui CI 已删除）；用下方命令在本地验证 |

原版功能集保留，未完成的部分见 [本移植版的已知缺口](#本移植版的已知缺口)。
原版与 egui 无关的模块（加载器、HDR 解码、PSD/PSB、RAW、扫描器、设置、音频、快捷键、右键菜单、打印核心等）
放在 `crates/siv-core`，并保持模块路径不变以便合并上游改动；见 [docs/UPSTREAM.md](docs/UPSTREAM.md)。

---

## 功能列表

- **快速图片加载** — 后台加载线程池预加载相邻图片，翻页无延迟；包含 Windows 大尺寸竖拍（旋转）JPEG 的 WIC 管道优化。
- **图像格式** — 常见与现代静态图、Photoshop 文档及 60 余种相机 RAW（RAW 仅浏览）。
  - **常见静态**：JPEG、PNG、GIF、BMP、TIFF、TGA、WebP、ICO、PNM、QOI
  - **现代与高动态**：JPEG XL（`.jxl`）、AVIF / AVIFS 序列（`.avif`、`.avifs`）、OpenEXR（`.exr`）、Radiance HDR（`.hdr`）、HEIF / HEIC / HIF（含典型 iPhone HEIC）
  - **Photoshop**：PSD / PSB，支持全部混合模式（色相、饱和度、颜色、明度）、矢量蒙版、Bitmap / Indexed / Duotone / Multichannel / Lab 色彩模式；大 PSB 加载前有内存安全检查，高位深文件精确色调映射。所有图层都隐藏时可在 **设置 > 显示** 中选择启发式预览或显示全部图层合成。
  - **相机 RAW**（60 余种）：佳能（`.cr2`、`.cr3`）、尼康（`.nef`、`.nrw`）、索尼（`.arw`）、富士（`.raf`）、松下（`.rw2`）、奥林巴斯（`.orf`）、宾得（`.pef`）、哈苏（`.3fr`）、飞思（`.iiq`）等
- **HDR 解码、SDR 呈现** — HDR / 高位深文件解码为浮点并色调映射到 SDR（8 位）目标；`Ctrl + ↑` / `Ctrl + ↓` 以 0.5 EV 调节曝光。带嵌入 SDR 主图的 HDR 图片（Ultra HDR、AVIF、HEIF/HEIC、JXL）可在 **设置 > 显示 > HDR gain-map on SDR display** 中选择使用嵌入主图还是色调映射结果。**本移植版不提供原生 HDR 交换链输出。**
  - Ultra HDR JPEG 及带 HDR 信息的 JPEG
  - Radiance HDR（`.hdr`）、OpenEXR（`.exr`）、对数编码 TIFF、JPEG XL、AVIF / AVIFS、HEIF / HEIC / HIF
- **超大图分片渲染** — 支持 1 亿像素以上的超高分辨率图片（含超大 JPEG）；仅上传可见分片，LRU 分片缓存限制显存占用。
- **图片打印（Windows）** — 调用系统原生打印向导，支持高质量 JPEG（95% 质量）与自动 Alpha 扁平化；可打印全图或当前缩放后的 **可见区域**。
- **主题** — **深色**、**浅色**、**跟随系统** 三种主题。
- **系统托盘** — 可选关闭窗口时最小化到托盘；左键恢复窗口，右键菜单（显示主窗口 / 设置 / 退出）；单实例运行，新实例打开图片时恢复并加载。
- **复制/剪切到目录** — 右键菜单或 `Ctrl + Shift + C` / `Ctrl + Shift + X` 将当前图片复制/移动到任意目录；目录对话框记住历史路径，剪切成功后从列表移除。
- **Windows 系统集成** — 在 **设置 > 系统** 中注册为 Windows「打开方式」推荐查看器（无需管理员权限）；「关联格式」对话框选择文件类型，「移除关联」清理全部注册表项。
- **动画图片** — 自动播放 GIF、APNG、动画 WebP，帧间隔精确。
- **流畅导航** — 方向键 / `PageUp` / `PageDown`、鼠标滚轮缩放、1:1 模式拖拽平移、`F5` 刷新列表且不重置缩放/旋转状态、主窗口 `Ctrl + O` 直接选择图片文件夹。
- **自定义快捷键** — 在 **设置 > 快捷键** 中重新绑定翻页、缩放、旋转、幻灯片、打印、选择目录（`Ctrl + O`）、目录树开关（`Ctrl + T`）等操作；校验冲突并保存到 `siv_hotkeys.yaml`。默认键位见 [操作说明](#操作说明)。
- **两种缩放模式** — *适应窗口*（默认）与 *原始尺寸（1:1）*；按 `Z` 切换。
- **EXIF & XMP 元数据** — 右键查看平铺显示的 EXIF 信息或 XMP 属性；点击数值可复制。
- **像素检查器** — 悬停实时显示像素坐标与 RGBA 颜色；`Shift + 点击` 选取区域查看像素网格（在 **设置 > 显示** 中开关）。
- **模态对话框** — 设置、元数据、跳转、复制/剪切、壁纸、文件关联与确认框均为带暗化背景的真模态。
- **无干扰模式** — 在设置中隐藏全部 OSD 文字。
- **记忆播放历史** — 可选记住上次查看的图片并在下次启动时恢复。
- **自动播放幻灯片** — 间隔 0.5 秒 – 1 小时，支持循环 / 到末尾停止、随机顺序，以及 50–2000 ms 转场动画。
- **背景音乐** — 支持 MP3、FLAC、OGG、WAV、AAC、M4A、**APE**；Windows 音频设备自动重连；车载逻辑「上一曲」（播放超过 3 秒重播本曲，否则切到上一曲）；可选输出设备。
- **CUE 与精确导航** — 支持 `.cue`（WAV+CUE、FLAC+CUE 等），按 `INDEX 01` 时间戳跳转，大型单文件专辑亦可；也接受 `.m3u` 播放列表作为音乐源。
- **元数据提取** — 自动从内置标签与外部 CUE 提取 Title / Artist / Track。
- **音乐 HUD（OSD）** — 极简悬浮层，优先显示 CUE / 标签的曲目信息（序号 + 标题），闲置 5 秒自动隐藏，鼠标移动或音频交互即刻唤醒。
- **五键控制栏** — 音乐标签页内置 ⏮ ⏪ ▶/⏸ ⏩ ⏭，支持物理文件与逻辑 CUE 曲目；音量滑块持久化。
- **递归扫描** — 可选包含所有子文件夹中的图片。
- **目录树导航** — 在嵌入式侧栏或独立窗口中浏览文件夹，支持位置（桌面、文档、磁盘、网络位置）、排序与键盘导航（预览相关限制见 [已知缺口](#本移植版的已知缺口)）。
- **双击打开时保留图库目录** — 图库设置项：从资源管理器双击打开的图片在本次会话内浏览其所在目录而不覆盖已保存的图库目录；用 **选择** 或目录树选择的目录仍会保存。
- **相机 RAW+JPEG 成对处理** — 同时显示、隐藏 RAW，或 隐藏 JPG/JPEG。
- **PSD/PSB+JPEG 成对处理** — 同时显示、隐藏 PSD/PSB，或隐藏 JPG/JPEG。
- **RAW 去马赛克模式（CPU / GPU）** — 在 **设置 > 显示** 中开启「高质量 RAW 预览」并选择 CPU 或 GPU。GPU 模式用计算着色器加速标准 Bayer RAW；富士 X-Trans、Super CCD、非方形像素（如尼康 D1X）、超大图或处理失败时自动回退 CPU，OSD 显示实际路径。
- **设置桌面壁纸** — 右键设置，支持填充、适应、拉伸、平铺、居中及逐显示器（`IDesktopWallpaper`）。
- **氛围感转场** — 双纹理转场：**Cross-Fade**、**Zoom & Fade**、**Slide**、**Push**、**Page Flip**、**Ripple (Water)**、**Curtain**、**Random**，时长 50–2000 ms。
- **CJK 文字与文件名** — 界面语言包及中日韩路径使用系统 CJK 字体显示。
- **持久化设置** — 偏好保存到可执行文件旁的 `siv_settings.yaml`，下次启动恢复（由防抖后台线程写入）。
- **会话恢复** — 记住上次图片目录、上次查看的图片和音乐路径。
- **全屏模式** — `F11` 或 `F` 切换；程序始终以窗口模式启动。
- **设置面板** — 十个标签页的模态面板（图库、显示、幻灯片、背景音乐、字体与外观、快捷键、右键菜单、语言、系统、关于），支持 12–32 px 界面字号与自定义字体族。
- **预加载开关** — 可禁用相邻图片预加载以节省资源。
- **快速跳转** — 按 `G` 打开「跳转到图片…」对话框，按序号跳转。
- **智能格式检测** — 扩展名与内容不符时（如 JPEG 被命名为 `.png`）自动识别真实格式。
- **文件删除** — `Delete` 移入回收站，`Shift + Delete` 永久删除（与原版一致，不弹确认框）。
- **右键菜单** — 复制路径、复制文件、查看 EXIF/XMP、设置壁纸、旋转、打印、打印可见区域、复制/剪切到目录。
- **自定义右键菜单** — 在 **设置 > 右键菜单** 中调整顺序、插入分隔线、显示/隐藏条目，并添加自定义操作（可执行文件或完整命令行，`%1` = 当前图片路径）；保存到 `siv_context_menu.yaml`。
- **多语言（i18n）** — 英语、简体中文、繁体中文（台湾 / 香港），跟随系统语言并可在 **设置 > 语言** 中手动切换。
- **崩溃诊断** — Windows SEH 处理与 panic hook 在可执行文件旁写入 `crash_report.txt`，复制报告到剪贴板并弹出系统模态错误框；`SIV_LOG_FILE=1` 启用文件日志（`RUST_LOG` 控制 env_logger）。

---

## 本移植版的已知缺口

- **目录树图片列表与缩略图**：树旁的图片列表窗格已实现（嵌入侧栏堆叠、独立窗口左右分栏，名称/大小/修改时间可排序，点击即在查看器打开当前图并高亮），缩略图由工作线程解码并按 LRU 缓存（64×64 pt 适配）。栅格格式（PNG、JPEG、GIF 首帧、BMP、WebP 首帧、TGA、ICO、PNM、QOI）显示真实缩略图；TIFF / AVIF / HEIF / JXL / EXR / HDR / PSD / RAW 暂显示格式徽标占位（上游的 GPU 条带预览未移植）。列表不套用成对 RAW/PSD 与递归扫描规则，非栅格格式缩略图与列表自动刷新为后续项。
- **快捷键录制**：界面可录制键盘组合键。已在 `siv_hotkeys.yaml` 中配置的鼠标滚轮 / 修饰键+鼠标按键组合会被执行，但暂不支持在界面中录制它们。
- **音乐播放快捷键**：`Ctrl + Alt + P`（播放/暂停）、`Ctrl + Alt + ←`（上一曲）、`Ctrl + Alt + →`（下一曲）是固定的外壳快捷键，叠加在快捷键配置之上，不在可重绑定的快捷键列表中。
- **字体**：NSH 0.11 没有系统字体枚举 API，字体族从已知字体中选择或手动输入已安装的字体名；界面字号缩放的是文字（边框随标签增长）。
- **HDR 显示输出**：没有原生 HDR 交换链 /「要求原生 HDR 表面」选项，全部输出为 SDR。
- **GPU 覆盖范围**：已移植 RAW 去马赛克、PSD 图层混合、ISO/Ultra HDR gain map 合成（`SubmitJob` 计算任务）、HDR 分片上传、分片/HDR 图像的过渡快照、自适应上传预算档位与磁盘管线缓存钩子（DX12 设备无 `PIPELINE_CACHE` 特性时为空操作）。仍用 CPU / SDR 回退的少数路径：Apple HEIC、AVIF、JXL 延迟 gain map、Ultra HDR 多阶段、带方向/分片 gain map 合成、RAW GPU 引导预览；`siv-render` 的 HDR 分片与 PSD GPU 混合已完成但 `siv-viewer` 生产路径尚未接入（当前 HDR 分片图走 SDR 预览，PSD 走 CPU 合成）。详见 [docs/CONTRACT-render.md](docs/CONTRACT-render.md) 的「Remaining work」。
- **平台**：仅 Windows 10（1809）/ 11 x64，需要支持 DX12 的 GPU（无软件画布回退）；不支持 Windows 7、macOS、Linux。
- **打包**：`scripts/release-windows.ps1` 需要额外放置 `vcomp140.dll` 和 GPL 许可证文本（普通 `nsh package` 输出不含这些）；其它发布注意事项（托盘溢出、可执行文件名/显示名、构建缓存）见 [docs/PACKAGING.md](docs/PACKAGING.md)。

---

## 操作说明

### 键盘快捷键

| 按键 / 操作 | 功能 |
|---|---|
| `Tab` | 切换显示/隐藏屏幕 OSD 信息 |
| `→` / `↓` / `PageDown` | 下一张图片 |
| `←` / `↑` / `PageUp` | 上一张图片 |
| `Home` | 第一张图片 |
| `End` | 最后一张图片 |
| `+` / `=` / `-` | 放大 / 缩小 |
| `*`（或小键盘 `*`）/ `Ctrl + 0` | 重置缩放和平移 |
| `Ctrl + 鼠标滚轮` | 缩放 |
| `鼠标滚轮` | 下一张 / 上一张图片 |
| `空格键` | 暂停 / 继续自动播放 |
| `Z` | 切换适应窗口 ↔ 原始尺寸 |
| `G` | 打开「跳转到图片…」对话框（按序号跳转） |
| `F` / `F11` | 切换全屏 |
| `F1` | 打开设置面板 |
| `F5` | 刷新当前目录下的图片文件列表 |
| `Esc` | 退出全屏 / 关闭弹窗 / 取消选区 / 取消快捷键录制 |
| `Shift + 鼠标左键` | 开始/完成选取像素区域 |
| `鼠标左键（非面板区）` | 关闭设置面板 |
| `鼠标右键` | 打开上下文菜单（复制路径 / 复制文件 / 查看 EXIF / 查看 XMP / 设置墙纸 / 旋转 / 打印 / 打印可见区域 / 复制或剪切到目录） |
| `Delete` | 将当前图片放入回收站 |
| `Shift + Delete` | 永久删除当前图片（不经回收站） |
| `Ctrl + P` | **打印**当前全图 |
| `Ctrl + Shift + C` | **复制**当前图片到指定目录 |
| `Ctrl + Shift + X` | **剪切**（移动）当前图片到指定目录 |
| `Ctrl + Shift + T` | 将当前可见窗口**最小化**到托盘 |
| `Ctrl + O` | **选择图片文件夹**（打开目录选择对话框） |
| `Ctrl + T` | 切换嵌入式目录树侧栏 |
| `Ctrl + →` / `Ctrl + ←` | 顺时针 / 逆时针旋转 90° |
| `Ctrl + ↑` / `Ctrl + ↓` | HDR 曝光度每次 **+0.5 / −0.5 EV** |
| `Alt + 滚轮 下 / 上` | 顺时针 / 逆时针旋转 90° |
| `Ctrl + Q` | 退出（所有平台：根视图捕获全部按键） |
| `Alt + F4` | 关闭窗口（Windows 标准关闭；启用托盘时最小化到托盘） |

#### 背景音乐（固定快捷键）

| 按键 | 功能 |
|---|---|
| `Ctrl + Alt + P` | 播放 / 暂停 |
| `Ctrl + Alt + ←` | 上一曲 |
| `Ctrl + Alt + →` | 下一曲 |

#### 目录树（树获得焦点时）

| 按键 | 功能 |
|---|---|
| `←` | 移动到父目录节点（顶级节点时不动） |
| `→` | 展开并进入第一个子目录（必要时先扫描子目录） |
| `↑` | 同一层上一个兄弟节点；若无则移到父节点 |
| `↓` | 同一层下一个兄弟节点；若无则移到父节点的下一个兄弟 |
| `F5` | 刷新当前节点的子目录列表（不改变当前选中节点） |

点击树中的文件夹可将焦点交给目录树；点击主画面可将方向键与 `F5` 交还主窗口。对话框或设置面板中 `Esc` 关闭/取消；快捷键标签页等待录制时，下一次按键会被录制。

*上表默认快捷键（固定音乐快捷键除外）可在 **设置 > 快捷键** 中重新绑定。*

### 使用流程

1. 启动程序，按 `Ctrl + O` 直接选择图片目录，或按 `F1` 打开设置面板后在 **图库** 标签页点击 **选择**。
2. 上次使用的目录会自动恢复；扫描完成后即可浏览。
3. 使用方向键或鼠标滚轮翻页。
4. 如需背景音乐：在 **背景音乐** 标签页启用「播放音乐」，选择文件 / 目录 / CUE / `.m3u`。

---

## 设置面板（`F1`）

| 设置项 | 说明 |
|---|---|
| **图库（Library）** | 选择图片文件夹（**选择** 或主窗口 `Ctrl + O`）、刷新扫描、递归扫描、预加载开关、RAW+JPEG 与 PSD/PSB+JPEG 成对处理（同时显示 / 跳过主文件 / 跳过 JPEG）、双击打开图片时保持已保存的图库目录、恢复上次查看位置 |
| **显示（Display）** | 全屏开关、缩放模式、OSD 显示、像素检查器开关、**高质量 RAW 预览** 与 **去马赛克模式（CPU / GPU）**、PSD 全隐藏图层策略、图片转场（样式 + 时长）、HDR 曝光 / gain-map SDR 显示选项（并提示无原生 HDR 输出） |
| **幻灯片（Slideshow）** | 自动轮播、间隔时间、到末尾循环、随机顺序 |
| **背景音乐（Background Music）** | 启用音乐、选择文件 / 目录 / CUE / `.m3u`、传输控制（⏮ ⏪ ▶/⏸ ⏩ ⏭）、输出设备列表、音乐 HUD 开关、音量 |
| **字体与外观（Font & Appearance）** | 界面字号（12–32 px）、界面字体族、UI **主题**（深色 / 浅色 / 跟随系统） |
| **快捷键（Hotkeys）** | 重新绑定查看器快捷键；冲突校验、单项重置、应用 / 恢复默认（保存到 `siv_hotkeys.yaml`） |
| **右键菜单（Context Menu）** | 调整内置项顺序、插入分隔线、启用/禁用作条目（保存到 `siv_context_menu.yaml`）、添加自定义命令（`%1` = 当前图片路径） |
| **语言（Language）** | 在英语、简体中文、繁体中文（台湾 / 香港）之间切换 |
| **系统（System）** | 关闭时最小化到托盘；*（Windows）* 注册/取消注册 Windows「打开方式」文件关联及 **关联格式** 对话框 |
| **关于（About）** | 版本、上游署名、GPL-3.0-only 声明、上游与许可证链接 |

---

## 平台支持

| 平台 | 状态 |
|---|---|
| Windows 10（1809 / build 17763）及以上 x64、Windows 11 x64 | ✅ 支持（NSH 0.11，DX12 GPU） |
| Windows 7 x64 | ❌ 不支持（Win7 兼容 redist 与旧 GLES 补丁已移除） |
| macOS、Linux | ❌ 本移植版不支持（原版 SimpleImageViewer 支持） |

### HDR

HDR 文件可正常打开并显示，但采用 **SDR 色调映射**；本移植版未实现原生 HDR 输出。
`Ctrl + ↑` / `Ctrl + ↓` 以 0.5 EV 步进调节曝光。带嵌入 SDR 主图的 HDR 图片（Ultra HDR、AVIF、
HEIF/HEIC、JXL）可在 **设置 > 显示 > HDR gain-map on SDR display** 中选择嵌入主图或色调映射。
RAW 解码进入浮点 HDR 管线；开启 **高质量 RAW 预览** 可进行完整去马赛克（CPU 或 GPU）。

---

## 设置与配置文件

首次运行后，`siv_settings.yaml` 会自动生成在可执行文件旁边（由防抖后台线程写入）：

```yaml
recursive: false
last_image_dir: "D:\\Photos"
auto_switch: true
auto_switch_interval: 5.0
loop_playback: true
scale_mode: fit_to_window
play_music: true
music_path: "D:\\Music"
volume: 0.8
music_paused: false
show_music_osd: true
last_music_track: "D:\\Music\\Album\\CD1.flac"
font_family: "Microsoft YaHei"
font_size: 16.0
preload: true
language: "zh-CN"
theme: "system"
minimize_to_tray_on_close: false
last_copy_cut_dir: "D:\\Photos"
```

删除该文件可将所有设置重置为默认值。同一目录（可执行文件旁）还保存
`siv_hotkeys.yaml`（快捷键配置）、`siv_context_menu.yaml`（右键菜单配置）、
`crash_report.txt`（仅崩溃后写入）以及可选日志文件（`SIV_LOG_FILE=1`）。

---

## 构建与运行

### 前置条件（Windows x64）

| 依赖 | 说明 |
|---|---|
| Windows 10（1809）及以上 / 11 x64 | NSH 0.11 最低要求；已在 Windows 11 x64 测试 |
| Rust ≥ 1.97（edition 2024 工作区） | `rustup target add x86_64-pc-windows-msvc` |
| Visual Studio 2022「使用 C++ 的桌面开发」（MSVC v143 x64 + Windows SDK） | 供 Rust MSVC 链接与 vcpkg 使用；请使用 VS 2022，VS 2026 预览版可能缺少 x64 工具 |
| NSH CLI 0.11.0 | `nsh --version` → `nsh 0.11.0`，需在 `PATH` 中 |
| vcpkg 源码检出与 `vcpkg.exe` | 签出到 `vcpkg.json` 中的基线（`9818f30`）；用环境变量 `VCPKG_ROOT` 指向检出目录，最新 Visual Studio 缺少 x64 工具链时再设置 `VCPKG_VISUAL_STUDIO_PATH` |
| Monkey's Audio SDK 13.27 | 解压 `https://monkeysaudio.com/files/MAC_1327_SDK.zip` 到 `3rdparty/monkey-sdk`（被 git 忽略；APE 播放需要） |
| CMake、Ninja、NASM | 仅在缓存未命中、需从源码构建 vcpkg 端口时需要 |
| Inno Setup 6 / `signtool.exe` | 可选，仅用于 [docs/PACKAGING.md](docs/PACKAGING.md) 的安装包与签名步骤 |

根 `Cargo.toml` 的 `[patch.crates-io]` 启用了 `patched-crates/vcpkg`（为 `libraries/*-sys` 的
构建脚本提供静态链接元数据）。

### 快速开始

```sh
# 在仓库根目录执行（bash；PowerShell 请用对应语法设置环境变量）

# 1. 本地解码库（vcpkg 清单模式，x64-windows-static，输出被 git 忽略）
# 在 bash 中：
export VCPKG_ROOT="$HOME/vcpkg"        # 改成你的 vcpkg 检出目录
export VCPKG_VISUAL_STUDIO_PATH='C:\Program Files\Microsoft Visual Studio\2022\Community'   # 仅当默认 VS 缺少 x64 工具时
"$VCPKG_ROOT/vcpkg.exe" install --triplet x64-windows-static

# 2. Monkey's Audio SDK（APE 解码的构建期源码）
mkdir -p 3rdparty && unzip MAC_1327_SDK.zip -d 3rdparty/monkey-sdk

# 3. 检查、测试与运行
nsh check                               # 工作区检查（app + crates）
cargo test -p siv-render -p siv-ui -p siv-viewer -p siv-tree -p siv-extras -p siv-core --lib
cargo test -p siv-core --tests          # 集成测试（格式语料、原生依赖）
nsh run                                 # 运行应用（Win32 后端，DX12 画布）

# 4. 发布包与安装包（见 docs/PACKAGING.md）
nsh package --target windows            # 输出：.nsh/out/
powershell -ExecutionPolicy Bypass -File scripts\release-windows.ps1
```

新 worktree 的首次 cargo 构建需要编译本地库，耗时较长；vcpkg 会从共享二进制缓存把端口安装到
`<worktree>/vcpkg_installed/`。`.cargo/config.toml` 保持 MSVC CRT 静态链接（`+crt-static`，与
vcpkg 的 `/MT` 库匹配），并把 `TMP`/`TEMP` 指向 `build/msvc-tmp`。

**CI**：本仓库不包含 GitHub Actions 工作流（上游 egui 工作流已在移植中删除）。验证方式为上述本地命令、
`scripts/check-encoding.sh` 编码检查与发布脚本；见 [AGENTS.md](AGENTS.md)。

---

## 架构概要

工作区拆分使得只有 app crate 接触 NSH 界面 API，只有 `siv-render` 接触 wgpu，其余部分都是无界面、可单元测试的：

| Crate | 职责 |
|---|---|
| `app/`（`nsh-app-nsh-image-viewer`） | NSH Rust 模式应用：根组件 `App`、窗口/托盘/单实例、布局、输入与快捷键、OSD、状态栏、十标签设置面板、模态对话框、右键菜单、i18n、后台音乐服务、设置持久化 |
| `crates/siv-core/`（lib 名 `simple_image_viewer`） | 与 egui/wgpu 无关的原版核心：加载线程池、各格式解码器、WIC、HDR/PSB/RAW 管线、扫描器、设置、音频引擎、快捷键/右键菜单模型、打印核心、目录树位置、崩溃 SEH |
| `crates/siv-viewer/` | 无界面查看器控制器 `ViewerCore`：文件列表、导航、加载结果 gating、图片安装、预加载/缓存预算、视图变换、分片、HDR 状态、动画、幻灯片、转场状态机；通过 `RenderSink` 发出 `RenderCmd` |
| `crates/siv-render/` | `CanvasBridge` + `CanvasRenderer: GpuRenderer`：按行带上传、分片绘制、SDR/HDR 平面、转场、计算任务（RAW 去马赛克、PSD/PSB 图层混合、gain-map 合成），运行在 NSH 渲染线程 |
| `crates/siv-tree/` | 无界面目录树模型：节点存储、位置/磁盘/网络命名空间、排序、过滤、键盘导航、工作线程通道 |
| `crates/siv-extras/` | 无界面平台服务：EXIF/XMP 元数据、像素源、文件操作（回收站/删除/复制/移动）、壁纸、打印封装、Windows 文件关联 |
| `crates/siv-ui/` | 基于 `nsh-base` 的查看器控件与设计令牌（按钮、列表、菜单、标签页、对话框、OSD、滑块、主题） |
| `libraries/*-sys` | 通过 vcpkg 绑定 libtiff、libjpeg-turbo、libraw、openexr-core、libavif、libheif、libjxl 与 Monkey's Audio SDK 的 `-sys` crate |

引擎/界面线程保持轻量：解码、扫描、YAML 写入、缩略图工作和 GPU 上传都在工作线程或渲染线程完成，结果通过
通道和 `RenderCmd` 以「唤醒 → pump → 信号」模式回到界面。详细契约与数据流见
[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)；设计系统规则见 [docs/DESIGN.md](docs/DESIGN.md)。

---

## 仓库结构

| 路径 | 内容 |
|---|---|
| `app/` | NSH Rust 应用 crate（`src/`；根组件 `App`） |
| `crates/` | `siv-core`、`siv-viewer`、`siv-render`、`siv-tree`、`siv-extras`、`siv-ui` |
| `libraries/` | 对应 vcpkg 端口的原生 `-sys` crate |
| `vcpkg.json`、`vcpkg-configuration.json`、`vcpkg-overlays/`、`triplets/` | vcpkg 清单、overlay 端口与 triplet（清单与原版共享；Linux 条目本移植版不使用） |
| `patched-crates/` | `vcpkg`（静态链接元数据补丁，已启用）与 `alsa-sys`（Linux 上游补丁，Windows 未使用） |
| `locales/` | `en`、`zh-CN`、`zh-TW`、`zh-HK` 界面翻译（rust-i18n） |
| `assets/` | 应用图标/截图与 ICC 配置文件；`docs/screenshots/` 为 NSH 图库截图 |
| `docs/` | `ARCHITECTURE.md`、`UPSTREAM.md`、`DESIGN.md`、`PACKAGING.md`、`CONTRACT-render.md`、截图 |
| `scripts/` | `release-windows.ps1` + `ci/copy-vcomp140.ps1`（发布）、原版测试样本生成脚本（`gen_psd_*.py`、`generate_*.py`、`verify_gain_map_samples.py`）、`check-encoding.sh` |
| `tools/` | 原版图标生成辅助脚本（构建不需要） |
| `nsh.json` | NSH 应用清单（id、版本、入口 `App`、图标、主题、窗口默认值） |
| `Cargo.toml`、`Cargo.lock` | 工作区（`app`、`crates/*`）与依赖锁定 |
| `AGENTS.md`、`CHANGELOG.md`、`LICENSE`、`README.md`、`README_CN.md` | 贡献指南、变更记录、许可证与文档 |

---

## 上游同步

本仓库保留上游历史：分支 `main` 是上游镜像（`upstream/main` =
https://github.com/z16166/SimpleImageViewer），`nsh` 是 NSH 移植集成分支，`nsh-*` 功能分支位于
`.worktrees/`。合并上游改动的方法（迁移到 `crates/siv-core/src/` 的文件、vcpkg 基线升级、
`git log --follow`）见 [docs/UPSTREAM.md](docs/UPSTREAM.md)。

---

## 许可证

GNU General Public License, version 3 only（GPL-3.0-only）— 详见 [LICENSE](LICENSE)。
nsh-image-viewer 是 SimpleImageViewer © 2024–2026 Simple Image Viewer Contributors
（https://github.com/z16166/SimpleImageViewer）的移植版，以相同许可证发布。
