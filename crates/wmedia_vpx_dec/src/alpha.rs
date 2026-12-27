//! Transparent pictures, whose alpha is the luma of a second stream.
use crate::Error;
use std::{collections::VecDeque, task::Waker, time::Duration};
use wmedia_core::{
    AnyFrame, Bytes, Decoder, Output, Packet, PixelFormat, Session, SharedPlane, SubmitError,
    TimeBase, Timestamp, Video,
};

/// Decodes the colors and the alpha of WebM tracks with transparency.
///
/// Both are streams of the same format, so it takes two decoders of the same
/// type, a [Vp8Decoder](crate::Vp8Decoder) or a
/// [Vp9Decoder](crate::Vp9Decoder). They can share one thread pool. Every frame
/// has the layout [Yuva420p](wmedia_core::Yuva420p) and shares the memory of
/// both decoders.
///
/// The calls behave as those of the decoders, except that
/// [send](Self::send) takes the alpha, too.
pub struct AlphaDecoder<D> {
    color: D,
    alpha: D,
    // Packets whose colors have no frame yet. The decoders get the numbers
    // instead of the timestamps, which can repeat or be missing.
    sent: VecDeque<Sent>,
    next: i64,
    // Alpha that its decoder did not accept yet.
    held: VecDeque<Packet<Video>>,
    frames: VecDeque<AnyFrame>,
    // Colors that wait for their alpha.
    waiting: Option<(Sent, AnyFrame)>,
    finishing: Finishing,
    opaque: Option<SharedPlane>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Finishing {
    No,
    // The decoder of the alpha does not know yet, because packets are held.
    Requested,
    Done,
}

#[derive(Clone, Copy)]
struct Sent {
    number: i64,
    pts: Option<i64>,
    time_base: TimeBase,
    has_alpha: bool,
}

enum Alpha {
    Frame(AnyFrame),
    /// There will be none for this picture.
    Missing,
    Pending,
}

fn number(frame: &AnyFrame) -> i64 {
    frame.pts.map_or(i64::MIN, |pts| pts.ticks)
}

impl<D> AlphaDecoder<D>
where
    D: Decoder<Media = Video, Frame: Into<AnyFrame>> + Session<Error = Error>,
{
    /// Combine two new decoders.
    pub fn new(color: D, alpha: D) -> Self {
        Self {
            color,
            alpha,
            sent: VecDeque::new(),
            next: 0,
            held: VecDeque::new(),
            frames: VecDeque::new(),
            waiting: None,
            finishing: Finishing::No,
            opaque: None,
        }
    }

    /// Decode one packet and its alpha, which containers store next to it.
    /// Without any the picture is opaque.
    pub fn send(
        &mut self,
        packet: Packet<Video>,
        alpha: Option<&Bytes>,
    ) -> Result<(), SubmitError<Packet<Video>, Error>> {
        if self.finishing != Finishing::No {
            return Err(SubmitError::Finished(packet));
        }
        if let Err(error) = self.flush() {
            return Err(SubmitError::Failed(packet, error));
        }
        if !self.held.is_empty() {
            return Err(SubmitError::Full(packet));
        }
        let sent = Sent {
            number: self.next,
            pts: packet.timing.pts,
            time_base: packet.stream.time_base,
            has_alpha: alpha.is_some(),
        };
        let mut color = packet;
        color.timing.pts = Some(sent.number);
        let held = alpha.map(|data| Packet {
            data: data.clone(),
            ..color.clone()
        });
        let restore = |mut packet: Packet<Video>| {
            packet.timing.pts = sent.pts;
            packet
        };
        self.color.send(color).map_err(|error| match error {
            SubmitError::Full(p) => SubmitError::Full(restore(p)),
            SubmitError::Finished(p) => SubmitError::Finished(restore(p)),
            SubmitError::Unsupported(p) => SubmitError::Unsupported(restore(p)),
            SubmitError::Failed(p, error) => SubmitError::Failed(restore(p), error),
        })?;
        self.next += 1;
        self.sent.push_back(sent);
        self.held.extend(held);
        // An error in the alpha shows up with its picture or the next call.
        Ok(())
    }

    // Give the held packets to the decoder of the alpha.
    fn flush(&mut self) -> Result<(), Error> {
        while let Some(packet) = self.held.pop_front() {
            match self.alpha.send(packet) {
                Ok(()) => {}
                Err(SubmitError::Full(packet)) => {
                    self.held.push_front(packet);
                    match self.alpha.receive()? {
                        Output::Ready(frame) => self.frames.push_back(frame.into()),
                        _ => return Ok(()),
                    }
                }
                Err(SubmitError::Failed(_, error)) => return Err(error),
                Err(_) => return Err(Error::InvalidData),
            }
        }
        if self.finishing == Finishing::Requested {
            self.finishing = Finishing::Done;
            self.alpha.finish()?;
        }
        Ok(())
    }

    // The alpha for a packet.
    fn alpha(&mut self, wanted: i64) -> Result<Alpha, Error> {
        loop {
            self.flush()?;
            while let Some(frame) = self.frames.front() {
                if number(frame) > wanted {
                    return Ok(Alpha::Missing);
                }
                let frame = self.frames.pop_front();
                if let Some(frame) = frame.filter(|frame| number(frame) == wanted) {
                    return Ok(Alpha::Frame(frame));
                }
            }
            match self.alpha.receive()? {
                Output::Ready(frame) => self.frames.push_back(frame.into()),
                Output::Pending => return Ok(Alpha::Pending),
                Output::NeedInput | Output::End if self.held.is_empty() => {
                    return Ok(Alpha::Missing);
                }
                // There is room for the held packets now.
                Output::NeedInput | Output::End => {}
            }
        }
    }

    /// Receive one picture or a progress state.
    pub fn receive(&mut self) -> Result<Output<AnyFrame>, Error> {
        self.flush()?;
        if self.waiting.is_none() {
            let frame: AnyFrame = match self.color.receive()? {
                Output::Ready(frame) => frame.into(),
                // It would not be accepted before the held one.
                Output::NeedInput if !self.held.is_empty() => return Ok(Output::Pending),
                Output::NeedInput => return Ok(Output::NeedInput),
                Output::Pending => return Ok(Output::Pending),
                Output::End => return Ok(Output::End),
            };
            // Packets before it had no visible picture.
            while let Some(sent) = self.sent.pop_front() {
                if sent.number == number(&frame) {
                    self.waiting = Some((sent, frame));
                    break;
                }
            }
        }
        let Some((sent, _)) = self.waiting else {
            return Err(Error::InvalidData);
        };
        let alpha = match sent.has_alpha {
            true => self.alpha(sent.number)?,
            false => Alpha::Missing,
        };
        if matches!(alpha, Alpha::Pending) {
            return Ok(Output::Pending);
        }
        let Some((_, color)) = self.waiting.take() else {
            return Err(Error::InvalidData);
        };
        let mut damaged = color.damaged;
        let plane = match alpha {
            Alpha::Frame(frame) if frame.size() == color.size() => {
                if frame.format() != PixelFormat::Yuv420p {
                    return Err(Error::AlphaDepth);
                }
                damaged |= frame.damaged;
                frame.shared_planes().into_iter().next()
            }
            // Something was lost, unless there is no alpha.
            _ => {
                damaged |= sent.has_alpha;
                None
            }
        };
        if color.format() != PixelFormat::Yuv420p {
            return Err(Error::AlphaDepth);
        }
        let size = color.size();
        let mut planes = color.shared_planes();
        planes.push(plane.unwrap_or_else(|| self.opaque(size)));
        let mut frame = AnyFrame::from_planes(PixelFormat::Yuva420p, size, &planes)
            .ok_or(Error::InvalidData)?;
        frame.pts = sent.pts.map(|ticks| Timestamp {
            ticks,
            time_base: sent.time_base,
        });
        frame.color = color.color;
        frame.damaged = damaged;
        Ok(Output::Ready(frame))
    }

    fn opaque(&mut self, size: Video) -> SharedPlane {
        let [width, height] = [size.width, size.height].map(|v| v.get() as usize);
        match &self.opaque {
            Some(plane) if plane.stride == width && plane.data.len() == width * height => {
                plane.clone()
            }
            _ => self
                .opaque
                .insert(SharedPlane {
                    data: vec![255; width * height].into(),
                    stride: width,
                })
                .clone(),
        }
    }
}

impl<D> Session for AlphaDecoder<D>
where
    D: Decoder<Media = Video, Frame: Into<AnyFrame>> + Session<Error = Error>,
{
    type Error = Error;
    fn finish(&mut self) -> Result<(), Error> {
        if self.finishing == Finishing::No {
            self.finishing = Finishing::Requested;
            self.color.finish()?;
        }
        self.flush()
    }
    fn reset(&mut self) -> Result<(), Error> {
        self.sent.clear();
        self.held.clear();
        self.frames.clear();
        self.waiting = None;
        self.finishing = Finishing::No;
        self.color.reset()?;
        self.alpha.reset()
    }
    fn set_waker(&mut self, waker: &Waker) {
        self.color.set_waker(waker);
        self.alpha.set_waker(waker);
    }
    fn wait(&self, limit: Duration) -> bool {
        // Colors are received first, so only then the alpha is missing.
        match self.waiting {
            Some(_) => self.alpha.wait(limit),
            None => self.color.wait(limit) || (!self.held.is_empty() && self.alpha.wait(limit)),
        }
    }
}
