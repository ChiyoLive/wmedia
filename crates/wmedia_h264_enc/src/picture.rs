mod angular;
mod aq;
pub(crate) use aq::Activity;
mod bipred;
pub(crate) use bipred::Scratch;
mod cabac;
mod color;
mod decision;
mod extension;
mod filter;
mod gradients;
mod inter4;
mod intra16;
mod list;
mod motion;
mod pyramid;
use rdo::Basis;
mod rdo;
mod skip;
mod snapshot;
#[cfg(feature = "residual_stats")]
mod stats;
#[cfg(feature = "residual_stats")]
pub use stats::PictureStats;
mod sub;
mod transform8;
mod trellis;
mod weight;
use crate::Entropy;
use crate::quant::{Quant, scan};
use crate::tuning::Inter4Rdo;
use motion::{Mv, Prediction, Shape};
pub(crate) use weight::PredictionWeight;
use wmedia_core::{FrameRef, Plane, Video, Yuv420p};
use wmedia_dsp::h264::{Block, Chroma8, DspFns, Luma16, forward};
// Returned for every macroblock, so it has to stay small.
use wmedia_h264::{Error, bits::BitWriter, cavlc};

// H.264 visits the four 8×8 groups in raster order, then four blocks in each.
const LUMA: [(usize, usize); 16] = [
    (0, 0),
    (4, 0),
    (0, 4),
    (4, 4),
    (8, 0),
    (12, 0),
    (8, 4),
    (12, 4),
    (0, 8),
    (4, 8),
    (0, 12),
    (4, 12),
    (8, 8),
    (12, 8),
    (8, 12),
    (12, 12),
];
const CHROMA: [(usize, usize); 4] = [(0, 0), (4, 0), (0, 4), (4, 4)];

pub(super) enum Trial {
    Complete { all_skip: bool },
    OverBudget { early: bool },
}

#[derive(Default, Clone, Copy)]
struct Meta {
    #[cfg(feature = "residual_stats")]
    cavlc_bits: [u32; 2],
    qp: u8,
    pcm: bool,
    intra16: bool,
    // A backward-only B block also lacks a forward vector. Keep the
    // distinction for deblocking and diagnostics.
    b_intra: bool,
    luma_dc: bool,
    skip: bool,
    direct: bool,
    reference: u8,
    pattern: u8,
    mvd: [Mv; 4],
    fine: u16,
    dc: [bool; 2],
    directional: bool,
    large: bool,
}

// One per slice. Reuse only inside the macroblock that filled it.
struct LumaTrial {
    src: Luma16,
    pred: Luma16,
    mv: Option<Mv>,
    // P_Skip is checked before motion search. A rejected fractional
    // prediction still belongs to the same reference for this macroblock.
    skip_pred: Luma16,
    skip_mv: Option<Mv>,
    // Partition decisions can survive multiple RDO trials. Keep their
    // pixels separate from pred, which the 8x8 inverse transform mutates.
    candidates: [Luma16; decision::MAX_CANDIDATES],
    selected: Option<[usize; 4]>,
    // The best whole-block vector and its pixel slot before splitting.
    unsplit: Option<decision::Unsplit>,
    // P_8x8 can mix the zero vector and any of the four coarse winners.
    zero_slot: usize,
    sub_slots: [usize; 16],
    chroma: [Chroma; 2],
    chroma_prediction: Option<(ChromaPrediction, ChromaMode)>,
}

impl Default for LumaTrial {
    fn default() -> Self {
        Self {
            src: Default::default(),
            pred: Default::default(),
            mv: None,
            skip_pred: Default::default(),
            skip_mv: None,
            candidates: [[[0; 16]; 16]; decision::MAX_CANDIDATES],
            selected: None,
            unsplit: None,
            zero_slot: 0,
            sub_slots: [0; 16],
            chroma: Default::default(),
            chroma_prediction: None,
        }
    }
}

impl LumaTrial {
    fn load(&mut self, luma: &Component, plane: Plane<'_>, x: usize, y: usize) {
        if x + 16 <= luma.width && y + 16 <= luma.height {
            for (j, line) in self.src.iter_mut().enumerate() {
                let offset = (y + j) * plane.stride + x;
                line.copy_from_slice(&plane.data[offset..offset + 16]);
            }
            return;
        }
        let w = (luma.width - x).min(16);
        for (j, line) in self.src.iter_mut().enumerate() {
            let offset = (y + j).min(luma.height - 1) * plane.stride + x;
            let row = &plane.data[offset..][..w];
            line[..w].copy_from_slice(row);
            line[w..].fill(row[w - 1]);
        }
    }

    fn complete(
        &mut self,
        luma: &Component,
        plane: Plane<'_>,
        x: usize,
        y: usize,
        p: Prediction<'_>,
    ) {
        if let Some(selected) = self.selected {
            if p.index.slot() == 0 {
                if p.shape == Shape::Whole
                    && let Some(whole) = self.unsplit
                {
                    debug_assert_eq!(p.mv, [whole.mv; 4]);
                    self.pred = self.candidates[whole.slot];
                    return;
                }
                if selected == [selected[0]; 4] {
                    self.pred = self.candidates[selected[0]];
                } else {
                    for (i, index) in selected.into_iter().enumerate() {
                        let (x, y) = (i % 2 * 8, i / 2 * 8);
                        for j in y..y + 8 {
                            self.pred[j][x..x + 8]
                                .copy_from_slice(&self.candidates[index][j][x..x + 8]);
                        }
                    }
                }
                return;
            }
        } else {
            self.load(luma, plane, x, y);
        }
        let r = &p.reference.y;
        // Without partition analysis, and for the older anchor, only
        // whole-block motion is available. Subpartitions predict separately.
        debug_assert_eq!(p.shape, Shape::Whole);
        let v = p.mv[0];
        let pos = [x as i32 * 4 + v.0, (y + r.origin) as i32 * 4 + v.1];
        p.reference
            .project_luma(pos, &mut self.pred)
            .expect("bounded motion candidate");
    }
}

#[inline]
fn tile_block(tile: &Luma16, x: usize, y: usize) -> Block {
    let mut out = [0; 16];
    for (k, row) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        *row = tile[y + k][x..].first_chunk::<4>().unwrap().map(i32::from);
    }
    out
}

struct Plan<'a> {
    trial: &'a mut LumaTrial,
    basis: Basis,
    refine: bool,
    inter4_rdo: Inter4Rdo,
    qp: u8,
    p_slice: bool,
    inter: Option<Prediction<'a>>,
    b_prediction: Option<bipred::Blend<'a>>,
    sub: Option<&'a sub::Fine>,
    neighbours: [Option<Meta>; 2],
    price: Option<u32>,
    delta: i8,
    previous_delta: bool,
}

pub(super) struct Picture {
    pub(super) independent: bool,
    pub(super) high: bool,
    pub(super) mode_decision: bool,
    meta: Vec<Meta>,
    subs: Vec<sub::Fine>,
    offsets: Vec<i8>,
    motion: Vec<Option<[Mv; 4]>>,
    anchor_spans: [u8; 4],
    // Coarse P suggestions are never exposed as decoded motion.
    guides: Vec<Mv>,
    #[cfg(feature = "residual_stats")]
    pub(super) residual_q8: [u64; 4],
    #[cfg(feature = "residual_stats")]
    search_stats: stats::SearchStats,
    pub(crate) inter8_rate: u8,
    pub(crate) inter4_trellis: bool,
    pub(crate) local_trellis: bool,
    pub(crate) chroma_discount: bool,
    pub(crate) game_detail: bool,
    pub(crate) recording_rdo: bool,
    // Some enables long horizontal vectors even if the IDR has no hint.
    pub(crate) pan: Option<[i32; 2]>,
    pub(super) scroll_reach: u16,
    pub(crate) weights: [PredictionWeight; 3],
    pub(crate) intra_trellis: bool,
    pub(crate) structural_rdo: u8,
    pub(crate) search_policy: crate::tuning::MotionTuning,
    quiet: bool,
    hints: Vec<Mv>,
    local_hints: Vec<Option<Mv>>,

    y: Component,
    uv: [Component; 2],
    luma: Quant,
    chroma: Quant,
}

// Local writes (reconstruction and deblocking) see precisely the slice.
// Motion compensation can also address reconstructed rows from adjacent slices.
#[derive(Debug, PartialEq)]
struct Pixels {
    data: Vec<u8>,
    start: usize,
    len: usize,
}
impl std::ops::Deref for Pixels {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        &self.data[self.start..self.start + self.len]
    }
}
impl std::ops::DerefMut for Pixels {
    fn deref_mut(&mut self) -> &mut [u8] {
        &mut self.data[self.start..self.start + self.len]
    }
}

// All available neighbours are skipped. Their CABAC context contribution
// is the same as that of unavailable neighbours, including at row edges.
pub(super) fn write_skips(w: &mut BitWriter, qp: u8, count: u32, b: bool) {
    let mut state = cabac::State::new(qp, true);
    let mut writer = state.writer(w);
    for i in 1..=count {
        if b {
            writer.b_skip([None, None], true);
        } else {
            writer.skip([None, None], true);
        }
        writer.terminate(i == count);
    }
}

impl Picture {
    // Motion fails in groups. Count the coded intra neighbours and the
    // block at the same position in the reference.
    fn intra_around(&self, reference: Option<&Picture>, idx: usize, cols: usize) -> usize {
        let x = idx % cols;
        let mut near = [None; 3];
        if x > 0 {
            near[0] = Some(idx - 1);
        }
        if idx >= cols {
            near[1] = Some(idx - cols);
            near[2] = (x + 1 < cols).then(|| idx - cols + 1);
        }
        near.into_iter()
            .flatten()
            .map(|i| &self.motion[i])
            .chain(reference.map(|r| &r.motion[idx]))
            .filter(|m| m.is_none())
            .count()
    }

    // Before reconstruction the work picture contains no live samples.
    // Only anchors need extended margins. Reuse capacity across rotations.
    pub(super) fn prepare_anchor(
        &mut self,
        neighbours: [usize; 2],
        search: crate::tuning::MotionTuning,
    ) {
        self.scroll_reach = 0;
        let radius = search.scroll.map_or(search.reach(), |s| {
            usize::from(s.distance).max(search.reach())
        });
        // Both chroma planes must cover the same footprint for odd shifts.
        let extra = neighbours.map(|n| n.min(radius.next_multiple_of(2) + 4));
        self.y.set_margins(extra);
        for c in &mut self.uv {
            c.set_margins(extra.map(|n| n / 2));
        }
    }

    pub(super) fn link_rows(above: &mut Self, below: &mut Self) {
        Component::link_rows(&mut above.y, &mut below.y);
        for (a, b) in above.uv.iter_mut().zip(&mut below.uv) {
            Component::link_rows(a, b);
        }
    }

    pub(super) fn scroll_margins(
        &mut self,
        spare: &mut Self,
        neighbours: [usize; 2],
        available: [usize; 2],
        delta: i32,
    ) -> [usize; 2] {
        let reach = delta.unsigned_abs() as u16;
        let mut rows =
            neighbours.map(|n| n.min(self.search_policy.reach().next_multiple_of(2) + 4));
        let side = usize::from(delta > 0);
        let need = usize::from(reach).next_multiple_of(2) + 4;
        rows[side] = rows[side].max(need.min(available[side]));
        self.scroll_reach = reach;
        // The usual anchor links often already cover the entire shift.
        // In particular a single band never needs to borrow rows.
        if self.y.origin == rows[0] && self.y.rows == rows[0] + self.y.coded_height + rows[1] {
            return [0; 2];
        }
        self.y.extend_rows(&mut spare.y, rows);
        for (c, s) in self.uv.iter_mut().zip(&mut spare.uv) {
            c.extend_rows(s, rows.map(|n| n / 2));
        }
        rows
    }

    pub(super) fn borrow_rows(&mut self, other: &Self, above: bool, offset: usize) -> usize {
        for (c, r) in self.uv.iter_mut().zip(&other.uv) {
            c.borrow_rows(r, above, offset / 2);
        }
        self.y.borrow_rows(&other.y, above, offset)
    }
}

struct Component {
    dsp: &'static DspFns,
    coded_height: usize,
    origin: usize,
    rows: usize,
    width: usize,
    height: usize,
    stride: usize,
    pixels: Pixels,
    counts: Vec<u8>,
    modes: Vec<u8>,
    angular: bool,
    intra_satd: bool,
}

impl Component {
    fn new(
        w: usize,
        h: usize,
        mb: usize,
        dsp: &'static DspFns,
        [origin, bottom]: [usize; 2],
    ) -> Self {
        let stride = w.next_multiple_of(mb);
        let coded_height = h.next_multiple_of(mb);
        let len = stride * coded_height;
        let rows = origin + coded_height + bottom;
        Self {
            dsp,
            coded_height,
            origin,
            rows,
            width: w,
            height: h,
            stride,
            pixels: Pixels {
                data: vec![0; rows * stride],
                start: origin * stride,
                len,
            },
            counts: vec![0; len / 16],
            angular: false,
            intra_satd: false,
            modes: if mb == 16 {
                vec![2; len / 16]
            } else {
                Vec::new()
            },
        }
    }

    fn set_margins(&mut self, [top, bottom]: [usize; 2]) {
        self.origin = top;
        self.rows = top + self.coded_height + bottom;
        self.pixels.start = top * self.stride;
        self.pixels.data.resize(self.rows * self.stride, 0);
    }

    // Preserve the filtered samples when the reference needs a longer
    // margin. Only the side facing the translation has to grow.
    fn extend_rows(&mut self, spare: &mut Self, [top, bottom]: [usize; 2]) {
        let len = (top + self.coded_height + bottom) * self.stride;
        let pixels = &mut self.pixels;
        // Only one of the two rotating pictures needs the large allocation.
        // The spare has no live samples before this immediate P picture.
        if spare.pixels.data.capacity() > pixels.data.capacity() {
            let buf = &mut spare.pixels.data;
            buf.clear();
            buf.reserve_exact(len);
            buf.resize(top * self.stride, 0);
            buf.extend_from_slice(pixels);
            std::mem::swap(buf, &mut pixels.data);
            // The shorter buffer also takes its old row layout. Keep
            // the spare valid if a trial is abandoned before prepare.
            spare.set_margins([self.origin, self.rows - self.origin - self.coded_height]);
        } else {
            if len > pixels.data.len() {
                pixels.data.reserve_exact(len - pixels.data.len());
                pixels.data.resize(len, 0);
            }
            if top != self.origin {
                pixels
                    .data
                    .copy_within(pixels.start..pixels.start + pixels.len, top * self.stride);
            }
        }
        self.set_margins([top, bottom]);
    }

    fn borrow_rows(&mut self, other: &Self, above: bool, offset: usize) -> usize {
        debug_assert_eq!(self.stride, other.stride);
        let capacity = if above {
            self.origin
        } else {
            self.rows - self.origin - self.coded_height
        };
        let count = (capacity - offset).min(other.coded_height);
        let (start, dst) = if above {
            (other.coded_height - count, self.origin - offset - count)
        } else {
            (0, self.origin + self.coded_height + offset)
        };
        let stride = self.stride;
        self.pixels.data[dst * stride..(dst + count) * stride]
            .copy_from_slice(&other.pixels[start * stride..(start + count) * stride]);
        count
    }

    // Both reconstructed bands have finished filtering. The frame
    // pipeline can share them speculatively before ordered VBV acceptance.
    fn link_rows(a: &mut Self, b: &mut Self) {
        let top = b.origin;
        let bottom = a.rows - a.coded_height - a.origin;
        let stride = a.stride;
        debug_assert_eq!(stride, b.stride);
        b.pixels.data[..top * stride].copy_from_slice(&a.pixels[(a.coded_height - top) * stride..]);
        a.pixels.data[(a.rows - bottom) * stride..].copy_from_slice(&b.pixels[..bottom * stride]);
    }

    fn view(&self) -> Plane<'_> {
        Plane {
            data: &self.pixels[..self.stride * self.height],
            stride: self.stride,
        }
    }

    #[inline]
    fn load(&self, plane: Plane<'_>, x: usize, y: usize) -> Block {
        if x + 4 <= self.width && y + 4 <= self.height {
            let mut out = [0; 16];
            for (j, row) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let start = (y + j) * plane.stride + x;
                *row = plane.data[start..]
                    .first_chunk::<4>()
                    .unwrap()
                    .map(i32::from);
            }
            return out;
        }
        // Edge extension for cropped macroblocks, including sub-4×4 pictures.
        std::array::from_fn(|i| {
            let row = (y + i / 4).min(self.height - 1);
            let col = (x + i % 4).min(self.width - 1);
            i32::from(plane.data[row * plane.stride + col])
        })
    }

    #[inline]
    fn store(&mut self, x: usize, y: usize, pred: Block, residual: Block) {
        let bytes: [u8; 16] = std::array::from_fn(|i| (pred[i] + residual[i]).clamp(0, 255) as u8);
        for (j, row) in bytes.as_chunks::<4>().0.iter().enumerate() {
            let start = (y + j) * self.stride + x;
            self.pixels[start..start + 4].copy_from_slice(row);
        }
    }

    fn clear_counts(&mut self, x: usize, y: usize, side: usize) {
        for row in 0..side / 4 {
            let start = (y / 4 + row) * (self.stride / 4) + x / 4;
            self.counts[start..start + side / 4].fill(0);
        }
    }

    fn copy_exact(&mut self, plane: Plane<'_>, x: usize, y: usize, side: usize) {
        for row in y..y + side {
            let dst = row * self.stride + x;
            let src = row * plane.stride + x;
            self.pixels[dst..dst + side].copy_from_slice(&plane.data[src..src + side]);
        }
        self.clear_counts(x, y, side);
    }

    fn pcm(
        &mut self,
        w: &mut BitWriter,
        plane: Plane<'_>,
        x: usize,
        y: usize,
        side: usize,
    ) -> Result<(), Error> {
        for dy in 0..side {
            for dx in 0..side {
                let sample = plane.data
                    [(y + dy).min(self.height - 1) * plane.stride + (x + dx).min(self.width - 1)];
                self.pixels[(y + dy) * self.stride + x + dx] = sample;
                w.bits(u32::from(sample), 8)?;
            }
        }
        // Neighbours treat I_PCM as 16 nonzero coefficients and predict DC.
        for dy in (0..side).step_by(4) {
            for dx in (0..side).step_by(4) {
                let idx = (y + dy) / 4 * (self.stride / 4) + (x + dx) / 4;
                self.counts[idx] = 16;
                if !self.modes.is_empty() {
                    self.modes[idx] = 2;
                }
            }
        }
        Ok(())
    }

    // The value inter macroblocks contribute to Intra4x4 mode prediction.
    fn clear_modes(&mut self, [x, y]: [usize; 2]) {
        let pitch = self.stride / 4;
        for r in 0..4 {
            let i = (y / 4 + r) * pitch + x / 4;
            self.modes[i..i + 4].fill(2);
        }
    }

    // Re-evaluate the fast direction and the three basic modes after
    // quantization. All candidates see the same reconstructed edges.
    fn refine_intra4(
        &mut self,
        [x, y]: [usize; 2],
        src: &Block,
        pred: Block,
        q: &Quant,
        local: trellis::Price<'_>,
    ) -> (Block, Option<u8>, Block, Block) {
        let pitch = self.stride / 4;
        let idx = y / 4 * pitch + x / 4;
        let predicted = if x == 0 || y == 0 {
            2
        } else {
            self.modes[idx - 1].min(self.modes[idx - pitch])
        };
        let chosen = self.modes[idx];
        let evaluate = |m: u8, p: Block| {
            let coeff = forward(std::array::from_fn(|k| src[k] - p[k]));
            let levels = local.luma4(q, coeff);
            let recon = if levels == [0; 16] {
                [0; 16]
            } else {
                q.reconstruct(&levels, None)
            };
            let cost = local.intra_cost(&levels, src, &p, &recon, m != predicted);
            (cost, m, p, levels, recon)
        };
        let mut winner = evaluate(chosen, pred);
        if winner.0 != 0 {
            let top: [i32; 4] = if y > 0 {
                std::array::from_fn(|k| i32::from(self.pixels[(y - 1) * self.stride + x + k]))
            } else {
                [128; 4]
            };
            let left: [i32; 4] = if x > 0 {
                std::array::from_fn(|k| i32::from(self.pixels[(y + k) * self.stride + x - 1]))
            } else {
                [128; 4]
            };
            let error = |p: &Block| wmedia_dsp::h264::satd(std::array::from_fn(|k| src[k] - p[k]));
            let limit = error(&pred);
            for m in 0..3 {
                if m == chosen || (m == 0 && y == 0) || (m == 1 && x == 0) {
                    continue;
                }
                let pixels = match m {
                    0 => std::array::from_fn(|k| top[k % 4]),
                    1 => std::array::from_fn(|k| left[k / 4]),
                    _ => {
                        [average(
                            (x != 0).then(|| left.iter().sum()),
                            (y != 0).then(|| top.iter().sum()),
                        ); 16]
                    }
                };
                if pixels == pred && m != predicted {
                    continue;
                }
                // A direction with both a worse residual estimate and extra
                // mode bits is not worth a level search.
                if m != predicted && error(&pixels) > limit {
                    continue;
                }
                if !local.can_improve(src, &pixels, m != predicted, winner.0) {
                    continue;
                }
                let candidate = evaluate(m, pixels);
                if candidate.0 < winner.0 {
                    winner = candidate;
                }
            }
        }
        let (_, m, p, levels, recon) = winner;
        self.modes[idx] = m;
        let mode = (m != predicted).then(|| m - u8::from(m > predicted));
        (p, mode, levels, recon)
    }

    fn luma_prediction(
        &mut self,
        x: usize,
        y: usize,
        src: &Block,
        penalty: i32,
    ) -> (Block, Option<u8>) {
        let idx = (y / 4) * (self.stride / 4) + x / 4;
        let predicted = if x == 0 || y == 0 {
            2
        } else {
            self.modes[idx - 1].min(self.modes[idx - self.stride / 4])
        };
        let finish = |mode| (mode != predicted).then(|| mode - u8::from(mode > predicted));
        if let Some((mode, best)) = self.fast_intra4(x, y, src, predicted, penalty as u32) {
            self.modes[idx] = mode;
            return (best, finish(mode));
        }
        let top: [i32; 4] = if y == 0 {
            [128; 4]
        } else {
            std::array::from_fn(|i| self.pixels[(y - 1) * self.stride + x + i].into())
        };
        let left: [i32; 4] = if x == 0 {
            [128; 4]
        } else {
            std::array::from_fn(|i| self.pixels[(y + i) * self.stride + x - 1].into())
        };
        let dc = average(
            (x != 0).then(|| left.iter().sum()),
            (y != 0).then(|| top.iter().sum()),
        );
        let mut best = [dc; 16];
        let mut mode = 2;
        let cost = |p: &Block| {
            if self.intra_satd {
                wmedia_dsp::h264::satd(std::array::from_fn(|i| src[i] - p[i])) as i32
            } else {
                src.iter().zip(p).map(|(a, b)| (a - b).abs()).sum::<i32>()
            }
        };
        let mut score = cost(&best) + i32::from(predicted != 2) * penalty;
        if y != 0 {
            let vertical = std::array::from_fn(|i| top[i % 4]);
            let candidate = cost(&vertical) + i32::from(predicted != 0) * penalty;
            if candidate < score {
                mode = 0;
                best = vertical;
                score = candidate;
            }
        }
        if x != 0 {
            let horizontal = std::array::from_fn(|i| left[i / 4]);
            let candidate = cost(&horizontal) + i32::from(predicted != 1) * penalty;
            if candidate < score {
                mode = 1;
                best = horizontal;
                score = candidate;
            }
        }
        if self.angular
            && score > penalty * 2
            && let Some((m, block)) = self.angular::<4>(
                [x, y],
                std::array::from_fn(|j| std::array::from_fn(|i| src[j * 4 + i] as u8)),
                predicted,
                penalty as u32,
                score as u32,
            )
        {
            mode = m;
            best = std::array::from_fn(|i| i32::from(block[i / 4][i % 4]));
        }
        self.modes[idx] = mode;
        (best, finish(mode))
    }

    // The four 4×4 DC predictors use the same two outer edges. Build
    // them before reconstructing any samples inside this 8×8 block.
    fn chroma_edges(&self, x: usize, y: usize) -> ChromaEdges {
        let top = if y > 0 {
            *self.pixels[(y - 1) * self.stride + x..]
                .first_chunk::<8>()
                .unwrap()
        } else {
            [0; 8]
        };
        let left = if x > 0 {
            std::array::from_fn(|j| self.pixels[(y + j) * self.stride + x - 1])
        } else {
            [0; 8]
        };
        let sum_four = |v: &[u8]| v.iter().map(|&v| i32::from(v)).sum::<i32>();
        let upper = [0, 4].map(|j| (y > 0).then(|| sum_four(&top[j..j + 4])));
        let side = [0, 4].map(|j| (x > 0).then(|| sum_four(&left[j..j + 4])));
        // Top-right prefers the upper edge alone. Bottom-left prefers
        // the left edge alone. Use the other side when only one exists.
        let dc = [
            average(side[0], upper[0]),
            average(None, upper[1].or(side[0])),
            average(side[1].or(upper[0]), None),
            average(side[1], upper[1]),
        ]
        .map(|v| v as u8);
        ChromaEdges { top, left, dc }
    }

    fn chroma_source(&self, plane: Plane<'_>, x: usize, y: usize) -> Chroma8 {
        if x + 8 <= self.width && y + 8 <= self.height {
            return std::array::from_fn(|j| {
                *plane.data[(y + j) * plane.stride + x..]
                    .first_chunk()
                    .unwrap()
            });
        }
        std::array::from_fn(|j| {
            let row = (y + j).min(self.height - 1) * plane.stride;
            std::array::from_fn(|i| plane.data[row + (x + i).min(self.width - 1)])
        })
    }

    fn predict_b_chroma(
        past: &Self,
        future: &Self,
        x: usize,
        y: usize,
        motion: bipred::Motion,
        mix: bipred::Mix,
    ) -> Chroma8 {
        // A whole B prediction shares the footprint within each list.
        // Interpolate once per plane and average after interpolation.
        match motion {
            [Some(a), Some(b)] => {
                let left = past.predict_chroma_mb(x, y, a);
                let right = future.predict_chroma_mb(x, y, b);
                std::array::from_fn(|j| {
                    std::array::from_fn(|i| mix.sample(left[j][i], right[j][i]))
                })
            }
            [Some(a), None] => past.predict_chroma_mb(x, y, a),
            [None, Some(b)] => future.predict_chroma_mb(x, y, b),
            [None, None] => unreachable!("B prediction requires an active list"),
        }
    }

    fn chroma_blocks(
        &mut self,
        plane: Plane<'_>,
        [x, y]: [usize; 2],
        q: &Quant,
        reference: Option<ChromaRef<'_>>,
        mode: ChromaMode,
        prices: Option<(u64, trellis::Price<'_>)>,
    ) -> Chroma {
        // Chroma DC reads only the outer edges of this 8×8 macroblock.
        let pred = match reference {
            Some(r) => r.predict(x, y),
            None => self.chroma_edges(x, y).predict(mode),
        };
        let src = self.chroma_source(plane, x, y);
        let mut blocks = [[0; 16]; 4];
        let (raw, mut mask) = if prices.is_some() {
            self.dsp
                .chroma_candidates(&src, &pred, q.batch(), &mut blocks)
        } else {
            self.dsp.chroma_levels(&src, &pred, q.batch(), &mut blocks)
        };
        let (mut dc, mut scaled) = q.chroma_dc(raw);
        // Use the batched quantizer to screen out empty AC blocks. The
        // trellis selects levels only where there was residual to code.
        if let Some((_, ac)) = prices
            && mask != 0
        {
            for (i, block) in blocks.iter_mut().enumerate() {
                if mask & (1 << i) == 0 {
                    continue;
                }
                *block = ac.chroma4(q, *block);
                if *block == [0; 16] {
                    mask &= !(1 << i);
                }
            }
        }
        let price = prices.map(|p| p.0);
        if let Some(price) = price
            && dc != [0; 4]
            && discard_chroma_dc(raw, scaled, dc, price)
        {
            dc = [0; 4];
            scaled = [0; 4];
        }
        if mask == 0 && dc == [0; 4] {
            for (j, row) in pred.iter().enumerate() {
                let start = (y + j) * self.stride + x;
                self.pixels[start..start + 8].copy_from_slice(row);
            }
        } else {
            for (i, (dx, dy)) in CHROMA.into_iter().enumerate() {
                let prediction = std::array::from_fn(|j| i32::from(pred[dy + j / 4][dx + j % 4]));
                let residual = if mask & (1 << i) == 0 {
                    [(scaled[i] + 32) >> 6; 16]
                } else {
                    let recon = q.reconstruct(&blocks[i], Some(scaled[i]));
                    blocks[i] = scan(&blocks[i]);
                    let flat = (scaled[i] + 32) >> 6;
                    if let Some(price) = price
                        && discard_chroma_ac(
                            &src,
                            [dx, dy],
                            &prediction,
                            &recon,
                            flat,
                            &blocks[i],
                            price,
                        )
                    {
                        mask &= !(1 << i);
                        blocks[i] = [0; 16];
                        [flat; 16]
                    } else {
                        recon
                    }
                };
                self.store(x + dx, y + dy, prediction, residual);
            }
        }
        Chroma {
            dc,
            ac: blocks,
            has_ac: mask != 0,
        }
    }

    fn write_block(
        &mut self,
        w: &mut BitWriter,
        x: usize,
        y: usize,
        coeffs: &[i32],
        cabac: Option<&mut cabac::State>,
        intra: bool,
    ) -> Result<(), Error> {
        let stride = self.stride / 4;
        let i = y / 4 * stride + x / 4;
        self.counts[i] = if let Some(state) = cabac {
            let left = if x > 0 {
                self.counts[i - 1] != 0
            } else {
                intra
            };
            let top = if y > 0 {
                self.counts[i - stride] != 0
            } else {
                intra
            };
            state.writer(w).residual(coeffs, left, top)
        } else {
            let nc = match (x > 0, y > 0) {
                (true, true) => (self.counts[i - 1] + self.counts[i - stride]).div_ceil(2),
                (true, false) => self.counts[i - 1],
                (false, true) => self.counts[i - stride],
                _ => 0,
            };
            cavlc::residual(w, coeffs, nc)?
        };
        Ok(())
    }
}

fn average(left: Option<i32>, top: Option<i32>) -> i32 {
    match (left, top) {
        (Some(a), Some(b)) => (a + b + 4) >> 3,
        (Some(v), _) | (_, Some(v)) => (v + 2) >> 2,
        _ => 128,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ChromaMode {
    Dc,
    Horizontal,
    Vertical,
}

struct ChromaEdges {
    top: [u8; 8],
    left: [u8; 8],
    dc: [u8; 4],
}
impl ChromaEdges {
    fn predict(&self, mode: ChromaMode) -> Chroma8 {
        match mode {
            ChromaMode::Horizontal => self.left.map(|v| [v; 8]),
            ChromaMode::Vertical => [self.top; 8],
            ChromaMode::Dc => {
                std::array::from_fn(|y| std::array::from_fn(|x| self.dc[2 * (y / 4) + x / 4]))
            }
        }
    }
    fn costs(&self, src: &Chroma8) -> [u32; 3] {
        let dc = self.predict(ChromaMode::Dc);
        // Even the full SAD of 64 samples fits in u16. Independent
        // columns let the compiler accumulate all three modes in parallel.
        let mut costs = [[0u16; 8]; 3];
        for (j, row) in src.iter().enumerate() {
            for (i, &v) in row.iter().enumerate() {
                costs[0][i] += u16::from(v.abs_diff(dc[j][i]));
                costs[1][i] += u16::from(v.abs_diff(self.left[j]));
                costs[2][i] += u16::from(v.abs_diff(self.top[i]));
            }
        }
        costs.map(|lanes| u32::from(lanes.into_iter().sum::<u16>()))
    }
}

// Estimate the rate of a signed nonzero, including significance. Compare
// gain in unclipped SSE with the Q8 chroma price scaled in sixteenths.
fn chroma_bits(level: i32) -> i32 {
    3 + 2 * level.unsigned_abs().ilog2() as i32
}

fn discard_chroma_dc(raw: [i32; 4], scaled: [i32; 4], dc: [i32; 4], price: u64) -> bool {
    let mut gain = 0;
    let mut bits = 3;
    for i in 0..4 {
        // The DC input is the sum of the sixteen prediction errors.
        let delta = (scaled[i] + 32) >> 6;
        gain += 2 * delta * raw[i] - 16 * delta * delta;
        if dc[i] != 0 {
            bits += chroma_bits(dc[i]);
        }
    }
    i64::from(gain) * 4096 <= 8 * price as i64 * i64::from(bits)
}

fn discard_chroma_ac(
    src: &Chroma8,
    [x, y]: [usize; 2],
    pred: &Block,
    recon: &Block,
    flat: i32,
    scan: &Block,
    price: u64,
) -> bool {
    let mut gain = 0;
    let mut bits = 4;
    for i in 0..16 {
        let error = i32::from(src[y + i / 4][x + i % 4]) - pred[i];
        gain += (error - flat).pow(2) - (error - recon[i]).pow(2);
        if scan[i] != 0 {
            bits += chroma_bits(scan[i]) + i as i32 / 6;
        }
    }
    i64::from(gain) * 4096 <= 10 * price as i64 * i64::from(bits)
}

struct ChromaRef<'a> {
    past: &'a Component,
    mv: [Mv; 4],
    future: Option<(&'a Component, [bipred::Motion; 4], bipred::Mix)>,
    sub: Option<&'a sub::Fine>,
    weight: PredictionWeight,
}

impl ChromaRef<'_> {
    fn predict(self, x: usize, y: usize) -> Chroma8 {
        // Whole blocks share a motion vector across all four tiles.
        let mut pred = if self.sub.is_none() && self.future.is_none() && self.mv == [self.mv[0]; 4]
        {
            self.past.predict_chroma_mb(x, y, self.mv[0])
        } else if let Some((other, motion, mix)) = self.future
            && motion == [motion[0]; 4]
        {
            Component::predict_b_chroma(self.past, other, x, y, motion[0], mix)
        } else {
            let tiles = CHROMA.map(|(dx, dy)| {
                let k = dy / 4 * 2 + dx / 4;
                if let Some(s) = self.sub {
                    return s.chroma(self.past, x + dx, y + dy, k);
                }
                if let Some((other, motion, mix)) = self.future
                    && let Some(v) = motion[k][1]
                {
                    let b = other.predict(x + dx, y + dy, v, true);
                    let Some(v) = motion[k][0] else { return b };
                    let a = self.past.predict(x + dx, y + dy, v, true);
                    return std::array::from_fn(|i| i32::from(mix.sample(a[i] as u8, b[i] as u8)));
                }
                self.past.predict(x + dx, y + dy, self.mv[k], true)
            });
            std::array::from_fn(|j| {
                std::array::from_fn(|i| tiles[j / 4 * 2 + i / 4][j % 4 * 4 + i % 4] as u8)
            })
        };
        // An explicit P weight is applied after chroma interpolation.
        if self.weight != PredictionWeight::IDENTITY {
            for sample in pred.as_flattened_mut() {
                *sample = self.weight.apply(*sample);
            }
        }
        pred
    }
}

// P and I trials can share a prediction across luma transform sizes.
// A subpartition or a second reference list always bypasses this cache.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ChromaPrediction {
    Intra,
    Inter(u8, [Mv; 4]),
}

#[derive(Default)]
struct Chroma {
    dc: [i32; 4],
    ac: [Block; 4],
    has_ac: bool,
}

impl Picture {
    #[cfg(test)]
    fn new(size: Video, dsp: &'static DspFns) -> Self {
        Self::band(size, dsp, [0; 2])
    }

    pub(super) fn band(size: Video, dsp: &'static DspFns, neighbours: [usize; 2]) -> Self {
        // One adjacent band on each side is enough for the common case.
        // Cap storage at the search radius plus six-tap interpolation support.
        let extra = neighbours.map(|n| n.min(motion::PAN + 4));
        let (w, h) = (size.width.get() as usize, size.height.get() as usize);
        Self {
            independent: false,
            high: false,
            mode_decision: false,
            #[cfg(feature = "residual_stats")]
            residual_q8: [0; 4],
            #[cfg(feature = "residual_stats")]
            search_stats: stats::SearchStats::default(),
            inter8_rate: 0,
            inter4_trellis: false,
            local_trellis: false,
            chroma_discount: false,
            game_detail: false,
            recording_rdo: false,
            pan: None,
            scroll_reach: 0,
            weights: [PredictionWeight::IDENTITY; 3],
            intra_trellis: false,
            structural_rdo: 0,
            search_policy: Default::default(),
            quiet: false,
            hints: vec![Mv::default(); w.div_ceil(motion::STRIP)],
            local_hints: vec![None; w.div_ceil(motion::TILE) * h.div_ceil(motion::TILE)],
            motion: vec![None; w.div_ceil(16) * h.div_ceil(16)],
            anchor_spans: [1; 4],
            guides: Vec::new(),
            offsets: Vec::new(),
            subs: Vec::new(),
            meta: vec![Meta::default(); w.div_ceil(16) * h.div_ceil(16)],
            y: Component::new(w, h, 16, dsp, extra),
            uv: std::array::from_fn(|_| Component::new(w / 2, h / 2, 8, dsp, extra.map(|n| n / 2))),
            luma: Quant::new(0),
            chroma: Quant::new(0),
        }
    }

    // Price motion consistently with the partition decision, even with one
    // slice. Keep the legacy search for simple single-slice I/P coding.
    fn priced_search(&self) -> bool {
        self.mode_decision || self.high || self.independent
    }

    pub fn planes(&self) -> [Plane<'_>; 3] {
        [self.y.view(), self.uv[0].view(), self.uv[1].view()]
    }

    // A zero search cost proves equality of every luma sample only for a
    // complete MB. Odd vectors require chroma interpolation, so fall back.
    fn try_exact_skip(
        &mut self,
        p: Prediction<'_>,
        [y, u, v]: [Plane<'_>; 3],
        x: usize,
        y0: usize,
    ) -> bool {
        if p.index.slot() != 0
            || !p.exact_luma
            || p.mv != [p.skip; 4]
            || (p.mv[0].0 | p.mv[0].1) & 7 != 0
        {
            return false;
        }
        let rx = (x as i32 + p.mv[0].0 / 4) as usize / 2;
        let ry = ((y0 + p.reference.y.origin) as i32 + p.mv[0].1 / 4) as usize / 2;
        for (r, plane) in p.reference.uv.iter().zip([u, v]) {
            for row in 0..8 {
                let a = (ry + row) * r.stride + rx;
                let b = (y0 / 2 + row) * plane.stride + x / 2;
                if r.pixels.data[a..a + 8] != plane.data[b..b + 8] {
                    return false;
                }
            }
        }
        self.y.copy_exact(y, x, y0, 16);
        self.uv[0].copy_exact(u, x / 2, y0 / 2, 8);
        self.uv[1].copy_exact(v, x / 2, y0 / 2, 8);
        true
    }

    pub fn encode(
        &mut self,
        w: &mut BitWriter,
        frame: &FrameRef<'_, Yuv420p>,
        reference: Option<&Self>,
        history: [Option<&Self>; 3],
        plan: crate::slices::Plan<'_>,
        first: usize,
    ) -> Result<Trial, Error> {
        let job = plan.job;
        let crate::slices::Job {
            qp,
            limit,
            tools,
            rdo,
            ..
        } = job;
        let [Some(y), Some(u), Some(v)] = [0, 1, 2].map(|i| frame.plane(i)) else {
            return Err(Error::Range);
        };
        self.anchor_spans = job.anchor_spans;
        self.subs.clear();
        self.y.angular = job.angular;
        self.y.intra_satd = job.intra_satd;
        self.luma = Quant::new(qp);
        self.chroma = Quant::new(Quant::chroma_qp(qp));
        let mut previous_qp = self.slice_qp(job);
        let mut state = (tools.entropy == Entropy::Cabac)
            .then(|| cabac::State::new(previous_qp, reference.is_some()));
        let mut previous_delta = false;
        let mut quantizer = qp;
        let mut run = 0u32;
        let mut trial = LumaTrial::default();
        let mut snapshot = snapshot::Saved::new();
        // The search works in reference sample units. Distortion and
        // reconstruction always use the original input and the signalled
        // weight. Never reuse an unweighted skip or an exact-SAD shortcut.
        let unweighted = self.weights == [PredictionWeight::IDENTITY; 3];
        let mapped;
        let search_luma = if self.weights[0] == PredictionWeight::IDENTITY {
            y
        } else {
            mapped = self.search_input(y);
            Plane {
                data: &mapped,
                stride: self.y.width,
            }
        };
        let cols = self.y.stride / 16;
        let mut yields = [Yield::default(); 2];
        let clusters = self.search_policy.intra_clusters.filter(|_| rdo.is_some());
        let mut spatial_blocks = 0;
        for idx in 0..self.motion.len() {
            if limit != usize::MAX
                && idx.is_multiple_of(cols)
                && state
                    .as_ref()
                    .map_or_else(|| w.rbsp_len(), |s| s.bit_len(w) / 8 + 1)
                    > limit
            {
                return Ok(Trial::OverBudget {
                    early: idx * 2 <= self.motion.len(),
                });
            }
            if idx > 0
                && let Some(c) = &mut state
            {
                c.writer(w).terminate(false);
            }
            let (mx, my) = (idx % cols * 16, idx / cols * 16);
            let qp = if tools.variance_aq {
                if rdo.is_some() && reference.is_some() {
                    self.anchor_qp(idx, qp, previous_qp)
                } else {
                    self.target_qp(idx, qp)
                }
            } else {
                qp
            };
            let neighbours = [
                (mx > 0).then(|| self.meta[idx - 1]),
                (my > 0).then(|| self.meta[idx - cols]),
            ];
            trial.skip_mv = None;
            if unweighted
                && tools.mode_decision
                && let Some(r) = reference
                && let Some((mv, _)) = self.probe_skip_cached(
                    r,
                    [y, u, v],
                    idx,
                    if rdo.is_some() {
                        qp.saturating_sub(self.search_policy.skip_qp_discount)
                    } else {
                        qp
                    },
                    job.min_skip_mse,
                    if job.stationary && plan.repeated.get(first + idx) == Some(&true) {
                        decision::lambda(qp).pow(2)
                    } else {
                        0
                    },
                    Some(&mut trial),
                )
            {
                if let Some(c) = &mut state {
                    c.writer(w).skip(neighbours, true);
                }
                self.motion[idx] = Some([mv; 4]);
                self.meta[idx] = Meta {
                    qp: previous_qp,
                    skip: true,
                    ..Meta::default()
                };
                previous_delta = false;
                run += 1;
                continue;
            }
            if qp != quantizer {
                self.luma = Quant::new(qp);
                self.chroma = Quant::new(Quant::chroma_qp(qp));
                quantizer = qp;
            }
            let delta = qp as i8 - previous_qp as i8;
            trial.mv = None;
            let pred = reference.map(|r| {
                let mut p = self.search(
                    r,
                    search_luma,
                    [mx, my],
                    if tools.subpixel && tools.mode_decision {
                        motion::Subpixel::Cache(&mut trial)
                    } else {
                        tools.subpixel.into()
                    },
                    qp,
                    plan.path.map(|p| (p, first + idx)),
                );
                if history[0].is_some() {
                    p.index = motion::Reference::Explicit(0);
                }
                if !unweighted {
                    p.simple = false;
                    p.exact_luma = false;
                }
                p
            });
            trial.selected = None;
            trial.chroma_prediction = None;
            trial.unsplit = None;
            let decision = match pred {
                Some(p) if tools.mode_decision => self.decide(y, idx, p, qp, &mut trial),
                _ => decision::Decision {
                    fast_intra: None,
                    detailed: false,
                    inter_cost: 0,
                    primary: pred,
                    contested: None,
                },
            };
            let edge =
                if rdo.is_some() && decision.primary.is_none() && decision.fast_intra.is_none() {
                    trial.load(&self.y, y, mx, my);
                    trial.edge_strength()
                } else {
                    u8::MAX
                };
            let alternate = history[0].and_then(|_| {
                let recent = decision
                    .primary
                    .or(decision.contested)
                    .or_else(|| pred.filter(|_| self.recording_rdo))?;
                self.older_candidate(history, idx, recent, &trial.src, qp, decision.inter_cost)
            });
            let inter_cost = decision.inter_cost;
            let mixed = clusters.is_some_and(|c| {
                spatial_blocks += usize::from(idx > 0 && self.motion[idx - 1].is_none());
                qp <= c.max_qp
                    && (idx < 64 || spatial_blocks * 100 <= idx * usize::from(c.max_percent))
                    && self.intra_around(reference, idx, cols) >= usize::from(c.neighbours)
            });
            let thorough = (self.search_policy.strategy == crate::tuning::MotionSearch::Thorough
                || mixed)
                && rdo.is_some();
            let compare_split = rdo.is_some()
                && self.search_policy.strategy.rechecks_whole()
                && inter_cost > decision::lambda(qp) * 80;
            // All strategies share the same unweighted whole-block pixels.
            // Keep the original trial order for ties with other candidates.
            let mut whole = trial.unsplit.and_then(|w| {
                let p = if self.search_policy.strategy.rechecks_whole() {
                    if !compare_split {
                        return None;
                    }
                    w.challenger(decision.primary.or(decision.contested)?, inter_cost)?
                } else {
                    w.prediction(pred?)
                };
                Some(rdo::Candidate {
                    inter: Some(p),
                    basis: Basis::Auto,
                })
            });
            let mut early_whole = if compare_split { whole.take() } else { None };
            let (mut candidate, mut challenger) = decision.shortlist(rdo, edge, qp);
            if self.independent
                && state.is_none()
                && tools.mode_decision
                && qp >= 12
                && candidate.inter.is_none()
                && let Some(multiplier) = self.search_policy.cavlc_intra16
            {
                trial.load(&self.y, y, mx, my);
                if u32::from(trial.edge_strength()) <= decision::lambda(qp) * u32::from(multiplier)
                {
                    candidate.basis = Basis::Intra16;
                }
            }
            if let Some(p) = alternate.filter(|_| !self.recording_rdo) {
                candidate.basis = Basis::Auto;
                challenger = Some(rdo::Candidate {
                    inter: Some(p),
                    basis: Basis::Auto,
                });
            }
            // The directional estimate prefers intra by a wide margin. A full
            // inter trial would almost never overturn it.
            if thorough
                && inter_cost > 0
                && candidate.inter.is_none()
                && challenger.is_some_and(|c| c.inter.is_some())
            {
                let limit = inter_cost * 2 / 3;
                let price = decision::lambda(qp);
                if self.y.intra_cost(&trial.src, [mx, my], price, limit) < limit {
                    challenger = None;
                }
            }
            // Keep the existing intra and older-reference contests intact.
            let sub = if let Some(extra) = self.search_policy.subpartition_cost
                && rdo.is_some()
                && challenger.is_none()
                && let Some(p) = candidate.inter
            {
                self.sub_candidate(idx, p, &mut trial, qp, extra)
            } else {
                None
            };
            if let Some(fine) = &sub {
                let mut p = candidate.inter.expect("inter candidate");
                p.mv = sub::BASE.map(|k| fine.mv[k]);
                p.shape = Shape::Quads;
                challenger = Some(rdo::Candidate {
                    inter: Some(p),
                    basis: Basis::Sub,
                });
            }
            // Flat luma can hide motion between regions of similar brightness.
            // Keep the luma winner and require the new vector to win a full trial.
            if self.recording_rdo
                && challenger.is_none()
                && let Some(p) = candidate.inter
                && p.shape == Shape::Whole
                && inter_cost <= decision::lambda(qp).max(1) * 128
                && let Some(other) = self.color_motion(idx, [y, u, v], p, qp)
            {
                // The cached luma selection belongs only to the original vector.
                trial.selected = None;
                challenger = Some(rdo::Candidate {
                    inter: Some(other),
                    basis: Basis::Auto,
                });
            }
            // A spatial estimate can justify another trial even when the
            // regular intra search was pruned. Never displace a transform,
            // partition or older-reference contender, or repeat an intra test.
            let mut spatial = if let Some(probe) = self.search_policy.intra_probe
                && probe.rdo
                && rdo.is_some()
                && qp >= 12
                && candidate.inter.is_some()
                && challenger.is_none_or(|c| c.inter.is_some())
                && self.spatial_competes(&trial, probe.bits, decision::lambda(qp), inter_cost)
            {
                Some(rdo::Candidate {
                    inter: None,
                    basis: Basis::Large,
                })
            } else {
                None
            };
            // Only screen a two-way intra/inter choice. Preserve all
            // inter contests between references, partitions and transforms.
            // With Live ABR headroom, retain both candidates for the
            // full rate-distortion trial at the same CABAC checkpoint.
            if !job.refine_live
                && self.search_policy.strategy.projected()
                && !mixed
                && qp >= 12
                && rdo.is_some()
                && inter_cost > 0
                && ((spatial.is_some() && challenger.is_none())
                    || challenger.is_some_and(|c| c.inter.is_none() != candidate.inter.is_none()))
                && let Some(p) = candidate.inter.or_else(|| challenger.and_then(|c| c.inter))
                && let Some(chosen) = self.screen_modes(&mut trial, y, [mx, my], p, qp)
            {
                candidate = chosen;
                challenger = None;
                spatial = None;
            }
            // An older match should not displace the recent anchor's spatial
            // or transform alternative. Both must start at the same checkpoint.
            let mut previous = alternate
                .filter(|_| self.recording_rdo)
                .map(|p| rdo::Candidate {
                    inter: Some(p),
                    basis: Basis::Auto,
                });
            // When the motion estimate leaves appreciable error, try
            // both transform sizes from the same CABAC checkpoint.
            let mut transform = None;
            if self.recording_rdo
                && qp >= 12
                && candidate.inter.is_some()
                && challenger.is_none()
                && inter_cost > decision::lambda(qp) * 72
            {
                candidate.basis = Basis::Small;
                transform = Some(rdo::Candidate {
                    inter: candidate.inter,
                    basis: Basis::Large,
                });
            }
            // Each trial writes only this MB and reads previously completed
            // neighbours. The next trial overwrites its pixels, modes and
            // counts in decoding order. Never reuse a mutated prediction.
            let saved = state.clone();
            let skip_trial = if unweighted
                && let Some(policy) = self.search_policy.skip_rdo
                && rdo.is_some()
                && qp >= self.search_policy.skip_rdo_min_qp
                && candidate.inter.is_some()
                && let (Some(r), Some(c)) = (reference, &saved)
            {
                self.skip_trial(r, [y, u, v], idx, qp, c.skip_bits(neighbours), policy)
            } else {
                None
            };
            // The shortlist can contain inter, angular intra, and an
            // older reference. Price Intra16 as a separate candidate,
            // retaining every candidate selected by the earlier probes.
            let mut whole_intra = if thorough && qp >= 12 {
                let mut trials = [Some(candidate), challenger, spatial].into_iter().flatten();
                let intra = trials.clone().any(|c| c.inter.is_none());
                let present = trials.any(|c| c.inter.is_none() && c.basis == Basis::Intra16);
                let spatial = self.y.dsp.spatial_satd_16x16(&trial.src);
                // Whole-block prediction rarely recovers from a residual close
                // to the inter estimate. Flat blocks can still win on rate.
                let hopeless = inter_cost > 0
                    && spatial * 3 >= inter_cost * 2
                    && (self.y.intra16_satd(&trial.src, [mx, my]) + 4 * decision::lambda(qp)) * 20
                        >= inter_cost * 17;
                (!present
                    && !hopeless
                    && (intra || (compare_split && spatial * 4 < inter_cost * 7))
                    && yields[0].open(clusters.is_some()))
                .then_some(rdo::Candidate {
                    inter: None,
                    basis: Basis::Intra16,
                })
            } else {
                None
            };
            // Give either transform the same reconstructed, partitioned
            // prediction. Preserve the older-reference and intra trials.
            let mut large_split = if thorough
                && compare_split
                && candidate.basis == Basis::Auto
                && candidate.inter.is_some_and(|p| p.shape != Shape::Whole)
                && yields[1].open(clusters.is_some())
            {
                candidate.basis = Basis::Small;
                Some(rdo::Candidate {
                    basis: Basis::Large,
                    ..candidate
                })
            } else {
                None
            };
            let tried = [whole_intra.is_some(), large_split.is_some()];
            // When spatial prediction is the only challenger it often
            // wins this preselected comparison. Visit it last so a win
            // can keep the reconstructed block and the live CABAC state.
            // The original inter prediction still owns exact ties.
            let inter_first = if challenger.is_none()
                && let Some(intra) = &mut spatial
            {
                std::mem::swap(&mut candidate, intra);
                true
            } else {
                false
            };
            let keep_last = |last: u64, first: u64| last < first || (!inter_first && last == first);
            let mut best = None;
            let (coded, skip) = loop {
                let probe = early_whole
                    .take()
                    .or_else(|| large_split.take())
                    .or_else(|| whole_intra.take())
                    .or_else(|| challenger.take())
                    .or_else(|| spatial.take())
                    .or_else(|| previous.take())
                    .or_else(|| whole.take())
                    .or_else(|| transform.take());
                let probing = probe.is_some();
                let choice = probe.unwrap_or(candidate);
                let pred = choice.inter;
                if pred.is_some() && tools.mode_decision {
                    // Inter neighbours contribute DC to Intra4x4 mode prediction.
                    let stride = self.y.stride / 4;
                    for row in 0..4 {
                        let start = (my / 4 + row) * stride + mx / 4;
                        self.y.modes[start..start + 4].fill(2);
                    }
                }
                self.motion[idx] = pred.map(|p| p.mv);
                self.meta[idx] = Meta::default();
                if pred.is_some_and(|p| self.try_exact_skip(p, [y, u, v], mx, my)) {
                    break (false, true);
                }
                let measuring = probing || best.is_some() || skip_trial.is_some();
                let mut score = u64::MAX;
                let mut skip = false;
                let start = saved.as_ref().map_or(0, |s| s.bit_len(w));
                let budget = if saved.is_some() { usize::MAX } else { 384 * 8 };
                let initial = if measuring {
                    saved.as_ref().unwrap().position(w)
                } else {
                    0
                };
                let mut captured = false;
                let writer_start = w.bit_len();
                let coded = w.try_bounded(budget, |w| {
                    if let Some(c) = &mut state {
                        if reference.is_some() {
                            c.writer(w).skip(neighbours, false);
                        }
                    } else if reference.is_some() {
                        w.ue(run);
                    }
                    match self.macroblock(
                        w,
                        [y, u, v],
                        idx,
                        Plan {
                            trial: &mut trial,
                            basis: choice.basis,
                            refine: rdo.is_some(),
                            inter4_rdo: job.inter4_rdo,
                            qp,
                            delta,
                            previous_delta,
                            p_slice: reference.is_some(),
                            inter: pred,
                            b_prediction: None,
                            sub: if choice.basis == Basis::Sub {
                                sub.as_ref()
                            } else {
                                None
                            },
                            neighbours,
                            price: tools.mode_decision.then(|| decision::lambda(qp)),
                        },
                        state.as_mut(),
                    )? {
                        Coding::Residual => (),
                        Coding::Skip => {
                            skip = true;
                            return Ok(false);
                        }
                        Coding::Pcm => return Ok(false),
                    }
                    if state
                        .as_ref()
                        .is_some_and(|s| s.bit_len(w) - start > 384 * 8)
                    {
                        return Ok(false);
                    }
                    if measuring {
                        let end = state.as_ref().unwrap().position(w);
                        score = self.rd_cost([y, u, v], [mx, my], qp, end - initial);
                        if skip_trial
                            .as_ref()
                            .is_some_and(|s| s.wins(qp, score, end - initial))
                        {
                            return Ok(false);
                        }
                    }
                    // A rejected append rolls back the writer. Save the bytes
                    // and reconstruction first, only for a new leading trial.
                    if probing && best.is_none_or(|(cost, _, _)| score < cost) {
                        captured = snapshot.save(
                            self,
                            idx,
                            [mx, my],
                            state.as_ref().expect("CABAC trial"),
                            w,
                            writer_start,
                        );
                    }
                    Ok(!probing && best.is_none_or(|(cost, _, _)| keep_last(score, cost)))
                })?;
                if skip && measuring {
                    let bits = saved.as_ref().unwrap().skip_bits(neighbours);
                    score = self.rd_cost([y, u, v], [mx, my], qp, bits);
                }
                if probing {
                    // In a three-way comparison, keep the original
                    // challenger on a tie between the first two trials.
                    if best.is_none_or(|(cost, _, _)| score < cost) {
                        best = Some((score, choice, captured));
                    }
                } else if let Some((cost, winner, retained)) = best.take()
                    && !keep_last(score, cost)
                {
                    candidate = winner;
                    // Skip, PCM and unbuffered trials take the normal replay
                    // path even if a previous candidate fit in the buffer.
                    if retained {
                        snapshot.restore(
                            self,
                            idx,
                            [mx, my],
                            state.as_mut().expect("CABAC trial"),
                            w,
                        )?;
                        self.motion[idx] = winner.inter.map(|p| p.mv);
                        break (true, false);
                    }
                } else if !coded && !skip && skip_trial.is_some() {
                    // Rebuild the already validated skip after the losing
                    // trial overwrote this block's pixels and counts.
                    let r = reference.expect("P skip reference");
                    let mv = self
                        .early_skip(r, [y, u, v], idx, qp, 255 * 255)
                        .expect("validated skip prediction");
                    self.motion[idx] = Some([mv; 4]);
                    break (false, true);
                } else {
                    break (coded, skip);
                }
                state.clone_from(&saved);
            };
            if !coded {
                state = saved;
            }
            let won = [
                candidate.basis == Basis::Intra16,
                candidate.basis == Basis::Large && candidate.inter.is_some(),
            ];
            for i in 0..2 {
                if tried[i] {
                    yields[i].record(coded && won[i]);
                }
            }
            if skip {
                if let Some(c) = &mut state {
                    c.writer(w).skip(neighbours, true);
                }
                self.meta[idx] = Meta {
                    qp: previous_qp,
                    skip: true,
                    ..Meta::default()
                };
                previous_delta = false;
                run += 1;
                continue;
            }
            if !coded {
                if let Some(c) = &mut state {
                    let mut b = c.writer(w);
                    if reference.is_some() {
                        b.skip(neighbours, false);
                    }
                    b.intra(neighbours, reference.is_some(), true);
                } else {
                    if reference.is_some() {
                        w.ue(run);
                    }
                    w.ue(if reference.is_some() { 30 } else { 25 });
                    w.align_zero();
                }
                self.motion[idx] = None;
                self.meta[idx] = Meta {
                    pcm: true,
                    pattern: 47,
                    dc: [true; 2],
                    ..Meta::default()
                };
                self.y.pcm(w, y, mx, my, 16)?;
                self.uv[0].pcm(w, u, mx / 2, my / 2, 8)?;
                self.uv[1].pcm(w, v, mx / 2, my / 2, 8)?;
            }
            if coded && candidate.basis == Basis::Sub {
                self.subs.push(sub.expect("fine motion"));
                self.meta[idx].fine = self.subs.len() as u16;
            }
            // P_Skip, I_PCM and zero-CBP blocks cannot signal a delta.
            // I_PCM filters at QP zero but leaves the running QP unchanged.
            let signalled = coded && (self.meta[idx].pattern != 0 || self.meta[idx].intra16);
            previous_delta = signalled && delta != 0;
            if signalled {
                previous_qp = qp;
            }
            if coded {
                self.meta[idx].qp = previous_qp;
            }
            run = 0;
        }
        if let Some(c) = &mut state {
            #[cfg(feature = "residual_stats")]
            {
                self.residual_q8 = c.residual_q8;
            }
            c.writer(w).terminate(true);
        } else if run > 0 {
            w.ue(run);
        }
        Ok(Trial::Complete {
            all_skip: run as usize == self.motion.len(),
        })
    }

    // One prediction mode covers both chroma components. Only reconstructed
    // samples outside the current 8×8 region are available to the decoder.
    fn chroma_mode(&self, planes: [Plane<'_>; 2], x: usize, y: usize, price: u32) -> ChromaMode {
        let mut cost = [0, price * 2, price * 3];
        for (component, plane) in self.uv.iter().zip(planes) {
            let residuals = component
                .chroma_edges(x, y)
                .costs(&component.chroma_source(plane, x, y));
            for (c, e) in cost.iter_mut().zip(residuals) {
                *c += e;
            }
        }
        let mut best = ChromaMode::Dc;
        if x > 0 && cost[1] < cost[0] {
            best = ChromaMode::Horizontal;
        }
        if y > 0 && cost[2] < cost[best as usize] {
            best = ChromaMode::Vertical;
        }
        best
    }

    fn macroblock(
        &mut self,
        w: &mut BitWriter,
        [y, u, v]: [Plane<'_>; 3],
        idx: usize,
        Plan {
            trial,
            basis,
            refine,
            inter4_rdo,
            qp,
            p_slice,
            inter,
            b_prediction,
            sub,
            neighbours,
            price,
            delta,
            previous_delta,
        }: Plan<'_>,
        mut state: Option<&mut cabac::State>,
    ) -> Result<Coding, Error> {
        let cols = self.y.stride / 16;
        let (mx, my) = (idx % cols * 16, idx / cols * 16);
        let mut modes = [None; 16];
        let intra = inter.is_none();
        if let Some(p) = inter {
            self.meta[idx].mvd = p.mvd;
            self.meta[idx].reference = p.index.slot();
            if let Some(c) = &mut state {
                if b_prediction.is_none() {
                    let mut context = neighbours;
                    if let Some(left) = &mut context[0]
                        && left.fine != 0
                    {
                        left.mvd[1] = self.delta_cell(idx - 1, 3, 0);
                        left.mvd[3] = self.delta_cell(idx - 1, 3, 2);
                    }
                    if let Some(top) = &mut context[1]
                        && top.fine != 0
                    {
                        top.mvd[2] = self.delta_cell(idx - cols, 0, 3);
                        top.mvd[3] = self.delta_cell(idx - cols, 2, 3);
                    }
                    let mut writer = c.writer(w);
                    writer.inter(context, p.shape, p.mvd, p.index, sub);
                    if let Some(fine) = sub {
                        for (base, part) in sub::BASE.into_iter().zip(fine.parts) {
                            for &i in part.starts() {
                                let k = base + i;
                                let a = if k % 4 != 0 {
                                    fine.delta[k - 1]
                                } else if mx != 0 {
                                    self.delta_cell(idx - 1, 3, k / 4)
                                } else {
                                    Mv::default()
                                };
                                let b = if k >= 4 {
                                    fine.delta[k - 4]
                                } else if my != 0 {
                                    self.delta_cell(idx - cols, k % 4, 3)
                                } else {
                                    Mv::default()
                                };
                                writer.vector(fine.delta[k], a, b);
                            }
                        }
                    }
                }
            } else {
                w.ue(p.shape as u32);
                if p.shape == Shape::Quads {
                    for _ in 0..4 {
                        w.ue(0);
                    }
                }
                for &i in p.shape.starts() {
                    w.se(p.mvd[i].0);
                    w.se(p.mvd[i].1);
                }
            }
        } else if let Some(c) = &mut state {
            if basis == Basis::Intra16 && intra {
                // The type also carries the coded block pattern.
            } else if self.meta[idx].b_intra {
                c.writer(w).b_intra_nxn(neighbours);
            } else {
                c.writer(w).intra(neighbours, p_slice, false);
            }
        } else if basis != Basis::Intra16 {
            w.ue(if p_slice { 5 } else { 0 });
        }
        // A macroblock signals just one luma transform size. Both scans
        // occupy the same 256 coefficients in the trial's scratch space.
        fn quadrants(levels: &mut [Block; 16]) -> &mut [[i32; 64]; 4] {
            levels
                .as_flattened_mut()
                .as_chunks_mut::<64>()
                .0
                .try_into()
                .expect("four quadrants")
        }
        let mut luma = [[0; 16]; 16];
        let mut pattern = 0u8;
        let mut large = false;
        let mut whole = None;
        let choose_intra = intra && self.high && price.is_some();
        // RDO preloads the source for intra edge analysis or the inter SATD pass.
        if choose_intra && !refine {
            trial.load(&self.y, y, mx, my);
        }
        // Also price the edges reused by following intra blocks. Recording
        // with local trellis additionally models the level contexts.
        let local_intra = self.recording_rdo && self.local_trellis;
        let intra_price = state
            .as_deref()
            .filter(|_| choose_intra && (local_intra || self.intra_trellis))
            .map(|s| {
                if local_intra {
                    trellis::Price::new(s, qp, 13)
                        .with_level_contexts()
                        .for_recording(qp, self.game_detail)
                } else {
                    trellis::Price::new(s, qp, 12)
                }
            });
        if let Some(p) = inter {
            if sub.is_some() {
                trial.complete_sub();
            } else if b_prediction.is_none() {
                trial.complete(&self.y, y, mx, my, p);
            }
            if self.weights[0] != PredictionWeight::IDENTITY && p.index.slot() == 0 {
                self.apply_weight(&mut trial.pred);
            }
            let mut mask = 0;
            let large_price = state
                .as_deref()
                .filter(|_| refine && self.inter8_rate != 0)
                .map(|s| {
                    let price = trellis::Price::new(s, qp, self.inter8_rate);
                    if self.recording_rdo && self.local_trellis {
                        price
                            .with_level_contexts()
                            .for_recording(qp, self.game_detail)
                    } else {
                        price
                    }
                });
            let small_price = large_price.filter(|_| self.inter4_trellis);
            if self.high
                && price.is_some()
                && (basis == Basis::Large
                    || (basis == Basis::Auto
                        // P partitions cover complete 8×8 quadrants. Test
                        // residual correlation even across motion boundaries.
                        && (refine || (!p.simple && p.shape == Shape::Whole))
                        && transform8::correlated(trial)))
            {
                pattern = transform8::encode(
                    self.y.dsp,
                    trial,
                    qp,
                    quadrants(&mut luma),
                    refine,
                    large_price.map(|p| (p, self.local_trellis)),
                );
                large = pattern != 0;
            } else {
                mask = if small_price.is_some() {
                    self.y.dsp.inter_candidates(
                        &trial.src,
                        &trial.pred,
                        self.luma.batch(),
                        &mut luma,
                    )
                } else {
                    self.y
                        .dsp
                        .inter_levels(&trial.src, &trial.pred, self.luma.batch(), &mut luma)
                };
            }
            for (j, row) in trial.pred.iter().enumerate() {
                let start = (my + j) * self.y.stride + mx;
                self.y.pixels[start..start + 16].copy_from_slice(row);
            }
            // The trellis already compared with the all-zero reconstruction.
            // Charging the quick discard estimate as well would count rate twice.
            let residual_price = price
                .filter(|_| small_price.is_none())
                .map(|v| self.inter4_cost(v));
            // Mask bits follow luma 4×4 scan order. Each consecutive
            // group of four blocks shares one 8×8 source quadrant.
            let mut previous_quadrant = None;
            let search = state
                .as_deref()
                .filter(|_| qp >= 12 && inter4_rdo != Inter4Rdo::Off);
            while mask != 0 {
                let i = mask.trailing_zeros() as usize;
                mask &= mask - 1;
                let (dx, dy) = LUMA[i];
                let pred = tile_block(&trial.pred, dx, dy);
                let mut levels = if let Some(price) = small_price {
                    let price = if self.local_trellis {
                        match previous_quadrant {
                            Some((q, local)) if q == i / 4 => local,
                            _ => {
                                let local = price.quadrant(self.y.dsp, &trial.src, i / 4);
                                previous_quadrant = Some((i / 4, local));
                                local
                            }
                        }
                    } else {
                        price
                    };
                    let selected = price.luma4(&self.luma, luma[i]);
                    if selected == [0; 16] {
                        luma[i] = selected;
                        continue;
                    }
                    selected
                } else {
                    luma[i]
                };
                let base = self.luma.unrounded(&levels);
                let mut recon = base.map(|v| (v + 32) >> 6);
                if let Some(cost) = residual_price {
                    let src = tile_block(&trial.src, dx, dy);
                    let residual = std::array::from_fn(|j| src[j] - pred[j]);
                    if decision::discard(residual, recon, &levels, cost) {
                        luma[i] = [0; 16];
                        continue;
                    }
                    if let Some(contexts) = search {
                        (levels, recon) = inter4::refine(
                            &self.luma,
                            qp,
                            contexts,
                            (inter4_rdo == Inter4Rdo::Incremental).then_some(&base),
                            (&src, &pred),
                            levels,
                            recon,
                        );
                    }
                }
                self.y.store(mx + dx, my + dy, pred, recon);
                pattern |= 1 << (i / 4);
                luma[i] = scan(&levels);
            }
        } else if basis == Basis::Intra16 {
            let residual = self.y.intra16(trial, [mx, my], &self.luma, &mut luma);
            // A concentrated DC term at low QP can exceed the level range
            // used by our residual writer. Reject this trial just like chroma.
            if residual.dc.iter().any(|v| v.abs() > 2063) {
                return Ok(Coding::Pcm);
            }
            pattern = if residual.ac { 15 } else { 0 };
            self.meta[idx].intra16 = true;
            whole = Some(residual);
        } else if choose_intra
            && (basis == Basis::Large || (basis == Basis::Auto && trial.smooth()))
        {
            let cost = price.unwrap_or_default();
            large = true;
            pattern = self.y.intra8(
                trial,
                [mx, my],
                qp,
                (cost, intra_price),
                quadrants(&mut luma),
                &mut modes,
            );
        } else {
            // Each Intra4×4 prediction reads reconstructed neighbours.
            let penalty = price.unwrap_or(0) as i32 * if self.y.intra_satd { 3 } else { 2 };
            let mut local = None;
            for (i, (dx, dy)) in LUMA.into_iter().enumerate() {
                if i % 4 == 0 {
                    local = intra_price.map(|p| p.quadrant(self.y.dsp, &trial.src, i / 4));
                }
                let (x, y0) = (mx + dx, my + dy);
                let src = if choose_intra {
                    tile_block(&trial.src, dx, dy)
                } else {
                    self.y.load(y, x, y0)
                };
                let (pred, mode) = self.y.luma_prediction(x, y0, &src, penalty);
                let (pred, mode, levels, recon) = if let Some(price) = local.filter(|_| local_intra)
                {
                    self.y.refine_intra4([x, y0], &src, pred, &self.luma, price)
                } else {
                    let coeff = forward(std::array::from_fn(|j| src[j] - pred[j]));
                    let levels = match local {
                        Some(p) => p.luma4(&self.luma, coeff),
                        None => self.luma.quantize(coeff),
                    };
                    let recon = if levels == [0; 16] {
                        [0; 16]
                    } else {
                        self.luma.reconstruct(&levels, None)
                    };
                    (pred, mode, levels, recon)
                };
                modes[i] = mode;
                if levels != [0; 16] {
                    pattern |= 1 << (i / 4);
                    luma[i] = scan(&levels);
                }
                self.y.store(x, y0, pred, recon);
            }
        }
        // QP, weights, neighbours and chroma coefficient contexts are
        // fixed for these trials. The intervening luma syntax writes
        // none of the chroma residual contexts.
        let key =
            (self.recording_rdo && refine && b_prediction.is_none() && sub.is_none()).then(|| {
                inter.map_or(ChromaPrediction::Intra, |p| {
                    ChromaPrediction::Inter(p.index.slot(), p.mv)
                })
            });
        let cached = trial.chroma_prediction.filter(|(old, _)| Some(*old) == key);
        let chroma_mode = if let Some((_, mode)) = cached {
            mode
        } else if intra && let Some(price) = price {
            self.chroma_mode([u, v], mx / 2, my / 2, price)
        } else {
            ChromaMode::Dc
        };
        self.meta[idx].directional = chroma_mode != ChromaMode::Dc;
        if intra && whole.is_none() {
            if let Some(c) = &mut state {
                if self.high {
                    self.meta[idx].large = large;
                    c.writer(w).transform_size(neighbours, large);
                }
                c.writer(w).modes(
                    &modes[..if large { 4 } else { 16 }],
                    chroma_mode,
                    neighbours,
                );
            } else {
                for mode in modes {
                    w.flag(mode.is_none());
                    if let Some(rem) = mode {
                        w.bits(u32::from(rem), 3)?;
                    }
                }
                w.ue(chroma_mode as u32);
            }
        }
        if cached.is_none() {
            trial.chroma_prediction = key.map(|k| (k, chroma_mode));
            let chroma_price = state
                .as_deref()
                .filter(|_| self.recording_rdo && self.local_trellis)
                .map(|s| {
                    let cqp = Quant::chroma_qp(qp);
                    // Chroma QP flattens at coarse luma quantizers. Use a
                    // separate rate estimate, retaining the signalled scale.
                    // Do not charge unchanged chroma the full rate price
                    // of a reference coarsened for independent luma detail.
                    let cost_qp = if b_prediction.is_some() {
                        qp
                    } else if self.chroma_discount {
                        cqp.saturating_sub(2)
                    } else {
                        cqp
                    };
                    (
                        rdo::price_q8(cost_qp),
                        trellis::Price::new(s, cost_qp, 8).with_level_contexts(),
                    )
                });
            for (i, residual) in trial.chroma.iter_mut().enumerate() {
                let reference = inter.map(|p| ChromaRef {
                    past: &p.reference.uv[i],
                    mv: p.mv,
                    future: b_prediction.map(|b| b.chroma(i)),
                    sub,
                    weight: if p.index.slot() == 0 {
                        self.weights[i + 1]
                    } else {
                        PredictionWeight::IDENTITY
                    },
                });
                *residual = self.uv[i].chroma_blocks(
                    [u, v][i],
                    [mx / 2, my / 2],
                    &self.chroma,
                    reference,
                    chroma_mode,
                    chroma_price,
                );
            }
        }
        let chroma = &trial.chroma;
        if chroma.iter().flat_map(|c| c.dc).any(|v| v.abs() > 2063) {
            return Ok(Coding::Pcm);
        }
        let has_ac = chroma.iter().any(|c| c.has_ac);
        let has_dc = chroma.iter().any(|c| c.dc != [0; 4]);
        if has_ac {
            pattern |= 32;
        } else if has_dc {
            pattern |= 16;
        }
        if pattern == 0
            && b_prediction.is_none()
            && sub.is_none()
            && inter.is_some_and(|p| p.index.slot() == 0 && p.mv == [p.skip; 4])
        {
            self.y.clear_counts(mx, my, 16);
            for c in &mut self.uv {
                c.clear_counts(mx / 2, my / 2, 8);
            }
            return Ok(Coding::Skip);
        }
        self.meta[idx].pattern = pattern;
        if let Some(c) = &mut state {
            if let Some(block) = &whole {
                let mut b = c.writer(w);
                if self.meta[idx].b_intra {
                    b.b_intra16(neighbours, block.mode, pattern);
                } else {
                    b.intra16(neighbours, p_slice, block.mode, pattern);
                }
                b.modes(&[], chroma_mode, neighbours);
            } else {
                c.writer(w).pattern(neighbours, pattern);
            }
            if self.high && !intra && sub.is_none() && pattern & 15 != 0 {
                self.meta[idx].large = large;
                c.writer(w).transform_size(neighbours, large);
            }
            if pattern != 0 || whole.is_some() {
                c.writer(w).qp_delta(delta, previous_delta);
            }
        } else if let Some(block) = &whole {
            // Intra16x16 folds luma AC and chroma CBP into mb_type.
            let code = 1
                + u32::from(block.mode)
                + 4 * u32::from(pattern >> 4)
                + if pattern & 15 != 0 { 12 } else { 0 };
            w.ue(code + if p_slice { 5 } else { 0 });
            w.ue(chroma_mode as u32);
            w.se(i32::from(delta));
        } else {
            if intra {
                cavlc::intra_pattern(w, pattern)?;
            } else {
                cavlc::inter_pattern(w, pattern)?;
            }
            if pattern != 0 {
                w.se(i32::from(delta));
            }
        }
        #[cfg(feature = "residual_stats")]
        let start = state
            .as_deref()
            .map_or_else(|| w.bit_len() as u64, |c| c.position(w));
        if let Some(block) = whole {
            if let Some(c) = state.as_mut() {
                let mut writer = c.writer(w);
                let [a, b] = neighbours.map(|n| n.is_none_or(|m| m.pcm || m.luma_dc));
                self.meta[idx].luma_dc = writer.intra16_residual(&block.dc, a, b) != 0;
                let pitch = self.y.stride / 4;
                for (i, (dx, dy)) in LUMA.into_iter().enumerate() {
                    let pos = (my + dy) / 4 * pitch + (mx + dx) / 4;
                    self.y.counts[pos] = if block.ac {
                        let left = mx + dx == 0 || self.y.counts[pos - 1] != 0;
                        let top = my + dy == 0 || self.y.counts[pos - pitch] != 0;
                        writer.intra16_residual(&luma[i][1..], left, top)
                    } else {
                        0
                    };
                }
            } else {
                // The DC block uses the same nC as the upper-left AC block.
                // The AC counts replace the DC count even for an empty group.
                self.y.write_block(w, mx, my, &block.dc, None, true)?;
                if block.ac {
                    for (i, (dx, dy)) in LUMA.into_iter().enumerate() {
                        self.y
                            .write_block(w, mx + dx, my + dy, &luma[i][1..], None, true)?;
                    }
                } else {
                    self.y.clear_counts(mx, my, 16);
                }
            }
        } else if pattern & 15 == 0 {
            // Uncoded tiles emit no residual syntax. Clear the entire
            // neighbour context even when reusing a rejected trial.
            self.y.clear_counts(mx, my, 16);
        } else if large {
            let stride = self.y.stride / 4;
            let mut writer = state.as_mut().expect("High requires CABAC").writer(w);
            for (i, block) in quadrants(&mut luma).iter().enumerate() {
                let coded = pattern & (1 << i) != 0;
                if coded {
                    writer.residual8(block);
                }
                for row in 0..2 {
                    let start = (my / 4 + i / 2 * 2 + row) * stride + mx / 4 + i % 2 * 2;
                    self.y.counts[start..start + 2].fill(u8::from(coded));
                }
            }
        } else {
            // Clear uncoded quadrants before the next block reads its
            // neighbours. Preserve the H.264 group and block order.
            for group in 0..4 {
                if pattern & (1 << group) == 0 {
                    self.y
                        .clear_counts(mx + group % 2 * 8, my + group / 2 * 8, 8);
                    continue;
                }
                for i in group * 4..group * 4 + 4 {
                    let (dx, dy) = LUMA[i];
                    self.y.write_block(
                        w,
                        mx + dx,
                        my + dy,
                        &luma[i],
                        state.as_deref_mut(),
                        intra,
                    )?;
                }
            }
        }
        #[cfg(feature = "residual_stats")]
        let chroma_start = state
            .as_deref()
            .map_or_else(|| w.bit_len() as u64, |c| c.position(w));
        if has_dc || has_ac {
            for (i, c) in chroma.iter().enumerate() {
                if let Some(b) = &mut state {
                    let [left, top] = neighbours.map(|n| n.map_or(intra, |m| m.dc[i]));
                    self.meta[idx].dc[i] = b.writer(w).residual(&c.dc, left, top) != 0;
                } else {
                    cavlc::residual(w, &c.dc, 0)?;
                }
            }
        }
        for (component, c) in self.uv.iter_mut().zip(chroma) {
            if !has_ac {
                component.clear_counts(mx / 2, my / 2, 8);
                continue;
            }
            for (i, (dx, dy)) in CHROMA.into_iter().enumerate() {
                component.write_block(
                    w,
                    mx / 2 + dx,
                    my / 2 + dy,
                    &c.ac[i][1..],
                    state.as_deref_mut(),
                    intra,
                )?;
            }
        }
        #[cfg(feature = "residual_stats")]
        if let Some(c) = state {
            let category = if intra {
                0
            } else if large {
                2
            } else {
                1
            };
            c.residual_q8[category] += chroma_start - start;
            c.residual_q8[3] += c.position(w) - chroma_start;
        } else {
            // A rejected trial replaces the entire macroblock metadata.
            self.meta[idx].cavlc_bits = [
                (chroma_start - start) as u32,
                (w.bit_len() as u64 - chroma_start) as u32,
            ];
        }
        Ok(Coding::Residual)
    }
}

// How often an optional trial has won in this slice. Trials that keep
// losing are thinned out, but never stop entirely.
#[derive(Default, Clone, Copy)]
struct Yield {
    tries: u32,
    wins: u32,
    passed: u32,
}

impl Yield {
    // A strict budget requires one win in six trials instead of any win.
    fn open(&mut self, strict: bool) -> bool {
        let needed = if strict { self.tries.div_ceil(6) } else { 1 };
        if self.tries < 16 || self.wins >= needed {
            return true;
        }
        self.passed += 1;
        self.passed.is_multiple_of(4)
    }

    fn record(&mut self, won: bool) {
        self.tries += 1;
        self.wins += u32::from(won);
        if self.tries == 128 {
            self.tries /= 2;
            self.wins /= 2;
        }
    }
}

#[test]
fn losing_trials_are_thinned_and_recover_after_a_change() {
    let mut y = Yield::default();
    for _ in 0..16 {
        assert!(y.open(true) && y.open(false));
        y.record(false);
    }
    // One trial in four stays open to notice new content.
    assert_eq!((0..40).filter(|_| y.open(true)).count(), 10);
    y.record(true);
    assert!(y.open(false));
    for _ in 0..4 {
        y.record(true);
    }
    assert!(y.wins * 6 >= y.tries && y.open(true));
    // Old results fade, so the counters stay small.
    for _ in 0..1000 {
        y.record(false);
    }
    assert!(y.tries < 128 && y.wins == 0);
}

enum Coding {
    Residual,
    Skip,
    Pcm,
}

#[test]
fn whole_b_chroma_matches_four_independent_tiles() {
    let size = Video {
        width: 32.try_into().unwrap(),
        height: 32.try_into().unwrap(),
    };
    let mut refs = Picture::new(size, DspFns::detect());
    let mut current = Picture::new(size, DspFns::detect());
    let [a, b] = &mut refs.uv;
    for i in 0..256 {
        a.pixels[i] = (i * 37) as u8;
        b.pixels[i] = (i * 13 + 9) as u8;
    }
    let first = Mv(-7, -3);
    let second = Mv(-2, -5);
    for lists in [
        [Some(first), None],
        [None, Some(second)],
        [Some(first), Some(second)],
    ] {
        let mut data = [0u8; 256];
        for (dx, dy) in CHROMA {
            let x = 8 + dx;
            let y = 8 + dy;
            let p = a.predict(x, y, first, true);
            let q = b.predict(x, y, second, true);
            for i in 0..16 {
                data[(y + i / 4) * 16 + x + i % 4] = match lists {
                    [Some(_), None] => p[i],
                    [None, Some(_)] => q[i],
                    _ => (p[i] + q[i] + 1) >> 1,
                } as u8;
            }
        }
        let residual = current.uv[0].chroma_blocks(
            Plane {
                data: &data,
                stride: 16,
            },
            [8, 8],
            &Quant::new(0),
            Some(ChromaRef {
                past: a,
                mv: [first; 4],
                future: Some((b, [lists; 4], bipred::Mix::EVEN)),
                sub: None,
                weight: PredictionWeight::IDENTITY,
            }),
            ChromaMode::Dc,
            None,
        );
        assert_eq!(residual.dc, [0; 4]);
        assert!(!residual.has_ac);
        for y in 8..16 {
            let row = y * 16 + 8..y * 16 + 16;
            assert_eq!(&current.uv[0].pixels[row.clone()], &data[row]);
        }
    }
}

#[test]
fn game_chroma_compares_dc_and_ac_against_their_own_predictors() {
    let price = rdo::price_q8(30);
    assert!(discard_chroma_dc([16; 4], [64; 4], [1, 0, 0, 0], price));
    assert!(!discard_chroma_dc(
        [-128; 4],
        [-512; 4],
        [-8, 0, 0, 0],
        price
    ));

    // With a retained DC of +5, an AC pattern should only survive
    // if it improves on the DC reconstruction, not the raw predictor.
    let mut src = [[105; 8]; 8];
    let mut levels = [0; 16];
    levels[1] = 2;
    let recon = std::array::from_fn(|i| if i % 4 < 2 { 13 } else { -3 });
    let discard = |samples: &Chroma8| {
        discard_chroma_ac(samples, [4, 4], &[100; 16], &recon, 5, &levels, price)
    };
    assert!(discard(&src));
    for i in 0..16 {
        src[4 + i / 4][4 + i % 4] = (100 + recon[i]) as u8;
    }
    assert!(!discard(&src));
}

#[test]
fn directional_chroma_uses_only_available_outer_edges() {
    let size = Video {
        width: 32.try_into().unwrap(),
        height: 32.try_into().unwrap(),
    };
    let mut picture = Picture::new(size, DspFns::portable());
    let mut pixels = [0; 16 * 16];
    let edges: [u8; 8] = [0, 255, 0, 255, 0, 255, 0, 255];
    for (i, v) in edges.into_iter().enumerate() {
        for c in &mut picture.uv {
            c.pixels[(8 + i) * 16 + 7] = v;
            c.pixels[7 * 16 + 8 + i] = v;
        }
        for j in 0..8 {
            pixels[(8 + i) * 16 + 8 + j] = v;
        }
    }
    let mode = |data: &[u8], x, y| picture.chroma_mode([Plane { data, stride: 16 }; 2], x, y, 1);
    assert!(mode(&pixels, 0, 0) == ChromaMode::Dc);
    assert!(mode(&pixels, 8, 8) == ChromaMode::Horizontal);
    for j in 8..16 {
        pixels[j * 16 + 8..j * 16 + 16].copy_from_slice(&edges);
    }
    assert!(mode(&pixels, 8, 8) == ChromaMode::Vertical);
}

#[test]
fn chroma_costs_cover_all_neighbour_combinations_and_cropped_edges() {
    let size = Video {
        width: 30.try_into().unwrap(),
        height: 26.try_into().unwrap(),
    };
    let mut picture = Picture::new(size, DspFns::portable());
    let c = &mut picture.uv[0];
    let left = [0, 8, 16, 8, 64, 96, 128, 96];
    let top = [4, 16, 24, 36, 16, 24, 32, 72];
    let samples: [u8; 17 * 13] = std::array::from_fn(|i| (i * 137) as u8);
    for (x, y, dc) in [
        (0, 0, [128; 4]),
        (8, 0, [8, 8, 96, 96]),
        (0, 8, [20, 36, 20, 36]),
        (8, 8, [14, 36, 96, 66]),
    ] {
        if x > 0 {
            for (j, &v) in left.iter().enumerate() {
                c.pixels[(y + j) * c.stride + x - 1] = v;
            }
        }
        if y > 0 {
            let i = (y - 1) * c.stride + x;
            c.pixels[i..i + 8].copy_from_slice(&top);
        }
        let edges = c.chroma_edges(x, y);
        assert_eq!(edges.dc, dc);
        let source = Plane {
            data: &samples,
            stride: 17,
        };
        let cost = edges.costs(&c.chroma_source(source, x, y));
        for mode in [ChromaMode::Dc, ChromaMode::Horizontal, ChromaMode::Vertical] {
            if (mode == ChromaMode::Horizontal && x == 0)
                || (mode == ChromaMode::Vertical && y == 0)
            {
                continue;
            }
            let pred = edges.predict(mode);
            let mut sad = 0;
            for (dx, dy) in CHROMA {
                let tile = c.load(source, x + dx, y + dy);
                for (k, &sample) in tile.iter().enumerate() {
                    let (i, j) = (dx + k % 4, dy + k / 4);
                    let value = match mode {
                        ChromaMode::Dc => dc[dy / 4 * 2 + dx / 4],
                        ChromaMode::Horizontal => left[j],
                        ChromaMode::Vertical => top[i],
                    };
                    assert_eq!(pred[j][i], value);
                    sad += sample.abs_diff(i32::from(value));
                }
            }
            assert_eq!(cost[mode as usize], sad);
        }
    }
}

#[test]
fn intra_predictors_follow_available_edges_and_signal_the_mode() {
    for qp in [12, 27, 37, 51] {
        let state = cabac::State::new(qp, false);
        let price = trellis::Price::new(&state, qp, 16);
        let q = Quant::new(qp);
        for [x, y] in [[0, 0], [0, 4], [4, 0], [4, 4], [12, 12]] {
            let mut plane =
                Component::new(14, 14, 16, wmedia_dsp::h264::DspFns::portable(), [0, 0]);
            let top = [0, 255, 0, 255];
            let left = [255, 0, 255, 0];
            if y > 0 {
                plane.pixels[(y - 1) * 16 + x..(y - 1) * 16 + x + 4].copy_from_slice(&top);
            }
            if x > 0 {
                for (j, value) in left.into_iter().enumerate() {
                    plane.pixels[(y + j) * 16 + x - 1] = value;
                }
            }
            let idx = y / 4 * 4 + x / 4;
            for dir in [0u8, 1, 2] {
                if (dir == 0 && y == 0) || (dir == 1 && x == 0) {
                    continue;
                }
                let src = std::array::from_fn(|k| match dir {
                    0 => i32::from(top[k % 4]),
                    1 => i32::from(left[k / 4]),
                    _ => 128,
                });
                plane.modes[idx] = 2;
                let (p, mode, l, r) = plane.refine_intra4([x, y], &src, [128; 16], &q, price);
                assert_eq!(plane.modes[idx], dir);
                assert_eq!(mode, (dir != 2).then_some(dir));
                assert_eq!(p, src);
                assert_eq!(l, [0; 16]);
                assert_eq!(r, [0; 16]);
            }
        }
    }
}

#[test]
fn intra_prediction_breaks_duplicate_ties_and_remaps_directions() {
    let state = cabac::State::new(27, false);
    let price = trellis::Price::new(&state, 27, 16);
    let q = Quant::new(27);
    let mut plane = Component::new(16, 16, 16, wmedia_dsp::h264::DspFns::portable(), [0, 0]);
    plane.pixels.fill(116);
    plane.modes[4] = 0;
    plane.modes[1] = 1;
    let (_, mode, levels, _) = plane.refine_intra4([4, 4], &[116; 16], [116; 16], &q, price);
    assert_eq!(plane.modes[5], 0);
    assert_eq!(mode, None);
    assert_eq!(levels, [0; 16]);
    let rows = [0, 255, 0, 255];
    for (j, value) in rows.into_iter().enumerate() {
        plane.pixels[(4 + j) * 16 + 3] = value;
    }
    let src = std::array::from_fn(|k| i32::from(rows[k / 4]));
    let (p, mode, _, _) = plane.refine_intra4([4, 4], &src, [116; 16], &q, price);
    assert_eq!(plane.modes[5], 1);
    assert_eq!(mode, Some(0));
    assert_eq!(src, p);
}
