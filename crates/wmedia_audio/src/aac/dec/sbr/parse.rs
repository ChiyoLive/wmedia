//! Syntax of the extension: grids, envelopes and noise levels.
use super::{
    bands::{MAX_ENVELOPE, MAX_NOISE, Tables},
    ps::Parameters,
    tables::*,
};
use crate::aac::{Error, dec::bits::Bits};

/// Time slots of a frame.
pub const SLOTS: usize = 16;
/// Most envelopes of a frame.
pub const MAX_ENVELOPES: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Header {
    pub coarse: bool,
    pub start: u8,
    pub stop: u8,
    pub crossover: u8,
    pub scale: u8,
    pub alternate: bool,
    pub noise_bands: u8,
    pub limiter_bands: u8,
    pub limiter_gains: u8,
    pub interpolate: bool,
    pub smooth: bool,
}

impl Default for Header {
    fn default() -> Self {
        Self {
            coarse: false,
            start: 0,
            stop: 0,
            crossover: 0,
            scale: 2,
            alternate: true,
            noise_bands: 2,
            limiter_bands: 2,
            limiter_gains: 2,
            interpolate: true,
            smooth: false,
        }
    }
}

impl Header {
    fn read(bits: &mut Bits) -> Self {
        let mut header = Self {
            coarse: bits.flag(),
            start: bits.get(4) as u8,
            stop: bits.get(4) as u8,
            crossover: bits.get(3) as u8,
            ..Self::default()
        };
        bits.skip(2);
        let (bands, limits) = (bits.flag(), bits.flag());
        if bands {
            header.scale = bits.get(2) as u8;
            header.alternate = bits.flag();
            header.noise_bands = bits.get(2) as u8;
        }
        if limits {
            header.limiter_bands = bits.get(2) as u8;
            header.limiter_gains = bits.get(2) as u8;
            header.interpolate = bits.flag();
            header.smooth = !bits.flag();
        }
        header
    }

    /// Whether the band tables stay the same.
    fn same_bands(&self, other: &Self) -> bool {
        let bands = |h: &Self| {
            let edges = (h.start, h.stop, h.crossover);
            (edges, h.scale, h.alternate, h.noise_bands)
        };
        bands(self) == bands(other)
    }
}

/// Division of a frame in time.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Grid {
    /// Start of each envelope and the end of the last.
    pub borders: [u8; MAX_ENVELOPES + 1],
    pub count: usize,
    /// Envelopes with high frequency resolution.
    pub fine: [bool; MAX_ENVELOPES],
    /// The envelope with an attack. It can be the first of the next frame.
    pub transient: Option<u8>,
    pub noise_borders: [u8; 3],
    pub noise_count: usize,
}

impl Grid {
    fn read(bits: &mut Bits) -> Result<Self, Error> {
        const POINTER_BITS: [u32; 7] = [1, 2, 2, 3, 3, 3, 3];
        let mut grid = Self::default();
        let kind = bits.get(2);
        if kind == 0 {
            grid.count = 1 << bits.get(2);
            if grid.count > 4 {
                return Err(Error::Damaged);
            }
            grid.fine = [bits.flag(); MAX_ENVELOPES];
            for i in 0..=grid.count {
                grid.borders[i] = (i * SLOTS / grid.count) as u8;
            }
            grid.set_noise_borders(grid.count / 2);
            return Ok(grid);
        }
        // The start or the end can be inside of the neighbor frame.
        let start = if kind >= 2 { bits.get(2) } else { 0 };
        let end = SLOTS as u32 + if kind & 1 != 0 { bits.get(2) } else { 0 };
        let leading = if kind >= 2 { bits.get(2) as usize } else { 0 };
        let trailing = if kind & 1 != 0 {
            bits.get(2) as usize
        } else {
            0
        };
        grid.count = 1 + leading + trailing;
        if grid.count > MAX_ENVELOPES {
            return Err(Error::Damaged);
        }
        let mut at = start;
        grid.borders[0] = at as u8;
        for border in &mut grid.borders[1..=leading] {
            at += 2 * bits.get(2) + 2;
            *border = at as u8;
        }
        at = end;
        grid.borders[grid.count] = at as u8;
        for border in grid.borders[1 + leading..grid.count].iter_mut().rev() {
            at = at.saturating_sub(2 * bits.get(2) + 2);
            *border = at as u8;
        }
        let borders = &grid.borders[..=grid.count];
        if borders.windows(2).any(|w| w[0] >= w[1]) {
            return Err(Error::Damaged);
        }
        let pointer = bits.get(POINTER_BITS[grid.count - 1]) as usize;
        if pointer > grid.count {
            return Err(Error::Damaged);
        }
        let last = grid.count - 1;

        let middle = if kind == 2 {
            grid.transient = (pointer > 1).then(|| pointer as u8 - 1);
            match pointer {
                0 => 1,
                1 => last,
                _ => pointer - 1,
            }
        } else {
            grid.transient = (pointer > 0).then(|| (grid.count + 1 - pointer) as u8);
            if pointer > 1 {
                grid.count + 1 - pointer
            } else {
                last
            }
        };
        for i in 0..grid.count {
            // With only a variable end, the resolutions are backwards.
            let i = if kind == 1 { last - i } else { i };
            grid.fine[i] = bits.flag();
        }
        grid.set_noise_borders(middle);
        Ok(grid)
    }

    fn set_noise_borders(&mut self, middle: usize) {
        let end = self.borders[self.count];
        self.noise_count = self.count.min(2);
        self.noise_borders = match self.noise_count {
            1 => [self.borders[0], end, 0],
            _ => [self.borders[0], self.borders[middle], end],
        };
    }
}

/// Everything for the high band of one channel in one frame.
#[derive(Clone, Default)]
pub struct Frame {
    pub grid: Grid,
    /// Strength of the inverse filter for each noise band.
    pub inverse: [u8; MAX_NOISE],
    /// Energy of each envelope band.
    pub envelopes: [Levels; MAX_ENVELOPES],
    /// Ratio of noise to sound for each noise band.
    pub noise: [[f32; MAX_NOISE]; 2],
    /// Bands with an added sine.
    pub sines: Sines,
}

#[derive(Clone, Copy)]
pub struct Levels(pub [f32; MAX_ENVELOPE]);
impl Default for Levels {
    fn default() -> Self {
        Self([0.; MAX_ENVELOPE])
    }
}

/// One bit for each envelope band of high resolution.
#[derive(Clone, Copy, Default, PartialEq)]
pub struct Sines(pub u64);

/// Values that the next ones are coded against.
#[derive(Clone)]
struct History {
    // At high resolution.
    envelope: [i32; MAX_ENVELOPE],
    noise: [i32; MAX_NOISE],
}

/// Raw values of one channel.
#[derive(Clone)]
struct Raw {
    // Envelopes with values of 1.5 dB or 3 dB.
    coarse: bool,
    // Coded against the last envelope and not against the band below.
    envelope_time: [bool; MAX_ENVELOPES],
    noise_time: [bool; 2],
    envelopes: [[i32; MAX_ENVELOPE]; MAX_ENVELOPES],
    noise: [[i32; MAX_NOISE]; 2],
    history: History,
}

impl Default for Raw {
    fn default() -> Self {
        Self {
            coarse: false,
            envelope_time: [false; MAX_ENVELOPES],
            noise_time: [false; 2],
            envelopes: [[0; MAX_ENVELOPE]; MAX_ENVELOPES],
            noise: [[0; MAX_NOISE]; 2],
            history: History {
                envelope: [0; MAX_ENVELOPE],
                noise: [0; MAX_NOISE],
            },
        }
    }
}

// Far beyond valid values, and small enough to calculate with.
const LIMIT: i32 = 1 << 10;

impl Raw {
    fn directions(&mut self, bits: &mut Bits, grid: &Grid) {
        self.envelope_time[..grid.count].fill_with(|| bits.flag());
        self.noise_time[..grid.noise_count].fill_with(|| bits.flag());
    }

    /// `pan` reads the balance of a coupled pair.
    fn read_envelopes(&mut self, bits: &mut Bits, grid: &Grid, tables: &Tables, pan: bool) {
        // Tables for time and frequency, and the offset of their symbols.
        let (time, frequency, offset) = match (pan, self.coarse) {
            (false, false) => (ENV_TIME, ENV_FREQ, 60),
            (false, true) => (ENV_TIME_COARSE, ENV_FREQ_COARSE, 31),
            (true, false) => (PAN_TIME, PAN_FREQ, 24),
            (true, true) => (PAN_TIME_COARSE, PAN_FREQ_COARSE, 12),
        };
        let first_bits = 7 - u32::from(self.coarse) - u32::from(pan);
        let step = 1 + i32::from(pan);
        let [low, high] = &tables.envelope;
        let previous = &mut self.history.envelope;
        for e in 0..grid.count {
            let bands = &tables.envelope[usize::from(grid.fine[e])];
            let mut below = 0;
            for (b, edge) in bands.windows(2).enumerate() {
                // Bands of high resolution inside of this one.
                let inside = if grid.fine[e] {
                    b..b + 1
                } else {
                    let single = 2 * low.len() - 1 - high.len();
                    let first = if b < single { b } else { 2 * b - single };
                    first..first + if b < single { 1 } else { 2 }
                };
                debug_assert!(high[inside.start] == edge[0] && high[inside.end] == edge[1]);
                let value = if self.envelope_time[e] {
                    previous[inside.start] + step * (bits.tree(time) - offset)
                } else if b == 0 {
                    step * bits.get(first_bits) as i32
                } else {
                    below + step * (bits.tree(frequency) - offset)
                };
                below = value.clamp(-LIMIT, LIMIT);
                self.envelopes[e][b] = below;
                previous[inside].fill(below);
            }
        }
    }

    fn read_noise(&mut self, bits: &mut Bits, grid: &Grid, tables: &Tables, pan: bool) {
        let (time, frequency, offset) = match pan {
            false => (NOISE_TIME, ENV_FREQ_COARSE, 31),
            true => (NOISE_PAN_TIME, PAN_FREQ_COARSE, 12),
        };
        let step = 1 + i32::from(pan);
        for n in 0..grid.noise_count {
            let mut below = 0;
            for b in 0..tables.noise.len() - 1 {
                let previous = &mut self.history.noise[b];
                let value = if self.noise_time[n] {
                    *previous + step * (bits.tree(time) - offset)
                } else if b == 0 {
                    step * bits.get(5) as i32
                } else {
                    below + step * (bits.tree(frequency) - offset)
                };
                below = value.clamp(-LIMIT, LIMIT);
                *previous = below;
                self.noise[n][b] = below;
            }
        }
    }
}

fn exp2(x: f32) -> f32 {
    // Valid energies are far inside of these limits.
    x.clamp(-60., 60.).exp2()
}

/// Turn the values of a single channel into energies.
fn dequantize(raw: &Raw, frame: &mut Frame) {
    let step = if raw.coarse { 1. } else { 0.5 };
    for (levels, raw) in frame.envelopes.iter_mut().zip(&raw.envelopes) {
        for (level, &e) in levels.0.iter_mut().zip(raw) {
            *level = 64. * exp2(e as f32 * step);
        }
    }
    for (levels, raw) in frame.noise.iter_mut().zip(&raw.noise) {
        for (level, &q) in levels.iter_mut().zip(raw) {
            *level = exp2((6 - q) as f32);
        }
    }
}

/// The same for a pair with a common level and a balance.
fn dequantize_pair(raw: &[Raw; 2], frames: &mut [Frame; 2]) {
    let step = if raw[0].coarse { 1. } else { 0.5 };
    let split = |sum: f32, balance: f32| [sum / (1. + exp2(balance)), sum / (1. + exp2(-balance))];
    let [left, right] = frames;
    for e in 0..MAX_ENVELOPES {
        for b in 0..MAX_ENVELOPE {
            let sum = 64. * exp2(raw[0].envelopes[e][b] as f32 * step + 1.);
            let balance = 12. - raw[1].envelopes[e][b] as f32 * step;
            [left.envelopes[e].0[b], right.envelopes[e].0[b]] = split(sum, balance);
        }
    }
    for n in 0..2 {
        for b in 0..MAX_NOISE {
            let sum = exp2((7 - raw[0].noise[n][b]) as f32);
            let balance = (12 - raw[1].noise[n][b]) as f32;
            [left.noise[n][b], right.noise[n][b]] = split(sum, balance);
        }
    }
}

/// Reads the extension of one element.
pub struct Syntax {
    // Sample rate of the extension.
    rate: u32,
    pair: bool,
    pub header: Header,
    pub tables: Option<Tables>,
    /// The tables are new, so that nothing from before fits.
    pub restart: bool,
    pub frames: [Frame; 2],
    raw: [Raw; 2],
    pub stereo: Option<Box<Parameters>>,
    /// The parameters are from the current frame.
    pub new_stereo: bool,
}

impl Syntax {
    pub fn new(rate: u32, pair: bool) -> Self {
        Self {
            rate,
            pair,
            header: Header::default(),
            tables: None,
            restart: false,
            frames: Default::default(),
            raw: Default::default(),
            stereo: None,
            new_stereo: false,
        }
    }

    /// Read the data of a frame. Returns `false` if it cannot be used,
    /// because there was no header yet.
    pub fn read(&mut self, bits: &mut Bits, with_crc: bool) -> Result<bool, Error> {
        if with_crc {
            bits.skip(10);
        }
        if bits.flag() {
            let header = Header::read(bits);
            let same = self.tables.is_some() && header.same_bands(&self.header);
            if !same || header.limiter_bands != self.header.limiter_bands {
                self.tables = None;
                self.tables = Some(Tables::new(&header, self.rate)?);
            }
            if !same {
                self.restart = true;
                self.raw = Default::default();
            }
            self.header = header;
        }
        // Taken out for the time of the call.
        let Some(tables) = self.tables.take() else {
            return Ok(false);
        };
        let result = match self.pair {
            false => self.read_single(bits, &tables),
            true => self.read_pair(bits, &tables),
        };
        self.tables = Some(tables);
        result?;
        if bits.over() {
            return Err(Error::Damaged);
        }
        Ok(true)
    }

    fn inverse(frame: &mut Frame, bits: &mut Bits, tables: &Tables) {
        frame.inverse[..tables.noise.len() - 1].fill_with(|| bits.get(2) as u8);
    }

    fn sines(frame: &mut Frame, bits: &mut Bits, tables: &Tables) {
        frame.sines = Sines::default();
        if bits.flag() {
            for b in 0..tables.envelope[1].len() - 1 {
                frame.sines.0 |= u64::from(bits.get(1)) << b;
            }
        }
    }

    /// The resolution of the header, except for a frame with a single
    /// envelope of fixed length.
    fn is_coarse(&self, fixed: bool, grid: &Grid) -> bool {
        self.header.coarse && !(fixed && grid.count == 1)
    }

    fn grid(&mut self, bits: &mut Bits, channel: usize) -> Result<(), Error> {
        let fixed = bits.clone().get(2) == 0;
        let grid = Grid::read(bits)?;
        self.raw[channel].coarse = self.is_coarse(fixed, &grid);
        self.frames[channel].grid = grid;
        Ok(())
    }

    fn read_single(&mut self, bits: &mut Bits, tables: &Tables) -> Result<(), Error> {
        if bits.flag() {
            bits.skip(4);
        }
        self.grid(bits, 0)?;
        let (raw, frame) = (&mut self.raw[0], &mut self.frames[0]);
        raw.directions(bits, &frame.grid);
        Self::inverse(frame, bits, tables);
        raw.read_envelopes(bits, &frame.grid, tables, false);
        raw.read_noise(bits, &frame.grid, tables, false);
        Self::sines(frame, bits, tables);
        dequantize(raw, frame);
        self.extended(bits)
    }

    fn read_pair(&mut self, bits: &mut Bits, tables: &Tables) -> Result<(), Error> {
        if bits.flag() {
            bits.skip(8);
        }
        let coupled = bits.flag();
        self.grid(bits, 0)?;
        if coupled {
            self.frames[1].grid = self.frames[0].grid;
            self.raw[1].coarse = self.raw[0].coarse;
        } else {
            self.grid(bits, 1)?;
        }
        let (raw, frames) = (&mut self.raw, &mut self.frames);
        for (raw, frame) in raw.iter_mut().zip(&*frames) {
            raw.directions(bits, &frame.grid);
        }
        Self::inverse(&mut frames[0], bits, tables);
        if coupled {
            frames[1].inverse = frames[0].inverse;
            for (c, (raw, frame)) in raw.iter_mut().zip(&*frames).enumerate() {
                raw.read_envelopes(bits, &frame.grid, tables, c == 1);
                raw.read_noise(bits, &frame.grid, tables, c == 1);
            }
            dequantize_pair(raw, frames);
        } else {
            Self::inverse(&mut frames[1], bits, tables);
            for (raw, frame) in raw.iter_mut().zip(&*frames) {
                raw.read_envelopes(bits, &frame.grid, tables, false);
            }
            for (raw, frame) in raw.iter_mut().zip(frames) {
                raw.read_noise(bits, &frame.grid, tables, false);
                dequantize(raw, frame);
            }
        }
        for frame in &mut self.frames {
            Self::sines(frame, bits, tables);
        }
        self.extended(bits)
    }

    /// Parametric stereo comes as an extension of the extension.
    fn extended(&mut self, bits: &mut Bits) -> Result<(), Error> {
        const PARAMETRIC_STEREO: u32 = 2;
        if !bits.flag() {
            return Ok(());
        }
        let mut count = bits.get(4) as usize;
        if count == 15 {
            count += bits.get(8) as usize;
        }
        let mut data = bits.split(8 * count);
        if !self.pair && data.left().is_some_and(|n| n > 7) && data.get(2) == PARAMETRIC_STEREO {
            self.stereo.get_or_insert_default().read(&mut data)?;
            self.new_stereo = true;
        }
        Ok(())
    }
}
