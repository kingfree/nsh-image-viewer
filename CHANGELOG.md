# 变更记录

## [4.2.0] - 2026-12-25

### 新增
- **共享目录缓存**（`siv-core/src/dir_cache.rs`）：查看器扫描器、文件浏览器列表、目录树对同一目录只枚举一次并共享结果（Windows `FindFirstFileExW(FindExInfoBasic, FIND_FIRST_EX_LARGE_FETCH)`，元数据直接来自 `WIN32_FIND_DATAW`，无逐文件 stat；10 秒 TTL、单飞并发、刷新/文件监听自动失效）。实测 `Z:\角色库` 根 2390 项一次枚举约 283 ms。
- **NAS 递归扫描优化**：远端目录递归改为顺序 BFS + 共享目录缓存，避免 jwalk 高并发目录请求风暴。
- **大目录缩略图裁剪**：滚动时丢弃不再可见行的排队缩略图任务，worker 解码前也会跳过已不需要的任务，避免大 NAS 目录滚动时逐行下载/解码。
- **滚轮/上下翻图顺序与文件浏览器一致**：查看器图库列表、扫描批次与文件浏览器默认都使用 Explorer 风格自然排序（`siv-core/src/natural_sort.rs`；数字按数值比较 `img2` < `img10`、忽略 ASCII 大小写）。打开文件管理树后，在图片列表中手动切换排序列/方向或隐藏过滤时，查看器会按列表当前显示顺序重排（`ViewerCommand::ReorderFiles`，保留当前图片、缩放视图与缓存，不重新加载），浏览器行点击映射同步更新。
- 中文文档整理：文档只保留中文（README、docs、CHANGELOG、RELEASE_NOTES、AGENTS）；LICENSE 与 THIRD-PARTY-NOTICES 作为法律文本保留英文。

### 修复/改进
- 修复扫描完成重排列表时在途加载结果可能被 worker 丢弃的问题（改用取消标志 identity 识别重映射后的注册）。
- 远端 JPEG 改为整个文件缓冲读入内存后解码（绕开 Windows 网络 mmap 极慢页错误；29.7 MB JPEG 从 >15 s 降到约 0.5 s 读+解码）。
- EXIF 模糊预览按 EXIF 方向旋转；远端 JPEG 先读 512 KiB 头发送预览；修复绿色版 EXIF 缩略图偏移 bug。

## [4.1.0] - 2026-12-25

### 新增
- **NAS/远端加载优化**：远端路径识别（UNC、`\\?\UNC\`、映射网络盘）；远端 JPEG 缓冲解码；非 JPEG 远端文件 4 MiB 顺序预热 + mmap；预取窗口 ±1 且跳过 >32 MiB 文件；引擎线程不做远端 stat；EXIF 缩略图模糊预览（方向正确）；512 KiB 头优先的远端缩略图；TurboJPEG DCT 缩放缩略图；本机缩略图磁盘缓存 `%LOCALAPPDATA%\nsh-image-viewer\thumb-cache`。
- **GPU 管线惰性编译**：冷启动只编译当前交换链格式的 SDR 管线，HDR/过渡/快照/RAW/PSD/gain-map 计算管线首次使用才编译；首帧 GPU 准备从 ~0.9–1.5 s 降到 ~0.2 s。
- 大画布（>4 MP 物理像素）使用 32/64 MiB/帧上传预算。
- Windows 快速目录扫描（FindFirstFileExW + LARGE_FETCH）与 50 ms 批次刷新。
- 扫描结束重排列表时保留在途加载（按路径重映射 + 结果翻译），不再取消重读。
- 安装包快捷方式按系统语言本地化：图片查看器 / 圖片查看器 / 圖片檢視器 / Image Viewer，并清理旧 `nsh-image-viewer.lnk`。

### 修复
- 冷启动加载图片时不再先显示空白窗口：窗口先停屏幕外，首帧（完整图/预览）绘制后再居中激活。
- 右键菜单不再因滚轮/鼠标快捷键或 NSH 不识别的按键写法（`*`、`+`、`?`）崩溃；未加载图片时图像相关菜单项自动置灰。
- 移除底部状态栏与右下角快捷键指南；将跳转/设置/缩放/复位/适应切换/全屏放入右键菜单。
- 设置项一行排满（固定 220 pt 右侧控件列），说明文字另起一行。

## [4.0.0] - 2026-12-25

- 首个公开版本：上游 SimpleImageViewer v3.1.7 的 NSH 0.11 Rust 模式移植（GPL-3.0-only），保留全部上游格式/功能，新增 VeloFiles 风格文件浏览器与外观设置、拖拽加载、新渐变图标、应用内更新。
