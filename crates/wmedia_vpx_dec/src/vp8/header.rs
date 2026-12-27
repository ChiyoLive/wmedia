//! Frame headers (RFC 6386, sections 9 and 19.2) and the state that they
//! change.
use super::tables::{
    AC_STEPS, COEFFICIENT_UPDATES, COEFFICIENTS, DC_STEPS, VECTOR_UPDATES, VECTORS,
};
use crate::bits::{Bits, State};
use std::num::NonZero;
use wmedia_core::Video;
use wmedia_dsp::vp8::Limits;

/// Probabilities that last from picture to picture.
#[derive(Clone)]
pub(crate) struct Probabilities {
    pub coefficients: [[[[u8; 11]; 3]; 8]; 4],
    pub vectors: [[u8; 19]; 2],
    pub luma: [u8; 4],
    pub chroma: [u8; 3],
}

impl Default for Probabilities {
    fn default() -> Self {
        Self {
            coefficients: COEFFICIENTS,
            vectors: VECTORS,
            luma: [112, 86, 140, 37],
            chroma: [162, 101, 204],
        }
    }
}

/// Up to four classes of macroblocks.
#[derive(Clone, Default)]
struct Segments {
    // The values replace those of the picture instead of changing them.
    absolute: bool,
    quantizers: [i32; 4],
    levels: [i32; 4],
}

/// What later headers build on.
#[derive(Clone, Default)]
pub(crate) struct Persistent {
    probabilities: Probabilities,
    segments: Segments,
    reference_levels: [i32; 4],
    mode_levels: [i32; 4],
}

/// What is common to a picture and read before the header.
pub(crate) struct Tag {
    pub key: bool,
    version: u8,
    pub show: bool,
    /// Size of the header and the modes in bytes.
    first: usize,
    /// Width and height of a keyframe.
    pub size: Option<Video>,
    /// Bytes of all this.
    len: usize,
}

impl Tag {
    /// None if the data cannot be a picture.
    pub fn read(data: &[u8]) -> Option<Self> {
        let (bytes, rest) = data.split_first_chunk::<3>()?;
        let tag = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], 0]);
        let key = tag & 1 == 0;
        let size = match key {
            true => {
                let [0x9d, 0x01, 0x2a, a, b, c, d] = *rest.first_chunk::<7>()? else {
                    return None;
                };
                // The upper two bits are a hint for scaling.
                let side = |v| NonZero::new(u32::from(u16::from_le_bytes(v) & 0x3fff));
                Some(Video {
                    width: side([a, b])?,
                    height: side([c, d])?,
                })
            }
            false => None,
        };
        let tag = Self {
            key,
            version: (tag >> 1 & 7) as u8,
            show: tag >> 4 & 1 != 0,
            first: (tag >> 5) as usize,
            size,
            len: if key { 10 } else { 3 },
        };
        (tag.first > 0).then_some(tag)
    }
}

/// The steps of the coefficients, first for DC.
#[derive(Clone, Copy, Default)]
pub(crate) struct Steps {
    pub luma: [i16; 2],
    /// Of the block with the DC coefficients of luma.
    pub second: [i16; 2],
    pub chroma: [i16; 2],
}

/// Which pictures replace the golden or the alternate one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Source {
    Keep,
    Last,
    /// The other one of the two.
    Other,
    Current,
}

/// Everything that is constant within a picture.
pub(crate) struct Header {
    pub key: bool,
    pub show: bool,
    pub bilinear: bool,
    /// Chroma vectors have whole samples.
    pub full_sample: bool,
    pub simple_filter: bool,
    /// Whether the loop filter is on at all.
    pub filter: bool,
    pub segmented: bool,
    pub update_map: bool,
    pub map_tree: [u8; 3],
    pub steps: [Steps; 4],
    // Filter levels by segment, reference and kind of mode.
    levels: [[[u8; 4]; 4]; 4],
    sharpness: u8,
    pub golden: Source,
    pub alternate: Source,
    pub refresh_last: bool,
    /// Whether vectors to a reference have the opposite direction.
    pub opposite: [bool; 4],
    /// Probability that a macroblock has coefficients, if some have not.
    pub skip: Option<u8>,
    pub intra: u8,
    pub last: u8,
    pub golden_reference: u8,
    pub probabilities: Probabilities,
    /// Position of the modes, in the partition behind the tag.
    pub modes: State,
    /// Bytes of the first partition and of those with coefficients.
    pub partitions: Vec<std::ops::Range<usize>>,
    /// Some of the data is missing.
    pub truncated: bool,
}

impl Header {
    pub fn read(tag: &Tag, data: &[u8], state: &mut Persistent) -> Self {
        let end = (tag.len + tag.first).min(data.len());
        let mut truncated = tag.len + tag.first > data.len();
        let bits = &mut Bits::new(&data[tag.len..end]);
        if tag.key {
            *state = Persistent::default();
            // Color space and whether samples need clamping. All decoders
            // ignore both.
            bits.number(2);
        }
        let segmented = bits.bit();
        let (mut update_map, mut map_tree) = (false, [255; 3]);
        if segmented {
            update_map = bits.bit();
            if bits.bit() {
                let absolute = bits.bit();
                let mut read = |n| [(); 4].map(|_| if bits.bit() { bits.signed(n) } else { 0 });
                state.segments = Segments {
                    absolute,
                    quantizers: read(7),
                    levels: read(6),
                };
            }
            if update_map {
                map_tree = map_tree.map(|p| if bits.bit() { bits.number(8) as u8 } else { p });
            }
        }
        let simple_filter = bits.bit();
        let level = bits.number(6) as i32;
        let sharpness = bits.number(3) as u8;
        let has_deltas = bits.bit();
        if has_deltas && bits.bit() {
            let deltas = [&mut state.reference_levels, &mut state.mode_levels];
            for delta in deltas.into_iter().flatten() {
                if bits.bit() {
                    *delta = bits.signed(6);
                }
            }
        }
        let count = 1 << bits.number(2);
        let quantizer = bits.number(7) as i32;
        let mut delta = || if bits.bit() { bits.signed(4) } else { 0 };
        let deltas = [(); 5].map(|_| delta());
        let steps = [0, 1, 2, 3].map(|segment| {
            let change = state.segments.quantizers[segment];
            steps(
                match (segmented, state.segments.absolute) {
                    (false, _) => quantizer,
                    (true, true) => change,
                    (true, false) => quantizer + change,
                },
                deltas,
            )
        });
        let levels = state.levels(level, segmented, has_deltas);

        let (mut golden, mut alternate) = (Source::Current, Source::Current);
        let mut opposite = [false; 4];
        if !tag.key {
            let refresh = [bits.bit(), bits.bit()];
            [golden, alternate] = refresh.map(|current| match current {
                true => Source::Current,
                false => match bits.number(2) {
                    1 => Source::Last,
                    2 => Source::Other,
                    _ => Source::Keep,
                },
            });
            opposite = [false, false, bits.bit(), bits.bit()];
        }
        let keep = bits.bit();
        let old = (!keep).then(|| state.probabilities.clone());
        let refresh_last = tag.key || bits.bit();
        let probabilities = &mut state.probabilities;
        let updates = COEFFICIENT_UPDATES.as_flattened().as_flattened();
        let values = probabilities.coefficients.as_flattened_mut();
        let values = values.as_flattened_mut().as_flattened_mut();
        for (value, &update) in values.iter_mut().zip(updates.as_flattened()) {
            if bits.read(update) {
                *value = bits.number(8) as u8;
            }
        }
        let skip = bits.bit().then(|| bits.number(8) as u8);
        let (mut intra, mut last, mut golden_reference) = (0, 0, 0);
        if !tag.key {
            [intra, last, golden_reference] = [(); 3].map(|_| bits.number(8) as u8);
            if bits.bit() {
                probabilities.luma = [(); 4].map(|_| bits.number(8) as u8);
            }
            if bits.bit() {
                probabilities.chroma = [(); 3].map(|_| bits.number(8) as u8);
            }
            let values = probabilities.vectors.as_flattened_mut();
            for (value, &update) in values.iter_mut().zip(VECTOR_UPDATES.as_flattened()) {
                if bits.read(update) {
                    *value = (bits.number(7) as u8 * 2).max(1);
                }
            }
        }
        truncated |= bits.is_exhausted();

        // The sizes of all partitions but the last come first.
        let mut partitions: Vec<_> = std::iter::once(tag.len..end).collect();
        let mut start = (end + 3 * (count - 1)).min(data.len());
        for i in 0..count {
            let size = match data[end..].as_chunks::<3>().0.get(i) {
                _ if i + 1 == count => data.len() - start,
                Some(&[a, b, c]) => u32::from_le_bytes([a, b, c, 0]) as usize,
                None => 0,
            };
            let end = start.saturating_add(size);
            truncated |= end > data.len();
            let end = end.min(data.len());
            partitions.push(start..end);
            start = end;
        }
        Self {
            key: tag.key,
            show: tag.show,
            bilinear: matches!(tag.version, 1..=3),
            full_sample: tag.version == 3,
            simple_filter,
            filter: level > 0,
            segmented,
            update_map,
            map_tree,
            steps,
            levels,
            sharpness,
            golden,
            alternate,
            refresh_last,
            opposite,
            skip,
            intra,
            last,
            golden_reference,
            modes: bits.suspend(),
            probabilities: match old {
                Some(old) => std::mem::replace(probabilities, old),
                None => probabilities.clone(),
            },
            partitions,
            truncated,
        }
    }

    /// The limits for the edges of macroblocks and of blocks. None without a
    /// filter.
    pub fn limits(&self, segment: u8, reference: u8, mode: usize) -> Option<[Limits; 2]> {
        let level = self.levels[usize::from(segment & 3)][usize::from(reference & 3)][mode & 3];
        if level == 0 {
            return None;
        }
        let shift = u32::from(self.sharpness > 0) + u32::from(self.sharpness > 4);
        let mut interior = level >> shift;
        if self.sharpness > 0 {
            interior = interior.min(9 - self.sharpness);
        }
        let interior = interior.max(1);
        let variance = match (level, self.key) {
            (40.., true) => 2,
            (40.., false) => 3,
            (20.., true) => 1,
            (20.., false) => 2,
            (15.., _) => 1,
            _ => 0,
        };
        Some([2, 0].map(|more| Limits {
            edge: 2 * (level + more) + interior,
            interior,
            variance,
        }))
    }
}

impl Persistent {
    fn levels(&self, level: i32, segmented: bool, has_deltas: bool) -> [[[u8; 4]; 4]; 4] {
        [0, 1, 2, 3].map(|segment| {
            let change = self.segments.levels[segment];
            let level = match (segmented, self.segments.absolute) {
                (false, _) => level,
                (true, true) => change,
                (true, false) => level + change,
            };
            let level = level.clamp(0, 63);
            [0, 1, 2, 3].map(|reference| {
                [0, 1, 2, 3].map(|mode| {
                    if !has_deltas {
                        return level as u8;
                    }
                    // Of the intra modes only that with blocks has a delta.
                    let delta = match (reference, mode) {
                        (0, 1..) => 0,
                        _ => self.mode_levels[mode],
                    };
                    let level = level + self.reference_levels[reference] + delta;
                    level.clamp(0, 63) as u8
                })
            })
        })
    }
}

fn steps(quantizer: i32, [luma_dc, second_dc, second_ac, dc, ac]: [i32; 5]) -> Steps {
    let quantizer = quantizer.clamp(0, 127);
    let at = |delta: i32| (quantizer + delta).clamp(0, 127) as usize;
    let second = i32::from(AC_STEPS[at(second_ac)]) * 155 / 100;
    Steps {
        luma: [DC_STEPS[at(luma_dc)], AC_STEPS[at(0)]],
        second: [DC_STEPS[at(second_dc)] * 2, second.max(8) as i16],
        chroma: [DC_STEPS[at(dc)].min(132), AC_STEPS[at(ac)]],
    }
}
