//! Drives the decoders on the GPU.
use super::{Codec, Feature, Picture};
use crate::Result;
use std::{
    io::{self, Write},
    marker::PhantomData,
    path::Path,
};
use wmedia_core::{Bytes, CodecParameters, Decoder, PixelFormat, Plane, Session, Timestamp, Video};
use wmedia_hw::{
    d3d::{Device, Download, Frame, Interface},
    dxva::{self, DecoderConfig, Error, Gpu},
};

/// What differs between the formats.
pub(in crate::video) trait Kind {
    type Decoder: Decoder<Media = Video, Frame = Frame> + Session<Error = Error>;
    type Packets: Iterator<Item = io::Result<Bytes>>;

    fn supports(gpu: &Gpu) -> bool;
    fn parameters() -> CodecParameters;
    fn open(device: Device, config: DecoderConfig) -> Result<Self::Decoder>;
    fn packets(path: &Path) -> io::Result<Self::Packets>;
}

pub(in crate::video) struct Hardware<K> {
    device: Device,
    /// Pictures that the caller can hold at once.
    pub(in crate::video) frames: u8,
    download: Download,
    plane: Vec<u8>,
    kind: PhantomData<K>,
}

impl<K: Kind> Hardware<K> {
    pub(super) fn new(interface: Interface) -> Result<Self> {
        let gpus = dxva::probe()?;
        let gpu = gpus
            .iter()
            .find(|gpu| gpu.interface == interface && K::supports(gpu))
            .ok_or("no GPU decodes this format through this interface")?;
        Self::on(Device::on_adapter(gpu.adapter.luid, interface)?)
    }

    pub(in crate::video) fn on(device: Device) -> Result<Self> {
        Ok(Self {
            download: Download::new(&device)?,
            device,
            frames: DecoderConfig::default().frames,
            plane: Vec::new(),
            kind: PhantomData,
        })
    }
}

impl Picture for Frame {
    fn pts(&self) -> Option<Timestamp> {
        self.pts
    }

    fn damaged(&self) -> bool {
        self.damaged
    }

    fn size(&self) -> [usize; 2] {
        let size = Frame::size(self);
        [size.width, size.height].map(|v| v.get() as usize)
    }
}

impl<K: Kind> Codec for Hardware<K> {
    type Error = Error;
    type Decoder = K::Decoder;
    type Packets = K::Packets;

    fn parameters() -> CodecParameters {
        K::parameters()
    }

    fn open(&self, threads: usize) -> Result<K::Decoder> {
        if threads > 0 {
            return Err("a GPU decodes without threads".into());
        }
        let mut config = DecoderConfig::default();
        config.frames = self.frames;
        K::open(self.device.clone(), config)
    }

    fn packets(path: &Path) -> io::Result<K::Packets> {
        K::packets(path)
    }

    fn unsupported(error: &Error) -> Option<Feature> {
        match error {
            Error::Unsupported(feature) => Some(feature.to_string()),
            // Only the size is left, because the device was chosen for the rest.
            Error::NoDecoder => Some(error.to_string()),
            _ => None,
        }
    }

    fn download(&mut self, frame: &Frame) -> Result<()> {
        self.download.frame(frame)?;
        Ok(())
    }

    fn write(&mut self, frame: &Frame, output: &mut impl Write) -> Result<()> {
        let frame = self.download.frame(frame)?;
        let deep = frame.format() == PixelFormat::P010;
        // The copy has no padding.
        let plane = |i| frame.plane(i).ok_or("not NV12 or P010");
        self.convert(plane(0)?, deep, 0, 1, output)?;
        self.convert(plane(1)?, deep, 0, 2, output)?;
        self.convert(plane(1)?, deep, 1, 2, output)
    }
}

impl<K> Hardware<K> {
    /// Write every `step`th sample. FFmpeg has 10 bits at the lower end of 16,
    /// P010 at the upper one.
    fn convert(
        &mut self,
        plane: Plane<'_>,
        deep: bool,
        first: usize,
        step: usize,
        output: &mut impl Write,
    ) -> Result<()> {
        self.plane.clear();
        if deep {
            let samples = plane.data.as_chunks::<2>().0.iter();
            for sample in samples.skip(first).step_by(step) {
                let value = u16::from_le_bytes(*sample) >> 6;
                self.plane.extend(value.to_le_bytes());
            }
        } else {
            self.plane
                .extend(plane.data.iter().skip(first).step_by(step));
        }
        Ok(output.write_all(&self.plane)?)
    }
}
