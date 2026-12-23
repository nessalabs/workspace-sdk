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
    last: Mutex<Option<MachineState>>,
    wake: Result<(), MachineError>,
    answers_after: Duration,
    did: Mutex<Vec<&'static str>>,
}
impl Script {
    fn new(reads: impl IntoIterator<Item = Result<MachineState, MachineError>>) -> Self {
        let mut reads: Vec<_> = reads.into_iter().collect();
        reads.reverse();
        Self {
            reads: Mutex::new(reads),
            last: Mutex::default(),
            wake: Ok(()),
            answers_after: Duration::ZERO,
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
    async fn standing(&self) -> Result<Standing, MachineError> {
        let mut reads = self.reads.lock().unwrap();
        let read = match reads.len() {
            1 => reads[0].clone(),
            _ => reads.pop().unwrap(),
        };
        *self.last.lock().unwrap() = read.clone().ok();
        match read {
            Err(MachineError::AdmissionRejected(refused)) => Ok(Standing {
                state: Running,
                refused: Some(refused),
            }),
            read => read.map(|state| Standing {
                state,
                refused: None,
            }),
        }
    }
    async fn wake(&self) -> Result<(), MachineError> {
        // A cloud may drop a wake of any other.
        assert_eq!(*self.last.lock().unwrap(), Some(Stopped));
        self.did.lock().unwrap().push("wake");
        tokio::time::sleep(self.answers_after).await;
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
    // The time ran out before the wake was answered.
    let mut machine = Script::new([Ok(Stopped)]);
    machine.answers_after = Duration::from_secs(3600);
    let did = vec!["wake", "put back"];
    assert_eq!(machine.ready().await, (Err(MachineError::Timeout), did));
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

/// WAKE-001: what a read says against the machine is never waited out.
#[tokio::test(start_paused = true)]
async fn one_that_cannot_become_ready_is_not_waited_for() {
    let refused = |cause| MachineError::AdmissionRejected(Refused { cause, detail: "d" });
    let failed = MachineError::AdmissionRejected(Refused {
        cause: RefusalCause::Failed,
        detail: "failed",
    });
    for (read, expected) in [
        (Ok(MachineState::Removing), MachineError::Missing),
        (Ok(MachineState::Failed), failed),
        (
            Err(refused(RefusalCause::WrongImage)),
            refused(RefusalCause::Changed),
        ),
        (
            Err(refused(RefusalCause::Pending)),
            refused(RefusalCause::Pending),
        ),
    ] {
        let machine = Script::new([read]);
        assert_eq!(machine.ready().await, (Err(expected), vec![]));
    }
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
