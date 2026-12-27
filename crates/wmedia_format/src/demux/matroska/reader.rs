// Element IDs adapted from matroska-demuxer 0.8.3, src/element_id.rs
// (MIT, see LICENSE-matroska-demuxer). Incremental walking is local.
//! Descend into the large masters. Only gather bounded, recognized leaves.
use super::{Error, MAX_CONFIG, MAX_SAMPLE, Result, ebml::Header};
use wmedia_core::Bytes;

pub(super) const EBML: u32 = 0x1a45dfa3;
const SEGMENT: u32 = 0x18538067;
pub(super) const INFO: u32 = 0x1549a966;
const TRACKS: u32 = 0x1654ae6b;
pub(super) const TRACK_ENTRY: u32 = 0xae;
pub(super) const CLUSTER: u32 = 0x1f43b675;
pub(super) const TIMESTAMP: u32 = 0xe7;
pub(super) const SIMPLE_BLOCK: u32 = 0xa3;
pub(super) const BLOCK_GROUP: u32 = 0xa0;
pub(super) const CUES: u32 = 0x1c53bb6b;
pub(super) const CUE_POINT: u32 = 0xbb;
pub(super) const SEEK_HEAD: u32 = 0x114d9b74;
const VOID: u32 = 0xec;
const CRC32: u32 = 0xbf;

fn segment_child(id: u32) -> bool {
    // Includes Attachments, Chapters and Tags. A global Void
    // or CRC-32 does not terminate an unknown-sized Cluster.
    matches!(
        id,
        INFO | TRACKS | CLUSTER | CUES | SEEK_HEAD | 0x1941a469 | 0x1043a770 | 0x1254c367
    )
}

#[derive(Default)]
struct PartialHeader {
    bytes: [u8; 12],
    used: usize,
}

impl PartialHeader {
    fn read(&mut self, data: &mut Bytes) -> Result<Option<Header>> {
        let probe = if self.used == 0 {
            data.as_ref()
        } else {
            let n = (self.bytes.len() - self.used).min(data.len());
            self.bytes[self.used..self.used + n].copy_from_slice(&data[..n]);
            &self.bytes[..self.used + n]
        };
        let header = match Header::parse(probe) {
            Err(Error::Truncated) => {
                // A truncated ID and size together occupy at most 11 bytes.
                if self.used == 0 {
                    self.bytes[..data.len()].copy_from_slice(data);
                }
                self.used += data.len();
                data.clear();
                return Ok(None);
            }
            other => other?,
        };
        let _ = data.split_to(header.len - self.used);
        self.used = 0;
        Ok(Some(header))
    }
}

struct Body {
    // An uninteresting element has no ID here. Skip even a multi-GB
    // attachment without allocating space proportional to its size.
    id: Option<u32>,
    end: u64,
    bytes: Vec<u8>,
}

#[derive(Default)]
pub(super) struct Reader {
    header: PartialHeader,
    body: Option<Body>,
    position: u64,
    seen_ebml: bool,
    pub segment: Option<u64>,
    pub segment_end: Option<u64>,
    pub first_cluster: Option<u64>,
    // Only Tracks, Cues and Cluster are streamed inside a Segment.
    master: Option<u32>,
    end: Option<u64>,
    pub timestamp: Option<u64>,
    seeking: bool,
}

impl Reader {
    pub fn seek(&mut self, position: u64) {
        *self = Self {
            position,
            seeking: true,
            seen_ebml: true,
            segment: self.segment,
            segment_end: self.segment_end,
            first_cluster: self.first_cluster,
            ..Self::default()
        };
    }

    pub fn finish(&self) -> Result<()> {
        if self.segment.is_none()
            || self.header.used != 0
            || self.body.is_some()
            || self.seeking
            || (self.master == Some(CLUSTER) && self.timestamp.is_none())
            || self.end.is_some_and(|end| self.position != end)
            || self.segment_end.is_some_and(|end| self.position != end)
        {
            return Err(Error::Truncated);
        }
        Ok(())
    }

    /// Yield at most one complete leaf. For a split leaf, each call
    /// resumes directly at the last byte consumed.
    pub fn next(&mut self, data: &mut Bytes) -> Result<Option<(u32, Bytes)>> {
        while !data.is_empty() {
            if self.body.is_none() {
                let Some(header) = self.header.read(data)? else {
                    break;
                };
                self.begin(header)?;
            }
            let Some(mut body) = self.body.take() else {
                continue;
            };
            let n = (body.end - self.position).min(data.len() as u64) as usize;
            let part = data.split_to(n);
            self.position += n as u64;
            if self.position < body.end {
                if body.id.is_some() {
                    body.bytes.extend_from_slice(&part);
                }
                self.body = Some(body);
                break;
            }
            if let Some(id) = body.id {
                let payload = if body.bytes.is_empty() {
                    part
                } else {
                    body.bytes.extend_from_slice(&part);
                    Bytes::from(body.bytes)
                };
                return Ok(Some((id, payload)));
            }
        }
        Ok(None)
    }

    fn begin(&mut self, header: Header) -> Result<()> {
        let id = header.id;
        if self.seeking && id != CLUSTER {
            return Err(Error::Invalid("CueClusterPosition"));
        }
        self.seeking = false;

        if self.end == Some(self.position)
            || (self.master == Some(CLUSTER) && self.end.is_none() && segment_child(id))
        {
            if self.master == Some(CLUSTER) && self.timestamp.is_none() {
                return Err(Error::Invalid("missing Cluster Timestamp"));
            }
            self.master = None;
            self.end = None;
        }
        let start = self
            .position
            .checked_add(header.len as u64)
            .ok_or(Error::Limit("element offset"))?;
        let end = header
            .size
            .map(|size| start.checked_add(size).ok_or(Error::Limit("element size")))
            .transpose()?;
        if self
            .end
            .or(self.segment_end)
            .is_some_and(|limit| end.unwrap_or(start) > limit)
        {
            return Err(Error::Invalid("Matroska element boundary"));
        }
        if id == CLUSTER {
            self.first_cluster.get_or_insert(self.position);
        }
        self.position = start;

        let limit = if self.segment.is_none() {
            match id {
                EBML if !self.seen_ebml => {
                    self.seen_ebml = true;
                    Some(MAX_CONFIG)
                }
                SEGMENT if self.seen_ebml => {
                    self.segment = Some(start);
                    self.segment_end = end;
                    return Ok(());
                }
                VOID | CRC32 => None,
                _ => return Err(Error::Invalid("Matroska header")),
            }
        } else {
            match (self.master, id) {
                (None, TRACKS | CUES | CLUSTER) => {
                    if id != CLUSTER && end.is_none() {
                        return Err(Error::Invalid("unknown master size"));
                    }
                    self.master = Some(id);
                    self.end = end;
                    self.timestamp = None;
                    return Ok(());
                }
                // It is only an aid, so a large one is no error.
                (None, SEEK_HEAD) if header.size.is_some_and(|n| n <= MAX_CONFIG as u64) => {
                    Some(MAX_CONFIG)
                }
                (None, INFO) | (Some(CUES), CUE_POINT) => Some(MAX_CONFIG),
                (Some(TRACKS), TRACK_ENTRY) => Some(2 * MAX_CONFIG),
                (Some(CLUSTER), TIMESTAMP) => Some(8),
                (Some(CLUSTER), SIMPLE_BLOCK | BLOCK_GROUP) => Some(MAX_SAMPLE),
                (_, SEGMENT | EBML) => {
                    return Err(Error::Unsupported("multiple Matroska segments"));
                }
                (_, TRACK_ENTRY | CUE_POINT | TIMESTAMP | SIMPLE_BLOCK | BLOCK_GROUP) => {
                    return Err(Error::Invalid("misplaced Matroska element"));
                }
                (Some(_), _) if segment_child(id) => {
                    return Err(Error::Invalid("nested segment element"));
                }
                _ => None,
            }
        };
        let end = end.ok_or(Error::Invalid("unknown element size"))?;
        if limit.is_some_and(|max| end - start > max as u64) {
            return Err(Error::Limit("Matroska element"));
        }
        self.body = Some(Body {
            id: limit.map(|_| id),
            end,
            bytes: Vec::new(),
        });
        Ok(())
    }
}
