//! How a step of a move fails.
use super::Decision;
use serde::{Deserialize, Serialize};

/// Why a folder's files cannot be moved as they are. No file was changed.
/// Giving the move up also puts back branches it had changed before it met
/// what [`Self::ChangedOnBoth`] and [`Self::CheckedOutElsewhere`] name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[non_exhaustive]
pub enum Refusal {
    /// A name that is not UTF-8, or longer than a path may be.
    #[error("a name that cannot be moved: {0}")]
    Name(String),
    /// Two names that the destination's disk cannot tell apart, such as
    /// `Readme` and `README` on most Macs. This is one of them.
    #[error("another name differs from this one only in case or accents: {0}")]
    NamesCollide(String),
    /// A file its owner cannot read, or a folder its owner cannot open. It
    /// could be neither checked nor copied.
    #[error("its owner cannot read it: {0:?}")]
    Unreadable(String),
    /// This machine has a file of its own here, one that never travels, and
    /// another one arrives with the same name, or the folder it is in did not
    /// come back. Move this machine's away first.
    #[error("this machine keeps a file of its own here: {0:?}")]
    OwnFile(String),
    /// A folder that git would take for a repository although it has no
    /// `.git`. Its settings could run a program on the other machine.
    #[error("plain files that form a repository: {0:?}")]
    BareRepository(String),
    /// More entries, or a longer list of them, than one move takes.
    #[error("too many files")]
    TooMany,
    /// A repository that fetches missing objects when it needs them. What is
    /// missing cannot be carried.
    #[error("a partial clone cannot be moved: {0:?}")]
    PartialClone(String),
    /// A repository is kept on the disk in a way that could not come back
    /// whole, for example because a nested one has worktrees. This says which
    /// and why.
    #[error("a repository that cannot be moved as it is kept: {0}")]
    Layout(String),
    /// A `.gitignore` or `.workspaceignore` that cannot be read, so nobody
    /// knows what stays.
    #[error("rules about what to ignore that cannot be read: {0}")]
    IgnoreRules(String),
    /// `.git` is a link or not a repository git can read, or the repository was
    /// made again in another format on the other machine.
    #[error("not a readable repository: {0:?}")]
    Repository(String),
    /// The same branch, tag or setting changed on both machines.
    #[error("changed on both machines: {0}")]
    ChangedOnBoth(String),
    /// The move changes a branch that another worktree of the destination's
    /// repository has checked out.
    #[error("checked out in another worktree: {0}")]
    CheckedOutElsewhere(String),
}

/// Why a step of a move did not succeed.
///
/// Every step can be asked again after any error, and a move goes on where it
/// stopped. What helps after an error:
///
/// - [`Self::Lost`], [`Self::Busy`], [`Self::Damaged`], and [`Self::NoSpace`],
///   [`Self::Disk`], [`Self::Git`] and [`Self::Records`] once their cause is
///   gone: ask again.
/// - [`Self::HasWork`] and [`Self::Refused`]: remove the cause and ask again.
///   If the destination refuses something of the source, give up: the
///   checkpoint is taken already.
/// - [`Self::Changed`] and [`Self::Disturbed`]: give up. What someone wrote is
///   kept.
/// - [`Self::Held`]: end the other move first. [`Self::Away`]: work where it
///   went, or bring it back.
/// - [`Self::MoveEnded`] and [`Self::Decided`]: nothing is left to do.
/// - [`Self::InvalidInput`]: a program did something wrong, and asking again
///   does not help. Give up to open the folders.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[non_exhaustive]
pub enum MoveError {
    /// The folder is held for a move, or for another move than the one named.
    #[error("held for a move")]
    Held,
    /// The work of this folder has moved away. It stays shut until a move
    /// brings it back.
    #[error("the work has moved away from this folder")]
    Away,
    /// The move was already ended on this folder.
    #[error("the move has ended on this folder")]
    MoveEnded,
    /// The move was decided the other way.
    #[error("the move was already decided: {0:?}")]
    Decided(Decision),
    /// A program still works in the folder, git is in the middle of something
    /// there, a repository changed while it was copied, or another step of a move
    /// did not end in time.
    #[error("still in use: {0}")]
    Busy(String),
    /// The source changed after its checkpoint was taken.
    #[error("changed since the checkpoint: {0}")]
    Changed(String),
    /// The destination holds something that did not come from an earlier move.
    /// It is never replaced.
    #[error("the destination has work of its own: {0}")]
    HasWork(String),
    /// The destination's disk has too little room. Nothing was changed.
    #[error("not enough room: {needed} bytes are needed, {free} are free")]
    NoSpace {
        /// What the move needs, in bytes.
        needed: u64,
        /// What is free, in bytes.
        free: u64,
    },
    /// The files cannot be moved as they are.
    #[error("{0}")]
    Refused(Refusal),
    /// Someone changed the destination since it was looked at. When
    /// the move is given up, what was there comes back and the change is kept.
    #[error("changed since it was looked at: {0}")]
    Disturbed(String),
    /// Received bytes are not the ones the checkpoint names. They were thrown
    /// away.
    #[error("damaged on the way: {0}")]
    Damaged(String),
    /// A step was asked out of order, or with something this move does not
    /// have.
    #[error("invalid input: {0}")]
    InvalidInput(String),
    /// The other machine did not answer. The step may have been done.
    #[error("the connection was lost")]
    Lost,
    /// The disk failed. When it is full, that is said here too.
    #[error("the disk failed: {0}")]
    Disk(String),
    /// git failed or is missing.
    #[error("git failed: {0}")]
    Git(String),
    /// The caller's record of decisions could not be read or written.
    #[error("the record of decisions failed: {0}")]
    Records(String),
}
impl From<std::io::Error> for MoveError {
    fn from(error: std::io::Error) -> Self {
        Self::Disk(error.to_string())
    }
}
impl From<Refusal> for MoveError {
    fn from(refusal: Refusal) -> Self {
        Self::Refused(refusal)
    }
}
