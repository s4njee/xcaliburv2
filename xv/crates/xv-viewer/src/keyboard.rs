//! Physical key remapping and remote key state.

use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub(crate) struct HeldKeys(BTreeMap<u16, u16>);

impl HeldKeys {
    pub fn update(&mut self, physical: u16, remote: u16, down: bool) -> Option<u16> {
        if down {
            if self.0.contains_key(&physical) {
                return None;
            }
            let first = !self.0.values().any(|&code| code == remote);
            self.0.insert(physical, remote);
            first.then_some(remote)
        } else {
            let remote = self.0.remove(&physical)?;
            (!self.0.values().any(|&code| code == remote)).then_some(remote)
        }
    }

    pub fn release_all(&mut self) -> BTreeSet<u16> {
        std::mem::take(&mut self.0).into_values().collect()
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_physical_keys_can_hold_the_same_remote_key() {
        let mut held = HeldKeys::default();
        assert_eq!(held.update(125, 29, true), Some(29));
        assert_eq!(held.update(29, 29, true), None);
        assert_eq!(held.update(125, 29, false), None);
        assert_eq!(held.update(29, 29, false), Some(29));
        assert_eq!(held.update(29, 29, false), None);
        held.update(125, 29, true);
        held.update(29, 29, true);
        assert_eq!(held.release_all(), BTreeSet::from([29]));
        assert!(held.release_all().is_empty());
    }
}
