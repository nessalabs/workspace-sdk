//! A caller's machines on one cloud: made under a key, admitted, made
//! ready, stopped, moved and removed. Every cloud answers in the same
//! [`crate::domain::machines`] values, so an application holds one
//! `Arc<dyn IMachines>` per configured cloud and picks between them.
use super::{IConnection, SocketForward};
use crate::domain::machines::{
    Idempotency, Inventory, Labels, Limits, MachineCheckpoint, MachineError, MachineKey,
    MachineRef, MachineRequest, MachineView, Made, MoveKey, Proven, Removal, Snapshot, SnapshotKey,
    StopReason,
};
use async_trait::async_trait;
use std::sync::Arc;

/// One account's machines on one cloud, from
/// [`crate::providers::CloudMachines`].
///
/// The caller makes a [`MachineKey`], saves it, and then asks. From then on
/// the key is enough to find, stop or remove the machine, whatever answers
/// were lost. The caller also decides when a machine starts, stops and is
/// given up; nothing here does so by itself.
///
/// Every operation can be repeated after any error, or after the caller
/// itself stopped waiting: only [`MachineError::applied`] says when nothing
/// happened. [`MachineError::Records`] ends any of them that has to know
/// whether the key was given up. The caller sends the operations on one key one
/// after another. Operations on different keys are independent.
///
/// Any of them can also answer [`MachineError::Unauthorized`], when the cloud
/// refuses the credential, and [`MachineError::Funds`], when the account's
/// plan, limits or balance do not allow it. The request that was refused
/// changed nothing: a machine that was to stop still runs. An earlier step of
/// the same operation may have: a machine may have been woken and still run,
/// or been deleted. A creation may be [`MachineError::ProvisioningUncertain`]
/// instead, and a connection [`MachineError::Provider`].
///
/// # When a machine may be removed
///
/// No answer is by itself a reason to remove a machine: it may hold work, and
/// only the caller knows whether it ever saved an answer without a refusal for
/// the key.
///
/// - It never did: nothing was done on the machine. After a refusal other than
///   [`crate::domain::machines::RefusalCause::Pending`], after
///   [`MachineError::Ambiguous`], or when it gives up asking,
///   [`Self::remove`] the key and use a new one.
/// - It did: the disk may hold work. Go on with the saved [`MachineRef`],
///   whose id is found even when other machines carry the key too. Stop a
///   machine that is refused, and let a person decide: [`Self::remove`]
///   deletes everything the key names, never only the extra one.
///
/// So save the answer of [`Self::create`] before the first [`Self::ready`].
///
/// # Which machine an operation acts on
///
/// An operation acts on a machine only if it carries the key it was asked
/// by. The id in a [`MachineRef`] only saves a search: when it names nothing,
/// or a machine without the key, the key alone decides. No
/// operation checks which process made the machine, so hand an `IMachines`
/// only to code that owns the account.
#[async_trait]
pub trait IMachines: Send + Sync {
    /// What this cloud can do. Asks nothing. Whatever it says the cloud
    /// cannot do is refused with [`MachineError::NotOffered`] before the
    /// cloud is asked.
    fn limits(&self) -> Limits;

    /// Make sure machines could be made from `request`: the account answers
    /// and the template exists. Changes nothing a caller could see, except
    /// where a cloud must make an environment once.
    ///
    /// # Errors
    /// [`MachineError::Missing`] for a template the cloud says it does not
    /// know, where it can tell before a machine is made.
    async fn prepare(&self, request: &MachineRequest) -> Result<(), MachineError>;

    /// The machine made from `request` under `key`: one an earlier attempt
    /// with `key` made, or a new one. A machine found or made that is not
    /// what `request` asks for, as far as its cloud reports what it
    /// runs, is answered with [`Made::refusal`] set, not as an error. Never use
    /// it as it is; whether it may be removed is said above.
    ///
    /// This is for getting a machine, not for using one again: once an answer
    /// without a refusal was saved, pass it to [`Self::ready`]. A machine is
    /// judged by the account as it stands now, so one that was admitted and
    /// used can be refused later, for example after its environment was
    /// edited. One refused as
    /// [`crate::domain::machines::RefusalCause::Pending`] passes: stop it and
    /// ask again.
    ///
    /// The answer means the machine was admitted, not that it runs:
    /// [`Self::ready`] makes it ready.
    ///
    /// # Errors
    /// [`MachineError::ProvisioningUncertain`] when a machine may have been
    /// made, or is still being made: ask again with the same key and request.
    /// [`MachineError::Ambiguous`] when more than one
    /// carries the key. [`MachineError::KeyRetired`] once the key was given
    /// up, also while this was being asked.
    /// [`MachineError::EnvironmentUnavailable`] when the account has to be
    /// fixed first, which says nothing about the machine.
    async fn create(
        &self,
        request: &MachineRequest,
        key: &MachineKey,
    ) -> Result<Made, MachineError>;

    /// Make `machine` ready to use: check it still runs what `proven` says,
    /// wake it if it rests, and wait until it runs. `request` is the one it
    /// was made from.
    ///
    /// # Errors
    /// [`MachineError::AdmissionRejected`] when it no longer runs what was
    /// proven; [`MachineError::Timeout`] or [`MachineError::Provider`] when
    /// it does not become ready in time; [`MachineError::Missing`] for a
    /// machine that is gone; [`MachineError::KeyRetired`] for one given up;
    /// [`MachineError::Held`] for one held for a move;
    /// [`MachineError::EnvironmentUnavailable`] as for [`Self::create`]. A
    /// machine can fail at every wake, so the caller limits how often it
    /// repeats this.
    async fn ready(
        &self,
        request: &MachineRequest,
        machine: &MachineRef,
        proven: &Proven,
    ) -> Result<(), MachineError>;

    /// `machine` as its cloud reports it now, or `None` when nothing carries
    /// its key.
    ///
    /// # Errors
    /// Any failure to read it: it is never answered as absent instead.
    /// [`MachineError::Ambiguous`] when more than one carries the key and no
    /// id says which.
    async fn state(&self, machine: &MachineRef) -> Result<Option<MachineView>, MachineError>;

    /// Stop `machine`, keeping its disk. One already stopped is accepted.
    /// One its cloud calls failed may refuse to stop, and may bill until it is
    /// removed.
    /// The cloud may still be stopping it when this answers: [`Self::state`]
    /// tells.
    ///
    /// # Errors
    /// [`MachineError::Provider`] or [`MachineError::Timeout`] when it may
    /// still run; [`MachineError::Missing`] when nothing carries the key.
    async fn stop(&self, machine: &MachineRef, reason: StopReason) -> Result<(), MachineError>;

    /// Give up `machine`'s key for good, then delete every machine that
    /// carries it, with everything on it. Repeat it until it answers
    /// anything but [`Removal::Pending`].
    ///
    /// # Errors
    /// [`MachineError::Records`] when the key may not have been retired;
    /// nothing was deleted then. After any other error a machine may be left,
    /// though what was found was deleted.
    async fn remove(&self, machine: &MachineRef) -> Result<Removal, MachineError>;

    /// Every machine of the account that carries all of `labels`, retired
    /// ones included. With no labels, every machine there is.
    ///
    /// # Errors
    /// Any failure to read all of them. Never a shorter list instead.
    async fn list(&self, labels: &Labels) -> Result<Inventory, MachineError>;

    /// Connect to `machine`, which must be running. Dropping the connection
    /// closes it. `forward` also carries one of the machine's sockets.
    ///
    /// # Errors
    /// [`MachineError::NotRunning`] when it rests, or is still starting;
    /// [`MachineError::Missing`], [`MachineError::KeyRetired`] and
    /// [`MachineError::Held`] as for [`Self::ready`].
    async fn connect(
        &self,
        machine: &MachineRef,
        forward: Option<SocketForward>,
    ) -> Result<Arc<dyn IConnection>, MachineError>;

    /// Save `machine`'s files under `key`, or answer the snapshot an earlier
    /// attempt with `key` took. The caller saves `key` first.
    ///
    /// # Errors
    /// [`MachineError::KeyTaken`] when `key` names a snapshot of another
    /// machine; [`MachineError::Ambiguous`] when it names several, because an
    /// attempt that got no answer landed later. The one already answered is
    /// still good; [`Self::delete_snapshot`] deletes them all.
    /// [`MachineError::ProvisioningUncertain`] when one may have been taken:
    /// ask again with the same key. [`MachineError::TooLarge`] past the
    /// limit; [`MachineError::NotRunning`] when the cloud needs it running.
    async fn take_snapshot(
        &self,
        machine: &MachineRef,
        key: &SnapshotKey,
    ) -> Result<Snapshot, MachineError>;

    /// Delete every snapshot kept under `key`. One already gone is accepted.
    /// Machines made from it are not affected. One whose taking never
    /// answered can still land afterwards: [`Self::snapshots`] shows it.
    ///
    /// # Errors
    /// Any failure after which it may still exist.
    async fn delete_snapshot(&self, key: &SnapshotKey) -> Result<(), MachineError>;

    /// Every snapshot this SDK took in the account.
    ///
    /// # Errors
    /// Any failure to read all of them.
    async fn snapshots(&self) -> Result<Vec<Snapshot>, MachineError>;

    /// Start moving `machine`'s work away: hold it for `moving`, stop it, and
    /// then save its files. From the moment it is held, [`Self::ready`]
    /// refuses it, whoever asks and however late the wake arrives.
    ///
    /// Moves are a shape only: no cloud offers them yet. The order that keeps
    /// two machines from working on one chat is in `docs/state/machine-move.md`.
    ///
    /// # Errors
    /// [`MachineError::Held`] when it is held for another move;
    /// [`MachineError::MoveEnded`] once it was released from this one. After
    /// any other error it may be stopped and held: ask again, or save the
    /// decision to give the move up and release it.
    async fn leave(
        &self,
        machine: &MachineRef,
        moving: &MoveKey,
    ) -> Result<MachineCheckpoint, MachineError>;

    /// Put the files of `checkpoint` on `machine`, stopped and held for the
    /// same move.
    ///
    /// # Errors
    /// [`MachineError::Held`] when it is held for another move;
    /// [`MachineError::MoveEnded`] once it was released from this one: its new
    /// work is never replaced; [`MachineError::InvalidInput`] for the machine
    /// the checkpoint came from. After any other error, ask again. To give the
    /// move up instead, save that decision first, and only then remove this
    /// machine and release the other.
    async fn arrive(
        &self,
        machine: &MachineRef,
        checkpoint: &MachineCheckpoint,
    ) -> Result<(), MachineError>;

    /// End `moving` on `machine` for good, whether or not it was held. It stays
    /// stopped until [`Self::ready`]. The caller first decides, and saves, which one of the
    /// two machines goes on working, and releases only that one.
    ///
    /// # Errors
    /// [`MachineError::Held`] when it is held for another move.
    async fn release(&self, machine: &MachineRef, moving: &MoveKey) -> Result<(), MachineError>;
}

/// What a creation request answered.
#[derive(Debug)]
pub enum Submitted<T> {
    /// It named the target.
    Named(T),
    /// It may or may not have made one: the answer was lost, or refused
    /// in a way that does not rule out an earlier attempt's.
    Unknown,
}

/// One cloud's creation of one kind of target, for
/// [`crate::providers::find_or_create`].
#[async_trait]
pub trait ICreationSite: Send + Sync {
    /// What a creation makes, as the cloud reports it.
    type Target: Send;
    /// How the cloud fails.
    type Error: Send;
    /// Whether a retry has to look for an earlier attempt's target: it does
    /// not where the cloud's creation takes the key itself and is trusted to
    /// answer the same one.
    fn idempotency(&self) -> Idempotency;
    /// Every live target tagged `key`. Asked only of a
    /// [`Idempotency::Tagged`] cloud; required of every cloud, so a tagged
    /// one can never forget it and make a duplicate on each retry.
    async fn find(&self, key: &str) -> Result<Vec<Self::Target>, Self::Error>;
    /// Ask the cloud to make a target under `key`: tagged with it, or
    /// with it as the cloud's own idempotency key.
    async fn submit(&self, key: &str) -> Result<Submitted<Self::Target>, Self::Error>;
}
