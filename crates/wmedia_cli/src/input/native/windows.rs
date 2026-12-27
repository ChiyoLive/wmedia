//! Decode the other video codecs supported by wmedia on 64-bit Windows.
use super::{Packets, Picture, Result, receive, submit};
use std::error::Error;
use wmedia::{
    av1::Av1,
    core::{AnyFrame, Codec, Decoder, FramePool, Packet, PixelFormat, Video, Yuv420p},
    format::demux,
    h265::{self, H265},
    hw::{d3d, dxva},
    vp9::Vp9,
};

pub(super) fn unavailable(error: &(dyn Error + 'static)) -> bool {
    matches!(
        error.downcast_ref(),
        Some(
            dxva::Error::NoDecoder
                | dxva::Error::NeedsCopy
                | dxva::Error::Unsupported(_)
                | dxva::Error::Device(_)
                | dxva::Error::PictureTooLarge
        )
    ) || error.is::<d3d::Error>()
        || matches!(error.downcast_ref(), Some(h265::Error::Unsupported(_)))
}

type Session = dyn Decoder<Media = Video, Frame = d3d::Frame, Error = dxva::Error>;

pub(super) struct Hardware {
    decoder: Box<Session>,
    download: d3d::Download,
    capacity: usize,
    pool: Option<(Video, FramePool<Yuv420p>)>,
}

impl Hardware {
    pub fn new(first: Packet<Video>, capacity: usize) -> Result<Self> {
        let stream = &first.stream;
        if !matches!(stream.codec.codec, H265::ID | Vp9::ID | Av1::ID) {
            return Err(demux::Error::Unsupported(stream.codec.codec.0).into());
        }
        let mut last = None;
        for adapter in d3d::adapters()? {
            for interface in [d3d::Interface::D3d12, d3d::Interface::D3d11] {
                match open(&first, adapter.luid, interface) {
                    Ok((decoder, download)) => {
                        eprintln!("wmedia DXVA: {} ({interface:?})", adapter.name);
                        return Ok(Self {
                            decoder,
                            download,
                            capacity,
                            pool: None,
                        });
                    }
                    Err(error) if unavailable(error.as_ref()) => last = Some(error),
                    Err(error) => return Err(error),
                }
            }
        }
        Err(last.unwrap_or_else(|| dxva::Error::NoDecoder.into()))
    }

    pub fn next(&mut self, packets: &mut Packets) -> Result<Option<Picture>> {
        let Some(frame) = receive(&mut *self.decoder, packets)? else {
            return Ok(None);
        };
        let pixels = self.download.frame(&frame)?;
        // Allocate for decoded dimensions only, never for unverified file metadata.
        let size = pixels.size();
        let pool = match &mut self.pool {
            Some((old, _)) if *old != size => {
                return Err("video dimensions changed during decoding".into());
            }
            Some((_, pool)) => pool,
            None => {
                let pool = FramePool::new(size, self.capacity).ok_or("invalid download pool")?;
                &mut self.pool.insert((size, pool)).1
            }
        };
        Ok(Some(planar(&pixels, pool)?))
    }
}

fn open(
    first: &Packet<Video>,
    luid: i64,
    interface: d3d::Interface,
) -> Result<(Box<Session>, d3d::Download)> {
    let stream = &first.stream;
    let device = d3d::Device::on_adapter(luid, interface)?;
    match dxva::check(&device, stream) {
        // VP9 and raw bitstreams describe the picture in-band.
        Ok(()) | Err(dxva::Error::MissingParameterSet) => {}
        Err(error) => return Err(error.into()),
    }
    let download = d3d::Download::new(&device)?;
    let config = dxva::DecoderConfig::default();
    let mut decoder: Box<Session> = match stream.codec.codec {
        H265::ID => Box::new(dxva::H265Decoder::new(device, config)?),
        Vp9::ID => Box::new(dxva::Vp9Decoder::new(device, config)?),
        Av1::ID => Box::new(dxva::Av1Decoder::new(device, config)?),
        _ => return Err(dxva::Error::NoDecoder.into()),
    };
    // Check the actual profile and dimensions before choosing an adapter.
    // The packet clone shares its bytes even if another device must try.
    submit(&mut *decoder, first.clone())?;
    Ok((decoder, download))
}

// DXVA returns NV12 or P010. Keep the upper eight bits of each sample,
// split UV and ignore padding on either side of the copy.
fn planar(input: &AnyFrame, pool: &mut FramePool<Yuv420p>) -> Result<Picture> {
    let bytes = match input.format() {
        PixelFormat::Nv12 => 1,
        PixelFormat::P010 => 2,
        _ => return Err(demux::Error::Unsupported("DXVA surface layout").into()),
    };
    let size = input.size();
    let width = size.width.get() as usize;
    let height = size.height.get() as usize;
    if (width | height) & 1 != 0 {
        return Err("I420 requires even video dimensions".into());
    }
    let mut frame = pool.try_acquire().ok_or("download pool exhausted")?;
    for plane in 0..3 {
        let chroma = usize::from(plane != 0);
        let source = input.plane(chroma).ok_or("missing DXVA plane")?;
        let (output, stride) = frame.plane_mut(plane).ok_or("missing I420 plane")?;
        let step = bytes << chroma;
        let offset = bytes - 1 + usize::from(plane == 2) * bytes;
        for row in 0..(height >> chroma) {
            let src = &source.data[row * source.stride..][..width * bytes];
            let dst = &mut output[row * stride..][..width >> chroma];
            if step == 1 {
                dst.copy_from_slice(src);
            } else {
                for (sample, group) in dst.iter_mut().zip(src.chunks_exact(step)) {
                    *sample = group[offset];
                }
            }
        }
    }
    let mut picture = frame.freeze();
    picture.pts = input.pts;
    picture.color = input.color;
    picture.damaged = input.damaged;
    Ok(picture)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wmedia::core::{ColorTags, SharedPlane, TimeBase, Timestamp};

    #[test]
    fn split_padded_nv12_and_p010_without_reading_past_the_last_row() {
        let size = Video::new(4, 2).unwrap();
        let mut pool = FramePool::new(size, 1).unwrap();
        for (format, bytes) in [(PixelFormat::Nv12, 1), (PixelFormat::P010, 2)] {
            let plane = |values: &[u8]| SharedPlane {
                stride: 6 * bytes,
                data: if bytes == 1 {
                    values.to_vec().into()
                } else {
                    // Nonzero low bits must not change the visible eight.
                    values
                        .iter()
                        .flat_map(|&x| [0xc0, x])
                        .collect::<Vec<_>>()
                        .into()
                },
            };
            let mut input = AnyFrame::from_planes(
                format,
                size,
                &[
                    plane(&[16, 20, 30, 40, 0, 0, 50, 60, 70, 235]),
                    plane(&[12, 34, 56, 78]),
                ],
            )
            .unwrap();
            input.pts = Some(Timestamp {
                ticks: 1001,
                time_base: TimeBase::new(1, 30_000).unwrap(),
            });
            input.color = Some(ColorTags::BT709);
            input.damaged = true;
            let result = planar(&input, &mut pool).unwrap();
            assert_eq!(result.pts, input.pts);
            assert_eq!(result.color, input.color);
            assert!(result.damaged);
            let pixels = result.view();
            let y = pixels.plane(0).unwrap();
            assert_eq!(&y.data[..4], &[16, 20, 30, 40]);
            assert_eq!(&y.data[y.stride..][..4], &[50, 60, 70, 235]);
            assert_eq!(&pixels.plane(1).unwrap().data[..2], &[12, 56]);
            assert_eq!(&pixels.plane(2).unwrap().data[..2], &[34, 78]);
        }
    }
}
