//! Settings and changes that several test programs use.
#![allow(dead_code)]
use wmedia_h264_enc::{EncodingMode, Error, H264Config, H264Encoder, RateControl};

/// The simplest encoder. Pools schedule one picture at a time unless a
/// test asks for more.
pub fn basic(rate: RateControl) -> H264Config {
    let mut config = H264Config::basic(rate);
    config.threads.pictures = Some(0);
    config
}

pub trait Change {
    /// Change some settings and keep the others.
    fn change(&mut self, edit: impl FnOnce(&mut H264Config)) -> Result<(), Error>;

    /// Change the mode without the options that depend on it.
    fn select(&mut self, mode: EncodingMode) -> Result<(), Error> {
        self.change(|c| {
            c.mode = mode;
            c.tools.directional_intra = false;
            c.tools.rdo = false;
            c.tools.temporal_aq = false;
            c.b_frames = c.b_frames.min(u8::from(mode != EncodingMode::ZeroLatency));
            c.b_pyramid = false;
            c.search_budget = None;
            c.threads.pictures = Some(0);
        })
    }
}

impl Change for H264Encoder {
    fn change(&mut self, edit: impl FnOnce(&mut H264Config)) -> Result<(), Error> {
        let mut config = self.config().clone();
        edit(&mut config);
        self.reconfigure(config)
    }
}

/// Name of the setting that the encoder complained about.
pub fn rejected<T: std::fmt::Debug>(result: Result<T, Error>) -> &'static str {
    match result {
        Err(Error::Invalid { setting, .. } | Error::Unsupported { setting }) => setting,
        other => panic!("expected a rejected setting, got {other:?}"),
    }
}
