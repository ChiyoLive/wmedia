//! Compare scoped and pooled scheduling on 120 preloaded 60 Hz frames.
#[cfg(target_arch = "wasm32")]
fn main() {}

#[cfg(not(target_arch = "wasm32"))]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use clap::{
        Parser,
        builder::{PossibleValuesParser, TypedValueParser},
    };
    use std::{
        fs::File,
        io::{BufReader, Read},
        path::PathBuf,
        sync::{Arc, Barrier},
        time::Instant,
    };
    use wmedia_core::{Encoder, FramePool, Output, TimeBase, Timestamp, Video, Yuv420p};
    use wmedia_h264_enc::{H264Config, H264Encoder, Profile, RateControl};

    /// Compare scoped and pooled scheduling
    #[derive(Parser)]
    struct Args {
        /// Packed I420 with at least 120 frames
        input: PathBuf,
        #[arg(value_parser = PossibleValuesParser::new(["720", "1080"]).try_map(|s| s.parse::<u32>()))]
        height: u32,
    }

    let Args { input, height } = Args::parse();
    let mut input = BufReader::new(File::open(input)?);
    let width = height * 16 / 9;
    let size = Video {
        width: width.try_into()?,
        height: height.try_into()?,
    };
    let tb = TimeBase::new(1, 60).unwrap();
    let mut storage = FramePool::<Yuv420p>::new(size, 120).ok_or("pool")?;
    let mut frames = Vec::new();
    for t in 0..120 {
        let mut f = storage.try_acquire().ok_or("frame")?;
        for (i, w) in [width, width / 2, width / 2].into_iter().enumerate() {
            let (data, stride) = f.plane_mut(i).unwrap();
            for row in data.chunks_exact_mut(stride) {
                input.read_exact(&mut row[..w as usize])?;
            }
        }
        let mut frame = f.freeze();
        frame.pts = Some(Timestamp {
            ticks: t,
            time_base: tb,
        });
        frames.push(frame);
    }
    let pool = Arc::new(
        rayon_core::ThreadPoolBuilder::new()
            .num_threads(4)
            .build()?,
    );
    let run = |pooled: bool, gate: &Barrier| {
        let (_, tools) = wmedia_bench::video::enc::h264::coding_tools("aq").unwrap();
        let mut config = H264Config {
            profile: Profile::High,
            keyframe_interval: Some(60),
            slices: 4,
            tools,
            ..H264Config::basic(RateControl::Cqp(30))
        };
        config.threads.pool = pooled.then(|| pool.clone());
        let mut encoder = H264Encoder::new(config, size, tb, tb).unwrap();
        let mut bytes = Vec::with_capacity(120);
        let mut times = Vec::with_capacity(120);
        gate.wait();
        for (t, frame) in frames.iter().cloned().enumerate() {
            let start = Instant::now();
            encoder.send(frame).unwrap();
            let Output::Ready(p) = encoder.receive().unwrap() else {
                panic!()
            };
            times.push(start.elapsed().as_nanos());
            assert_eq!(p.timing.pts, Some(t as i64));
            assert_eq!(p.timing.dts, p.timing.pts);
            assert_eq!(p.flags.random_access, t % 60 == 0);
            bytes.push(p.data);
        }
        (bytes, times)
    };
    let solo = Barrier::new(1);
    let scoped = run(false, &solo);
    let pooled = run(true, &solo);
    let pair = Barrier::new(2);
    let (a, b) = std::thread::scope(|scope| {
        let a = scope.spawn(|| run(true, &pair));
        let b = run(true, &pair);
        (a.join().unwrap(), b)
    });
    println!("schedule,fps,p95_ms,p99_ms,late");
    for (label, (bytes, times)) in [
        ("scoped", &scoped),
        ("pool", &pooled),
        ("shared_a", &a),
        ("shared_b", &b),
    ] {
        assert!(bytes == &scoped.0, "packet mismatch: {label}");
        let mut ns = times.clone();
        ns.sort_unstable();
        let fps = 120e9 / ns.iter().sum::<u128>() as f64;
        let late = ns.iter().filter(|&&v| v * 60 > 1_000_000_000).count();
        println!(
            "{label},{fps:.3},{:.3},{:.3},{late}",
            ns[113] as f64 / 1e6,
            ns[118] as f64 / 1e6
        );
    }
    Ok(())
}
