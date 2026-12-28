# 公开测试集

[English](README.md) · [原始清单](av.enc.csv) · [生成的锁文件](av.enc.lock.csv) · [编码后的码流](#编码后的码流) · [验收协议](../research/video/enc/protocols/tracks_protocol.md)

按被测程序收到的输入选择清单。三类输入都可以包含画面和声音。

| 文件 | 内容 | 脚本 |
|---|---|---|
| `av.enc.csv`、`av.enc.lock.csv` | 素材片段，编码器的输入 | `tools/common/corpus.py` |
| `av.dec.csv`、`av.dec.lock.csv` | 编码后的码流，解码器的输入 | `tools/common/streams.py` |
| `av.file.csv`、`av.file.lock.csv` | [完整媒体文件](#完整媒体文件)，用于探测、定位和播放 | `tools/common/files.py` |

三组表遵守同样的规则。

- **原始清单 `*.csv` 由人手写。** 只写数据从哪里来、打什么标签，别的都不写。
- **锁文件 `*.lock.csv` 由脚本生成。** 凡是能算出来的都放在这里，例如哈希和帧数。不要手工修改。用 `process` 生成，两个文件一起评审和提交。
- **任何人只凭原始清单和脚本就能制备数据。** 每一行都写明自己的来源，而且任何人都能从互联网下载。不要指向本地文件或另一张表里的某一行，也不要加入只有自己才能做出来的数据，例如自己编码的码流。
- **来源用 provider 和 ID 表示，不写 URL。** 脚本据此拼出地址。要用新的网站，先把它加进 `tools/common/corpus_manifest.py` 的 provider 列表。
- **每类输入一组表。** 片段加进 `av.enc.csv`，码流加进 `av.dec.csv`，完整文件加进 `av.file.csv`。不要按主题、平台或实验另开 CSV。

版本由 Git 管理。仓库不收录视频、私有录像和本地路径。

下面几节讲素材片段，[编码后的码流](#编码后的码流)另有一节。素材的原始清单有 22 列，锁文件保留全部 22 列并追加 22 列实测数据。一个片段可以同时有画面和声音，由 [`media`](#画面与声音) 列说明片段用于哪类测试。只想测其中几段时，[在运行时挑选](#运行时挑选片段)。

## 使用已有锁文件

在仓库根目录使用 uv 管理的 Python 3.14，脚本只用标准库。`check` 和 `report` 都能离线运行，不需要缓存。制备需要系统的 FFmpeg 和 curl，YouTube 另需 yt-dlp。首次下载前请确认来源许可和[平台条款](https://www.youtube.com/static?template=terms)。

```sh
C=crates/wmedia_bench/tools/common/corpus.py
uv run --no-sync python "$C" check
uv run --no-sync python "$C" report --split validation
# 只下载原来的三个公开源，制备六个 60 Hz 回归片段
uv run --no-sync python "$C" sync --split regression --provider xiph --provider wikimedia
uv run --no-sync python "$C" verify --clip camera720
# 下载前离线查看两个长片段
uv run --no-sync python "$C" report --clip shaka-apex --clip shaka-driving
```

- 默认使用本目录的两个文件。本地试验时也可在子命令后传自定义清单路径，消费命令可直接传 `path/name.lock.csv`，旁边须有 `name.csv`。脚本先核对整份清单和锁文件，拒绝缺行、旧参数、旧分析版本和跨集合泄漏。
- 支持 `--split`、`--media`、`--provider`、`--source-quality`、`--category`、`--content-id` 和 `--clip`。同一条件可重复，取并集，不同条件取交集。`--media video` 和 `--media audio` 都包含标为 `both` 的片段，这个选项只能写一次。省略条件会选择全部片段，包括 YouTube 长录像。即使只取几秒，首次也需下载完整视频流，建议先用 `report` 检查选片。
- `sync` 下载缺少的版本，制备缺少的输入，检查源与像素哈希。相同下载版本跨片段共用。只有 `sync` 和 `process` 会联网。`verify` 离线复核本机的源文件及最终像素。哈希不符就停止，不会更新锁文件。
- `process`、`sync` 和 `verify` 优先使用 `--root PATH`，其次读取环境变量 `WMEDIA_CORPUS_DIR`，未设置或为空时使用 `~/.cache/wmedia/corpus/`。默认缓存可在不同工作区间共享，`cargo clean` 不会清除它。原视频在 `sources/`，制备结果在 `clips/<pixel_sha256>/<clip_id>.yuv` 或 `clips/<audio_sha256>/<clip_id>.f32`。
- 切换目录不会自动迁移文件。要复用旧缓存，可将 `target/corpus/public-v1/` 下的 `sources/` 和 `clips/` 一起复制到新目录，或用 `--root target/corpus/public-v1` 继续使用原目录。

当前锁定 115 个片段，覆盖 90 个独立作品，其中 104 个有画面，11 个只有声音。完整同步约需 41 GB 源文件空间和 88 GB 制备空间，只同步声音约需 0.5 GB。

## 画面与声音

| `media` | 制备结果 | 使用者 |
|---|---|---|
| `video` | yuv420p 画面 | 视频工具 |
| `audio` | 48 kHz 立体声交错 32 位浮点 | [tools/audio](../tools/audio/enc/) |
| `both` | 两种文件都有，对应同一段时间 | 两类工具，以及音画同步测试 |

- 视频工具跳过 `audio` 片段，音频工具跳过 `video` 片段。测同步的工具只取 `both`。
- `audio` 片段的 `sample_fps`、`crop`、`rotate`、`scale`、`width`、`height`、`fps` 和 `pixel_format` 留空。`frame_count` 按 48 kHz 计每声道样本数，20 秒就是 `960000`。
- `both` 片段的 `start_time_ms` 和 `frame_count` 仍按视频理解。不管文件里哪条流先开始，第一个样本都对应选中的第一帧，开头缺少的声音补静音。`sample_fps` 必须留空。
- 声音取第一条音频流，支持单声道和立体声。单声道会复制到两个声道，每个声道低 3 dB。重采样用整数运算，哈希不受 CPU 影响。已经是 48 kHz 立体声的声音保持原样。
- 测音质需要 `original` 或 `lossless` 来源。只凭 FLAC 格式不能证明无损。如果高频在某处突然截断，常见于 16 kHz 附近，说明它多半由 MP3 或 AAC 转来。`both` 片段的 `source_quality` 描述的是画面。
- 目前还没有音画同步测试，也没有标为 `both` 的片段，规范已经为它们留好位置。

## 编码后的码流

[`av.dec.csv`](av.dec.csv) 列出解码测试用的输入。[`av.dec.lock.csv`](av.dec.lock.csv) 是它的锁文件。下载的文件放在同一个缓存的 `sources/`，制备好的码流放在 `streams/<stream_sha256>.<codec>`。声音的正确输出也放在那里，文件名是 `<output_sha256>.s16` 和 `<mono_sha256>.s16`，AAC 是 `<output_sha256>.s24`。

```sh
S=crates/wmedia_bench/tools/common/streams.py
python3 "$S" check                            # 核对两张表，可离线运行
python3 "$S" sync                             # 制备全部码流，需下载约 6.2 GB
python3 "$S" sync --set conformance --stream AUD_MW_E
python3 "$S" sync --codec h265                 # 只要一种格式，0.8 GB
```

| `set`、`codec` | 内容 | 正确输出 |
|---|---|---|
| `conformance`、`h264` | ITU-T H.264.1 的全部 204 条码流 | 官方附带的画面 |
| `conformance`、`h265` | ITU-T H.265.1 第一版的全部 147 条码流，profile 为 Main 和 Main 10 | FFmpeg 的解码结果，并用官方 MD5 核对 |
| `conformance`、`vp8` | libvpx 测试数据中的 62 条码流 | FFmpeg 用 libvpx 解码的结果，并用每帧的 MD5 核对 |
| `conformance`、`vp9` | libvpx 测试数据中的 314 条码流，包含所有 profile | FFmpeg 的解码结果，并用每帧的 MD5 核对 |
| `conformance`、`av1` | libaom 测试数据中的 242 条码流，profile 为 Main | 同上 |
| `conformance`、`opus` | RFC 8251 的 12 条[测试向量](https://opus-codec.org/testvectors/)，共 330 秒，覆盖所有模式、带宽和帧长，也用来测速 | 测试集附带的采样。立体声和单声道解码器各有一份。各解码器的舍入不同，每个采样允许的误差按 16 位精度计，立体声一级，单声道两级 |
| `conformance`、`aac` | ISO/IEC 14496-26 的 228 条码流：8 至 96 kHz、最多 7.1 声道的 AAC-LC，以及 HE-AAC v1 和 v2 | 官方附带的波形，误差不超过标准的限值。含替代噪声的码流（`al18`、`al19`）比较能量 |
| `speed`、`h264` | 五条 1080p 码流，各 480 帧：动画、10 和 40 Mbps 的实拍、两种游戏 | FFmpeg 的解码结果 |
| `speed`、`h265` | 同一段实拍的三条码流，各 480 帧：1080p 8 位 10 Mbps、1080p 10 位 40 Mbps、4K 10 位 120 Mbps | FFmpeg 的解码结果 |
| `speed`、`vp8` | 两条 8 位游戏码流，各 480 帧，分别为 1920×1080 和 1280×716 | FFmpeg 调用 libvpx 的解码结果 |
| `speed`、`vp9` | 两条 1080p 8 位码流，一条游戏 480 帧，一条实拍 263 帧、41 Mbps | FFmpeg 调用 libvpx 的解码结果 |
| `speed`、`av1` | 三条码流，各 480 帧：同一段素材的 10 位 1080p 10 Mbps 和 4K 40 Mbps，以及一段实拍的 1080p 8 位 4 Mbps | FFmpeg 的解码结果 |
| `speed`、`aac` | 另外四条 ISO 码流，即 5.1 声道的 AAC-LC，以及立体声、5.1 声道和 v2 的 HE-AAC，再加两段游戏录像各 60 秒的声音 | 官方附带的波形。录像在每次检查时与 FFmpeg 的解码结果比较，`minetest-aac-44k` 比较能量 |

`train-40m` 取自 [RN5004](https://commons.wikimedia.org/wiki/File:RN5004.webm)，作者 よこくさ，[CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/)。`manuscript-4m` 取自 [A Rare Glimpse At The NYPL's Sylvia Plath Treasures](https://commons.wikimedia.org/wiki/File:A_Rare_Glimpse_At_The_NYPL%27s_Sylvia_Plath_Treasures.webm)，作者 Gothamist，[CC BY 3.0](https://creativecommons.org/licenses/by/3.0/)。

三条游戏码流沿用开发集的源文件。从定位时间之前最近的关键帧开始，把原始视频包复制到 IVF 中，保留原始尺寸。片段可能与编码器开发素材重叠，不能作为独立验证的依据。

| 名称 | 来源 | 定位时间 | 许可 |
|---|---|---:|---|
| `freedoom-vp8` | [CapoFantasma97 录制的 Freedoom](https://commons.wikimedia.org/wiki/File:Freedoom_-_Short_gameplay.webm) | 19 秒 | CC BY-SA 4.0 |
| `mini-metro-vp8` | [Dinosaur Polo Club 的 Mini Metro](https://commons.wikimedia.org/wiki/File:Mini_Metro-_Three_minutes_on_Hong_Kong.webm) | 83 秒 | CC BY 3.0 |
| `zero-ad-vp9` | [PantheraLeo1359531 录制的 0 A.D.](https://commons.wikimedia.org/wiki/File:0_A.D._-_Gameplay-Test_15052019_Full-HD.webm) | 30 秒 | CC BY-SA 4.0 |

下表列出原始清单的字段。

| 字段 | 含义 |
|---|---|
| `stream_id` | 唯一名称。一致性码流沿用官方名称 |
| `set` | `conformance` 检查正确性，`speed` 还用于测速 |
| `codec` | `h264`、`h265`、`vp8`、`vp9`、`av1`、`aac` 或 `opus`。VP8、VP9 和 AV1 保存为 IVF 文件，Opus 保持测试集的格式，每个包前面有长度和区间编码器的最终状态。AAC 依次保存 AudioSpecificConfig 和各个包，每项前面有 32 位大端序的长度。也用来区分画面和声音 |
| `needs` | 解码器可以不支持的特性，例如 `picture_size` 表示显卡不接受、但软件可以解码的尺寸，这时必须明确拒绝。其他码流都必须逐位一致 |
| `provider`、`source_id`、`format_id`、`license` | 来源，写法和[素材](#维护原始清单)相同 |
| `members` | 只用于 zip 或 tar.gz 压缩包。先写其中码流的文件名，如果附带正确输出，再用竖线隔开写它的文件名。这个文件可以是画面，也可以是写有画面 MD5 的文本。Opus 需要两个，分别对应立体声和单声道解码器。AAC 按我们解码器的声道顺序写出各声道的波形文件，ISO 测试集的波形在另一个压缩包 `referencesWav.zip` 中 |
| `start_time_ms`、`frame_count` | 只在取来源的一段时填写。从这个时间或之前最近的关键帧开始，取这么多帧，声音则是这么多个包。直接复制数据包，不重新编码 |

尺寸、profile 和像素格式不写进表里，码流自己会说明。锁文件的其余各列由 `process` 测出：

| 生成的字段 | 计算方法 |
|---|---|
| `frames` | ffprobe 解出的帧数。IVF 使用指定的 FFmpeg 解码器统计显示帧，以正确处理隐藏帧和额外空间层。声音为正确输出每个声道的采样数。截取的 AAC 片段按每个包 1024 个采样计算。FFmpeg 也不支持时留空 |
| `stream_sha256` | 制备好的码流的 SHA-256 |
| `output_sha256` | 正确解码结果的 SHA-256。视频按输出顺序覆盖所有画面的可见部分，Opus 是 16 位立体声，AAC 是 24 位、所有声道交错。绝不用我们自己的解码器计算。官方只给 MD5 时，由 FFmpeg 解码，画面的 MD5 与官方不一致则 `process` 失败。官方没有附画面时留空，只有填了 `needs` 的码流才允许留空。AAC 文件的片段也留空，每次检查时由 FFmpeg 解码，因为它的浮点结果在不同机器上略有差别 |
| `mono_sha256` | 只用于 Opus。单声道解码器正确结果的 SHA-256。文件同样有两个声道，比较时取平均。某个声道反相时，它不等于立体声结果的平均 |

添加码流时，先写好这一行，再运行 `process --stream NAME`。需要 FFmpeg 和 ffprobe，锁文件里的其他行保持不变。新格式继续用这两张表，填写相应的 `codec`。

## 完整媒体文件

读端收到的字节必须与**完整原文件**一致，包括标签、封面、填充、编辑列表、索引和所有轨道。一行对应一个文件。允许解出公开压缩包中的一个成员。禁止拼接、截取、归一化、重采样、转码或重新封装。更换扩展名或跳转目标时仍使用同一行。短边界用例、使用同一组包的不同容器和损坏文件在测试中生成，构造方法和预期结果与测试代码放在一起。

### 文件原始清单 v1

使用 UTF-8 CSV，表头如下。

```csv
file_id,group_id,content_id,split,provider,source_id,format_id,member,license,tags
```

| 字段 | 含义 |
|---|---|
| `file_id` | 稳定且唯一。ID 和标签使用小写字母、数字、下划线和连字符，首字符为字母或数字。 |
| `group_id`、`content_id` | 前者标识同一录制及其所有版本，后者标识作品。来源相同时沿用[片段清单](#维护原始清单)的分组和集合。 |
| `split` | `dev` 开发，`regression` 已知问题回归。日常测量不开放 `validation` 和 `test`，直接点名也不允许。 |
| `provider`、`source_id`、`format_id`、`member` | 使用已注册的提供方，不用的字段留空。压缩包成员名必须能唯一确定一个完整文件。 |
| `license`、`tags` | 许可标识或 `unknown`。可选标签用分号分隔，不能重复。`cover` 等标签仅用于筛选，不决定验收结论。 |

筛选前先核对整份清单与锁文件。一组录制只能属于一个作品，一个作品只能属于一个集合。与片段锁文件交叉检查来源和完整文件哈希。同一压缩包的不同成员共享 URL，检查时要区分成员。文件表内拒绝重复文件。码流表没有作品 ID 和集合，尽量按共同来源和哈希检查，相关的不同编码还要人工复核。复用公开向量或已有录制不能作为独立留出验证。

### 文件锁清单 v1

保留原始清单各列，按下表顺序追加字段。测量含义改变时递增分析版本。时间用整数刻度或约分后的有理数秒。未知值在 CSV 中留空，在 JSON 中写 `null`，不填零。

| 字段 | 含义 |
|---|---|
| `file_sha256`、`file_bytes` | 完整输入的 SHA-256 和字节数，压缩包取解出后的文件。 |
| `container`、`media` | 按内容识别，例如 M4A 属于 MP4。按有时间线的轨道分为 `audio`、`video` 和 `both`。 |
| `audio_tracks`、`video_tracks`、`other_tracks`、`attachments` | 每条流只计一次，包括 wmedia 暂时不能播放的格式。封面和附件流计入最后一列。 |
| `start`、`duration`、`index` | 探测工具观察到的起点和时长，单位为秒。能独立确认时记录索引类型。存在索引不代表能准确定位，探测时长也不能证明有效采样数。 |
| `tracks_json` | 有序流数组。记录类型、编码、流序号、可知的容器轨道 ID、档次、时基、整数起点和时长、语言及默认标记。声音另存采样率、声道数、布局和已知位深。探测结果可能与编码核心、实际 PCM 不同。 |
| `reference_json` | 按流序号保存独立核验依据。无损音频记录每声道采样帧数、表示方式和按源采样率及声道顺序交错的采样哈希。缺少可靠参考时不写相应检查。 |
| `analysis_version` | 当前为 `1`。JSON 键排序，使用紧凑分隔符，禁止非有限数。 |

**验收。** 支持情况、错误、请求范围、首个有效 PCM、扫描、定位、内存和速度写入结果。各轨独立检查。无损音频按转换为分平面 f32 后的样本比较。有损音频使用官方向量或已知标记位置及对应编码的容差。禁止用被测解码器输出生成永久参考。另用同一解码器的顺序播放结果核对随机定位、重播和不同大小的读取窗口。按每声道采样帧计数。在输出时钟上按左闭右开区间求解码块、有效范围与目标位置的交集。不能按估算时长截尾。缺失参考的检查单列，不计为通过。

只在显式制备时下载，使用现有[缓存](#使用已有锁文件)，复用编码或解码测试已下载的源文件。计时前核对每个入选文件的大小和哈希。离线查表无需媒体。

首批开发集有 20 个纯音频、2 个含音轨的 MP4（其中一个音轨延迟开始）和 1 个纯视频 WebM，共 23 个文件、33,664,661 字节。4 个文件含附图。素材来自 [Mozilla](https://github.com/mozilla/gecko-dev/tree/5836a062726f715fda621338a17b51aff30d0a8c/dom/media/test)、[Web Platform Tests](https://github.com/web-platform-tests/wpt/tree/4ad746aa56904f76f7ae069c404c66de1e30564d/media)、[三段音效和署名](https://github.com/ArtskydJ/test-audio#credits)、[Martijn van Beurden 的 FLAC 测试集](https://github.com/ietf-wg-cellar/flac-test-files)、VCSL 和 ISO AAC 测试向量。仓库只收录元数据，分发素材前请逐项核对授权。

```sh
F=crates/wmedia_bench/tools/common/files.py
uv run --no-sync python "$F" check
uv run --no-sync python "$F" report --media both
uv run --no-sync python "$F" sync --split dev --media audio
uv run --no-sync python "$F" verify --file speech-wav --file bipbop-late
```

访问媒体时至少指定一个文件或集合。`--media audio` 和 `--media video` 都包含混合文件，搭配 `--codec` 时要求对应类型的轨道采用该编码。`--media both` 只选混合文件。同一筛选项可重复传入，匹配任一值即可。`sync` 把验证过的源文件硬链接到 `files/<file_sha256>`，无法硬链接时复制。维护者用 `process --file ID` 更新单条记录，用 `process --split dev` 重新生成本组锁文件（FFmpeg 和 ffprobe n9.1-63-g97bfcd7fe3）。无损参考按小端交错 f32 取哈希。按元数据块识别 FLAC 定位表，未知索引留空。

## 运行时挑选片段

准备素材时，`corpus.py` 用 `--clip`，`streams.py` 用 `--stream`。运行 [bench.py](../tools/bench.py) 时，各组件统一用 `--input ID`，可重复传入。原始素材可以选 `--split dev` 或 `--split regression`，编码码流可以选 `--set speed` 或 `--set conformance`。同时给出组和名称时，所有名称都必须属于该组。测量前只校验选中素材的哈希，未指定素材时不会开始测量。日常评测不读取留出集，历史报告无需本地素材。

```sh
B=crates/wmedia_bench
uv run --no-sync python "$B/tools/common/corpus.py" sync --clip shields --clip ducks
python3 "$B/tools/bench.py" video enc h264 quality --mode live --input shields --input ducks
python3 "$B/tools/bench.py" video enc h264 screen --mode live --input shields --input ducks --output target/live-pair
python3 "$B/tools/bench.py" audio enc aac check --input synthetic
```

想按内容挑选，可以先用 `corpus.py report` 加筛选条件列出候选，例如 `--category camera`。写结论时注明测了哪些片段。只有片段相同，两次的通过数才能直接比较。只测一部分不能代表整组通过。

## 编码器公开横评

`comparison` 分组专供 [H.264 编码器横评](../research/video/enc/protocols/encoder_comparison.md)比较冻结版本。调参和产品验收继续用各自的素材。

主表使用维基共享资源上的 28 部独立作品。第一项标签标记场景，共七类，每类四部。每部连续取约 10 秒，保留原生尺寸和帧率，共 8,890 帧。其中 19 段为 1080p，9 段为 720p。18 段来自平台转码，另外 10 段也经过有损编码。画质指标衡量相对这些解码输入的新增损失。另取 `dean-baker-extended`、`wing-it-extended` 两段各 40 秒，与对应短窗不重叠，单独统计跨 GOP 并行效果。

```sh
C=crates/wmedia_bench/tools/common/corpus.py
uv run --no-sync python "$C" report --split comparison
uv run --no-sync python "$C" sync --split comparison
uv run --no-sync python "$C" verify --split comparison
```

28 个源文件需约 4.4 GB 空间，30 段 I420 需约 26.8 GB。制备时要有 VP8、VP9 和 AV1 软件解码器。详见[作品、署名与许可](../research/video/enc/protocols/encoder_comparison.md#sources)。Git 只收录清单、锁文件和测量结论。

## 部分开发素材说明

### 长片段

名字以 `-long` 结尾的 7 段各取约 16 秒连续画面，每段至少覆盖 8 个直播周期或 4 个录制周期。它们来自开发集中已有短片段的录像，与短片段不重叠。共增加 5,200 帧，没有新增独立作品。编码器只在开始时启动一次，末尾排空一次。详见[关键帧间隔规则](../research/video/enc/protocols/tracks_protocol.md#keyframe-intervals)。

| 原始帧率 | 每段帧数 | 片段 |
|---|---:|---|
| 60 | 960 | cdef-dance-long、freedoom-long、mini-metro-long、shaka-apex-long |
| 30 | 480 | ileheart-milk-crown-long |
| 30000/1001 | 480 | quizknock-long |
| 25 | 400 | omuomu-long |

### 游戏镜头运动

视频开发集从 38 段增至 50 段。新增 12 个窗口覆盖 8 款游戏，其中 3 款为新作品。每段保留原生 1920×1080、60 fps 的连续 600 帧。编码前先分析原始画面的运动并检查预览。同一录像内的窗口互不重叠。回归时逐段检查，评估泛化能力时按 `content_id` 合并同一作品的结果。

| 游戏 | 片段 ID | 观察重点 |
|---|---|---|
| CS:GO | `csgo-turn`、`csgo-hold` | 快速转视角与较稳定的视角，均有固定 HUD |
| 0 A.D. | `zero-ad-pan`、`zero-ad-base` | 拖动地图与相对静止的基地 |
| CarX Street | `carx-drift`、`carx-start` | 第三人称漂移与起步加速 |
| GTA V | `shaka-driving-chase`、`shaka-driving-turn` | 带直播叠层的驾驶与转向 |
| Apex Legends | `shaka-apex-combat` | 战斗、转视角与人像小窗 |
| Freedoom | `freedoom-turn` | 第一人称在走廊中转向 |
| EXVS | `exvs-combat` | 移动目标、粒子和镜头变化 |
| Total War: Pharaoh | `pharaoh-battle` | 镜头横扫战场 |

两个 CS:GO 窗口共用约 11.2 GB 的 [Xiph 录像](https://media.xiph.org/video/derf/twitch/y4m/CSGO.y4m)。请查看[录像与游戏内容的权利说明](https://media.xiph.org/video/derf/twitch/copyright.txt)，清单中整体许可和压缩历史均保留为未知。[Total War 官方演示](https://commons.wikimedia.org/wiki/File:Total_War-_PHARAOH_-_High_Tide_Gameplay_Showcase.webm)使用 [CC BY 3.0](https://creativecommons.org/licenses/by/3.0/)。[CarX Street 录像](https://www.youtube.com/watch?v=YyB8VM0QyWA)取编号 299 的纯视频轨，许可未知。其余 5 款游戏使用开发集已有来源。Git 只保存清单和锁文件。

独立估计水平位移的方法见[运动分析记录](../research/video/enc/common/motion_search.md#game-camera-motion)。锁文件中的 SI 和 TI 不表示位移量。

### 来源与许可

以下素材各取 120 帧，保留原始分辨率和帧率。仓库仅分发元数据。

- Blue Sky、Shields、Crowd Run 和 Ducks 来自 [Xiph 公开序列](https://media.xiph.org/video/derf/)，包含镜头运动和细节。Crowd Run 与 Ducks 属于同一 SVT 作品。使用前请核对 [SVT 条款第 2 节](https://media.xiph.org/video/derf/vqeg.its.bldrdoc.gov/HDTV/SVT_MultiFormat/SVT_MultiFormat_v10.pdf)和各来源的许可，未明确的许可保留为未知。
- [Glass Half](https://media.xiph.org/video/aomctc/test_set/b1_syn/GlassHalf_1920x1080p_24p_8bit_420_Copyright.txt)，作者 Ton Roosendaal，© Blender Cloud，24 fps，[CC BY 4.0](https://creativecommons.org/licenses/by/4.0/)。
- [Scene Composition 1](https://media.xiph.org/video/aomctc/test_set/b2_scc/SceneComposition_1.txt)，© Yu-Chen Sun，15 fps，[CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/)。
- [Kristen and Sara](https://media.xiph.org/video/aomctc/test_set/a3_720p/KristenAndSara_1280x720_60_Copyright.txt)，作者 Vidyo，720p60，公有领域。
- [Motorcycle](https://media.xiph.org/video/aomctc/test_set/a2_2k/Motorcycle_1920x1080_30fps_8bit_Copyright.txt)，作者 Neil Birkbeck，1080p30，[CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/)。
- [Riverbed](https://media.xiph.org/video/aomctc/test_set/a2_2k/Riverbed_1920x1080p25_Copyright.txt)，来源 Taurus Media Technik，1080p25。来源说明列为无版权和使用限制。
- [World Cup](https://media.xiph.org/video/aomctc/test_set/a2_2k/WorldCup_1920x1080_30p_Copyright.txt)，作者 James Leslie Skinner，1080p30，[CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/)。来源说明两次标明 BY-SA，所附链接却指向 BY。这里按注明的 BY-SA 记录。

### 声音片段

长录音按 20 秒分格，取最响的一格。`tears-dialogue` 改取一段电影对白，乐器采样从头开始取。所有片段都在运行编码器之前选定。

| 分组 | 片段 |
|---|---|
| dev | sintel-sound、bunny-sound、goldberg-piano、flag-nebula、triangle-roll、harpsichord |
| validation | tears-sound、tears-dialogue、beethoven-quartet、los-polacos、tambourine-roll |

- [Sintel](https://durian.blender.org/)、[Big Buck Bunny](https://peach.blender.org/) 和 [Tears of Steel](https://mango.blender.org/)，© Blender Foundation，声轨来自 [media.xiph.org](https://media.xiph.org/)，[CC BY 3.0](https://creativecommons.org/licenses/by/3.0/)。
- [Open Goldberg Variations](https://archive.org/details/OpenGoldbergVariations) 第 1 变奏，Kimiko Ishizaka 演奏，[CC0 1.0](https://creativecommons.org/publicdomain/zero/1.0/)。
- [Flag Nebula](https://archive.org/details/AdhesionNewFolder)，作者 Adhesion，专辑 New Folder，[CC BY 2.5](https://creativecommons.org/licenses/by/2.5/)。
- [Los Polacos](https://archive.org/details/OrquestaDePerros-RolesYOficios)，作者 Orquesta de Perros，专辑 Roles y Oficios，[CC BY 3.0](https://creativecommons.org/licenses/by/3.0/)。
- 贝多芬第 6 号弦乐四重奏第一乐章，Musopen String Quartet 演奏，来自 [Musopen 合集](https://archive.org/details/MusopenCollectionAsFlac)，公有领域。
- 三角铁、羽管键琴和铃鼓来自 [Versilian Community Sample Library](https://github.com/sgossner/VCSL)，CC0 1.0。

目前还没有声音无损的游戏录像，暂时用电影里的响亮场面代替。

## 选片与隔离

[冻结评测](../research/video/enc/mac/acceptance.md#what-the-held-out-set-showed)已使用 8 条验证素材对比 ZeroLatency 和 Live。复核时请使用存档数据，调参时的媒体操作限定在 `--split dev` 或 `--split regression`。6 条最终测试素材继续封存，等 Recording 迭代完成后再开启。

| 分组 | 内容 | 用途 |
|---|---|---|
| regression | Foreman、SuperTux、维基编辑各两档，另有两个 YouTube 作品各两档 | 允许调参，保留[原六个输入的验收规则](../research/video/enc/protocols/regression_inputs.md)，平台转码单独报告 |
| dev | 游戏、动画、真人节目、主播合成和虚拟主播 | 试算法和扫参数 |
| comparison | 通话、桌面应用、动作游戏、带界面的游戏、动画、细节实拍和直播合成 | 仅用 `study` 横评冻结版本 |
| validation | DOTA2、Euro Truck Simulator 2、Life、Debugging、MountainBike、TreesAndGrass、星之翼、Pukey Goddess Shot Trick | 比较少量候选方案 |
| test | Minecraft、Witcher 3、Sniper、Spreadsheet、Slides1、WalkingInStreet | 固定发布候选方案后，每版只评估一次 |

先分作品，再选录像和时间窗。三个编码模式共用分组。一个 `content_id` 只能进入一个 `split`，如不同作者的 Minecraft 录像都使用 `minecraft`。一次录制或原视频用一个 `group_id`，包括跨站转载、重编码、不同时间窗、裁剪和分辨率变体。每个具体测量使用不同的 `clip_id`。脚本检查 ID 和相同哈希，作品关联与剪辑版仍需人工核对。

变体不增加独立来源数。原生、变换、平台转码逐片分开报告。看过测试成绩并据此调参的作品退出后续留出集。制备和内容分析不运行被测编码器。[候选调查](../research/video/enc/protocols/source_shortlist.md)记录最初提案，实际选段以已锁定的清单为准。

### 片段长度

按测量目的选长度。`split` 决定能否用于调参，和长度无关。

- 固定回归和快速筛选保留 120 帧。60 fps 下为 2 秒，30 fps 下为 4 秒。AOM 短序列也保留原窗口，不用循环或补帧延长。
- 持续码率控制使用 [10–30 秒连续直播画面](../research/video/enc/protocols/public_inputs.md)。开发集中有几段取 600 帧，60 fps 下为 10 秒，30 fps 下为 20 秒。用 `--frames 600` 一次送完，启动和排空各计一次。更长的场景切换或码率阶跃实验可以另取长窗，沿用同一作品的分组。
- 编码和测量沿用锁定的回放帧率。`omuomu` 使用 `--format 1280x720@25`，`ikiru` 和 `quizknock` 使用 `--format 1920x1080@30000/1001`。不同帧率和时长分开报告。

600 帧的开发片段覆盖驾驶和 Apex 直播剪辑（`shaka-driving`、`shaka-apex`）、虚拟主播游戏合成（`requiem`）和低运动杂谈（`ohka-art`）。前两段由同一位主播录制，均留在开发集。`pukey-goddess` 留作验证，使用不同的主播和画面布局。

## 维护原始清单

| 字段 | 约定 |
|---|---|
| `clip_id`、`group_id`、`content_id`、`split` | 片段、录制、作品、分组。ID 使用小写字母、数字、短横线或下划线 |
| `media` | `video`、`audio` 或 `both`，见[画面与声音](#画面与声音) |
| `category`、`tags` | 有画面的片段，主类为 game、camera、screen、animation、cgi、avatar、composite 或 synthetic。`audio` 片段的主类为 music、speech、percussion、game、composite 或 synthetic。可选标签用分号分隔，如 `hud;text`，仅用于分析 |
| `provider`、`source_id`、`format_id` | 按下表指定来源，只有 YouTube 必填单一数字版本号 |
| `license`、`source_quality` | 来源许可标识，未确认填 `unknown`。按压缩历史标注质量，详见下文 |
| `start_time_ms`、`frame_count` | 起始毫秒和连续帧数。原生取帧以视频第一帧为时间原点，忽略音轨提前量。首帧序号为起始秒数乘采样帧率后向上取整，帧数不足则拒绝。`audio` 片段从第一个样本算起 |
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
| xiph-film | [media.xiph.org](https://media.xiph.org/) 上开放电影的声音，如 `sintel/sintel-master-st.flac` |
| archive | [Internet Archive](https://archive.org/) 的条目和文件，声音用 FLAC 或 WAV，码流用 MP4 或 MKV。许可由上传者填写，须确认上传者就是作者或厂牌 |
| vcsl | [Versilian Community Sample Library](https://github.com/sgossner/VCSL) 中的 WAV 路径，固定到一个提交 |
| itu | [H.264.1 测试集](https://www.itu.int/wftp3/av-arch/jvt-site/draft_conformance/)中的压缩包，如 `AVCv1/AUD_MW_E.zip`。用于码流 |
| blender | [download.blender.org](https://download.blender.org/) 上 `demo/movies/` 下的路径。用于码流 |
| libvpx、libaom | 该项目测试数据中的文件，同时下载旁边的 MD5 列表。用于码流 |
| opus | [Opus 测试向量](https://opus-codec.org/testvectors/)的压缩包 `opus_testvectors-rfc8251.tar.gz`。用于码流 |
| iso | [AAC 一致性码流](https://standards.iso.org/iso-iec/14496/-26/ed-2/en/)的压缩包 `compressedMp4.zip`。只下载 `members` 中的文件，不下载整个压缩包。用于码流 |
| jellyfin-test | [Jellyfin 测试视频](https://repo.jellyfin.org/test-videos/)中的文件。用于码流 |
| jellyfin | [Jellyfish 镜像](https://repo.jellyfin.org/archive/jellyfish/media/)中的文件，如 `jellyfish-40-mbps-hd-h264.mkv`。用于码流 |

Commons 标题也可以用 `.flac` 或 `.wav` 结尾。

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
| `audio_sha256` | 制备后声音的 SHA-256 |
| `source_audio_codec`、`source_sample_rate`、`source_channels` | ffprobe 第一条音频流的编码、采样率和声道数 |
| `source_width`、`source_height`、`source_fps`、`source_codec`、`source_pixel_format`、`source_bitrate` | ffprobe 第一条视频流的原始尺寸、平均帧率、编码、像素格式和比特率（bit/s，未知留空） |
| `si_mean`、`si_p95`、`ti_mean`、`ti_p95` | FFmpeg siti 逐帧值的均值和最近秩 P95。TI 排除首帧。单帧时 TI 与重复率为零 |
| `edge_density` | 亮度平面 Sobel 响应至少为 64 的像素占比 |
| `duplicate_frame_ratio`、`scene_cut_count` | 三平面逐字节相同的相邻帧对占比，及 FFmpeg scdet 阈值 10 检出的切镜数 |
| `luma_mean`、`luma_stddev` | 全部帧亮度样本的均值及总体标准差 |
| `analysis_version` | 当前为 1，分析定义变化时递增并全量重建 |

内容特征均针对最终编码输入，按原始亮度码值分析，不扩展范围。SI/TI 参考 [ITU-T P.910](https://www.itu.int/epublications/publication/itu-t-p-910-2023-10-subjective-video-quality-assessment-methods-for-multimedia-applications)，采用 [FFmpeg 滤镜](https://ffmpeg.org/ffmpeg-filters.html#siti)的实现，仅用于选片，跨尺寸或帧率应分开解读。

[`bench.py video enc h264 sweep`](../research/video/enc/protocols/public_inputs.md#measuring-supplemental-inputs) 要求至少 41 帧。三个模式均支持 `--format 宽x高@帧率`，帧率传整数或精确分数，`--frames` 传锁定的帧数。ZeroLatency 的原六个回归输入仍可省略 `--format`。ZeroLatency Baseline 使用 OpenH264 对照程序。

[整组开发集复测](../research/video/enc/mac/acceptance.md#history)可直接传 `--split dev`，省去逐条指定文件、尺寸、帧率和帧数。驱动会核对清单和锁文件，逐条校验已制备像素的哈希，再使用锁定的帧率和帧数。这个命令不会下载素材。自定义缓存目录沿用 `--root` 或 `WMEDIA_CORPUS_DIR`。加上 `--keep-going` 可在单个测量点失败后继续，错误记录在标准错误流中，整组结束时返回非零退出码。

```sh
uv run python crates/wmedia_bench/tools/bench.py video enc h264 sweep live quality --split dev --tools aq-tree-b-rdo-angles --keep-going > live.csv 2> live.log
```
