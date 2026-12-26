//! What all macroblocks of a slice share, and the interface between the
//! macroblock syntax and the two entropy coders.
use crate::{
    macroblock::{BlockKind, MbType, Near, SubType},
    picture::Picture,
};
use std::sync::Arc;
use wmedia_h264::{
    Error, FilteredEdges, Pps, Reference, ScalingMatrices, SliceKind, Sps, Weight, WeightedB,
    decode,
};

/// Reads the elements of the macroblock layer. The two implementations differ
/// in what they use of the neighbours.
pub(crate) trait Entropy {
    const CABAC: bool;
    fn skip(&mut self, near: &Near, kind: SliceKind) -> Result<bool, Error>;
    fn mb_type(&mut self, near: &Near, kind: SliceKind) -> Result<MbType, Error>;
    fn sub_type(&mut self, kind: SliceKind) -> Result<SubType, Error>;
    fn transform_8x8(&mut self, near: &Near) -> Result<bool, Error>;
    /// `None` keeps the predicted mode.
    fn intra_mode(&mut self) -> Result<Option<u8>, Error>;
    fn chroma_mode(&mut self, near: &Near) -> Result<u8, Error>;
    /// `larger` tells whether the left and upper reference index is above zero.
    fn reference(&mut self, active: u8, larger: [bool; 2]) -> Result<u8, Error>;
    /// `sums` adds up the magnitudes of the neighbouring differences.
    fn vector(&mut self, sums: [u8; 2]) -> Result<[i16; 2], Error>;
    fn pattern(&mut self, near: &Near, intra: bool) -> Result<u8, Error>;
    fn qp_delta(&mut self, previous: bool) -> Result<i32, Error>;
    /// Pass scan position and level of each coefficient to `place`. `near`
    /// has the number of coefficients of the left and upper block, or `None`
    /// outside the slice. Returns the number of this block.
    fn block(
        &mut self,
        kind: BlockKind,
        near: [Option<u8>; 2],
        intra: bool,
        place: impl FnMut(usize, i32),
    ) -> Result<u8, Error>;
    /// The same for an 8×8 block and its four quarters. `near` returns the
    /// neighbours of a quarter, given the numbers of the ones before it.
    fn block_8x8(
        &mut self,
        near: impl FnMut(usize, [u8; 4]) -> [Option<u8>; 2],
        place: impl FnMut(usize, i32),
    ) -> Result<[u8; 4], Error>;
    /// 256 luma, 64 Cb and 64 Cr samples.
    fn pcm(&mut self) -> Result<&[u8], Error>;
    /// Whether the last macroblock ended the slice.
    fn end(&mut self) -> Result<bool, Error>;
}

/// Weights of one prediction from two lists, or from one of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Scale {
    pub weights: [i32; 2],
    pub offset: i32,
    pub shift: u32,
}

pub(crate) enum Weighting {
    Plain,
    Explicit {
        denominators: [u8; 2],
        lists: [Vec<[Weight; 3]>; 2],
    },
    // Weight of list 1 by both reference indices.
    Implicit(Vec<[i32; 32]>),
}

/// Scaling factors in scan order by QP % 6.
pub(crate) struct Scales {
    pub four: [[[u16; 16]; 6]; 6],
    pub eight: [[[u16; 64]; 6]; 2],
}

/// Raster position by scan position.
pub(crate) const ZIGZAG_4X4: [u8; 16] = zigzag::<16>(4);
pub(crate) const ZIGZAG_8X8: [u8; 64] = zigzag::<64>(8);

const fn zigzag<const N: usize>(side: usize) -> [u8; N] {
    let mut scan = [0; N];
    let (mut x, mut y, mut i) = (0, 0, 0);
    while i < N {
        scan[i] = (y * side + x) as u8;
        i += 1;
        // Even diagonals run upwards.
        if (x + y) % 2 == 0 {
            if x == side - 1 {
                y += 1;
            } else if y == 0 {
                x += 1;
            } else {
                x += 1;
                y -= 1;
            }
        } else if y == side - 1 {
            x += 1;
        } else if x == 0 {
            y += 1;
        } else {
            x -= 1;
            y += 1;
        }
    }
    scan
}

impl Scales {
    pub fn new(sps: &Sps, pps: &Pps) -> Self {
        const FOUR: [[u16; 3]; 6] = [
            [10, 16, 13],
            [11, 18, 14],
            [13, 20, 16],
            [14, 23, 18],
            [16, 25, 20],
            [18, 29, 23],
        ];
        const EIGHT: [[u16; 6]; 6] = [
            [20, 18, 32, 19, 25, 24],
            [22, 19, 35, 21, 28, 26],
            [26, 23, 42, 24, 33, 31],
            [28, 25, 45, 26, 35, 33],
            [32, 28, 51, 30, 40, 38],
            [36, 32, 58, 34, 46, 43],
        ];
        let matrices = ScalingMatrices::new(sps, pps);
        Self {
            four: matrices.four.map(|matrix| {
                FOUR.map(|norm| {
                    std::array::from_fn(|i| {
                        let at = ZIGZAG_4X4[i];
                        let class = match (at % 4 % 2, at / 4 % 2) {
                            (0, 0) => 0,
                            (1, 1) => 1,
                            _ => 2,
                        };
                        u16::from(matrix[i]) * norm[class]
                    })
                })
            }),
            eight: matrices.eight.map(|matrix| {
                EIGHT.map(|norm| {
                    std::array::from_fn(|i| {
                        let at = ZIGZAG_8X8[i];
                        let class = match (at % 8 % 4, at / 8 % 4) {
                            (0, 0) => 0,
                            (1 | 3, 1 | 3) => 1,
                            (2, 2) => 2,
                            (0, 1 | 3) | (1 | 3, 0) => 3,
                            (0, 2) | (2, 0) => 4,
                            _ => 5,
                        };
                        u16::from(matrix[i]) * norm[class]
                    })
                })
            }),
        }
    }
}

/// QPc by qPI (table 8-15), extended to all luma QPs.
pub(crate) fn chroma_qp(qp: u8, offset: i8) -> u8 {
    const HIGH: [u8; 22] = [
        29, 30, 31, 32, 32, 33, 34, 34, 35, 35, 36, 36, 37, 37, 37, 38, 38, 38, 39, 39, 39, 39,
    ];
    let index = (i32::from(qp) + i32::from(offset)).clamp(0, 51) as usize;
    if index < 30 {
        index as u8
    } else {
        HIGH[index - 30]
    }
}

/// Vector scaling of temporal direct prediction for one entry of list 0.
#[derive(Clone, Copy)]
pub(crate) enum Distance {
    // The colocated vector applies as it is.
    Whole,
    Scaled(i32),
}

pub(crate) struct Slice {
    pub kind: SliceKind,
    pub cabac: bool,
    pub cabac_init: u8,
    pub first_mb: usize,
    pub qp: u8,
    pub active: [u8; 2],
    pub lists: [Vec<Reference<Arc<Picture>>>; 2],
    /// Compact picture numbers of the list entries, equal for equal pictures.
    pub slots: [[u8; 32]; 2],
    pub weighting: Weighting,
    pub spatial_direct: bool,
    pub distances: Vec<Distance>,
    pub direct_8x8_inference: bool,
    pub transform_8x8: bool,
    pub constrained_intra: bool,
    pub active_lists: usize,
    pub chroma_offsets: [i8; 2],
    pub scales: Arc<Scales>,
    pub edges: FilteredEdges,
    /// Alpha and beta offsets.
    pub filter_offsets: [i8; 2],
}

/// Entries that no reference uses.
pub(crate) const NO_SLOT: u8 = 255;

// DistScaleFactor (clause 8.4.1.2.3), or none for equal or long-term times.
fn distance(order: i32, list0: &Reference<Arc<Picture>>, list1_order: i32) -> Option<i32> {
    let clip = |a: i32, b: i32| a.saturating_sub(b).clamp(-128, 127);
    let (tb, td) = (clip(order, list0.order), clip(list1_order, list0.order));
    if td == 0 || list0.long_term {
        return None;
    }
    let tx = (16_384 + (td / 2).abs()) / td;
    Some(((tb * tx + 32) >> 6).clamp(-1024, 1023))
}

impl Slice {
    /// `known` lists the pictures that earlier slices of the same picture
    /// refer to, with their IDs, and gets the new ones. Returns
    /// `None` for more references than the standard allows.
    pub fn new(
        slice: decode::Slice<'_, Arc<Picture>>,
        scales: Arc<Scales>,
        known: &mut Vec<(u32, Arc<Picture>)>,
    ) -> Option<Self> {
        let decode::Slice {
            header,
            sps,
            pps,
            lists,
            order,
            ..
        } = slice;
        if lists.iter().any(|list| list.len() > 32) {
            return None;
        }
        let mut slots = [[NO_SLOT; 32]; 2];
        for (slots, list) in slots.iter_mut().zip(&lists) {
            for (slot, entry) in slots.iter_mut().zip(list) {
                let number = known.iter().position(|k| k.0 == entry.id);
                let number = number.unwrap_or_else(|| {
                    known.push((entry.id, entry.picture.clone()));
                    known.len() - 1
                });
                *slot = u8::try_from(number).ok()?;
            }
        }
        let weighting = match header.kind {
            _ if header.weights.is_some() => {
                let weights = header.weights.clone().unwrap_or_default();
                let [luma, chroma] = weights.denominators.map(Weight::identity);
                if weights
                    .lists
                    .iter()
                    .flatten()
                    .all(|&w| w == [luma, chroma, chroma])
                {
                    Weighting::Plain
                } else {
                    Weighting::Explicit {
                        denominators: weights.denominators,
                        lists: weights.lists,
                    }
                }
            }
            SliceKind::B if pps.weighted_b == WeightedB::Implicit => {
                let row = |a: &Reference<_>| {
                    std::array::from_fn(|i| {
                        let Some(b) = lists[1].get(i).filter(|b| !b.long_term) else {
                            return 32;
                        };
                        let weight = distance(order, a, b.order).map(|d| d >> 2);
                        let allowed = weight.filter(|w| (-64..=128).contains(w));
                        allowed.unwrap_or(32)
                    })
                };
                Weighting::Implicit(lists[0].iter().map(row).collect())
            }
            _ => Weighting::Plain,
        };
        let distances = match lists[1].first() {
            Some(future) if !header.spatial_direct => lists[0]
                .iter()
                .map(|past| match distance(order, past, future.order) {
                    Some(factor) => Distance::Scaled(factor),
                    None => Distance::Whole,
                })
                .collect(),
            _ => Vec::new(),
        };
        Some(Self {
            kind: header.kind,
            cabac: pps.cabac,
            cabac_init: header.cabac_init,
            first_mb: header.first_mb as usize,
            qp: header.qp as u8,
            active: header.active,
            lists,
            slots,
            weighting,
            spatial_direct: header.spatial_direct,
            distances,
            direct_8x8_inference: sps.direct_8x8_inference,
            transform_8x8: pps.transform_8x8,
            constrained_intra: pps.constrained_intra,
            active_lists: header.lists(),
            chroma_offsets: pps.chroma_qp_offset,
            scales,
            edges: header.deblocking.edges,
            filter_offsets: header.deblocking.offsets.map(|o| 2 * o),
        })
    }

    /// Weights for the references of a block, or `None` for plain copies and
    /// averages.
    pub fn scale(&self, component: usize, references: [Option<usize>; 2]) -> Option<Scale> {
        match (&self.weighting, references) {
            (Weighting::Plain, _) => None,
            (Weighting::Implicit(table), [Some(a), Some(b)]) => {
                let second = *table.get(a)?.get(b)?;
                (second != 32).then_some(Scale {
                    weights: [64 - second, second],
                    offset: 0,
                    shift: 6,
                })
            }
            (Weighting::Implicit(_), _) => None,
            (
                Weighting::Explicit {
                    denominators,
                    lists,
                },
                _,
            ) => {
                let denominator = u32::from(denominators[usize::from(component > 0)]);
                let entry = |list: usize| lists[list].get(references[list]?)?.get(component);
                match (entry(0), entry(1)) {
                    (Some(a), Some(b)) => {
                        let scale = Scale {
                            weights: [a.scale.into(), b.scale.into()],
                            offset: (i32::from(a.offset) + i32::from(b.offset) + 1) >> 1,
                            shift: denominator + 1,
                        };
                        let even = scale.weights == [1 << denominator; 2] && scale.offset == 0;
                        (!even).then_some(scale)
                    }
                    (Some(w), None) | (None, Some(w)) => {
                        let plain = *w == Weight::identity(denominator as u8);
                        (!plain).then_some(Scale {
                            weights: [w.scale.into(), 0],
                            offset: w.offset.into(),
                            shift: denominator,
                        })
                    }
                    (None, None) => None,
                }
            }
        }
    }
}

#[test]
fn scans_and_flat_scales() {
    assert_eq!(
        ZIGZAG_4X4,
        [0, 1, 4, 8, 5, 2, 3, 6, 9, 12, 13, 10, 7, 11, 14, 15]
    );
    assert_eq!(
        ZIGZAG_8X8[..16],
        [0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5]
    );
    assert_eq!(ZIGZAG_8X8[60..], [47, 55, 62, 63]);
    let scales = Scales::new(&Sps::default(), &Pps::default());
    assert_eq!(scales.four[0][0][..5], [160, 208, 208, 160, 256]);
    assert_eq!(scales.eight[1][5][..4], [576, 544, 544, 736]);
    assert_eq!(
        [(29, 0), (30, 0), (51, 0), (51, 12), (0, -12)].map(|(q, o)| chroma_qp(q, o)),
        [29, 29, 39, 39, 0]
    );
}
