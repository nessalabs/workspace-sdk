//! A caller's machines on any cloud, in one set of values: what names a
//! machine, what it is asked to be, what a cloud can do, what a machine was
//! proven to run, where it stands, and how an operation fails. The port is
//! [`crate::ports::IMachines`]; each cloud's adapter maps its own types onto
//! these.
//!
//! ```text
//! MachineKey, saved by the caller first
//!   └► create(MachineRequest, key) ─► Made { MachineRef, Proven, refusal? }
//!                                        │ saved by the caller
//!      ready(MachineRef, Proven)  ◄──────┤   (proven compared exactly)
//!      stop(MachineRef)                  │
//!      remove(MachineRef) ◄──────────────┘   (the key alone is enough)
//! ```
mod key;
mod limits;
mod request;
mod standing;

pub use key::{MachineKey, MachineRef, MoveKey, SnapshotKey, KEY_LABEL};
pub use limits::{Idempotency, Limits, Need, NetworkControl, SizeOffer, SnapshotLimits};
pub use request::{
    Labels, MachineRequest, MachineRequestBuilder, MachineSize, Network, MAX_LABEL, MAX_LABELS,
    MAX_MACHINE_VARIABLE, MAX_MACHINE_VARIABLES, MAX_NETWORK_HOSTS, MAX_TEMPLATE,
};
pub use standing::{Inventory, MachineCheckpoint, MachineState, MachineView, Removal, Snapshot};

use serde::{Deserialize, Serialize};
use std::time::Duration;

/// The longest [`Proven`] identity or digest, in bytes.
pub const MAX_PROVEN: usize = 512;

/// How a machine's cloud stops it if its caller never does: the backstop
/// against one left running and billing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lifetime {
    /// No limit the caller asks for. A cloud whose backstop is idle sleep
    /// still sleeps it after its longest idle time; it keeps its disk, and
    /// [`crate::ports::IMachines::ready`] wakes it.
    Unlimited,
    /// After it has run this long, whatever moves through it.
    Hard(Duration),
    /// After this long with nothing moving through it. An open connection's
    /// keepalives count as movement.
    Idle(Duration),
}
impl Lifetime {
    /// The duration it names, if any.
    pub fn duration(self) -> Option<Duration> {
        match self {
            Self::Unlimited => None,
            Self::Hard(duration) | Self::Idle(duration) => Some(duration),
        }
    }
}

/// Which [`Lifetime`]s a cloud enforces itself. An application decides
/// which it requires before choosing a cloud.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backstop {
    /// A hard lifetime, which the cloud reports back and is checked.
    HardLifetime,
    /// Idle sleep, within these bounds; never a hard lifetime.
    IdleSleep {
        /// The shortest idle time it takes.
        shortest: Duration,
        /// The longest.
        longest: Duration,
    },
}
impl Backstop {
    /// Whether a machine of `lifetime` can be made on this cloud.
    /// [`Lifetime::Unlimited`] always can.
    pub fn enforces(self, lifetime: Lifetime) -> bool {
        match (self, lifetime) {
            (_, Lifetime::Unlimited) | (Self::HardLifetime, Lifetime::Hard(_)) => true,
            (Self::IdleSleep { shortest, longest }, Lifetime::Idle(idle)) => {
                (shortest..=longest).contains(&idle)
            }
            _ => false,
        }
    }
}

/// What a machine was proven to run when it was admitted: its cloud's own
/// identity for it and, where the cloud reports one, an immutable digest.
/// A later readiness checks the machine against it, the digest exactly where
/// there is one, so a machine that changed what it runs is refused. Parts of
/// the identity a cloud cannot read again (such as Agent37's revision) are
/// kept for records only.
///
/// The identity is opaque to callers: save it (it serializes as
/// `{identity, digest}`) and hand it back; loading it checks it again.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "ProvenRecord")]
pub struct Proven {
    identity: String,
    digest: Option<String>,
}
impl Proven {
    /// A proof as its cloud's adapter makes it, or as a caller loads it
    /// again.
    ///
    /// # Errors
    /// [`MachineError::InvalidInput`] unless the identity, and the digest
    /// when given, are each 1 to [`MAX_PROVEN`] printable ASCII bytes.
    pub fn new(identity: String, digest: Option<String>) -> Result<Self, MachineError> {
        let plain = |value: &str| {
            !value.is_empty()
                && value.len() <= MAX_PROVEN
                && value.bytes().all(|b| b.is_ascii_graphic())
        };
        if !plain(&identity) || digest.as_deref().is_some_and(|digest| !plain(digest)) {
            return Err(MachineError::InvalidInput);
        }
        Ok(Self { identity, digest })
    }
    /// The cloud's identity for what it runs.
    pub fn identity(&self) -> &str {
        &self.identity
    }
    /// The immutable digest of what it runs, if its cloud reports one.
    pub fn digest(&self) -> Option<&str> {
        self.digest.as_deref()
    }
}

/// A saved [`Proven`], checked by [`Proven::new`] when loaded.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProvenRecord {
    identity: String,
    #[serde(default)]
    digest: Option<String>,
}
impl TryFrom<ProvenRecord> for Proven {
    type Error = MachineError;
    fn try_from(record: ProvenRecord) -> Result<Self, MachineError> {
        Self::new(record.identity, record.digest)
    }
}

/// Why a machine is refused. A refused machine is never used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RefusalCause {
    /// It does not carry the caller's key: it may be someone else's.
    WrongOwner,
    /// It runs another image, template, environment or version than asked.
    WrongImage,
    /// What it runs changed since it was admitted.
    Changed,
    /// Its cloud did not prove what it runs: a missing digest or an
    /// unreadable or late receipt.
    Unproven,
    /// Its cloud does not enforce the lifetime asked for.
    LifetimeNotEnforced,
    /// Its cloud still has to clean it before it may be used.
    Pending,
    /// It failed, or is being deleted.
    Failed,
}

/// A refusal: its cause, and the cloud's own name for it, for records and
/// people (never matched on).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refused {
    /// Why.
    pub cause: RefusalCause,
    /// The cloud's own name for why, such as `wrong_environment`.
    pub detail: &'static str,
}

/// What a creation answered: the machine, what it was proven to run, and
/// whether it was refused. A refused machine is still named, so the caller
/// can record it and remove it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Made {
    machine: MachineRef,
    proven: Proven,
    refusal: Option<Refused>,
}
impl Made {
    /// A creation's answer, as an adapter makes it: the machine the cloud
    /// calls `id`, carrying `key`.
    pub fn new(
        key: MachineKey,
        id: impl Into<String>,
        proven: Proven,
        refusal: Option<Refused>,
    ) -> Self {
        Self {
            machine: MachineRef::new(key).with_id(id),
            proven,
            refusal,
        }
    }
    /// The machine, with its cloud's id. Save it.
    pub fn machine(&self) -> &MachineRef {
        &self.machine
    }
    /// What it was proven to run; for a refused machine, what it reported
    /// or what was asked for. Pass it to [`crate::ports::IMachines::ready`]
    /// only when it was not refused.
    pub fn proven(&self) -> &Proven {
        &self.proven
    }
    /// Why it was refused, if it was.
    pub fn refusal(&self) -> Option<&Refused> {
        self.refusal.as_ref()
    }
}

/// Why a machine is being stopped, for its cloud's records.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopReason {
    /// Nothing used it for the caller's idle time.
    Idle,
    /// Its work was closed.
    Closed,
    /// It was woken to be checked or used and could not be.
    NotReady,
    /// It was refused, or its check did not finish.
    NotAdmitted,
}

/// Whether an operation that failed changed anything.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Applied {
    /// Nothing changed, and nothing will because of it.
    No,
    /// Something may have changed, or still may. Ask again, or read where the
    /// machine stands.
    Unknown,
}

/// Why a machine operation did not succeed, on whichever cloud. It never
/// holds the cloud's own words.
///
/// All of [`crate::ports::IMachines`] shares it: a cloud can fail in the same
/// ways whatever it is asked, and an application handles them the same way.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum MachineError {
    /// The request, key or proof could not be used as given; nothing was
    /// changed.
    #[error("invalid input")]
    InvalidInput,
    /// The cloud cannot do this, as its [`Limits`] say; nothing was asked of
    /// it.
    #[error("not offered by this cloud: {0:?}")]
    NotOffered(Need),
    /// The machine's key was given up: no machine is made or used under it
    /// again.
    #[error("the machine's key was given up")]
    KeyRetired,
    /// The machine is held for a move, or for another move than the one
    /// named. It stays stopped until that move releases it.
    #[error("held for a move")]
    Held,
    /// The move was already released on this machine. It takes no further
    /// part in it.
    #[error("the move has ended on this machine")]
    MoveEnded,
    /// The snapshot's key already names a snapshot of another machine.
    #[error("the key names another machine's snapshot")]
    KeyTaken,
    /// The machine must be running for this, and is not.
    #[error("not running")]
    NotRunning,
    /// What the machine holds is more than one snapshot may.
    #[error("too large for a snapshot")]
    TooLarge,
    /// The caller's own record of retired keys could not be read or written.
    #[error("the record of retired keys failed")]
    Records,
    /// The cloud does not know the machine, image or template.
    #[error("missing")]
    Missing,
    /// The cloud refused the caller's credential.
    #[error("unauthorized")]
    Unauthorized,
    /// The account's balance or limits do not allow it.
    #[error("the account's balance or limits do not allow it")]
    Funds,
    /// The account's environment is absent or not in a supported posture.
    #[error("environment unavailable")]
    EnvironmentUnavailable,
    /// The machine was refused.
    #[error("not admitted: {}", .0.detail)]
    AdmissionRejected(Refused),
    /// A machine may or may not have been made: ask again with the same key.
    #[error("provisioning uncertain")]
    ProvisioningUncertain,
    /// More than one machine carries the key, and none is chosen. Asking
    /// again does not settle it: remove the key's machines and use a new key.
    #[error("ambiguous: more than one machine carries the key")]
    Ambiguous,
    /// The machine did not become ready, or stop, within the budget.
    #[error("timed out")]
    Timeout,
    /// Anything else the cloud or the network did.
    #[error("the cloud failed")]
    Provider,
}

impl MachineError {
    /// Whether the operation may have changed something. [`Applied::No`] only
    /// for what means it in every operation, so an `Unknown` may still have
    /// changed nothing.
    pub fn applied(&self) -> Applied {
        match self {
            Self::InvalidInput
            | Self::NotOffered(_)
            | Self::NotRunning
            | Self::Held
            | Self::MoveEnded
            | Self::KeyTaken
            | Self::TooLarge => Applied::No,
            Self::KeyRetired
            | Self::Records
            | Self::Missing
            | Self::Unauthorized
            | Self::Funds
            | Self::EnvironmentUnavailable
            | Self::AdmissionRejected(_)
            | Self::ProvisioningUncertain
            | Self::Ambiguous
            | Self::Timeout
            | Self::Provider => Applied::Unknown,
        }
    }
}

/// Where a machine stands as [`crate::providers`]' own machine types report
/// it to a caller that does not use [`crate::ports::IMachines`], which answers
/// a [`MachineState`] instead. Only [`Rest::Resting`] says a stop took effect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rest {
    /// Not at rest: it runs, starts, failed in a way the cloud may still
    /// recover, or is in a state this SDK does not know.
    Running,
    /// A stop has been taken and is under way.
    Stopping,
    /// Stopped or asleep: nothing of the caller's runs on it. An Agent37
    /// instance asleep wakes on its next request.
    Resting,
    /// Deleted, being deleted, or unknown to the cloud.
    Gone,
}

#[cfg(test)]
#[path = "machines_tests.rs"]
mod tests;
