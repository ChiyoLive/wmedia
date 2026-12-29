# wmedia_aac

The description of AAC streams, shared by encoders, decoders and containers. This crate has no platform or IO dependencies. The encoder and the decoder are in `wmedia_audio`.

`AudioSpecificConfig` reads and writes the initialization data of raw AAC access units (ISO/IEC 14496-3, 1.6.2.1) for the Main, LC, SSR and LTP object types. It understands both ways to signal SBR and parametric stereo, and program config elements with up to eight channels. `speakers` lists the channels of the decoded sound, and `elements` the parts of an access unit. `silence` writes an access unit without sound, which pushes the last samples out of a decoder. Height speakers and the error resilient object types return an error.

```rust
use wmedia_aac::{Aac, AudioSpecificConfig};
use wmedia_core::{Audio, StreamDesc, TimeBase};

let media = Audio {
    sample_rate: 48_000.try_into()?,
    channels: 2.try_into()?,
};
let config = AudioSpecificConfig::lc(media)?;
let stream = StreamDesc::for_codec::<Aac>(&config, TimeBase::from_sample_rate(media.sample_rate));
assert_eq!(stream.codec.init_data.as_ref(), [0x11, 0x90]);
assert_eq!(AudioSpecificConfig::read(&stream.codec.init_data)?, config);
# Ok::<(), Box<dyn std::error::Error>>(())
```
