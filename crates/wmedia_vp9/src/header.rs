//! The uncompressed header, clause 6.2 of the specification.
use crate::{Bits, Error, Feature};
use wmedia_core::{ColorTags, Video};

/// What a packet has for one picture.
#[derive(Clone, Debug, PartialEq)]
pub enum Frame {
    /// Show the picture in this reference slot again.
    Existing(u8),
    /// A coded picture.
    Coded(Box<Header>),
}

/// Size and format of the samples.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Shape {
    /// Width and height in samples.
    pub size: [u32; 2],
    /// Bits per sample.
    pub bit_depth: u8,
    /// Whether the chroma planes have half the width and height.
    pub subsampling: [bool; 2],
}

/// Interpolation filter, with the numbers of libvpx.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[repr(u8)]
pub enum Filter {
    /// The normal filter with eight taps.
    #[default]
    Regular,
    /// Smooth filter.
    Smooth,
    /// Sharp filter.
    Sharp,
    /// Bilinear filter.
    Bilinear,
    /// Each block chooses one.
    Switchable,
}

/// Settings of the loop filter.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct LoopFilter {
    /// Strength, 0 to 63. Zero turns the filter off.
    pub level: u8,
    /// Sharpness, 0 to 7.
    pub sharpness: u8,
    /// Whether the strength depends on reference and mode.
    pub deltas: bool,
    /// Whether this header changes the deltas.
    pub update: bool,
    /// Change for blocks with intra prediction and for each reference.
    pub references: [i8; 4],
    /// Change for the two groups of modes.
    pub modes: [i8; 2],
}

/// Index of the quantizer and its changes for each kind of coefficient.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Quantizer {
    /// Base index.
    pub base: u8,
    /// For the DC coefficients of luma.
    pub luma_dc: i8,
    /// For the DC coefficients of chroma.
    pub chroma_dc: i8,
    /// For the AC coefficients of chroma.
    pub chroma_ac: i8,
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
    /// Whether the features replace the settings of the picture instead of
    /// changing them.
    pub absolute: bool,
    /// Probabilities of the map.
    pub tree: [u8; 7],
    /// Probabilities of its prediction.
    pub prediction: [u8; 3],
    /// For each segment the quantizer, the loop filter, the reference and
    /// skipping, if they are set.
    pub features: [[Option<i16>; 4]; 8],
}

/// The uncompressed header of a coded picture.
#[derive(Clone, Debug, PartialEq)]
pub struct Header {
    /// Profile, 0 to 3.
    pub profile: u8,
    /// Size and format.
    pub shape: Shape,
    /// Matrix and range. The stream does not tell the rest.
    pub color: ColorTags,
    /// A keyframe.
    pub key: bool,
    /// The picture is meant to be shown.
    pub show: bool,
    /// The picture depends on no state of earlier ones.
    pub error_resilient: bool,
    /// Without inter prediction, but not a keyframe.
    pub intra_only: bool,
    /// Which stored probabilities to reset, 0 to 3.
    pub reset_context: u8,
    /// The slots that the picture replaces, one bit for each.
    pub refresh: u8,
    /// Slots of the three references. Only valid for pictures with inter
    /// prediction, as the next three fields.
    pub references: [u8; 3],
    /// Direction of each reference.
    pub sign_bias: [bool; 3],
    /// Motion vectors with eighth samples.
    pub high_precision: bool,
    /// Interpolation filter.
    pub filter: Filter,
    /// Whether to store the probabilities after this picture.
    pub refresh_context: bool,
    /// Whether the probabilities do not adapt to this picture.
    pub parallel: bool,
    /// The stored probabilities that the picture begins with, 0 to 3.
    pub context: u8,
    /// Loop filter.
    pub loop_filter: LoopFilter,
    /// Quantizer.
    pub quantizer: Quantizer,
    /// Segments.
    pub segmentation: Segmentation,
    /// Logarithm of the numbers of tile columns and rows.
    pub tiles: [u8; 2],
    /// Size of this header.
    pub bytes: u16,
    /// Size of the compressed header behind it.
    pub compressed_bytes: u16,
    /// Whether motion vectors are predicted from the last picture.
    pub previous_motion: bool,
}

impl Header {
    /// Whether the picture has no inter prediction.
    pub fn is_intra(&self) -> bool {
        self.key || self.intra_only
    }

    /// Whether the picture forgets the state of earlier ones.
    pub fn is_independent(&self) -> bool {
        self.is_intra() || self.error_resilient
    }

    /// Whether the picture also resets all stored probabilities, so nothing
    /// before it matters for later ones.
    pub fn resets_state(&self) -> bool {
        self.key || self.error_resilient || self.intra_only && self.reset_context == 3
    }

    /// Size of the picture.
    pub fn size(&self) -> Option<Video> {
        let [width, height] = self.shape.size;
        Video::new(width, height)
    }

    /// Reject what the decoders of this library do not implement.
    pub fn require_basic(&self) -> Result<(), Error> {
        if self.shape.subsampling != [true; 2] {
            return Err(Error::Unsupported(Feature::Chroma));
        }
        if self.shape.bit_depth > 10 {
            return Err(Error::Unsupported(Feature::BitDepth));
        }
        Ok(())
    }

    /// Whether all tiles have a size that fits into the picture.
    pub fn has_all_tiles(&self, frame: &[u8]) -> bool {
        let start = usize::from(self.bytes) + usize::from(self.compressed_bytes);
        let Some(mut data) = frame.get(start..) else {
            return false;
        };
        // The last tile fills the rest.
        for _ in 1..1u32 << (self.tiles[0] + self.tiles[1]) {
            let Some((size, rest)) = data.split_first_chunk::<4>() else {
                return false;
            };
            let Some(rest) = rest.get(u32::from_be_bytes(*size) as usize..) else {
                return false;
            };
            data = rest;
        }
        !data.is_empty()
    }
}

/// Whether a picture of one size can be predicted from one of another size.
pub fn valid_reference(size: [u32; 2], reference: [u32; 2]) -> bool {
    size.iter()
        .zip(reference)
        .all(|(&size, reference)| 2 * size >= reference && size <= 16 * reference)
}

const COLOR: ColorTags = ColorTags {
    primaries: 2,
    transfer: 2,
    matrix: 2,
    full_range: false,
};

/// Reads the headers of a stream and keeps what they inherit.
#[derive(Clone, Debug)]
pub struct Headers {
    /// The pictures in the reference slots.
    references: [Option<Shape>; 8],
    color: ColorTags,
    bit_depth: u8,
    subsampling: [bool; 2],
    loop_filter: LoopFilter,
    segmentation: Segmentation,
    last: Option<Last>,
}

/// The last coded picture.
#[derive(Clone, Copy, Debug)]
struct Last {
    size: [u32; 2],
    // It was shown and has motion vectors.
    motion: bool,
}

impl Default for Headers {
    fn default() -> Self {
        Self {
            references: [None; 8],
            color: COLOR,
            bit_depth: 8,
            subsampling: [true; 2],
            loop_filter: LoopFilter::default(),
            segmentation: Segmentation::default(),
            last: None,
        }
    }
}

impl Headers {
    /// Forget everything.
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Read the header of the next picture. After an error nothing has
    /// changed.
    pub fn read(&mut self, frame: &[u8]) -> Result<Frame, Error> {
        let mut next = self.clone();
        let frame = next.header(&mut Bits::new(frame), frame.len())?;
        *self = next;
        Ok(frame)
    }

    fn header(&mut self, bits: &mut Bits<'_>, length: usize) -> Result<Frame, Error> {
        if bits.bits(2)? != 2 {
            return Err(Error::Range);
        }
        let profile = u8::from(bits.flag()?) | u8::from(bits.flag()?) << 1;
        if profile == 3 && bits.flag()? {
            return Err(Error::Range);
        }
        if bits.flag()? {
            return Ok(Frame::Existing(bits.bits(3)? as u8));
        }
        let key = !bits.flag()?;
        let show = bits.flag()?;
        let error_resilient = bits.flag()?;
        let mut intra_only = false;
        let mut reset_context = 0;
        let mut refresh = 0xff;
        let mut references = [0; 3];
        let mut sign_bias = [false; 3];
        let mut high_precision = false;
        let mut filter = Filter::default();
        let size;
        if key {
            sync(bits)?;
            self.color(bits, profile)?;
            size = read_size(bits)?;
            skip_render_size(bits)?;
        } else {
            intra_only = !show && bits.flag()?;
            if !error_resilient {
                reset_context = bits.bits(2)? as u8;
            }
            if intra_only {
                sync(bits)?;
                if profile > 0 {
                    self.color(bits, profile)?;
                } else {
                    // The color stays that of the last keyframe.
                    (self.bit_depth, self.subsampling) = (8, [true; 2]);
                }
                refresh = bits.bits(8)? as u8;
                size = read_size(bits)?;
                skip_render_size(bits)?;
            } else {
                refresh = bits.bits(8)? as u8;
                for (slot, bias) in references.iter_mut().zip(&mut sign_bias) {
                    *slot = bits.bits(3)? as u8;
                    *bias = bits.flag()?;
                }
                size = self.size_from(bits, references)?;
                skip_render_size(bits)?;
                high_precision = bits.flag()?;
                filter = read_filter(bits)?;
            }
        }
        let shape = Shape {
            size,
            bit_depth: self.bit_depth,
            subsampling: self.subsampling,
        };
        let (refresh_context, parallel) = match error_resilient {
            true => (false, true),
            false => (bits.flag()?, bits.flag()?),
        };
        let mut context = bits.bits(2)? as u8;
        let intra = key || intra_only;
        if intra || error_resilient {
            // Resetting names a context, but these pictures use the first.
            if !(intra_only && reset_context == 2) {
                context = 0;
            }
            self.loop_filter = LoopFilter {
                references: [1, 0, -1, -1],
                ..LoopFilter::default()
            };
            self.segmentation = Segmentation::default();
        }
        read_loop_filter(bits, &mut self.loop_filter)?;
        let quantizer = Quantizer {
            base: bits.bits(8)? as u8,
            luma_dc: delta(bits)?,
            chroma_dc: delta(bits)?,
            chroma_ac: delta(bits)?,
        };
        read_segmentation(bits, &mut self.segmentation)?;
        let tiles = read_tiles(bits, size[0])?;
        let compressed_bytes = bits.bits(16)? as u16;
        let bytes = bits.position().div_ceil(8);
        if compressed_bytes == 0 {
            return Err(Error::Range);
        }
        if bytes + usize::from(compressed_bytes) >= length {
            return Err(Error::Truncated);
        }
        let last = self.last.replace(Last {
            size,
            motion: show && !intra,
        });
        for (slot, reference) in self.references.iter_mut().enumerate() {
            if refresh >> slot & 1 != 0 {
                *reference = Some(shape);
            }
        }
        Ok(Frame::Coded(Box::new(Header {
            profile,
            shape,
            color: self.color,
            key,
            show,
            error_resilient,
            intra_only,
            reset_context,
            refresh,
            references,
            sign_bias,
            high_precision,
            filter,
            refresh_context,
            parallel,
            context,
            loop_filter: self.loop_filter,
            quantizer,
            segmentation: self.segmentation,
            tiles,
            bytes: bytes as u16,
            compressed_bytes,
            previous_motion: !error_resilient
                && last.is_some_and(|last| last.motion && last.size == size),
        })))
    }

    fn color(&mut self, bits: &mut Bits<'_>, profile: u8) -> Result<(), Error> {
        self.bit_depth = match profile {
            0 | 1 => 8,
            _ => 10 + 2 * u8::from(bits.flag()?),
        };
        const RGB: u32 = 7;
        let space = bits.bits(3)?;
        // Numbers of ITU-T H.273.
        let matrix = match space {
            1 => 5,
            2 => 1,
            3 => 6,
            4 => 7,
            5 => 9,
            RGB => 0,
            _ => 2,
        };
        let other_chroma = profile % 2 == 1;
        let full_range = if space == RGB {
            if !other_chroma {
                return Err(Error::Range);
            }
            self.subsampling = [false; 2];
            true
        } else {
            let full = bits.flag()?;
            self.subsampling = match other_chroma {
                true => [bits.flag()?, bits.flag()?],
                false => [true; 2],
            };
            if other_chroma && self.subsampling == [true; 2] {
                return Err(Error::Range);
            }
            full
        };
        if other_chroma && bits.flag()? {
            return Err(Error::Range);
        }
        self.color = ColorTags {
            matrix,
            full_range,
            ..COLOR
        };
        Ok(())
    }

    /// The size is that of a reference or a new one.
    fn size_from(&self, bits: &mut Bits<'_>, slots: [u8; 3]) -> Result<[u32; 2], Error> {
        let shape = |slot: u8| self.references[usize::from(slot)].ok_or(Error::MissingReference);
        let shapes = [shape(slots[0])?, shape(slots[1])?, shape(slots[2])?];
        let mut size = None;
        for shape in shapes {
            if bits.flag()? {
                size = Some(shape.size);
                break;
            }
        }
        let size = match size {
            Some(size) => size,
            None => read_size(bits)?,
        };
        let same = |s: &Shape| s.bit_depth == self.bit_depth && s.subsampling == self.subsampling;
        if !shapes.iter().all(same) || !shapes.iter().any(|s| valid_reference(size, s.size)) {
            return Err(Error::Range);
        }
        Ok(size)
    }
}

fn sync(bits: &mut Bits<'_>) -> Result<(), Error> {
    if bits.bits(24)? != 0x49_8342 {
        return Err(Error::Range);
    }
    Ok(())
}

fn read_size(bits: &mut Bits<'_>) -> Result<[u32; 2], Error> {
    Ok([bits.bits(16)? + 1, bits.bits(16)? + 1])
}

fn skip_render_size(bits: &mut Bits<'_>) -> Result<(), Error> {
    if bits.flag()? {
        read_size(bits)?;
    }
    Ok(())
}

fn read_filter(bits: &mut Bits<'_>) -> Result<Filter, Error> {
    if bits.flag()? {
        return Ok(Filter::Switchable);
    }
    Ok(match bits.bits(2)? {
        0 => Filter::Smooth,
        1 => Filter::Regular,
        2 => Filter::Sharp,
        _ => Filter::Bilinear,
    })
}

/// A value of `width` bits and its sign.
fn signed(bits: &mut Bits<'_>, width: u8) -> Result<i16, Error> {
    let value = bits.bits(width)? as i16;
    Ok(if bits.flag()? { -value } else { value })
}

fn delta(bits: &mut Bits<'_>) -> Result<i8, Error> {
    if !bits.flag()? {
        return Ok(0);
    }
    Ok(signed(bits, 4)? as i8)
}

fn read_loop_filter(bits: &mut Bits<'_>, filter: &mut LoopFilter) -> Result<(), Error> {
    filter.level = bits.bits(6)? as u8;
    filter.sharpness = bits.bits(3)? as u8;
    filter.deltas = bits.flag()?;
    filter.update = filter.deltas && bits.flag()?;
    if filter.update {
        for delta in filter.references.iter_mut().chain(&mut filter.modes) {
            if bits.flag()? {
                *delta = signed(bits, 6)? as i8;
            }
        }
    }
    Ok(())
}

fn probability(bits: &mut Bits<'_>) -> Result<u8, Error> {
    Ok(if bits.flag()? {
        bits.bits(8)? as u8
    } else {
        255
    })
}

fn read_segmentation(bits: &mut Bits<'_>, segments: &mut Segmentation) -> Result<(), Error> {
    segments.enabled = bits.flag()?;
    (segments.update_map, segments.temporal) = (false, false);
    if !segments.enabled {
        return Ok(());
    }
    segments.update_map = bits.flag()?;
    if segments.update_map {
        for value in &mut segments.tree {
            *value = probability(bits)?;
        }
        segments.temporal = bits.flag()?;
        for value in &mut segments.prediction {
            *value = match segments.temporal {
                true => probability(bits)?,
                false => 255,
            };
        }
    }
    if bits.flag()? {
        segments.absolute = bits.flag()?;
        for features in &mut segments.features {
            // Width of the value, and whether it has a sign.
            for (feature, (width, sign)) in
                features
                    .iter_mut()
                    .zip([(8, true), (6, true), (2, false), (0, false)])
            {
                *feature = None;
                if bits.flag()? {
                    *feature = Some(match sign {
                        true => signed(bits, width)?,
                        false => bits.bits(width)? as i16,
                    });
                }
            }
        }
    }
    Ok(())
}

fn read_tiles(bits: &mut Bits<'_>, width: u32) -> Result<[u8; 2], Error> {
    // Tiles are 256 to 4096 samples wide.
    let blocks = width.div_ceil(64);
    let mut columns = 0;
    while 64 << columns < blocks {
        columns += 1;
    }
    let mut most = 1;
    while blocks >> most >= 4 {
        most += 1;
    }
    while columns < most - 1 && bits.flag()? {
        columns += 1;
    }
    let mut rows = u8::from(bits.flag()?);
    if rows > 0 {
        rows += u8::from(bits.flag()?);
    }
    Ok([columns, rows])
}
