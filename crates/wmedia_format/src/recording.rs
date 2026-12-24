use crate::{flv, mp4};
use std::sync::Arc;
use wmedia_core::{
    Audio, Bytes, CodecId, CodecParameters, FramingId, Packet, Rounding, StreamDesc, TimeBase,
    Timestamp, Video,
};
use wmedia_h264::avc::AvcConfig;

/// Output layout for a single recording.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Container {
    /// One complete fragment per accepted access unit.
    FragmentedMp4,
    /// Append sample data immediately and write the sample index on finish.
    Mp4,
    /// AVC and AAC sequence headers followed by timestamped tags.
    Flv,
}

/// Rejected input leaves the last accepted timestamps and configuration intact.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MuxError {
    /// Unsupported codec, sample layout or malformed configuration.
    Unsupported,
    /// Start a new recording for this stream configuration.
    ConfigurationChanged,
    /// Missing or non-monotonic decode time, negative composition delay or timestamp overflow.
    Timestamp,
    /// Container field or sample count limit exceeded.
    Limit,
}

impl std::fmt::Display for MuxError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Unsupported => "unsupported stream or malformed sample",
            Self::ConfigurationChanged => "stream configuration changed",
            Self::Timestamp => "invalid recording timestamp",
            Self::Limit => "container field limit exceeded",
        })
    }
}
impl std::error::Error for MuxError {}

/// Describe raw AAC-LC access units of 1024 samples with a two-byte
/// AudioSpecificConfig. Timestamps count samples in the common source epoch.
pub fn aac_lc(media: Audio) -> Result<Arc<StreamDesc<Audio>>, MuxError> {
    let rate = media.sample_rate.get();
    let index = match rate {
        48000 => 3,
        44100 => 4,
        _ => return Err(MuxError::Unsupported),
    };
    if media.channels.get() > 2 {
        return Err(MuxError::Unsupported);
    }
    let config = 0x1000u16 | index << 7 | (media.channels.get() as u16) << 3;
    Ok(Arc::new(StreamDesc {
        media,
        time_base: TimeBase::from_sample_rate(media.sample_rate),
        codec: CodecParameters {
            codec: CodecId("aac"),
            framing: FramingId("aac/raw"),
            init_data: Bytes::copy_from_slice(&config.to_be_bytes()),
        },
    }))
}

struct Started {
    origin: Timestamp,
    first_pts: Timestamp,
    stream: Arc<StreamDesc<Video>>,
    avc: Option<AvcConfig>,
    movie: mp4::Movie,
    last: [Option<u64>; 2],
}

/// Append returned chunks in call order. No files, clocks, threads or shared
/// encoder state are owned by this consumer.
pub struct Recording {
    kind: Container,
    audio: Option<Arc<StreamDesc<Audio>>>,
    state: Option<Started>,
    mapped: Option<(Arc<StreamDesc<Video>>, Bytes)>,
}

fn stamp<M>(pkt: &Packet<M>) -> Result<i64, MuxError> {
    let pts = pkt.timing.pts.ok_or(MuxError::Timestamp)?;
    if pkt.timing.dts.is_some_and(|d| d != pts) {
        return Err(MuxError::Timestamp);
    }
    Ok(pts)
}

impl Recording {
    /// Wait for an AVC IDR, optionally declaring a raw AAC-LC track up front.
    pub fn new(kind: Container, audio: Option<Arc<StreamDesc<Audio>>>) -> Result<Self, MuxError> {
        if let Some(a) = &audio
            && *a != aac_lc(a.media)?
        {
            return Err(MuxError::Unsupported);
        }
        Ok(Self {
            kind,
            audio,
            state: None,
            mapped: None,
        })
    }

    /// Record an externally mapped MP4 video track. The adapter supplies a
    /// complete sample entry. Input packets must already contain MP4 samples,
    /// carry explicit durations and reference the supplied stream description.
    /// The adapter is responsible for codec-specific validation and conversion.
    pub fn mapped_video(
        kind: Container,
        audio: Option<Arc<StreamDesc<Audio>>>,
        stream: Arc<StreamDesc<Video>>,
        mapping: &impl crate::Mp4CodecMapping<Media = Video>,
    ) -> Result<Self, MuxError> {
        if kind == Container::Flv {
            return Err(MuxError::Unsupported);
        }
        let entry = mapping
            .sample_entry(&stream)
            .map_err(|_| MuxError::Unsupported)?;
        if !(16..=16_777_216).contains(&entry.len())
            || entry[..4] != (entry.len() as u32).to_be_bytes()
        {
            return Err(MuxError::Unsupported);
        }
        let mut mux = Self::new(kind, audio)?;
        mux.mapped = Some((stream, entry));
        Ok(mux)
    }

    /// Return an empty chunk while waiting for the first random access picture.
    /// The first accepted packet supplies both parameter sets and the epoch.
    pub fn video(&mut self, pkt: &Packet<Video>) -> Result<Bytes, MuxError> {
        let key = pkt.flags.random_access;
        if self.state.is_none() && !key {
            return Ok(Bytes::new());
        }
        let pts = pkt.timing.pts.ok_or(MuxError::Timestamp)?;
        let dts = pkt.timing.dts.unwrap_or(pts);
        let (n, d) = pkt.stream.time_base.ratio();
        let delay = u32::try_from((i128::from(pts) - i128::from(dts)) * i128::from(n))
            .map_err(|_| MuxError::Timestamp)?;

        let stream = &pkt.stream;
        let mut out = Vec::new();
        let mut initial = None;
        let state = if let Some(s) = &mut self.state {
            if s.stream != *stream {
                return Err(MuxError::ConfigurationChanged);
            }
            s
        } else {
            let origin = Timestamp {
                ticks: dts,
                time_base: stream.time_base,
            };
            let (avc, entry) = if let Some((expected, entry)) = &self.mapped {
                if expected != stream {
                    return Err(MuxError::ConfigurationChanged);
                }
                (None, entry.clone())
            } else {
                if stream.codec.codec != CodecId("h264")
                    || stream.codec.framing != FramingId("h264/annex-b")
                {
                    return Err(MuxError::Unsupported);
                }
                let avc =
                    AvcConfig::new(&stream.codec.init_data).map_err(|_| MuxError::Unsupported)?;
                if avc.sps().size() != Some(stream.media) {
                    return Err(MuxError::Unsupported);
                }
                let config = avc.record();
                if self.kind == Container::Flv {
                    out = flv::header(&config, self.audio.as_deref())?;
                }
                let entry = mp4::avc_entry(stream.media, &config, avc.sps().color())?;
                (Some(avc), entry)
            };
            let movie = mp4::Movie::new(stream, &entry, self.audio.as_deref())?;
            if self.kind != Container::Flv {
                out = movie.header(self.kind == Container::FragmentedMp4);
            }
            initial.insert(Started {
                origin,
                first_pts: Timestamp {
                    ticks: pts,
                    time_base: stream.time_base,
                },
                stream: stream.clone(),
                avc,
                movie,
                last: [None, None],
            })
        };
        if pts < state.first_pts.ticks {
            return Err(MuxError::Timestamp);
        }
        let delta = dts
            .checked_sub(state.origin.ticks)
            .ok_or(MuxError::Timestamp)?;
        let time = u64::try_from(delta)
            .ok()
            .and_then(|t| t.checked_mul(n.into()))
            .ok_or(MuxError::Timestamp)?;
        let duration = match pkt.timing.duration {
            Some(t) => t.checked_mul(n.into()).and_then(|v| u32::try_from(v).ok()),
            None => state
                .avc
                .as_ref()
                .and_then(|avc| avc.sps().interval())
                .and_then(|interval| {
                    let unit = TimeBase::new(1, d)?;
                    u32::try_from(interval.rescale(1, unit, Rounding::Nearest)?).ok()
                }),
        }
        .filter(|&v| v > 0)
        .ok_or(MuxError::Timestamp)?;
        let bytes = match &state.avc {
            Some(avc) => avc
                .sample(&pkt.data, key)
                .map_err(|_| MuxError::Unsupported)?,
            None if pkt.data.is_empty() => return Err(MuxError::Unsupported),
            None => pkt.data.clone(),
        };
        state.push(
            self.kind,
            mp4::Sample {
                audio: false,
                delay,
                time,
                duration,
                key,
                bytes,
            },
            &mut out,
        )?;
        if let Some(s) = initial {
            self.state = Some(s);
        }
        Ok(out.into())
    }

    /// Ignore preroll and whole AAC units beginning before the first IDR.
    /// Keep the offset of the first retained sample instead of zeroing it independently.
    /// A gap or a small overlap between units moves the next one. Flat MP4
    /// stores it in the duration of the earlier unit.
    pub fn audio(&mut self, pkt: &Packet<Audio>) -> Result<Bytes, MuxError> {
        let Some(state) = &mut self.state else {
            return Ok(Bytes::new());
        };
        let desc = self.audio.as_ref().ok_or(MuxError::Unsupported)?;
        if pkt.stream != *desc {
            return Err(MuxError::ConfigurationChanged);
        }
        let origin = state
            .origin
            .rescale(desc.time_base, Rounding::Nearest)
            .ok_or(MuxError::Timestamp)?;
        let pts = stamp(pkt)?;
        let start = state
            .first_pts
            .rescale(desc.time_base, Rounding::Nearest)
            .ok_or(MuxError::Timestamp)?;
        if pts < start.ticks {
            return Ok(Bytes::new());
        }
        let delta = pts.checked_sub(origin.ticks).ok_or(MuxError::Timestamp)?;
        if delta < 0 {
            return Ok(Bytes::new());
        }
        if pkt.data.is_empty() || pkt.timing.duration.is_some_and(|d| d != 1024) {
            return Err(MuxError::Unsupported);
        }
        let mut out = Vec::new();
        state.push(
            self.kind,
            mp4::Sample {
                audio: true,
                delay: 0,
                time: delta as u64,
                duration: 1024,
                key: true,
                bytes: pkt.data.clone(),
            },
            &mut out,
        )?;
        Ok(out.into())
    }

    /// Emit the flat MP4 index. Cancellation before the first IDR writes nothing.
    pub fn finish(self) -> Result<Bytes, MuxError> {
        if self.kind == Container::Mp4
            && let Some(s) = self.state
        {
            return Ok(s.movie.finish().into());
        }
        Ok(Bytes::new())
    }
}

impl Started {
    fn push(
        &mut self,
        kind: Container,
        sample: mp4::Sample,
        out: &mut Vec<u8>,
    ) -> Result<(), MuxError> {
        let last = &mut self.last[usize::from(sample.audio)];
        if last.is_some_and(|t| sample.time <= t) {
            return Err(MuxError::Timestamp);
        }
        sample
            .time
            .checked_add(u64::from(sample.duration) + u64::from(sample.delay))
            .ok_or(MuxError::Timestamp)?;
        if kind == Container::Flv {
            let scale = self.movie.scale(sample.audio);
            let millis =
                |t: u64| (u128::from(t) * 1000 + u128::from(scale) / 2) / u128::from(scale);
            let ms = millis(sample.time);
            let offset = millis(sample.time + u64::from(sample.delay)) - ms;
            if offset > 0x7fffff {
                return Err(MuxError::Timestamp);
            }
            let ms = u32::try_from(ms).map_err(|_| MuxError::Timestamp)?;
            flv::tag(
                out,
                ms,
                offset as u32,
                sample.audio,
                false,
                sample.key,
                &sample.bytes,
            )?;
        } else {
            self.movie
                .push(&sample, kind == Container::FragmentedMp4, out)?;
        }
        *last = Some(sample.time);
        Ok(())
    }
}
