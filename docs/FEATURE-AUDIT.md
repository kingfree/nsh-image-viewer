# 功能对等性审计（NSH 移植 vs 上游 README）

- 审计分支：`nsh-audit`（基线 `nsh` @ `eb4fa2e`），工作树 `.worktrees/audit`
- 审计日期：2026-12-25
- 需求来源：`README_CN.md`（功能概要、特性列表逐条、操作说明、设置面板说明、设置文件说明、平台支持）+ `README.md` 独有条目（CJK 文件名渲染等）；上游 `src/` 作为行为参照。
- 状态图例：`✅ 完整` / `🟡 部分（写清差什么）` / `❌ 缺失` / `⛔ 有意不做`
  - “代码已接、实机未验”= 后端代码与自动化测试存在，但本次审计没有在真机上点按验证（例如不改动用户注册表/壁纸/打印队列）。
- 验证记录：`nsh check` 通过；`cargo test -p nsh-app-nsh-image-viewer` **87 passed**（审计修复前 83）；
  `siv-viewer` 79、`siv-render` 54、`siv-extras` 57、`siv-tree` 48、`siv-ui` 3 全部通过；
  `siv-core --lib` 958 passed / **10 failed**（见 §7 已知问题，均为基线已有的 core 测试失败）。
- 实机证据沿用 `docs/PACKAGING.md`（打包后 exe 冒烟）与 `docs/screenshots/`（设置 10 页、对话框、右键菜单、音乐 HUD 等）。

---

## 0. 汇总

| 分组 | ✅ 完整 | 🟡 部分 | ❌ 缺失 | ⛔ 有意不做 | 合计 |
|---|---:|---:|---:|---:|---:|
| 功能概要 | 1 | 0 | 0 | 0 | 1 |
| 特性列表（含 README.md 独有条目） | 44 | 6 | 0 | 2 | 52 |
| 键盘快捷键（主窗口表） | 31 | 0 | 0 | 0 | 31 |
| 目录树快捷键 | 5 | 0 | 0 | 0 | 5 |
| 设置面板说明（9 项 + About） | 7 | 3 | 0 | 0 | 10 |
| 设置文件说明 | 3 | 0 | 0 | 0 | 3 |
| 平台支持 | 1 | 1 | 0 | 3 | 5 |
| **合计** | **92** | **10** | **0** | **5** | **107** |

没有 `❌ 缺失` 的一级功能；10 项 🟡 及原因：

1. **HDR 与高动态渲染（原 🟡 → 后续已解决，见 §10）**：`siv-core` 的 HDR / Ultra HDR 失败测试已修复（`e494a5f`：1 个 sRGB SIMD 真 bug + 4 个过时期望 + 1 个测试竞态），现为 ✅。
2. **自定义快捷键（🟡）**：键盘重绑完整；`HotkeyConfigFile` 与运行时能识别滚轮/鼠标按键组合，但设置页的“按键捕获”只接收键盘事件，无法在 UI 里录入 `Ctrl+滚轮`、`Shift+左键` 之类的绑定（`app/src/settings_ui/hotkeys.rs` 顶部 TODO）。
3. **五键交互控制栏（🟡）**：五键齐全，但 `⏪/⏩` 是 ±10 秒快进/快退（`music.rewind/forward`），不是上游的“上一/下一 CUE 曲目”；CUE 曲目跳转靠 `⏮`（车载 3 秒规则，本次修复）与 `⏭` 完成。
4. **目录树导航（原 🟡 → 后续已实现图片列表 + 缩略图，见 §10）**：树、Places（桌面/文档/盘符/网络）、可排序列（名称/大小/修改时间）、嵌入侧栏与独立窗口、键盘导航、F5 都有；树旁**图片列表面板 + 缩略图**已在 `nsh-thumbs` 实现（栅格格式真实缩略图，TIFF/AVIF/HEIF/JXL/EXR/HDR/PSD/RAW 为徽标占位；列表不套用成对/递归规则）。
5. **设置桌面壁纸（原 🟡 → 后续已修复，见 §10）**：填满/适应/拉伸/平铺/居中/跨显示器 6 种全局模式与“每显示器”模式代码已接；`probe_monitors()` 已修（跳过 Win11 伪条目 + 自有 COM 初始化 + `EnumDisplayMonitors` 回退），本机识别 1 台 3840×2160 显示器；真实写壁纸仍未实机执行。
6. **字体选择与大小调节（🟡）**：界面缩放 12–32 px 完整；字体族只能从 6 个常见 Windows 字体 + 自由文本输入里选，不是 README 说的“系统字体库选择”（NSH 0.11 没有系统字体枚举 API，见 `app/src/settings_ui/appearance.rs` 注释）。
7. **Background Music 设置页（🟡）**：同第 3 条（五键栏 `⏪/⏩` 语义）。
8. **Font & UI 设置页（🟡）**：同第 6 条。
9. **Hotkeys 设置页（🟡）**：同第 2 条。
10. **Windows arm64（🟡）**：本轮仅构建/验证 x64-windows-static，arm64 未构建。

⛔ 有意不做（5 项）：原生 HDR 显示输出（HDR 文件按 float 解码后 SDR 色调映射）、Windows 7、macOS、Linux（本轮 Windows x64 优先）、Linux 原生 HDR（Wayland/vk-hdr-layer 段）。

---

## 1. 功能概要

| 状态 | 项目 | 证据与说明 |
|---|---|---|
| ✅ | 预加载相邻图片实现即时翻页；自动幻灯片；背景音乐；所有设置自动保存到 `siv_settings.yaml` 并恢复上次图片目录与音乐 | 预加载 `crates/siv-viewer/src/preload.rs` + `UpdateSettings`/`SetPreload`；幻灯片 `crates/siv-viewer/src/slideshow.rs`；音乐 `app/src/audio.rs` + `crates/siv-core/src/audio/**`；持久化 `app/src/persist.rs`（350 ms 去抖后台线程）+ `crates/siv-core/src/settings.rs`；恢复 `app/src/viewer.rs::finish_boot`；打包验证见 `docs/PACKAGING.md` |

---

## 2. 特性列表（README_CN 逐条 + README.md 独有条目）

| 状态 | 特性 | 证据与说明 |
|---|---|---|
| ✅ | 快速图片加载（后台预加载前后图片；Windows 竖拍旋转 JPEG 的 WIC 管道优化） | `crates/siv-viewer/src/preload.rs`（默认窗口 2，预算 `PreloadBudgets::from_system`）；`crates/siv-viewer/src/core_tests.rs` 预加载/过渡测试；WIC 路径 `crates/siv-core/src/wic/**`、`crates/siv-core/src/loader/jpeg_tiled.rs`、`orientation.rs` |
| ✅ | 图像格式·常见静态（JPEG、PNG、GIF、BMP、TIFF、TGA、WebP、ICO、PNM、QOI） | `crates/siv-core/src/formats.rs`；`crates/siv-core/Cargo.toml` 的 `image` 特性（png/gif/bmp/tga/webp/ico/pnm/hdr/qoi/jpeg）+ `libtiff`；解码路由 `loader/decode/raster.rs`、`detect.rs` |
| ✅ | 图像格式·现代与高动态（JXL .jxl、AVIF/AVIFS、OpenEXR、Radiance HDR、HEIF/HEIC/HIF） | `formats.rs`（apng/avif/avifs/heif/heic/hif/jxl/exr/hdr/psd/psb）；`siv-core/Cargo.toml` `hdr-modern-formats = [avif-native, heif-native, jpegxl]` + `openexr-core`；`loader/decode/modern.rs`、`hdr_formats.rs`、`loader/tiled_sources.rs`（磁盘分片 EXR/TIFF/JXL） |
| ✅ | 图像格式·Photoshop PSD/PSB（全部混合模式含色相/饱和度/颜色/明度、矢量蒙版、Bitmap/Indexed/Duotone/Multichannel/Lab、PSB 内存安全检查、高位深精确色调映射） | `crates/siv-core/src/psb_*.rs`（reader/tiled/blend separable+nonseparable/cmyk/vector_mask/p25 流水线/sdr_main/hdr_main）与 `loader/psd_osd.rs`；`siv-viewer` 的 `PsdInfo`/`PsdBlendPath` 与 GPU `PsdLayerBlend` 作业（`crates/siv-render/src/jobs/psd_blend.rs`）。⚠ 4 个 PackBits 畸形输入拒绝测试失败（§7），不影响正常解码但影响健壮性结论 |
| ✅ | 图像格式·相机 RAW 60+（CR2/CR3、NEF/NRW、ARW、RAF、RW2、ORF、PEF、3FR、IIQ 等，仅浏览） | `crates/siv-core/src/raw_processor.rs` + `libraries/libraw-sys`；`formats.rs` 扩展名清单；RAW 预览/显影 `loader/decode/raw/**`、`loader/raw_osd.rs`；`siv-viewer` RAW 状态机与测试 |
| 🟡 | HDR 与高动态渲染（Ultra HDR JPEG/带 HDR 信息 JPEG、Radiance HDR、EXR、高位深 TIFF、JXL、AVIF/AVIFS、HEIF/HEIC/HIF） | 解码为 float + 渲染器 SDR 色调映射完整：`crates/siv-core/src/hdr/**`（ultra_hdr、exr_tiled、tiled、decode）、`crates/siv-render/src/hdr.wgsl` + `SetToneMap`、`siv-viewer/src/hdr.rs`；OSD HDR 行 `app/src/state.rs::format_hdr_line`。**差**：`cargo test -p siv-core --lib` 中 `hdr::decode::tests::tone_map_uses_exposure_ev_scale`、`tone_map_preserves_alpha_and_maps_rgb_with_exposure`、`tone_map_sanitizes_non_finite_rgb_values`、`srgb_transfer_sdr_fallback_uses_piecewise_srgb_curve_not_reinhard`、`hdr::tiled::tests::sdr_preview_is_exposure_neutral_for_hdr_source_tiles`、`loader::decode::tests::jpeg_ultra::issue194_ultra_hdr_orientation_aligns_gain_map_with_primary` 失败；色调映射实际输出与测试期望不一致，需 core 确认 |
| ⛔ | 原生 HDR 显示输出（HDR 显示器 + 系统 HDR 开启时的原生 HDR 观感） | 用户/AGENTS 决策：HDR 文件 float 解码后统一 SDR 色调映射，不做原生 HDR 交换链；`app/src/settings_ui/viewing.rs` 显示 `settings.hdr_sdr_only` 说明；`crates/siv-render` 仅 8-bit SDR 目标 |
| ✅ | 超大图分片渲染（1 亿像素+、含超大 JPEG；仅上传视口切片、显存恒定） | `crates/siv-viewer/src/tiles.rs`+`tile_cache.rs`（siv-core）+ `loader/jpeg_tiled.rs`+`tiled_sources.rs`；`crates/siv-render/src/renderer.rs` 分片上传预算（16 MiB/帧，见 `docs/CONTRACT-render.md`）；`siv-viewer` 分片测试 |
| ✅ | 图片打印·Windows 原生打印向导（高保真 JPEG 95% + Alpha 自动扁平化） | `crates/siv-core/src/print.rs`（`ShellExecuteW "print"`）+`crates/siv-extras/src/print.rs`（`PrintPlan`、`TempJpegSystemPrint`、质量 95）+ `app/src/print_ui.rs` 非阻塞轮询。**代码已接、单元测试通过；真实打印向导实机未验** |
| ⛔ | 图片打印·macOS/Linux 导出无边距 PDF 并调用系统查看器 | 本轮 Windows x64 范围外；上游 PDF 路径随 `siv_core::print` 保留（`PrintPlan::TempPdfOpen`）但未构建/验证 |
| ✅ | 图片打印·全图 / 当前缩放后的可见区域 | 全图 `AppAction::Print`/`print_current` → `print_image(Full)`；可见区域右键 `print_visible` → `print_ui::visible_crop_rect` 计算原图坐标裁剪（含旋转/平移/缩放，5 个单元测试）+ `print_visible_region`。**可见区域仅单测，实机未验** |
| ✅ | 主题选择（深色 / 浅色 / 跟随系统，设置中实时切换） | `AppState::set_scheme` + `ThemeMode`（`app/src/state.rs`，单测）；`siv-ui` `theme::apply_scheme` + `theme.json`；`app/src/lib.rs` 的 effect 实时切换；截图 `docs/screenshots/app-dark-*.png`、`app-light-*.png` |
| ✅ | 系统托盘（可选关闭到托盘、左键恢复、右键菜单显示/设置/退出、托盘状态下双击图片/新实例自动恢复并展示，IPC/单实例） | `app/src/platform.rs`（`set_tray` 三项菜单 + `on_click` 恢复；`next_second_instance`/`next_open_files` 唤醒窗口并打开路径）；`nsh.json` `singleInstance: true`；`state.rs::on_close_requested`/`hide_to_tray`；`docs/PACKAGING.md` 已实机验证托盘与单实例打开文件 |
| ✅ | 复制/剪切图片到指定目录（右键或 Ctrl+Shift+C/X；记住上次目录；剪切后从列表移除；跨盘符移动回退） | `app/src/dialogs/copy_cut.rs` + `crates/siv-extras/src/ops.rs`（`copy_file_to_dir`/`move_file_to_dir`，rename 失败时复制+删除回退；`last_copy_cut_dir` 持久化）；剪切成功 `RemoveFile`+`FilesChanged`；测试 `ops.rs` 15+ 个、`copy_cut.rs` 5 个；截图 `app-wire-cut.png`、`app-copy-dialog.png` |
| ✅ | Windows 系统集成（一键注册“打开方式”推荐、关联格式对话框、删除关联还原绿色软件） | `crates/siv-extras/src/assoc.rs`（HKCU 注册/反注册/状态）+ `app/src/dialogs/file_assoc.rs`（清单/Apply/Remove）+`settings_ui/system.rs`；52+/700 行单测通过。**代码已接、实机未验**（审计未改注册表） |
| ✅ | 动画图片播放（GIF、APNG、WebP 动画，按帧延迟自动播放） | `crates/siv-core/src/loader/decode/animation_bootstrap.rs` + `is_maybe_animated`；`crates/siv-viewer/src/animation.rs`（`AnimationTick`、延迟毫秒）+ `app/src/viewer.rs` 定时器；`siv-render` 同 ImageId 重传；单测 `siv-viewer` 动画/截止时间 |
| ✅ | 流畅导航（方向键/PgUp/PgDn 翻页、Ctrl+滚轮缩放、1:1 拖拽平移、F5 刷新不重置缩放/旋转/动画、Ctrl+O 选文件夹） | `app/src/state.rs::on_key_event/on_wheel_event/on_pointer_down/on_mouse_move/on_pointer_up`；`ViewerCommand::Refresh` 合同与测试（保留 view transform 与缓存）；`PickDirectory`→`file_dialog().open_folder()`；轮播与缩放单测 `siv-viewer/src/core_tests.rs` |
| 🟡 | 自定义快捷键（设置 > Hotkeys 重绑翻页/缩放/旋转/幻灯片/打印/选择目录等；支持键盘、鼠标滚轮、带修饰键鼠标按键） | 键盘捕获/冲突校验/单键重置/全部重置/应用并后台保存 `siv_hotkeys.yaml`：`app/src/settings_ui/hotkeys.rs`、`state.rs::apply_hotkeys_draft/begin_hotkey_capture/capture_hotkey_event`、`keys.rs` 单测；滚轮/鼠标和弦在配置解析与运行时映射中可用（`KeyChord::from_wheel/from_mouse`、`app_chord_from_core`，`runtime_map_from_config`）。**差**：捕获流程只处理 `KeyEvent`，`hotkeys.rs` 顶部 TODO：无法在设置页录制滚轮/鼠标按键绑定 |
| ✅ | 两种缩放模式（适应窗口默认 / 原始尺寸 1:1；Z 切换） | `ViewerCommand::ToggleScaleMode/SetScaleMode`（`siv-viewer` 合同+测试）；`Z` 默认键；Display 页下拉；OSD `FIT`/`1:1` |
| ✅ | EXIF & XMP 元数据查看（右键查看，常用标签平铺化） | `crates/siv-extras/src/metadata.rs`（`read_exif_rows`/`read_xmp`，`TagRow` 分组扁平化）+ `app/src/dialogs/mod.rs`（后台线程读取、过期结果丢弃、复制、空/错误态）；截图 `app-exif.png`、`app-wire-exif.png`、`app-wire-xmp.png` |
| ✅ | 像素检查器（悬停坐标+RGBA；Shift+点击两点选区域查看像素网格） | `app/src/pixel_inspector.rs`（坐标映射/旋转/缩放/DPI/选区绘制，13 个单测）+ `crates/siv-extras/src/pixel.rs` + `app/src/dialogs/mod.rs::pixel_region_dialog` 网格；快捷键 Shift+左键；截图 `app-wire-pixel-selection.png`、`app-pixel-region.png` |
| ✅ | 模态对话框交互（元数据、转到、关联设置等真模态：暗化背景、拦截底层交互） | `crates/siv-ui/src/dialog.rs`（`base_dialog` 焦点陷阱/Esc/背板关闭 + scrim）、`settings_panel.rs`；`app/src/dialogs/mod.rs::mount_dialogs` 挂载全部对话框与 alert；`modal_open()` 屏蔽主键位 |
| ✅ | 无干扰模式 OSD（设置中/ `Tab` 隐藏全部悬浮文字） | `AppState::osd_visible` + `settings.show_osd`；Display 页开关；`Tab` 默认键；`app/src/ui.rs::osd_overlay` `style_when(!osd_visible)` |
| ✅ | 记忆播放历史（可选恢复上次关闭时查看的图片） | **本次修复**：`resume_last_image` 开启时，`apply_snapshot` 在图片切换时同步 `last_viewed_image` 并队列保存；设置中开启时以当前图片为锚点；`quit_app` 退出前兜底（上游 `on_exit`）；`finish_boot` 以 `open_file(last_viewed_image, "resume")` 精确恢复该图。见 `viewer.rs::remember_viewed_image` 及单测 |
| ✅ | 自动播放幻灯片（间隔 0.5 秒–1 小时；循环/到末尾停止与随机顺序） | `crates/siv-viewer/src/slideshow.rs`（`MIN_INTERVAL_SECS=0.5`、`MAX_INTERVAL_SECS=3600`、`auto_switch_step`、随机洗牌测试）；`SetSlideshow` 命令；Slideshow 页滑块/循环/随机；`Space` 切换；`ViewerCommand::SlideshowTick` 由 `viewer.rs` 定时器驱动 |
| ✅ | 背景音乐播放（MP3/FLAC/OGG/WAV/AAC/M4A/APE；CUE；Windows 音频设备抢占自动恢复；“上一曲”车载逻辑：>3 s 重播本曲，≤3 s/曲首跳上一首） | `crates/siv-core/src/constants.rs`（`MUSIC_SUPPORTED_EXTENSIONS` 含 ape/m3u，`MUSIC_HUD_IDLE_SECONDS=5`，`AUDIO_RECOVERY_COOLDOWN=2s`）；解码 `audio/sources/symphonia.rs` + `ape.rs`（Monkey's Audio SDK）；CUE `audio/cue.rs` + `loop_state.rs::handle_prev_track`（3 s 规则）；WASAPI 设备丢失轮询恢复 `audio_helper.cpp` + `audio/wasapi.rs` + `run_loop.rs` 孤儿后端恢复（2 s 冷却）；应用层 `app/src/audio.rs::audio_prev_smart`；**本次修复**：五键栏/HUD 的 `⏮` 使用新的 `AudioCommand::PrevSmart` 走车载规则（原先直接 `PrevFile` 跳过 3 s 规则）。实机播放/设备抢占未复测 |
| ✅ | 增强型音乐 OSD（优先显示 CUE/标签元数据：索引+标题而非文件名） | `app/src/audio.rs::hud_title`（metadata 优先）、`audio_tick` 从核心槽位取 `get_metadata()/get_current_cue_track()`；`app/src/hud.rs` 绑定 `siv_ui::osd::hud`；截图 `app-audio-hud.png`、`app-audio-cue.png` |
| ✅ | 智能自动消隐（HUD 闲置 5 秒淡出；鼠标移动或音频交互立即唤醒） | `app/src/audio.rs::HudAutoHide`（世代号防陈旧定时器，单测 `hud_auto_hide_tracks_activity_and_ignores_stale_timers`）；`state.rs::on_mouse_move` 调 `audio_activity()`；`send_audio` 每次交互刷新；`show_music_osd` 开关；截图 `app-audio-autohide.png` |
| 🟡 | 五键交互控制栏（⏮ ⏪ ▶/⏸ ⏩ ⏭；在物理文件与逻辑 CUE 曲目之间快速跳转） | `app/src/settings_ui/music.rs` 五键齐全：`|◀`=⏮（PrevSmart，本次修复，CUE 时走 `prev_track`）、`◀◀`=快退 10 s、`▶/❚❚`、`▶▶`=快进 10 s、`▶|`=⏭（`audio_next_smart`：CUE 下一曲/下一文件）。**差**：`⏪/⏩` 是 ±10 s seek（上游为上一/下一 CUE 曲目，且无 CUE 时禁用），没有专门的“下一 CUE 曲目”按钮；CUE 内可用 `⏭` 跳下一曲、`⏮`（≤3 s 或曲首）跳上一曲，但 3 s 后 `⏮` 重播本曲 |
| ✅ | 实时音量调节（滑块，跨会话持久化） | `settings_ui/music.rs` 音量滑块 0–100%；`audio.rs::audio_set_volume` 写 `Settings::volume` 入 `update_settings`（后台保存）并下发播放器；`audio_boot`/`audio_scan_finished` 恢复音量；单测覆盖 clamp |
| ✅ | 递归目录扫描（可选扫描子文件夹） | Library 页开关 `request_recursive`（开启前确认弹窗，上游 `win.confirm_recursive_*`）；`open_folder` 传 `ViewerCommand::OpenFolder { recursive }`；`siv-core/src/scanner.rs` 递归遍历+跳过规则测试。注：切换开关只影响之后的打开（上游关闭时会重载当前目录） |
| 🟡 | 目录树导航（嵌入侧栏或独立窗口；**列表带缩略图预览与可排序列**；快速跳转桌面、文档、盘符与网络位置） | 已实现：`crates/siv-tree`（Places 加载、惰性扫描、排序 Name/Size/Modified、可见性、键盘导航、47 个测试）+ `app/src/tree_ui.rs`（嵌入侧栏可拖宽、独立窗口、可点击排序表头、行图标/加载/错误二行）+`siv-core/src/directory_tree_places`；Ctrl+T 切换并持久化。**差**：**缩略图预览与图片列表面板缺失**（`tree_ui.rs` 文件头明确 TODO；上游 `directory_tree_strip_cache.rs`、`strip_previews/*`、`siv-core` 的 `generate_directory_tree_thumb_decode_from_path` 未接到 UI；`directory_tree_show_list_previews/list_preview_size` 设置无 UI 入口） |
| ✅ | 双击查看图片时不改变图库目录（本次浏览用图片所在目录，不覆盖已保存图库目录；选择按钮/目录树选的目录仍记住） | `app/src/viewer.rs::open_file` 读 `settings.keep_gallery_dir_on_double_click`：开启时只设 `folder` 不写 `last_image_dir`；`open_folder`（选择按钮/目录树）始终写 `last_image_dir`；启动参数/第二实例/打开方式统一走 `open_path→open_file`；Library 页开关；`queue_save_settings` 正确合并 doc 字段 |
| ✅ | 跳过成对 RAW（同目录同名 JPG/JPEG 存在时跳过 RAW） | Library 页三选一（同时显示 / 跳过 JPG-JPEG / 跳过 RAW）；`siv-core/src/scanner.rs` `filter_primary_jpeg_pairs`（大小写不敏感、元数据配对），6 个单测；运行中修改走 `ViewerCommand::UpdateSettings`→`cmd_refresh` 重扫（`core.rs:1234`，保留仍匹配的当前文件） |
| ✅ | PSD/PSB+JPEG 双文件处理（三种模式：同时显示、跳过 PSD/PSB、跳过 JPG/JPEG） | 同上：`paired_psd_jpeg_handling`（`PairedJpegHandling::ShowBoth/SkipPrimary/SkipJpeg`）+ `paired_items(psd=true)` 本地化标签 + scanner 测试 `paired_psd_jpeg_*` / `paired_raw_and_psd_filters_compose` + 运行中重扫 |
| ✅ | RAW 去马赛克模式 CPU / GPU（Display 页 HQ RAW 开关 + CPU/GPU 选择；GPU 计算着色器；X-Trans/Super CCD/非方形像素/超大图/失败自动回退 CPU；OSD 显示实际路径；Ctrl+↑/↓ 曝光 EV） | Display 页 `raw_high_quality`、`raw_demosaic_mode` 下拉 → `SetRawHighQuality`/`SetRawDemosaicMode`；`siv-viewer` RAW 状态机（`RawDemosaicPath::{Cpu,GpuPending,Gpu,GpuFailedFallbackCpu}`、`raw_info`）；`crates/siv-render/src/jobs/raw_demosaic.rs`+`raw_demosaic.wgsl` 计算作业；回退策略 `siv-core/src/loader/decode/raw/**`+`raw_osd.rs`；OSD RAW 行 `app/src/osd.rs::format_raw_line`；EV `ExposureUp/Down` ±0.5 区间 [-8,8]。真实 Bayer RAW + GPU 实机未验 |
| 🟡 | 设置桌面壁纸（右键任意图片；填充、适应、拉伸、平铺、居中、跨显示器；每显示器） | `app/src/dialogs/wallpaper.rs`（7 个模式 `mode_items`、`resolve_choice`、后台 probe/execute、失败弹窗、单测）+ `crates/siv-extras/src/wallpaper.rs`（`plan_with_target`、`execute_plan`、注册表/IDesktopWallpaper 写入、单测）；截图 `app-wallpaper.png`、`app-wire-wallpaper.png`。**差**：`probe_monitors()` 在本审计环境返回 0 个显示器（`probe_windows_monitors` 未枚举到），因此显示器下拉为空、“每显示器”与单显示器模式退化为应用到所有显示器（UI 显示 `wallpaper.monitor_seam` 提示） |
| ✅ | 氛围感转场动画（Cross-Fade、Zoom & Fade、Slide、Push、Page Flip、Ripple、Curtain、Random；50–2000 ms） | `crates/siv-render/src/bridge.rs`（`TransitionStyle` 7 种 + Random + None；`RANDOM_POOL`）、`transition.wgsl` 7 种着色器分支、renderer 过渡状态机；`crates/siv-viewer/src/transition.rs`（50..=2000 钳制、pending/orphan、测试）；Display 页下拉 9 项 + 时长 `number_input(50..2000, step 50)`；`SetTransition` + `UpdateSettings` 立即生效 |
| ✅ | 持久化设置（可执行文件旁 `siv_settings.yaml`，下次启动自动加载） | `crates/siv-core/src/settings.rs::settings_path`（`current_exe` 目录）+ `Settings::load/save`；`app/src/persist.rs` 去抖后台写入线程；`docs/PACKAGING.md` 实机验证路径与重启恢复。⚠ 只读安装目录（Program Files/MSIX）写入会失败并每次重置（PACKAGING 记录的 lead 决策） |
| ✅ | 会话恢复（记住上次图片目录与音乐路径并在启动时自动加载） | `finish_boot`：恢复 `last_image_dir`（或 `resume_last_image` 的具体图片）；`audio_boot` 恢复设备、`play_music`、`last_music_file`/`last_music_cue_track`/`music_paused`/`volume` 并重扫播放列表；`last_viewed_image` 同步见“记忆播放历史” |
| ✅ | 全屏模式（F11 或 F 切换；始终以带标题栏的窗口模式启动） | `ToggleFullscreen`→`set_fullscreen`→`window.set_mode(FullScreen/Normal)`；`on_mode_change` 回同步；`Settings::fullscreen` `#[serde(skip)]` 不持久化；`F`/`F11` 默认键；Display 页开关 |
| ✅ | 现代化 UI 面板（紧凑双排/侧栏标签设置面板；点击主窗口空白背景快速关闭） | `app/src/settings_ui/mod.rs` 10 页（Library/Display/Slideshow/Music/Appearance/Hotkeys/Context Menu/Language/System/About）；`siv_ui::settings_panel` 背板点击/Esc/关闭按钮 → `close_settings`；`state.rs::on_click` 画布点击在面板开启时也关闭；截图 `docs/screenshots/app-dark-*.png` 等 10 页 ×2 主题 |
| 🟡 | 字体选择与大小调节（从系统字体库选择 UI 字体；界面缩放 12–32 像素） | 缩放：`siv-ui` `UI_SIZE_MIN=12/MAX=32`，`theme::set_ui_scale`；滑块 `appearance.rs`，`font_size` 持久化；单测 + 截图 `gallery-dark-settings-scale.png`。**差**：字体族仅 `KNOWN_FAMILIES`（Segoe UI、Microsoft YaHei、SimSun、Consolas、Cascadia Mono、Arial）+ 自由文本输入（已装字体均可生效），不是完整“系统字体库”下拉枚举（NSH 0.11 无字体枚举 API） |
| ✅ | 图片预加载开关（禁用后台相邻图片预加载以省资源） | Library 页 switch：`update_settings(preload)` + `ViewerCommand::SetPreload(on)` + `UpdateSettings` 兜底；`siv-viewer` `cmd_update_settings`/`schedule_preloads` 单测 `update_settings_applies_decode_profile_transition_preload_and_tone_map` |
| ✅ | 快速跳转（G 打开“跳转到图片…”按序号跳转） | `ToggleGoto`→`open_goto_dialog`；`submit_goto`→`ViewerCommand::Goto(index)`（0 基）；`parse_goto` 1 基校验与本地化错误（单测）；截图 `app-goto.png`、`app-goto-error.png` |
| ✅ | 智能格式检测（后缀名名实不符仍按真实格式加载） | `crates/siv-core/src/loader/decode/detect.rs`（先按扩展名，失败后 WIC 流嗅探 + 魔数路由；BMFF 品牌/活照片视频拦截；`tiff_raw_sniff.rs` 区分 RAW/TIFF；单测 `magic_helpers_detect_common_mislabeled_heif_containers`） |
| ✅ | 文件删除（Delete 移入回收站；Shift+Delete 永久删除，不设确认对话框） | `AppAction::Delete`→`confirm_delete(false)`（确认弹窗，与上游 `request_delete_current_image` 一致）→`delete_current(false)`→`siv_extras::ops::delete_with(RecycleBin)`；`PermanentDelete` 直接 `delete_with(Permanent)` 无确认；成功后 `RemoveFile`+`FilesChanged`（`siv-viewer` 合同+测试）；截图 `app-wire-delete-recycle.png`、`app-wire-delete-permanent.png` |
| ✅ | 右键菜单（复制路径、复制文件、查看 EXIF/XMP、设为桌面墙纸、旋转、打印等内置操作） | `app/src/context_menu.rs::builtin_menu_item` 逐项接真实处理；默认配置 `siv-core/src/context_menu/model.rs` 含 copy_path/copy_file/copy_to/cut_to/view_exif/view_xmp/zoom/scale/osd/rotate_cw/ccw/HDR EV/delete/print_current/print_visible/set_wallpaper/fullscreen/exit 等；复制文件 `app/src/clipboard_files.rs`（CF_HDROP）；截图 `app-context-menu.png`、`gallery-dark-context-menu.png` |
| ✅ | 自定义右键菜单（设置 > Context Menu：调整顺序、插入分隔线、显隐、添加自定义操作：启动 exe 或完整命令行，%1=当前图片路径） | `app/src/settings_ui/context_menu.rs`（上移/下移、启用开关、新增自定义/分隔线、编辑、删除、恢复默认、预览、应用保存 `siv_context_menu.yaml`）+ `context_menu.rs` 纯编辑函数与单测 + `siv_core::context_menu::validate` + 运行时 `ContextMenuCommand::spawn_for_image`（失败弹窗）；截图 `app-dark-context-menu.png` |
| ✅ | 多语言支持（自动适应系统语言：英/简中/繁中-台/繁中-港；手动切换；完美回退） | `app/src/i18n.rs`（`LOCALES` 4 项、`pick_locale`、`system_locale`、`apply_locale` 同步 NSH i18n、单测）；`locales/{en,zh-CN,zh-TW,zh-HK}.yaml` 各 579 键完全对齐（本次脚本核对 app 内 274 个引用键 0 缺失）；Language 页 4 项选择；截图 `app-language-select.png`、`app-light-language.png` |
| ✅ | 增强型崩溃防御与系统诊断（全局异常监控；本地化对话框；自动诊断快照与持久化日志） | `app/src/crash.rs`（`panic_hook` 写 `crash_report.txt`、剪贴板 CF_UNICODETEXT、独立线程 MessageBox、`SIV_LOG_FILE` 文件日志）+ `crates/siv-core/src/seh_handler.rs`（Windows SEH 顶层过滤器 + VEH 探针 + minidump）；单测报告格式。实机崩溃未触发 |
| ✅ | （README.md 独有）CJK 文件名渲染 | NSH Windows 文本栈自带 CJK 回退（探测源码 `nsh-platform-windows-0.11.0/src/text.rs` 回退列表含 `Microsoft YaHei`）；中文本地化界面与 OSD 同栈渲染正常（`docs/screenshots/`） |

---

## 3. 操作说明

### 3.1 键盘快捷键（主窗口）

`DEFAULT_BINDINGS`（`app/src/keys.rs`）与持久化热键模型默认值（`crates/siv-core/src/hotkeys/model.rs::default_key_chords`）
在审计中由新增单测 `keys::tests::live_runtime_map_covers_every_default_binding` 逐条比对运行时映射（`default_runtime_map()`），
并核对 `state.rs::dispatch` 中每个 `AppAction` 都有分发分支且调用真实后端。

| 状态 | 按键 / 操作 | 功能 | 映射与分发证据 |
|---|---|---|---|
| ✅ | `Tab` | 切换 OSD 显示 | `ToggleOSD`（ToggleOsd 默认键；root `capture_keys(All)` 防止被 Tab 焦点遍历吞掉）→ `osd_visible` + `queue_save_settings` |
| ✅ | `→` / `↓` / `PageDown` | 下一张 | `Next`→`ViewerCommand::Next`（含滚轮回绕测试） |
| ✅ | `←` / `↑` / `PageUp` | 上一张 | `Prev`→`ViewerCommand::Prev` |
| ✅ | `Home` | 第一张 | `First`→`ViewerCommand::First` |
| ✅ | `End` | 最后一张 | `Last`→`ViewerCommand::Last` |
| ✅ | `+` / `=` / `-` | 放大 / 缩小 | `ZoomIn`/`ZoomOut`（小键盘加号 `NumpadAdd→Plus`；Shift+Equal 产生的 `+` 去掉 Shift 位） |
| ✅ | `*`（或小键盘 `*`）/ `Ctrl+0` | 重置缩放和平移 | `ZoomReset`→`ViewerCommand::ResetZoom`；`NumpadMultiply→Star`、`Numpad0→0`（单测） |
| ✅ | `Ctrl+鼠标滚轮` | 以指针为中心缩放 | `on_wheel_event` 命中 `ZoomIn/ZoomOut` 时发 `ViewerCommand::ZoomAt { factor: ZOOM_STEP / 1/ZOOM_STEP, pointer }`（物理像素） |
| ✅ | `鼠标滚轮` | 下一张 / 上一张 | `WheelDown→Next`、`WheelUp→Prev`（`KeyChord::from_wheel` 方向单测） |
| ✅ | `空格键` | 暂停 / 继续自动播放 | `ToggleAutoSwitch`→`SetSlideshow::enabled(!slideshow_running)`（`slideshow_running = enabled && !paused`，toggle 时重置 paused） |
| ✅ | `Z` | 适应窗口 ↔ 原始尺寸 | `ToggleScaleMode`→`ViewerCommand::ToggleScaleMode` |
| ✅ | `G` | 跳转到图片对话框 | `ToggleGoto`→`open_goto_dialog`→`Goto(usize)` |
| ✅ | `F` / `F11` | 切换全屏 | `ToggleFullscreen`→`set_fullscreen`→`window.set_mode` |
| ✅ | `F1` | 打开/关闭设置面板 | `ToggleSettings`；模态期间仍响应 F1 |
| ✅ | `F5` | 刷新当前目录图片列表 | `RefreshFileList`→`ViewerCommand::Refresh`（保留缩放/旋转/缓存；树有焦点时由 `on_tree_key_event` 转给树刷新） |
| ✅ | `Esc` | 退出全屏 / 关闭弹窗 / 取消选区第一顶点 | 对话框与设置面板由 `siv_ui` 的 `on_cancel`/背板关闭；无弹窗时 `ExitFullscreen` 依次处理 像素选区取消 → 离开树焦点 → 关设置 → 关对话框 → 关 alert → 退全屏 → `CancelPending` |
| ✅ | `Shift + 鼠标左键` | 开始/完成像素区域选取 | `SelectPixelRegion`（Shift+MouseLeft 默认键）；`on_pointer_down` 用 `KeyChord::from_mouse` 匹配后 `pixel_region_click()` 两点选取 |
| ✅ | `鼠标左键（非面板区）` | 关闭设置面板 | `settings_panel` 背板 `on_press(backdrop_close)` + `state.rs::on_click` 在 `settings_open` 时 `dispatch(ToggleSettings)` |
| ✅ | `鼠标右键` | 打开上下文菜单 | `on_context_menu`→`build_menu_items`→`popup_menu_at`（原生菜单；模态时屏蔽） |
| ✅ | `Delete` | 当前图片移入回收站 | `Delete`→`confirm_delete(false)`（确认弹窗）→`delete_current(false)`→`siv_extras::ops::delete_with(RecycleBin)`→`RemoveFile`+`FilesChanged` |
| ✅ | `Shift + Delete` | 永久删除（不经回收站） | `PermanentDelete`→`delete_current(true)` 无确认；`siv_viewer` `RemoveFile/FilesChanged` 单测 |
| ✅ | `Ctrl + P`（或 Cmd+P） | 打印当前全图 | `Print`→`start_print(false)`→`siv_extras::print::print_image(Full)`，结果由定时轮询回传（失败弹窗） |
| ✅ | `Ctrl + Shift + C` | 复制当前图片到指定目录 | `CopyTo`→`open_copy_cut_dialog(false)`（目录草稿/浏览/覆盖选项） |
| ✅ | `Ctrl + Shift + X` | 剪切（移动）当前图片到指定目录 | `CutTo`→`open_copy_cut_dialog(true)`→`move_file_to_dir`（跨盘回退）→成功 `RemoveFile` |
| ✅ | `Ctrl + Shift + T` | 最小化当前窗口到托盘 | `ToggleTray`→`hide_to_tray`（`window.hide()` + `hidden_to_tray`） |
| ✅ | `Ctrl + O` | 选择图片文件夹 | `PickDirectory`→`pick_directory()`→`file_dialog().open_folder()`→`open_folder` |
| ✅ | `Ctrl + →` / `Ctrl + ←` | 顺时针 / 逆时针旋转 90° | `RotateCW`/`RotateCCW`→`ViewerCommand::RotateCw/RotateCcw`（pan 跟随旋转） |
| ✅ | `Ctrl + ↑` / `Ctrl + ↓` | HDR 曝光 +0.5 / −0.5 EV | `HdrExposureUp/Down`→`ExposureUp/Down`（[-8,8] EV，SDR 色调映射）+ 持久化 |
| ✅ | `Alt + 滚轮 下 / 上` | 顺时针 / 逆时针旋转 90° | `alt+wheeldown→RotateCW`、`alt+wheelup→RotateCCW` |
| ✅ | `Ctrl + Q` | 退出（Linux/macOS） | Hotkey 模型在非 Windows 绑定 `Quit`；Windows 上 `on_key_event` 保留显式 Ctrl+Q 兜底 → `Quit`→`quit_app` |
| ✅ | `Alt + F4` | 退出（Windows） | 根视图 `capture_keys(All)` 不截获系统关闭；`window.on_close_press`→`on_close_requested`：未开托盘关闭选项时 `quit_app`，开启时最小化到托盘 |

> 表外附加默认键（非 README 要求，不影响对等性）：`Ctrl+T` 切换目录树侧栏、`Ctrl+Alt+P`/`Ctrl+Alt+←`/`Ctrl+Alt+→` 音乐 播放暂停/上一首/下一首（`DEFAULT_BINDINGS` 与 `runtime_map_with_music` 合并）。

### 3.2 目录树快捷键（树获得焦点时）

| 状态 | 按键 | 功能 | 证据 |
|---|---|---|---|
| ✅ | `←` | 移到父目录节点（顶级不动） | `app/src/tree_ui.rs::tree_key_for/on_tree_key_event`→`TreeCommand::Key(TreeKey::Left)`；`crates/siv-tree/docs/CONTRACT-tree.md` 键盘表；`siv-tree` 47 测试 |
| ✅ | `→` | 展开并进入第一个子目录（必要时先扫描） | `TreeKey::Right`：已展开且已加载→选首个可见子节点；否则展开并挂起首子选择，扫描完成后再选中并发打开请求 |
| ✅ | `↑` | 同层上一个兄弟；无则父节点 | `TreeKey::Up`（跳过被过滤节点；Places 哨兵切换展开而非选中） |
| ✅ | `↓` | 同层下一个兄弟；无则父节点的下一个兄弟 | `TreeKey::Down`（“叔节点”规则） |
| ✅ | `F5` | 刷新当前节点子目录列表（不改选中） | `TreeKey::Refresh`→`Refresh(Some(current))`（保留选中/展开；This PC/Network 重新加载 Places） |

> 焦点规则：点击树行 → `focus_tree()`（箭头/F5/Esc 归树）；点击画布 → `on_pointer_down` 清 `tree_focused`；`Enter` 额外支持激活。README 所述“点击右侧图片列表则交给列表”因图片列表面板缺失不适用（见 §2 目录树导航 🟡）。

---

## 4. 设置面板说明（`F1`）

| 状态 | 设置项 | 证据与说明 |
|---|---|---|
| ✅ | **Library（图库）** | `app/src/settings_ui/library.rs`：当前目录、选择（Ctrl+O 同路径）、刷新、图片计数/扫描状态、递归扫描（确认提示）、预加载开关、RAW+JPEG 三选一、PSD/PSB+JPEG 三选一（提示“立即生效：重扫当前目录”）、双击保持图库目录、恢复上次查看图片；全部经 `update_settings`/`ViewerCommand` 落盘并即时生效 |
| ✅ | **Display（显示选项）** | `settings_ui/viewing.rs`：全屏切换、比例缩放模式、OSD 显示、HQ RAW 开关、去马赛克 CPU/GPU、PSD 隐藏层策略、转场样式（9 项）与时长 50–2000、HDR gain-map SDR 显示策略；HDR 原生输出处显示仅 SDR 说明 |
| ✅ | **Slideshow（幻灯片播放）** | `settings_ui/slideshow.rs`：自动轮播开关、间隔滑块 0.5–3600 s（`format_interval` 单测）、循环开关、随机顺序；均发 `SetSlideshow` |
| 🟡 | **Background Music（背景音乐）** | `settings_ui/music.rs`：启用、源路径显示与 File/Dir 选择（文件过滤含 mp3/flac/wav/ogg/m4a/aac/ape/m3u/cue）、音乐 HUD 开关、五键控制栏、音量滑块、输出设备下拉+刷新、状态行（含错误分类）。**差**：五键栏 `◀◀/▶▶` 为 ±10 s seek 而非上一/下一 CUE 曲目（见 §2） |
| 🟡 | **Font & UI（外观与主题）** | `settings_ui/appearance.rs`：深色/浅色/跟随系统（tabs 即时生效）、界面缩放 12–32（滑块 + 持久化）、字体族下拉（System Default + 6 个常见族）+ 自定义字体输入/应用。**差**：非系统字体库全量枚举（NSH 0.11 限制） |
| 🟡 | **Hotkeys（快捷键）** | `settings_ui/hotkeys.rs`：每动作一行（当前键徽章、Set Key/取消、单键重置 ↺）、捕获提示与错误行、冲突/告警列表、Apply（冲突阻止保存）、Restore Defaults；保存到 `siv_hotkeys.yaml` 并重建运行时映射（`state.rs::apply_hotkeys_config`）。**差**：捕获仅键盘事件，无法录制滚轮/鼠标按键 |
| ✅ | **Context Menu（右键菜单）** | `settings_ui/context_menu.rs`：上移/下移、启用开关、新增自定义/分隔线、行内编辑（标签/类型/可执行文件或命令行模板预览）、删除、恢复默认、应用（写 `siv_context_menu.yaml`）；校验为空时阻止应用；单测覆盖 |
| ✅ | **Language（语言设置）** | `settings_ui/language.rs`：en / zh-CN / zh-TW / zh-HK 下拉，`set_language` 同时切换 rust-i18n、NSH i18n 与托盘菜单并保存。本次移除了残留的“后端未接缝”提示条 |
| ✅ | **System（系统设置）** | `settings_ui/system.rs`：关闭到托盘开关；Windows 关联格式（打开关联对话框）与移除关联（确认弹窗→`remove_associations` 后台写 HKCU）。**代码已接、实机未验** |
| ✅ | **About（第 10 页，移植新增）** | `settings_ui/about.rs`：版本、GPL-3.0-only 徽章/声明、上游链接、许可链接、上游说明（locales 全部就绪）。本次移除了残留的“后端未接缝”提示条 |

---

## 5. 设置文件说明

| 状态 | 项目 | 证据与说明 |
|---|---|---|
| ✅ | `siv_settings.yaml` 位于可执行文件旁，首次运行后自动生成；删除即重置默认值 | `crates/siv-core/src/settings.rs::settings_path`（`current_exe` 目录）+ `Settings::load/save`（serde_yaml，全部字段 `#[serde(default)]` 容错）；`app/src/persist.rs` 后台写；`docs/PACKAGING.md` 实机验证 |
| ✅ | README 示例字段：`recursive, last_image_dir, auto_switch, auto_switch_interval, scale_mode, play_music, music_path, volume, music_paused, show_music_osd, font_family, font_size, preload, language, theme, minimize_to_tray_on_close, last_copy_cut_dir` | 全部存在于 `Settings`（`settings.rs:290-455`）并在 `viewer.rs::queue_save_settings` 中与核心视图字段合并落盘；`settings.rs` 内 30+ 往返/兼容单测。说明：README 示例中的 `loop_playback` 与 `last_music_track` 是旧版文档残留——上游与移植均不持久化 loop（运行期核心状态默认 true），音乐记忆字段实际为 `last_music_file` + `last_music_cue_track` |
| ✅ | 其余持久化字段（移植保留完整上游 Settings） | 字体/主题/语言/OSD/像素检查器/RAW 质量/PSD 策略/HDR 各参数/窗口与目录树布局/目录树侧栏宽度/会话与音乐/关联以外的复制目录等；默认值示例：`auto_switch_interval 5.0`、`font_size 14.0`、`font_family "System Default"`、`volume 1.0`、`theme Dark`（与 README 示例数值不同仅为示例值） |

---

## 6. 平台支持

| 状态 | 平台 | 证据与说明 |
|---|---|---|
| ✅ | Windows 10/11 x64 | 发布与实机冒烟记录见 `docs/PACKAGING.md`（打包 exe / zip / Inno 安装 / 托盘 / 单实例 / 设置持久化 / 语言切换）；NSH 0.11 最低 Windows 10 1809 |
| 🟡 | Windows 10/11 arm64 | 本轮仅构建/验证 `x64-windows-static`（vcpkg triplet + `docs/PACKAGING.md`）；arm64 目标未构建、未验证 |
| ⛔ | Windows 7+ x64 兼容版 | 有意不做（AGENTS 决策：无 Windows 7；NSH 0.11 要求 Windows 10 1809+） |
| ⛔ | macOS（Apple Silicon / Intel） | 本轮范围外（Windows x64 优先）；`siv-core` 保留上游 cfg 分支，未构建/验证 |
| ⛔ | Linux x64/arm64（含“Linux 下的 HDR”：Wayland 原生 HDR / vk-hdr-layer / ENABLE_HDR_WSI） | 本轮范围外；HDR 文件统一 SDR 色调映射，不做原生 HDR 表面 |

---

## 7. 已知问题与验证边界

### 7.1 `siv-core --lib` 基线失败测试（10 个，非本次改动引入；**已在后续提交 `e494a5f` 全部修复，现 968 通过 / 0 失败 / 9 忽略，见 §10**）
`cargo test -p siv-core --lib` → **958 passed; 10 failed; 9 ignored**：

- HDR 色调映射 / SDR 回退（5）：`hdr::decode::tests::{srgb_transfer_sdr_fallback_uses_piecewise_srgb_curve_not_reinhard, tone_map_preserves_alpha_and_maps_rgb_with_exposure, tone_map_sanitizes_non_finite_rgb_values, tone_map_uses_exposure_ev_scale}`、`hdr::tiled::tests::sdr_preview_is_exposure_neutral_for_hdr_source_tiles`（实际输出与期望值不一致，例如 188 vs 155）。
- Ultra HDR 方向对齐（1）：`loader::decode::tests::jpeg_ultra::issue194_ultra_hdr_orientation_aligns_gain_map_with_primary`（“expected HDR image data for synthetic Ultra HDR JPEG”）。
- PSB PackBits 畸形输入拒绝（4）：`psb_reader::tests::unpack_bits_rejects_{early_eof_before_expected_len, excessive_packbits_noops, truncated_literal, repeat_missing_value}`（期望返回错误字节数，实际返回 0）。

建议 lead 把 HDR 5+1 项转给 core/loader 角色确认是否影响 HDR 实际观感；PackBits 4 项转给 core（PSD 健壮性）。

### 7.2 本次未在真机验证的边界（代码与单测已就绪）
- 文件关联 Apply / Remove（`siv-extras::assoc` 写 HKCU）——代码已接、实机未验。
- 打印：全图与可见区域的实际系统打印向导——代码已接、可见区域裁剪仅单测。
- 壁纸：全局 6 模式的实际写入与每显示器模式——代码已接；本机 `probe_monitors()` 返回 0 个显示器。
- 音频：真实设备播放、WASAPI 设备抢占 2 s 恢复、APE 解码实机听感——代码路径与单测存在，未复测。
- RAW GPU 去马赛克与 X-Trans 回退——`siv-render` 作业与 `siv-viewer` 状态机/测试存在，未在真实 Bayer RAW 上跑过。
- 本次未重新运行 `nsh run` GUI 冒烟（沿用 `docs/PACKAGING.md` 与 `docs/screenshots/` 的基线实机证据；`nsh check` 与全部 Rust 单测已重跑）。

### 7.3 文档/文案漂移（非功能缺口）
- README 设置文件示例中的 `loop_playback`、`last_music_track` 与上游/移植实际字段不一致（见 §5）。
- `locales/*.yaml` 保留了不再显示的接缝文案键（`meta.seam_generic`、`print.seam`、`file_copy_cut.seam_hint`、`wallpaper.backend_seam`、`win.assoc_seam_hint`），可后续清理。
- `crates/siv-viewer/src/command.rs` 中 `SetHdrGainMapSdrDisplay` 注释仍写 “gain-map GPU compose is TODO”，但 `siv-render/src/jobs/gain_map_compose.wgsl` 与 `siv-viewer` 的 ISO gain-map 作业已存在。

---

## 8. 本次审计修复（提交在 `nsh-audit`）

| 修复 | 文件 | 单测 |
|---|---|---|
| **恢复上次查看的图片真正记住“当前浏览到的那张”**：`last_viewed_image` 原先只在 `open_file` 设置，翻页后不更新、退出也不写，开启“恢复上次查看图片”后重启只会回到双击打开的那张（或又退回目录恢复）。新增 `remember_viewed_image` 辅助函数；`apply_snapshot` 在 `resume_last_image` 开启时随图片切换同步并队列保存；`update_settings` 在首次开启该选项时以当前图片为锚点；`quit_app` 退出前兜底同步 | `app/src/viewer.rs`、`app/src/state.rs` | `viewer::tests::remember_viewed_image_tracks_the_current_file_only_when_resume_is_on` |
| **五键栏 / HUD 的 `⏮` 走车载 3 秒规则**：原先两处都发 `AudioCommand::PrevFile`（纯上一文件），只有 `Ctrl+Alt+←` 的 `MusicPrev` 走 `audio_prev_smart`。新增 `AudioCommand::PrevSmart` → `audio_prev_smart()`（>3 s 重播本曲，≤3 s 或曲首上一曲；CUE 委托核心 `prev_track` 的 3 s 规则） | `app/src/audio.rs`、`app/src/hud.rs`、`app/src/settings_ui/music.rs` | `audio::tests::smart_prev_command_is_the_five_key_bar_previous` |
| **移除 Language / About 页过时的“后端未接缝”提示**（`meta.seam_generic` 声称元数据/音频/壁纸/打印/文件操作/关联尚未接入，实际均已接入 siv-extras），删除不再使用的 `seam_note` 辅助函数 | `app/src/settings_ui/language.rs`、`about.rs`、`mod.rs` | `settings_ui::tests::finished_tabs_do_not_show_the_stale_seam_note` |
| **运行时热键映射回归测试**：逐条验证 `DEFAULT_BINDINGS` 每个默认键在 `default_runtime_map()`（持久化热键模型 + 音乐键合并）中仍映射到同一动作；Windows 上 `Ctrl+Q` 由 `on_key_event` 显式兜底，测试单独断言 | `app/src/keys.rs` | `keys::tests::live_runtime_map_covers_every_default_binding` |
| **目录树切换动作忽略按键自动重复**（`is_toggle` 补上 `ToggleDirectoryTree`，避免按住快捷键反复开关侧栏） | `app/src/state.rs` | 既有 keys 测试覆盖；无独立单测（纯分类表补全） |

验证：`cargo test -p nsh-app-nsh-image-viewer` 87 passed；`nsh check` 通过；`app/src` 无新增编译告警。

---

## 9. 建议的后续工作（按用户影响排序）

1. **目录树缩略图 + 图片列表面板（🟡 目录树导航）**——影响日常浏览体验最大。后端拼图已有：`crates/siv-core/src/loader/decode/directory_tree_thumb/**` 与 `loader::DIRECTORY_TREE_STRIP_POOL`、`generate_directory_tree_thumb_decode_from_path`；上游参照 `src/app/directory_tree/app.rs`、`src/app/directory_tree_strip_cache.rs`、`strip_previews/*`。在 `app/src/tree_ui.rs` 的 `tree_panel` 右侧加图片列表（虚拟列表、排序复用 `TreeSortColumn` 或文件列表排序、按 `directory_tree_show_list_previews/list_preview_size` 开关与尺寸），缩略图在 worker 线程解码后经信号送回，点击/键盘切换主视图。
2. **修复 `siv-core` 10 个失败单测**（HDR 5+1、PSB PackBits 4）——HDR 色调映射期望值不一致可能直接影响 HDR 文件观感，Ultra HDR 方向对齐可能影响手机照片旋转；请 core/loader 角色判定是实现回归还是测试需更新。涉及 `crates/siv-core/src/hdr/decode/**`、`hdr/tiled/**`、`loader/decode/jpeg_ultra*`、`psb_reader.rs`。
3. **热键的滚轮 / 鼠标按键捕获（🟡 自定义快捷键）**——在 `app/src/settings_ui/hotkeys.rs` 捕获态下，给设置面板（或全窗）挂 `on_wheel` / `on_press_down`，用 `KeyChord::from_wheel`/`from_mouse` + `core_chord_string` 写入草稿（核心校验已支持“鼠标左键需修饰键”告警 `MouseClickRequiresModifier`）；并允许清除某动作的单个绑定（目前 Set Key 会替换为单个键）。文件：`app/src/settings_ui/hotkeys.rs`、`mod.rs`、`keys.rs`。
4. **五键控制栏的 CUE 语义对齐（🟡 五键交互控制栏 / 音乐页）**——与 lead 确认设计：若按上游，`◀◀/▶▶` 改为 `AudioCommand::PrevTrack/NextTrack`（无 CUE 时禁用或隐藏），把 ±10 s 快进快退留给 HUD；若要保留 seek，则更新 README 描述。文件：`app/src/settings_ui/music.rs`、`app/src/hud.rs`。
5. **每显示器壁纸与显示器探测（🟡 设置桌面壁纸）**——排查 `crates/siv-extras/src/wallpaper.rs::probe_windows_monitors`（COM `IDesktopWallpaper` 初始化/调用失败路径）在本机返回 0 的原因；在对话框空列表时给出更准确的提示（`wallpaper.monitor_seam`），并在多显示器机器上验证 `PerMonitor` 与单显示器目标。
6. **系统字体枚举（🟡 字体选择）**——向 NSH 申请字体枚举 API；短期可在 worker 线程枚举 `HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Fonts` 或 `%WINDIR%\Fonts` 生成下拉列表，保留自由输入兜底。文件：`app/src/settings_ui/appearance.rs`。
7. **真机补验清单**（不改代码，按 §7.2）：Windows 文件关联 Apply/Remove、打印向导（全图/可见区域）、壁纸写入、音频设备抢占（2 s 恢复）与 APE/CUE 播放、真实 Bayer RAW 的 GPU 去马赛克及回退、崩溃对话框/SEH minidump。
8. **递归扫描开关切换时重扫当前目录**——对齐上游：关闭递归时重载当前目录（`app/src/state.rs::set_recursive` 或 `library.rs::request_recursive` 确认后发 `ViewerCommand::Refresh`/`OpenFolder`），避免已加载的子目录图片残留。
9. **文案与文档清理**——更新 README 设置文件示例（`loop_playback`/`last_music_track` → 实际字段），删除 `locales/*.yaml` 中已无引用的接缝键，修正 `command.rs` 中 gain-map GPU compose 的过时 TODO 注释；可选：在 `docs/PACKAGING.md` 记录本次审计。
10. **打包口径提醒**：`siv_settings.yaml` 写在 exe 旁，在只读安装目录（Program Files / MSIX）会保存失败，发布前需按 `docs/PACKAGING.md` 的“Settings path caveat”决策。

---

## 10. 合并后的状态更新（审计之后的后续合入）

| 审计项 | 后续提交 | 现状 |
|---|---|---|
| §7.1 siv-core 10 个失败测试 | e494a5f（nsh-core） | 全部修复：sRGB 传输的 SIMD 快速路径改走标量解码（真 bug）；4 个过时色调映射期望按 IEC OETF 更新；Ultra HDR 方向测试补分片阈值锁；PSB fail() 恢复按文档清零。cargo test -p siv-core --lib → **968 passed / 0 failed / 9 ignored** |
| 🟡 目录树缩略图 + 图片列表 | 90e29cc（nsh-thumbs） | 图片列表窗格：嵌入侧栏堆叠（树在上、列表在下）、独立窗口左右分栏（可拖分隔）；名称/大小/修改时间排序；list() 虚拟化 + 工作线程缩略图（64 pt 适配、LRU 256 项/32 MB）；点击行在查看器打开并高亮当前图；↑↓/Home/End/Enter/F5 键盘。栅格格式真实缩略图（PNG/JPEG/GIF 首帧/BMP/WebP 首帧/TGA/ICO/PNM/QOI），TIFF/AVIF/HEIF/JXL/EXR/HDR/PSD/RAW 为徽标占位；列表不套用成对/递归规则，文件操作后不自动刷新（后续项） |
| 🟡 壁纸显示器探测 | 88c0f7a（nsh-extras） | 跳过 Win11 的 legacy_monitor_001/空 id 伪条目；自有 COM 初始化；无真实条目时回退 EnumDisplayMonitors；本机识别 1 台 3840×2160 显示器，每显示器 SetWallpaper 计划生成（真实写入仍未实机执行） |
| 渲染剩余项 | 7a4fe34（nsh-render） | 分片/HDR 图像的过渡快照（≤4096 px，无可用内容时同帧跳过）；HDR 分片 UploadHdrTile/hdr_tile_uploaded；SetUploadBudget + recommend_upload_budget（16/32/64 MiB，桥持久化）；SetCachePath 磁盘管线缓存钩子（DX12 无 PIPELINE_CACHE 时空操作）。siv-viewer 尚未接入 HDR 分片上传与 PSD GPU 混合 |
| 开发运行崩溃 | 3238cb7（nsh） | crash::init_logging 改用 env_logger::try_init()：NSH 开发 runner 已装全局 logger 时不再 panic（nsh run 可正常启动） |

仍未完成（对应 §9）：热键滚轮/鼠标键捕获、五键栏 ⏪/⏩ CUE 语义、系统字体枚举、非栅格格式缩略图、递归开关切换重扫、列表随文件操作自动刷新、真机补验清单（文件关联写入、打印可见区域、壁纸写入、音频设备抢占、RAW GPU 实测）。
