# H.264 测试素材管理

[English](README.md) · [候选清单](v1.csv) · [验收协议](../results/tracks_protocol.md)

现有 16 个片段已锁定 I420 像素哈希。另选了 12 个 [Xiph AOM 归档](https://media.xiph.org/video/aomctc/test_set/)中的序列，已核对 Y4M 文件头，尚待完整下载、制备和评审。分类参考 [AOM 公共测试条件](https://aomedia.org/docs/CWG-F384o_AV2_CTC_v8.pdf)，这份清单只代表 wmedia 的选片。

| 分组 | 内容 | 使用时机 |
|---|---|---|
| regression | Foreman、SuperTux、维基编辑各两档，六段本地实录，两部 YouTube 作品各两档 | 历史复现与调参，保留[原六个输入](../results/mac_protocol.md)的验收规则 |
| dev | 将来新增的开发素材 | 日常试算法、扫参数 |
| validation | DOTA2、Euro Truck Simulator 2、Life、Debugging、MountainBike、TreesAndGrass | 少数候选方案和基线对比 |
| test | Minecraft、Witcher 3、Sniper、Spreadsheet、Slides1、WalkingInStreet | 固定发布候选方案后，每版保留集只做一次最终评估 |

先按原作品或录制会话分组，再选片段。转载、重编码、裁剪、不同分辨率和不同时间窗都跟随原作品。不同站点收录同一段录像也要共用 `group_id`。三个编码模式共用分组。脚本检查重复来源和完全相同的哈希，经过剪辑的副本仍需人工核对。用于调参的验证素材在下一版转入开发集。只要测试分数影响后续决策，就将该来源退出盲测。公开清单靠流程隔离，需要严格盲测时可由另一位维护者保管最终清单。

每个 AOM 片段取连续 120 帧，60 Hz 为两秒，30 Hz 为四秒。评估持续码率控制还需要独立的 10–30 秒原生直播合成流，覆盖游戏界面、摄像头和切镜。沿用[录制约定](../results/native_inputs.md)。原生素材、缩放回归素材、平台二压和本地录制分别报告。每种模式使用统一参数，逐片判定。最终评分前冻结编码器提交、配置、清单和对照版本。

## 操作

在仓库根目录使用 uv 管理的 Python 3.14。脚本只依赖标准库和外部工具。制备使用支持 showinfo 的 FFmpeg。只有显式执行 `fetch` 才会通过 curl 或 yt-dlp 联网。

```sh
C=crates/wmedia_bench/tools/corpus.py
uv run --no-sync python "$C" check
uv run --no-sync python "$C" prepare camera720 --input target/rdo/camera720.yuv
uv run --no-sync python "$C" verify camera720
```

旧的 I420 输入按[原协议](../results/mac_protocol.md)预制。私有录像和已有的 YouTube 文件用 `prepare CLIP --input PATH` 导入。每个片段制备一次。每次下载只取一个完整来源，12 个 AOM 候选原文件合计约 4.85 GB，另需预留解码后空间。素材与本地锁文件不入 Git。

```sh
uv run --no-sync python "$C" fetch aom-dota2
uv run --no-sync python "$C" prepare aom-dota2
# 所有未锁定的候选片段制备完毕后执行
uv run --no-sync python "$C" freeze target/corpus/frozen.csv
uv run --no-sync python "$C" --manifest target/corpus/frozen.csv check --frozen
uv run --no-sync python "$C" --manifest target/corpus/frozen.csv verify aom-dota2
```

已获授权的 YouTube 下载使用 `fetch CLIP --format-id ID` 指定单一数字格式编号。请遵守[平台条款](https://www.youtube.com/static?template=terms)和素材来源的使用条件。平台可能更换转码版本，已有文件优先本地导入。像素哈希变化时需评审并另建版本。

## 字段与可复现性

- `clip_id` 标识一次测量，`group_id` 标识原作品，`category` 标明内容类别。`provider` 支持预制的 `i420`、`local` 录像、`aom` 归档和 `youtube`。对应的 `source_id` 填别名、归档相对路径或视频 ID。`format_id` 可指定 YouTube 格式。
- `start_time_ms` 和 `end_time_ms` 使用左闭右开区间。按有理数 `fps` 计算两端帧序号并向上取整。逐帧时间偏差最多允许 1 毫秒和四分之一帧中的较小值。严格核对 `width`、`height`、逐行扫描和 I420 格式，不自动缩放、旋转、转帧率或补帧。旧裸流须事先精确制备。
- `prepare` 写入 `target/corpus/v1/clips/CLIP/CLIP.yuv` 及本地 `lock.json`，记录源文件与像素哈希、帧边界和解码信息。已有片段不会覆盖。新版本在子命令前传 `--root PATH` 选择独立目录。
- `freeze` 复核本地片段，沿用本机缺失素材已有的哈希，输出新 CSV，评审后再纳入版本管理。`check --frozen` 要求每一行都有像素哈希。跑分前用 `verify` 核对所有帧的实际字节。按输出的规格和长度调用 [tracks.py](../results/native_inputs.md#measuring-supplemental-inputs)。不同规格分别报告。当前驱动只接受 30 和 60 Hz，分数帧率须等驱动支持。
- 输出的 `--format` 参数适用于 Live 和 Recording。ZeroLatency 沿用原六个 60 Hz 输入，省略 `--format`，驱动会根据文件名后缀推断尺寸。
