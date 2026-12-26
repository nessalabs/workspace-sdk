//! The order of a move. Its rules are in `docs/state/folder-move.md`.
use crate::{
    domain::machines::MoveKey,
    moving::{
        Blob, Decision, End, IFolder, IMoveRecords, LeftBehind, MoveError, Need, Packed, Piece,
        Secrets, MAX_BATCH,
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
    /// files, hooks. Nothing of it was copied. `None` when an earlier call
    /// finished the move and its answer was lost: it can no longer be told.
    pub left_behind: Option<Vec<LeftBehind>>,
}

/// Carries the files of one piece of work from one folder to another.
///
/// Both [`Self::carry`] and [`Self::give_up`] can be asked again after any
/// error or crash, by any process that has the same records, and go on where
/// the last one stopped. The caller saves the move's key and its two folders
/// before it asks for the first time.
///
/// A key stands for one move, in one direction, between these two folders. The
/// way back is another move with a key of its own.
#[derive(Clone)]
pub struct Mover {
    records: Arc<dyn IMoveRecords>,
    secrets: Secrets,
}
impl Mover {
    /// Save decisions in `records`. Secrets stay on their machine.
    pub fn new(records: Arc<dyn IMoveRecords>) -> Self {
        Self {
            records,
            secrets: Secrets::Stay,
        }
    }
    /// Choose what the moves this one carries do with secrets. A move that is
    /// asked for again has to be asked with the same choice.
    #[must_use]
    pub fn secrets(mut self, secrets: Secrets) -> Self {
        self.secrets = secrets;
        self
    }

    /// Bring everything from `from` to `to`, and let the work go on there. The
    /// caller asks the programs in `from` to stop first: no new one can start.
    ///
    /// On success the work is open in `to` and shut in `from`, which keeps its
    /// files until a move brings the work back.
    ///
    /// # Errors
    /// Any error of [`IFolder`]. Before the decision is saved, folders that were
    /// reached stay held: [`Self::give_up`] opens them again, and nothing is
    /// lost. [`MoveError`] says after which errors asking again helps.
    ///
    /// [`MoveError::InvalidInput`] when the move began with another choice about
    /// secrets. Ask again with that one, or give the move up.
    ///
    /// [`MoveError::Decided`] when the move was given up; both folders were
    /// told. After the decision only the telling is left, and asking again
    /// finishes it.
    pub async fn carry(
        &self,
        moving: &MoveKey,
        from: &dyn IFolder,
        to: &dyn IFolder,
    ) -> Result<Carried> {
        match self.records.decision(moving).await? {
            Some(Decision::Moved) => {
                // The work goes on also when the source cannot be reached.
                let source = async {
                    // The checkpoint is gone from the source once it was told.
                    let left_behind = match from.leave(moving, self.secrets).await {
                        Ok(checkpoint) => Some(checkpoint.left_behind),
                        Err(MoveError::MoveEnded) => None,
                        Err(error) => return Err(error),
                    };
                    from.vacate(moving, End::Source).await?;
                    Ok(left_behind)
                };
                let (opened, left_behind) =
                    tokio::join!(to.release(moving, End::Destination), source);
                opened?;
                let left_behind = left_behind?;
                return Ok(Carried { left_behind });
            }
            Some(Decision::Returned) => {
                self.tell(moving, Decision::Returned, Some(from), Some(to))
                    .await?;
                return Err(MoveError::Decided(Decision::Returned));
            }
            None => {}
        }
        let checkpoint = from.leave(moving, self.secrets).await?;
        // The other machine says what it did, which may not be what was asked.
        if checkpoint.secrets != self.secrets {
            return Err(MoveError::InvalidInput(
                "the move began with another choice about secrets".into(),
            ));
        }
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
        self.tell(moving, stands, Some(from), Some(to)).await?;
        match stands {
            Decision::Moved => Ok(Carried {
                left_behind: Some(checkpoint.left_behind),
            }),
            Decision::Returned => Err(MoveError::Decided(stands)),
        }
    }

    /// Leave the work where it was. `to` gets back what it had.
    ///
    /// Both folders are told at the same time, so neither waits for a machine
    /// that is slow or gone. `None` stands for one that cannot even be opened:
    /// the other is told, and the answer is [`MoveError::Lost`]. When the move
    /// was decided before, this tells that decision, so it also opens the
    /// destination of a move whose source is gone.
    ///
    /// A folder that was not told stays held until this succeeds. It waits for
    /// a machine as long as that says it is working. The caller can stop
    /// waiting at any time and ask again.
    ///
    /// # Errors
    /// [`MoveError::Decided`] when the move had been decided the other way
    /// before; both folders were told. After any other error ask again.
    pub async fn give_up(
        &self,
        moving: &MoveKey,
        from: Option<&dyn IFolder>,
        to: Option<&dyn IFolder>,
    ) -> Result<()> {
        let stands = self.records.decide(moving, Decision::Returned).await?;
        self.tell(moving, stands, from, to).await?;
        match stands {
            Decision::Returned => Ok(()),
            Decision::Moved => Err(MoveError::Decided(stands)),
        }
    }

    /// Tell both folders. The decision is saved, so neither has to wait for the
    /// other.
    async fn tell(
        &self,
        moving: &MoveKey,
        decision: Decision,
        from: Option<&dyn IFolder>,
        to: Option<&dyn IFolder>,
    ) -> Result<()> {
        let moved = decision == Decision::Moved;
        let (source, destination) = tokio::join!(
            tell(from, moving, End::Source, !moved),
            tell(to, moving, End::Destination, moved)
        );
        source.and(destination)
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
        let packs = to.need_packs(moving, &packed).await?;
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

/// Tell one folder whether the work goes on in it.
async fn tell(
    folder: Option<&dyn IFolder>,
    moving: &MoveKey,
    end: End,
    goes_on: bool,
) -> Result<()> {
    let folder = folder.ok_or(MoveError::Lost)?;
    if goes_on {
        folder.release(moving, end).await
    } else {
        folder.vacate(moving, end).await
    }
}
