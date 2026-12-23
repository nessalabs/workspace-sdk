//! What a cloud has, as a caller sees it.
use super::{Labels, MachineKey, MachineRef, MoveKey, SnapshotKey};
use serde::{Deserialize, Serialize};

/// Where a machine stands as its cloud reports it now. A caller that must
/// know a machine stopped waits for [`Self::Stopped`]: no other state says
/// so.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MachineState {
    /// Being made or woken, or in a state this SDK does not know. It may run
    /// and bill.
    Starting,
    /// Running.
    Running,
    /// A stop was taken and is under way.
    Stopping,
    /// Stopped or asleep: nothing of the caller's runs on it, and its disk is
    /// kept.
    Stopped,
    /// Its cloud says it failed. It may still bill until it is removed.
    Failed,
    /// Being deleted.
    Removing,
}

/// One machine of the caller's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MachineView {
    /// Its name, always with its cloud's id.
    pub machine: MachineRef,
    /// Where it stands.
    pub state: MachineState,
    /// The caller's labels on it.
    pub labels: Labels,
    /// The move it is held for, if any.
    pub hold: Option<MoveKey>,
    /// Whether its key was given up. It still bills: remove it again.
    pub retired: bool,
}

/// Every machine of one account that carries the labels asked for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Inventory {
    /// Those made through this SDK.
    pub machines: Vec<MachineView>,
    /// The ids of those carrying no key this SDK can read: someone else's, or
    /// ones whose label was changed by hand. They are shown so that a person
    /// can look at them, and are never changed.
    pub unkeyed: Vec<String>,
}

/// What a removal came to. The key is retired in every case.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Removal {
    /// Every machine that carried the key is deleted.
    Removed,
    /// The cloud took the deletion and still has the machine: remove it
    /// again, and it may still bill until then.
    Pending,
    /// Nothing carries the key now. If a creation under it never answered,
    /// its machine may still appear: [`crate::ports::IMachines::list`] then
    /// shows it as retired.
    NotFound,
}

/// A saved copy of a machine's files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    /// The caller's name for it.
    pub key: SnapshotKey,
    /// The machine it was taken from.
    pub machine: MachineKey,
    /// Where its cloud keeps it.
    pub id: String,
    /// Its size, if the cloud says.
    pub bytes: Option<u64>,
    /// The digest of what it holds, such as `sha256:…`, if one was made. A
    /// machine restored from it holds exactly that, or is not handed out.
    pub digest: Option<String>,
}

/// A machine's files as they were once it had stopped for a move, for the
/// machine they move to. Opaque: its cloud's adapter reads it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MachineCheckpoint {
    /// The move it was taken for.
    pub moving: MoveKey,
    /// The machine it was taken from.
    pub from: MachineKey,
    /// Where it is kept.
    pub location: String,
    /// The digest of what it holds.
    pub digest: String,
}
