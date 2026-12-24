# Threads, slices and frame scheduling

How the encoder uses several cores. Measured on an eight-core Apple M1. The Windows counterpart is [CPU scheduling](../windows/scheduling.md).

## Current design

The presets use four workers and four slices. Several pictures are in progress at once: up to 5 in Live and 12 in Recording. A slice starts as soon as the reference rows it needs are ready.

## Frame pipeline

- **Problem:** With one picture at a time, every picture waits for its slowest slice. x264 avoids this with frame threads.
- **Idea:** Start dependent bands when their reference rows are ready. Assemble packets and charge the buffer in decode order. Discard speculative work if a reference has to be coded again.
- **Result:** With four slices, Live gained 14% and Recording 9% on four workers, and 27% and 32% on eight. Releasing single bands earlier added 3% to 5%. Memory rose from 63 to 88 MiB in Live and from 155 to 204 MiB in Recording.
- **Status:** Adopted (`FRAME_DEPTH`).

One slice per picture was 31% to 39% slower, since too little independent work remained. Two slices gave mixed results. Four stay the default.

## More workers or more slices

- More workers alone do nothing when a picture has only four slices (median +0.1% for eight workers).
- Eight workers with eight slices were 17% faster at the median and cost about 3% more bits, up to 13% on one screen clip.
- x264 gains 51% from its automatic thread count compared with four threads. **Always compare with automatic x264 threads.** An early result of 22 fps for x264 medium came from a four-thread limit.

## Slice heights

### From the IDR texture

- **Problem:** Equal heights are not equal work. The bottom slice of a game took 2.5 times as long as the top one.
- **Idea:** At each IDR, estimate the cost of each row from sampled horizontal differences. Keep the old layout if no boundary would move by more than one row.
- **Result:** Games ran 12% to 16% faster in Live and 22% to 27% faster in ZeroLatency. Camera clips did not change.
- **Status:** Adopted in ZeroLatency (`BALANCE_SLICES`). The frame pipeline replaced it in Live.

### From measured time

Moving boundaries while encoding gave speed that did not repeat in a second run. Rejected in ZeroLatency.

### Next step

Clips made mostly of P pictures still wait for the slowest slice in the pipeline. Heights set by hand made Motorcycle 24% faster in Recording and 16% in Live. A real version has to predict the cost from the lookahead at each IDR. See [the measurements](acceptance.md#slice-balance-on-motorcycle-and-zero-ad).

## Other parallel work

| Idea | Outcome | Status |
|---|---|---|
| Run the lookahead beside the encoder | Up to 3% faster | Replaced by the frame pipeline |
| Prepare B pictures while the anchor is coded | Gains on some clips, losses on others | Replaced by the frame pipeline |
| Code two sibling B pictures at once | No gain with four slices, more memory | Replaced by the frame pipeline |
| Merge neighbouring slices that are skipped completely | Saves slice headers on still content | Adopted (`MERGE_SKIPPED_SLICES`) |

## Delay

A Live packet follows its input by at most 12 pictures, against 27 or 28 in x264 veryfast. ZeroLatency returns every packet at once.
