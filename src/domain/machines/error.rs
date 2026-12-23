//! How an operation on a machine fails.
use super::{Need, Refused};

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
///
/// An adapter answers one whose [`Self::applied`] is [`Applied::No`] only when
/// the whole operation changed nothing. A cloud that refuses a later request
/// of an operation, in whatever words, is [`Self::Provider`].
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum MachineError {
    /// The request, key or proof could not be used as given; nothing was
    /// changed.
    #[error("invalid input")]
    InvalidInput,
    /// The cloud cannot do this, as its [`super::Limits`] say; nothing was asked of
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
    /// More than one machine carries the key, or more than one snapshot, and
    /// none is chosen. Asking again does not settle it: remove what the key
    /// names and use a new key.
    #[error("ambiguous: the key names more than one")]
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
            | Self::MoveEnded => Applied::No,
            Self::KeyRetired
            | Self::Records
            | Self::Missing
            | Self::Unauthorized
            | Self::Funds
            | Self::EnvironmentUnavailable
            | Self::AdmissionRejected(_)
            | Self::ProvisioningUncertain
            | Self::Ambiguous
            | Self::TooLarge
            | Self::KeyTaken
            | Self::Timeout
            | Self::Provider => Applied::Unknown,
        }
    }
}
