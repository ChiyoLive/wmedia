# MP4, FLV and MPEG-TS writers

Measured with the earlier `mux.py` driver. Use [`bench.py mux`](../../README.md#follow-the-muxers). [results.csv](results.csv) preserves the measurements below, except for MPEG-TS, which is in [history.csv](history.csv). Correctness is a condition for a measurement: FFmpeg reads all five speed streams back from all three containers with the same packets, times and keyframes.

## Latest record

2026-12-26, commit 7823a549ac, Ryzen 7 3700X, Windows 11, FFmpeg 9.1, median of three rounds. A recording of one hour with 60 pictures per second and AAC sound at 128 kbit/s, written to nowhere. The first value is wmedia, the second FFmpeg.

| Container | Stream | Microseconds per frame | Peak memory MiB | Bytes per frame beside the data |
|---|---|---:|---:|---:|
| fragmented MP4 | bunny-60 | 21.9 / 40.2 | 16 / 52 | 195 |
| MP4 | bunny-60 | 21.4 / 18.6 | 44 / 67 | 58 |
| FLV | bunny-60 | 25.7 / 15.6 | 19 / 28 | 33 |
| fragmented MP4 | openarena-30 | 29.7 / 40.1 | 19 / 49 | 192 |
| MP4 | openarena-30 | 29.0 / 19.5 | 40 / 65 | 50 |
| FLV | openarena-30 | 30.5 / 16.3 | 20 / 27 | 33 |

FFmpeg's values contain reading the MP4 file that it copies, so they are only for orientation.

- **Time.** 21 to 31 microseconds per picture, which is under 0.2% of one core at 60 pictures per second. An hour takes 5 to 7 seconds.
- **Next to FFmpeg.** Faster in fragmented MP4, slower in the other two, by up to 1.9 times in FLV, although FFmpeg also reads its input. Why has not been profiled.
- **Memory.** Fragmented MP4 and FLV keep nothing, so an hour needs 16 to 20 MiB, including the input clip. Plain MP4 keeps its index and needs 40 to 44 MiB, about 21 to 28 MiB more for each hour.
- **Size.** A fragment for each packet costs 192 to 195 bytes per picture with its sound, about 0.1 Mbit/s. Plain MP4 needs 50 to 58 and FLV 33.

## Several sound tracks in MP4

2026-12-26, before the commit that adds the tracks, same machine, median of three rounds, one hour at 60 pictures per second. All tracks have the same sound at 128 kbit/s. The history has no record of this yet.

| Stream | Sound tracks | Microseconds per frame, wmedia / FFmpeg | Peak memory MiB, recording / with finish / FFmpeg | Finish ms | Bytes per frame beside the data |
|---|---:|---:|---:|---:|---:|
| bunny-60 | 1 | 14.6 / 14.3 | 22 / 28 / 67 | 5 | 52 |
| openarena-30 | 1 | 20.4 / 14.2 | 26 / 30 / 65 | 4 | 44 |
| bunny-60 | 33 | 19.7 / 120.7 | 65 / 87 / 440 | 34 | 552 |

- **Index.** A unit of sound needs 8 bytes while recording and 12 in the file, a picture 24 and up to 32. An hour with 33 tracks has 5.6 million units. That gives 47 MiB while recording, and the measured rise over one track agrees with it. Before, each needed 40 bytes in one growing array, or 212 MiB for the sound alone, and more while the array moved. The old value for 33 tracks is calculated, because the old writer had only one track.
- **Finish.** The final index of 33 tracks is 70 MiB for each hour. The table of a track is freed once it is written, so the peak rises by 22 MiB and not by 70.
- **Limit.** The old limit of 100 million packets would end a recording with 33 tracks after 17.3 hours. The limit is now the 4 GiB of the index box, which is 58 hours, or 480 hours with one track.

## Journal for a recovery

2026-12-26, before the commit that adds the journal, same machine and stream bunny-60, median of three rounds, one hour with a checkpoint for each second. These runs were without FFmpeg, and the history has no record of them yet.

| Sound tracks | Journal | Microseconds per frame | Peak memory MiB, recording / with finish | Finish ms | Journal bytes per frame |
|---:|---|---:|---:|---:|---:|
| 1 | none | 17.3 | 23 / 28 | 5 | – |
| 1 | index also in memory | 24.7 | 23 / 28 | 5 | 9.0 |
| 1 | index only there | 25.7 | 18 / 31 | 22 | 9.0 |
| 33 | none | 22.6 | 65 / 87 | 34 | – |
| 33 | index also in memory | 32.4 | 65 / 87 | 34 | 79.4 |
| 33 | index only there | 33.7 | 18 / 105 | 149 | 79.4 |

- **Time.** 7 to 11 microseconds more per picture, still 0.2% of one core at 60 pictures per second. How it divides between the checksum of the media, the events and writing the file has not been profiled.
- **Memory.** With the index only in the journal, an hour takes 18 MiB for any number of tracks, which is mostly the input clip. The end needs it all at once, with the journal on top. This is 18 MiB more than without a journal for 33 tracks.
- **Size.** 2 MB for each hour with one track and 17 MB with 33.
- **Recovery.** Finish is the time of a recovery in the rows with the index only in the journal, 0.15 seconds for an hour with 33 tracks. It contains reading the journal from the cache of the system, but not the disk.
- **Next to the table above.** The machine was slower than in the runs above. The build from before the journal took 17.1 microseconds right after these runs, and this one 17.5 without a journal.

## MPEG-TS for live transport

2026-12-29, commit 332ba2a, same machine and FFmpeg, median of three rounds, one hour with one sound track. FFmpeg reads all five speed streams back with the same packets, times and keyframes.

| Stream | Microseconds per frame, wmedia / FFmpeg | Peak memory MiB, wmedia / FFmpeg | Bytes per frame beside the data |
|---|---:|---:|---:|
| bunny-60 | 2.4 / 18.3 | 17 / 28 | 568 |
| openarena-30 | 2.3 / 15.3 | 19 / 27 | 682 |

- **Time.** FFmpeg's values contain reading an MP4 file, as above, so the difference is not that of the writers alone.
- **Memory.** Nothing is kept, so this is mostly the input clip.
- **Size.** Each packet of 188 bytes has a header of at least 4, and the last packet of each picture and each unit of sound is filled up. That is more than in the other containers, 0.27 to 0.33 Mbit/s at 60 pictures per second.

## What this does not show

- Only streams of ordinary bitrates. The writers search each picture for start codes and copy it, so the time grows with its size.
- Nothing about slow disks or networks, or how long a checkpoint waits until the disk has it. The library returns the bytes, and the application writes them.
- Not measured on macOS yet.
