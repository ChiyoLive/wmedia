# Fixed regression inputs

Six short clips that every version is measured on: a camera, a game and a screen recording, each at 720p and 1080p. They repeat 120 frames at 60 Hz and include an enlarged CIF camera, so they do not show the detail or motion of native 1080p60 captures. Use the [public corpus](../../../../datasets/README.md) for that. The acceptance rules are in the [track protocol](tracks_protocol.md).

## Sources

| Input | File and source |
|---|---|
| Camera | `foreman.y4m`, [Xiph Foreman CIF](https://media.xiph.org/video/derf/y4m/foreman_cif.y4m) |
| Game | `game.webm`, [SuperTux level 1 all coins run, Dabmasterars](https://commons.wikimedia.org/wiki/File:SuperTux_level_1_all_coins_run.webm) |
| Screen | `screen.webm`, [Editing a table using the visual editor, Neil Shah-Quinn (WMF)](https://commons.wikimedia.org/wiki/File:Editing_a_table_using_the_visual_editor.webm) |

Extract the original frames with FFmpeg 7.1.1.

```sh
ffmpeg -v error -xerror -i foreman.y4m -f rawvideo -pix_fmt yuv420p foreman.yuv
ffmpeg -v error -xerror -i game.webm -ss 20 -vf fps=30 -an -frames:v 120 -pix_fmt yuv420p -f rawvideo game.yuv
ffmpeg -v error -xerror -i screen.webm -ss 4 -vf fps=30 -an -frames:v 120 -pix_fmt yuv420p -f rawvideo screen.yuv
```

The sizes are 352×288, 1280×720 and 1080×708. Then scale the first 120 frames to each target size and replay them at 60 Hz, without repeating frames or interpolating motion.

```sh
ffmpeg -f rawvideo -pix_fmt yuv420p -s INPUT_SIZE -r 60 -i INPUT \
  -vf scale=W:H:flags=lanczos -frames:v 120 -f rawvideo OUTPUT
```

## Hashes

| Input | SHA-256 I420, 720p | SHA-256 I420, 1080p |
|---|---|---|
| Camera | 8ac9d4199e86fa1d46bb3c76c102ce2f3acb1e6060555ea80445fd5f4f1127ea | 9546194c9599736eb1880f6e0e6ed1ad0d00157e5bb2d9ae34aa34d7bd70ec39 |
| Game | 5ddfcf11a374e4d301679c398c63af03fed20e5914498543bec31be81022dab8 | 1eae065cea9060a85e23e35aa2590a8cf6913ff5094fe06db7d3e1978cb1f081 |
| Screen | bd6086afa0977222110138197dd3c69e0cb217e57331b433d25b6f992596ca78 | 16f04f801f874b1869e9e8ddfa2e6b1c89b1a1cbc59a22cba33f0d71f25ff059 |

Check the hashes before measuring. A different FFmpeg version can scale differently.
