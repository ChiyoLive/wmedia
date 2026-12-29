#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

use std::num::NonZeroU32;
use wmedia_core::{Audio, Bytes, Codec, CodecId, FramingId, Speaker};

mod layout;
use layout::Layout;
pub use layout::{Channels, Element};

/// Errors while reading or writing a stream description.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Error {
    /// Unexpected end of the description.
    Truncated,
    /// Value that the standard reserves or does not allow.
    Range,
    /// Object type or channel layout that is not implemented.
    Unsupported,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Truncated => "truncated AAC stream description",
            Self::Range => "invalid AAC stream description",
            Self::Unsupported => "unsupported AAC object type or channel layout",
        })
    }
}
impl std::error::Error for Error {}

/// AAC audio with one raw access unit per packet.
pub struct Aac;

impl Codec for Aac {
    type Media = Audio;
    type Config = AudioSpecificConfig;
    const ID: CodecId = CodecId("aac");
    fn describe(config: &AudioSpecificConfig) -> (Audio, FramingId, Bytes) {
        (config.media(), FramingId("aac/raw"), config.write().into())
    }
}

/// Coding tools of the core stream.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Profile {
    /// AAC Main.
    Main,
    /// AAC Low Complexity, which nearly all streams use.
    Lc,
    /// AAC Scalable Sample Rate.
    Ssr,
    /// AAC Long Term Prediction.
    Ltp,
}

/// Bandwidth extension on top of the core stream.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Sbr {
    /// Sample rate of the decoded audio.
    pub sample_rate: NonZeroU32,
    /// The core is mono and the output stereo.
    pub parametric_stereo: bool,
}

/// Decoder configuration of raw AAC access units.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AudioSpecificConfig {
    profile: Profile,
    sample_rate: NonZeroU32,
    layout: Layout,
    short_frames: bool,
    sbr: Option<Sbr>,
}

const RATES: [u32; 13] = [
    96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025, 8_000,
    7_350,
];
const EXPLICIT_RATE: u32 = 15;
const SBR: u32 = 5;
const PARAMETRIC_STEREO: u32 = 29;
const ESCAPE: u32 = 31;
// Marks an SBR and then a PS signal that older decoders skip.
const SYNC_SBR: u32 = 0x2b7;
const SYNC_PS: u32 = 0x548;

impl AudioSpecificConfig {
    /// AAC-LC with 1024 samples per access unit and the standard speaker
    /// layout for one to six or eight channels.
    pub fn lc(media: Audio) -> Result<Self, Error> {
        let channels = match media.channels.get() {
            n @ 1..=6 => n as u8,
            8 => 7,
            _ => return Err(Error::Unsupported),
        };
        if media.sample_rate.get() >> 24 != 0 {
            return Err(Error::Range);
        }
        Ok(Self {
            profile: Profile::Lc,
            sample_rate: media.sample_rate,
            layout: Layout::Standard(channels),
            short_frames: false,
            sbr: None,
        })
    }

    /// Coding tools of the core stream.
    pub fn profile(&self) -> Profile {
        self.profile
    }

    /// Explicitly signalled bandwidth extension. A stream can also use it
    /// without a signal.
    pub fn sbr(&self) -> Option<Sbr> {
        self.sbr
    }

    /// Samples per channel in one access unit at the core sample rate.
    pub fn frame_samples(&self) -> u32 {
        if self.short_frames { 960 } else { 1024 }
    }

    /// Sample rate of the core stream, without bandwidth extension.
    pub fn core_rate(&self) -> NonZeroU32 {
        self.sample_rate
    }

    /// The elements of an access unit that carry sound, in their order.
    pub fn elements(&self) -> Vec<Element> {
        self.layout.elements()
    }

    /// Speakers of the decoded audio in the order of [`Speaker`]. A single
    /// channel is the front center.
    pub fn speakers(&self) -> Vec<Speaker> {
        if self.sbr.is_some_and(|sbr| sbr.parametric_stereo) {
            return vec![Speaker::FrontLeft, Speaker::FrontRight];
        }
        let mut speakers: Vec<_> = self
            .elements()
            .iter()
            .flat_map(|e| e.channels.speakers())
            .collect();
        speakers.sort_unstable();
        speakers
    }

    /// Properties of the decoded audio.
    pub fn media(&self) -> Audio {
        let channels = self.speakers().len() as u32;
        Audio {
            sample_rate: self.sbr.map_or(self.sample_rate, |sbr| sbr.sample_rate),
            channels: NonZeroU32::new(channels).unwrap_or(NonZeroU32::MIN),
        }
    }

    /// An access unit without sound. A decoder that is behind its input still
    /// returns the end of the sound before it.
    pub fn silence(&self) -> Vec<u8> {
        let mut w = Writer::default();
        // Long blocks without any bands, and no tools. All fields are zero.
        const INFO: usize = 1 + 2 + 1 + 6 + 1;
        const TOOLS: usize = 3;
        let (mut single, mut low, mut pair) = (0, 0, 0);
        for element in self.elements() {
            let (id, count, bits) = match element.channels {
                Channels::Single(_) => (0, &mut single, 8 + INFO + TOOLS),
                Channels::Pair(..) => (1, &mut pair, 1 + 2 * (8 + INFO + TOOLS)),
                Channels::Low => (3, &mut low, 8 + INFO + TOOLS),
            };
            w.bits(id, 3);
            w.bits(element.tag.unwrap_or(*count).into(), 4);
            (0..bits).for_each(|_| w.bits(0, 1));
            *count += 1;
        }
        w.bits(7, 3);
        w.data
    }

    /// Read a description. Data after the known syntax is ignored.
    pub fn read(data: &[u8]) -> Result<Self, Error> {
        let mut r = Reader { data, position: 0 };
        let mut object = r.object()?;
        let sample_rate = r.rate()?;
        let channels = match r.bits(4)? {
            14 => return Err(Error::Unsupported),
            n @ (0..=7 | 11 | 12) => n as u8,
            _ => return Err(Error::Range),
        };
        let mut sbr = None;
        if matches!(object, SBR | PARAMETRIC_STEREO) {
            sbr = Some(Sbr {
                parametric_stereo: object == PARAMETRIC_STEREO,
                sample_rate: r.rate()?,
            });
            object = r.object()?;
        }
        let profile = match object {
            1 => Profile::Main,
            2 => Profile::Lc,
            3 => Profile::Ssr,
            4 => Profile::Ltp,
            0 => return Err(Error::Range),
            _ => return Err(Error::Unsupported),
        };
        let short_frames = r.bits(1)? != 0;
        if r.bits(1)? != 0 {
            r.bits(14)?; // coreCoderDelay
        }
        r.bits(1)?; // extensionFlag
        let layout = match channels {
            0 => Layout::read(&mut r)?,
            n => Layout::Standard(n),
        };
        if sbr.is_none() && r.left() >= 16 && r.bits(11)? == SYNC_SBR {
            // The backward compatible form can also say that SBR is absent.
            if r.object()? == SBR && r.bits(1)? != 0 {
                let sample_rate = r.rate()?;
                let parametric_stereo = r.left() >= 12 && r.bits(11)? == SYNC_PS && r.bits(1)? != 0;
                sbr = Some(Sbr {
                    sample_rate,
                    parametric_stereo,
                });
            }
        }
        if sbr.is_some_and(|sbr| sbr.parametric_stereo)
            && !matches!(
                layout.elements()[..],
                [Element {
                    channels: Channels::Single(_),
                    ..
                }]
            )
        {
            return Err(Error::Range);
        }
        Ok(Self {
            profile,
            sample_rate,
            layout,
            short_frames,
            sbr,
        })
    }

    /// Write the description. SBR uses the hierarchical form.
    pub fn write(&self) -> Vec<u8> {
        let mut w = Writer::default();
        let object = match self.profile {
            Profile::Main => 1,
            Profile::Lc => 2,
            Profile::Ssr => 3,
            Profile::Ltp => 4,
        };
        w.bits(
            match self.sbr {
                None => object,
                Some(sbr) if sbr.parametric_stereo => PARAMETRIC_STEREO,
                Some(_) => SBR,
            },
            5,
        );
        w.rate(self.sample_rate);
        w.bits(
            match self.layout {
                Layout::Standard(n) => n.into(),
                Layout::Program { .. } => 0,
            },
            4,
        );
        if let Some(sbr) = self.sbr {
            w.rate(sbr.sample_rate);
            w.bits(object, 5);
        }
        w.bits(self.short_frames.into(), 1);
        w.bits(0, 2); // no core coder, no extension
        if let Layout::Program { .. } = self.layout {
            let rate = RATES.iter().position(|&r| r == self.sample_rate.get());
            self.layout.write(&mut w, object, rate.unwrap_or(3) as u32);
        }
        w.data
    }
}

struct Reader<'a> {
    data: &'a [u8],
    position: usize,
}

impl Reader<'_> {
    fn align(&mut self) {
        self.position = self.position.next_multiple_of(8);
    }

    fn left(&self) -> usize {
        8 * self.data.len() - self.position
    }

    fn bits(&mut self, count: usize) -> Result<u32, Error> {
        if self.left() < count {
            return Err(Error::Truncated);
        }
        let mut value = 0;
        for _ in 0..count {
            let byte = self.data[self.position / 8];
            value = value << 1 | u32::from(byte >> (7 - self.position % 8) & 1);
            self.position += 1;
        }
        Ok(value)
    }

    fn object(&mut self) -> Result<u32, Error> {
        Ok(match self.bits(5)? {
            ESCAPE => 32 + self.bits(6)?,
            n => n,
        })
    }

    fn rate(&mut self) -> Result<NonZeroU32, Error> {
        let rate = match self.bits(4)? {
            EXPLICIT_RATE => self.bits(24)?,
            n => *RATES.get(n as usize).ok_or(Error::Range)?,
        };
        NonZeroU32::new(rate).ok_or(Error::Range)
    }
}

#[derive(Default)]
struct Writer {
    data: Vec<u8>,
    used: usize,
}

impl Writer {
    fn align(&mut self) {
        self.used = self.used.next_multiple_of(8);
    }

    fn bits(&mut self, value: u32, count: usize) {
        for i in (0..count).rev() {
            if self.used.is_multiple_of(8) {
                self.data.push(0);
            }
            if let Some(last) = self.data.last_mut() {
                *last |= ((value >> i & 1) as u8) << (7 - self.used % 8);
            }
            self.used += 1;
        }
    }

    fn rate(&mut self, rate: NonZeroU32) {
        match RATES.iter().position(|&r| r == rate.get()) {
            Some(i) => self.bits(i as u32, 4),
            None => {
                self.bits(EXPLICIT_RATE, 4);
                self.bits(rate.get(), 24);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn media(rate: u32, channels: u32) -> Audio {
        Audio {
            sample_rate: rate.try_into().unwrap(),
            channels: channels.try_into().unwrap(),
        }
    }

    #[test]
    fn low_complexity_survives_writing_and_reading() {
        for (rate, channels, bytes) in [
            (48_000, 2, &[0x11, 0x90][..]),
            (44_100, 1, &[0x12, 0x08]),
            (8_000, 8, &[0x15, 0xb8]),
            (50_000, 6, &[0x17, 0x80, 0x61, 0xa8, 0x30]),
        ] {
            let config = AudioSpecificConfig::lc(media(rate, channels)).unwrap();
            assert_eq!(config.write(), bytes);
            assert_eq!(AudioSpecificConfig::read(bytes), Ok(config));
            assert_eq!(config.media(), media(rate, channels));
            assert_eq!(
                (config.profile(), config.frame_samples()),
                (Profile::Lc, 1024)
            );
        }
        for (rate, channels, error) in [
            (48_000, 7, Error::Unsupported),
            (48_000, 9, Error::Unsupported),
            (1 << 24, 2, Error::Range),
        ] {
            assert_eq!(AudioSpecificConfig::lc(media(rate, channels)), Err(error));
        }
    }

    #[test]
    fn silence_has_every_element() {
        for (config, bits) in [
            (&[0x11, 0x88][..], 7 + 22 + 3),
            (&[0x11, 0x90], 7 + 45 + 3),
            (&[0x11, 0xb0], 4 * 7 + 2 * 22 + 2 * 45 + 3),
        ] {
            let silence = AudioSpecificConfig::read(config).unwrap().silence();
            assert_eq!(silence.len(), usize::div_ceil(bits, 8));
            let mut r = Reader {
                data: &silence,
                position: bits - 3,
            };
            assert_eq!(r.bits(3), Ok(7));
        }
    }

    #[test]
    fn both_forms_of_bandwidth_extension_give_the_output_format() {
        let mut signalled = Writer::default();
        for (value, count) in [
            (2, 5),
            (6, 4),
            (1, 4),
            (0, 3),
            (SYNC_SBR, 11),
            (SBR, 5),
            (1, 1),
            (3, 4),
            (SYNC_PS, 11),
            (1, 1),
        ] {
            signalled.bits(value, count);
        }
        let config = AudioSpecificConfig::read(&signalled.data).unwrap();
        let sbr = Sbr {
            sample_rate: 48_000.try_into().unwrap(),
            parametric_stereo: true,
        };
        assert_eq!(config.sbr(), Some(sbr));
        assert_eq!(config.media(), media(48_000, 2));
        assert_eq!(AudioSpecificConfig::read(&config.write()), Ok(config));
        // The form that FFmpeg writes for plain LC says that SBR is absent.
        let plain = AudioSpecificConfig::read(&[0x11, 0x90, 0x56, 0xe5, 0x00]).unwrap();
        assert_eq!(plain, AudioSpecificConfig::lc(media(48_000, 2)).unwrap());
    }

    #[test]
    fn channels_have_places() {
        use Speaker::*;
        let speakers = |bytes: &[u8]| AudioSpecificConfig::read(bytes).unwrap().speakers();
        let front = [FrontLeft, FrontRight, FrontCenter];
        assert_eq!(speakers(&[0x11, 0x88]), [FrontCenter]);
        assert_eq!(speakers(&[0x11, 0x98]), front);
        assert_eq!(
            speakers(&[0x11, 0xb0]),
            [&front[..], &[LowFrequency, BackLeft, BackRight]].concat()
        );
        assert_eq!(
            speakers(&[0x11, 0xd8]),
            [&front[..], &[LowFrequency, BackCenter, SideLeft, SideRight]].concat()
        );
        let surround = [LowFrequency, BackLeft, BackRight, SideLeft, SideRight];
        assert_eq!(speakers(&[0x11, 0xe0]), [&front[..], &surround].concat());
        // The description that the encoder of FFmpeg writes for 5.1 with
        // side speakers, which its program calls back speakers.
        let program = [
            0x11, 0x80, 0x04, 0xc8, 0x05, 0x00, 0x01, 0x08, 0x80, 0x0d, 0x4c, 0x61, 0x76, 0x63,
            0x36, 0x33, 0x2e, 0x32, 0x34, 0x2e, 0x31, 0x30, 0x30, 0x56, 0xe5, 0x00,
        ];
        let config = AudioSpecificConfig::read(&program).unwrap();
        assert_eq!(
            config.speakers(),
            [&front[..], &[LowFrequency, BackLeft, BackRight]].concat()
        );
        assert_eq!(config.media(), media(48_000, 6));
        assert_eq!(AudioSpecificConfig::read(&config.write()), Ok(config));
        // Every truncated form is an error, and none panics.
        for n in 0..12 {
            assert!(AudioSpecificConfig::read(&program[..n]).is_err());
        }
    }

    #[test]
    fn refuse_reserved_unsupported_and_short_descriptions() {
        for (bytes, error) in [
            (&[][..], Error::Truncated),
            (&[0x11], Error::Truncated),
            (&[0x17, 0x80, 0x61], Error::Truncated),
            // Reserved rate and channel configurations.
            (&[0x16, 0x90], Error::Range),
            (&[0x11, 0xc0], Error::Range),
            // The program config element is missing.
            (&[0x11, 0x80], Error::Truncated),
            // Height channels in both ways, error resilient LC, USAC.
            (
                &[
                    0x11, 0x80, 0x04, 0xcc, 0x05, 0x20, 0x01, 0x09, 0x44, 0x00, 0x03, 0xac, 0x04,
                    0x2f,
                ],
                Error::Unsupported,
            ),
            (&[0x11, 0xf0], Error::Unsupported),
            (&[0x89, 0x90], Error::Unsupported),
            (&[0xf9, 0x46, 0x40], Error::Unsupported),
            // Parametric stereo on a stereo core.
            (&[0xeb, 0x11, 0x88, 0x00], Error::Range),
        ] {
            assert_eq!(AudioSpecificConfig::read(bytes), Err(error), "{bytes:02x?}");
        }
    }
}
