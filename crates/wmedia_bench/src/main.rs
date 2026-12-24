//! Command line of the benchmark harness.
#![forbid(unsafe_code)]
use wmedia_bench::{Result, video};

fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let mut word = || args.next().and_then(|s| s.into_string().ok());
    match (word().as_deref(), word().as_deref()) {
        (Some("enc"), Some("h264")) => video::enc::h264::run(args),
        (Some("dec"), Some("h264")) => video::dec::h264::run(args),
        _ => Err(
            "usage: wmedia_bench enc h264 track|compare ... or dec h264 run|compare|damage ..."
                .into(),
        ),
    }
}
