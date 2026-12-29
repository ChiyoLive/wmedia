//! Drives the H.265 decoders with raw Annex B streams.
use super::{Backend, Command};
use crate::Result;

/// Run a command.
pub fn run(command: Command) -> Result<()> {
    #[cfg(all(windows, target_pointer_width = "64"))]
    use wmedia_hw::d3d::Interface;
    match command.backend() {
        Backend::Software => Err("only GPUs decode H.265, so choose another --backend".into()),
        #[cfg(all(windows, target_pointer_width = "64"))]
        Backend::D3d12 => super::run(gpu::hardware(Interface::D3d12)?, command),
        #[cfg(all(windows, target_pointer_width = "64"))]
        Backend::D3d11 => super::run(gpu::hardware(Interface::D3d11)?, command),
        #[cfg(all(windows, target_pointer_width = "64"))]
        Backend::Mf => Err(super::ONLY_H264.into()),
    }
}

#[cfg(all(windows, target_pointer_width = "64"))]
mod gpu {
    use crate::{
        Result,
        video::dec::{
            Splitter, Units,
            gpu::{Hardware, Kind},
        },
    };
    use std::{io, path::Path};
    use wmedia_core::{Bytes, Codec as _, CodecParameters};
    use wmedia_h265::{ANNEX_B, AccessUnits, H265};
    use wmedia_hw::{
        d3d::{Device, Interface},
        dxva::{DecoderConfig, Gpu, H265Decoder},
    };

    pub(super) fn hardware(interface: Interface) -> Result<Hardware<H265>> {
        Hardware::new(interface)
    }

    impl Splitter for AccessUnits {
        fn push(&mut self, data: &[u8], output: impl FnMut(Bytes)) {
            self.push(data, output);
        }

        fn finish(&mut self, output: impl FnMut(Bytes)) {
            self.finish(output);
        }
    }

    impl Kind for H265 {
        type Decoder = H265Decoder;
        type Packets = Units<AccessUnits>;

        // A GPU that decodes 10 bits also decodes 8.
        fn supports(gpu: &Gpu) -> bool {
            gpu.h265_ten_bit.is_ok()
        }

        fn parameters() -> CodecParameters {
            CodecParameters {
                codec: H265::ID,
                framing: ANNEX_B,
                init_data: Bytes::new(),
            }
        }

        fn open(device: Device, config: DecoderConfig) -> Result<H265Decoder> {
            Ok(H265Decoder::new(device, config)?)
        }

        fn packets(path: &Path) -> io::Result<Self::Packets> {
            Units::open(path)
        }
    }
}
