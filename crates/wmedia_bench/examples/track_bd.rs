//! Integrate one reference and one candidate quality sweep from tools/tracks.py.
#![forbid(unsafe_code)]
use std::{collections::BTreeMap, env, fs};
use wmedia_bench::{Point, bd_quality, bd_rate};

type Curves = [[Vec<Point>; 3]; 2];

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut candidate_label = None;
    let mut clips = BTreeMap::<String, Curves>::new();
    let mut args = env::args_os().skip(1).peekable();
    let mut full_precision = false;
    let mut quality_delta = false;
    while let Some(arg) = args.next_if(|arg| arg == "--full-precision" || arg == "--quality-delta")
    {
        if arg == "--full-precision" {
            full_precision = true;
        } else {
            quality_delta = true;
        }
    }
    for path in args {
        for row in fs::read_to_string(path)?.lines().skip(1) {
            let fields: Vec<_> = row.split(',').collect();
            if fields.len() != 18 || fields[4] != "0" {
                return Err("expected a quality CSV".into());
            }
            let key = format!("{},{}", fields[0], fields[1]);
            let side = match fields[3] {
                "reference" => 0,
                label @ ("wmedia" | "x264-ip" | "x264-flat") => {
                    if candidate_label
                        .replace(label.to_owned())
                        .is_some_and(|prior| prior != label)
                    {
                        return Err("cannot mix candidate labels".into());
                    }
                    1
                }
                _ => return Err("unknown side".into()),
            };
            let curves = &mut clips.entry(key).or_default()[side];
            let rate = fields[5].parse()?;
            for (i, curve) in curves.iter_mut().enumerate() {
                let value = fields[14 + i].parse::<f64>()?;
                let quality = if i == 1 {
                    -10. * (1. - value).log10()
                } else {
                    value
                };
                curve.push(Point { rate, quality });
            }
        }
    }
    if quality_delta {
        println!("mode,clip,psnr_delta_db,ssim_delta_db,vmaf_delta");
    } else {
        println!("mode,clip,psnr_percent,ssim_percent,vmaf_percent");
    }
    for (key, [reference, candidate]) in clips {
        print!("{key}");
        for (a, b) in reference.iter().zip(candidate) {
            let delta = if quality_delta {
                bd_quality(a, &b)
            } else {
                bd_rate(a, &b)
            };
            match delta {
                Some(value) if full_precision => print!(",{value}"),
                Some(value) => print!(",{value:.3}"),
                None => print!(",n/a"),
            }
        }
        println!();
    }
    Ok(())
}
