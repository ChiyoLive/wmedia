# Reading files

Use [`bench.py demux`](../../README.md#follow-the-readers). The history has no record of this yet.

## All containers

2026-12-28, before the commit that adds the benchmark, Ryzen 7 3700X, Windows 11, FFmpeg 9.1, stream bunny-60, 10 minutes at 60 pictures per second with one AAC track. One round on a machine in use, so the times are only for orientation. Reads and bytes are always the same. Each cell has milliseconds, reads and KiB.

| Container | Open | Scan | One seek | Reading, microseconds per frame, wmedia / FFmpeg | Peak memory MiB, seeking / reading / FFmpeg |
|---|---:|---:|---:|---:|---:|
| MP4 | 0.8 / 3 / 1444 | – | 0.5 / 1.5 / 305 | 4.3 / 15.7 | 10 / 10 / 30 |
| fMP4 | 0.4 / 4 / 142 | – | 0.4 / 9.3 / 834 | 4.8 / 44.9 | 9 / 9 / 47 |
| FLV | 0.4 / 3 / 576 | 95 / 6226 / 398415 | 2.2 / 17 / 4073 | 8.3 / 17.0 | 11 / 10 / 30 |
| MKV | 0.4 / 3 / 323 | – | 2.4 / 15 / 3945 | 8.7 / 16.7 | 11 / 10 / 28 |
| TS | 1.5 / 4 / 832 | – | 7.0 / 76 / 8099 | 19.6 / 29.0 | 13 / 10 / 34 |

- **Opening** needs at most 4 reads. MP4 reads its whole index, the others a part of the start and the end.
- **Seeking.** MP4 and fMP4 go straight to the samples. FLV and MKV have places only for keyframes, so the sound that the decoder needs before the picture makes them start one keyframe earlier. In this stream that is 4 MB more. TS has no index at all. It halves the file until it is near the time and reads from there to find the keyframe.
- **Scan.** A scan reads only the headers of the tags, but asks for 64 KiB each time. With pictures smaller than that it reads almost the whole file.
- **Reading** is faster than FFmpeg here, but FFmpeg's time also contains its null output.

## Two hours with 33 sound tracks

2026-12-28, same machine, one run. MP4 of 8.9 GB with an index of 139 MiB, all tracks with sound of 128 kbit/s.

| | Reads | MiB read | Milliseconds | Peak memory MiB |
|---|---:|---:|---:|---:|
| Open | 3 | 139 | 64 | 147 |
| One seek, mean of 200 | 17 | 0.3 | 7 | 147 |
| Read everything | – | 8234 | – | 149 |

- **Memory** is the index as it is in the file and almost nothing more. The reader before could not open this file. With its limits raised it needed 759 MiB.
- **Half an hour as fMP4** opens with 4 reads and 1.2 MiB in 1.4 ms, and its peak is 10 MiB. A seek takes 14 reads and 1 MiB.

## What this does not show

- Disks and networks. The files were in the cache of the system. Over a network the number of reads counts most.
- Files of other programs. FFmpeg makes only the MKV and TS files, and with its default settings.

## Ideas

Nobody works on these yet.

- Remember a place for each second of sound in the scan of FLV and MKV also if there are pictures. Seeks would then no longer start one keyframe earlier.
- Ask for less than 64 KiB in a scan if the tags are large.
- Look for the keyframe of a TS in the packet headers alone, where the random access flag is set.
