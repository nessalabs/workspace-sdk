//! A folder at the other end of a line that is slow, or whose other end is.
//! Time here is not real: it jumps on whenever everyone waits.
use super::lab::*;
use crate::moving::{serve, IFolder, MoveError, RemoteFolder, Secrets};
use std::time::Duration;
use tokio::{
    io::{duplex, AsyncReadExt, AsyncWriteExt, DuplexStream},
    time::{sleep, Instant},
};

/// Hand on what comes, this many bytes a second.
fn slowly(mut from: DuplexStream, mut to: DuplexStream, bytes_a_second: u64) {
    tokio::spawn(async move {
        let mut bytes = vec![0; 4096];
        while let Ok(count @ 1..) = from.read(&mut bytes).await {
            sleep(Duration::from_millis(count as u64 * 1000 / bytes_a_second)).await;
            if to.write_all(&bytes[..count]).await.is_err() {
                break;
            }
        }
    });
}
/// Ask `folder` over a line that brings this many bytes a second either way.
async fn asked_over(folder: Hooked, bytes_a_second: u64) -> RemoteFolder {
    let folder: &'static Hooked = Box::leak(Box::new(folder));
    let ((asks, from_asks), (to_input, input)) = (duplex(1 << 16), duplex(1 << 16));
    let ((answers, from_answers), (to_output, output)) = (duplex(1 << 16), duplex(1 << 16));
    slowly(from_asks, to_input, bytes_a_second);
    slowly(from_answers, to_output, bytes_a_second);
    tokio::spawn(async move { serve(folder, input, answers).await });
    RemoteFolder::over(Box::new(asks), Box::new(output))
        .await
        .unwrap()
}

#[tokio::test(start_paused = true)]
async fn a_slow_line_is_not_taken_for_a_dead_one() {
    let lab = Lab::new();
    for n in 0..1_000 {
        write(&lab.a, &format!("a/folder/{}/file-{n}", n % 9), "same");
    }
    let from = asked_over(Hooked::new(&lab.a), 1_000).await;
    let began = Instant::now();
    let checkpoint = from.leave(&key("one"), Secrets::Stay).await.unwrap();
    assert!(checkpoint.entries.len() > 1_000);
    // One answer took longer than either side may be silent.
    assert!(began.elapsed() > Duration::from_secs(60));
    // And one question.
    let to = asked_over(Hooked::new(&lab.b), 1_000).await;
    let began = Instant::now();
    let need = to.need(&key("one"), &checkpoint).await.unwrap();
    assert_eq!(need.blobs.len(), 1);
    assert!(began.elapsed() > Duration::from_secs(60));
}

#[tokio::test(start_paused = true)]
async fn a_step_may_take_long_but_not_be_silent() {
    let lab = Lab::new();
    write(&lab.a, "x", "1");
    let mut slow = Hooked::new(&lab.a);
    slow.takes = Duration::from_secs(600);
    let from = asked_over(slow, 1_000_000).await;
    from.leave(&key("one"), Secrets::Stay).await.unwrap();
    // The other end is there and says nothing.
    let (here, _there) = duplex(1 << 16);
    let (mut answers, output) = duplex(1 << 16);
    let hello = br#"{"Hello":{"version":2}}"#;
    answers.write_u32(hello.len() as u32).await.unwrap();
    answers.write_u32(0).await.unwrap();
    answers.write_all(hello).await.unwrap();
    let silent = RemoteFolder::over(Box::new(here), Box::new(output)).await;
    let silent = silent.unwrap();
    assert_eq!(silent.standing().await, Err(MoveError::Lost));
    assert_eq!(silent.standing().await, Err(MoveError::Lost));
}
