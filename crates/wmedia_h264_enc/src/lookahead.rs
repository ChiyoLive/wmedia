//! Bounded display-order analysis shared by streaming and recording.
use super::{Error, Frame, H264Encoder, Output, Packet, Slice, Video, Yuv420p};
use std::collections::VecDeque;

/// Frame buffering policy, independent of profile and search effort.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EncodingMode {
    /// Emit the accepted frame immediately.
    #[default]
    ZeroLatency,
    /// Keep ten future frames for streaming decisions.
    Live,
    /// Inspect up to forty future frames for recording.
    Recording,
}

impl EncodingMode {
    /// Future frames needed before steady-state output. No reordering yet.
    pub const fn lookahead(self) -> usize {
        match self {
            Self::ZeroLatency => 0,
            Self::Live => 10,
            Self::Recording => 40,
        }
    }
}

const W: usize = 32;
const H: usize = 18;

// Bounded work even at high resolutions. Sample a centered 2x2 patch per
// cell. Compare both position and the overall distribution for hard cuts.
struct Preview {
    luma: [u8; W * H],
    hist: [u16; 16],
}

impl Preview {
    fn new(input: &Frame<Yuv420p>) -> Self {
        let frame = input.view();
        let y = frame.plane(0).expect("I420 luma");
        let size = frame.size();
        let width = size.width.get() as usize;
        let height = size.height.get() as usize;
        let mut hist = [0; 16];
        let luma = std::array::from_fn(|i| {
            let x = ((2 * (i % W) + 1) * width / (2 * W)).min(width - 2);
            let row = ((2 * (i / W) + 1) * height / (2 * H)).min(height - 2);
            let pos = row * y.stride + x;
            let pair = |k: usize| u16::from(y.data[k]) + u16::from(y.data[k + 1]);
            let avg = ((pair(pos) + pair(pos + y.stride) + 2) / 4) as u8;
            hist[usize::from(avg / 16)] += 1;
            avg
        });
        Self { luma, hist }
    }

    fn distance(&self, other: &Self) -> u32 {
        self.luma
            .iter()
            .zip(&other.luma)
            .map(|(a, b)| u32::from(a.abs_diff(*b)))
            .sum::<u32>()
            / (W * H) as u32
    }

    fn cut(&self, other: &Self) -> bool {
        let change: usize = self
            .hist
            .iter()
            .zip(&other.hist)
            .map(|(a, b)| usize::from(a.abs_diff(*b)))
            .sum();
        change > W * H && self.distance(other) > 32
    }
}

struct Entry {
    frame: Frame<Yuv420p>,
    preview: Preview,
    force: bool,
    rate: Option<u32>,
}

pub(super) struct Lookahead {
    mode: EncodingMode,
    queue: VecDeque<Entry>,
    previous: Option<Preview>,
    pub next_rate: Option<u32>,
}

impl Lookahead {
    pub fn full(&self) -> bool {
        self.queue.len() > self.mode.lookahead()
    }

    pub fn push(&mut self, frame: Frame<Yuv420p>, force: bool) {
        self.queue.push_back(Entry {
            preview: Preview::new(&frame),
            frame,
            force,
            rate: self.next_rate.take(),
        });
    }

    pub fn clear(&mut self) {
        self.queue.clear();
        self.previous = None;
        self.next_rate = None;
    }

    pub fn receive(&mut self, encoder: &mut H264Encoder) -> Result<Output<Packet<Video>>, Error> {
        if !encoder.finished && !self.full() {
            return Ok(Output::NeedInput);
        }
        let Some(head) = self.queue.front() else {
            return Ok(Output::End);
        };
        let future = self.queue.get(1);
        let changed = self.previous.as_ref().is_some_and(|p| p.cut(&head.preview));
        // A one-frame flash returns to the old scene. Keep the old anchor
        // through the flash so its falling edge cannot trigger another IDR.
        let flash = changed
            && self
                .previous
                .as_ref()
                .zip(future)
                .is_some_and(|(old, next)| old.distance(&next.preview) < 12);
        let idr = head.force || encoder.position == 0 || (changed && !flash);
        // Count likely reuses of the current picture, ending at the
        // next random access point or when the scene no longer resembles
        // this frame. Do not carry importance across a requested cut.
        let remaining = encoder.interval - if idr { 1 } else { encoder.position + 1 };
        let reuse = self
            .queue
            .iter()
            .skip(1)
            .take(remaining as usize)
            .take_while(|n| !n.force && head.preview.distance(&n.preview) <= 8)
            .count();
        let offset = if flash && !idr {
            3
        } else if !idr && future.is_some_and(|n| n.force || head.preview.cut(&n.preview)) {
            2
        } else if idr && reuse >= 4 {
            if reuse >= 16 { -2 } else { -1 }
        } else {
            0
        };
        let prior = encoder.rate;
        if let Some(rate) = head.rate {
            encoder.rate.set_bitrate(rate)?;
        }
        let kind = if idr {
            Slice::Idr(encoder.id)
        } else if flash {
            Slice::Disposable(encoder.next_reference)
        } else {
            Slice::Predicted(encoder.next_reference)
        };
        let packet = match encoder.encode(&head.frame, kind, offset) {
            Ok(packet) => packet,
            Err(error) => {
                // Accepted frames are owned by the session. Never advance
                // the queue past an unencodable frame. Reset discards it.
                encoder.rate = prior;
                return Err(error);
            }
        };
        let emitted = self.queue.pop_front().expect("queued input");
        if !flash || idr {
            self.previous = Some(emitted.preview);
        }
        Ok(Output::Ready(packet))
    }
}

impl H264Encoder {
    /// Select buffering on a fresh or reset session. The queue owns at most
    /// `mode.lookahead() + 1` frames. Call finish and receive to drain the tail.
    pub fn set_encoding_mode(&mut self, mode: EncodingMode) -> Result<(), Error> {
        if self.finished || self.last_qp.is_some() || self.in_flight() != 0 {
            return Err(Error::Range);
        }
        if let Some(rate) = self.lookahead.as_ref().and_then(|l| l.next_rate) {
            self.rate.set_bitrate(rate)?;
        }
        self.lookahead = (mode != EncodingMode::ZeroLatency).then(|| {
            Box::new(Lookahead {
                mode,
                queue: VecDeque::with_capacity(mode.lookahead() + 1),
                previous: None,
                next_rate: None,
            })
        });
        Ok(())
    }

    /// Current software buffering policy.
    pub fn encoding_mode(&self) -> EncodingMode {
        self.lookahead
            .as_ref()
            .map_or(EncodingMode::ZeroLatency, |l| l.mode)
    }

    /// Accepted frames whose packets have not yet been returned.
    pub fn in_flight(&self) -> usize {
        self.lookahead
            .as_ref()
            .map_or(usize::from(self.ready.is_some()), |l| l.queue.len())
    }
}
