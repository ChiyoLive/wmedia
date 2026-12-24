//! Conversion from the encoder's Annex B representation to AVC samples.
use crate::{Error, Sps, nal::split_annex_b};
use wmedia_core::Bytes;

/// Framing for one progressive 8-bit 4:2:0 SPS and its PPS. Hardware encoders can use several PPS.
#[derive(Debug)]
pub struct AvcConfig {
    sps: Bytes,
    pps: Vec<Bytes>,
    info: Sps,
}

impl AvcConfig {
    /// Extract one SPS and up to 255 PPS in order. Reads the SPS and
    /// checks the framing. This does not parse the PPS or validate slice data.
    pub fn new(data: &[u8]) -> Result<Self, Error> {
        let units = split_annex_b(data)?;
        let [sps, pps @ ..] = units.as_slice() else {
            return Err(Error::InvalidNal);
        };
        let valid = |pps: &&[u8]| pps[0] & 31 == 8 && (2..=65535).contains(&pps.len());
        if !(1..=255).contains(&pps.len()) || !pps.iter().all(valid) || sps.len() > 65535 {
            return Err(Error::InvalidNal);
        }
        let info = Sps::read(sps)?;
        info.require_basic()?;
        Ok(Self {
            sps: Bytes::copy_from_slice(sps),
            pps: pps.iter().map(|p| Bytes::copy_from_slice(p)).collect(),
            info,
        })
    }

    /// Sequence parameter set.
    pub fn sps(&self) -> &Sps {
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
        if self.info.describes_format() {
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
    use crate::{ParameterSets, Pps};

    fn data(profile: u8) -> Vec<u8> {
        let sps = Sps {
            profile,
            ..Sps::default()
        };
        ParameterSets::new(sps, Pps::default())
            .unwrap()
            .data
            .to_vec()
    }

    #[test]
    fn high_profile_record_includes_format_and_bit_depth() {
        for (profile, extended) in [(66, false), (77, false), (100, true)] {
            let config = AvcConfig::new(&data(profile)).unwrap();
            assert_eq!(config.sps().profile, profile);
            assert_eq!(&config.record()[..4], &[1, profile, 0xc0, 10]);
            assert_eq!(config.record().ends_with(&[0xfd, 0xf8, 0xf8, 0]), extended);
        }
    }

    #[test]
    fn several_picture_parameter_sets_are_kept() {
        let mut data = data(66);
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
        let sets = data(66);
        let config = AvcConfig::new(&sets).unwrap();
        let mut access = sets.clone();
        assert_eq!(config.sample(&access, true), Err(Error::InvalidNal));
        access.extend_from_slice(&[0, 0, 1, 0x65, 0x80]);
        assert_eq!(
            config.sample(&access, true).unwrap().as_ref(),
            [0, 0, 0, 2, 0x65, 0x80]
        );
        assert_eq!(config.sample(&access, false), Err(Error::InvalidNal));
        access[sets.len() - 1] ^= 4;
        assert_eq!(config.sample(&access, true), Err(Error::InvalidNal));
    }
}
