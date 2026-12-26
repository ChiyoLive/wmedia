//! Drives the VP9 decoders with IVF files.
use super::{Backend, Command};
use crate::Result;

/// Run a command.
pub fn run(command: Command) -> Result<()> {
    #[cfg(all(windows, target_pointer_width = "64"))]
    use wmedia_hw::d3d::Interface;
    match command.backend() {
        Backend::Software => Err("only GPUs decode VP9, so choose another --backend".into()),
        #[cfg(all(windows, target_pointer_width = "64"))]
        Backend::D3d12 => super::run(gpu::hardware(Interface::D3d12)?, command),
        #[cfg(all(windows, target_pointer_width = "64"))]
        Backend::D3d11 => super::run(gpu::hardware(Interface::D3d11)?, command),
    }
}

#[cfg(all(windows, target_pointer_width = "64"))]
mod gpu {
    use crate::{
        Result,
        video::dec::{
            gpu::{Hardware, Kind},
            ivf::Ivf,
        },
    };
    use std::{io, path::Path};
    use wmedia_core::{Bytes, Codec as _, CodecParameters};
    use wmedia_hw::{
        d3d::{Device, Interface},
        dxva::{DecoderConfig, Gpu, Vp9Decoder},
    };
    use wmedia_vp9::{FRAMES, Vp9};

    pub(super) fn hardware(interface: Interface) -> Result<Hardware<Vp9>> {
        Hardware::new(interface)
    }

    impl Kind for Vp9 {
        type Decoder = Vp9Decoder;
        type Packets = Ivf;

        // A GPU that decodes 10 bits also decodes 8.
        fn supports(gpu: &Gpu) -> bool {
            gpu.vp9_ten_bit.is_ok()
        }

        fn parameters() -> CodecParameters {
            CodecParameters {
                codec: Vp9::ID,
                framing: FRAMES,
                init_data: Bytes::new(),
            }
        }

        fn open(device: Device, config: DecoderConfig) -> Result<Vp9Decoder> {
            Ok(Vp9Decoder::new(device, config)?)
        }

        fn packets(path: &Path) -> io::Result<Ivf> {
            Ivf::open(path)
        }
    }
}
