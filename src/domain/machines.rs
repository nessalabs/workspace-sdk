//! A caller's machines on any cloud, in one set of values: what names a
//! machine, what it is asked to be, what a cloud can do, what a machine was
//! proven to run, where it stands, and how an operation fails. The port is
//! [`crate::ports::IMachines`]; each cloud's adapter maps its own types onto
//! these.
//!
//! ```text
//! MachineKey, saved by the caller first
//!   └► create(MachineRequest, key) ─► Made { MachineRef, Proven, refusal? }
//!                                        │ saved by the caller
//!      ready(MachineRef, Proven)  ◄──────┤   (proven compared exactly)
//!      stop(MachineRef)                  │
//!      remove(MachineRef) ◄──────────────┘   (the key alone is enough)
//! ```
mod admission;
mod error;
mod key;
mod lifetime;
mod limits;
mod request;
mod standing;

pub use admission::{Made, Proven, RefusalCause, Refused, MAX_PROVEN};
pub use error::{Applied, MachineError};
pub use key::{MachineKey, MachineRef, MoveKey, SnapshotKey, KEY_LABEL, TEMPLATE_LABEL};
pub use lifetime::{Backstop, Lifetime};
pub use limits::{Idempotency, Limits, Need, NetworkControl, SizeOffer, SnapshotLimits};
pub use request::{
    Labels, MachineRequest, MachineRequestBuilder, MachineSize, Network, MAX_LABEL, MAX_LABELS,
    MAX_MACHINE_VARIABLE, MAX_MACHINE_VARIABLES, MAX_NETWORK_HOSTS, MAX_TEMPLATE,
};
pub use standing::{
    Inventory, MachineCheckpoint, MachineState, MachineView, Removal, Rest, Snapshot, StopReason,
};

#[cfg(test)]
#[path = "machines_tests.rs"]
mod tests;
