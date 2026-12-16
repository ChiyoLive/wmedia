//! Independent single-level trials on surviving P-picture luma blocks.
use super::{cabac::State, rdo::price_q8};
use crate::quant::{Quant, SCAN};
use wmedia_dsp::h264::Block;

pub(super) fn refine(
    quant: &Quant,
    qp: u8,
    state: &State,
    base: Option<&Block>,
    (src, pred): (&Block, &Block),
    levels: Block,
    recon: Block,
) -> (Block, Block) {
    let mut nonzero = (0..16).rev().filter(|&i| levels[SCAN[i]] != 0);
    let Some(last) = nonzero.next() else {
        return (levels, recon);
    };
    let previous = nonzero.clone().next();
    if previous.is_none() && levels[SCAN[last]].abs() == 1 {
        return (levels, recon);
    }

    let distortion = |r: &Block| {
        let mut sse = 0;
        for i in 0..16 {
            sse += (src[i] - (pred[i] + r[i]).clamp(0, 255)).pow(2);
        }
        i64::from(sse) << 16
    };
    let lambda = price_q8(qp) as i64;
    let mut best = distortion(&recon);
    let mut winner = (levels, recon);
    for pos in std::iter::once(last).chain(nonzero).take(4) {
        let k = SCAN[pos];
        let change = -levels[k].signum();
        let trial = match base {
            Some(b) => quant.step(b, k, change),
            None => {
                let mut candidate = levels;
                candidate[k] += change;
                quant.reconstruct(&candidate, None)
            }
        };
        let saving = state.saving4(pos, levels[k].unsigned_abs(), last, previous.unwrap_or(0));
        let cost = distortion(&trial) - lambda * saving;
        if cost < best {
            best = cost;
            winner = (levels, trial);
            winner.0[k] += change;
        }
    }
    winner
}

#[test]
#[ignore = "release timing diagnostic for the coefficient search"]
fn time_inter4_search() {
    use std::{hint::black_box, time::Instant};
    let mut seed = 37_u32;
    for qp in [22, 27, 32, 37] {
        let quant = Quant::new(qp);
        let state = State::new(qp, true);
        let blocks: Vec<_> = (0..512)
            .map(|_| {
                let mut pixels = || {
                    std::array::from_fn(|_| {
                        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                        (seed >> 24) as i32
                    })
                };
                let (src, pred): (Block, Block) = (pixels(), pixels());
                let residual = std::array::from_fn(|i| src[i] - pred[i]);
                let levels = quant.quantize(wmedia_dsp::h264::forward(residual));
                let base = quant.unrounded(&levels);
                let recon = quant.reconstruct(&levels, None);
                (src, pred, levels, base, recon)
            })
            .collect();
        let run = |incremental: bool| {
            let start = Instant::now();
            for _ in 0..64 {
                for (src, pred, levels, base, recon) in black_box(&blocks) {
                    black_box(refine(
                        &quant,
                        qp,
                        &state,
                        incremental.then_some(base),
                        (src, pred),
                        *levels,
                        *recon,
                    ));
                }
            }
            start.elapsed().as_nanos() as f64 / (64 * blocks.len()) as f64
        };
        for pair in 0..11 {
            let mut ns = [0.; 2];
            for i in [pair % 2, 1 - pair % 2] {
                ns[i] = run(i == 1);
            }
            if pair != 0 {
                println!("{qp},{pair},{:.3},{:.3}", ns[0], ns[1]);
            }
        }
    }
}
