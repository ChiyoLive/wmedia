# wmedia

Feature-gated facade for wmedia components.

wmedia has fine-grained features. By default it compiles no implementation of any codec or container, and each one has to be enabled explicitly. wmedia grants no license to any third-party patent. Make your own assessment, then enable the combination you need. See the [patent notice](../../README.md#license-and-intellectual-property).

```toml
# Play AAC-LC and Opus from MP4 and Matroska files
wmedia = { git = "https://github.com/ChiyoLive/wmedia", features = ["mp4_demux", "mkv_demux", "audio_file", "aac_dec", "opus_dec"] }
```

## Features

A feature enables the module it needs, but never another codec or container. To play an MP3 file, enable `mp3_dec` and `mp3_demux`. Without a feature its code is not part of the build. Files and tracks that need it return an error or a reason that names the missing feature.

### Codecs in software

| Feature | Compiles | Module |
|---|---|---|
| `h264_enc` | [H.264 encoder](../wmedia_h264_enc/README.md) | `h264_enc` |
| `h264_dec` | [H.264 decoder](../wmedia_h264_dec/README.md) | `h264_dec` |
| `vp8_dec` | [VP8 decoder](../wmedia_vpx_dec/README.md) | `vpx_dec` |
| `vp9_dec` | [VP9 decoder](../wmedia_vpx_dec/README.md) | `vpx_dec` |
| `aac_enc` | [AAC-LC encoder](../wmedia_audio/README.md) | `audio` |
| `aac_dec` | [AAC-LC decoder](../wmedia_audio/README.md#decode-aac), also for `audio_file` | `audio` |
| `he_aac_dec` | HE-AAC v1 and v2 for `aac_dec`. Has no effect without it | |
| `opus_enc` | [Opus encoder](../wmedia_opus/README.md) | `opus` |
| `opus_dec` | [Opus decoder](../wmedia_opus/README.md), also for `audio_file` | `opus` |
| `mp3_dec` | MP3 decoder for [files](../wmedia_audio_file/README.md) | `audio_file` |
| `flac_dec` | FLAC decoder for files | `audio_file` |
| `vorbis_dec` | Vorbis decoder for files | `audio_file` |

### Codecs of the GPU

These exist on 64-bit Windows. On other targets they compile nothing. See [wmedia_hw](../wmedia_hw/README.md).

| Feature | Compiles | Module |
|---|---|---|
| `h264_nvenc` | H.264 encoding with NVENC | `hw::nvenc` |
| `h264_dxva` | H.264 decoding through Direct3D 12 and 11 | `hw::dxva` |
| `h265_dxva` | H.265 decoding through Direct3D 12 and 11 | `hw::dxva` |
| `vp9_dxva` | VP9 decoding through Direct3D 12 and 11 | `hw::dxva` |
| `av1_dxva` | AV1 decoding through Direct3D 12 and 11 | `hw::dxva` |

### Codecs of the operating system

These use codecs that are already installed, so no implementation of the codec is compiled. They exist on 64-bit Windows, and compile nothing on other targets. See [wmedia_hw](../wmedia_hw/README.md#media-foundation).

| Feature | Compiles | Module |
|---|---|---|
| `h264_mf_enc` | H.264 encoding with the encoders of Windows and of the GPU vendors | `hw::mf` |
| `h264_mf_dec` | H.264 decoding with the decoder of Windows | `hw::mf` |
| `aac_mf_enc` | AAC-LC encoding with the encoder of Windows | `hw::mf` |
| `aac_mf_dec` | AAC-LC and HE-AAC decoding with the decoder of Windows. For `audio_file` the application [passes it in](../wmedia_audio_file/README.md#other-decoders) | `hw::mf` |

### Containers

All of them are in the module `format`. See [wmedia_format](../wmedia_format/README.md).

| Feature | Compiles |
|---|---|
| `mp4_demux` | Reader for MP4, fMP4 and MOV |
| `mkv_demux` | Reader for MKV and WebM |
| `flv_demux` | Reader for FLV |
| `mpeg_ts_demux` | Reader for MPEG-TS |
| `wave_demux` | Reader for WAVE |
| `flac_demux` | Reader for native FLAC |
| `mp3_demux` | Reader for MP3 files |
| `ogg_demux` | Reader for Ogg with one Opus or Vorbis stream |
| `mp4_mux` | Writer for MP4 and fMP4, and recovery of interrupted recordings |
| `flv_mux` | Writer for FLV |
| `mpeg_ts_mux` | Writer for MPEG-TS |

### Shared parts

These contain interfaces, stream descriptions and headers. None of them has an encoder, a decoder or a container alone.

| Feature | Compiles |
|---|---|
| `h264`, `h265`, `vp9`, `av1`, `aac`, `opus` | Stream descriptions and headers of the codec |
| `format` | What the containers share |
| `audio` | The [stereo downmix](../wmedia_audio/README.md) and what the AAC codecs share |
| `audio_file` | [Playback of an audio track](../wmedia_audio_file/README.md) with trimming and seeks. Decodes only PCM alone, or with a decoder that the application passes in. Enables `format` |
| `hw` | Devices and textures of Direct3D |
| `scale` | [CPU pixel conversion and resizing](../wmedia_scale/README.md) |
| `dsp` | [Kernels](../wmedia_dsp/README.md) of the enabled codecs |
| `rayon` | Lets every enabled video codec in software run on a thread pool of the application |

## Check a build

Cargo joins the features that all dependencies ask for. This lists what an application really compiles:

```sh
cargo tree -e features -i wmedia
```

The [feature test](tests/features.rs) enables each feature alone and checks that no other codec or container comes with it.

## Examples

- [scale.rs](examples/scale.rs) converts and resizes pictures and needs only `scale`. [scale_encode.rs](examples/scale_encode.rs) also uses `h264_enc`.
- [audio_file.rs](examples/audio_file.rs) lists tracks, seeks and replays audio. It needs `audio_file` and the containers and decoders of the file.
