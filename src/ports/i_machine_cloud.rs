//! What one cloud's adapter answers and does, one machine at a time, by the
//! cloud's own ids.
use super::{IConnection, SocketForward, Submitted};
use crate::domain::machines::{
    Labels, Limits, MachineCheckpoint, MachineError, MachineKey, MachineRequest, MachineState,
    Made, MoveKey, Need, Proven, Snapshot, SnapshotKey, StopReason, KEY_LABEL,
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
impl Seen {
    /// A machine with all the `labels` its cloud reports, which name its key,
    /// held for no move.
    pub fn labelled<'a>(
        id: impl Into<String>,
        state: MachineState,
        labels: impl IntoIterator<Item = (&'a str, &'a str)>,
    ) -> Self {
        let labels: Vec<_> = labels.into_iter().collect();
        let key = labels.iter().find(|(name, _)| *name == KEY_LABEL);
        Self {
            id: id.into(),
            key: key.and_then(|(_, key)| MachineKey::new(*key).ok()),
            state,
            labels: Labels::reported(labels),
            hold: None,
        }
    }
    /// Whether it was stopped, or is on its way there: a cloud that refuses a
    /// second stop need not be asked for one.
    pub fn rests(&self) -> bool {
        matches!(self.state, MachineState::Stopping | MachineState::Stopped)
    }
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
/// A request can take effect long after its caller stopped waiting. So
/// whatever may not happen to a machine in the state it is in is refused by
/// the request that would do it, when it takes effect: a check in an earlier
/// request does not hold any more.
///
/// An error whose [`MachineError::applied`] is `No` says that nothing
/// changed and nothing will. Once a request that changes something was sent,
/// answer one only if that request itself was refused with it. A cloud that
/// refuses a later request of the same operation, in whatever words, is
/// [`MachineError::Provider`].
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
    /// Any failure to read all of them, on every page. Never fewer machines
    /// instead.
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
    /// Any failure to read all of them, on every page. Never fewer machines
    /// instead.
    async fn list(&self) -> Result<Vec<Seen>, MachineError>;

    /// Ask for one machine, carrying `key` and the request's labels from the
    /// moment it exists, and with `key` as the cloud's own idempotency key
    /// where it takes one. A machine made from a snapshot holds exactly the one
    /// the request names, by its id and checked against its digest, or is not
    /// made.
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
    /// one it made from `request`. Someone may be working on it, so an
    /// answer that made no sense is an error and never a refusal, here and in
    /// [`Self::ready`]. One refused as
    /// [`crate::domain::machines::RefusalCause::Pending`] is admitted once it
    /// was stopped, and [`Self::ready`] then settles it.
    ///
    /// # Errors
    /// [`MachineError::ProvisioningUncertain`] when it is still being made
    /// and cannot be judged yet; [`MachineError::Missing`] when it is gone.
    async fn adopt(
        &self,
        request: &MachineRequest,
        key: &MachineKey,
        id: &str,
    ) -> Result<Made, MachineError>;

    /// Make machine `id` ready, as [`super::IMachines::ready`]. Where moves
    /// are offered, the wake itself is refused while the machine is held, so
    /// one that arrives late cannot wake a machine whose work has moved.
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

    /// Save the files of machine `id` under `key`, with the machine's own key
    /// kept beside them.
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

    /// Hold machine `id` for `moving` where every process sees the hold, stop
    /// it, and only then save its files. Asked again for the same move, it
    /// answers the same checkpoint. The refusals below are the hold's own,
    /// made when it takes effect.
    ///
    /// # Errors
    /// [`MachineError::Held`] when it is held for another move;
    /// [`MachineError::MoveEnded`] once [`Self::release`] ended this one. After
    /// any other failure the machine may be stopped and held.
    async fn leave(&self, _id: &str, _moving: &MoveKey) -> Result<MachineCheckpoint, MachineError> {
        Err(MachineError::NotOffered(Need::Moves))
    }
    /// Hold machine `id` for the checkpoint's move, stop it, and replace its
    /// files with `checkpoint`'s, checked against its digest. The refusals
    /// below hold for the replacing too, however late it takes effect: new
    /// work on the machine is never replaced.
    ///
    /// # Errors
    /// As for [`Self::leave`]. After any failure but a refusal the machine may
    /// have only some files in place.
    async fn arrive(&self, _id: &str, _checkpoint: &MachineCheckpoint) -> Result<(), MachineError> {
        Err(MachineError::NotOffered(Need::Moves))
    }
    /// End `moving` on machine `id`: it is no longer held for it, and is never
    /// held or written for it again. The ending is kept with the machine for
    /// as long as it exists, also when it was not held. It stays stopped.
    ///
    /// # Errors
    /// [`MachineError::Held`] when it is held for another move. After any
    /// other failure it may still be held.
    async fn release(&self, _id: &str, _moving: &MoveKey) -> Result<(), MachineError> {
        Err(MachineError::NotOffered(Need::Moves))
    }
}
