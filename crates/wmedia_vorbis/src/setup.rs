//! Parse and validate setup references in stream order (Vorbis I §4.2).
#![cfg_attr(not(feature = "vorbis_dec"), allow(dead_code))]
use super::{
    Bits, Error, Identification, Modes, Result,
    book::{Book, Budget},
};

pub(super) struct Setup {
    pub modes: Modes,
    pub books: Vec<Book>,
    pub floors: Vec<Floor>,
    pub residues: Vec<Residue>,
    pub mappings: Vec<Mapping>,
}

pub(super) struct Class {
    pub size: usize,
    pub bits: u32,
    pub master: Option<usize>,
    pub books: Vec<Option<usize>>,
}

pub(super) struct Floor {
    pub classes: Vec<Class>,
    pub parts: Vec<usize>,
    pub multiplier: usize,
    pub x: Vec<usize>,
    pub neighbors: Vec<(usize, usize)>,
    pub order: Vec<usize>,
}

pub(super) struct Residue {
    pub kind: u32,
    pub begin: usize,
    pub end: usize,
    pub size: usize,
    pub classbook: usize,
    pub passes: Vec<[Option<usize>; 8]>,
}

pub(super) struct Mapping {
    pub pairs: Vec<(usize, usize)>,
    pub mux: Vec<usize>,
    pub submaps: Vec<(usize, usize)>,
}

impl Floor {
    fn read(b: &mut Bits<'_>, books: usize) -> Result<Self> {
        match b.get(16)? {
            1 => {}
            0 => return Err(Error::Unsupported("Vorbis floor 0")),
            _ => return Err(Error::Invalid),
        }
        let mut parts = Vec::new();
        for _ in 0..b.get(5)? {
            parts.push(b.get(4)? as usize);
        }
        let mut classes = Vec::new();
        for _ in 0..parts.iter().max().map_or(0, |i| i + 1) {
            let size = b.get(3)? as usize + 1;
            let bits = b.get(2)?;
            let master = if bits > 0 {
                Some(b.index(8, books)?)
            } else {
                None
            };
            let mut sub = Vec::new();
            for _ in 0..(1 << bits) {
                sub.push(b.index(8, books + 1)?.checked_sub(1));
            }
            classes.push(Class {
                size,
                bits,
                master,
                books: sub,
            });
        }
        let multiplier = b.get(2)? as usize + 1;
        let bits = b.get(4)?;
        let mut x = vec![0, 1usize << bits];
        let mut neighbors = Vec::new();
        for &i in &parts {
            for _ in 0..classes[i].size {
                if x.len() == 65 {
                    return Err(Error::Invalid);
                }
                let value = b.get(bits)? as usize;
                let (mut lo, mut hi) = (0, 1);
                for (j, &v) in x.iter().enumerate() {
                    if v == value {
                        return Err(Error::Invalid);
                    }
                    if v < value && v > x[lo] {
                        lo = j;
                    }
                    if v > value && v < x[hi] {
                        hi = j;
                    }
                }
                neighbors.push((lo, hi));
                x.push(value);
            }
        }
        let mut order: Vec<_> = (0..x.len()).collect();
        order.sort_unstable_by_key(|&i| x[i]);
        Ok(Self {
            classes,
            parts,
            multiplier,
            x,
            neighbors,
            order,
        })
    }
}

impl Residue {
    fn read(b: &mut Bits<'_>, books: &[Book]) -> Result<Self> {
        let kind = b.get(16)?;
        if kind > 2 {
            return Err(Error::Invalid);
        }
        let begin = b.get(24)? as usize;
        let end = b.get(24)? as usize;
        let size = b.get(24)? as usize + 1;
        if begin > end {
            return Err(Error::Invalid);
        }
        let classes = b.get(6)? as usize + 1;
        let classbook = b.index(8, books.len())?;
        let mut masks = Vec::new();
        for _ in 0..classes {
            let low = b.get(3)?;
            let high = if b.bit()? { b.get(5)? } else { 0 };
            masks.push(low | (high << 3));
        }
        let mut passes = vec![[None; 8]; classes];
        for (row, mask) in passes.iter_mut().zip(masks) {
            for (bit, slot) in row.iter_mut().enumerate() {
                if mask & (1 << bit) != 0 {
                    let i = b.index(8, books.len())?;
                    if books[i].lookup.is_none() {
                        return Err(Error::Invalid);
                    }
                    *slot = Some(i);
                }
            }
        }
        Ok(Self {
            kind,
            begin,
            end,
            size,
            classbook,
            passes,
        })
    }
}

impl Mapping {
    fn read(b: &mut Bits<'_>, channels: usize, floors: usize, residues: usize) -> Result<Self> {
        if b.get(16)? != 0 {
            return Err(Error::Invalid);
        }
        let count = if b.bit()? { b.get(4)? as usize + 1 } else { 1 };
        let mut pairs = Vec::new();
        if b.bit()? {
            if channels < 2 {
                return Err(Error::Invalid);
            }
            for _ in 0..=b.get(8)? {
                let mag = b.index(1, channels)?;
                let angle = b.index(1, channels)?;
                if mag == angle {
                    return Err(Error::Invalid);
                }
                pairs.push((mag, angle));
            }
        }
        if b.get(2)? != 0 {
            return Err(Error::Invalid);
        }
        let mut mux = vec![0; channels];
        if count > 1 {
            for i in &mut mux {
                *i = b.index(4, count)?;
            }
        }
        let mut submaps = Vec::new();
        for _ in 0..count {
            b.get(8)?;
            submaps.push((b.index(8, floors)?, b.index(8, residues)?));
        }
        Ok(Self {
            pairs,
            mux,
            submaps,
        })
    }
}

impl Setup {
    pub fn read(init: &[u8]) -> Result<Self> {
        if init.len() > (1 << 20) + 30 {
            return Err(Error::Limit("Vorbis setup"));
        }
        let (ident, setup) = init.split_at_checked(30).ok_or(Error::Truncated)?;
        let id = Identification::read(ident)?;
        let mut b = Bits::new(setup.strip_prefix(b"\x05vorbis").ok_or(Error::Invalid)?);
        let mut budget = Budget::default();
        let mut books = Vec::new();
        for _ in 0..=b.get(8)? {
            books.push(Book::read(&mut b, &mut budget)?);
        }
        for _ in 0..=b.get(6)? {
            if b.get(16)? != 0 {
                return Err(Error::Invalid);
            }
        }
        let mut floors = Vec::new();
        for _ in 0..=b.get(6)? {
            floors.push(Floor::read(&mut b, books.len())?);
        }
        let mut residues = Vec::new();
        for _ in 0..=b.get(6)? {
            residues.push(Residue::read(&mut b, &books)?);
        }
        let mut mappings = Vec::new();
        for _ in 0..=b.get(6)? {
            mappings.push(Mapping::read(
                &mut b,
                id.media.channels.get() as usize,
                floors.len(),
                residues.len(),
            )?);
        }
        let mut modes = Vec::new();
        for _ in 0..=b.get(6)? {
            let long = b.bit()?;
            if b.get(32)? != 0 {
                return Err(Error::Invalid);
            }
            modes.push((long, b.index(8, mappings.len())?));
        }
        if !b.bit()? {
            return Err(Error::Invalid);
        }
        Ok(Self {
            modes: Modes { id, modes },
            books,
            floors,
            residues,
            mappings,
        })
    }
}
