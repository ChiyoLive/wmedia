//! Conversion from the encoder's Annex B representation to AVC samples.
use crate::{BaselineInfo, Error, nal::split_annex_b};
use wmedia_core::Bytes;

/// Validated framing for one progressive Baseline, Main or 8-bit 4:2:0 High
/// SPS and its PPS. Hardware encoders can use several PPS.
#[derive(Debug)]
pub struct AvcConfig {
    sps: Bytes,
    pps: Vec<Bytes>,
    info: BaselineInfo,
}

impl AvcConfig {
    /// Extract one SPS and up to 255 PPS in order. Validates SPS metadata and
    /// framing only. This does not parse the PPS or validate slice data.
    pub fn new(data: &[u8]) -> Result<Self, Error> {
        let units = split_annex_b(data)?;
        let [sps, pps @ ..] = units.as_slice() else {
            return Err(Error::InvalidNal);
        };
        let valid = |pps: &&[u8]| pps[0] & 31 == 8 && (2..=65535).contains(&pps.len());
        if !(1..=255).contains(&pps.len()) || !pps.iter().all(valid) || sps.len() > 65535 {
            return Err(Error::InvalidNal);
        }
        let info = BaselineInfo::read(sps)?;
        Ok(Self {
            sps: Bytes::copy_from_slice(sps),
            pps: pps.iter().map(|p| Bytes::copy_from_slice(p)).collect(),
            info,
        })
    }

    /// Probed stream metadata.
    pub fn info(&self) -> &BaselineInfo {
        &self.info
    }

    /// AVCDecoderConfigurationRecord with four-byte NAL lengths.
    pub fn record(&self) -> Bytes {
        let mut out = vec![1, self.sps[1], self.sps[2], self.sps[3], 255, 225];
        out.extend_from_slice(&(self.sps.len() as u16).to_be_bytes());
        out.extend_from_slice(&self.sps);
        out.push(self.pps.len() as u8);
        for pps in &self.pps {
            out.extend_from_slice(&(pps.len() as u16).to_be_bytes());
            out.extend_from_slice(pps);
        }
        if self.sps[1] == 100 {
            // 4:2:0, both bit depths 8, no SPS extensions.
            out.extend_from_slice(&[0xfd, 0xf8, 0xf8, 0]);
        }
        out.into()
    }

    /// Convert a complete access unit to avc1 framing. Remove matching
    /// parameter sets and require the declared random-access flag to match.
    pub fn sample(&self, data: &[u8], random_access: bool) -> Result<Bytes, Error> {
        let mut out = Vec::with_capacity(data.len());
        let mut picture = false;
        for unit in split_annex_b(data)? {
            match unit[0] & 31 {
                7 if unit == self.sps.as_ref() => continue,
                8 if self.pps.iter().any(|pps| unit == pps.as_ref()) => continue,
                1 | 5 if (unit[0] & 31 == 5) == random_access && unit.len() > 1 => picture = true,
                6 | 9 | 12 => (),
                _ => return Err(Error::InvalidNal),
            }
            let n = u32::try_from(unit.len()).map_err(|_| Error::Range)?;
            out.extend_from_slice(&n.to_be_bytes());
            out.extend_from_slice(unit);
        }
        if !picture {
            return Err(Error::InvalidNal);
        }
        Ok(out.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ParameterSets;
    use wmedia_core::{TimeBase, Video};

    #[test]
    fn high_profile_record_includes_format_and_bit_depth() {
        let size = Video {
            width: 1920.try_into().unwrap(),
            height: 1080.try_into().unwrap(),
        };
        let interval = TimeBase::new(1, 60).unwrap();
        let sets = ParameterSets::high(size, interval).unwrap();
        let config = AvcConfig::new(&sets.data).unwrap();
        assert_eq!(config.info().size, size);
        assert_eq!(config.info().interval, Some(interval));
        assert_eq!(&config.record()[..4], &[1, 100, 0, 42]);
        assert!(config.record().ends_with(&[0xfd, 0xf8, 0xf8, 0]));
    }

    #[test]
    fn several_picture_parameter_sets_are_kept() {
        let size = Video {
            width: 16.try_into().unwrap(),
            height: 16.try_into().unwrap(),
        };
        let sets = ParameterSets::baseline(size, TimeBase::new(1, 30).unwrap()).unwrap();
        let mut data = sets.data.to_vec();
        data.extend_from_slice(&[0, 0, 1, 0x68, 0x5a, 0xe3]);
        let record = AvcConfig::new(&data).unwrap().record();
        assert!(record.ends_with(&[0, 3, 0x68, 0x5a, 0xe3]));
        data.extend_from_slice(&[0, 0, 1, 0x65, 0x80]);
        let config = AvcConfig::new(&data[..data.len() - 5]).unwrap();
        let sample = config.sample(&data, true).unwrap();
        assert_eq!(sample.as_ref(), [0, 0, 0, 2, 0x65, 0x80]);
        assert!(AvcConfig::new(&data).is_err());
    }

    #[test]
    fn rejects_inconsistent_picture_and_parameter_sets() {
        let size = Video {
            width: 16.try_into().unwrap(),
            height: 16.try_into().unwrap(),
        };
        let sets = ParameterSets::baseline(size, TimeBase::new(1, 30).unwrap()).unwrap();
        let config = AvcConfig::new(&sets.data).unwrap();
        let mut access = sets.data.to_vec();
        assert_eq!(config.sample(&access, true), Err(Error::InvalidNal));
        access.extend_from_slice(&[0, 0, 1, 0x65, 0x80]);
        assert_eq!(
            config.sample(&access, true).unwrap().as_ref(),
            [0, 0, 0, 2, 0x65, 0x80]
        );
        assert_eq!(config.sample(&access, false), Err(Error::InvalidNal));
        access[sets.data.len() - 1] ^= 4;
        assert_eq!(config.sample(&access, true), Err(Error::InvalidNal));
    }
}
