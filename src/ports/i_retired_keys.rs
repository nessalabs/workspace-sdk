//! The caller's record of the machine keys it gave up.
use crate::domain::machines::{MachineError, MachineKey};
use async_trait::async_trait;
use std::{collections::BTreeSet, sync::Arc};

/// Which keys were given up, kept by the application for as long as it lives.
///
/// A cloud cannot keep this: Agent37 frees a key when its machine is deleted,
/// and Boat forgets one after a day. An application that already stores its
/// machines answers from that store, so that giving a machine up is recorded
/// once.
///
/// A retired key is never retired back. Both operations must survive a
/// restart, and must be seen by every process that uses the same account: an
/// answer from a copy that lags lets a removed machine be used again. One
/// entry is kept for each machine ever removed.
#[async_trait]
pub trait IRetiredKeys: Send + Sync {
    /// Record that `key` was given up, durably, before answering. Recording
    /// it again changes nothing.
    ///
    /// # Errors
    /// [`MachineError::Records`] when it may not have been recorded.
    async fn retire(&self, key: &MachineKey) -> Result<(), MachineError>;
    /// Those of `keys` that were given up.
    ///
    /// # Errors
    /// [`MachineError::Records`] when it cannot tell. It never answers with
    /// fewer keys instead.
    async fn retired(&self, keys: &[MachineKey]) -> Result<BTreeSet<MachineKey>, MachineError>;
}

/// A store the application also uses itself.
#[async_trait]
impl<T: IRetiredKeys + ?Sized> IRetiredKeys for Arc<T> {
    async fn retire(&self, key: &MachineKey) -> Result<(), MachineError> {
        (**self).retire(key).await
    }
    async fn retired(&self, keys: &[MachineKey]) -> Result<BTreeSet<MachineKey>, MachineError> {
        (**self).retired(keys).await
    }
}
