//! G1.1b separates the blind estimator from rendering and evaluation.
pub(super) mod fit;
mod fixtures;

use super::{PIXELS, SIZE};
use fit::{Fit, Prediction, Velocity, interior};
use fixtures::{Case, Kind};

fn visible(v: Velocity, x: i32, y: i32, t: i32) -> bool {
    let bounds = 0..SIZE as i32;
    bounds.contains(&(x + t * v.0)) && bounds.contains(&(y + t * v.1))
}

// At positive t, two constant-velocity tracks from the same origin reach
// the same site iff their velocities coincide. Count each site just once.
fn links(actual: &[Velocity], predicted: &[Velocity], length: usize) -> [usize; 3] {
    let mut tp = 0;
    let mut targets = 0;
    let mut found = 0;
    for y in (2..SIZE as i32).step_by(4) {
        for x in (2..SIZE as i32).step_by(4) {
            for t in 1..length as i32 {
                for &v in actual {
                    if visible(v, x, y, t) {
                        targets += 1;
                        tp += usize::from(predicted.contains(&v));
                    }
                }
                found += predicted.iter().filter(|&&v| visible(v, x, y, t)).count();
            }
        }
    }
    [tp, found - tp, targets - tp]
}

fn correlation(a: &[f64], b: &[f64]) -> f64 {
    let mean = |v: &[f64]| interior().map(|i| v[i]).sum::<f64>() / interior().count() as f64;
    let (a0, b0) = (mean(a), mean(b));
    let (mut aa, mut ab, mut bb) = (0., 0., 0.);
    for i in interior() {
        let (x, y) = (a[i] - a0, b[i] - b0);
        aa += x * x;
        ab += x * y;
        bb += y * y;
    }
    if aa * bb == 0. {
        0.
    } else {
        ab / (aa * bb).sqrt()
    }
}

fn observations(frames: &[Vec<u8>]) -> Vec<(i32, &[u8])> {
    frames
        .iter()
        .enumerate()
        .filter(|(t, _)| *t != frames.len() / 2)
        .map(|(t, y)| (t as i32, y.as_slice()))
        .collect()
}

fn metrics(fit: &Fit, frames: &[Vec<u8>]) -> String {
    let t = frames.len() / 2;
    let target = &frames[t];
    let prev: f64 = interior()
        .map(|i| (f64::from(target[i]) - f64::from(frames[t - 1][i])).powi(2))
        .sum();
    let cancel: f64 = interior()
        .map(|i| {
            (fit::cancel(&frames[t - 1], &frames[t - 2], fit.v, i) - f64::from(target[i])).powi(2)
        })
        .sum();
    let [one, two] = fit.inner;
    let [(ax, ay), (bx, by)] = fit.v;
    let err = |p: &Prediction| p.sse(target);
    format!(
        "{ax},{ay},{bx},{by},{one:.6},{two:.6},{},{prev:.0},{:.6},{:.6},{:.6},{:.6},{cancel:.0}",
        u8::from(fit.split),
        err(&fit.single),
        err(&fit.direct),
        err(&fit.joint),
        err(fit.chosen())
    )
}

const HEADER: &str =
    "ax,ay,bx,by,inner_one,inner_two,split,previous,single,direct,joint,selected,cancel";

pub fn development(frames: &[Vec<u8>]) {
    let fit = fit::estimate(&observations(frames), (frames.len() / 2) as i32);
    println!("{HEADER}");
    println!("{}", metrics(&fit, frames));
}

fn score(case: Case, length: usize, seed: u32) {
    let frames = case.render(length, seed);
    let input = observations(&frames);
    let query = (length / 2) as i32;
    let fit = fit::estimate(&input, query);
    let chosen = &fit.v[..if fit.split { 2 } else { 1 }];
    let v = case.motion;
    let mut stats = String::from(",,,,,,");
    if matches!(case.kind, Kind::Main | Kind::Weak | Kind::Contrast) {
        let oracle = fit::oracle(&input, query, v);
        let sse = oracle.sse(&frames[query as usize]);
        let [tp, fp, miss] = links(&v, chosen, length);
        let [a, b] = v.map(|m| chosen.iter().position(|&w| w == m));
        let mut corr = 0.;
        let mut alpha = None;
        if let (Some(i), Some(j)) = (a, b) {
            let reference = case.layers(query, seed);
            let prediction = &fit.joint;
            corr = correlation(&prediction.fields[i], &reference[0])
                .min(correlation(&prediction.fields[j], &reference[1]));
            alpha = prediction.weight().map(|w| if i == 0 { w } else { 1. - w });
        }
        let error = alpha.map_or(1., |x| (x - case.weight()).abs());
        let weight = alpha.map_or(String::new(), |x| format!("{x:.8}"));
        stats = format!("{sse:.6},{tp},{fp},{miss},{corr:.8},{weight},{error:.8}");
    }
    println!(
        "{:?},{},{},{length},{seed},{},{stats}",
        case.kind,
        case.pair,
        case.weight(),
        metrics(&fit, &frames)
    );
}

pub fn synthetic(dump: bool, first_seed: u32) {
    use std::io::Write;
    if !dump {
        println!(
            "case,pair,weight,frames,seed,{HEADER},oracle,tp,fp,fn,min_corr,estimate,weight_error"
        );
    }
    for case in fixtures::cases() {
        for length in [8, 16] {
            for seed in first_seed..first_seed + 3 {
                if dump {
                    for plane in case.render(length, seed) {
                        std::io::stdout().write_all(&plane).unwrap();
                    }
                } else {
                    score(case, length, seed);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn three_samples_cancel_the_cross_terms_up_to_integer_rounding() {
        for case in fixtures::cases().filter(|c| matches!(c.kind, Kind::Main)) {
            let f = case.render(8, 1);
            for i in interior() {
                let prediction = fit::cancel(&f[3], &f[2], case.motion, i);
                assert!((prediction - f64::from(f[4][i])).abs() <= 1.);
            }
        }
    }

    #[test]
    fn missing_frame_cannot_affect_search_or_selection() {
        let mut frames = fixtures::cases().next().unwrap().render(8, 1);
        let before = fit::estimate(&observations(&frames), 4);
        frames[4].fill(0);
        let after = fit::estimate(&observations(&frames), 4);
        assert_eq!(before.v, after.v);
        assert_eq!(before.inner, after.inner);
        assert_eq!(before.joint.fields, after.joint.fields);
        assert_eq!(before.single.fields, after.single.fields);
    }

    #[test]
    fn validation_and_full_fit_ignore_prior_control_state() {
        let mut frames = fixtures::cases().next().unwrap().render(8, 1);
        let input = observations(&frames);
        let estimate = fit::estimate(&input, 4);
        let reference = fit::oracle(&input, 4, estimate.v);
        assert_eq!(estimate.joint.fields, reference.fields);
        frames.fill(vec![90; PIXELS]);
        assert!(!fit::estimate(&observations(&frames), 4).split);
    }

    #[test]
    fn do_not_split_exact_translation_on_numerical_noise() {
        for case in fixtures::cases().filter(|c| matches!(c.kind, Kind::Single | Kind::Same)) {
            let frames = case.render(16, 1);
            let estimate = fit::estimate(&observations(&frames), 8);
            assert!(!estimate.split);
            assert!(estimate.chosen().sse(&frames[8]) < f64::EPSILON);
        }
    }

    #[test]
    fn unordered_visible_sets_exclude_cropped_sites() {
        let v = [(-1, 0), (0, 1)];
        let [tp, fp, miss] = links(&v, &[v[1], v[0]], 8);
        assert_eq!([fp, miss], [0, 0]);
        assert!(tp < 2 * 576 * 7);
        assert_eq!(links(&v, &[v[1]], 8), [3840, 0, 3888]);
    }
}
