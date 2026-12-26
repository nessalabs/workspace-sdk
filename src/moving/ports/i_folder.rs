//! One end of a move, on this machine or another.
use crate::{
    domain::machines::MoveKey,
    moving::{Blob, Checkpoint, End, MoveError, Need, Piece, Secrets, Standing},
};
use async_trait::async_trait;
use std::collections::BTreeMap;

/// The git objects a destination does not have, by repository, each as one
/// pack. A repository with nothing new is not named.
pub type Packed = BTreeMap<String, Blob>;

/// A project's folder that can be held for a move. [`crate::moving::Mover`]
/// asks the steps of a move; `standing`, `kept` and `let_go` are for the
/// application.
///
/// `leave`, `arrive` and `release` mean what they mean on
/// [`crate::ports::IMachines`], for one folder instead of a whole machine:
/// other work on the same machine goes on. The hold and the moves that are over
/// are kept in the folder and read by the step that acts, so a step that comes
/// late changes nothing.
///
/// Every step can be repeated after any error, and also after its caller
/// stopped waiting: steps on one folder run one after another. So every step
/// can answer [`MoveError::Busy`] when the one before it goes on for too long,
/// [`MoveError::Disk`], [`MoveError::Git`] and, from another machine,
/// [`MoveError::Lost`]. A step of a move answers [`MoveError::Held`] when the
/// folder is held for another one, [`MoveError::MoveEnded`] when this one is
/// over here, and [`MoveError::InvalidInput`] when it comes out of order or the
/// folder is the other [`End`] of it.
#[async_trait]
pub trait IFolder: Send + Sync {
    /// Where the folder stands now.
    ///
    /// # Errors
    /// Any failure to read it. Never a guess.
    async fn standing(&self) -> Result<Standing, MoveError>;

    /// Hold the folder as the source of `moving`, wait until nothing works in
    /// it, and then take its checkpoint. Asked again for the same move, it
    /// answers the same one, also when `secrets` is another: what was asked first
    /// is in [`Checkpoint::secrets`].
    ///
    /// # Errors
    /// [`MoveError::Busy`] when a program did not stop in time: the folder
    /// stays held, so no other can start. [`MoveError::Refused`] for files
    /// that cannot be moved. [`MoveError::Held`], [`MoveError::Away`] and
    /// [`MoveError::MoveEnded`] with nothing changed.
    async fn leave(&self, moving: &MoveKey, secrets: Secrets) -> Result<Checkpoint, MoveError>;

    /// The bytes of `pieces`, one after another, at most
    /// [`crate::moving::MAX_BATCH`] together. The receiver checks them.
    ///
    /// # Errors
    /// [`MoveError::InvalidInput`] for a blob the checkpoint does not name;
    /// [`MoveError::Changed`] when the file is shorter now, or gone.
    async fn read(&self, moving: &MoveKey, pieces: &[Piece]) -> Result<Vec<u8>, MoveError>;

    /// Pack the objects of each repository that are missing where `has` is
    /// all there is.
    ///
    /// # Errors
    /// Any failure to pack them.
    async fn pack(
        &self,
        moving: &MoveKey,
        has: &BTreeMap<String, Vec<String>>,
    ) -> Result<Packed, MoveError>;

    /// Make sure the source is still what its checkpoint says: its files, what
    /// is checked out, staged and under way, and its own branches, tags and
    /// stashes. Not the settings and the branches of remotes, and not the
    /// branches and stashes of a repository that has other worktrees: those
    /// stay there when they changed since.
    ///
    /// # Errors
    /// [`MoveError::Changed`] when something was written all the same, for
    /// example by an editor.
    async fn unchanged(&self, moving: &MoveKey) -> Result<(), MoveError>;

    /// Hold the folder as the destination of `moving` and say what it still
    /// needs of `checkpoint`. Nothing in the folder is changed.
    ///
    /// # Errors
    /// [`MoveError::Busy`] when a program does not stop in time.
    /// [`MoveError::HasWork`] unless the folder is empty or exactly what it was
    /// when its work last left it; [`MoveError::NoSpace`], where the history of
    /// repositories is not counted yet;
    /// [`MoveError::Refused`] for names its disk cannot tell apart; for a branch,
    /// stash or setting that changed on both sides; for a file of this machine's
    /// own in the place of one that arrives; or for a repository here that
    /// cannot be replaced as it is kept. It stays held: give the move up to
    /// open it again.
    async fn need(&self, moving: &MoveKey, checkpoint: &Checkpoint) -> Result<Need, MoveError>;

    /// Which of `packed` are still to be received, and how many bytes of each
    /// were.
    ///
    /// # Errors
    /// [`MoveError::NoSpace`], now that the size of the history is known.
    async fn need_packs(
        &self,
        moving: &MoveKey,
        packed: &Packed,
    ) -> Result<Vec<(Blob, u64)>, MoveError>;

    /// Keep `bytes`, the contents of `pieces`. Each piece starts where what
    /// was received of its blob ends; one received before is skipped.
    ///
    /// # Errors
    /// [`MoveError::Damaged`] when a finished blob is not what its name says.
    /// What was received of it is thrown away.
    async fn write(
        &self,
        moving: &MoveKey,
        pieces: &[Piece],
        bytes: Vec<u8>,
    ) -> Result<(), MoveError>;

    /// Put everything in place and compare it with the checkpoint. What was
    /// there is kept until [`Self::let_go`]. Files that never travel, such as
    /// `.env`, stay where they are.
    ///
    /// # Errors
    /// [`MoveError::HasWork`] and [`MoveError::Disturbed`] when someone changed
    /// the folder meanwhile: [`Self::vacate`] puts back what was there and keeps
    /// the change. [`MoveError::Refused`] when a branch or a setting changed here
    /// too meanwhile, or a branch was checked out elsewhere. [`MoveError::Busy`] when git
    /// works in a repository here, or something in it changed while it was
    /// copied. [`MoveError::Damaged`] when
    /// received bytes did not survive on the disk: they are needed again.
    /// [`MoveError`] says after which errors asking again helps.
    async fn arrive(&self, moving: &MoveKey, packed: &Packed) -> Result<(), MoveError>;

    /// End `moving` here for good, and let programs work: in the source of a
    /// move that was given up, or in a destination where all has arrived. The
    /// decision is saved first. `end` is which of the two this folder is.
    ///
    /// # Errors
    /// [`MoveError::InvalidInput`] for a destination where not everything has
    /// arrived.
    async fn release(&self, moving: &MoveKey, end: End) -> Result<(), MoveError>;

    /// End `moving` here for good, and leave the work to the other folder. A
    /// source stays shut, with its files, until a move brings the work back. A
    /// destination gets back what it had. The decision is saved first.
    ///
    /// # Errors
    /// [`MoveError::InvalidInput`] for a source that nothing left. After an
    /// error it may still be held: ask again. [`MoveError::Busy`] also while git
    /// holds the index of a repository that stays where it is, so that nothing
    /// staged is written over.
    async fn vacate(&self, moving: &MoveKey, end: End) -> Result<(), MoveError>;

    /// The moves whose replaced files are still kept here.
    ///
    /// # Errors
    /// Any failure to read them.
    async fn kept(&self) -> Result<Vec<MoveKey>, MoveError>;

    /// Delete what was kept of `moving`. This cannot be undone. Nothing kept is
    /// accepted.
    ///
    /// # Errors
    /// [`MoveError::Held`] while the move is not over here.
    async fn let_go(&self, moving: &MoveKey) -> Result<(), MoveError>;
}
