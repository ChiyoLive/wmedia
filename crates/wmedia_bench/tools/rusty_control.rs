//! Copy into the pinned external rusty_h264-cli/src/bin directory.
//! Keep the control outside the wmedia build and its dependency graph.
#![forbid(unsafe_code)]

use rusty_h264::{Encoder, EncoderConfig, Preset, YuvFrame};
use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Write};
use std::time::Instant;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [input, w, h, num, den, n, profile, preset, mode, point] = args.as_slice() else {
        return Err(
            "INPUT WIDTH HEIGHT FPS_NUM FPS_DEN FRAMES base|high fast|balanced abr|qp POINT".into(),
        );
    };
    let (w, h, n) = (
        w.parse::<usize>()?,
        h.parse::<usize>()?,
        n.parse::<usize>()?,
    );
    let (num, den) = (num.parse::<u32>()?, den.parse::<u32>()?);
    if !(16..=4096).contains(&w)
        || !(16..=2160).contains(&h)
        || w % 2 + h % 2 != 0
        || n == 0
        || den == 0
        || num < den
        || u64::from(num) > 60 * u64::from(den)
    {
        return Err("invalid format or duration".into());
    }
    let mut cfg = match profile.as_str() {
        "base" => EncoderConfig::baseline(w, h),
        "high" => EncoderConfig::new(w, h),
        _ => return Err("invalid profile".into()),
    };
    cfg.preset = match preset.as_str() {
        "fast" => Preset::Fast,
        "balanced" => Preset::Balanced,
        _ => return Err("invalid preset".into()),
    };
    // The B-frame API buffers the sequence. Only compare immediate I/P output.
    cfg.level_idc = 52;
    cfg.framerate = (f64::from(num) / f64::from(den)) as f32;
    cfg.gop_size = 60;
    cfg.scenecut = 0;
    cfg.lookahead = 0;
    cfg.mbtree = false;
    cfg.bframes = 0;
    cfg.bframes_adaptive = false;
    cfg.num_ref_frames = 1;
    cfg.weightp = false;
    cfg.aq_strength = 0.0;
    cfg.i_qp_offset = 0;
    match mode.as_str() {
        "abr" if point.parse::<u32>()? > 0 => cfg.bitrate = point.parse()?,
        "qp" if point.parse::<u8>()? <= 51 => cfg.qp = point.parse()?,
        _ => return Err("invalid rate control or point".into()),
    }
    let mut enc = Encoder::new(cfg)?;
    let mut src = BufReader::new(File::open(input)?);
    let mut dst = BufWriter::new(File::create("stream.264")?);
    let mut times = BufWriter::new(File::create("latency.csv")?);
    writeln!(times, "frame,encode_ns,packet_bytes")?;
    let mut frame = YuvFrame {
        width: w,
        height: h,
        y: vec![0; w * h],
        u: vec![0; w * h / 4],
        v: vec![0; w * h / 4],
    };
    for i in 0..n {
        src.read_exact(&mut frame.y)?;
        src.read_exact(&mut frame.u)?;
        src.read_exact(&mut frame.v)?;
        let start = Instant::now();
        let bytes = enc.try_encode(&frame)?;
        let ns = start.elapsed().as_nanos();
        if bytes.is_empty() {
            return Err("delayed picture".into());
        }
        dst.write_all(&bytes)?;
        writeln!(times, "{i},{ns},{}", bytes.len())?;
    }
    if !enc.try_flush()?.is_empty() || src.read(&mut [0])? != 0 {
        return Err("unexpected delayed output or trailing input".into());
    }
    dst.flush()?;
    times.flush()?;
    Ok(())
}
