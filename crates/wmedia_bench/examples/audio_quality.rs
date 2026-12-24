//! Noise-to-mask ratios of decoded audio, aligned automatically.
//!
//! `audio_quality ORIGINAL RATE CHANNELS DECODED...` reads interleaved
//! little-endian f32 files and prints one CSV row per decoded file.
use std::{env, error::Error, fs};
use wmedia_bench::audio::ear;

fn channels(path: &str, n: usize) -> std::io::Result<Vec<Vec<f32>>> {
    let data = fs::read(path)?;
    let samples: Vec<f32> = data
        .as_chunks()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect();
    Ok((0..n)
        .map(|c| samples.iter().skip(c).step_by(n).copied().collect())
        .collect())
}

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = env::args().skip(1).collect();
    let [original, rate, n, decoded @ ..] = &args[..] else {
        return Err("expected ORIGINAL RATE CHANNELS DECODED...".into());
    };
    let (rate, n) = (rate.parse()?, n.parse()?);
    let x = channels(original, n)?;
    println!("file,delay,total,typical,worst5,disturbed,transient_total,transient_worst5");
    for path in decoded {
        let y = channels(path, n)?;
        let delay = ear::delay(&x[0], &y[0], 4096);
        let mean = |size| {
            let all: Vec<_> = x
                .iter()
                .zip(&y)
                .map(|(x, y)| ear::compare(x, &y[delay.min(y.len())..], rate, size))
                .collect();
            let of = |f: fn(&ear::Noise) -> f64| all.iter().map(f).sum::<f64>() / n as f64;
            [
                of(|v| v.total),
                of(|v| v.typical),
                of(|v| v.worst),
                of(|v| v.disturbed),
            ]
        };
        let (tone, step) = (mean(2048), mean(256));
        println!(
            "{path},{delay},{:.2},{:.2},{:.2},{:.1},{:.2},{:.2}",
            tone[0], tone[1], tone[2], tone[3], step[0], step[2]
        );
        if env::var_os("BANDS").is_some() {
            let bands = ear::compare(&x[0], &y[0][delay..], rate, 2048).bands;
            for (i, b) in bands.chunks(4).enumerate() {
                let mean = b.iter().sum::<f64>() / b.len() as f64;
                eprint!("{i}:{mean:.1} ");
            }
            eprintln!();
        }
    }
    Ok(())
}
