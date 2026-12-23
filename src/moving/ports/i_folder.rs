//! One end of a move, on this machine or another.
use crate::{
    domain::machines::MoveKey,
    moving::{Blob, Checkpoint, MoveError, Need, Piece, Standing},
};
use async_trait::async_trait;
use std::collections::BTreeMap;

/// The git objects a destination does not have, by repository, each as one
/// pack. A repository with nothing new is not named.
pub type Packed = BTreeMap<String, Blob>;

/// A project's folder that can be held for a move. [`super::Mover`] is what
/// calls it.
///
/// `leave`, `arrive` and `release` mean what they mean on
/// [`crate::ports::IMachines`], for one folder instead of a whole machine:
/// other work on the same machine goes on. The hold and the moves that are over
/// are kept in the folder and read by the step that acts, so a step that comes
/// late changes nothing.
///
/// Every step can be repeated after any error, and also after its caller
/// stopped waiting: steps on one folder run one after another.
#[async_trait]
pub trait IFolder: Send + Sync {
    /// Where the folder stands now.
    ///
    /// # Errors
    /// Any failure to read it. Never a guess.
    async fn standing(&self) -> Result<Standing, MoveError>;

    /// Hold the folder as the source of `moving`, wait until nothing works in
    /// it, and then take its checkpoint. Asked again for the same move, it
    /// answers the same one.
    ///
    /// # Errors
    /// [`MoveError::Busy`] when a program did not stop in time: the folder
    /// stays held, so no other can start. [`MoveError::Refused`] for files
    /// that cannot be moved. [`MoveError::Held`], [`MoveError::Away`] and
    /// [`MoveError::MoveEnded`] with nothing changed.
    async fn leave(&self, moving: &MoveKey) -> Result<Checkpoint, MoveError>;

    /// The bytes of `pieces`, one after another, at most
    /// [`crate::moving::MAX_BATCH`] together. The receiver checks them.
    ///
    /// # Errors
    /// [`MoveError::InvalidInput`] for a blob the checkpoint does not name;
    /// [`MoveError::Changed`] when the file is shorter now.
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

    /// Make sure the source is still what its checkpoint says.
    ///
    /// # Errors
    /// [`MoveError::Changed`] when something was written all the same, for
    /// example by an editor.
    async fn unchanged(&self, moving: &MoveKey) -> Result<(), MoveError>;

    /// Hold the folder as the destination of `moving` and say what it still
    /// needs of `checkpoint`. Nothing in the folder is changed.
    ///
    /// # Errors
    /// [`MoveError::HasWork`] unless the folder is empty or exactly what it was
    /// when its work last left it; [`MoveError::NoSpace`];
    /// [`MoveError::Refused`] for names its disk cannot tell apart, or for a
    /// branch that changed on both sides. It stays held: give the move up to
    /// open it again.
    async fn need(&self, moving: &MoveKey, checkpoint: &Checkpoint) -> Result<Need, MoveError>;

    /// How many bytes of each of `blobs` have been received.
    ///
    /// # Errors
    /// Any failure to read it.
    async fn received(&self, moving: &MoveKey, blobs: &[Blob]) -> Result<Vec<u64>, MoveError>;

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
    /// After any error, ask again to go on, or [`Self::vacate`] to put back
    /// what was there.
    async fn arrive(&self, moving: &MoveKey, packed: &Packed) -> Result<(), MoveError>;

    /// End `moving` here for good, and let programs work: in the source of a
    /// move that was given up, or in a destination where all has arrived. The
    /// decision is saved first.
    ///
    /// # Errors
    /// [`MoveError::Held`] when it is held for another move.
    async fn release(&self, moving: &MoveKey) -> Result<(), MoveError>;

    /// End `moving` here for good, and leave the work to the other folder. A
    /// source stays shut, with its files, until a move brings the work back. A
    /// destination gets back what it had. The decision is saved first.
    ///
    /// # Errors
    /// As for [`Self::release`]. After any other error it is still held.
    async fn vacate(&self, moving: &MoveKey) -> Result<(), MoveError>;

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
