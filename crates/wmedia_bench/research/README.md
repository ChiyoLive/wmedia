# Research notes

English | [简体中文](README.zh.md)

What we tried in order to make the codecs faster or their output better, what worked and what did not. To run the benchmarks see the [bench README](../README.md).

The linked `results.csv` archives preserve the original measurements and their rules. New measurements go to a separate `history.csv` in each directory. Use the component’s `report --results PATH` with either version. H.264 acceptance keeps its own per-point evidence and scorecard.

## Where things are

| Folder | Contents | Language |
|---|---|---|
| [audio/enc](audio/enc/) | Audio encoders, one note per format, and [the original measurements](audio/enc/results.csv) | English |
| [audio/dec](audio/dec/) | Audio decoders, one note per format | English |
| [demux](demux/) | Readers of all containers | English |
| [mux](mux/) | MP4 and FLV writers, and [the original measurements](mux/results.csv) | English |
| [video/dec](video/dec/) | Video decoders, one note per format, and [the original measurements](video/dec/results.csv) | English |
| [video/enc/protocols](video/enc/protocols/) | How to measure and what counts as a pass | English |
| [video/enc/common](video/enc/common/) | Encoding ideas that apply to every platform | English |
| [video/enc/mac](video/enc/mac/) | NEON kernels, threads and results on Apple Silicon | English |
| [video/enc/windows](video/enc/windows/) | AVX2 kernels, CPU scheduling, PGO, NVENC and results on Windows. [Original records](video/enc/results.csv) of the encoders | Chinese |
| [video/enc/gte](video/enc/gte/) | The Geometric Tensor Encoder research line | English |

### Audio

- [AAC](audio/enc/aac.md): noise and speed against other encoders, what helped
- [Opus encoder](audio/enc/opus.md): noise and speed next to libopus, and where the bitrate matters
- [AAC decoder](audio/dec/aac.md): speed next to FFmpeg, the ISO streams, and where the time goes
- [Opus decoder](audio/dec/opus.md): speed next to libopus, test vectors, lost packets and damage

### Muxers

- [MP4 and FLV](mux/mux.md): time, memory and size of a long recording

### Readers

- [All containers](demux/demux.md): opening, seeking and reading, and a file of two hours with 33 sound tracks

### Video decoders

- [H.264](video/dec/h264.md): speed, memory and delay next to FFmpeg, and what is left to do
- [H.265](video/dec/h265.md): decoding on a GPU next to FFmpeg, and what the driver does not tell
- [VP8](video/dec/vp8.md): decoding in software, its speed and where the time goes
- [VP9](video/dec/vp9.md): decoding in software and on a GPU, changes of the size, and what the driver does not tell
- [AV1](video/dec/av1.md): decoding on a GPU next to FFmpeg, and what the driver does not tell

### Video: common ideas

- [Motion search](video/enc/common/motion_search.md): where the search starts, how candidates are compared and how long it runs
- [B pictures and references](video/enc/common/b_pictures.md): group lengths, the pyramid, direct prediction
- [Rate allocation](video/enc/common/rate_allocation.md): which blocks and pictures get more bits, buffer control
- [Mode decision and quantization](video/enc/common/mode_decision.md): skip, intra and inter choice, trellis
- [Scene changes](video/enc/common/scene_changes.md): cuts, still pictures, GOP length

### Video: Mac

- [Acceptance](video/enc/mac/acceptance.md): the latest full results, with [every point](video/enc/mac/acceptance.csv), and the history
- [Kernels](video/enc/mac/kernels.md): NEON, transforms, deblocking, CABAC
- [Threads](video/enc/mac/threads.md): frame pipeline, slices, delay
- [Other encoders](video/enc/mac/other_encoders.md): comparison with rusty_h264

### Video: Windows

- [Recording](video/enc/windows/recording.md): the latest full results and how to test the next version
- [Live and ZeroLatency](video/enc/windows/live_and_zero_latency.md): the optional presets developed on Windows
- [Kernels](video/enc/windows/kernels.md): AVX2, deblocking, CABAC
- [Scheduling](video/enc/windows/scheduling.md): choice of cores, input pipeline, number of slices
- [PGO](video/enc/windows/pgo.md): profile-guided builds
- [H.264 software encoder](video/enc/windows/h264.md): speed and quality next to x264 from commit to commit
- [NVENC](video/enc/windows/nvenc.md): speed and delay next to FFmpeg, and why Direct3D 12 is slower

### Video: research and protocols

- [GTE experiments](video/enc/gte/experiments.md), with the [plan](../../wmedia_h264_enc/RESEARCH.md)
- [Track protocol](video/enc/protocols/tracks_protocol.md): the acceptance rules
- [Regression inputs](video/enc/protocols/regression_inputs.md), [public inputs](video/enc/protocols/public_inputs.md) and the [source shortlist](video/enc/protocols/source_shortlist.md)
- [Four software H.264 encoders](video/enc/protocols/encoder_comparison.md) compares one worker, a full host, concurrent sessions and presets.
- [Single-slice test](video/enc/protocols/single_slice.md): comparisons that leave out threads and buffering

## Rules

1. **Audio or video first, then `enc` or `dec`, then platform, then topic.** An idea that changes how we encode video goes into `video/enc/common/`, even if it was found on one platform. Only things that depend on the platform go into `video/enc/mac/` or `video/enc/windows/`. Audio and decoder notes stay flat until a platform needs its own.
2. **One note per topic.** Add a new experiment to the note that already covers the topic. Do not create a file or folder per round, date or version.
3. **Say five things about each experiment.** What problem it addresses, the idea, the result, whether we use it, and why. Keep failed experiments. They stop us from trying the same thing twice.
4. **Do not rely on commit hashes.** Pull requests are squash-merged, so branch commits disappear. Write "the version before the frame pipeline" instead. Name the option or preset if there is one.
5. **Keep little data.** Write the key numbers into the text. Commit a CSV only if it supports a current conclusion, and keep only the latest acceptance data per platform. The `results.csv` files are the exceptions. They keep all records to show the trend. Raw logs and intermediate tables stay on your machine. Replace old numbers when a new acceptance run succeeds them, and move one summary row to the history.
6. **Use underscores in file names**, as in `motion_search.md`.

Name the machine and the reference encoder for every speed or quality number. A result from one platform says nothing about the other until it is measured there.

### Template

```md
### Short name of the idea

- **Problem:** What went wrong, on which clips.
- **Idea:** What we changed, in one or two sentences.
- **Result:** The numbers that decided it, with their reference.
- **Status:** Adopted, optional or rejected, and why. Name the option.
```

## Open work

- Run the full 22-clip Windows acceptance of Recording since `mac-dev4`. A [first check on four clips](video/enc/windows/recording.md#验收-mac-dev4-之后的版本) is done.
- Fix the [slowdown on desktop content](video/enc/windows/live_and_zero_latency.md#在-windows-上打开-mac-dev4) with `mac-dev4` Live on Windows, and the [extra bitrate on desktop content](video/enc/windows/recording.md#在-windows-上打开-mac-dev4) in Recording. It is the default there because game streaming matters most.
- Close the [gap to x264 zerolatency](video/enc/windows/live_and_zero_latency.md#mac-dev4-的-zerolatency) on fast games in ZeroLatency.
- Predict slice heights from the lookahead, so clips made mostly of P pictures [stop waiting for the slowest slice](video/enc/mac/threads.md#next-step).
- Both Shaka windows and Omuomu still miss the SSIM target in Recording, and Pac-Man 256 and Zero AD miss the quality target in Live. See [the results](video/enc/mac/acceptance.md#clips-not-used-for-tuning).
