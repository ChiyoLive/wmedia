# PGO 构建

- **问题：** 编码器的热点分散在很多小分支里，普通构建无法预知哪条路径更常走。
- **思路：** 用三段 1080p 标准素材跑一遍，把分支统计交给编译器重新构建。电影片段不参与训练，只用来检验。
- **效果：** SER6 Pro、四线程、掩码 `0x550`，码流完全一致。Intra4×4 的 AVX2 改动本身占 1.3% 到 2.4%，下表是加上 PGO 后的合计。
- **状态：** 可选。普通 Cargo 构建不需要它，也保留运行时指令集检测。

| 模式 | 改动前 fps | 加 PGO 后 fps | 变化 |
|---|---:|---:|---:|
| Live 4 Mbps | 119.51 | 131.48 | +10.01% |
| Recording CRF 27 | 101.84 | 110.18 | +8.19% |
| Recording CRF 32 | 116.53 | 127.22 | +9.18% |

## 构建方法

需要支持 x86-64-v3 的 Windows MSVC 环境。按[标准素材](../protocols/regression_inputs.md)准备 `game1080.yuv`、`camera1080.yuv` 和 `screen1080.yuv`，各 120 帧，放进 `.\inputs`。在仓库根目录执行以下命令。

```powershell
rustup component add llvm-tools-preview
python crates/wmedia_bench/tools/video/enc/windows_pgo.py .\inputs
```

[构建脚本](../../../../tools/video/enc/windows_pgo.py)用 8 Mbps 的 Live 和 ZeroLatency、CRF 27 和 32 的 Recording 训练，重新构建后核对 12 个训练码流的哈希。结果在 `target/windows-pgo/x86_64-pc-windows-msvc/release/wmedia_bench.exe`。

加 `--cli` 会改为训练命令行程序 `wmedia.exe`，输出在同一目录。

```powershell
python crates/wmedia_bench/tools/video/enc/windows_pgo.py --cli .\inputs
```

PGO 的收益取决于具体程序和素材。集成 wmedia 的应用应该用自己的程序训练。

## 线程数对比较结果的影响

同一段电影、4 Mbps Live，对照为 FFmpeg libx264 veryfast。

| CPU 掩码 | wmedia 线程×切片 | x264 线程 | wmedia fps | x264 fps |
|---|---|---:|---:|---:|
| `0x550` | 4×4 | 4 | 120.33 | 95.02 |
| `0x5555` | 8×8 | 8 | 180.36 | 165.04 |
| `0xffff` | 4×4 | 自动，24 | 82.93 | 252.96 |

限制核心数时 wmedia 更快，放开整机后 x264 自动线程快得多。最后一行测于[避开超线程争用](scheduling.md#避开同一个物理核)之前。报告速度时必须同时写明掩码和双方线程数。
