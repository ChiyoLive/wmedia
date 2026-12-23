# 研究笔记

[English](README.md) | 简体中文

这里记录为了让编码器更快、码率更低试过哪些办法，哪些有用，哪些没用。怎么运行测试见 [bench 说明](../README.md)。

## 内容放在哪里

| 目录 | 内容 | 语言 |
|---|---|---|
| [protocols](protocols/) | 怎么测、怎样算通过 | 英文 |
| [common](common/) | 所有平台通用的编码思路 | 英文 |
| [mac](mac/) | NEON、线程和 Apple Silicon 上的结果 | 英文 |
| [windows](windows/) | AVX2、CPU 调度、PGO 和 Windows 上的结果 | 中文 |
| [gte](gte/) | 几何张量编码器研究线 | 英文 |

### 通用思路

- [运动搜索](common/motion_search.md)：从哪里开始搜、怎么比较候选、搜多久
- [B 帧与参考帧](common/b_pictures.md)：分组长度、金字塔、直接预测
- [码率分配](common/rate_allocation.md)：哪些块和帧多给比特、缓冲区控制
- [模式选择与量化](common/mode_decision.md)：跳过、帧内、帧间的取舍，网格量化
- [场景变化](common/scene_changes.md)：切镜、静止画面、GOP 长度
- [AAC](common/aac.md)：和其他编码器比较噪声与速度，以及哪些做法有效

### Mac

- [验收结果](mac/acceptance.md)：最近一次完整结果、[全部测试点](mac/acceptance.csv)和历史
- [内核](mac/kernels.md)：NEON、变换、去块滤波、CABAC
- [线程](mac/threads.md)：帧流水线、切片、延迟
- [其他编码器](mac/other_encoders.md)：与 rusty_h264 的对比

### Windows

- [录制](windows/recording.md)：最近一次完整结果，以及下一版怎么测
- [直播与零延迟](windows/live_and_zero_latency.md)：在 Windows 上开发的可选预设
- [内核](windows/kernels.md)：AVX2、去块滤波、CABAC
- [调度](windows/scheduling.md)：选哪些核心、输入流水线、切片数
- [PGO](windows/pgo.md)：按实际运行数据优化的构建

### 研究线与测试方法

- [GTE 实验](gte/experiments.md)，以及[研究计划](../../wmedia_h264_enc/RESEARCH.zh.md)
- [三条产品线的测试协议](protocols/tracks_protocol.md)：验收规则
- [回归素材](protocols/regression_inputs.md)、[公开素材](protocols/public_inputs.md)和[素材候选](protocols/source_shortlist.md)
- [单切片测试](protocols/single_slice.md)：排除线程和缓冲影响的对比

## 管理规则

1. **先分平台，再分主题。** 改变编码方式的思路放进 `common/`，不管是在哪个平台上发现的。只有依赖平台的内容才放进 `mac/` 或 `windows/`。
2. **一个主题一篇笔记。** 新实验写进已有的同主题笔记，不按轮次、日期或版本新建文件和目录。
3. **每个实验写清五件事。** 想解决什么、思路、效果、采用了没有、为什么。失败的实验也要留下，免得以后重复尝试。
4. **不依赖提交号。** PR 用压缩合并，分支上的提交以后会消失。请写成“加入帧流水线之前的版本”这样的说法，有选项名或预设名就一起写上。
5. **少留数据。** 关键数字写进正文。只有支撑当前结论的 CSV 才提交，每个平台只留最近一次验收数据。原始日志和中间表格留在自己的机器上。有了新的验收结果就替换旧数字，在历史里留一行摘要。
6. **文件名用下划线**，例如 `motion_search.md`。

速度和画质数字都要写明机器和对照编码器。一个平台上的结果不能直接当作另一个平台的结论，要实测过才算。

### 模板

```md
### 思路的简短名称

- **问题：** 哪里不好，出现在哪些素材上。
- **思路：** 改了什么，一两句话说清。
- **效果：** 决定取舍的数字，写明对照。
- **状态：** 采用、可选或放弃，以及原因。写上选项名。
```

## 待办

- 在 Windows 上用 22 段素材完整验收加入 `mac-dev4` 之后的 Recording。四段素材的[初测](windows/recording.md#验收-mac-dev4-之后的版本)已经完成。
- 解决 `mac-dev4` 在 Windows 桌面内容上的两个问题：Live [变慢](windows/live_and_zero_latency.md#在-windows-上打开-mac-dev4)，Recording [多用码率](windows/recording.md#在-windows-上打开-mac-dev4)。因为优先保证游戏直播，它已经是 Windows 的默认预设。
- 缩小 ZeroLatency 在高动态游戏上[与 x264 zerolatency 的差距](windows/live_and_zero_latency.md#mac-dev4-的-zerolatency)。
- 根据前视预测切片高度，让以 P 帧为主的素材[不再等最慢的切片](mac/threads.md#next-step)。
- Recording 中两段 Shaka 和 Omuomu 的 SSIM 仍未达标，Live 中 Pac-Man 256 和 Zero AD 的画质仍未达标，见[验收结果](mac/acceptance.md#clips-not-used-for-tuning)。
