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
use crate::domain::machines::{MachineError, MachineState};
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

/// One machine and what it has to run.
#[async_trait]
pub(super) trait IWakes: Sync {
    /// Where it stands, from one read that also shows what it runs.
    ///
    /// # Errors
    /// [`MachineError::Missing`] when it is gone or being deleted;
    /// [`MachineError::AdmissionRejected`] when it failed or runs something
    /// else; any failure to read it.
    async fn standing(&self) -> Result<MachineState, MachineError>;
    /// Ask for it to be started.
    async fn wake(&self) -> Result<(), MachineError>;
    /// Ask for it to be stopped, because it was woken and is not ready.
    async fn put_back(&self);
}

/// Wait until `machine` runs what it has to, waking it if it rests.
///
/// # Errors
/// What [`IWakes::standing`] and [`IWakes::wake`] answer, and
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
        match machine.standing().await? {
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

#[cfg(test)]
#[path = "waking_tests.rs"]
mod tests;
