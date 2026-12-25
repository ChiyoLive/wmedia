//! Parameter sets that a received stream has transmitted so far.
use crate::{Error, Pps, Sps};
use std::sync::Arc;

struct StoredPps {
    // Its syntax depends on the sequence parameter set, which can arrive or
    // change later.
    unit: Vec<u8>,
    pps: Result<Arc<Pps>, Error>,
}

/// Sequence and picture parameter sets by ID, as slices refer to them.
///
/// A set that cannot be read is an error only for the slices that use it.
#[derive(Default)]
pub struct ParameterStore {
    sps: [Option<Result<Arc<Sps>, Error>>; 32],
    pps: Vec<Option<StoredPps>>,
}

impl ParameterStore {
    /// Store one NAL unit without its start code. Returns whether it is a
    /// parameter set. An ID that cannot be read is an error, and the unit is
    /// ignored.
    pub fn insert(&mut self, unit: &[u8]) -> Result<bool, Error> {
        match unit.first().map(|b| b & 31) {
            Some(7) => self.insert_sps(unit),
            Some(8) => self.insert_pps(unit),
            _ => return Ok(false),
        }
        .map(|()| true)
    }

    fn insert_sps(&mut self, unit: &[u8]) -> Result<(), Error> {
        let id = Sps::read_id(unit)?;
        let sps = Sps::read(unit).map(Arc::new);
        let slot = &mut self.sps[usize::from(id)];
        // Repeated sets keep their identity.
        if slot.as_ref() == Some(&sps) {
            return Ok(());
        }
        *slot = Some(sps);
        for stored in self.pps.iter_mut().flatten() {
            stored.pps = Self::read_pps(&self.sps, &stored.unit);
        }
        Ok(())
    }

    fn insert_pps(&mut self, unit: &[u8]) -> Result<(), Error> {
        let id = usize::from(Pps::read_id(unit)?);
        if self.pps.len() <= id {
            self.pps.resize_with(id + 1, || None);
        }
        if self.pps[id].as_ref().is_some_and(|old| old.unit == unit) {
            return Ok(());
        }
        self.pps[id] = Some(StoredPps {
            pps: Self::read_pps(&self.sps, unit),
            unit: unit.to_vec(),
        });
        Ok(())
    }

    fn read_pps(
        sps: &[Option<Result<Arc<Sps>, Error>>; 32],
        unit: &[u8],
    ) -> Result<Arc<Pps>, Error> {
        Pps::read(unit, |id| {
            sps.get(usize::from(id))?.as_ref()?.as_deref().ok()
        })
        .map(Arc::new)
    }

    /// All picture parameter sets with their sequence parameter sets.
    pub fn pairs(&self) -> impl Iterator<Item = Result<(&Arc<Sps>, &Arc<Pps>), Error>> {
        let stored = self.pps.iter().zip(0..).filter(|(pps, _)| pps.is_some());
        stored.map(|(_, id)| self.get(id))
    }

    /// The sets for a pic_parameter_set_id.
    pub fn get(&self, pps_id: u8) -> Result<(&Arc<Sps>, &Arc<Pps>), Error> {
        let stored = self.pps.get(usize::from(pps_id)).and_then(Option::as_ref);
        let stored = stored.ok_or(Error::MissingParameterSet)?;
        let pps = match &stored.pps {
            Ok(pps) => pps,
            // An unreadable sequence parameter set is the actual reason.
            Err(Error::MissingParameterSet) => {
                let id = Pps::read_sps_id(&stored.unit)?;
                return match self.sps.get(usize::from(id)) {
                    Some(Some(Err(error))) => Err(*error),
                    _ => Err(Error::MissingParameterSet),
                };
            }
            Err(error) => return Err(*error),
        };
        match &self.sps[usize::from(pps.sps_id)] {
            Some(Ok(sps)) => Ok((sps, pps)),
            Some(Err(error)) => Err(*error),
            None => Err(Error::MissingParameterSet),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nal::annex_b_units;

    fn unit(write: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
        let mut data = Vec::new();
        write(&mut data);
        annex_b_units(&data).next().unwrap().to_vec()
    }

    #[test]
    fn sets_arrive_in_any_order_and_repeat_without_a_change() {
        let sps = Sps::default();
        let pps = Pps {
            id: 9,
            ..Pps::default()
        };
        let sps_unit = unit(|out| sps.write(out).unwrap());
        let pps_unit = unit(|out| pps.write(&sps, out).unwrap());
        let mut store = ParameterStore::default();
        assert_eq!(store.insert(&pps_unit), Ok(true));
        assert_eq!(store.get(9).err(), Some(Error::MissingParameterSet));
        assert_eq!(store.insert(&sps_unit), Ok(true));
        let first = store.get(9).unwrap().0.clone();
        assert_eq!((&*first, &**store.get(9).unwrap().1), (&sps, &pps));
        store.insert(&sps_unit).unwrap();
        store.insert(&pps_unit).unwrap();
        assert!(Arc::ptr_eq(&first, store.get(9).unwrap().0));
        let wider = Sps {
            width_mbs: 2,
            ..sps
        };
        store
            .insert(&unit(|out| wider.write(out).unwrap()))
            .unwrap();
        assert_eq!(**store.get(9).unwrap().0, wider);
        // A damaged set replaces the old one, because the stream meant to.
        store.insert(&sps_unit[..5]).unwrap();
        assert_eq!(store.get(9).err(), Some(Error::Truncated));
        assert_eq!(store.insert(&[0x65, 1]), Ok(false));
        assert!(store.insert(&[0x68]).is_err());
        assert_eq!(store.get(8).err(), Some(Error::MissingParameterSet));
    }
}
