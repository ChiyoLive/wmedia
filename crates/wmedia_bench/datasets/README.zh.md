# 编码器公开测试集

[English](README.md) · [原始清单](wmedia-bench.csv) · [生成的锁文件](wmedia-bench.lock.csv) · [验收协议](../research/protocols/tracks_protocol.md)

只编辑原始清单。以主集为例，维护者用 `process` 从 `wmedia-bench.csv` 生成同目录的 `wmedia-bench.lock.csv`，两个文件一起评审和提交。前者描述选片与制备规则，后者保留全部 21 列并追加 18 列实测数据。版本由 Git 管理。仓库不收录视频、私有录像、本地路径或任意下载 URL。

## 使用已有锁文件

在仓库根目录使用 uv 管理的 Python 3.14，脚本只用标准库。`check` 和 `report` 都能离线运行，不需要缓存。制备需要系统的 FFmpeg 和 curl，YouTube 另需 yt-dlp。首次下载前请确认来源许可和[平台条款](https://www.youtube.com/static?template=terms)。

```sh
C=crates/wmedia_bench/tools/corpus.py
uv run --no-sync python "$C" check
uv run --no-sync python "$C" report --split validation
# 只下载原来的三个公开源，制备六个 60 Hz 回归片段
uv run --no-sync python "$C" sync --split regression --provider xiph --provider wikimedia
uv run --no-sync python "$C" verify --clip camera720
# 下载前离线查看两个长片段
uv run --no-sync python "$C" report --clip shaka-apex --clip shaka-driving
```

- 默认使用本目录的两个文件。也可在子命令后传自定义清单路径，消费命令可直接传 `path/name.lock.csv`，旁边须有 `name.csv`。脚本先核对整份清单和锁文件，拒绝缺行、旧参数、旧分析版本和跨集合泄漏。
- 支持 `--split`、`--provider`、`--source-quality`、`--category`、`--content-id` 和 `--clip`。同一条件可重复，取并集，不同条件取交集。省略条件会选择全部片段，包括 YouTube 长录像。即使只取几秒，首次也需下载完整视频流，建议先用 `report` 检查选片。
- `sync` 下载缺少的版本，制备缺少的输入，检查源与像素哈希。相同下载版本跨片段共用。只有 `sync` 和 `process` 会联网。`verify` 离线复核本机的源文件及最终像素。哈希不符就停止，不会更新锁文件。
- `process`、`sync` 和 `verify` 优先使用 `--root PATH`，其次读取环境变量 `WMEDIA_CORPUS_DIR`，未设置或为空时使用 `~/.cache/wmedia/corpus/`。默认缓存可在不同工作区间共享，`cargo clean` 不会清除它。原视频在 `sources/`，制备结果在 `clips/<pixel_sha256>/<clip_id>.yuv`。
- 切换目录不会自动迁移文件。要复用旧缓存，可将 `target/corpus/public-v1/` 下的 `sources/` 和 `clips/` 一起复制到新目录，或用 `--root target/corpus/public-v1` 继续使用原目录。

当前锁定 45 个片段，覆盖 40 个独立作品。完整同步约需 19.3 GB 源文件空间和 21.8 GB 制备空间。

### 运动场景补充开发集

主集已有多段平台转码素材。另用独立的[清单](motion-dev.csv)与[锁文件](motion-dev.lock.csv)记录 4 段 [Xiph 公开序列](https://media.xiph.org/video/derf/)，各取原尺寸、原帧率的 120 帧，覆盖 25 和 50 Hz 下的摇镜树叶、运动细节、人群和水花。Crowd Run 与 Ducks 属于同一 SVT 作品，合计按 3 个独立作品统计。使用前请核对 [SVT 条款第 2 节](https://media.xiph.org/video/derf/vqeg.its.bldrdoc.gov/HDTV/SVT_MultiFormat/SVT_MultiFormat_v10.pdf)和各来源的许可，未明确的许可保留为未知。

先选定候选方案再测这批素材，结果单列为开发证据，冻结评测分母不变。工具每次只校验一对清单和锁文件，跨清单的作品重叠需另外核对。

```sh
B=crates/wmedia_bench
M="$B/datasets/motion-dev.csv"
uv run --no-sync python "$B/tools/corpus.py" check "$M"
uv run --no-sync python "$B/tools/corpus.py" sync "$M" --split dev
uv run --no-sync python "$B/tools/corpus.py" verify "$M" --split dev
```

给 `tracks.py`、`confirm.py` 和 `scorecard.py` 传入 `--manifest "$M" --split dev`。如使用自定义缓存，制备和两种跑分命令都需传入相同的 `--root`。把双方的质量输出存为 `MODE-dev.csv`，标准错误存为 `MODE-dev.log`。在独立目录下用 `join_quality.py "$R" --manifest "$M" --mode "$MODE"` 汇总这 4 条素材。运动集只包含开发素材，使用单独测得的对照结果。

### 连续多 GOP 开发集

[清单](gop-dev.csv)和[锁文件](gop-dev.lock.csv)从已有开发集的 7 个源视频各取约 16 秒连续画面，与原片段不重叠。每段至少覆盖 8 个直播周期或 4 个录制周期，只在开始时启动编码器、末尾排空一次。共增加 5,200 帧，没有新增独立作品。与主清单 31 段、运动集 4 段分别报告。

| 原始帧率 | 每段帧数 | 片段 |
|---|---:|---|
| 60 | 960 | cdef-dance-long、freedoom-long、mini-metro-long、shaka-apex-long |
| 30 | 480 | ileheart-milk-crown-long |
| 30000/1001 | 480 | quizknock-long |
| 25 | 400 | omuomu-long |

沿用上方运动集的命令，将 `M` 设为 `"$B/datasets/gop-dev.csv"`，结果写到新目录。使用原缓存即可复用已校验的源视频。帧数、裁剪和帧率由锁文件提供。Live 延迟探测也要传入 `--manifest "$M" --split dev`。详见[关键帧间隔规则](../research/protocols/tracks_protocol.md#keyframe-intervals)。

### 动画与桌面开发复核

独立的[清单](animation-screen-dev.csv)和[锁文件](animation-screen-dev.lock.csv)记录两段新的 AOM 素材。先锁定候选参数，再用这两段做一次对照。沿用上述流程，设置 `M="$B/datasets/animation-screen-dev.csv"` 并使用独立的输出目录。两段均截取开头 120 帧，保留原始 1920×1080 分辨率和帧率，不做裁剪。单列各段结果，看过结果后按开发数据处理。仓库仅分发元数据。

- [Glass Half](https://media.xiph.org/video/aomctc/test_set/b1_syn/GlassHalf_1920x1080p_24p_8bit_420_Copyright.txt)，作者 Ton Roosendaal，© Blender Cloud，24 fps，[CC BY 4.0](https://creativecommons.org/licenses/by/4.0/)。
- [Scene Composition 1](https://media.xiph.org/video/aomctc/test_set/b2_scc/SceneComposition_1.txt)，© Yu-Chen Sun，15 fps，[CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/)。

### 实拍开发复核

独立的[清单](camera-dev.csv)和[锁文件](camera-dev.lock.csv)新增 4 段来自不同作品的 AOM 实拍素材。沿用运动集流程，设置 `M="$B/datasets/camera-dev.csv"` 并使用新的输出目录。每段取开头 120 帧，保留原始分辨率和帧率。先冻结候选配置再看结果，与运动集、长窗口分开报告，此后按开发数据处理。仓库仅分发元数据。

- [Kristen and Sara](https://media.xiph.org/video/aomctc/test_set/a3_720p/KristenAndSara_1280x720_60_Copyright.txt)，作者 Vidyo，720p60，公有领域。
- [Motorcycle](https://media.xiph.org/video/aomctc/test_set/a2_2k/Motorcycle_1920x1080_30fps_8bit_Copyright.txt)，作者 Neil Birkbeck，1080p30，[CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/)。
- [Riverbed](https://media.xiph.org/video/aomctc/test_set/a2_2k/Riverbed_1920x1080p25_Copyright.txt)，来源 Taurus Media Technik，1080p25。来源说明列为无版权和使用限制。
- [World Cup](https://media.xiph.org/video/aomctc/test_set/a2_2k/WorldCup_1920x1080_30p_Copyright.txt)，作者 James Leslie Skinner，1080p30，[CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/)。来源说明两次标明 BY-SA，所附链接却指向 BY。这里按注明的 BY-SA 记录。

## 选片与隔离

[冻结评测](../research/mac/acceptance.md#what-the-held-out-set-showed)已使用 8 条验证素材对比 ZeroLatency 和 Live。复核时请使用存档数据，后续实验的媒体操作限定在 `--split dev` 或 `--split regression`。6 条最终测试素材继续封存，等 Recording 迭代完成后再开启。

| 分组 | 内容 | 用途 |
|---|---|---|
| regression | Foreman、SuperTux、维基编辑各两档，另有两个 YouTube 作品各两档 | 允许调参，保留[原六个输入的验收规则](../research/protocols/regression_inputs.md)，平台转码单独报告 |
| dev | 游戏、动画、真人节目、主播合成和虚拟主播 | 试算法和扫参数 |
| validation | DOTA2、Euro Truck Simulator 2、Life、Debugging、MountainBike、TreesAndGrass、星之翼、Pukey Goddess Shot Trick | 比较少量候选方案 |
| test | Minecraft、Witcher 3、Sniper、Spreadsheet、Slides1、WalkingInStreet | 固定发布候选方案后，每版只评估一次 |

先分作品，再选录像和时间窗。三个编码模式共用分组。一个 `content_id` 只能进入一个 `split`，如不同作者的 Minecraft 录像都使用 `minecraft`。一次录制或原视频用一个 `group_id`，包括跨站转载、重编码、不同时间窗、裁剪和分辨率变体。每个具体测量使用不同的 `clip_id`。脚本检查 ID 和相同哈希，作品关联与剪辑版仍需人工核对。

变体不增加独立来源数。原生、变换、平台转码逐片分开报告。看过测试成绩并据此调参的作品退出后续留出集。制备和内容分析不运行被测编码器。[候选调查](../research/protocols/source_shortlist.md)记录最初提案，实际选段以已锁定的清单为准。

### 片段长度

按测量目的选长度。`split` 决定能否用于调参，和长度无关。

- 固定回归和快速筛选保留 120 帧。60 fps 下为 2 秒，30 fps 下为 4 秒。AOM 短序列也保留原窗口，不用循环或补帧延长。
- 持续码率控制使用 [10–30 秒连续直播画面](../research/protocols/public_inputs.md)。主清单的长片段取 600 帧，60 fps 下为 10 秒，30 fps 下为 20 秒。用 `--frames 600` 一次送完，启动和排空各计一次。更长的场景切换或码率阶跃实验可以另取长窗，沿用同一作品的分组。
- 编码和测量沿用锁定的回放帧率。`omuomu` 使用 `--format 1280x720@25`，`ikiru` 和 `quizknock` 使用 `--format 1920x1080@30000/1001`。不同帧率和时长分开报告。

600 帧的开发片段覆盖驾驶和 Apex 直播剪辑（`shaka-driving`、`shaka-apex`）、虚拟主播游戏合成（`requiem`）和低运动杂谈（`ohka-art`）。前两段由同一位主播录制，均留在开发集。`pukey-goddess` 留作验证，使用不同的主播和画面布局。

## 维护原始清单

| 字段 | 约定 |
|---|---|
| `clip_id`、`group_id`、`content_id`、`split` | 片段、录制、作品、分组。ID 使用小写字母、数字、短横线或下划线 |
| `category`、`tags` | 主类为 game、camera、screen、animation、cgi、avatar、composite 或 synthetic。可选标签用分号分隔，如 `hud;text`，仅用于分析 |
| `provider`、`source_id`、`format_id` | 按下表指定来源，只有 YouTube 必填单一数字版本号 |
| `license`、`source_quality` | 来源许可标识，未确认填 `unknown`。按压缩历史标注质量，详见下文 |
| `start_time_ms`、`frame_count` | 起始毫秒和连续帧数。原生取帧以视频第一帧为时间原点，忽略音轨提前量。首帧序号为起始秒数乘采样帧率后向上取整，帧数不足则拒绝 |
| `sample_fps`、`fps` | 前者留空时严格匹配原生帧率。显式填写时先按指定帧率重采样再取片。后者为编码回放帧率。均支持有理数 |
| `crop`、`rotate`、`scale` | 按源图左上角裁剪 `x:y:宽:高`（可空，四项均为偶数），再顺时针旋转 0、90、180 或 270 度，最后按目标尺寸缩放。算法为 none、lanczos、bilinear 或 bicubic |
| `width`、`height`、`pixel_format` | 最终编码输入。逐行 yuv420p，宽高均为至少 4 的偶数。关闭自动旋转，`scale=none` 时尺寸须与变换后相同 |

`source_quality` 可选 `original`（确认未有损压缩）、`lossless`（确认无损保留原像素）、`lossy`（已知有损编码）、`platform`（平台转码）、`unknown`（无法确认）。不能只凭 Y4M 扩展名推断压缩历史。

| provider | source_id 示例 |
|---|---|
| xiph | `foreman_cif.y4m` 或 `twitch/CSGO.y4m` |
| wikimedia | Commons 原始文件名，如 [SuperTux_level_1_all_coins_run.webm](https://commons.wikimedia.org/wiki/File:SuperTux_level_1_all_coins_run.webm) 或 [Editing_a_table_using_the_visual_editor.webm](https://commons.wikimedia.org/wiki/File:Editing_a_table_using_the_visual_editor.webm) |
| aom | [归档](https://media.xiph.org/video/aomctc/test_set/)相对路径，如 `b1_syn/DOTA2_1920x1080_60_8bit_420.y4m` |
| youtube | 11 位视频 ID，如 `HiV4mL3h-eg` |

## 更新锁文件

维护者还需 ffprobe。当前分析基线为 FFmpeg 7.1.1。时间戳误差上限为 1 毫秒与四分之一帧中较小的值。

```sh
# 修改或新增片段，保留其余完全匹配的锁定行
uv run --no-sync python "$C" process --clip camera720
# 首次建库或升级分析版本时完整生成
uv run --no-sync python "$C" process
uv run --no-sync python "$C" check
```

只有 `process` 写锁文件。它复用源缓存，重新解码并分析选中片段。全部行校验通过后才原子替换文件。评审时核对来源、哈希变化和分组，禁止手动填写分析值。

| 生成字段 | 计算方式 |
|---|---|
| `source_sha256`、`pixel_sha256` | 完整下载文件和最终所有帧紧密排列的 Y、U、V 字节的 SHA-256 |
| `source_width`、`source_height`、`source_fps`、`source_codec`、`source_pixel_format`、`source_bitrate` | ffprobe 第一条视频流的原始尺寸、平均帧率、编码、像素格式和比特率（bit/s，未知留空） |
| `si_mean`、`si_p95`、`ti_mean`、`ti_p95` | FFmpeg siti 逐帧值的均值和最近秩 P95。TI 排除首帧。单帧时 TI 与重复率为零 |
| `edge_density` | 亮度平面 Sobel 响应至少为 64 的像素占比 |
| `duplicate_frame_ratio`、`scene_cut_count` | 三平面逐字节相同的相邻帧对占比，及 FFmpeg scdet 阈值 10 检出的切镜数 |
| `luma_mean`、`luma_stddev` | 全部帧亮度样本的均值及总体标准差 |
| `analysis_version` | 当前为 1，分析定义变化时递增并全量重建 |

内容特征均针对最终编码输入，按原始亮度码值分析，不扩展范围。SI/TI 参考 [ITU-T P.910](https://www.itu.int/epublications/publication/itu-t-p-910-2023-10-subjective-video-quality-assessment-methods-for-multimedia-applications)，采用 [FFmpeg 滤镜](https://ffmpeg.org/ffmpeg-filters.html#siti)的实现，仅用于选片，跨尺寸或帧率应分开解读。

[tracks.py](../research/protocols/public_inputs.md#measuring-supplemental-inputs) 要求至少 41 帧。三个模式均支持 `--format 宽x高@帧率`，帧率传整数或精确分数，`--frames` 传锁定的帧数。ZeroLatency 的原六个回归输入仍可省略 `--format`。其他尺寸或帧率需要重新编译支持原生规格的 OpenH264 对照程序。

[整组开发集复测](../research/mac/acceptance.md#history)可直接传 `--split dev`，省去逐条指定文件、尺寸、帧率和帧数。驱动会核对清单和锁文件，逐条校验已制备像素的哈希，再使用锁定的帧率和帧数。这个命令不会下载素材。自定义缓存目录沿用 `--root` 或 `WMEDIA_CORPUS_DIR`。加上 `--keep-going` 可在单个测量点失败后继续，错误记录在标准错误流中，整组结束时返回非零退出码。

```sh
uv run python crates/wmedia_bench/tools/tracks.py live quality --split dev --tools aq-tree-b-rdo-angles --keep-going > live.csv 2> live.log
```
