//! The uncompressed header, clause 5.9 of the specification.
use crate::{Bits, Error, Grain, Motion, Sequence, Shape, Tiles, signed};
use std::sync::Arc;
use wmedia_core::Video;

/// References of a picture.
const REFERENCES: usize = 7;
/// Value of [Header::primary] without a reference.
pub const NO_PRIMARY: u8 = 7;
const ALL: u8 = 0xff;

/// What a header asks for.
#[derive(Clone, Debug, PartialEq)]
pub enum Frame {
    /// Show the picture in a reference slot again.
    Existing {
        /// The slot.
        slot: u8,
        /// The picture is a keyframe and replaces all slots.
        restart: bool,
    },
    /// A coded picture.
    Coded(Box<Header>),
}

/// Kind of a picture, with the numbers of the specification.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Kind {
    /// Keyframe.
    Key,
    /// With inter prediction.
    Inter,
    /// Without inter prediction, but not a keyframe.
    IntraOnly,
    /// With inter prediction, and a point to switch to another stream.
    Switch,
}

/// Settings of the loop filter.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LoopFilter {
    /// Strength for vertical and horizontal edges of luma and for both chroma
    /// planes, 0 to 63.
    pub levels: [u8; 4],
    /// Sharpness, 0 to 7.
    pub sharpness: u8,
    /// Whether the strength depends on reference and mode.
    pub deltas: bool,
    /// Whether this header changes the deltas.
    pub update: bool,
    /// Change for blocks with intra prediction and for each reference.
    pub references: [i8; 8],
    /// Change for the two groups of modes.
    pub modes: [i8; 2],
    /// Blocks can change the strength, by steps with this logarithm.
    pub block_step: Option<u8>,
    /// Blocks change the four levels separately.
    pub block_levels: bool,
}

impl Default for LoopFilter {
    fn default() -> Self {
        Self {
            levels: [0; 4],
            sharpness: 0,
            deltas: true,
            update: false,
            references: [1, 0, 0, 0, -1, 0, -1, -1],
            modes: [0; 2],
            block_step: None,
            block_levels: false,
        }
    }
}

/// Index of the quantizer and its changes for each kind of coefficient.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Quantizer {
    /// Base index.
    pub base: u8,
    /// For the DC coefficients of luma.
    pub luma_dc: i8,
    /// For the DC and AC coefficients of both chroma planes.
    pub chroma: [[i8; 2]; 2],
    /// Which matrix each plane uses, if any.
    pub matrices: Option<[u8; 3]>,
    /// Blocks can change the index, by steps with this logarithm.
    pub block_step: Option<u8>,
}

impl Quantizer {
    fn is_lossless(&self, base: i16) -> bool {
        base == 0 && self.luma_dc == 0 && self.chroma == [[0; 2]; 2]
    }
}

/// Up to eight groups of blocks with their own settings.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Segmentation {
    /// Whether the picture uses segments.
    pub enabled: bool,
    /// Whether the picture has a new map of the segments.
    pub update_map: bool,
    /// Whether the new map is predicted from the last one.
    pub temporal: bool,
    /// Whether this header changes the features.
    pub update_features: bool,
    /// For each segment the quantizer, four loop filters, the reference,
    /// skipping and global motion, if they are set.
    pub features: [[Option<i16>; 8]; 8],
}

/// Settings of the directional filter.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Cdef {
    /// Damping minus 3.
    pub damping: u8,
    /// Logarithm of the number of strengths.
    pub bits: u8,
    /// Primary strength and code of the secondary strength for luma and
    /// chroma.
    pub strengths: [[[u8; 2]; 8]; 2],
}

/// Settings of the restoration filter for one plane.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Restoration {
    /// Off, Wiener, self-guided or switchable, from 0 to 3.
    pub kind: u8,
    /// Logarithm of the size of its units.
    pub unit: u8,
}

const NO_RESTORATION: Restoration = Restoration { kind: 0, unit: 8 };

/// The header of a coded picture. The flags without a description have the
/// names of the specification.
#[derive(Clone, Debug, PartialEq)]
#[expect(missing_docs, reason = "names of the specification")]
pub struct Header {
    /// Kind of the picture.
    pub kind: Kind,
    /// The picture is shown at once.
    pub show: bool,
    /// The picture can be shown later.
    pub showable: bool,
    pub error_resilient_mode: bool,
    pub disable_cdf_update: bool,
    pub allow_screen_content_tools: bool,
    pub force_integer_mv: bool,
    /// Place in display order, modulo a power of two.
    pub order_hint: u8,
    /// The reference whose probabilities and other state the picture
    /// continues, or [NO_PRIMARY].
    pub primary: u8,
    /// The slots that the picture replaces, one bit for each.
    pub refresh: u8,
    /// Width and height of the finished picture.
    pub size: [u32; 2],
    /// The picture is coded with a width of 8 divided by this. From 8 to 16.
    pub superres: u8,
    pub allow_intrabc: bool,
    /// Slots of the references. Only valid for pictures with inter prediction.
    pub references: [u8; REFERENCES],
    pub allow_high_precision_mv: bool,
    /// Regular, smooth, sharp or bilinear, or 4 if each block chooses.
    pub filter: u8,
    pub is_motion_mode_switchable: bool,
    pub use_ref_frame_mvs: bool,
    pub disable_frame_end_update_cdf: bool,
    /// Tiles.
    pub tiles: Tiles,
    /// Quantizer.
    pub quantizer: Quantizer,
    /// Segments.
    pub segmentation: Segmentation,
    /// Loop filter.
    pub loop_filter: LoopFilter,
    /// Directional filter.
    pub cdef: Cdef,
    /// Restoration filter for each plane.
    pub restoration: [Restoration; 3],
    /// Only 4x4, largest, or each block chooses, from 0 to 2.
    pub transforms: u8,
    /// Blocks can have two references.
    pub reference_select: bool,
    pub skip_mode_present: bool,
    pub allow_warped_motion: bool,
    pub reduced_tx_set: bool,
    /// Motion against each reference.
    pub motion: [Motion; REFERENCES],
    /// Grain for display.
    pub grain: Option<Grain>,
}

impl Header {
    /// Whether the picture has no inter prediction.
    pub fn is_intra(&self) -> bool {
        matches!(self.kind, Kind::Key | Kind::IntraOnly)
    }

    /// Whether the picture replaces everything before it.
    pub fn is_restart(&self) -> bool {
        self.kind == Kind::Key && self.refresh == ALL
    }

    /// Size of the picture.
    pub fn size(&self) -> Option<Video> {
        let [width, height] = self.size;
        Video::new(width, height)
    }
}

// What later pictures inherit from a reference.
#[derive(Debug)]
struct Stored {
    size: [u32; 2],
    shape: Shape,
    key: bool,
    showable: bool,
    motion: [Motion; REFERENCES],
    loop_filter: LoopFilter,
    segmentation: Segmentation,
    grain: Option<Grain>,
}

/// Reads the headers of a stream and keeps what they inherit.
#[derive(Clone, Debug, Default)]
pub struct Headers {
    slots: [Option<Arc<Stored>>; 8],
    // Also known for pictures that are missing.
    hints: [u8; 8],
}

impl Headers {
    /// Forget everything.
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Read the next header, for a picture of these layers. Also returns the
    /// number of bytes that it has. After an error nothing has changed.
    pub fn read(
        &mut self,
        data: &[u8],
        sequence: &Sequence,
        layer: [u8; 2],
    ) -> Result<(Frame, usize), Error> {
        let mut next = self.clone();
        let mut bits = Bits::new(data);
        let frame = next.header(&mut bits, sequence, layer)?;
        *self = next;
        Ok((frame, bits.position().div_ceil(8)))
    }

    fn stored(&self, slot: u8) -> Result<&Arc<Stored>, Error> {
        let slot = &self.slots[usize::from(slot)];
        slot.as_ref().ok_or(Error::MissingReference)
    }

    fn existing(&mut self, bits: &mut Bits<'_>, sequence: &Sequence) -> Result<Frame, Error> {
        let slot = bits.bits(3)? as u8;
        bits.bits(sequence.presentation_bits.unwrap_or(0))?;
        if let Some([number, _]) = sequence.number_bits {
            bits.bits(number)?;
        }
        let stored = self.stored(slot)?;
        if !stored.showable {
            return Err(Error::Range);
        }
        let restart = stored.key;
        if restart {
            let stored = stored.clone();
            self.hints = [self.hints[usize::from(slot)]; 8];
            self.slots = std::array::from_fn(|_| Some(stored.clone()));
        }
        Ok(Frame::Existing { slot, restart })
    }

    fn header(
        &mut self,
        bits: &mut Bits<'_>,
        sequence: &Sequence,
        layer: [u8; 2],
    ) -> Result<Frame, Error> {
        let reduced = sequence.reduced;
        let hints = sequence.order_hint_bits;
        let mut kind = Kind::Key;
        let mut show = true;
        let mut showable = false;
        let mut error_resilient_mode = true;
        if !reduced {
            if bits.flag()? {
                return self.existing(bits, sequence);
            }
            kind = match bits.bits(2)? {
                0 => Kind::Key,
                1 => Kind::Inter,
                2 => Kind::IntraOnly,
                _ => Kind::Switch,
            };
            show = bits.flag()?;
            if show {
                bits.bits(sequence.presentation_bits.unwrap_or(0))?;
                showable = kind != Kind::Key;
            } else {
                showable = bits.flag()?;
            }
            error_resilient_mode =
                kind == Kind::Switch || kind == Kind::Key && show || bits.flag()?;
        }
        if kind == Kind::Key && show {
            self.clear();
        }
        let intra = matches!(kind, Kind::Key | Kind::IntraOnly);
        let disable_cdf_update = bits.flag()?;
        let allow_screen_content_tools = match sequence.screen_content {
            Some(value) => value,
            None => bits.flag()?,
        };
        let mut force_integer_mv = false;
        if allow_screen_content_tools {
            force_integer_mv = match sequence.integer_motion {
                Some(value) => value,
                None => bits.flag()?,
            };
        }
        force_integer_mv |= intra;
        if let Some([number, _]) = sequence.number_bits {
            bits.bits(number)?;
        }
        let own_size = kind == Kind::Switch || !reduced && bits.flag()?;
        let order_hint = bits.bits(hints)? as u8;
        let mut primary = NO_PRIMARY;
        if !intra && !error_resilient_mode {
            primary = bits.bits(3)? as u8;
        }
        if let Some(width) = sequence.removal_bits
            && bits.flag()?
        {
            for point in &sequence.points {
                if point.timed && point.has(layer) {
                    bits.bits(width)?;
                }
            }
        }
        let mut refresh = ALL;
        if kind != Kind::Switch && !(kind == Kind::Key && show) {
            refresh = bits.bits(8)? as u8;
        }
        if kind == Kind::IntraOnly && refresh == ALL {
            return Err(Error::Range);
        }
        if (!intra || refresh != ALL) && error_resilient_mode && hints > 0 {
            for (slot, last) in self.slots.iter_mut().zip(&mut self.hints) {
                let hint = bits.bits(hints)? as u8;
                if hint != *last {
                    (*slot, *last) = (None, hint);
                }
            }
        }
        let mut references = [0; REFERENCES];
        let mut allow_intrabc = false;
        let mut allow_high_precision_mv = false;
        let mut filter = 0;
        let mut is_motion_mode_switchable = false;
        let mut use_ref_frame_mvs = false;
        let (size, superres);
        if intra {
            (size, superres) = read_size(bits, sequence, own_size)?;
            allow_intrabc = allow_screen_content_tools && superres == 8 && bits.flag()?;
        } else {
            let short = hints > 0 && bits.flag()?;
            if short {
                let [last, golden] = [bits.bits(3)? as u8, bits.bits(3)? as u8];
                references = self.nearest(last, golden, order_hint, hints)?;
            }
            for reference in &mut references {
                if !short {
                    *reference = bits.bits(3)? as u8;
                }
                if let Some([_, difference]) = sequence.number_bits {
                    bits.bits(difference)?;
                }
            }
            (size, superres) = if own_size && !error_resilient_mode {
                self.size_from(bits, sequence, references)?
            } else {
                read_size(bits, sequence, own_size)?
            };
            allow_high_precision_mv = !force_integer_mv && bits.flag()?;
            filter = if bits.flag()? { 4 } else { bits.bits(2)? as u8 };
            is_motion_mode_switchable = bits.flag()?;
            use_ref_frame_mvs =
                !error_resilient_mode && sequence.enable_ref_frame_mvs && bits.flag()?;
            let width = coded_width(size[0], superres);
            for slot in references {
                let reference = self.stored(slot)?;
                let fits =
                    |size: u32, reference: u32| 2 * size >= reference && size <= 16 * reference;
                if reference.shape != sequence.shape
                    || !fits(width, reference.size[0])
                    || !fits(size[1], reference.size[1])
                {
                    return Err(Error::Range);
                }
            }
        }
        let disable_frame_end_update_cdf = reduced || disable_cdf_update || bits.flag()?;
        let last = match primary {
            NO_PRIMARY => None,
            index => Some(self.stored(references[usize::from(index)])?.clone()),
        };
        let width = coded_width(size[0], superres);
        let block = if sequence.use_128x128_superblock {
            128
        } else {
            64
        };
        let blocks = [width, size[1]].map(|side| side.div_ceil(block));
        let tiles = Tiles::read(bits, blocks, block == 128)?;
        let mut quantizer = read_quantizer(bits, sequence)?;
        let segmentation = read_segmentation(bits, last.as_ref().map(|l| &l.segmentation))?;
        if quantizer.base > 0 && bits.flag()? {
            quantizer.block_step = Some(bits.bits(2)? as u8);
        }
        let mut loop_filter = LoopFilter::default();
        if let Some(last) = &last {
            loop_filter.references = last.loop_filter.references;
            loop_filter.modes = last.loop_filter.modes;
        }
        if quantizer.block_step.is_some() && !allow_intrabc && bits.flag()? {
            loop_filter.block_step = Some(bits.bits(2)? as u8);
            loop_filter.block_levels = bits.flag()?;
        }
        let lossless = segmentation.features.iter().all(|features| {
            let base = i16::from(quantizer.base) + features[0].unwrap_or(0);
            quantizer.is_lossless(base.clamp(0, 255))
        });
        if lossless || allow_intrabc {
            loop_filter = LoopFilter {
                block_step: loop_filter.block_step,
                block_levels: loop_filter.block_levels,
                ..LoopFilter::default()
            };
        } else {
            read_loop_filter(bits, &mut loop_filter, sequence.shape.monochrome)?;
        }
        let mut cdef = Cdef::default();
        if !lossless && !allow_intrabc && sequence.enable_cdef {
            cdef = read_cdef(bits, sequence.shape.monochrome)?;
        }
        let mut restoration = [NO_RESTORATION; 3];
        if !(lossless && superres == 8) && !allow_intrabc && sequence.enable_restoration {
            restoration = read_restoration(bits, sequence)?;
        }
        let transforms = if lossless {
            0
        } else {
            1 + u8::from(bits.flag()?)
        };
        let reference_select = !intra && bits.flag()?;
        let skip_mode_present = reference_select
            && hints > 0
            && self.can_skip(references, order_hint, hints)
            && bits.flag()?;
        let allow_warped_motion =
            !intra && !error_resilient_mode && sequence.enable_warped_motion && bits.flag()?;
        let reduced_tx_set = bits.flag()?;
        let mut motion = [Motion::default(); REFERENCES];
        if !intra {
            let from = last.as_ref().map_or(motion, |last| last.motion);
            for (motion, from) in motion.iter_mut().zip(&from) {
                *motion = Motion::read(bits, from, allow_high_precision_mv)?;
            }
        }
        let mut grain = None;
        if sequence.film_grain_params_present && (show || showable) && bits.flag()? {
            let seed = bits.bits(16)? as u16;
            grain = if kind != Kind::Inter || bits.flag()? {
                Some(Grain::read(bits, sequence, seed)?)
            } else {
                let slot = bits.bits(3)? as u8;
                if !references.contains(&slot) {
                    return Err(Error::Range);
                }
                let grain = self.stored(slot)?.grain.clone();
                grain.map(|grain| Grain { seed, ..grain })
            };
        }
        let stored = Arc::new(Stored {
            size,
            shape: sequence.shape,
            key: kind == Kind::Key,
            showable,
            motion,
            loop_filter,
            segmentation,
            grain: grain.clone(),
        });
        for (at, (slot, hint)) in self.slots.iter_mut().zip(&mut self.hints).enumerate() {
            if refresh >> at & 1 != 0 {
                (*slot, *hint) = (Some(stored.clone()), order_hint);
            }
        }
        Ok(Frame::Coded(Box::new(Header {
            kind,
            show,
            showable,
            error_resilient_mode,
            disable_cdf_update,
            allow_screen_content_tools,
            force_integer_mv,
            order_hint,
            primary,
            refresh,
            size,
            superres,
            allow_intrabc,
            references,
            allow_high_precision_mv,
            filter,
            is_motion_mode_switchable,
            use_ref_frame_mvs,
            disable_frame_end_update_cdf,
            tiles,
            quantizer,
            segmentation,
            loop_filter,
            cdef,
            restoration,
            transforms,
            reference_select,
            skip_mode_present,
            allow_warped_motion,
            reduced_tx_set,
            motion,
            grain,
        })))
    }

    /// The size is that of a reference or a new one.
    fn size_from(
        &self,
        bits: &mut Bits<'_>,
        sequence: &Sequence,
        references: [u8; REFERENCES],
    ) -> Result<([u32; 2], u8), Error> {
        for slot in references {
            if bits.flag()? {
                return Ok((self.stored(slot)?.size, read_superres(bits, sequence)?));
            }
        }
        read_size(bits, sequence, true)
    }

    /// Choose the other references by their place in display order, clause
    /// 7.8 of the specification.
    fn nearest(
        &self,
        last: u8,
        golden: u8,
        current: u8,
        width: u8,
    ) -> Result<[u8; REFERENCES], Error> {
        let places = self.hints.map(|hint| distance(hint, current, width));
        let [last, golden] = [last, golden].map(usize::from);
        if places[last] >= 0 || places[golden] >= 0 {
            return Err(Error::Range);
        }
        let mut chosen = [Some(last), None, None, Some(golden), None, None, None];
        let mut free = [true; 8];
        (free[last], free[golden]) = (false, false);
        // The reference, whether it takes the latest picture instead of the
        // earliest, and whether that is one after the current picture.
        const STEPS: [(usize, bool, bool); 8] = [
            (6, true, true),
            (4, false, true),
            (5, false, true),
            (1, true, false),
            (2, true, false),
            (4, true, false),
            (5, true, false),
            (6, true, false),
        ];
        for (to, latest, after) in STEPS {
            if chosen[to].is_some() {
                continue;
            }
            for slot in 0..8 {
                if !free[slot] || (places[slot] >= 0) != after {
                    continue;
                }
                let better = chosen[to].is_none_or(|found: usize| match latest {
                    true => places[slot] >= places[found],
                    false => places[slot] < places[found],
                });
                if better {
                    chosen[to] = Some(slot);
                }
            }
            if let Some(slot) = chosen[to] {
                free[slot] = false;
            }
        }
        // The rest takes the earliest picture of all.
        let first = (0..8).min_by_key(|&slot| places[slot]).unwrap_or(0);
        Ok(chosen.map(|slot| slot.unwrap_or(first) as u8))
    }

    /// Whether the nearest references allow the skip mode, clause 5.9.22.
    fn can_skip(&self, references: [u8; REFERENCES], current: u8, width: u8) -> bool {
        let hints = references.map(|slot| self.hints[usize::from(slot)]);
        let places = hints.map(|hint| distance(hint, current, width));
        if places.iter().any(|&place| place > 0) {
            return places.iter().any(|&place| place < 0);
        }
        // Without a later picture, two different earlier ones are needed.
        let nearest = (0..REFERENCES)
            .filter(|&i| places[i] < 0)
            .max_by_key(|&i| places[i]);
        let before = |nearest: usize| {
            let behind = |hint: &u8| distance(*hint, hints[nearest], width) < 0;
            hints.iter().any(behind)
        };
        nearest.is_some_and(before)
    }
}

/// Difference of two places in display order that have this many bits.
fn distance(a: u8, b: u8, width: u8) -> i32 {
    let difference = i32::from(a) - i32::from(b);
    let sign = 1 << (width - 1);
    (difference & (sign - 1)) - (difference & sign)
}

fn coded_width(width: u32, superres: u8) -> u32 {
    let superres = u32::from(superres);
    (width * 8 + superres / 2) / superres
}

fn read_size(bits: &mut Bits<'_>, sequence: &Sequence, own: bool) -> Result<([u32; 2], u8), Error> {
    let mut size = sequence.largest;
    if own {
        for (side, (width, most)) in size
            .iter_mut()
            .zip(sequence.size_bits.into_iter().zip(sequence.largest))
        {
            *side = bits.bits(width)? + 1;
            if *side > most {
                return Err(Error::Range);
            }
        }
    }
    let superres = read_superres(bits, sequence)?;
    // The size for the display.
    if bits.flag()? {
        bits.bits(32)?;
    }
    Ok((size, superres))
}

fn read_superres(bits: &mut Bits<'_>, sequence: &Sequence) -> Result<u8, Error> {
    if sequence.superres && bits.flag()? {
        return Ok(bits.bits(3)? as u8 + 9);
    }
    Ok(8)
}

fn read_quantizer(bits: &mut Bits<'_>, sequence: &Sequence) -> Result<Quantizer, Error> {
    let mut quantizer = Quantizer {
        base: bits.bits(8)? as u8,
        luma_dc: delta(bits)?,
        ..Quantizer::default()
    };
    if !sequence.shape.monochrome {
        let separate = sequence.separate_chroma && bits.flag()?;
        let first = [delta(bits)?, delta(bits)?];
        let second = match separate {
            true => [delta(bits)?, delta(bits)?],
            false => first,
        };
        quantizer.chroma = [first, second];
    }
    if bits.flag()? {
        let [luma, first] = [bits.bits(4)? as u8, bits.bits(4)? as u8];
        let second = match sequence.separate_chroma {
            true => bits.bits(4)? as u8,
            false => first,
        };
        quantizer.matrices = Some([luma, first, second]);
    }
    Ok(quantizer)
}

fn delta(bits: &mut Bits<'_>) -> Result<i8, Error> {
    if !bits.flag()? {
        return Ok(0);
    }
    Ok(signed(bits, 7)? as i8)
}

fn read_segmentation(
    bits: &mut Bits<'_>,
    last: Option<&Segmentation>,
) -> Result<Segmentation, Error> {
    // Width and largest value of each feature. The first five have a sign.
    const FEATURES: [(u8, i16); 8] = [
        (8, 255),
        (6, 63),
        (6, 63),
        (6, 63),
        (6, 63),
        (3, 7),
        (0, 0),
        (0, 0),
    ];
    if !bits.flag()? {
        return Ok(Segmentation::default());
    }
    let mut segments = Segmentation {
        enabled: true,
        update_map: true,
        update_features: true,
        ..Segmentation::default()
    };
    if let Some(last) = last {
        segments.features = last.features;
        segments.update_map = bits.flag()?;
        segments.temporal = segments.update_map && bits.flag()?;
        segments.update_features = bits.flag()?;
    }
    if segments.update_features {
        for features in &mut segments.features {
            for (at, (feature, (width, most))) in features.iter_mut().zip(FEATURES).enumerate() {
                *feature = None;
                if bits.flag()? {
                    let value = match at < 5 {
                        true => signed(bits, width + 1)?,
                        false => bits.bits(width)? as i16,
                    };
                    *feature = Some(value.clamp(-most, most));
                }
            }
        }
    }
    Ok(segments)
}

fn read_loop_filter(
    bits: &mut Bits<'_>,
    filter: &mut LoopFilter,
    monochrome: bool,
) -> Result<(), Error> {
    let (luma, chroma) = filter.levels.split_at_mut(2);
    for level in &mut *luma {
        *level = bits.bits(6)? as u8;
    }
    if !monochrome && *luma != [0, 0] {
        for level in chroma {
            *level = bits.bits(6)? as u8;
        }
    }
    filter.sharpness = bits.bits(3)? as u8;
    filter.deltas = bits.flag()?;
    filter.update = filter.deltas && bits.flag()?;
    if filter.update {
        for delta in filter.references.iter_mut().chain(&mut filter.modes) {
            if bits.flag()? {
                *delta = signed(bits, 7)? as i8;
            }
        }
    }
    Ok(())
}

fn read_cdef(bits: &mut Bits<'_>, monochrome: bool) -> Result<Cdef, Error> {
    let mut cdef = Cdef {
        damping: bits.bits(2)? as u8,
        bits: bits.bits(2)? as u8,
        ..Cdef::default()
    };
    let planes = if monochrome { 1 } else { 2 };
    for at in 0..1 << cdef.bits {
        for strengths in &mut cdef.strengths[..planes] {
            strengths[at] = [bits.bits(4)? as u8, bits.bits(2)? as u8];
        }
    }
    Ok(cdef)
}

fn read_restoration(bits: &mut Bits<'_>, sequence: &Sequence) -> Result<[Restoration; 3], Error> {
    let shape = &sequence.shape;
    let mut planes = [NO_RESTORATION; 3];
    for plane in &mut planes[..if shape.monochrome { 1 } else { 3 }] {
        // Switchable has the first code, but the last number.
        plane.kind = [0, 3, 1, 2][bits.bits(2)? as usize];
    }
    if planes.iter().all(|plane| plane.kind == 0) {
        return Ok(planes);
    }
    let mut shift = u8::from(bits.flag()?);
    if sequence.use_128x128_superblock {
        shift += 1;
    } else if shift > 0 {
        shift += u8::from(bits.flag()?);
    }
    let chroma = planes[1..].iter().any(|plane| plane.kind != 0);
    let smaller = shape.subsampling == [true; 2] && chroma && bits.flag()?;
    let unit = 6 + shift;
    for (plane, smaller) in planes.iter_mut().zip([false, smaller, smaller]) {
        plane.unit = unit - u8::from(smaller);
    }
    Ok(planes)
}
