//! GTE-2. Compare two fixed-motion residuals, without looking at any trial.
use super::{BYTES, COLS, Preview, Recipe, Window, geometry};
use crate::quant::{Quant, scan};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::time::Instant;
use wmedia_dsp::h264::{Block, forward};
use wmedia_h264::{bits::BitWriter, cavlc};

const WIDTH: usize = COLS * 16;
const HEIGHT: usize = 1080;

fn read_y(file: &mut File, pts: usize, y: &mut [u8]) {
    file.seek(SeekFrom::Start((pts * BYTES) as u64)).unwrap();
    file.read_exact(y).unwrap();
}

fn tile(y: &[u8], x4: usize, y4: usize) -> Block {
    let offset = 4 * (y4 * WIDTH + x4);
    std::array::from_fn(|i| i32::from(y[offset + (i / 4) * WIDTH + i % 4]))
}

fn error(a: Block, b: Block) -> i64 {
    a.into_iter()
        .zip(b)
        .map(|(x, y)| i64::from((x - y).pow(2)))
        .sum()
}

#[derive(Default, Clone)]
struct Estimate {
    local: i64,
    links: usize,
    tiles: usize,
    delta_sse: i64,
    delta_bits: i64,
}

struct Anchor<'a> {
    original: &'a [u8],
    recon: &'a [u8],
    quant: Quant,
    buffer: Vec<u8>,
}

impl Anchor<'_> {
    fn local(&self, index: usize) -> i64 {
        let mut sum = 0;
        for i in 0..16 {
            let x = index % COLS * 4 + i % 4;
            let y = index / COLS * 4 + i / 4;
            sum += error(tile(self.original, x, y), tile(self.recon, x, y));
        }
        sum
    }

    fn cost(&mut self, src: Block, pred: Block) -> (i64, i64) {
        let residual = std::array::from_fn(|i| src[i] - pred[i]);
        let levels = self.quant.quantize(forward(residual));
        let correction = self.quant.reconstruct(&levels, None);
        let decoded = std::array::from_fn(|i| (pred[i] + correction[i]).clamp(0, 255));
        let mut writer = BitWriter::with_buffer(std::mem::take(&mut self.buffer));
        cavlc::residual(&mut writer, &scan(&levels), 0).unwrap();
        let bits = writer.bit_len();
        self.buffer = writer.finish_rbsp();
        (error(src, decoded), bits as i64)
    }

    fn project(
        &mut self,
        fields: &[&Preview],
        future: &[u8],
        blocks: &[usize],
        estimates: &mut [Estimate],
    ) {
        for i in 0..fields.last().unwrap().motion.len() {
            let Some((block, [x, y])) = geometry::origin(fields, i) else {
                continue;
            };
            let Ok(slot) = blocks.binary_search(&block) else {
                continue;
            };
            let e = &mut estimates[slot];
            e.links += 1;
            // The endpoint may straddle a block or start outside the image.
            // Only score the assigned block's share, in 4x4 tile coordinates.
            let left = (block % COLS * 4) as i32;
            let top = (block / COLS * 4) as i32;
            for v in top.max(y)..(top + 4).min(y + 4) {
                let sy = i / COLS * 4 + (v - y) as usize;
                if sy >= HEIGHT / 4 {
                    continue;
                }
                for u in left.max(x)..(left + 4).min(x + 4) {
                    let sx = i % COLS * 4 + (u - x) as usize;
                    let src = tile(future, sx, sy);
                    let a = self.cost(src, tile(self.original, u as usize, v as usize));
                    let b = self.cost(src, tile(self.recon, u as usize, v as usize));
                    e.tiles += 1;
                    e.delta_sse += b.0 - a.0;
                    e.delta_bits += b.1 - a.1;
                }
            }
        }
    }
}

pub(super) fn run(frames: &[Recipe], windows: &[Window], file: &mut File, out: &Path) {
    let mut features = File::create(out.join("tpl.csv")).unwrap();
    writeln!(features, "pts,block,local,links,tiles,delta_sse,delta_bits").unwrap();
    let mut timings = File::create(out.join("timings.csv")).unwrap();
    writeln!(timings, "pts,local_ns,project_ns,plane_bytes,scratch_bytes").unwrap();
    let mut control = File::open(out.join("control.yuv")).unwrap();
    let mut display: Vec<_> = frames.iter().collect();
    display.sort_by_key(|r| r.pts);
    let [mut original, mut recon, mut future] = std::array::from_fn(|_| vec![0; WIDTH * HEIGHT]);
    let plane_bytes = original.capacity() + recon.capacity() + future.capacity();
    for window in windows {
        let r = &frames[window.anchor];
        let pts = r.pts;
        let blocks = &window.blocks;
        let end = pts + 1 + window.horizon;
        assert!(end <= r.admitted);
        read_y(file, pts, &mut original);
        read_y(&mut control, pts, &mut recon);
        let start = Instant::now();
        let mut anchor = Anchor {
            original: &original,
            recon: &recon,
            quant: Quant::new(r.qp),
            buffer: Vec::new(),
        };
        let mut estimates = vec![Estimate::default(); blocks.len()];
        for (&block, e) in blocks.iter().zip(&mut estimates) {
            e.local = anchor.local(block);
        }
        let local = start.elapsed().as_nanos();
        let start = Instant::now();
        let fields: Vec<_> = display[pts + 1..end].iter().map(|f| &f.preview).collect();
        let mut project = start.elapsed().as_nanos();
        for t in 0..fields.len() {
            read_y(file, pts + 1 + t, &mut future);
            let start = Instant::now();
            anchor.project(&fields[..=t], &future, blocks, &mut estimates);
            project += start.elapsed().as_nanos();
        }
        let scratch = estimates.capacity() * size_of::<Estimate>()
            + fields.capacity() * size_of::<&Preview>()
            + anchor.buffer.capacity();
        writeln!(timings, "{pts},{local},{project},{plane_bytes},{scratch}").unwrap();
        for (block, e) in blocks.iter().zip(estimates) {
            writeln!(
                features,
                "{pts},{block},{},{},{},{},{}",
                e.local, e.links, e.tiles, e.delta_sse, e.delta_bits
            )
            .unwrap();
        }
    }
}

#[test]
fn projection_clips_negative_motion_and_preserves_signed_differences() {
    let src = vec![100; WIDTH * 16];
    let changed = vec![101; WIDTH * 16];
    let field = Preview {
        benefit: vec![],
        motion: vec![Some([-1, 0]), None],
    };
    for (original, recon, expected) in [
        (&src, &src, 0),
        (&src, &changed, 192),
        (&changed, &src, -192),
    ] {
        let mut a = Anchor {
            original,
            recon,
            quant: Quant::new(40),
            buffer: Vec::new(),
        };
        let mut e = [Estimate::default()];
        a.project(&[&field], &src, &[0], &mut e);
        assert_eq!(
            (e[0].links, e[0].tiles, e[0].delta_sse, e[0].delta_bits),
            (1, 12, expected, 0)
        );
        assert_eq!(a.local(0), if expected == 0 { 0 } else { 256 });
    }
}

#[test]
fn quantized_correction_costs_bits_and_missing_links_stop_projection() {
    let src = vec![100; WIDTH * 16];
    let recon = vec![0; WIDTH * 16];
    let mut a = Anchor {
        original: &src,
        recon: &recon,
        quant: Quant::new(24),
        buffer: Vec::new(),
    };
    let field = Preview {
        benefit: vec![],
        motion: vec![Some([0, 0])],
    };
    let gap = Preview {
        benefit: vec![],
        motion: vec![None],
    };
    let mut e = [Estimate::default()];
    a.project(&[&gap, &field], &src, &[0], &mut e);
    assert_eq!(e[0].links, 0);
    a.project(&[&field], &src, &[0], &mut e);
    assert_eq!(e[0].tiles, 16);
    assert!(e[0].delta_bits > 0 && e[0].delta_sse < a.local(0));
}

#[test]
fn projection_uses_only_visible_tiles_of_last_row() {
    let src = vec![100; WIDTH * HEIGHT];
    let mut a = Anchor {
        original: &src,
        recon: &src,
        quant: Quant::new(24),
        buffer: Vec::new(),
    };
    let last = COLS * (HEIGHT / 16);
    let mut motion = vec![None; last + 1];
    motion[last] = Some([0, -4]);
    let field = Preview {
        benefit: vec![],
        motion,
    };
    let mut e = [Estimate::default()];
    a.project(&[&field], &src, &[last - COLS], &mut e);
    assert_eq!((e[0].links, e[0].tiles), (1, 8));
}

// One 4x4 tile per 8x8 cell. Neither proxy sees an encoded B picture.
// Return costs in Q8 units for the same anchor price as the replay.
pub(super) fn dependent(src: &[u8], past: &[u8], future: &[u8], qp: u8, price: u64) -> [u64; 4] {
    let mut anchor = Anchor {
        original: past,
        recon: future,
        quant: Quant::new(qp),
        buffer: Vec::new(),
    };
    let mut result = [0; 4];
    for residual in [false, true] {
        let start = Instant::now();
        let mut sum = 0;
        for y in (0..HEIGHT / 4).step_by(2) {
            for x in (0..WIDTH / 4).step_by(2) {
                let b = tile(src, x, y);
                let a = tile(past, x, y);
                let p = tile(future, x, y);
                let blend = std::array::from_fn(|i| (a[i] + p[i] + 1) / 2);
                sum += [a, p, blend]
                    .into_iter()
                    .map(|pred| {
                        if residual {
                            let (sse, bits) = anchor.cost(b, pred);
                            sse as u64 * 256 + bits as u64 * price
                        } else {
                            error(b, pred) as u64 * 256
                        }
                    })
                    .min()
                    .unwrap();
            }
        }
        let i = usize::from(residual);
        result[i] = 4 * sum;
        result[i + 2] = start.elapsed().as_nanos() as u64;
    }
    result
}

#[test]
fn dependent_uses_rounded_blend_and_ignores_unsampled_pixels() {
    let past = vec![0; WIDTH * HEIGHT];
    let future = vec![101; WIDTH * HEIGHT];
    let mut src = vec![51; WIDTH * HEIGHT];
    src[4] = 0;
    assert_eq!(dependent(&src, &past, &future, 30, 1)[0], 0);
    src[0] = 50;
    assert_eq!(dependent(&src, &past, &future, 30, 1)[0], 4 * 256);
}

// Relative eigenvalue gap of a 2x2 gradient structure tensor in Q8.
// Uniform tiles have neither edge nor texture evidence.
fn structure(src: Block) -> [u64; 2] {
    let (mut xx, mut yy, mut xy) = (0i64, 0i64, 0i64);
    for y in 0..3 {
        for x in 0..3 {
            let n = 4 * y + x;
            let dx = i64::from(src[n + 1] - src[n]);
            let dy = i64::from(src[n + 4] - src[n]);
            xx += dx * dx;
            yy += dy * dy;
            xy += dx * dy;
        }
    }
    if xx + yy == 0 {
        return [256, 256];
    }
    let disc = (xx - yy).pow(2) + 4 * xy * xy;
    let coherence = ((disc as u64) << 16).isqrt() / (xx + yy) as u64;
    [256 + coherence, 512 - coherence]
}

pub(super) fn weighted(src: &[u8], past: &[u8], future: &[u8]) -> [u64; 2] {
    let mut sums = [0u64; 2];
    let mut weights = [0u64; 2];
    for y in (0..HEIGHT / 4).step_by(2) {
        for x in (0..WIDTH / 4).step_by(2) {
            let b = tile(src, x, y);
            let a = tile(past, x, y);
            let p = tile(future, x, y);
            let blend = std::array::from_fn(|i| (a[i] + p[i] + 1) / 2);
            let best = [a, p, blend]
                .map(|pred| error(b, pred))
                .into_iter()
                .min()
                .unwrap();
            for (i, w) in structure(b).into_iter().enumerate() {
                sums[i] += w * best as u64;
                weights[i] += w;
            }
        }
    }
    std::array::from_fn(|i| {
        let scale = (WIDTH / 8 * (HEIGHT / 8) * 4 * 256) as u128;
        let den = u128::from(weights[i]);
        ((u128::from(sums[i]) * scale + den / 2) / den) as u64
    })
}

#[test]
fn edge_texture_and_flat_tile_weights() {
    assert_eq!(structure([20; 16]), [256, 256]);
    for v in [
        std::array::from_fn(|i| (i % 4) as i32 * 85),
        std::array::from_fn(|i| (i / 4) as i32 * 85),
    ] {
        assert_eq!(structure(v), [512, 256]);
    }
    let mut texture = [0; 16];
    texture[3] = 255;
    texture[12] = 255;
    assert_eq!(structure(texture), [256, 512]);
    let a = vec![0; WIDTH * HEIGHT];
    let b = vec![1; WIDTH * HEIGHT];
    assert_eq!(
        weighted(&b, &a, &a),
        [WIDTH as u64 * HEIGHT as u64 * 256; 2]
    );
}
