//! AAC-LC encoder for 44.1 and 48 kHz, mono and stereo.
//!
//! Bitstream syntax and transforms follow ISO/IEC 14496-3. The code was
//! written for wmedia. These parts adapt libxaac at revision 2fbadd57,
//! Copyright (C) 2018, 2023, 2024 The Android Open Source Project,
//! Apache-2.0 (see LICENSE-libxaac):
//!
//! | File | libxaac source in `encoder/` | Adapted |
//! |---|---|---|
//! | `tables.rs` | `ixheaace_rom.c` | Huffman codebooks, band widths |
//! | `block.rs` | `ixheaace_block_switch.c`, `ixheaace_rom.c` | Attack detection, window groups |
//! | `psy.rs` | `ixheaace_psy_configuration.c`, `ixheaace_psy_utils.c` | Masking thresholds, pre-echo limit |
//! | `tns.rs` | `ixheaace_tns.c`, `ixheaace_tns_hp.c`, `ixheaace_tns_init.c` | Spectral weighting, filter decision |
//!
//! The transforms, scalefactor search, codebook selection, mid/side choice
//! and rate control are independent work.
mod bits;
mod block;
mod mdct;
mod psy;
mod quant;
mod tables;
mod tns;

use block::{Attack, Detector};
use mdct::{FRAME, Mdct, Sequence};
use psy::{MAX_BANDS, Model};
use quant::{Band, Channel, Tables};
use std::{fmt, sync::Arc};
use wmedia_aac::{Aac, AudioSpecificConfig};
use wmedia_core::{
    Audio, Encoder, Output, Packet, PacketFlags, PacketTiming, PcmBlock, Rounding, Session,
    StreamDesc, SubmitError, TimeBase,
};

/// Samples the decoder produces ahead of the first input sample. The first
/// packet carries this much negative time.
pub const PRIMING: u32 = FRAME as u32;

// Input needed ahead of the frame being coded, for its successor's attack
// search: up to the end of that frame's last short window.
const REGION: usize = 576;
const WINDOW: usize = 2 * FRAME;
const NEED: usize = WINDOW + REGION;
// Decoder input buffer per channel, which also limits one access unit.
const BUFFER_BITS: usize = 6144;

/// Why a session or an input was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// The value is invalid.
    Invalid {
        /// Name of the setting.
        setting: &'static str,
        /// What is wrong with it.
        reason: &'static str,
    },
    /// This encoder does not have the setting.
    Unsupported {
        /// Name of the setting.
        setting: &'static str,
    },
    /// The block does not start where the previous one ended. Reset the
    /// session to continue after a gap.
    Discontinuity,
    /// The position does not fit the output clock.
    Timestamp,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid { setting, reason } => write!(f, "invalid {setting}: {reason}"),
            Self::Unsupported { setting } => {
                write!(f, "the AAC encoder does not support {setting}")
            }
            Self::Discontinuity => f.write_str("audio block does not follow the previous one"),
            Self::Timestamp => f.write_str("audio position out of range"),
        }
    }
}
impl std::error::Error for Error {}

// Everything that depends on the transform length.
struct Shape {
    model: Model,
    tns: tns::Config,
}

impl Shape {
    fn new(rate: u32, short: bool, bandwidth: u32) -> Self {
        let model = Model::new(rate, short, bandwidth);
        let tns = tns::Config::new(rate, short, &model);
        Self { model, tns }
    }
}

struct Track {
    // Starts one frame before the frame being coded.
    pcm: Vec<f32>,
    detector: Detector,
    spec: Vec<f32>,
    coded: Vec<f32>,
    filters: [Option<tns::Filter>; 8],
    bands: [Band; MAX_BANDS],
    // Thresholds of the previous long frame and short window.
    previous: [[f32; 49]; 2],
    quant: Channel,
}

impl Track {
    fn new() -> Self {
        let mut track = Self {
            pcm: Vec::with_capacity(NEED + 2 * FRAME),
            detector: Detector::default(),
            spec: vec![0.; FRAME],
            coded: vec![0.; FRAME],
            filters: [None; 8],
            bands: [Band::default(); MAX_BANDS],
            previous: [[f32::MAX; 49]; 2],
            quant: Channel::new(),
        };
        track.reset();
        track
    }

    fn reset(&mut self) {
        self.pcm.clear();
        self.pcm.resize(FRAME, 0.);
        self.detector = Detector::default();
        self.previous = [[f32::MAX; 49]; 2];
    }
}

// Spends bits from a decoder buffer that refills at the average rate.
struct Reservoir {
    average: f32,
    capacity: f32,
    credit: f32,
    // Base-2 logarithm of the usual price of distortion.
    quality: f32,
}

impl Reservoir {
    fn new(average: f32, channels: usize) -> Self {
        let capacity = (BUFFER_BITS * channels) as f32 - average;
        Self {
            average,
            capacity,
            credit: capacity * 0.5,
            quality: 1.5,
        }
    }

    fn limit(&self) -> u32 {
        // Whole bytes, since an access unit is padded to one.
        (self.average + self.credit) as u32 / 8 * 8
    }

    fn price(&self) -> f32 {
        (self.quality + 2. * (self.credit / self.capacity - 0.5)).exp2()
    }

    fn commit(&mut self, bits: u32) {
        let left = self.average - bits as f32;
        self.credit = (self.credit + left).min(self.capacity);
        self.quality = (self.quality + 0.05 * left / self.average).clamp(-8., 10.);
    }
}

/// A synchronous AAC-LC session.
///
/// Send [`PcmBlock`]s of any length and receive raw access units of 1024
/// samples. Packet positions count samples in the clock of the first block.
/// The first packet starts [`PRIMING`] samples before it. After
/// [`finish`](Session::finish), the last packets cover all input and end
/// with up to 1023 samples of silence.
///
/// Samples beyond ±8.0 are limited and NaN becomes silence.
pub struct AacEncoder {
    stream: Arc<StreamDesc<Audio>>,
    bitrate: u32,
    shapes: [Shape; 2],
    tables: Tables,
    mdct: Mdct,
    tracks: Vec<Track>,
    writer: bits::Writer,
    reservoir: Reservoir,
    sequence: Sequence,
    // Attack in the frame about to be coded, once known.
    attack: Option<Option<Attack>>,
    mid_side: [bool; MAX_BANDS],
    // Position of the first input sample and the samples accepted since.
    origin: Option<i64>,
    accepted: u64,
    packets: u64,
    finished: bool,
}

impl AacEncoder {
    /// Open a session for 44.1 or 48 kHz with one or two channels. `bitrate`
    /// is the total, 24 to 256 kbit/s per channel. 128 kbit/s is a good
    /// default for stereo.
    pub fn new(media: Audio, bitrate: u32) -> Result<Self, Error> {
        let rate = media.sample_rate.get();
        let channels = media.channels.get();
        for (supported, setting) in [
            (matches!(rate, 44_100 | 48_000), "this sample rate"),
            (channels <= 2, "more than two channels"),
        ] {
            if !supported {
                return Err(Error::Unsupported { setting });
            }
        }
        if !(24_000..=256_000).contains(&(bitrate / channels)) {
            return Err(Error::Invalid {
                setting: "bitrate",
                reason: "must be from 24 to 256 kbit/s per channel",
            });
        }
        let config = AudioSpecificConfig::lc(media).map_err(|_| Error::Unsupported {
            setting: "this audio format",
        })?;
        let bandwidth = bandwidth(bitrate / channels);
        Ok(Self {
            stream: StreamDesc::for_codec::<Aac>(
                &config,
                TimeBase::from_sample_rate(media.sample_rate),
            ),
            bitrate,
            shapes: [false, true].map(|short| Shape::new(rate, short, bandwidth)),
            tables: Tables::new(),
            mdct: Mdct::new(),
            tracks: (0..channels).map(|_| Track::new()).collect(),
            writer: bits::Writer::default(),
            reservoir: Reservoir::new(
                bitrate as f32 * FRAME as f32 / rate as f32,
                channels as usize,
            ),
            sequence: Sequence::Long,
            attack: None,
            mid_side: [false; MAX_BANDS],
            origin: None,
            accepted: 0,
            packets: 0,
            finished: false,
        })
    }

    /// Target in bits per second. The long-term average does not exceed it
    /// and quiet passages use less.
    pub fn bitrate(&self) -> u32 {
        self.bitrate
    }

    fn ready(&self) -> bool {
        self.tracks[0].pcm.len() >= NEED
    }

    fn check(&self, block: &PcmBlock) -> Result<i64, Error> {
        let tb = self.stream.time_base;
        let expected = match self.origin {
            Some(o) => Some(
                i64::try_from(self.accepted)
                    .ok()
                    .and_then(|n| o.checked_add(n))
                    .ok_or(Error::Timestamp)?,
            ),
            None => None,
        };
        let Some(pts) = block.pts else {
            return Ok(expected.unwrap_or(0));
        };
        let at = pts.rescale(tb, Rounding::Nearest).ok_or(Error::Timestamp)?;
        // Leave room for the priming and any realistic length.
        if at.ticks.unsigned_abs() > 1 << 62 {
            return Err(Error::Timestamp);
        }
        match expected {
            None => Ok(at.ticks),
            // A coarser clock can only place a block to within one tick.
            Some(e) => {
                let slack = match pts.time_base == tb {
                    true => 0,
                    false => pts.time_base.rescale(1, tb, Rounding::Ceil).unwrap_or(0),
                };
                if at.ticks.abs_diff(e) > slack.unsigned_abs() {
                    return Err(Error::Discontinuity);
                }
                Ok(e)
            }
        }
    }

    // Find attacks among samples [576, 1600) of the window at `from`. Each
    // short window looks for attacks in its second half.
    fn detect(&mut self, from: usize) -> Option<Attack> {
        self.tracks
            .iter_mut()
            .filter_map(|t| {
                let start = from + REGION;
                t.detector.run(&t.pcm[start..start + FRAME], 10.)
            })
            .max_by(|a, b| a.energy.total_cmp(&b.energy))
    }

    fn encode(&mut self) -> Vec<u8> {
        let now = match self.attack {
            Some(a) => a,
            None => self.detect(0),
        };
        let next = self.detect(FRAME);
        let sequence = block::sequence(self.sequence, now.is_some(), next.is_some());
        let groups: &[u8] = match sequence {
            Sequence::Short => block::groups(now.map(|a| a.window)),
            _ => &[1],
        };
        self.sequence = sequence;
        self.attack = Some(next);
        self.analyze(sequence);
        let count = self.arrange(groups);
        self.choose_mid_side(count);
        let price = self.reservoir.price();
        for t in &mut self.tracks {
            t.quant
                .prepare(&self.tables, &t.coded, &t.bands[..count], price);
        }
        let limit = self.reservoir.limit();
        let fixed = self.fixed_bits(sequence, count);
        let dynamic = self.quantize(count, groups.len(), limit.saturating_sub(fixed));
        for t in &mut self.tracks {
            t.quant.finish(&self.tables, &t.coded, &t.bands[..count]);
        }
        self.write(sequence, groups, count);
        let bits = self.writer.bits() as u32;
        debug_assert_eq!(bits, fixed + dynamic);
        debug_assert!(bits <= limit);
        let data = self.writer.finish();
        self.reservoir.commit(data.len() as u32 * 8);
        for t in &mut self.tracks {
            t.pcm.drain(..FRAME);
        }
        data
    }

    // Transform, thresholds and temporal noise shaping.
    fn analyze(&mut self, sequence: Sequence) {
        let short = sequence == Sequence::Short;
        let Shape { model, tns } = &self.shapes[usize::from(short)];
        let length = if short { mdct::SHORT } else { FRAME };
        let mut energies = [[[0f32; 49]; 8]; 2];
        for (t, energies) in self.tracks.iter_mut().zip(&mut energies) {
            self.mdct.run(&t.pcm, sequence, &mut t.spec);
            t.filters = [None; 8];
            for (w, spec) in t.spec.chunks_exact_mut(length).enumerate() {
                spec[model.lines..].fill(0.);
                model.energies(spec, &mut energies[w]);
                t.filters[w] = tns.analyze(model, spec, &energies[w]);
            }
        }
        if let [a, b] = &mut self.tracks[..] {
            for (a, b) in a.filters.iter().zip(&mut b.filters) {
                if let (Some(a), Some(b)) = (a, b)
                    && a.close_to(b)
                {
                    *b = *a;
                }
            }
        }
        for (t, energies) in self.tracks.iter_mut().zip(&energies) {
            // The long and short histories restart after a switch.
            let [long, brief] = &mut t.previous;
            let previous = if short {
                long.fill(f32::MAX);
                brief
            } else {
                brief.fill(f32::MAX);
                long
            };
            for (w, spec) in t.spec.chunks_exact_mut(length).enumerate() {
                let mut thresholds = [0f32; 49];
                let thresholds = &mut thresholds[..model.bands];
                model.thresholds(&energies[w], thresholds);
                psy::limit_pre_echo(thresholds, previous);
                if let Some(f) = &t.filters[w] {
                    tns.apply(f, spec);
                }
                for (b, &threshold) in thresholds.iter().enumerate() {
                    // Temporarily in window order.
                    t.bands[w * model.bands + b].threshold = threshold;
                }
            }
        }
    }

    // Interleave the windows of each group. Returns the number of bands.
    fn arrange(&mut self, groups: &[u8]) -> usize {
        let short = groups.len() > 1;
        let model = &self.shapes[usize::from(short)].model;
        let n = model.bands;
        for t in &mut self.tracks {
            if !short {
                t.coded.copy_from_slice(&t.spec);
                for (b, band) in t.bands[..n].iter_mut().enumerate() {
                    (band.start, band.end) = (model.offsets[b], model.offsets[b + 1]);
                }
                continue;
            }
            let source = t.bands;
            let (mut first, mut at) = (0, 0);
            for (g, &size) in groups.iter().enumerate() {
                let windows = first..first + usize::from(size);
                for b in 0..n {
                    let start = at;
                    let mut threshold = 0.;
                    for w in windows.clone() {
                        let from = w * mdct::SHORT;
                        let lines = from + usize::from(model.offsets[b])
                            ..from + usize::from(model.offsets[b + 1]);
                        t.coded[at..at + lines.len()].copy_from_slice(&t.spec[lines.clone()]);
                        at += lines.len();
                        threshold += source[w * n + b].threshold;
                    }
                    t.bands[g * n + b] = Band {
                        start: start as u16,
                        end: at as u16,
                        threshold,
                    };
                }
                first = windows.end;
            }
        }
        n * groups.len()
    }

    // Code sum and difference where that takes fewer bits.
    fn choose_mid_side(&mut self, count: usize) {
        self.mid_side = [false; MAX_BANDS];
        let [left, right] = &mut self.tracks[..] else {
            return;
        };
        for b in 0..count {
            let range = left.bands[b].range();
            let (l, r) = (&mut left.coded[range.clone()], &mut right.coded[range]);
            let (tl, tr) = (left.bands[b].threshold, right.bands[b].threshold);
            // Both outputs receive the noise of mid and of side.
            let shared = tl.min(tr) / 2.;
            let (mut mid, mut side) = (0., 0.);
            for (l, r) in l.iter().zip(&*r) {
                let (m, s) = ((l + r) / 2., (l - r) / 2.);
                mid += m * m;
                side += s * s;
            }
            let separate = (1. + psy::energy(l) / tl) * (1. + psy::energy(r) / tr);
            // A small preference, since one image is rarely split over bands.
            if (1. + mid / shared) * (1. + side / shared) >= separate * 1.2 {
                continue;
            }
            self.mid_side[b] = true;
            for (l, r) in l.iter_mut().zip(r) {
                (*l, *r) = ((*l + *r) / 2., (*l - *r) / 2.);
            }
            left.bands[b].threshold = shared;
            right.bands[b].threshold = shared;
        }
    }

    // Find the best quality that fits and return its bits.
    fn quantize(&mut self, count: usize, groups: usize, limit: u32) -> u32 {
        let (tracks, tables) = (&mut self.tracks, &self.tables);
        let mut run = |log: f32| {
            tracks
                .iter_mut()
                .map(|t| {
                    let bands = &t.bands[..count];
                    t.quant.search(tables, &t.coded, bands, groups, log.exp2())
                })
                .sum::<u32>()
        };
        let mut log = self.reservoir.price().log2();
        let mut bits = run(log);
        // Aim a little below the limit. Halving the price saves roughly 40%
        // of a small frame and less of a large one, so start with a guess
        // and continue with the measured slope.
        let mut slope = bits as f32 * 0.25;
        let mut above = None;
        while bits > limit {
            let step = ((bits as f32 - 0.985 * limit as f32) / slope).clamp(0.05, 8.);
            // Price zero leaves only silence, which always fits.
            let next = if log < -40. {
                f32::NEG_INFINITY
            } else {
                log - step
            };
            let now = run(next);
            slope = (bits.saturating_sub(now) as f32 / step).max(bits as f32 * 0.05);
            (above, log, bits) = (Some((log, bits)), next, now);
        }
        // Recover part of a step that went too far.
        if let Some((high, over)) = above
            && bits < limit / 16 * 15
        {
            let part = 0.9 * (limit - bits) as f32 / (over - bits) as f32;
            bits = run(log + (high - log) * part);
            if bits > limit {
                bits = run(log);
            }
        }
        bits
    }

    fn mask_mode(&self, count: usize) -> u32 {
        match self.mid_side[..count].iter().filter(|&&m| m).count() {
            0 => 0,
            n if n == count => 2,
            _ => 1,
        }
    }

    fn put_info(&mut self, sequence: Sequence, groups: &[u8]) {
        let w = &mut self.writer;
        let short = sequence == Sequence::Short;
        w.put(0, 1);
        w.put(sequence as u32, 2);
        w.put(0, 1); // Sine windows.
        let bands = self.shapes[usize::from(short)].model.bands as u32;
        if short {
            w.put(bands, 4);
            // One bit per window after the first: set when it continues.
            for (g, &size) in groups.iter().enumerate() {
                if g > 0 {
                    w.put(0, 1);
                }
                w.put((1 << (size - 1)) - 1, u32::from(size) - 1);
            }
        } else {
            w.put(bands, 6);
            w.put(0, 1);
        }
    }

    fn put_tns(&mut self, channel: usize, sequence: Sequence) {
        let short = sequence == Sequence::Short;
        let config = &self.shapes[usize::from(short)].tns;
        let filters = &self.tracks[channel].filters[..if short { 8 } else { 1 }];
        let w = &mut self.writer;
        let any = filters.iter().any(Option::is_some);
        w.put(any.into(), 1);
        if !any {
            return;
        }
        let (count_bits, length_bits, order_bits, total) =
            if short { (1, 4, 3, 14) } else { (2, 6, 5, 49) };
        for f in filters {
            w.put(f.is_some().into(), count_bits);
            let Some(f) = f else { continue };
            w.put(config.resolution - 3, 1);
            // The range is counted down from the last band of the rate.
            w.put(total - config.start_band as u32, length_bits);
            w.put(f.order as u32, order_bits);
            w.put(0, 2); // Upwards, without coefficient compression.
            for &i in &f.index[..f.order] {
                w.put(i as u32 & ((1 << config.resolution) - 1), config.resolution);
            }
        }
    }

    // Everything outside sections, scalefactors and coefficients.
    fn fixed_bits(&self, sequence: Sequence, count: usize) -> u32 {
        let short = sequence == Sequence::Short;
        let config = &self.shapes[usize::from(short)].tns;
        let (window, head) = if short { (1, 8) } else { (2, 12) };
        let info = if short { 15 } else { 11 };
        let mut bits = 3 + 4 + info + 3;
        if self.tracks.len() == 2 {
            bits += 1 + 2;
            if self.mask_mode(count) == 1 {
                bits += count as u32;
            }
        }
        for t in &self.tracks {
            // Gain, then the pulse, TNS and gain control flags.
            bits += 8 + 3;
            let filters = &t.filters[..if short { 8 } else { 1 }];
            if filters.iter().any(Option::is_some) {
                bits += filters
                    .iter()
                    .map(|f| {
                        window + f.map_or(0, |f| head + 2 + f.order as u32 * config.resolution)
                    })
                    .sum::<u32>();
            }
        }
        bits
    }

    fn write(&mut self, sequence: Sequence, groups: &[u8], count: usize) {
        let pair = self.tracks.len() == 2;
        self.writer.put(pair.into(), 3);
        self.writer.put(0, 4);
        if pair {
            self.writer.put(1, 1);
            self.put_info(sequence, groups);
            let mode = self.mask_mode(count);
            self.writer.put(mode, 2);
            if mode == 1 {
                for &m in &self.mid_side[..count] {
                    self.writer.put(m.into(), 1);
                }
            }
        }
        let per_group = count / groups.len();
        for c in 0..self.tracks.len() {
            let gain = self.tracks[c].quant.global_gain(count);
            self.writer.put(gain.into(), 8);
            if !pair {
                self.put_info(sequence, groups);
            }
            let (w, q) = (&mut self.writer, &self.tracks[c].quant);
            for books in q.books[..count].chunks(per_group) {
                bits::put_sections(w, books, groups.len() > 1);
            }
            let mut last = gain;
            for (&book, &scale) in q.books[..count].iter().zip(&q.scales) {
                if book != 0 {
                    bits::put_scale(w, i32::from(scale) - i32::from(last));
                    last = scale;
                }
            }
            w.put(0, 1);
            self.put_tns(c, sequence);
            let (w, t) = (&mut self.writer, &self.tracks[c]);
            w.put(0, 1);
            for (band, &book) in t.bands[..count].iter().zip(&t.quant.books) {
                if book != 0 {
                    bits::put_band(w, &t.quant.levels[band.range()], book.into());
                }
            }
        }
        self.writer.put(7, 3);
    }
}

// Highest coded frequency. Below about 128 kbit/s stereo, a narrower band
// coded well beats a wide one with holes.
fn bandwidth(per_channel: u32) -> u32 {
    match per_channel {
        0..32_000 => 13_000,
        32_000..48_000 => 15_000,
        48_000..64_000 => 16_000,
        64_000..80_000 => 17_000,
        80_000..96_000 => 18_500,
        _ => 20_000,
    }
}

impl Session for AacEncoder {
    type Error = Error;

    fn finish(&mut self) -> Result<(), Error> {
        self.finished = true;
        Ok(())
    }

    fn reset(&mut self) -> Result<(), Error> {
        for t in &mut self.tracks {
            t.reset();
        }
        self.reservoir = Reservoir::new(self.reservoir.average, self.tracks.len());
        self.sequence = Sequence::Long;
        self.attack = None;
        self.origin = None;
        self.accepted = 0;
        self.packets = 0;
        self.finished = false;
        Ok(())
    }
}

impl Encoder for AacEncoder {
    type Input = PcmBlock;
    type Media = Audio;

    /// Raw AAC with a two-byte AudioSpecificConfig.
    fn stream(&self) -> &Arc<StreamDesc<Audio>> {
        &self.stream
    }

    fn send(&mut self, block: PcmBlock) -> Result<(), SubmitError<PcmBlock, Error>> {
        if self.finished {
            return Err(SubmitError::Finished(block));
        }
        if block.media() != self.stream.media {
            return Err(SubmitError::Unsupported(block));
        }
        if self.ready() {
            return Err(SubmitError::Full(block));
        }
        let start = match self.check(&block) {
            Ok(start) => start,
            Err(e) => return Err(SubmitError::Failed(block, e)),
        };
        if block.frames() == 0 {
            return Ok(());
        }
        if self.origin.is_none() {
            self.origin = Some(start);
        }
        self.accepted += block.frames() as u64;
        for (c, t) in self.tracks.iter_mut().enumerate() {
            let input = block.channel(c).unwrap_or_default();
            // 16-bit scale, as the thresholds expect. The comparison also
            // turns NaN into silence.
            t.pcm.extend(input.iter().map(|&x| {
                let x = if x.is_nan() { 0. } else { x };
                x.clamp(-8., 8.) * 32768.
            }));
        }
        Ok(())
    }

    fn receive(&mut self) -> Result<Output<Packet<Audio>>, Error> {
        if !self.ready() {
            if !self.finished {
                return Ok(Output::NeedInput);
            }
            // One packet of priming, then enough to cover the input.
            let total = match self.accepted {
                0 => 0,
                n => n.div_ceil(FRAME as u64) + 1,
            };
            if self.packets == total {
                return Ok(Output::End);
            }
            for t in &mut self.tracks {
                t.pcm.resize(NEED, 0.);
            }
        }
        let pts = self.origin.unwrap_or(0) + (self.packets as i64 - 1) * FRAME as i64;
        let data = self.encode();
        self.packets += 1;
        Ok(Output::Ready(Packet {
            stream: self.stream.clone(),
            data: data.into(),
            timing: PacketTiming {
                pts: Some(pts),
                dts: Some(pts),
                duration: Some(FRAME as u64),
            },
            flags: PacketFlags {
                random_access: true,
            },
        }))
    }
}
