# wmedia

Feature-gated facade for wmedia components. Enable only the components your application uses.

The default build re-exports `wmedia_core` as `wmedia::core`. Optional features match the module names. `rayon` lets every enabled codec run on a thread pool of the application. Some modules are still placeholders.

See [CPU frames and file audio](UNIVERSAL.md) and the [Chinese guide](UNIVERSAL.zh.md) for runnable examples, measured limits and application checks.

Enable `scale` for [CPU pixel conversion and resizing](../wmedia_scale/README.md). The [analysis example](examples/scale.rs) needs only this feature. The [encoding example](examples/scale_encode.rs) also uses `h264_enc`.

Enable `audio` for [AAC-LC encoding and decoding](../wmedia_audio/README.md). The optional `he-aac` feature enables `audio` and adds HE-AAC v1 and v2 decoding. The separate `aac` feature exposes stream descriptions only.

Enable `format` for [recording and container input](../wmedia_format/README.md). `wmedia::format::demux` reads MP4, fMP4, MOV, MKV, WebM, MPEG-TS, FLV, WAVE, native FLAC, MP3 and single-stream Ogg and delivers packets from `wmedia::core`. Enable a decoder separately when you need decoded frames or sound.

Enable `audio_file` for [file playback](../wmedia_audio_file/README.md). This includes `format` and adds a synchronous decoder for selected audio samples. The [example](examples/audio_file.rs) lists tracks, seeks and replays audio. Add `he-aac` to decode SBR and parametric stereo. It also enables full history when seeking MP4 tracks which may use those tools.
