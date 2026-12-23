//! The order of a move. Its rules are in `docs/state/folder-move.md`.
use crate::{
    domain::machines::MoveKey,
    moving::{
        Blob, Decision, IFolder, IMoveRecords, LeftBehind, MoveError, Need, Packed, Piece,
        MAX_BATCH,
    },
};
use std::sync::Arc;

type Result<T> = std::result::Result<T, MoveError>;

/// Pieces in one batch, however small they are.
const MAX_PIECES: usize = 4096;

/// What a finished move answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Carried {
    /// What stayed on the source, for the person to know: secrets, ignored
    /// files, hooks. Nothing of it was copied.
    pub left_behind: Vec<LeftBehind>,
}

/// Carries the files of one piece of work from one folder to another.
///
/// Both [`Self::carry`] and [`Self::give_up`] can be asked again after any
/// error or crash, by any process that has the same records, and go on where
/// the last one stopped. The caller saves the move's key and its two folders
/// before it asks for the first time.
#[derive(Clone)]
pub struct Mover {
    records: Arc<dyn IMoveRecords>,
}
impl Mover {
    /// Save decisions in `records`.
    pub fn new(records: Arc<dyn IMoveRecords>) -> Self {
        Self { records }
    }

    /// Bring everything from `from` to `to`, and let the work go on there. The
    /// caller asks the programs in `from` to stop first: no new one can start.
    ///
    /// On success the work is open in `to` and shut in `from`, which keeps its
    /// files until a move brings the work back.
    ///
    /// # Errors
    /// Before the decision is saved, any error leaves both folders held: ask
    /// again, or [`Self::give_up`]. [`MoveError::Decided`] when the move was
    /// given up; both folders were told. After the decision only the telling is
    /// left, and asking again finishes it.
    pub async fn carry(
        &self,
        moving: &MoveKey,
        from: &dyn IFolder,
        to: &dyn IFolder,
    ) -> Result<Carried> {
        match self.records.decision(moving).await? {
            Some(Decision::Moved) => {
                // The work goes on also when the source cannot be reached.
                to.release(moving).await?;
                // The checkpoint is gone from the source once it was told.
                let left_behind = match from.leave(moving).await {
                    Ok(checkpoint) => checkpoint.left_behind,
                    Err(MoveError::MoveEnded) => Vec::new(),
                    Err(error) => return Err(error),
                };
                from.vacate(moving).await?;
                return Ok(Carried { left_behind });
            }
            Some(Decision::Returned) => {
                self.tell(moving, Decision::Returned, from, to).await?;
                return Err(MoveError::Decided(Decision::Returned));
            }
            None => {}
        }
        let checkpoint = from.leave(moving).await?;
        let need = to.need(moving, &checkpoint).await?;
        if let Err(error) = self.bring(moving, from, to, &need).await {
            // Bytes that do not fit their name were damaged on the way, or the
            // file changed: only the source can tell.
            if matches!(error, MoveError::Damaged(_)) {
                from.unchanged(moving).await?;
            }
            return Err(error);
        }
        // Programs that ask nobody, such as editors, are seen here.
        from.unchanged(moving).await?;
        let stands = self.records.decide(moving, Decision::Moved).await?;
        self.tell(moving, stands, from, to).await?;
        match stands {
            Decision::Moved => Ok(Carried {
                left_behind: checkpoint.left_behind,
            }),
            Decision::Returned => Err(MoveError::Decided(stands)),
        }
    }

    /// Leave the work where it was. `to` gets back what it had.
    ///
    /// `from` is told first, so that work goes on there also when `to` cannot
    /// be reached. `to` stays held until this succeeds.
    ///
    /// # Errors
    /// [`MoveError::Decided`] when the move had been decided the other way
    /// before; both folders were told. After any other error ask again.
    pub async fn give_up(
        &self,
        moving: &MoveKey,
        from: &dyn IFolder,
        to: &dyn IFolder,
    ) -> Result<()> {
        let stands = self.records.decide(moving, Decision::Returned).await?;
        self.tell(moving, stands, from, to).await?;
        match stands {
            Decision::Returned => Ok(()),
            Decision::Moved => Err(MoveError::Decided(stands)),
        }
    }

    /// Tell both folders. The one that goes on is told first.
    async fn tell(
        &self,
        moving: &MoveKey,
        decision: Decision,
        from: &dyn IFolder,
        to: &dyn IFolder,
    ) -> Result<()> {
        let (goes_on, other) = match decision {
            Decision::Moved => (to, from),
            Decision::Returned => (from, to),
        };
        goes_on.release(moving).await?;
        other.vacate(moving).await
    }

    async fn bring(
        &self,
        moving: &MoveKey,
        from: &dyn IFolder,
        to: &dyn IFolder,
        need: &Need,
    ) -> Result<()> {
        if need.received {
            return to.arrive(moving, &Packed::new()).await;
        }
        self.send(moving, from, to, need.blobs.clone()).await?;
        let packed: Packed = from.pack(moving, &need.has).await?;
        let packs: Vec<Blob> = packed.values().cloned().collect();
        let received = to.received(moving, &packs).await?;
        let packs = packs
            .into_iter()
            .zip(received)
            .filter(|(blob, done)| *done < blob.size)
            .collect();
        self.send(moving, from, to, packs).await?;
        to.arrive(moving, &packed).await
    }
    /// Send what is missing of each blob, in batches.
    async fn send(
        &self,
        moving: &MoveKey,
        from: &dyn IFolder,
        to: &dyn IFolder,
        blobs: Vec<(Blob, u64)>,
    ) -> Result<()> {
        let mut pieces: Vec<Piece> = Vec::new();
        let mut room = MAX_BATCH as u64;
        for (blob, mut offset) in blobs {
            loop {
                let length = (blob.size.saturating_sub(offset)).min(room);
                pieces.push(Piece {
                    blob: blob.clone(),
                    offset,
                    length: length as u32,
                });
                offset += length;
                room -= length;
                if room == 0 || pieces.len() == MAX_PIECES {
                    let bytes = from.read(moving, &pieces).await?;
                    to.write(moving, &pieces, bytes).await?;
                    pieces.clear();
                    room = MAX_BATCH as u64;
                }
                if offset >= blob.size {
                    break;
                }
            }
        }
        if !pieces.is_empty() {
            let bytes = from.read(moving, &pieces).await?;
            to.write(moving, &pieces, bytes).await?;
        }
        Ok(())
    }
}
