//! Single-threaded S6 conversion runs. Created once per round and backend.
use allocation_counter::measure;
use std::{hint::black_box, time::Instant};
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

fn run(src: Image, dst: Image, scalar: bool, frames: u32) {
    let input = buffers(src);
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
    let mut prepared = None;
    let options = Options {
        scalar,
        alpha: Alpha::Discard,
        ..Default::default()
    };
    let before = Instant::now();
    let prep = measure(|| prepared = Some(Plan::new(src, dst, options).unwrap()));
    let setup = before.elapsed();
    let plan = prepared.unwrap();
    plan.convert(&planes, &mut targets).unwrap();
    let mut work = || {
        plan.convert(black_box(&planes), black_box(&mut targets))
            .unwrap()
    };
    let stats = measure(|| {
        for _ in 0..3 {
            work();
        }
    });
    assert_eq!((stats.count_total, stats.bytes_max), (0, 0));
    let before = Instant::now();
    for _ in 0..frames {
        work();
    }
    let elapsed = before.elapsed();
    // Compare every output byte, padding included, outside the measured interval.
    let other = Plan::new(
        src,
        dst,
        Options {
            scalar: !scalar,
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
    assert!(reference == output);
    assert_eq!(plan.workspace_bytes() as u64, prep.bytes_max);
    println!("setup_us={:.3}", setup.as_secs_f64() * 1e6);
    println!("setup_allocations={}", prep.count_total);
    println!("workspace={}", prep.bytes_max);
    println!("allocations={}", stats.count_total);
    println!(
        "frame_us={:.3}",
        elapsed.as_secs_f64() * 1e6 / f64::from(frames)
    );
    println!("fps={:.6}", f64::from(frames) / elapsed.as_secs_f64());
    println!("layout_width={}", plan.layout_width());
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let case = args.next().ok_or("missing operation")?;
    if case == "build-info" {
        println!("{}", env!("WMEDIA_BUILD"));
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
        "i420-nv12" => (i, n),
        "nv12-i420" => (n, i),
        _ => return Err("unknown conversion".into()),
    };
    let scalar = match args.next().as_deref() {
        Some("scalar") => true,
        Some("wmedia") => false,
        _ => return Err("expected scalar or wmedia".into()),
    };
    let frames: u32 = args.next().ok_or("missing number of frames")?.parse()?;
    if frames == 0 {
        return Err("zero frames".into());
    }
    run(src, dst, scalar, frames);
    Ok(())
}
