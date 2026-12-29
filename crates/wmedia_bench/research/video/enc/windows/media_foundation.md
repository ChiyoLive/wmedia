# Media Foundation

`mf::H264Encoder` 调用 Windows 里注册的 H.264 编码器。用 [`bench.py video enc h264`](../../../../README.md#encoders-of-windows) 与 FFmpeg 的 `h264_mf` 对比，两边调用的是同一个编码器。

测试环境：2026-12-29，Ryzen 7 3700X，RTX 3060，驱动 610.88，Windows 11（26300），FFmpeg 9.1。**速度还没有正式记录**，需要在电脑空闲时测量。

## 两个编码器

| | 微软的软件编码器 | NVIDIA 注册的硬件编码器 |
|---|---|---|
| 后端 | `mf-software` | `mf-hardware` |
| B 帧 | 有 | 没有这项设置 |
| 不开低延迟时的积压 | 17 到 19 帧 | 没有测 |
| 低延迟 | 每帧切成多片，在这台电脑上是 7 片 | 每帧一片 |
| 颜色标签 | 不写 | 不写 |

颜色标签由我们改写 SPS 加上。

## 与 FFmpeg 是否一致

`mini-metro-long` 和 `cdef-dance-long`，质量 70，每 120 帧一个关键帧：

- **硬件：** 大小和 PSNR 都在 1% 和 0.1 dB 以内。FFmpeg 要指定 `-pix_fmt nv12` 才能打开这个编码器。
- **软件：** PSNR 相差不超过 0.1 dB，大小不同。FFmpeg 9.1 的 `h264_mf` 使用 CAVLC，也没有打开低延迟，两项都没有对应的选项。`mini-metro-long` 上，我们的录制设置用 CABAC，小 9%。直播设置同样用 CABAC，但低延迟要切片，反而大 2.5%。

## 码率控制

640×360 的噪点画面，目标码率在第 2 秒从 4 Mbit/s 改成 1 Mbit/s。每格是每秒的实际码率，单位 kbit/s：

| 模式 | 软件，改之前 | 软件，改之后 | 硬件，改之前 | 硬件，改之后 |
|---|---:|---:|---:|---:|
| CBR | 4196、4040 | 1009 | 5199、3912 | 901 |
| 两种 VBR | | 约 2866 | | 约 3800 |

- **改码率只对 CBR 有效。** 两种 VBR 模式下，编码器接受新的码率，不报错，也不生效。所以 `set_bitrate` 在这些模式下返回错误。
- **软件编码器的 VBR** 偏离目标很多。
- **不开低延迟** 时，第一秒会超出目标很多，目标 2 Mbit/s 时有 5.9 到 6.9 Mbit/s。

## 与 NVENC 同时使用

NVIDIA 注册的编码器内部也会打开 NVENC 会话。驱动在打开会话的那一刻，整个进程只认一个接口版本。我们让一个线程反复打开 NVENC，另一个线程打开 Media Foundation 的编码器 25 次：

| NVENC 接口版本 | Media Foundation 打不开的次数 |
|---|---:|
| 12.2 | 25 |
| 13.0 | 25 |
| 13.1 | 0 |

- 错误有两种：创建编码器时返回 `E_UNEXPECTED`，或者说不支持输入格式。NVENC 一侧偶尔也会报接口版本错误。
- 两边先后打开时没有问题，会话打开以后也互不影响。
- 现在硬件编码器打开时与 NVENC 使用同一把锁。如果进程里还有别的库在用 NVENC，这把锁管不到。

## 待办

- 在空闲的电脑上记录速度：`bench video enc h264 speed --backend mf-software --backend mf-hardware --input mini-metro-long --save`。
- 在 AMD 和 Intel 的显卡上试一遍，它们注册的编码器还没有试过。
