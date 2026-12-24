# wmedia

Feature-gated facade for wmedia components. Enable only the components your application uses.

The default build re-exports `wmedia_core` as `wmedia::core`. Optional features match the module names. `h264_rayon` and `h264_dec_rayon` add thread pools to the H.264 encoder and decoder. Some modules are still placeholders.
