//! Copy into the pinned external rusty_h264-cli/src/bin directory.
//! Keep the control outside the wmedia build and its dependency graph.
#![forbid(unsafe_code)]

use rusty_h264::{Encoder, EncoderConfig, Preset, YuvFrame};
use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Write};
use std::time::Instant;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args == ["--version"] {
        println!("rusty_h264-cli {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    let [
        input,
        w,
        h,
        num,
        den,
        n,
        profile,
        preset,
        mode,
        point,
        extra @ ..,
    ] = args.as_slice()
    else {
        return Err(
            "INPUT WIDTH HEIGHT FPS_NUM FPS_DEN FRAMES base|high|zero|live|recording|gop fast|balanced|quality abr|qp POINT [KEYINT]".into(),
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
        "base" | "zero" => EncoderConfig::baseline(w, h),
        "high" | "live" | "recording" | "gop" => EncoderConfig::new(w, h),
        _ => return Err("invalid profile".into()),
    };
    cfg.preset = match preset.as_str() {
        "fast" => Preset::Fast,
        "balanced" => Preset::Balanced,
        "quality" => Preset::Quality,
        _ => return Err("invalid preset".into()),
    };
    cfg.level_idc = 52;
    cfg.framerate = (f64::from(num) / f64::from(den)) as f32;
    cfg.gop_size = match extra {
        [] => 60, // Fixed-thread archive and matched I/P diagnostics.
        [value] if !matches!(profile.as_str(), "base" | "high") => {
            value.parse::<std::num::NonZeroU32>()?.get()
        }
        _ => return Err("unexpected keyframe interval".into()),
    };
    match profile.as_str() {
        "base" | "high" => {
            // Preserve the original matched I/P diagnostic.
            cfg.scenecut = 0;
            cfg.lookahead = 0;
            cfg.mbtree = false;
            cfg.bframes = 0;
            cfg.bframes_adaptive = false;
            cfg.num_ref_frames = 1;
            cfg.weightp = false;
            cfg.aq_strength = 0.0;
            cfg.i_qp_offset = 0;
        }
        "zero" | "live" if mode == "abr" => {
            // Streaming ABR is causal. B pictures require the batch API.
            cfg.mbtree = false;
            cfg.lookahead = 0;
            cfg.bframes = 0;
        }
        "recording" if mode == "qp" => {
            // Match upstream CLI auto B selection and use its whole-clip API.
            cfg.bframes = 3;
            cfg.bframes_adaptive = true;
        }
        "gop" if mode == "qp" => {
            // Separate offline throughput point. In 1.0.0 constant QP with
            // no B pictures allows encode_all to distribute complete GOPs.
            cfg.bframes = 0;
            cfg.bframes_adaptive = false;
        }
        _ => return Err("expected streaming abr or batch qp".into()),
    }
    match mode.as_str() {
        "abr" if point.parse::<u32>()? > 0 => cfg.bitrate = point.parse()?,
        "qp" if point.parse::<u8>()? <= 51 => cfg.qp = point.parse()?,
        _ => return Err("invalid rate control or point".into()),
    }
    let mut enc = Encoder::new(cfg)?;
    let mut src = BufReader::new(File::open(input)?);
    let mut dst = BufWriter::new(File::create("stream.264")?);
    let mut read_frame = |frame: &mut YuvFrame| -> std::io::Result<()> {
        src.read_exact(&mut frame.y)?;
        src.read_exact(&mut frame.u)?;
        src.read_exact(&mut frame.v)
    };
    let new_frame = || YuvFrame {
        width: w,
        height: h,
        y: vec![0; w * h],
        u: vec![0; w * h / 4],
        v: vec![0; w * h / 4],
    };
    if matches!(profile.as_str(), "recording" | "gop") {
        let mut frames = Vec::with_capacity(n);
        for _ in 0..n {
            let mut frame = new_frame();
            read_frame(&mut frame)?;
            frames.push(frame);
        }
        let units = enc.encode_all(&frames)?;
        if units.len() != n || src.read(&mut [0])? != 0 {
            return Err("incorrect batch length".into());
        }
        for bytes in units {
            if bytes.is_empty() {
                return Err("empty access unit".into());
            }
            dst.write_all(&bytes)?;
        }
        dst.flush()?;
        return Ok(());
    }
    let mut times = BufWriter::new(File::create("latency.csv")?);
    writeln!(times, "frame,encode_ns,packet_bytes")?;
    let events = std::env::var_os("WMEDIA_PACKET_EVENTS").is_some();
    let mut frame = new_frame();
    for i in 0..n {
        read_frame(&mut frame)?;
        let start = Instant::now();
        let bytes = enc.try_encode(&frame)?;
        let ns = start.elapsed().as_nanos();
        if events {
            eprintln!("packet {i}");
        }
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
