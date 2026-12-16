# 编码器公开测试集

[English](README.md) · [主清单](v1.csv) · [YouTube 补充清单](youtube.csv) · [验收协议](../results/tracks_protocol.md)

仓库只发布清单、制备工具和测量结果。每个片段都要能从公开来源定位。工具不接受私人录像、本地路径、预制裸流或任意 URL。媒体与锁文件留在 Git 忽略的 `target/corpus/public-v1/`。

## 快速复现

在仓库根目录使用 uv 管理的 Python 3.14、curl 和 FFmpeg（回归基线为 7.1.1）。下列命令检查清单，再下载三份原视频，生成并校验六个回归片段。预计需要约 1.7 GB 空间。

```sh
C=crates/wmedia_bench/tools/corpus.py
uv run --no-sync python "$C" check
uv run --no-sync python "$C" sync regression
uv run --no-sync python "$C" verify camera720
```

`sync` 按分组制备，重复运行会复核已有片段。同一来源的同一下载版本只取一次。只有 `sync` 和 `fetch` 联网。更换清单版本时，在子命令前传 `--root PATH` 指向独立目录。

| 分组 | 主清单内容 | 用途 |
|---|---|---|
| regression | Foreman、SuperTux、维基编辑各两档 | 保留[原六个输入](../results/mac_protocol.md)及其验收规则，允许调参 |
| dev | 待加入的独立公开来源 | 日常试算法、扫参数 |
| validation | DOTA2、Euro Truck Simulator 2、Life、Debugging、MountainBike、TreesAndGrass | 比较少量候选方案 |
| test | Minecraft、Witcher 3、Sniper、Spreadsheet、Slides1、WalkingInStreet | 固定发布候选方案后，每版只评估一次 |

回归集已核对源和像素哈希。另 12 个候选来自 [Xiph AOM 归档](https://media.xiph.org/video/aomctc/test_set/)，已核对 Y4M 文件头，尚待完整制备和冻结。它们共约 4.85 GB，另需约 4.48 GB 解码空间。每段 120 帧，用于短片对比。持续码率控制另选 [10–30 秒公开直播画面](../results/native_inputs.md)。

先按原作品分组，再选片。跨站转载、重复编码、不同时间窗和几何变换都沿用原 `group_id` 和 `split`，三个编码模式共用分组。工具检查来源 ID 和重复哈希，剪辑版仍需人工核对。调参用过的验证来源下一版转入开发集。测试成绩一旦影响决策，该作品退出后续留出集。变体不增加独立样本数，逐片报告，原生、变换、平台转码分开统计。跑分前固定清单、编码器提交、配置与对照版本。

## CSV 字段

| 字段 | 约定 |
|---|---|
| `clip_id`、`group_id`、`split` | 唯一片段名、原作品名、用途分组 |
| `category`、`tags` | 主类为 game、camera、screen、animation、cgi、avatar、composite 或 synthetic。标签可留空，用分号分隔，如 `hud;text`。仅用于分析 |
| `provider`、`source_id` | 按下表配对，脚本校验并构造固定站点地址 |
| `format_id`、`license` | 仅 YouTube 必填单一数字版本号。许可填来源声明的标识，未确认填 `unknown` |
| `start_time_ms`、`frame_count` | 起始毫秒、连续帧数。首帧序号为起始秒数乘采样帧率后向上取整，帧数不足则拒绝 |
| `sample_fps`、`fps` | 前者留空时严格匹配原生帧率。显式填写时先按指定帧率重采样，再取片。后者为编码器回放帧率。均支持 `60000/1001` |
| `crop`、`rotate`、`scale` | 先按源图左上角裁剪 `x:y:宽:高`（可空，四项均为偶数），再顺时针旋转 0、90、180 或 270 度，最后按目标尺寸缩放。算法为 none、lanczos、bilinear 或 bicubic |
| `width`、`height`、`pixel_format` | 最终编码输入宽、高和像素格式。当前要求逐行 yuv420p、宽高为正偶数。关闭自动旋转，`scale=none` 时必须与变换后尺寸一致 |
| `source_sha256`、`pixel_sha256` | 完整下载文件和最终所有紧密排列的 Y、U、V 帧字节的 SHA-256。草稿可空，冻结时都要有 |

例如从 1920×1080 画面取中间 1280×720，再生成竖屏小图，填 `crop=320:180:1280:720`、`rotate=90`、`scale=lanczos`、`width=360`、`height=640`。保留原作品分组，使用新片段名，清空新片段的像素哈希后重新制备。样例用途包括检查字幕边缘、竖屏运动和非整宏块尺寸。

| provider | source_id 示例 |
|---|---|
| xiph | `foreman_cif.y4m` 或 `twitch/CSGO.y4m` |
| wikimedia | Commons 原始文件名，如 [SuperTux_level_1_all_coins_run.webm](https://commons.wikimedia.org/wiki/File:SuperTux_level_1_all_coins_run.webm) 或 [Editing_a_table_using_the_visual_editor.webm](https://commons.wikimedia.org/wiki/File:Editing_a_table_using_the_visual_editor.webm) |
| aom | `b1_syn/DOTA2_1920x1080_60_8bit_420.y4m` 等归档相对路径 |
| youtube | 11 位视频 ID，如 `HiV4mL3h-eg` |

遵守来源许可和[平台条款](https://www.youtube.com/static?template=terms)。YouTube 补充清单需另装 yt-dlp，仅在获授权时使用。用 `--manifest crates/wmedia_bench/datasets/youtube.csv` 选择。四个片段保留历史像素哈希，候选版本号待下载核验。平台版本变化导致哈希不符时应另建版本。

## 制备与冻结

```sh
uv run --no-sync python "$C" fetch aom-dota2
uv run --no-sync python "$C" prepare aom-dota2
# 完成主清单所有分组的制备后再冻结
uv run --no-sync python "$C" freeze target/corpus/frozen.csv
uv run --no-sync python "$C" --manifest target/corpus/frozen.csv check --frozen
uv run --no-sync python "$C" --manifest target/corpus/frozen.csv verify aom-dota2
```

`prepare` 从下载缓存读取，生成 `clips/CLIP/CLIP.yuv` 和 `lock.json`。锁文件记录制备参数、哈希、时间基、颜色信息和 FFmpeg 版本。时间戳允许 1 毫秒与四分之一帧中较小的误差。`freeze` 复核全部片段并创建新 CSV，评审后再提交。`check --frozen` 检查清单完整性，跑分前用 `verify` 校验实际像素。

[tracks.py](../results/native_inputs.md#measuring-supplemental-inputs) 当前接受至少 41 帧、30 或 60 Hz 的输入。`--format` 适用于 Live 和 Recording。ZeroLatency 沿用原六个回归输入，省略 `--format`。
