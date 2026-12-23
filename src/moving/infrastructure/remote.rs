//! A folder on another machine.
use super::{
    serve::{SERVE_ARGUMENT, WORKING_EVERY},
    wire::{receive, send, text, Answer, Reply, Request, VERSION},
};
use crate::{
    domain::machines::MoveKey,
    moving::{Blob, Checkpoint, IFolder, MoveError, Need, Packed, Piece, Standing},
    ports::{ConnectionInput, ConnectionOutput, IConnection, IConnectionProcess},
};
use async_trait::async_trait;
use std::{borrow::Cow, collections::BTreeMap, sync::Arc, time::Duration};
use tokio::{sync::Mutex, time::timeout};

type Result<T> = std::result::Result<T, MoveError>;

/// How long the other side may say nothing.
const SILENCE: Duration = Duration::from_secs(WORKING_EVERY.as_secs() * 6);

/// A folder on another machine, asked through a connection to it.
///
/// Once anything goes wrong on the way, every call answers
/// [`MoveError::Lost`]: open another one and repeat the step. A step the other
/// machine had started may have been done, or still go on there; the repeated
/// one waits for it.
pub struct RemoteFolder {
    line: Mutex<Option<Line>>,
}
struct Line {
    input: ConnectionInput,
    output: ConnectionOutput,
    _process: Option<Box<dyn IConnectionProcess>>,
}
impl RemoteFolder {
    /// Open the folder `root` on the machine `connection` leads to.
    /// `supervisor` is the path of a `workspace-supervisor` there that is built
    /// from this version, with `portability`.
    ///
    /// # Errors
    /// [`MoveError::Lost`] when it does not answer, also when the folder or the
    /// supervisor is missing there.
    pub async fn connect(
        connection: Arc<dyn IConnection>,
        supervisor: &str,
        root: &str,
    ) -> Result<Self> {
        let command = format!(
            "exec {} {SERVE_ARGUMENT} {}",
            quoted(supervisor),
            quoted(root)
        );
        let stream = connection
            .stream(&command, None)
            .await
            .map_err(|_| MoveError::Lost)?;
        Self::greet(Line {
            input: stream.input,
            output: stream.output,
            _process: Some(stream.process),
        })
        .await
    }
    /// Ask a [`super::serve`] at the other end of two streams.
    ///
    /// # Errors
    /// As for [`Self::connect`].
    pub async fn over(input: ConnectionInput, output: ConnectionOutput) -> Result<Self> {
        Self::greet(Line {
            input,
            output,
            _process: None,
        })
        .await
    }
    async fn greet(mut line: Line) -> Result<Self> {
        match line.next().await? {
            (Reply::Hello { version: VERSION }, _) => Ok(Self {
                line: Mutex::new(Some(line)),
            }),
            (Reply::Hello { .. }, _) => Err(MoveError::InvalidInput(
                "the other machine has another version of the supervisor".into(),
            )),
            _ => Err(MoveError::Lost),
        }
    }
    async fn ask(&self, request: Request<'_>, bytes: &[u8]) -> Result<(Answer, Vec<u8>)> {
        let request = text(&request)?;
        let mut kept = self.line.lock().await;
        // Out of its place until the answer came, so a call that fails or is
        // dropped half way leaves no answer for the next one to take.
        let mut line = kept.take().ok_or(MoveError::Lost)?;
        let sent = timeout(SILENCE, send(&mut line.input, &request, bytes)).await;
        if !matches!(sent, Ok(Ok(()))) {
            return Err(MoveError::Lost);
        }
        loop {
            match line.next().await? {
                (Reply::Working, _) => {}
                (Reply::Answer(answer), bytes) => {
                    *kept = Some(line);
                    return Ok((*answer, bytes));
                }
                (Reply::Failed(error), _) => {
                    *kept = Some(line);
                    return Err(error);
                }
                (Reply::Hello { .. }, _) => return Err(MoveError::Lost),
            }
        }
    }
    async fn done(&self, request: Request<'_>, bytes: &[u8]) -> Result<()> {
        match self.ask(request, bytes).await? {
            (Answer::Done, _) => Ok(()),
            _ => Err(MoveError::Lost),
        }
    }
}
impl Line {
    async fn next(&mut self) -> Result<(Reply, Vec<u8>)> {
        match timeout(SILENCE, receive(&mut self.output)).await {
            Ok(Ok(Some(frame))) => Ok(frame),
            _ => Err(MoveError::Lost),
        }
    }
}
/// `word` as one word of a POSIX shell.
fn quoted(word: &str) -> String {
    format!("'{}'", word.replace('\'', "'\\''"))
}

#[async_trait]
impl IFolder for RemoteFolder {
    async fn standing(&self) -> Result<Standing> {
        match self.ask(Request::Standing, &[]).await? {
            (Answer::Standing(standing), _) => Ok(standing),
            _ => Err(MoveError::Lost),
        }
    }
    async fn leave(&self, moving: &MoveKey) -> Result<Checkpoint> {
        match self.ask(Request::Leave(Cow::Borrowed(moving)), &[]).await? {
            (Answer::Checkpoint(checkpoint), _) => Ok(checkpoint),
            _ => Err(MoveError::Lost),
        }
    }
    async fn read(&self, moving: &MoveKey, pieces: &[Piece]) -> Result<Vec<u8>> {
        let request = Request::Read(Cow::Borrowed(moving), Cow::Borrowed(pieces));
        match self.ask(request, &[]).await? {
            (Answer::Bytes, bytes) => Ok(bytes),
            _ => Err(MoveError::Lost),
        }
    }
    async fn pack(&self, moving: &MoveKey, has: &BTreeMap<String, Vec<String>>) -> Result<Packed> {
        let request = Request::Pack(Cow::Borrowed(moving), Cow::Borrowed(has));
        match self.ask(request, &[]).await? {
            (Answer::Packed(packed), _) => Ok(packed),
            _ => Err(MoveError::Lost),
        }
    }
    async fn unchanged(&self, moving: &MoveKey) -> Result<()> {
        self.done(Request::Unchanged(Cow::Borrowed(moving)), &[])
            .await
    }
    async fn need(&self, moving: &MoveKey, checkpoint: &Checkpoint) -> Result<Need> {
        let request = Request::Need(Cow::Borrowed(moving), Cow::Borrowed(checkpoint));
        match self.ask(request, &[]).await? {
            (Answer::Need(need), _) => Ok(need),
            _ => Err(MoveError::Lost),
        }
    }
    async fn received(&self, moving: &MoveKey, blobs: &[Blob]) -> Result<Vec<u64>> {
        let request = Request::Received(Cow::Borrowed(moving), Cow::Borrowed(blobs));
        match self.ask(request, &[]).await? {
            (Answer::Received(received), _) if received.len() == blobs.len() => Ok(received),
            _ => Err(MoveError::Lost),
        }
    }
    async fn write(&self, moving: &MoveKey, pieces: &[Piece], bytes: Vec<u8>) -> Result<()> {
        let request = Request::Write(Cow::Borrowed(moving), Cow::Borrowed(pieces));
        self.done(request, &bytes).await
    }
    async fn arrive(&self, moving: &MoveKey, packed: &Packed) -> Result<()> {
        let request = Request::Arrive(Cow::Borrowed(moving), Cow::Borrowed(packed));
        self.done(request, &[]).await
    }
    async fn release(&self, moving: &MoveKey) -> Result<()> {
        self.done(Request::Release(Cow::Borrowed(moving)), &[])
            .await
    }
    async fn vacate(&self, moving: &MoveKey) -> Result<()> {
        self.done(Request::Vacate(Cow::Borrowed(moving)), &[]).await
    }
    async fn kept(&self) -> Result<Vec<MoveKey>> {
        match self.ask(Request::Kept, &[]).await? {
            (Answer::Kept(kept), _) => Ok(kept),
            _ => Err(MoveError::Lost),
        }
    }
    async fn let_go(&self, moving: &MoveKey) -> Result<()> {
        self.done(Request::LetGo(Cow::Borrowed(moving)), &[]).await
    }
}
