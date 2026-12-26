//! The other machine's side: one folder, asked over a pair of streams.
use super::wire::{receive, send, text, Answer, Reply, Request, VERSION};
use crate::moving::{IFolder, MoveError};
use std::{future::Future, io, pin::pin, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    time::{interval_at, Instant},
};

/// The `workspace-supervisor` argument that serves the folder named after it
/// over standard input and output. [`super::RemoteFolder::connect`] uses it.
pub const SERVE_ARGUMENT: &str = "--serve-folder";

/// How often a side that is still receiving or working says so.
pub(crate) const WORKING_EVERY: Duration = Duration::from_secs(5);

/// How long the asking side may be gone before this one ends. A person's
/// computer that sleeps has lost its connection long before.
const PATIENCE: Duration = Duration::from_secs(60 * 60);

/// Answer a [`super::RemoteFolder`]'s requests to `folder`, one after another,
/// until `input` ends.
///
/// # Errors
/// When either stream fails or brings something else than requests. A step
/// that had started goes on to its end.
pub async fn serve(
    folder: &dyn IFolder,
    mut input: impl AsyncRead + Unpin,
    mut output: impl AsyncWrite + Unpin,
) -> io::Result<()> {
    let ready = |reply: &Reply| text(reply).map_err(io::Error::other);
    send(
        &mut output,
        &ready(&Reply::Hello { version: VERSION })?,
        &[],
        PATIENCE,
    )
    .await?;
    let working = ready(&Reply::Working)?;
    loop {
        // A long request can be on a slow line for minutes after it was sent.
        let asked = receive::<Request<'static>>(&mut input, PATIENCE);
        let Some((request, bytes)) = saying(&working, &mut output, asked).await?? else {
            return Ok(());
        };
        let answered = saying(&working, &mut output, answer(folder, request, bytes)).await?;
        let (reply, bytes) = match answered {
            Ok((answer, bytes)) => (Reply::Answer(Box::new(answer)), bytes),
            Err(error) => (Reply::Failed(error), Vec::new()),
        };
        match text(&reply) {
            Ok(text) => send(&mut output, &text, &bytes, PATIENCE).await?,
            Err(error) => send(&mut output, &ready(&Reply::Failed(error))?, &[], PATIENCE).await?,
        }
    }
}
/// Say `working` now and then until `done` is.
async fn saying<T>(
    working: &[u8],
    output: &mut (impl AsyncWrite + Unpin),
    done: impl Future<Output = T>,
) -> io::Result<T> {
    let mut done = pin!(done);
    let mut tick = interval_at(Instant::now() + WORKING_EVERY, WORKING_EVERY);
    loop {
        tokio::select! {
            answer = &mut done => return Ok(answer),
            _ = tick.tick() => send(output, working, &[], PATIENCE).await?,
        }
    }
}

async fn answer(
    folder: &dyn IFolder,
    request: Request<'static>,
    bytes: Vec<u8>,
) -> Result<(Answer, Vec<u8>), MoveError> {
    let answer = match request {
        Request::Standing => Answer::Standing(folder.standing().await?),
        Request::Leave(moving, secrets) => {
            Answer::Checkpoint(folder.leave(&moving, secrets).await?)
        }
        Request::Read(moving, pieces) => {
            return Ok((Answer::Bytes, folder.read(&moving, &pieces).await?))
        }
        Request::Pack(moving, has) => Answer::Packed(folder.pack(&moving, &has).await?),
        Request::Unchanged(moving) => done(folder.unchanged(&moving).await)?,
        Request::Need(moving, checkpoint) => Answer::Need(folder.need(&moving, &checkpoint).await?),
        Request::NeedPacks(moving, packed) => {
            Answer::NeedPacks(folder.need_packs(&moving, &packed).await?)
        }
        Request::Write(moving, pieces) => done(folder.write(&moving, &pieces, bytes).await)?,
        Request::Arrive(moving, packed) => done(folder.arrive(&moving, &packed).await)?,
        Request::Release(moving, end) => done(folder.release(&moving, end).await)?,
        Request::Vacate(moving, end) => done(folder.vacate(&moving, end).await)?,
        Request::Kept => Answer::Kept(folder.kept().await?),
        Request::LetGo(moving) => done(folder.let_go(&moving).await)?,
    };
    Ok((answer, Vec::new()))
}
fn done(result: Result<(), MoveError>) -> Result<Answer, MoveError> {
    result.map(|()| Answer::Done)
}
