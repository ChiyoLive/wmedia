//! A decoder that the application brings.
use crate::{Error, Result};
use std::{collections::VecDeque, num::NonZeroU32, task::Waker, time::Duration};
use wmedia_aac::AudioSpecificConfig;
use wmedia_core::{
    Audio, Decoder, Output, Packet, PacketTiming, PcmBlock, Rounding, Session, Speaker, StreamDesc,
    SubmitError, Timestamp,
};

// A decoder that keeps more packets than this has lost them.
const MOST_WAITING: usize = 256;

pub(crate) type AnyError = Box<dyn std::error::Error + Send + Sync>;

/// [Decoder] without its error type.
trait Plug: Send {
    fn send(
        &mut self,
        packet: Packet<Audio>,
    ) -> std::result::Result<(), SubmitError<Packet<Audio>, AnyError>>;
    fn receive(&mut self) -> std::result::Result<Output<PcmBlock>, AnyError>;
    fn finish(&mut self) -> std::result::Result<(), AnyError>;
    fn reset(&mut self) -> std::result::Result<(), AnyError>;
    fn set_waker(&mut self, waker: &Waker);
    fn wait(&self, limit: Duration) -> bool;
}

impl<D> Plug for D
where
    D: Decoder<Media = Audio, Frame = PcmBlock> + Send,
    D::Error: std::error::Error + Send + Sync + 'static,
{
    fn send(
        &mut self,
        packet: Packet<Audio>,
    ) -> std::result::Result<(), SubmitError<Packet<Audio>, AnyError>> {
        Decoder::send(self, packet).map_err(|e| match e {
            SubmitError::Full(p) => SubmitError::Full(p),
            SubmitError::Finished(p) => SubmitError::Finished(p),
            SubmitError::Unsupported(p) => SubmitError::Unsupported(p),
            SubmitError::Failed(p, e) => SubmitError::Failed(p, e.into()),
        })
    }

    fn receive(&mut self) -> std::result::Result<Output<PcmBlock>, AnyError> {
        Ok(Decoder::receive(self)?)
    }

    fn finish(&mut self) -> std::result::Result<(), AnyError> {
        Ok(Session::finish(self)?)
    }

    fn reset(&mut self) -> std::result::Result<(), AnyError> {
        Ok(Session::reset(self)?)
    }

    fn set_waker(&mut self, waker: &Waker) {
        Session::set_waker(self, waker);
    }

    fn wait(&self, limit: Duration) -> bool {
        Session::wait(self, limit)
    }
}

/// What the file says about a packet whose sound is not here yet.
struct Entry {
    // In units of the stream.
    ticks: i64,
    at: Timestamp,
    end: Option<Timestamp>,
    padding: i64,
    // Silence that pushes out the end of the sound.
    tail: bool,
}

/// One decoded block with the data of its packet.
pub(crate) struct Decoded {
    pub block: PcmBlock,
    pub at: Timestamp,
    pub end: Option<Timestamp>,
    pub padding: i64,
}

pub(crate) struct External {
    decoder: Box<dyn Plug>,
    aac: Option<AudioSpecificConfig>,
    pub speakers: Vec<Speaker>,
    waiting: VecDeque<Entry>,
    // The last packet, and the time after it.
    last: Option<(Packet<Audio>, Option<Timestamp>)>,
    pub next: Option<Timestamp>,
    pub error: Option<AnyError>,
    closing: bool,
    closed: bool,
}

impl External {
    pub fn new<D>(stream: &StreamDesc<Audio>, decoder: D) -> Result<Self>
    where
        D: Decoder<Media = Audio, Frame = PcmBlock> + Send + 'static,
        D::Error: std::error::Error + Send + Sync + 'static,
    {
        let codec = &stream.codec;
        let mut aac = None;
        if (codec.codec.0, codec.framing.0) == ("aac", "aac/raw") {
            let config = AudioSpecificConfig::read(&codec.init_data);
            aac = Some(config.map_err(|_| Error::Damaged("AAC configuration"))?);
        }
        Ok(Self {
            decoder: Box::new(decoder),
            speakers: aac.map_or_else(Vec::new, |config| config.speakers()),
            aac,
            waiting: VecDeque::new(),
            last: None,
            next: None,
            error: None,
            closing: false,
            closed: false,
        })
    }

    pub fn is_aac(&self) -> bool {
        self.aac.is_some()
    }

    /// Delay of the bandwidth extension in samples of the output. The
    /// standard fixes it, and the rate tells whether the decoder applies it.
    pub fn delay(&self, output: Audio) -> usize {
        let Some(config) = self.aac else {
            return 0;
        };
        let core = config.core_rate().get();
        let output = output.sample_rate.get();
        let same = |rate: NonZeroU32| rate.get() == core;
        if output == 2 * core {
            2 * 481
        } else if output == core && config.sbr().is_some_and(|sbr| same(sbr.sample_rate)) {
            481
        } else {
            0
        }
    }

    fn keep<T>(&mut self, result: std::result::Result<T, AnyError>) -> Result<T> {
        result.map_err(|error| {
            self.error = Some(error);
            Error::Decoder
        })
    }

    /// Returns false if the decoder has no room.
    pub fn send(
        &mut self,
        packet: &Packet<Audio>,
        at: Timestamp,
        end: Option<Timestamp>,
        padding: i64,
    ) -> Result<bool> {
        let mut packet = packet.clone();
        let base = packet.stream.time_base;
        let ticks = at
            .rescale(base, Rounding::Nearest)
            .ok_or(Error::Timestamp)?
            .ticks;
        packet.timing.pts = Some(ticks);
        match self.decoder.send(packet.clone()) {
            Ok(()) => {}
            Err(SubmitError::Full(_)) => return Ok(false),
            Err(SubmitError::Failed(_, error)) => return self.keep(Err(error)),
            Err(_) => return Err(Error::Unsupported("packet for this decoder")),
        }
        self.waiting.push_back(Entry {
            ticks,
            at,
            end,
            padding,
            tail: false,
        });
        if self.waiting.len() > MOST_WAITING {
            self.waiting.pop_front();
        }
        let duration = packet.timing.duration.and_then(|n| i64::try_from(n).ok());
        self.next = duration
            .and_then(|n| ticks.checked_add(n))
            .map(|ticks| Timestamp {
                ticks,
                time_base: base,
            });
        self.last = Some((packet, end));
        Ok(true)
    }

    /// The next block whose packet is known.
    pub fn receive(&mut self, compensate: bool) -> Result<Output<Decoded>> {
        loop {
            if self.closing {
                self.close(compensate)?;
            }
            let block = self.decoder.receive();
            let block = match self.keep(block)? {
                Output::Ready(block) => block,
                Output::Pending => return Ok(Output::Pending),
                // It took what it had, so there is room for the end.
                Output::NeedInput if self.closing && !self.closed => continue,
                Output::NeedInput => return Ok(Output::NeedInput),
                Output::End => return Ok(Output::End),
            };
            let Some(entry) = self.entry(&block) else {
                continue;
            };
            let Entry {
                at, end, padding, ..
            } = entry;
            let mut decoded = Decoded {
                block,
                at,
                end,
                padding,
            };
            if entry.tail {
                let length = self.delay(decoded.block.media());
                if length == 0 {
                    continue;
                }
                decoded.block = first(&decoded.block, length)?;
            }
            return Ok(Output::Ready(decoded));
        }
    }

    /// Find the packet of a block. Packets before it gave no sound.
    fn entry(&mut self, block: &PcmBlock) -> Option<Entry> {
        let found = match block.pts {
            Some(pts) => self.waiting.iter().position(|entry| {
                let pts = pts.rescale(entry.at.time_base, Rounding::Nearest);
                let base = self.last.as_ref().map(|(p, _)| p.stream.time_base);
                let own = base.and_then(|base| block.pts?.rescale(base, Rounding::Nearest));
                pts.is_some_and(|t| t.ticks == entry.at.ticks)
                    || own.is_some_and(|t| t.ticks == entry.ticks)
            })?,
            None => 0,
        };
        self.waiting.drain(..found);
        self.waiting.pop_front()
    }

    pub fn finish(&mut self, compensate: bool) -> Result<()> {
        self.closing = true;
        self.close(compensate)
    }

    /// End the stream, if the decoder has room for it.
    fn close(&mut self, compensate: bool) -> Result<()> {
        if self.closed {
            return Ok(());
        }
        if compensate
            && let (Some(config), Some((last, end))) = (self.aac, &self.last)
            && let Some(at) = self.next
        {
            let silence = Packet {
                stream: last.stream.clone(),
                data: config.silence().into(),
                timing: PacketTiming {
                    pts: Some(at.ticks),
                    dts: Some(at.ticks),
                    duration: last.timing.duration,
                },
                flags: last.flags,
            };
            match self.decoder.send(silence) {
                Ok(()) => self.waiting.push_back(Entry {
                    ticks: at.ticks,
                    at,
                    end: *end,
                    padding: 0,
                    tail: true,
                }),
                Err(SubmitError::Full(_)) => return Ok(()),
                Err(SubmitError::Failed(_, error)) => return self.keep(Err(error)),
                Err(_) => {}
            }
        }
        self.closed = true;
        let result = self.decoder.finish();
        self.keep(result)
    }

    pub fn reset(&mut self) -> Result<()> {
        self.waiting.clear();
        self.last = None;
        self.next = None;
        self.error = None;
        self.closing = false;
        self.closed = false;
        let result = self.decoder.reset();
        self.keep(result)
    }

    pub fn set_waker(&mut self, waker: &Waker) {
        self.decoder.set_waker(waker);
    }

    pub fn wait(&self, limit: Duration) -> bool {
        self.decoder.wait(limit)
    }
}

/// The beginning of a block.
fn first(block: &PcmBlock, frames: usize) -> Result<PcmBlock> {
    let channels: Option<Vec<_>> = (0..block.media().channels.get() as usize)
        .map(|c| block.channel(c)?.get(..frames))
        .collect();
    channels
        .and_then(|channels| PcmBlock::from_planar(block.media(), &channels))
        .ok_or(Error::Damaged("PCM layout"))
}
