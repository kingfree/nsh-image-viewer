# 开源图片查看器加载性能调研与 NAS 优化（4.2.0）

调研时间：2026-12-25。目标：在不牺牲现有功能的前提下，极致优化"打开到图片可见"的延迟，
并针对 Windows SMB/NAS 文件做专门优化。

## 1. 调研结论（开源查看器与库）

| 技术 | 代表项目 / 来源 | 作用 | 对 NAS 的意义 |
|---|---|---|---|
| 内嵌缩略图优先（EXIF/RAW/HEIF） | JPEGView、nomacs、nsxiv、Geeqie、libheif、libvips | 只读文件头/几十 KB 就先显示低清缩略图 | **最高**：不传输整个文件即可先出图 |
| 邻图预取 + 后台解码 | qView、JPEGView、Geeqie、Oculante | 预解前后邻居，翻页几乎即时 | 本地收益大；NAS 必须限制为 ±1/低速/小文件，否则抢带宽 |
| 缩略图本地磁盘缓存 | ImageGlass `ThumbnailDiskCache`、nomacs、feh、nsxiv | 按路径+尺寸+mtime 缓存，回访零网络 I/O | **高**：NAS 回访/重开软件不再重读网络文件 |
| 有界并发 + 最新请求优先/取消 | nomacs、qView、imv、CancelIoEx | 快速翻页丢弃过期任务，不堆积 | 高：避免旧请求占满 SMB 带宽/线程 |
| DCT/IDCT 缩放解码 | libjpeg-turbo SmartScale、libvips | 解码时直接输出 1/8…1/2 尺寸 | CPU/内存收益大；**baseline JPEG 仍需读完码流，不减少 SMB 字节** |
| 分块/流式渲染 | Loupe tiling、ImageGlass MipmapTileCache、libvips 顺序访问 | 只解码/上传视口需要部分 | 大图显存友好；本仓库已有 64MP+ JPEG 分块、大图 tile 路径 |
| 渐进式/分层解码 | libjpeg buffered-image、libjxl、libavif、libspng | 先 DC/首层再细化 | 仅对 progressive/分层格式有效，状态机复杂 |
| `FindFirstFileExW(FindExInfoBasic, FIND_FIRST_EX_LARGE_FETCH)` | Microsoft Win32 文档、Rust std 源码注释 | 更大目录查询缓冲、跳过 8.3 短名，直接拿到元数据 | **高**：高 RTT 下显著减少目录往返与 per-file stat |
| 大块顺序读 + `FILE_FLAG_SEQUENTIAL_SCAN` | Windows File Buffering、Samba smb.conf | 1–4 MiB 连续 `ReadFile` 与缓存预读提示 | **高**：减少 SMB 小读往返，提高吞吐 |
| 避免远端 mmap 页错误风暴 | CreateFileMappingW 文档、libvips 顺序访问 | mmap 在远端逐页同步等待网络且不可取消 | 高：理想方案是完全缓冲读；本版先做顺序预热 + mmap |
| 远端错误重试/熔断/超时 | MS-SMB2、Windows 错误码、Slow SMB 排障 | 区分网络/共享/永久错误，退避重试，按卷熔断 | NAS 抖动/休眠时需要，列为后续项 |
| 视口分块/预览尺寸上传 | Loupe、ImageGlass | 只上传视口需要的分辨率 | 与上传预算配合减少大图首帧帧数 |

主要来源：
- libjpeg-turbo README / SmartScale：https://github.com/libjpeg-turbo/libjpeg-turbo
- libvips How it opens files / thumbnail.c：https://www.libvips.org/API/current/how-it-opens-files.html 、 https://github.com/libvips/libvips/blob/master/libvips/resample/thumbnail.c
- JPEGView：https://github.com/sylikc/JPEGView ；qView：https://github.com/jurplel/qView ；nomacs：https://github.com/nomacs/nomacs ；Geeqie：https://www.geeqie.org/help/GuideOptionsGeneral.html ；ImageGlass：https://github.com/d2phap/ImageGlass ；Loupe：https://github.com/GNOME/loupe ；Oculante：https://github.com/woelper/oculante ；imv：https://sr.ht/~exec64/imv/
- FindFirstFileExW：https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-findfirstfileexw
- File Buffering：https://learn.microsoft.com/en-us/windows/win32/fileio/file-buffering
- Slow SMB 排障：https://learn.microsoft.com/en-us/windows-server/storage/file-server/troubleshoot/slow-smb-file-transfer

## 2. 本版已落地（4.1.0）

### 启动/渲染（本地与 NAS 共同收益）
- **GPU 管线惰性编译**（`crates/siv-render/src/renderer.rs`、`jobs/mod.rs`）：之前首帧前急切编译 9 条渲染管线（SDR/HDR/过渡 × BGRA/RGBA，还有重复编译）+ 全部 RAW/PSD/gain-map 计算管线，全部走 DXC，约 0.9–1.5 s（DX12 上 wgpu `PipelineCache` 是空实现）。现在只编译当前交换链格式的 1 条 SDR 管线，HDR/过渡/快照/计算管线首次使用时再编译。
- **冷启动不显示空窗口**（`app/src/viewer.rs`）：窗口先停在屏幕外（不抢焦点），等渲染线程 `frame_stats` 报告已画出第一帧（完整图/预览/分块）后再居中激活。支持预览的格式直接先显示模糊/低清预览。
- **GPU 上传预算**（`crates/siv-viewer/src/core.rs`）：物理像素 >4 MP 的画布使用 32/64 MiB/帧档位（默认 16 MiB），大图上传帧数更少。

### NAS / 远端路径（`path_location::is_remote_path`）
- 路径判定支持 UNC、`\\?\UNC\`、映射网络盘（`GetDriveTypeW == DRIVE_REMOTE`），修正了 verbatim 本地路径被误判为 UNC 的问题；`SIV_FORCE_REMOTE_PATHS=1` 可强制启用远端策略用于测试。
- **顺序大块预读 + 远端 JPEG 缓冲解码**（`crates/siv-core/src/mmap_util.rs`、`loader/decode/jpeg.rs`）：远端文件先以 4 MiB 缓冲连续读预热系统文件缓存，再 mmap 解码；实测发现 Windows 对网络文件的 mmap 页错误可能极慢（29.7 MB JPEG 在 NAS 上 >15 s，而缓冲读 0.29 s + 内存解码 0.15 s），因此远端普通 JPEG 直接**一次缓冲读入内存后从内存解码**（`load_jpeg_bytes_impl`），只有超大分块 JPEG（>64MP/长边>8192）才回退 mmap 分块源。同一文件+长度 60 s 内只预热一次；`SIV_NETWORK_WARM=0` 可关闭预热；另外映射句柄不再带 `FILE_FLAG_SEQUENTIAL_SCAN`（避免顺序扫描页被丢弃）。
- **NAS 预取策略**（`crates/siv-viewer/src/preload.rs`、`core.rs`）：远端目录邻图预取窗口从 ±2 降为 ±1，跳过 >32 MiB 的邻居文件，避免后台预取抢占当前图带宽。
- **引擎线程不再同步 stat**：远端路径的加载前最小尺寸检查移到 worker（`map_file` 内做）。
- **EXIF 缩略图快速预览**（`loader/decode/jpeg.rs` + `loader/metadata.rs`）：远端或大图（文件 ≥2 MiB 或 ≥8 MP）JPEG 在完整解码前先提取内嵌 EXIF 缩略图作为 bootstrap preview（约几十 KB 头部即可显示模糊图），**并按 EXIF Orientation 旋转**（否则竖拍照片的模糊图会横着显示），完成后由全尺寸图替换；**远端文件只先读前 512 KiB**（header-first，在整文件预读之前发送预览），慢链路大文件也能先出模糊图；同时修复了 JPEG APP1 中 EXIF 缩略图偏移量未加上 TIFF 头基准的 bug。
- **目录扫描**（`crates/siv-core/src/scanner.rs`）：Windows 非递归扫描改用 `FindFirstFileExW(FindExInfoBasic, FIND_FIRST_EX_LARGE_FETCH)`，大小/mtime/属性直接取自 `WIN32_FIND_DATAW`（无 per-file metadata 调用），失败自动回退 `read_dir`；扫描批次额外每 50 ms 刷新一次，慢目录首图无需等满 200 个条目。浏览器列表的离线占位符判定复用已有 metadata，每图少一次网络 stat。
- **消除扫描结束时的取消-重载**（`crates/siv-viewer/src/core.rs`、`siv-core/src/loader/orchestrator/poll.rs`）：列表重排时仍存在的在途加载按路径映射到新索引并保留（结果通过 (旧索引, source_key) 翻译），不再 `cancel_all` 后重新读一遍文件；NAS 慢目录/大图最坏情况少一次整文件传输。
- **缩略图**（`app/src/thumbs.rs`、`siv-core/src/loader/mod.rs`）：远端 JPEG 缩略图优先只读前 512 KiB 取 EXIF 内嵌缩略图（常见相机照片只读十几 KB 而不是整张 3–4 MB），没有时再回退 TurboJPEG DCT 缩放（1/8…1/2）；本地 JPEG 直接 DCT 缩放；不再全尺寸解码；远端非 JPEG 光栅缩略图一次性读入内存再解码，避免 8 KiB BufReader 产生大量小 SMB 读；新增本机持久缩略图缓存 `%LOCALAPPDATA%\nsh-image-viewer\thumb-cache`（键：路径小写 + 大小 + mtime + 像素尺寸；临时文件+原子重命名；超过 4096 个文件后台按最旧裁剪到 3072；绝不写 NAS 共享；`SIV_THUMB_DISK_CACHE=0` 可关闭）。

## 3. 实测

同机、release 直接构建（`cargo build --release`，无 fat LTO；最终 fat-LTO 包应不慢于此），
"窗口出现"指窗口首次出现在屏幕内且首帧已含图像/预览：

| 场景 | 优化前 (4.0.0) | 优化后 (4.1.0) |
|---|---:|---:|
| 冷启动 3840×2064 JPEG：窗口出现 | ~0.95 s（先是空画布） | ~0.45 s（图像已绘制） |
| 冷启动 9000×6750 JPEG：窗口出现 | ~1.34–2.83 s | ~0.43–0.58 s |
| 渲染器就绪（App() 起算） | ~0.9–1.66 s | ~0.19–0.22 s |
| 图片解码完成（App() 起算） | 72–112 ms | 72–142 ms |
| 带 EXIF 缩略图的 13 MP JPEG（本地/UNC） | 全尺寸解码完成后才显示 | +20 ms 进入 Preview 状态并发送缩略图（2 ms 提取），全图完成后替换 |
| UNC（`\\localhost\C$\`，SMB 回环）5 MB JPEG 顺序预热 | 无 | 2.6–3.9 ms（约 1.3 GB/s），后续解码命中本地缓存 |

说明：SMB 回环延迟极低，无法体现广域网/高延迟 NAS 的差异；在真实千兆/高 RTT NAS 上，
4 MiB 顺序预读、`LARGE_FETCH` 目录枚举、EXIF 预览与缩略图磁盘缓存的相对收益会更大。
基准脚本：`scripts/compare-runtime.ps1`、`scripts/bench-startup.ps1`（见仓库脚本）。

## 4. 后续可选项（按收益排序）

1. **远端完全避免 mmap**：把主解码输入抽象为"内存缓冲 / mmap"两种后端，远端直接解码已读入的 `Vec<u8>`（省去第二遍内存拷贝；当前预热+mmap 已消除 SMB 小读，但仍有页拷贝开销）。
2. **可取消的远端 I/O + 超时/重试/熔断**：Overlapped `ReadFile` + `CancelIoEx`，区分网络错误/共享冲突/永久错误；每卷失败熔断与半开探测。
3. **HEIF/AVIF/JXL 内嵌缩略图与 DC 预览**：libheif thumbnail API、libjxl DC，进一步覆盖现代格式。
4. **目录列表共享/跨启动缓存**：同一目录当前被 scanner、browser entries、tree 枚举多次；可共享一次枚举结果并缓存。
5. **远端预取延迟 300–500 ms 触发**：当前已在当前图首帧后触发且仅 ±1；再加短延迟可进一步减少快速连续翻页时的无效读。
6. **按视口尺寸生成预览（DCT 1/2 或 1/4）作为无 EXIF 缩略图大图的预览阶梯**。
7. **SMB 系统调优指引**：SMB Multichannel / 加密签名开销 / 杀软排除 / Samba `smb2 max read`。


## 5. 真实 NAS 实测（`Z:\` = \\192.168.0.4\personal_folder）

测试目录：`Z:\娃照\20150919kanon`（126 张，多为 3.5 MB 相机 JPG，带 EXIF 缩略图）、`Z:\娃照\20150818`、`Z:\娃照\20151003_QB`、`Z:\角色库\{Gemini,Grok,MiniMax,Muse}`、`Z:\娃照\模特图`（26 个文件，含 31 MB RAF 与 20–30 MB 24/50MP 级 JPG）、`Z:\角色库\《学园偶像大师》花海佑芽`（142 个文件）。

- 单文件 `Z:\娃照\20150919kanon\DSC_1146.JPG`（3.88 MB）：顺序预读 3.88 MB 用时 94.7 ms（约 41 MB/s）；EXIF 缩略图 160×120 位于偏移 19876，提取+发送预览 0.68 ms；窗口首次出现（release 直接构建）约 **0.55 s**，`Loading → Preview` 约在 +180 ms。
- 真实 NAS 上发现并修复：打开单图后，父目录扫描触发列表缩略图生成，原先每个缩略图都会对整张 3.5 MB 文件做预读；改为远端 JPEG 先读 512 KiB 头取 EXIF 缩略图后，可见行缩略图网络读取量从约 3.5 MB/张降到约 10–50 KB/张。
- 同样发现：EXIF 预览若在整文件预读之后才提取，大文件预览会被预读拖慢；已改为远端先读 512 KiB 头发送预览，再进行整文件预读/解码。

### 5.1 指定目录复测（`Z:\娃照\模特图`、`Z:\角色库\《学园偶像大师》花海佑芽`）

- `模特图` 文件夹：窗口 0.51 s 出现，含 26MP 的 `DSCF2822.JPG` 用 header-first EXIF 预览（1.9 ms 提取）先显示模糊图，完整解码在约 0.63 s 完成后自动替换；同目录 RAF（7.6–31.7 MB）由配对规则与 JPEG 配对，RAW 走嵌入预览 bootstrap。
- `II1A5255.jpg`（29.7 MB、6000×4000、无 EXIF 缩略图）：通过 mmap 解码在 NAS 上超过 15 s 未完成；改为远端缓冲读入内存 + 内存解码后（缓冲读约 0.3 s，解码约 0.15 s）可正常快速打开。
- `花海佑芽` 文件夹（142 个文件，含 mp4 被过滤）：窗口约 1.0–1.1 s 出现，首图 Ready 约 0.86 s；可见行缩略图优先 EXIF 头读取或命中本机缩略图缓存。
- 复测 `Z:\娃照\20150919kanon`（126 张）：窗口约 1.3 s（首张为无 EXIF 的 34 KB 小图，首次 SMB 打开耗时约 0.6 s）；`Z:\娃照\20151003_QB`：0.86 s 窗口出现并带 EXIF 模糊预览；`Z:\角色库\Grok`（10.4 MB PNG）：约 1.18 s 窗口出现，Ready 约 0.87 s。

## 6. 4.2.0：针对大量目录与大目录继续优化

在真实 NAS（`Z:\角色库` 根 2390 项、`Z:\娃照` 336 项）上，单次目录枚举本身约 0.28 s，但此前打开一个目录会被
**分别枚举 3–4 次**（查看器扫描器、右侧图片列表、目录树子目录），而且每个组件各自做逐文件 `metadata`。
4.2.0 新增 `crates/siv-core/src/dir_cache.rs`：

- **共享目录缓存 + 单飞加载**：同一目录同时只允许一个 worker 枚举（`FindFirstFileExW(FindExInfoBasic,
  FIND_FIRST_EX_LARGE_FETCH)`，名称/目录标记/大小/mtime/属性全部来自 `WIN32_FIND_DATAW`，0 次额外 stat），
  其余调用者等待并复用同一结果；结果缓存 10 s（LRU 限制 96 个目录 / 20 万条目）。
- **接入方**：查看器非递归扫描（仍按 50 ms/64 项流式送批次）、文件浏览器列表 `siv-browser::entries`、
  目录树 `siv-tree::workers::read_child_directories`。刷新（`refresh_image_list` / `ScanTarget::Refresh`）与
  文件系统监听事件会立即失效对应目录。
- **NAS 递归扫描**：远端目录的递归扫描不再用 jwalk 并行遍历，改为单线程 BFS + 共享目录缓存，避免高延迟
  共享上并发目录请求风暴；本地递归仍用 jwalk。
- **大目录缩略图裁剪**：`ThumbHub::retain_visible` 在滚动时只保留当前可见行的排队任务，`ThumbPool`
  队列立即剔除滚出视口的任务，worker 解码前/发送前都会检查任务是否仍需要，避免在大 NAS 目录里快速滚动时
  逐行下载整张图。
- 修复：保留在途加载后，worker 以旧索引检查 loading map 会丢弃结果的问题（现在通过取消标志 identity 识别
  重映射后的注册）；远端 JPEG 改为整文件缓冲读入内存解码，绕开 Windows 网络 mmap 极慢页错误；EXIF 预览
  按方向旋转。

实测（debug 构建日志 / 真实 NAS）：
- `Z:\角色库`（2390 项，无根目录图片）：目录缓存枚举一次 282.7 ms，共享结果后浏览器列表/树不再重复枚举。
- `Z:\角色库\《学园偶像大师》花海佑芽`（146 项）：缓存后枚举 42.8 ms（首次 642 ms），窗口约 1.0–1.5 s 出现。
- `Z:\娃照\模特图`（37 个条目，含 31 MB RAF 与大 JPEG）：窗口约 0.5–0.9 s 出现，`DSCF2822.JPG`（26MP）先显示
  方向正确的 160×120 EXIF 预览，约 0.47–0.63 s 后替换为全图；`II1A5255.jpg`（29.7 MB）最终包约 2.7 s 完整显示。
- 本地与 NAS 的所有路径、格式在 4.2.0 全量单测（siv-core 985+、其余工作区 crate、app 134+）中通过。
