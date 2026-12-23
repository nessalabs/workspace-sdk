//! What one cloud's adapter answers and does, one machine at a time, by the
//! cloud's own ids.
use super::{IConnection, SocketForward, Submitted};
use crate::domain::machines::{
    Labels, Limits, MachineCheckpoint, MachineError, MachineKey, MachineRequest, MachineState,
    Made, MoveKey, Need, Proven, Snapshot, SnapshotKey, StopReason,
};
use async_trait::async_trait;
use std::sync::Arc;

/// One machine as its cloud reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Seen {
    /// The cloud's id.
    pub id: String,
    /// The key in its [`crate::domain::machines::KEY_LABEL`] label, if it has
    /// one that reads as a key.
    pub key: Option<MachineKey>,
    /// Where it stands.
    pub state: MachineState,
    /// The caller's labels on it.
    pub labels: Labels,
    /// The move it is held for, if any.
    pub hold: Option<MoveKey>,
}

/// One configured cloud account. An adapter implements this and an
/// application uses [`super::IMachines`]:
/// [`crate::providers::CloudMachines`] stands between them and keeps every
/// rule about keys, so an adapter only reports what is there and does what it
/// is told.
///
/// Every operation has a time limit of its own, reads no more than it can
/// hold, and changes nothing but the machine named. An operation that may
/// have taken effect without an answer says so with an error; repeating it
/// finishes it. Errors never carry the cloud's own words or a credential.
///
/// The operations with a default are the optional ones. An adapter implements
/// each one its [`Self::limits`] promises.
#[async_trait]
pub trait IMachineCloud: Send + Sync {
    /// What this cloud can do, as configured. It asks the cloud nothing and
    /// never changes.
    fn limits(&self) -> Limits;

    /// Check that machines could be made from `request`: the account answers
    /// and the template exists.
    ///
    /// # Errors
    /// See [`super::IMachines::prepare`].
    async fn prepare(&self, request: &MachineRequest) -> Result<(), MachineError>;

    /// Every machine that carries `key`, in any state, except deleted ones.
    ///
    /// # Errors
    /// Any failure to read all of them. Never fewer machines instead.
    async fn find(&self, key: &MachineKey) -> Result<Vec<Seen>, MachineError>;

    /// The machine `id` now, or `None` when it is deleted or the cloud does
    /// not know it.
    ///
    /// # Errors
    /// Any failure to read it; [`MachineError::InvalidInput`] for an id the
    /// cloud could not have given.
    async fn read(&self, id: &str) -> Result<Option<Seen>, MachineError>;

    /// Every machine of the account, keyed or not, except deleted ones.
    ///
    /// # Errors
    /// Any failure to read all of them. Never fewer machines instead.
    async fn list(&self) -> Result<Vec<Seen>, MachineError>;

    /// Ask for one machine, carrying `key` and the request's labels from the
    /// moment it exists, and with `key` as the cloud's own idempotency key
    /// where it takes one.
    ///
    /// # Errors
    /// Only a refusal that rules out a machine, or a failure before anything
    /// was sent. Anything else is [`Submitted::Unknown`].
    async fn submit(
        &self,
        request: &MachineRequest,
        key: &MachineKey,
    ) -> Result<Submitted<Made>, MachineError>;

    /// Judge machine `id`, found carrying `key`, as [`Self::submit`] judges
    /// one it made from `request`.
    ///
    /// # Errors
    /// [`MachineError::ProvisioningUncertain`] when it is still being made
    /// and cannot be judged yet.
    async fn adopt(
        &self,
        request: &MachineRequest,
        key: &MachineKey,
        id: &str,
    ) -> Result<Made, MachineError>;

    /// Make machine `id` ready, as [`super::IMachines::ready`].
    ///
    /// # Errors
    /// See [`super::IMachines::ready`].
    async fn ready(
        &self,
        request: &MachineRequest,
        id: &str,
        proven: &Proven,
    ) -> Result<(), MachineError>;

    /// Stop machine `id`, keeping its disk. One already stopped is accepted.
    ///
    /// # Errors
    /// Any failure after which it may still run.
    async fn stop(&self, id: &str, reason: StopReason) -> Result<(), MachineError>;

    /// Ask for the deletion of machine `id` and everything on it. One already
    /// gone is accepted.
    ///
    /// # Errors
    /// Any failure after which it may still exist.
    async fn delete(&self, id: &str) -> Result<(), MachineError>;

    /// Connect to running machine `id`, as [`super::IMachines::connect`].
    ///
    /// # Errors
    /// See [`super::IMachines::connect`].
    async fn connect(
        &self,
        _id: &str,
        _forward: Option<SocketForward>,
    ) -> Result<Arc<dyn IConnection>, MachineError> {
        Err(MachineError::NotOffered(Need::Connections))
    }

    /// Save the files of machine `id` under `key`.
    ///
    /// # Errors
    /// [`MachineError::TooLarge`], with nothing kept; or a refusal that rules
    /// a snapshot out. Anything else is [`Submitted::Unknown`].
    async fn take_snapshot(
        &self,
        _id: &str,
        _key: &SnapshotKey,
    ) -> Result<Submitted<Snapshot>, MachineError> {
        Err(MachineError::NotOffered(Need::Snapshots))
    }
    /// Delete the snapshots kept under `key`. None is accepted.
    ///
    /// # Errors
    /// Any failure after which one may still exist.
    async fn delete_snapshot(&self, _key: &SnapshotKey) -> Result<(), MachineError> {
        Err(MachineError::NotOffered(Need::Snapshots))
    }
    /// Every snapshot this SDK took in the account.
    ///
    /// # Errors
    /// Any failure to read all of them.
    async fn snapshots(&self) -> Result<Vec<Snapshot>, MachineError> {
        Err(MachineError::NotOffered(Need::Snapshots))
    }

    /// Stop machine `id`, hold it for `moving` where every process sees the
    /// hold, and only then save its files. Asked again for the same move, it
    /// answers the same checkpoint.
    ///
    /// # Errors
    /// Any failure. The machine may be stopped and held.
    async fn leave(&self, _id: &str, _moving: &MoveKey) -> Result<MachineCheckpoint, MachineError> {
        Err(MachineError::NotOffered(Need::Moves))
    }
    /// Stop machine `id`, hold it for the checkpoint's move, and replace its
    /// files with `checkpoint`'s.
    ///
    /// # Errors
    /// Any failure. The machine may be stopped and held, with only some files
    /// in place.
    async fn arrive(&self, _id: &str, _checkpoint: &MachineCheckpoint) -> Result<(), MachineError> {
        Err(MachineError::NotOffered(Need::Moves))
    }
    /// End machine `id`'s hold for `moving`. It stays stopped.
    ///
    /// # Errors
    /// Any failure after which it may still be held.
    async fn release(&self, _id: &str, _moving: &MoveKey) -> Result<(), MachineError> {
        Err(MachineError::NotOffered(Need::Moves))
    }
}
