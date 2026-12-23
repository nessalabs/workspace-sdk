//! What two machines say to each other about one folder: a request, then
//! signs that the other side is still working, then one answer.
//!
//! Each frame is the length of its text and of its bytes, four bytes each with
//! the highest first, then the text as JSON, then the bytes.
use crate::{
    domain::machines::MoveKey,
    moving::{Blob, Checkpoint, MoveError, Need, Packed, Piece, Refusal, Standing, MAX_BATCH},
};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::{borrow::Cow, collections::BTreeMap};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

type Result<T> = std::result::Result<T, MoveError>;

/// Said first by the machine that has the folder. Both sides are built from
/// the same version of this crate.
pub(crate) const VERSION: u32 = 1;
/// The longest text of a frame. A checkpoint whose list is longer is refused
/// when it is taken.
pub(crate) const MAX_TEXT: usize = 64 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
pub(crate) enum Request<'a> {
    Standing,
    Leave(Cow<'a, MoveKey>),
    Read(Cow<'a, MoveKey>, Cow<'a, [Piece]>),
    Pack(Cow<'a, MoveKey>, Cow<'a, BTreeMap<String, Vec<String>>>),
    Unchanged(Cow<'a, MoveKey>),
    Need(Cow<'a, MoveKey>, Cow<'a, Checkpoint>),
    Received(Cow<'a, MoveKey>, Cow<'a, [Blob]>),
    Write(Cow<'a, MoveKey>, Cow<'a, [Piece]>),
    Arrive(Cow<'a, MoveKey>, Cow<'a, Packed>),
    Release(Cow<'a, MoveKey>),
    Vacate(Cow<'a, MoveKey>),
    Kept,
    LetGo(Cow<'a, MoveKey>),
}
#[derive(Serialize, Deserialize)]
pub(crate) enum Reply {
    Hello {
        version: u32,
    },
    /// Not done yet.
    Working,
    Answer(Box<Answer>),
    Failed(MoveError),
}
#[derive(Serialize, Deserialize)]
pub(crate) enum Answer {
    Done,
    Standing(Standing),
    Checkpoint(Checkpoint),
    /// The bytes follow the text.
    Bytes,
    Packed(Packed),
    Need(Need),
    Received(Vec<u64>),
    Kept(Vec<MoveKey>),
}

/// A frame's text and its length, checked before anything is sent.
pub(crate) fn text(value: &impl Serialize) -> Result<Vec<u8>> {
    let text = serde_json::to_vec(value).map_err(|e| MoveError::InvalidInput(e.to_string()))?;
    if text.len() > MAX_TEXT {
        return Err(Refusal::TooMany.into());
    }
    Ok(text)
}
pub(crate) async fn send(
    to: &mut (impl AsyncWrite + Unpin),
    text: &[u8],
    bytes: &[u8],
) -> std::io::Result<()> {
    let length = |part: &[u8]| u32::try_from(part.len()).map_err(std::io::Error::other);
    let mut head = [0; 8];
    head[..4].copy_from_slice(&length(text)?.to_be_bytes());
    head[4..].copy_from_slice(&length(bytes)?.to_be_bytes());
    to.write_all(&head).await?;
    to.write_all(text).await?;
    to.write_all(bytes).await?;
    to.flush().await
}
/// The next frame, or `None` when the other side has ended.
pub(crate) async fn receive<T: DeserializeOwned>(
    from: &mut (impl AsyncRead + Unpin),
) -> std::io::Result<Option<(T, Vec<u8>)>> {
    let mut first = [0; 1];
    if from.read(&mut first).await? == 0 {
        return Ok(None);
    }
    let mut rest = [0; 7];
    from.read_exact(&mut rest).await?;
    let text = u32::from_be_bytes([first[0], rest[0], rest[1], rest[2]]) as usize;
    let bytes = u32::from_be_bytes([rest[3], rest[4], rest[5], rest[6]]) as usize;
    if text > MAX_TEXT || bytes > MAX_BATCH {
        return Err(std::io::Error::other("a frame is too long"));
    }
    let text = exactly(from, text).await?;
    let bytes = exactly(from, bytes).await?;
    let value = serde_json::from_slice(&text).map_err(std::io::Error::other)?;
    Ok(Some((value, bytes)))
}
/// Room is made as bytes come, not for what the other side says will come.
async fn exactly(from: &mut (impl AsyncRead + Unpin), count: usize) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    from.take(count as u64).read_to_end(&mut bytes).await?;
    if bytes.len() == count {
        Ok(bytes)
    } else {
        Err(std::io::ErrorKind::UnexpectedEof.into())
    }
}
