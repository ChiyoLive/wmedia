// Adapted from mpeg2 0.1.0, src/ts/demux/psi.rs (MIT). See LICENSE-mpeg2.
//! Program-specific information (ITU-T H.222.0, clauses 2.4.4.2–2.4.4.9).

use super::{Program, Stream};
use core::fmt;

const MAX_PROGRAMS: usize = 256;
const MAX_STREAMS: usize = 64;

/// An error in a PAT or PMT. Previously completed tables remain usable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PsiError {
    /// A payload unit start did not point to a section within the payload.
    InvalidPointer,
    /// The section cannot fit the PAT/PMT syntax or exceeds 1,024 bytes.
    InvalidLength,
    /// An unexpected table, field value or invalid reserved bits.
    InvalidSyntax,
    /// The MPEG-2 CRC over the section was nonzero.
    InvalidCrc,
    /// A descriptor or its enclosing loop exceeded its declared bounds.
    InvalidDescriptor,
    /// Conflicting section data, program numbers or elementary PIDs.
    Conflict,
    /// The PAT would exceed the limit of 256 programs.
    TooManyPrograms,
    /// The PMT would exceed the limit of 64 elementary streams.
    TooManyStreams,
    /// A new section or end of input interrupted an incomplete section or table.
    Incomplete,
}

impl fmt::Display for PsiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidPointer => "invalid PSI pointer",
            Self::InvalidLength => "invalid PSI section length",
            Self::InvalidSyntax => "invalid PSI syntax",
            Self::InvalidCrc => "invalid PSI CRC",
            Self::InvalidDescriptor => "invalid PSI descriptor length",
            Self::Conflict => "conflicting PSI entries",
            Self::TooManyPrograms => "more than 256 programs",
            Self::TooManyStreams => "more than 64 elementary streams",
            Self::Incomplete => "incomplete PSI section or table",
        })
    }
}

impl core::error::Error for PsiError {}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Table {
    Pat {
        transport_stream_id: u16,
        version: u8,
        programs: Vec<Program>,
    },
    Pmt {
        program: u16,
        version: u8,
        pcr_pid: Option<u16>,
        streams: Vec<Stream>,
    },
}

/// One assembler per PSI PID. Only PAT and the selected program's PMT
/// are needed. Both have a section_length limit of 1021 bytes.
pub(super) struct Psi {
    partial: Vec<u8>,
    tables: Tables,
}

impl Psi {
    pub(super) fn pat() -> Self {
        Self {
            partial: Vec::new(),
            tables: Tables::default(),
        }
    }

    pub(super) fn pmt(program: u16, pid: u16) -> Self {
        let mut psi = Self::pat();
        psi.tables.program = Some(Program {
            number: program,
            pmt_pid: pid,
        });
        psi
    }

    pub(super) fn reset(&mut self) {
        self.partial.clear();
        self.tables.pending = None;
        self.tables.applied = None;
    }

    pub(super) fn finish(&mut self) -> Result<(), PsiError> {
        let complete = self.partial.is_empty() && self.tables.pending.is_none();
        self.reset();
        if complete {
            Ok(())
        } else {
            Err(PsiError::Incomplete)
        }
    }

    pub(super) fn push(
        &mut self,
        start: bool,
        mut payload: &[u8],
        mut emit: impl FnMut(Result<Table, PsiError>),
    ) {
        // Only a pointer field can introduce a new section. Without one,
        // continuation bytes after joining mid-stream must be ignored.
        if !start {
            if !self.partial.is_empty() {
                self.append(&mut payload, &mut emit);
            }
            return;
        }
        let Some((mut prefix, mut next)) = payload.split_first().and_then(|(&pointer, rest)| {
            let at = usize::from(pointer);
            (at < rest.len()).then(|| rest.split_at(at))
        }) else {
            self.partial.clear();
            emit(Err(PsiError::InvalidPointer));
            return;
        };

        // The prefix may complete the preceding section, followed by stuffing.
        if !self.partial.is_empty() {
            self.append(&mut prefix, &mut emit);
            if !self.partial.is_empty() {
                self.partial.clear();
                emit(Err(PsiError::Incomplete));
            }
        }
        while !next.is_empty() && next[0] != 0xff {
            if !self.append(&mut next, &mut emit) {
                break;
            }
        }
    }

    // Consume no more than one section. Continue only at a known boundary.
    fn append(
        &mut self,
        input: &mut &[u8],
        emit: &mut impl FnMut(Result<Table, PsiError>),
    ) -> bool {
        let section = &mut self.partial;
        if section.len() < 3 {
            copy_until(section, input, 3);
            if section.len() < 3 {
                return false;
            }
        }
        let length = usize::from(word(&section[1..]) & 0x0fff);
        if !(9..=1021).contains(&length) {
            section.clear();
            emit(Err(PsiError::InvalidLength));
            return false;
        }
        copy_until(section, input, 3 + length);
        if section.len() < 3 + length {
            return false;
        }
        let update = self.tables.insert(section);
        section.clear();
        if let Some(result) = update.transpose() {
            emit(result);
        }
        true
    }
}

fn copy_until(dest: &mut Vec<u8>, input: &mut &[u8], end: usize) {
    let count = (end - dest.len()).min(input.len());
    let (part, rest) = input.split_at(count);
    dest.extend_from_slice(part);
    *input = rest;
}

#[derive(Default)]
struct Tables {
    program: Option<Program>,
    applied: Option<(u16, u8)>,
    pending: Option<Pat>,
}

impl Tables {
    fn insert(&mut self, section: &[u8]) -> Result<Option<Table>, PsiError> {
        // At least three header bytes, five syntax bytes and a four-byte CRC.
        let id = word(&section[3..]);
        let version = (section[5] >> 1) & 31;
        let number = section[6];
        let last = section[7];
        let expected = if self.program.is_some() { 2 } else { 0 };
        if section[0] != expected
            || section[1] & 0xf0 != 0xb0
            || section[5] & 0xc0 != 0xc0
            || number > last
        {
            return Err(PsiError::InvalidSyntax);
        }
        if crc(section) != 0 {
            return Err(PsiError::InvalidCrc);
        }
        if section[5] & 1 == 0
            || self.program.is_some_and(|program| id != program.number)
            || self.applied == Some((id, version))
        {
            return Ok(None);
        }
        let body = &section[8..section.len() - 4];
        let table = if let Some(selected) = self.program {
            // H.222.0 §2.4.4.9: one complete program definition per section.
            if last != 0 || id == 0 {
                return Err(PsiError::InvalidSyntax);
            }
            parse_pmt(selected, version, body)?
        } else {
            let (entries, trailing) = body.as_chunks::<4>();
            if !trailing.is_empty() {
                return Err(PsiError::InvalidLength);
            }
            let mut programs = Vec::new();
            for entry in entries {
                let number = word(entry);
                let pmt_pid = stream_pid(&entry[2..])?;
                if number != 0 {
                    programs.push(Program { number, pmt_pid });
                }
            }
            let key = (id, version);
            if self.pending.as_ref().is_some_and(|pat| pat.key != key) {
                self.pending = None;
            }
            let pat = self.pending.get_or_insert_with(|| Pat {
                key,
                sections: vec![None; usize::from(last) + 1],
                count: 0,
            });
            if pat.sections.len() != usize::from(last) + 1 {
                return Err(PsiError::Conflict);
            }
            let slot = &mut pat.sections[usize::from(number)];
            if let Some(previous) = slot {
                return if *previous == programs {
                    Ok(None)
                } else {
                    Err(PsiError::Conflict)
                };
            }
            if pat.count + programs.len() > MAX_PROGRAMS {
                self.pending = None;
                return Err(PsiError::TooManyPrograms);
            }
            pat.count += programs.len();
            *slot = Some(programs);
            if pat.sections.iter().any(Option::is_none) {
                return Ok(None);
            }

            let mut programs = Vec::<Program>::with_capacity(pat.count);
            for item in pat.sections.iter_mut().filter_map(Option::take).flatten() {
                if programs.iter().any(|p| p.number == item.number) {
                    self.pending = None;
                    return Err(PsiError::Conflict);
                }
                programs.push(item);
            }
            self.pending = None;
            Table::Pat {
                transport_stream_id: id,
                version,
                programs,
            }
        };
        self.applied = Some((id, version));
        Ok(Some(table))
    }
}

struct Pat {
    key: (u16, u8),
    sections: Vec<Option<Vec<Program>>>,
    count: usize,
}

fn parse_pmt(program: Program, version: u8, body: &[u8]) -> Result<Table, PsiError> {
    let (header, mut rest) = body
        .split_first_chunk::<4>()
        .ok_or(PsiError::InvalidLength)?;
    if header[0] & 0xe0 != 0xe0 {
        return Err(PsiError::InvalidSyntax);
    }
    let pcr_pid = word(header) & 0x1fff;
    if (3..=15).contains(&pcr_pid) {
        return Err(PsiError::InvalidSyntax);
    }
    read_descriptors(&header[2..], &mut rest)?;
    let mut streams = Vec::<Stream>::new();
    while !rest.is_empty() {
        let (entry, tail) = rest
            .split_first_chunk::<5>()
            .ok_or(PsiError::InvalidLength)?;
        let pid = stream_pid(&entry[1..])?;
        if streams.len() >= MAX_STREAMS {
            return Err(PsiError::TooManyStreams);
        }
        if pid == program.pmt_pid || streams.iter().any(|s| s.pid == pid) {
            return Err(PsiError::Conflict);
        }
        rest = tail;
        let descriptors = read_descriptors(&entry[3..], &mut rest)?;
        streams.push(Stream {
            pid,
            stream_type: entry[0],
            descriptors: descriptors.to_vec(),
        });
    }
    Ok(Table::Pmt {
        program: program.number,
        version,
        pcr_pid: (pcr_pid != 0x1fff).then_some(pcr_pid),
        streams,
    })
}

fn read_descriptors<'a>(length: &[u8], input: &mut &'a [u8]) -> Result<&'a [u8], PsiError> {
    if length[0] & 0xf0 != 0xf0 {
        return Err(PsiError::InvalidSyntax);
    }
    let size = usize::from(word(length) & 0x0fff);
    let descriptors = input.split_off(..size).ok_or(PsiError::InvalidDescriptor)?;
    let mut rest = descriptors;
    while !rest.is_empty() {
        let ([_, len], tail) = rest
            .split_first_chunk::<2>()
            .ok_or(PsiError::InvalidDescriptor)?;
        rest = tail
            .get(usize::from(*len)..)
            .ok_or(PsiError::InvalidDescriptor)?;
    }
    Ok(descriptors)
}

fn stream_pid(bytes: &[u8]) -> Result<u16, PsiError> {
    let pid = word(bytes) & 0x1fff;
    if bytes[0] & 0xe0 != 0xe0 || !(0x10..=0x1ffe).contains(&pid) {
        return Err(PsiError::InvalidSyntax);
    }
    Ok(pid)
}

fn word(bytes: &[u8]) -> u16 {
    u16::from_be_bytes([bytes[0], bytes[1]])
}

// CRC-32/MPEG-2, non-reflected, initial all ones, no final XOR (H.222.0, Annex A).
fn crc(bytes: &[u8]) -> u32 {
    let mut crc = u32::MAX;
    for &byte in bytes {
        crc ^= u32::from(byte) << 24;
        for _ in 0..8 {
            crc = (crc << 1) ^ if crc >> 31 == 0 { 0 } else { 0x04c11db7 };
        }
    }
    crc
}

#[cfg(test)]
mod tests;
