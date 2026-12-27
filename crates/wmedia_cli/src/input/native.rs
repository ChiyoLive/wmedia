//! Drive the public decoder sessions to display order before clipping or retiming.
mod clock;
#[cfg(all(windows, target_pointer_width = "64"))]
mod windows;

use super::{Args, Format, Result, packets::Packets};
use clock::Clock;
use std::{error::Error, time::Duration};
use wmedia::{
    core::{Codec, Decoder, Frame, Output, Packet, SubmitError, Video, Yuv420p},
    format::demux,
    h264::{self, H264},
    h264_dec::{self, H264Decoder},
};

type Picture = Frame<Yuv420p>;

/// Auto can try an external decoder only before encoding and only for an
/// unsupported input. Preserve corruption, IO errors and resource limits.
pub(super) fn unavailable(error: &(dyn Error + 'static)) -> bool {
    #[cfg(all(windows, target_pointer_width = "64"))]
    if windows::unavailable(error) {
        return true;
    }
    matches!(error.downcast_ref(), Some(demux::Error::Unsupported(_)))
        || matches!(error.downcast_ref(), Some(h264_dec::Error::Unsupported(_)))
        || matches!(error.downcast_ref(), Some(h264::Error::Unsupported(_)))
}

enum Decode {
    Software(Box<H264Decoder>),
    #[cfg(all(windows, target_pointer_width = "64"))]
    Hardware(Box<windows::Hardware>),
}

impl Decode {
    fn new(first: Packet<Video>, capacity: usize) -> Result<Self> {
        if first.stream.codec.codec == H264::ID {
            let mut decoder = Box::<H264Decoder>::default();
            submit(&mut *decoder, first)?;
            return Ok(Self::Software(decoder));
        }
        #[cfg(all(windows, target_pointer_width = "64"))]
        {
            windows::Hardware::new(first, capacity).map(|decoder| Self::Hardware(Box::new(decoder)))
        }
        #[cfg(not(all(windows, target_pointer_width = "64")))]
        {
            let _ = capacity;
            Err(demux::Error::Unsupported(first.stream.codec.codec.0).into())
        }
    }

    fn next(&mut self, packets: &mut Packets) -> Result<Option<Picture>> {
        match self {
            Self::Software(decoder) => receive(&mut **decoder, packets),
            #[cfg(all(windows, target_pointer_width = "64"))]
            Self::Hardware(decoder) => decoder.next(packets),
        }
    }
}

fn submit<D>(decoder: &mut D, packet: Packet<Video>) -> Result<()>
where
    D: Decoder<Media = Video> + ?Sized,
    D::Error: Error + Send + Sync + 'static,
{
    match decoder.send(packet) {
        Ok(()) => Ok(()),
        Err(SubmitError::Failed(_, error)) => Err(error.into()),
        Err(SubmitError::Unsupported(packet)) => {
            Err(demux::Error::Unsupported(packet.stream.codec.framing.0).into())
        }
        Err(SubmitError::Full(_) | SubmitError::Finished(_)) => {
            Err("video decoder rejected requested input".into())
        }
    }
}

fn receive<D>(decoder: &mut D, packets: &mut Packets) -> Result<Option<D::Frame>>
where
    D: Decoder<Media = Video> + ?Sized,
    D::Error: Error + Send + Sync + 'static,
{
    loop {
        match decoder.receive()? {
            Output::Ready(frame) => return Ok(Some(frame)),
            Output::End => return Ok(None),
            Output::Pending => {
                let timeout = Duration::from_secs(30);
                let since = std::time::Instant::now();
                if !decoder.wait(timeout) && since.elapsed() >= timeout {
                    return Err("timed out waiting for video decoder".into());
                }
            }
            Output::NeedInput => match packets.next()? {
                None => decoder.finish()?,
                Some(packet) => submit(decoder, packet)?,
            },
        }
    }
}

pub(super) struct Reader {
    pub format: Format,
    packets: Packets,
    decoder: Decode,
    clock: Clock,
    previous: Option<Picture>,
    pending: Option<(i64, Picture)>,
}

impl Reader {
    pub fn open(args: &Args, capacity: usize, mut packets: Packets) -> Result<Self> {
        let clock = Clock::new(args, &mut packets)?;
        let first = packets
            .next()?
            .ok_or("no video packets at requested position")?;
        let stream = first.stream.clone();
        let decoder = Decode::new(first, capacity)?;
        let mut reader = Self {
            format: Format {
                size: stream.media,
                interval: clock.interval,
            },
            packets,
            decoder,
            clock,
            previous: None,
            pending: None,
        };
        // Do not commit the encoder or a file header until the decoder has
        // accepted the stream, including parameter sets carried in-band.
        let size = reader
            .peek()?
            .ok_or("no input frames in selected range")?
            .view()
            .size();
        reader.format.size = size;
        if (size.width.get() | size.height.get()) & 1 != 0 {
            return Err("I420 requires even video dimensions".into());
        }
        eprintln!("wmedia input: {}", stream.codec.codec.0);
        Ok(reader)
    }

    // Keep at most the last displayed frame and one future picture. Holding
    // an image across a capture gap only clones a shared frame handle.
    fn peek(&mut self) -> Result<Option<&Picture>> {
        if self.clock.done() {
            return Ok(None);
        }
        while self.pending.is_none() {
            let Some(frame) = self.decoder.next(&mut self.packets)? else {
                return Ok(None);
            };
            let slot = self.clock.position(frame.pts)?;
            if slot < 0 {
                continue;
            } // MP4 edit preroll
            if slot < self.clock.next {
                self.previous = Some(frame);
                continue;
            }
            if self.previous.is_none() {
                self.clock.next = slot;
                if self.clock.done() {
                    return Ok(None);
                }
            }
            if slot - self.clock.next > 10_000 {
                return Err("video timestamp gap exceeds 10000 frames".into());
            }
            self.pending = Some((slot, frame));
        }
        let (slot, picture) = self.pending.as_ref().unwrap();
        let picture = if *slot == self.clock.next {
            picture
        } else {
            self.previous.as_ref().unwrap()
        };
        if picture.damaged {
            return Err("damaged input video frame".into());
        }
        Ok(Some(picture))
    }

    pub fn next(&mut self) -> Result<Option<Picture>> {
        let Some(frame) = self.peek()?.cloned() else {
            return Ok(None);
        };
        if frame.view().size() != self.format.size {
            return Err("video dimensions changed during encoding".into());
        }
        if self
            .pending
            .as_ref()
            .is_some_and(|(slot, _)| *slot == self.clock.next)
        {
            self.previous = self.pending.take().map(|(_, frame)| frame);
        }
        self.clock.next = self
            .clock
            .next
            .checked_add(1)
            .ok_or("frame count overflow")?;
        Ok(Some(frame))
    }
}
