//! Parameter sets that a received stream has transmitted so far.
use crate::{Error, Pps, Sps, nal};
use std::sync::Arc;

type Stored<T> = Option<Result<Arc<T>, Error>>;

/// Sequence and picture parameter sets by ID, as slices refer to them.
///
/// A set that cannot be read is an error only for the slices that use it.
/// Video parameter sets say nothing that decoding needs.
pub struct ParameterStore {
    sps: [Stored<Sps>; 16],
    pps: [Stored<Pps>; 64],
}

impl Default for ParameterStore {
    fn default() -> Self {
        Self {
            sps: [const { None }; 16],
            pps: [const { None }; 64],
        }
    }
}

// Repeated sets keep their identity.
fn store<T: PartialEq>(slot: &mut Stored<T>, set: Result<T, Error>) {
    let set = set.map(Arc::new);
    if slot.as_ref() != Some(&set) {
        *slot = Some(set);
    }
}

impl ParameterStore {
    /// Add a NAL unit. Returns false if it is not a parameter set for slices.
    pub fn insert(&mut self, unit: &[u8]) -> Result<bool, Error> {
        match nal::Header::read(unit).map(|header| (header.layer, header.kind)) {
            Some((0, nal::SPS)) => {
                let (id, sps) = Sps::read_unit(unit)?;
                store(&mut self.sps[usize::from(id)], sps);
            }
            Some((0, nal::PPS)) => {
                let (id, pps) = Pps::read_unit(unit)?;
                store(&mut self.pps[usize::from(id)], pps);
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// All picture parameter sets with the sequence parameter sets that they
    /// refer to.
    pub fn pairs(&self) -> impl Iterator<Item = Result<(&Arc<Sps>, &Arc<Pps>), Error>> {
        let stored = self.pps.iter().zip(0..).filter(|(pps, _)| pps.is_some());
        stored.map(|(_, id)| self.get(id))
    }

    /// The sets that a slice with this pps_id uses.
    pub fn get(&self, pps_id: u8) -> Result<(&Arc<Sps>, &Arc<Pps>), Error> {
        fn find<T>(stored: Option<&Stored<T>>) -> Result<&Arc<T>, Error> {
            match stored {
                Some(Some(Ok(set))) => Ok(set),
                Some(Some(Err(error))) => Err(*error),
                _ => Err(Error::MissingParameterSet),
            }
        }
        let pps = find(self.pps.get(usize::from(pps_id)))?;
        Ok((find(self.sps.get(usize::from(pps.sps_id)))?, pps))
    }
}

#[test]
fn sets_arrive_in_any_order_and_repeat_without_a_change() {
    let sps = crate::sps::tests::unit(176, 8, false);
    let pps = crate::pps::tests::unit(9, false);
    let mut store = ParameterStore::default();
    assert_eq!(store.insert(&pps), Ok(true));
    assert_eq!(store.get(9).err(), Some(Error::MissingParameterSet));
    assert_eq!(store.insert(&sps), Ok(true));
    let first = store.get(9).unwrap().0.clone();
    store.insert(&sps).unwrap();
    store.insert(&pps).unwrap();
    assert!(Arc::ptr_eq(&first, store.get(9).unwrap().0));
    store
        .insert(&crate::sps::tests::unit(184, 8, false))
        .unwrap();
    assert_eq!(store.get(9).unwrap().0.width, 184);
    // A damaged set replaces the old one, because the stream meant to.
    store.insert(&sps[..sps.len() / 2]).unwrap();
    assert_eq!(store.get(9).err(), Some(Error::Truncated));
    assert_eq!(store.insert(&[nal::VPS << 1, 1, 5]), Ok(false));
    assert!(store.insert(&[nal::PPS << 1, 1]).is_err());
    assert_eq!(store.get(8).err(), Some(Error::MissingParameterSet));
}
