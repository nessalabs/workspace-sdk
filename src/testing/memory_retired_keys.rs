//! Given-up keys, in memory.
use crate::{
    domain::machines::{MachineError, MachineKey},
    ports::IRetiredKeys,
};
use async_trait::async_trait;
use std::{
    collections::BTreeSet,
    sync::{Mutex, PoisonError},
};

/// A record of given-up keys for tests. It forgets them when dropped, so a
/// restart would let a removed machine be made again; an application keeps
/// them in its own durable store.
#[derive(Debug, Default)]
pub struct MemoryRetiredKeys {
    keys: Mutex<BTreeSet<MachineKey>>,
    broken: Mutex<bool>,
}
impl MemoryRetiredKeys {
    /// Fail every operation from now on, or stop failing.
    pub fn break_down(&self, broken: bool) {
        *self.broken.lock().unwrap_or_else(PoisonError::into_inner) = broken;
    }
    fn working(&self) -> Result<(), MachineError> {
        match *self.broken.lock().unwrap_or_else(PoisonError::into_inner) {
            true => Err(MachineError::Records),
            false => Ok(()),
        }
    }
}
#[async_trait]
impl IRetiredKeys for MemoryRetiredKeys {
    async fn retire(&self, key: &MachineKey) -> Result<(), MachineError> {
        self.working()?;
        self.keys
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(key.clone());
        Ok(())
    }
    async fn retired(&self, keys: &[MachineKey]) -> Result<BTreeSet<MachineKey>, MachineError> {
        self.working()?;
        let retired = self.keys.lock().unwrap_or_else(PoisonError::into_inner);
        Ok(keys
            .iter()
            .filter(|key| retired.contains(key))
            .cloned()
            .collect())
    }
}
