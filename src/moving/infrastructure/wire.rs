//! What two machines say to each other about one folder: a request, then
//! signs that the other side is still there, then one answer.
//!
//! Each frame is the length of its text and of its bytes, four bytes each with
//! the highest first, then the text as JSON, then the bytes.
use crate::{
    domain::machines::MoveKey,
    moving::{
        Blob, Checkpoint, End, MoveError, Need, Packed, Piece, Refusal, Secrets, Standing,
        MAX_BATCH,
    },
};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::{borrow::Cow, collections::BTreeMap, io, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    time::timeout,
};

type Result<T> = std::result::Result<T, MoveError>;

/// Said first by the machine that has the folder. Both sides are built from
/// the same version of this crate.
pub(crate) const VERSION: u32 = 2;
/// The longest text of a frame. A checkpoint whose list is longer is refused
/// when it is taken.
pub(crate) const MAX_TEXT: usize = 64 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
pub(crate) enum Request<'a> {
    Standing,
    Leave(Cow<'a, MoveKey>, Secrets),
    Read(Cow<'a, MoveKey>, Cow<'a, [Piece]>),
    Pack(Cow<'a, MoveKey>, Cow<'a, BTreeMap<String, Vec<String>>>),
    Unchanged(Cow<'a, MoveKey>),
    Need(Cow<'a, MoveKey>, Cow<'a, Checkpoint>),
    NeedPacks(Cow<'a, MoveKey>, Cow<'a, Packed>),
    Write(Cow<'a, MoveKey>, Cow<'a, [Piece]>),
    Arrive(Cow<'a, MoveKey>, Cow<'a, Packed>),
    Release(Cow<'a, MoveKey>, End),
    Vacate(Cow<'a, MoveKey>, End),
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
    NeedPacks(Vec<(Blob, u64)>),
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
/// How much is read or written before the other side counts as alive again.
const CHUNK: usize = 16 * 1024;

/// Send one frame. The other side may be slow, but it may not stop taking
/// bytes for longer than `silence`.
pub(crate) async fn send(
    to: &mut (impl AsyncWrite + Unpin),
    text: &[u8],
    bytes: &[u8],
    silence: Duration,
) -> io::Result<()> {
    let length = |part: &[u8]| u32::try_from(part.len()).map_err(io::Error::other);
    let mut head = [0; 8];
    head[..4].copy_from_slice(&length(text)?.to_be_bytes());
    head[4..].copy_from_slice(&length(bytes)?.to_be_bytes());
    for part in [&head[..], text, bytes] {
        for chunk in part.chunks(CHUNK) {
            timeout(silence, to.write_all(chunk)).await??;
        }
    }
    timeout(silence, to.flush()).await?
}
/// The next frame, or `None` when the other side has ended. Between two parts
/// of it, and before it, there may be nothing for as long as `silence`.
pub(crate) async fn receive<T: DeserializeOwned>(
    from: &mut (impl AsyncRead + Unpin),
    silence: Duration,
) -> io::Result<Option<(T, Vec<u8>)>> {
    let mut head = [0; 8];
    if timeout(silence, from.read(&mut head[..1])).await?? == 0 {
        return Ok(None);
    }
    timeout(silence, from.read_exact(&mut head[1..])).await??;
    let [a, b, c, d, e, f, g, h] = head;
    let text = u32::from_be_bytes([a, b, c, d]) as usize;
    let bytes = u32::from_be_bytes([e, f, g, h]) as usize;
    if text > MAX_TEXT || bytes > MAX_BATCH {
        return Err(io::Error::other("a frame is too long"));
    }
    let text = exactly(from, text, silence).await?;
    let bytes = exactly(from, bytes, silence).await?;
    let value = serde_json::from_slice(&text).map_err(io::Error::other)?;
    Ok(Some((value, bytes)))
}
/// Room is made as bytes come, not for what the other side says will come.
async fn exactly(
    from: &mut (impl AsyncRead + Unpin),
    count: usize,
    silence: Duration,
) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut chunk = vec![0; CHUNK];
    while bytes.len() < count {
        let most = CHUNK.min(count - bytes.len());
        match timeout(silence, from.read(&mut chunk[..most])).await?? {
            0 => return Err(io::ErrorKind::UnexpectedEof.into()),
            read => bytes.extend_from_slice(&chunk[..read]),
        }
    }
    Ok(bytes)
}
