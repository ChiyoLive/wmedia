//! Single-threaded S6 conversion runs. Created once per round and backend.
use allocation_counter::measure;
use std::{
    hint::black_box,
    io::Write,
    process::{Command, Stdio},
    time::{Duration, Instant},
};
#[cfg(feature = "scale-candidates")]
#[path = "scale_cpu/candidates.rs"]
mod candidates;
use wmedia_core::{ColorTags, PixelFormat, Plane, PlaneMut, Video};
use wmedia_scale::{Alpha, Image, Options, Plan};

fn buffers(image: Image) -> Vec<(Vec<u8>, usize)> {
    (0..image.format.planes())
        .map(|i| {
            let (row, lines) = image.format.shape(image.size, i).unwrap();
            let stride = if image.format == PixelFormat::Nv12 {
                2048
            } else {
                row
            };
            let mut bytes = vec![0xcd; stride * (lines - 1) + row];
            for (y, line) in bytes.chunks_mut(stride).enumerate() {
                for (x, n) in line[..row].iter_mut().enumerate() {
                    *n = (x * 23 + (x ^ y) * 7 + 53 * i) as u8;
                }
            }
            (bytes, stride)
        })
        .collect()
}

fn native(case: &str, frames: u32, planes: &[Plane<'_>], targets: &mut [PlaneMut<'_>]) -> Duration {
    let path = std::env::args_os().nth(4).expect("missing libyuv driver");
    let mut child = Command::new(path)
        .arg(case)
        .arg(frames.to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut pipe = child.stdin.take().unwrap();
    for p in planes {
        pipe.write_all(p.data).unwrap();
    }
    for p in targets.iter() {
        pipe.write_all(p.data).unwrap();
    }
    drop(pipe);
    let result = child.wait_with_output().unwrap();
    assert!(result.status.success(), "libyuv failed: {}", result.status);
    let (ns, mut data) = result.stdout.split_at(8);
    for p in targets {
        let (bytes, rest) = data.split_at(p.data.len());
        p.data.copy_from_slice(bytes);
        data = rest;
    }
    assert!(data.is_empty());
    Duration::from_nanos(u64::from_le_bytes(ns.try_into().unwrap()))
}

fn run(case: &str, src: Image, dst: Image, backend: &str, frames: u32) {
    let portable = backend == "portable";
    let ours = portable || backend == "wmedia";
    let mut input = buffers(src);
    // A flat non-neutral patch isolates matrix, chroma order and alpha from
    // the different reconstruction filters in the two-stage preview paths.
    let patch = std::env::args().any(|arg| arg == "--patch");
    if patch {
        assert_eq!(case, "nv12-rgba");
        input[0].0.fill(120);
        for uv in input[1].0.as_chunks_mut::<2>().0 {
            uv.copy_from_slice(&[84, 174]);
        }
    }
    let planes: Vec<_> = input
        .iter()
        .map(|(b, s)| Plane {
            data: b,
            stride: *s,
        })
        .collect();
    let mut output = buffers(dst);
    let mut targets: Vec<_> = output
        .iter_mut()
        .map(|(b, s)| PlaneMut {
            data: b,
            stride: *s,
        })
        .collect();
    let options = Options {
        portable,
        alpha: Alpha::Discard,
        ..Default::default()
    };
    let elapsed = if backend == "libyuv" {
        native(case, frames, &planes, &mut targets)
    } else {
        let mut prepared = None;
        #[cfg(feature = "scale-candidates")]
        let mut candidate = None;
        let before = Instant::now();
        let prep = measure(|| {
            if ours {
                prepared = Some(Plan::new(src, dst, options).unwrap());
            } else {
                #[cfg(feature = "scale-candidates")]
                {
                    candidate = Some(candidates::Candidate::new(case));
                }
                #[cfg(not(feature = "scale-candidates"))]
                panic!("rebuild with --features scale-candidates");
            }
        });
        let setup = before.elapsed();
        if let Some(plan) = &prepared {
            assert_eq!(plan.workspace_bytes() as u64, prep.bytes_max);
            println!("layout_width={}", plan.layout_width());
        }
        let mut work = || {
            if let Some(plan) = &prepared {
                plan.convert(black_box(&planes), black_box(&mut targets))
                    .unwrap();
            } else {
                #[cfg(feature = "scale-candidates")]
                candidate
                    .as_mut()
                    .unwrap()
                    .convert(black_box(&planes), black_box(&mut targets));
            }
        };
        work();
        let stats = measure(|| {
            for _ in 0..3 {
                work();
            }
        });
        if ours {
            assert_eq!((stats.count_total, stats.bytes_max), (0, 0));
        }
        let before = Instant::now();
        for _ in 0..frames {
            work();
        }
        let elapsed = before.elapsed();
        println!("setup_us={:.3}", setup.as_secs_f64() * 1e6);
        println!("setup_allocations={}", prep.count_total);
        println!("workspace={}", prep.bytes_max);
        println!("allocations={}", stats.count_total);
        elapsed
    };
    // Compare every output byte, padding included, outside the measured interval.
    let other = Plan::new(
        src,
        dst,
        Options {
            portable: !portable,
            ..options
        },
    )
    .unwrap();
    let mut reference = buffers(dst);
    let mut view: Vec<_> = reference
        .iter_mut()
        .map(|(b, s)| PlaneMut {
            data: b,
            stride: *s,
        })
        .collect();
    other.convert(&planes, &mut view).unwrap();
    let mut worst = 0;
    let mut sum = 0u64;
    let mut changed = 0;
    let mut count = 0;
    for (i, ((actual, stride), (expected, _))) in output.iter().zip(&reference).enumerate() {
        let (row, _) = dst.format.shape(dst.size, i).unwrap();
        for (a, b) in actual.chunks(*stride).zip(expected.chunks(*stride)) {
            assert_eq!(&a[row..], &b[row..], "padding overwritten");
            for (&x, &y) in a[..row].iter().zip(&b[..row]) {
                let diff = x.abs_diff(y);
                worst = worst.max(diff);
                sum += u64::from(diff);
                changed += u32::from(diff != 0);
                count += 1;
            }
        }
    }
    if ours || matches!(case, "i420-nv12" | "nv12-i420") {
        assert_eq!(worst, 0);
    }
    if patch {
        assert!(worst <= 2, "flat-color mismatch: {worst}");
    }
    println!("max_error={worst}");
    println!("mae={:.8}", sum as f64 / f64::from(count));
    println!("changed={changed}");
    println!(
        "frame_us={:.3}",
        elapsed.as_secs_f64() * 1e6 / f64::from(frames)
    );
    println!("fps={:.6}", f64::from(frames) / elapsed.as_secs_f64());
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let case = args.next().ok_or("missing operation")?;
    if case == "build-info" {
        println!("{}", env!("WMEDIA_BUILD"));
        return Ok(());
    }
    #[cfg(feature = "scale-candidates")]
    if case == "probe-stride" {
        println!("stride_mismatches={}", candidates::missing_rows());
        return Ok(());
    }
    let hd = Video::new(1920, 1080).unwrap();
    let i = Image::new(hd, PixelFormat::Yuv420p).with_color(ColorTags::BT709);
    let n = Image::new(hd, PixelFormat::Nv12).with_color(ColorTags::BT709);
    let (src, dst) = match case.as_str() {
        "rgba-i420" => (Image::new(hd, PixelFormat::Rgba), i),
        "nv12-rgba" => (
            n,
            Image::new(Video::new(640, 360).unwrap(), PixelFormat::Rgba),
        ),
        "i420-half" => (
            i,
            Image::new(Video::new(960, 540).unwrap(), PixelFormat::Yuv420p)
                .with_color(ColorTags::BT709),
        ),
        "i420-nv12" => (i, n),
        "nv12-i420" => (n, i),
        _ => return Err("unknown conversion".into()),
    };
    let backend = args.next().ok_or("missing backend")?;
    if !matches!(
        backend.as_str(),
        "wmedia" | "portable" | "libyuv" | "candidate"
    ) {
        return Err("unknown backend".into());
    }
    let frames: u32 = args.next().ok_or("missing number of frames")?.parse()?;
    if frames == 0 {
        return Err("zero frames".into());
    }
    run(&case, src, dst, &backend, frames);
    Ok(())
}
