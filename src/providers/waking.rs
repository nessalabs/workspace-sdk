//! Making a machine ready on a cloud that only takes a request to start one.
//!
//! ```text
//! read ─► running what was proven ─► ready
//!      ├► starting, stopping ─► pause ─► read
//!      ├► stopped ─► wake, once ─► pause ─► read
//!      └► gone, failed, something else ─► an error
//! any failure after the wake ─► ask for a stop
//! ```
//!
//! The states and the model are in `docs/state/machine-wake.md`.
use crate::domain::machines::{MachineError, MachineState, RefusalCause, Refused};
use async_trait::async_trait;
use std::time::Duration;

/// How long a machine may take to run, and how often it is read meanwhile.
#[derive(Clone, Copy, Debug)]
pub(super) struct Patience {
    pub limit: Duration,
    pub pause: Duration,
}
impl Default for Patience {
    fn default() -> Self {
        Self {
            limit: Duration::from_secs(5 * 60),
            pause: Duration::from_secs(2),
        }
    }
}

/// What one read of a machine says.
#[derive(Clone, Debug)]
pub(super) struct Standing {
    pub state: MachineState,
    /// Why a creation would refuse it, if it would.
    pub refused: Option<Refused>,
}

/// One machine and what it has to run.
#[async_trait]
pub(super) trait IWakes: Sync {
    /// Where it stands, from one read that also shows what it runs.
    ///
    /// # Errors
    /// [`MachineError::Missing`] when it is gone; any failure to read it.
    async fn standing(&self) -> Result<Standing, MachineError>;
    /// Ask for it to be started.
    async fn wake(&self) -> Result<(), MachineError>;
    /// Ask for it to be stopped, because it was woken and is not ready.
    async fn put_back(&self);
}

/// Wait until `machine` runs what it has to, waking it if it rests.
///
/// # Errors
/// What [`IWakes::standing`] and [`IWakes::wake`] answer;
/// [`MachineError::Missing`] for one being deleted;
/// [`MachineError::AdmissionRejected`] for one that failed or is refused, as
/// [`RefusalCause::Changed`] when it no longer runs what was proven;
/// [`MachineError::Timeout`]. A machine this call woke was then asked to stop.
pub(super) async fn ready(machine: &impl IWakes, patience: Patience) -> Result<(), MachineError> {
    let mut woke = false;
    let ready = tokio::time::timeout(patience.limit, until_running(machine, patience, &mut woke))
        .await
        .unwrap_or(Err(MachineError::Timeout));
    if ready.is_err() && woke {
        machine.put_back().await;
    }
    ready
}

async fn until_running(
    machine: &impl IWakes,
    patience: Patience,
    woke: &mut bool,
) -> Result<(), MachineError> {
    loop {
        match usable(machine.standing().await?)? {
            MachineState::Running => return Ok(()),
            MachineState::Stopped if !*woke => {
                // Set first: a wake whose answer is lost may still land.
                *woke = true;
                machine.wake().await?;
            }
            _ => {}
        }
        tokio::time::sleep(patience.pause).await;
    }
}

/// Where a machine stands that can still become ready.
fn usable(standing: Standing) -> Result<MachineState, MachineError> {
    let failed = Refused {
        cause: RefusalCause::Failed,
        detail: "failed",
    };
    let refused = match (standing.state, standing.refused) {
        (MachineState::Removing, _) => return Err(MachineError::Missing),
        // It ran the proven image when it was admitted.
        (_, Some(refused)) if refused.cause == RefusalCause::WrongImage => Refused {
            cause: RefusalCause::Changed,
            ..refused
        },
        (_, Some(refused)) => refused,
        (MachineState::Failed, None) => failed,
        (state, None) => return Ok(state),
    };
    Err(MachineError::AdmissionRejected(refused))
}

#[cfg(test)]
#[path = "waking_tests.rs"]
mod tests;
