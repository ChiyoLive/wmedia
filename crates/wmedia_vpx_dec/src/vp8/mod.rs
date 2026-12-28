//! VP8 (RFC 6386).
//!
//! Ported in part from libvpx 1.17.0: the files in `vp8/common` and
//! `vp8/decoder`. See `LICENSE-libvpx`.
mod decoder;
mod header;
mod intra;
mod job;
mod modes;
mod reconstruct;
mod tables;
mod tokens;

use crate::{
    Error,
    growing::Growing,
    job::{Completion, Progress, Runner},
    picture::{Layout, Pool, share},
};
pub use decoder::{Vp8Decoder, Vp8DecoderConfig};

use header::{Header, Persistent, Source, Tag};
use job::{Decoding, Input, Map, Picture};
use std::{num::NonZero, sync::Arc, time::Duration};
use wmedia_core::{
    AnyFrame, Bytes, Codec, CodecId, Frame, FramingId, Output, Packet, PixelFormat, SubmitError,
    Timestamp, Video, Yuv420p,
    decode::{Backend, Damage, Decoded, Handle, Info, Outcome, Queue, Work},
};
use wmedia_dsp::vp8::Vp8Fns;

/// VP8 video. Each packet has one picture, as in WebM and IVF.
pub struct Vp8;

/// The only form of the packets. There is no initialization data.
pub const VP8_FRAME: FramingId = FramingId("vp8/frame");

impl Codec for Vp8 {
    type Media = Video;
    type Config = Video;
    const ID: CodecId = CodecId("vp8");
    fn describe(config: &Video) -> (Video, FramingId, Bytes) {
        (*config, VP8_FRAME, Bytes::new())
    }
}

struct Software {
    kernels: &'static Vp8Fns,
    runner: Runner,
    pool: Arc<Pool<u8>>,
    // The segments that the next picture continues.
    map: Option<Arc<Map>>,
    next: Option<Input>,
}

impl Backend for Software {
    type Picture = Arc<Picture>;
    type Error = Error;

    fn submit(&mut self) -> Result<Arc<Picture>, Error> {
        let input = self.next.take().ok_or(Error::InvalidData)?;
        let (writers, planes) = self.pool.take();
        let picture = Arc::new(Picture {
            planes,
            lines: Arc::default(),
            completion: Completion::default(),
        });
        let layout = self.pool.layout();
        let new_map = input.header.update_map.then(|| {
            let count = layout.width / 16 * (layout.height / 16);
            let writer = Growing::start(None, count, 0);
            let rows = Arc::<Progress>::default();
            self.map = Some(Arc::new(Map {
                segments: writer.buffer().clone(),
                rows: rows.clone(),
            }));
            (writer, rows)
        });
        let decoding = Decoding::new(
            input,
            picture.clone(),
            writers,
            new_map,
            self.kernels,
            self.runner.clone(),
        );
        self.runner.run(Box::new(decoding));
        Ok(picture)
    }

    fn reset(&mut self) {
        self.map = None;
        self.next = None;
    }

    fn is_complete(&self, picture: &Arc<Picture>) -> bool {
        picture.completion.is_complete()
    }

    fn wait(&self, picture: &Arc<Picture>, limit: Duration) -> bool {
        self.runner.wait(&picture.completion, limit)
    }

    fn outcome(&self, picture: &Arc<Picture>) -> Outcome {
        picture.completion.outcome().unwrap_or_default()
    }
}

/// The pictures that others are predicted from.
#[derive(Clone)]
struct References {
    /// Size of the keyframe.
    size: Video,
    last: Handle<Arc<Picture>>,
    golden: Handle<Arc<Picture>>,
    alternate: Handle<Arc<Picture>>,
}

impl References {
    fn all(&self) -> [&Handle<Arc<Picture>>; 3] {
        [&self.last, &self.golden, &self.alternate]
    }
}

pub(crate) struct Pipeline {
    backend: Software,
    queue: Queue<Arc<Picture>>,
    state: Persistent,
    references: Option<References>,
    // Damage of the picture whose segments are used.
    map: Option<Damage>,
    // A picture is gone since the last keyframe.
    lost: bool,
}

impl Pipeline {
    pub fn new(runner: Runner, depth: usize) -> Self {
        Self {
            backend: Software {
                kernels: Vp8Fns::detect(),
                runner,
                pool: Arc::default(),
                map: None,
                next: None,
            },
            queue: Queue::new(depth),
            state: Persistent::default(),
            references: None,
            map: None,
            lost: false,
        }
    }

    pub fn runner(&self) -> &Runner {
        &self.backend.runner
    }

    pub fn send(&mut self, packet: Packet<Video>) -> Result<(), SubmitError<Packet<Video>, Error>> {
        if self.queue.is_finished() {
            return Err(SubmitError::Finished(packet));
        }
        if !self.queue.accepts(&self.backend) {
            return Err(SubmitError::Full(packet));
        }
        let codec = &packet.stream.codec;
        if codec.codec != Vp8::ID || codec.framing != VP8_FRAME {
            return Err(SubmitError::Unsupported(packet));
        }
        match self.decode(&packet) {
            Ok(()) => Ok(()),
            Err(error) => Err(SubmitError::Failed(packet, error)),
        }
    }

    fn decode(&mut self, packet: &Packet<Video>) -> Result<(), Error> {
        let data = &packet.data;
        let Some(tag) = Tag::read(data) else {
            self.lost = true;
            return Ok(());
        };
        let size = if let Some(size) = tag.size {
            self.lost = false;
            self.references = None;
            (self.map, self.backend.map) = (None, None);
            let blocks = |v: NonZero<u32>| (v.get() as usize).next_multiple_of(16);
            let layout = Layout {
                width: blocks(size.width),
                height: blocks(size.height),
            };
            if layout != self.backend.pool.layout() {
                self.backend.pool = Pool::new(layout);
            }
            size
        } else if let Some(references) = &self.references {
            references.size
        } else {
            // Nothing can be decoded before the first keyframe.
            return Ok(());
        };
        let header = Header::read(&tag, data, &mut self.state);
        let old = self.references.clone();
        let continues_map = header.segmented && !header.update_map;
        let work = Work {
            info: Info {
                size,
                crop: [0; 2],
                color: None,
                pts: packet.timing.pts.map(|ticks| Timestamp {
                    ticks,
                    time_base: packet.stream.time_base,
                }),
            },
            references: match &old {
                Some(old) => (0..).zip(old.all().map(Handle::clone)).collect(),
                None => Vec::new(),
            },
            history: self
                .map
                .clone()
                .filter(|_| continues_map)
                .into_iter()
                .collect(),
            damaged: self.lost || header.truncated,
            recovers: false,
            recovered: false,
        };
        // Damaged headers change the state of all later pictures.
        self.lost |= header.truncated;
        let (show, update_map) = (header.show, header.update_map);
        let (golden, alternate) = (header.golden, header.alternate);
        let refresh_last = header.refresh_last;
        self.backend.next = Some(Input {
            header,
            data: data.clone(),
            old_map: self.backend.map.clone().filter(|_| continues_map),
            references: old
                .as_ref()
                .map(|old| old.all().map(|r| r.picture().clone())),
        });
        let Some(picture) = self.queue.submit(&mut self.backend, work)? else {
            self.lost = true;
            return Ok(());
        };
        if update_map {
            self.map = Some(picture.damage());
        }
        self.references = Some(match old {
            None => References {
                size,
                last: picture.clone(),
                golden: picture.clone(),
                alternate: picture.clone(),
            },
            Some(old) => {
                // The alternate picture is copied before the golden one.
                let choose = |source, this: &Handle<_>, other: &Handle<_>| match source {
                    Source::Keep => this.clone(),
                    Source::Last => old.last.clone(),
                    Source::Other => other.clone(),
                    Source::Current => picture.clone(),
                };
                let copied = match alternate {
                    Source::Current => old.alternate.clone(),
                    _ => choose(alternate, &old.alternate, &old.golden),
                };
                References {
                    size,
                    last: match refresh_last {
                        true => picture.clone(),
                        false => old.last.clone(),
                    },
                    golden: choose(golden, &old.golden, &copied),
                    alternate: choose(alternate, &old.alternate, &old.golden),
                }
            }
        });
        if show {
            self.queue.show(picture);
        }
        Ok(())
    }

    pub fn receive(&mut self) -> Output<Frame<Yuv420p>> {
        loop {
            return match self.queue.receive(&self.backend) {
                Output::Ready(decoded) => match frame(decoded) {
                    Some(frame) => Output::Ready(frame),
                    None => continue,
                },
                Output::NeedInput => Output::NeedInput,
                Output::Pending => Output::Pending,
                Output::End => Output::End,
            };
        }
    }

    pub fn finish(&mut self) {
        self.queue.finish();
    }

    pub fn reset(&mut self) {
        self.queue.reset();
        self.backend.reset();
        self.references = None;
        self.map = None;
        self.lost = false;
    }

    pub fn wait(&self, limit: Duration) -> bool {
        self.queue.wait(&self.backend, limit)
    }
}

fn frame(decoded: Decoded<Arc<Picture>>) -> Option<Frame<Yuv420p>> {
    let info = decoded.info;
    let planes = share(&decoded.picture);
    let frame = AnyFrame::from_planes(PixelFormat::Yuv420p, info.size, &planes)?;
    let mut frame = frame.into_layout::<Yuv420p>().ok()?;
    frame.pts = info.pts;
    frame.color = info.color;
    frame.damaged = decoded.damaged;
    Some(frame)
}
