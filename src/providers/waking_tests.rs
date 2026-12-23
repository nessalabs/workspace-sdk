use super::*;
use crate::domain::machines::{RefusalCause, Refused};
use std::sync::Mutex;

const CHANGED: MachineError = MachineError::AdmissionRejected(Refused {
    cause: RefusalCause::Changed,
    detail: "changed",
});

/// A machine that is read as `reads` says, the last one for good.
struct Script {
    reads: Mutex<Vec<Result<MachineState, MachineError>>>,
    wake: Result<(), MachineError>,
    did: Mutex<Vec<&'static str>>,
}
impl Script {
    fn new(reads: impl IntoIterator<Item = Result<MachineState, MachineError>>) -> Self {
        let mut reads: Vec<_> = reads.into_iter().collect();
        reads.reverse();
        Self {
            reads: Mutex::new(reads),
            wake: Ok(()),
            did: Mutex::default(),
        }
    }
    async fn ready(&self) -> (Result<(), MachineError>, Vec<&'static str>) {
        let ready = ready(self, Patience::default()).await;
        (ready, self.did.lock().unwrap().clone())
    }
}
#[async_trait]
impl IWakes for Script {
    async fn standing(&self) -> Result<MachineState, MachineError> {
        let mut reads = self.reads.lock().unwrap();
        match reads.len() {
            1 => reads[0].clone(),
            _ => reads.pop().unwrap(),
        }
    }
    async fn wake(&self) -> Result<(), MachineError> {
        self.did.lock().unwrap().push("wake");
        self.wake.clone()
    }
    async fn put_back(&self) {
        self.did.lock().unwrap().push("put back");
    }
}
use MachineState::{Running, Starting, Stopped, Stopping};

/// WAKE-001: neither the wake's answer nor an earlier check is enough.
#[tokio::test(start_paused = true)]
async fn ready_is_read_and_not_assumed() {
    let slow = Script::new([Ok(Stopped), Ok(Stopped), Ok(Starting), Ok(Running)]);
    assert_eq!(slow.ready().await, (Ok(()), vec!["wake"]));
    let changed = Script::new([Ok(Stopped), Ok(Starting), Err(CHANGED)]);
    assert_eq!(
        changed.ready().await,
        (Err(CHANGED), vec!["wake", "put back"])
    );
}

/// WAKE-002.
#[tokio::test(start_paused = true)]
async fn a_wake_that_fails_is_put_back() {
    for (last, expected) in [
        (Ok(Starting), MachineError::Timeout),
        (Ok(Stopped), MachineError::Timeout),
        (Err(MachineError::Provider), MachineError::Provider),
        (Err(MachineError::Missing), MachineError::Missing),
    ] {
        let machine = Script::new([Ok(Stopped), last]);
        let did = vec!["wake", "put back"];
        assert_eq!(machine.ready().await, (Err(expected), did));
    }
    // The answer to the wake itself was lost.
    let mut machine = Script::new([Ok(Stopped)]);
    machine.wake = Err(MachineError::Provider);
    let did = vec!["wake", "put back"];
    assert_eq!(machine.ready().await, (Err(MachineError::Provider), did));
}

/// WAKE-003.
#[tokio::test(start_paused = true)]
async fn one_found_running_is_left_alone() {
    let running = Script::new([Ok(Running)]);
    assert_eq!(running.ready().await, (Ok(()), vec![]));
    let never = Script::new([Ok(Starting)]);
    assert_eq!(never.ready().await, (Err(MachineError::Timeout), vec![]));
    let changed = Script::new([Err(CHANGED)]);
    assert_eq!(changed.ready().await, (Err(CHANGED), vec![]));
}

/// WAKE-004.
#[tokio::test(start_paused = true)]
async fn one_still_stopping_is_woken_once_it_stopped() {
    let stopping = Script::new([
        Ok(Stopping),
        Ok(Stopping),
        Ok(Stopped),
        Ok(Stopped),
        Ok(Running),
    ]);
    assert_eq!(stopping.ready().await, (Ok(()), vec!["wake"]));
}
