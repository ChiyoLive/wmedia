//! Decoder for AAC-LC and optionally HE-AAC with up to eight channels.
mod bits;
mod channel;
mod coupling;
mod filterbank;
#[cfg(feature = "he_aac_dec")]
mod sbr;

use super::{Error, transform::FRAME};
use bits::{Bits, Coder};
use channel::{Bands, Channel, Random};
use coupling::Couplings;
use filterbank::Filterbank;
#[cfg(feature = "he_aac_dec")]
use sbr::{Evidence, Extension};
use std::{collections::VecDeque, num::NonZeroU32, sync::Arc};
use wmedia_aac::{Aac, AudioSpecificConfig, Channels, Element, Profile};
use wmedia_core::{
    Audio, Codec, Decoder, FramingId, Output, Packet, PcmBlock, Rounding, Session, StreamDesc,
    SubmitError, TimeBase, Timestamp,
};

const FRAMING: FramingId = FramingId("aac/raw");
// The standard calculates with the range of 16 bits.
const SCALE: f32 = 1. / 32768.;

/// Decoder for AAC-LC. The `he_aac_dec` feature adds bandwidth extension (SBR)
/// and parametric stereo (PS). Without it an explicit HE-AAC description
/// returns [`Error::Unsupported`] and an LC description plays only the LC core.
///
/// Each packet becomes one block with the position of the packet. That
/// includes the packets at the start that only prepare the decoder, which the
/// caller drops, as with the first [`PRIMING`](super::PRIMING) samples of the
/// encoder here.
///
/// More than two channels follow the order of
/// [`Speaker`](wmedia_core::Speaker).
/// [`AudioSpecificConfig::speakers`] says which ones are present.
///
/// With `he_aac_dec`, streams that do not announce the extension can change
/// to the doubled sample rate, and to stereo, with the first packet that has
/// the data, which is normally the first one. So look at
/// [`PcmBlock::media`] and not only at the description.
///
/// See [Self::extension_delay] for the extra processing delay. Raw blocks
/// retain their packet timestamps even when the extension is active.
#[derive(Default)]
pub struct AacDecoder {
    stream: Option<(Arc<StreamDesc<Audio>>, State)>,
    // Windows, transform tables and scratch buffers depend on neither
    // the stream nor its history. Overlap and window shapes live in Part.
    bank: Option<Filterbank>,
    output: VecDeque<PcmBlock>,
    // Position after the last block, in seconds as ticks of its rate.
    next: Option<Timestamp>,
    // If set, index perceptual noise by position relative to the first
    // presented sample. Ordinary packet sessions keep a continuous generator.
    noise_origin: Option<i64>,
    finished: bool,
}

/// One element of the access units with its channels.
struct Part {
    element: Element,
    channels: [Channel; 2],
    // End of the last frame and its window shape.
    overlap: [Box<[f32; FRAME]>; 2],
    shapes: [usize; 2],
    pcm: [Box<[f32; FRAME]>; 2],
    #[cfg(feature = "he_aac_dec")]
    extension: Option<Box<Extension>>,
    // The current access unit has this element, with this tag.
    present: bool,
    tag: u8,
}

impl Part {
    fn new(element: Element) -> Self {
        let silence = || Box::new([0.; FRAME]);
        Self {
            element,
            channels: [Channel::new(), Channel::new()],
            overlap: [silence(), silence()],
            shapes: [0; 2],
            pcm: [silence(), silence()],
            #[cfg(feature = "he_aac_dec")]
            extension: None,
            present: false,
            tag: 0,
        }
    }

    fn count(&self) -> usize {
        match self.element.channels {
            Channels::Pair(..) => 2,
            _ => 1,
        }
    }
}

/// Everything that belongs to one stream.
struct State {
    core_rate: NonZeroU32,
    // Format of the next block.
    media: Audio,
    // There was a valid access unit.
    #[cfg(feature = "he_aac_dec")]
    started: bool,
    bands: Bands,
    coder: Coder,
    random: Random,
    parts: Vec<Part>,
    couplings: Couplings,
    // Part and channel of each output channel.
    order: Vec<(usize, usize)>,
}

impl State {
    fn new(config: &AudioSpecificConfig) -> Result<Self, Error> {
        let core_rate = config.core_rate();
        #[cfg(not(feature = "he_aac_dec"))]
        if config.sbr().is_some() {
            return Err(Error::Unsupported {
                setting: "HE-AAC (enable the he_aac_dec feature)",
            });
        }
        for (supported, setting) in [
            (config.profile() == Profile::Lc, "this AAC object type"),
            (config.frame_samples() == 1024, "frames of 960 samples"),
            (
                (7_350..=96_000).contains(&core_rate.get()),
                "this sample rate",
            ),
        ] {
            if !supported {
                return Err(Error::Unsupported { setting });
            }
        }
        let parts: Vec<_> = config.elements().into_iter().map(Part::new).collect();
        let mut order = Vec::new();
        for (p, part) in parts.iter().enumerate() {
            for (c, speaker) in part.element.channels.speakers().enumerate() {
                order.push((speaker, (p, c)));
            }
        }
        order.sort_unstable();
        let state = Self {
            core_rate,
            media: Audio {
                sample_rate: core_rate,
                ..config.media()
            },
            #[cfg(feature = "he_aac_dec")]
            started: false,
            bands: Bands::new(core_rate.get()),
            coder: Coder::new(),
            random: Random::default(),
            parts,
            couplings: Couplings::default(),
            order: order.into_iter().map(|(_, place)| place).collect(),
        };
        #[cfg(feature = "he_aac_dec")]
        if let Some(sbr) = config.sbr() {
            let output_rate = sbr.sample_rate;
            if output_rate.get() > 96_000
                || (output_rate != core_rate && output_rate.get() != 2 * core_rate.get())
            {
                return Err(Error::Unsupported {
                    setting: "this sample rate of the bandwidth extension",
                });
            }
            let mut state = state;
            state.extend(output_rate);
            return Ok(state);
        }
        Ok(state)
    }

    /// Give all parts the filter banks of the extension.
    #[cfg(feature = "he_aac_dec")]
    fn extend(&mut self, output_rate: NonZeroU32) {
        for part in &mut self.parts {
            part.extension = Some(Box::new(Extension::new(
                self.core_rate.get(),
                part.count(),
                output_rate == self.core_rate,
            )));
        }
        self.media.sample_rate = output_rate;
    }

    /// Read an access unit. This does not change what earlier ones left for
    /// the synthesis.
    fn read(&mut self, data: &[u8]) -> Result<(), Error> {
        let mut bits = Bits::new(data);
        for part in &mut self.parts {
            part.present = false;
        }
        self.couplings.begin();
        let mut last = None;
        loop {
            match bits.get(3) {
                kind @ (0 | 1 | 3) => {
                    let tag = bits.get(4) as u8;
                    let index = self.find(kind, tag).ok_or(Error::Damaged)?;
                    let part = &mut self.parts[index];
                    (part.present, part.tag) = (true, tag);
                    let (bands, coder, random) = (&self.bands, &self.coder, &mut self.random);
                    if kind == 1 {
                        channel::read_pair(&mut part.channels, &mut bits, bands, coder, random)?;
                    } else {
                        part.channels[0].read(&mut bits, bands, coder, random, None)?;
                    }
                    last = Some(index);
                }
                2 => {
                    let (bands, coder, random) = (&self.bands, &self.coder, &mut self.random);
                    self.couplings.read(&mut bits, bands, coder, random)?;
                }
                4 => {
                    bits.skip(4);
                    let align = bits.flag();
                    let mut count = bits.get(8) as usize;
                    if count == 255 {
                        count += bits.get(8) as usize;
                    }
                    if align {
                        bits.align();
                    }
                    bits.skip(8 * count);
                }
                5 => skip_program(&mut bits),
                6 => {
                    let mut count = bits.get(4) as usize;
                    if count == 15 {
                        count = 14 + bits.get(8) as usize;
                    }
                    #[cfg(not(feature = "he_aac_dec"))]
                    bits.skip(8 * count);
                    #[cfg(feature = "he_aac_dec")]
                    if count > 0 {
                        self.fill(&mut bits.split(8 * count), last)?;
                    }
                }
                _ => break,
            }
            if bits.over() {
                return Err(Error::Damaged);
            }
        }
        if bits.over() || last.is_none() {
            return Err(Error::Damaged);
        }
        for part in self.parts.iter_mut().filter(|p| !p.present) {
            part.channels.iter_mut().for_each(Channel::silence);
        }
        #[cfg(feature = "he_aac_dec")]
        {
            self.started = true;
        }
        Ok(())
    }

    /// Part for an element with this tag that the unit did not have yet.
    /// Encoders do not agree on the tags, so the order counts where the
    /// description does not list them.
    fn find(&self, kind: u32, tag: u8) -> Option<usize> {
        self.parts.iter().position(|p| {
            let expected = match p.element.channels {
                Channels::Single(_) => 0,
                Channels::Pair(..) => 1,
                Channels::Low => 3,
            };
            kind == expected && !p.present && p.element.tag.is_none_or(|t| t == tag)
        })
    }

    /// Fill elements have the bandwidth extension of the element before.
    #[cfg(feature = "he_aac_dec")]
    fn fill(&mut self, fill: &mut Bits, last: Option<usize>) -> Result<(), Error> {
        const SBR: u32 = 13;
        const SBR_WITH_CRC: u32 = 14;
        let kind = fill.get(4);
        let (SBR | SBR_WITH_CRC, Some(index)) = (kind, last) else {
            return Ok(());
        };
        if self.parts[index].element.channels == Channels::Low {
            return Ok(());
        }
        if self.parts[index].extension.is_none() {
            let count = self.parts[index].count();
            let core_rate = self.core_rate.get();
            let extension = Extension::examine(*fill, kind == SBR_WITH_CRC, core_rate, count);
            let accepted = match extension {
                Evidence::Complete => true,
                Evidence::Partial => !self.started,
                Evidence::None => false,
            };
            if core_rate > 24_000 || !accepted {
                return Ok(());
            }
            self.extend(self.core_rate.saturating_add(core_rate));
        }
        if let Some(extension) = &mut self.parts[index].extension {
            extension.read(fill, kind == SBR_WITH_CRC)?;
        }
        Ok(())
    }

    /// Make the samples of the access unit.
    fn synthesize(&mut self, bank: &mut Filterbank) -> Option<PcmBlock> {
        self.couplings.add_coded(&mut self.parts, &self.bands);
        for part in &mut self.parts {
            for channel in &mut part.channels {
                channel.shape_noise(&self.bands);
            }
        }
        self.couplings.add_shaped(&mut self.parts, &self.bands);
        for part in &mut self.parts {
            for c in 0..part.count() {
                let channel = &mut part.channels[c];
                let windows = channel.windows;
                bank.run(
                    &mut channel.spectrum,
                    windows.sequence,
                    [part.shapes[c], windows.shape],
                    &mut part.overlap[c],
                    &mut part.pcm[c],
                );
                part.shapes[c] = windows.shape;
            }
        }
        self.couplings.add_time(&mut self.parts, bank);
        for part in &mut self.parts {
            #[cfg(feature = "he_aac_dec")]
            if let Some(extension) = &mut part.extension {
                extension.run(&part.pcm);
                continue;
            }
            let count = part.count();
            for pcm in &mut part.pcm[..count] {
                wmedia_dsp::audio::scale(&mut pcm[..], SCALE);
            }
        }
        // Parametric stereo makes a second channel out of the only one.
        #[cfg(feature = "he_aac_dec")]
        if let [part] = &self.parts[..]
            && part.count() == 1
            && part.extension.as_ref().is_some_and(|e| e.is_stereo())
        {
            self.media.channels = NonZeroU32::MIN.saturating_add(1);
            self.order = vec![(0, 0), (0, 1)];
        } else if self.media.channels.get() as usize > self.order.len() {
            // Announced, but the data is not there yet.
            self.order = vec![(0, 0); 2];
        }
        let channels: Vec<&[f32]> = self
            .order
            .iter()
            .map(|&(p, c)| {
                let part = &self.parts[p];
                #[cfg(feature = "he_aac_dec")]
                if let Some(extension) = &part.extension {
                    return extension.output(c);
                }
                &part.pcm[c][..]
            })
            .collect();
        PcmBlock::from_planar(self.media, &channels)
    }

    /// Forget the end of the last frame.
    fn interrupt(&mut self) {
        for part in &mut self.parts {
            part.overlap.iter_mut().for_each(|o| o.fill(0.));
            #[cfg(feature = "he_aac_dec")]
            if let Some(extension) = &mut part.extension {
                extension.skip();
            }
        }
        self.couplings.interrupt();
    }
}

/// The description of the stream has the program already.
fn skip_program(bits: &mut Bits) {
    bits.skip(4 + 2 + 4);
    let places = bits.get(4) + bits.get(4) + bits.get(4);
    let (low, data, coupling) = (bits.get(2), bits.get(3), bits.get(4));
    for size in [4, 4, 3] {
        if bits.flag() {
            bits.skip(size);
        }
    }
    bits.skip((5 * places + 4 * low + 4 * data + 5 * coupling) as usize);
    bits.align();
    let comment = bits.get(8) as usize;
    bits.skip(8 * comment);
}

impl AacDecoder {
    /// Create a decoder. The packets bring the description of the stream.
    pub fn new() -> Self {
        Self::default()
    }

    /// Make perceptual noise substitution repeatable across file seeks.
    /// Pass the presentation origin in stream ticks. Timestamped access
    /// units then depend on their position within the track, independent
    /// of any noise bands skipped during a seek. Normal overlap preroll
    /// still applies. Reset keeps this setting.
    pub fn with_noise_origin(mut self, ticks: i64) -> Self {
        self.noise_origin = Some(ticks);
        self
    }

    /// Filter-bank delay in samples at the current output rate. Zero before
    /// decoding, for a plain LC stream and when HE-AAC support is disabled.
    pub fn extension_delay(&self) -> usize {
        #[cfg(feature = "he_aac_dec")]
        if let Some((_, state)) = &self.stream
            && state.parts.first().is_some_and(|p| p.extension.is_some())
        {
            // QMF delay plus the six slots used to generate the high band.
            let factor = state.media.sample_rate.get() / state.core_rate;
            return (289 + 6 * 32) * factor as usize;
        }
        0
    }

    /// Close input and drain delayed SBR samples as a final short block.
    /// Call this instead of ordinary finish when compensating the delay.
    /// Like regular output it is timestamped before delay compensation.
    pub fn finish_with_tail(&mut self) -> Result<(), Error> {
        #[cfg(feature = "he_aac_dec")]
        if !self.finished && self.extension_delay() > 0 {
            let count = self.extension_delay();
            let (_, state) = self.stream.as_mut().ok_or(Error::Damaged)?;
            for part in &mut state.parts {
                for core in &mut part.pcm {
                    core.fill(0.);
                }
                let ext = part.extension.as_mut().ok_or(Error::Damaged)?;
                ext.skip();
                ext.run(&part.pcm);
            }
            let mut planes = Vec::with_capacity(state.order.len());
            for &(p, c) in &state.order {
                let ext = state.parts[p].extension.as_ref().ok_or(Error::Damaged)?;
                planes.push(&ext.output(c)[..count]);
            }
            let mut block = PcmBlock::from_planar(state.media, &planes).ok_or(Error::Damaged)?;
            block.pts = self.next;
            self.output.push_back(block);
        }
        self.finish()
    }

    fn decode(&mut self, packet: &Packet<Audio>) -> Result<(), Error> {
        let known = matches!(&self.stream, Some((known, _))
            if Arc::ptr_eq(known, &packet.stream) || *known == packet.stream);
        if !known {
            let config = AudioSpecificConfig::read(&packet.stream.codec.init_data)
                .map_err(Error::Description)?;
            self.stream = Some((packet.stream.clone(), State::new(&config)?));
        }
        let Some((_, state)) = &mut self.stream else {
            return Err(Error::Damaged);
        };
        // The output clock depends on the access unit, so check the range
        // with the finest one.
        let start = match packet.timing.pts {
            Some(ticks) => {
                let from = packet.stream.time_base;
                from.rescale(ticks, TimeBase::from_sample_rate(FINEST), Rounding::Nearest)
                    .filter(|at| at.unsigned_abs() <= 1 << 62)
                    .ok_or(Error::Timestamp)?;
                Some(Timestamp {
                    ticks,
                    time_base: from,
                })
            }
            None => self.next,
        };
        if let (Some(origin), Some(pts)) = (self.noise_origin, packet.timing.pts) {
            let delta = pts.checked_sub(origin).ok_or(Error::Timestamp)?;
            let sample = packet
                .stream
                .time_base
                .rescale(
                    delta,
                    TimeBase::from_sample_rate(state.core_rate),
                    Rounding::Nearest,
                )
                .ok_or(Error::Timestamp)?;
            state.random = Random::at(sample);
        }
        if let Err(e) = state.read(&packet.data) {
            state.interrupt();
            // The next packet starts where this one would have ended.
            let clock = TimeBase::from_sample_rate(state.core_rate);
            self.next = start.and_then(|at| at.rescale(clock, Rounding::Nearest));
            if let Some(next) = &mut self.next {
                next.ticks += FRAME as i64;
            }
            return Err(e);
        }
        let bank = self.bank.get_or_insert_with(Filterbank::new);
        let mut block = state.synthesize(bank).ok_or(Error::Damaged)?;
        let clock = TimeBase::from_sample_rate(block.media().sample_rate);
        block.pts = start.and_then(|at| at.rescale(clock, Rounding::Nearest));
        self.next = block.pts.map(|at| Timestamp {
            ticks: at.ticks + block.frames() as i64,
            ..at
        });
        self.output.push_back(block);
        Ok(())
    }
}

const FINEST: NonZeroU32 = NonZeroU32::new(96_000).unwrap();

#[cfg(feature = "aac_enc")]
#[test]
fn noise_after_a_seek_depends_on_the_track_position() {
    use crate::aac::enc::bits::Writer;
    let mut bits = Writer::default();
    bits.put(0, 7); // One mono element.
    bits.put(150, 8);
    bits.put(0, 4); // Long window.
    bits.put(1, 6); // One band.
    bits.put(0, 1);
    bits.put(13, 4); // Noise substitution.
    bits.put(1, 5);
    bits.put(256, 9);
    bits.put(0, 3); // No other tools.
    bits.put(7, 3);
    let config = AudioSpecificConfig::read(&[0x11, 0x88]).unwrap();
    let mut packet = Packet {
        stream: StreamDesc::for_codec::<Aac>(&config, TimeBase::new(1, 48_000).unwrap()),
        data: bits.finish().into(),
        timing: Default::default(),
        flags: Default::default(),
    };
    let mut play = |origin, first| {
        let mut decoder = AacDecoder::new().with_noise_origin(origin);
        (first..6)
            .map(|i| {
                packet.timing.pts = Some(origin + i * 1024);
                decoder.send(packet.clone()).unwrap();
                let Output::Ready(block) = decoder.receive().unwrap() else {
                    panic!()
                };
                block.channel(0).unwrap().to_vec()
            })
            .collect::<Vec<_>>()
    };
    let reference = play(0, -1);
    assert_ne!(reference[4], reference[5]);
    // One preceding access unit restores the filter bank overlap. An
    // empty movie edit shifts packet times and the origin together.
    assert_eq!(reference[4..], play(0, 2)[1..]);
    assert_eq!(reference, play(12_000, -1));
}

#[cfg(feature = "aac_enc")]
#[test]
fn in_band_extension_respects_feature() {
    use crate::aac::enc::bits::Writer;
    let config = AudioSpecificConfig::read(&[0x13, 0x08]).unwrap();
    assert_eq!(config.core_rate().get(), 24_000);
    assert!(config.sbr().is_none());
    let mut bits = Writer::default();
    bits.put(0, 7); // Single channel, tag 0.
    bits.put(0, 8 + 11 + 3); // Gain, long window with no bands, no tools.
    bits.put(6, 3); // Fill element.
    bits.put(1, 4);
    bits.put(0xd0, 8); // SBR without a new header.
    bits.put(7, 3);
    let mut state = State::new(&config).unwrap();
    state.read(&bits.finish()).unwrap();
    let block = state.synthesize(&mut Filterbank::new()).unwrap();
    let factor = if cfg!(feature = "he_aac_dec") { 2 } else { 1 };
    assert_eq!(block.media().sample_rate.get(), 24_000 * factor);
    assert_eq!(block.frames(), FRAME * factor as usize);
}

impl Session for AacDecoder {
    type Error = Error;

    fn finish(&mut self) -> Result<(), Error> {
        self.finished = true;
        Ok(())
    }

    fn reset(&mut self) -> Result<(), Error> {
        self.stream = None;
        self.output.clear();
        self.next = None;
        self.finished = false;
        Ok(())
    }
}

impl Decoder for AacDecoder {
    type Media = Audio;
    type Frame = PcmBlock;

    /// Decode one access unit. One that cannot be decoded comes back with
    /// [`Error::Damaged`]. Go on with the next one. The block after it
    /// starts softly, because it needs the end of the missing one.
    fn send(&mut self, packet: Packet<Audio>) -> Result<(), SubmitError<Packet<Audio>, Error>> {
        if self.finished {
            return Err(SubmitError::Finished(packet));
        }
        let codec = &packet.stream.codec;
        if codec.codec != Aac::ID || codec.framing != FRAMING {
            return Err(SubmitError::Unsupported(packet));
        }
        if !self.output.is_empty() {
            return Err(SubmitError::Full(packet));
        }
        match self.decode(&packet) {
            Ok(()) => Ok(()),
            Err(e) => Err(SubmitError::Failed(packet, e)),
        }
    }

    fn receive(&mut self) -> Result<Output<PcmBlock>, Error> {
        Ok(match self.output.pop_front() {
            Some(block) => Output::Ready(block),
            None if self.finished => Output::End,
            None => Output::NeedInput,
        })
    }
}
