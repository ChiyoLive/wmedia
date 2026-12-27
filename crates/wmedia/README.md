# wmedia

Feature-gated facade for wmedia components. Enable only the components your application uses.

The default build re-exports `wmedia_core` as `wmedia::core`. Optional features match the module names. `rayon` lets every enabled codec run on a thread pool of the application. Some modules are still placeholders.

Enable `audio` for [AAC-LC encoding and decoding](../wmedia_audio/README.md). The optional `he-aac` feature enables `audio` and adds HE-AAC v1 and v2 decoding. The separate `aac` feature exposes stream descriptions only.

Enable `format` for [recording and container input](../wmedia_format/README.md). `wmedia::format::demux` reads MP4, fMP4, MOV, MKV, WebM, MPEG-TS and FLV and delivers packets from `wmedia::core`. Enable a decoder separately when you need decoded frames or sound.
