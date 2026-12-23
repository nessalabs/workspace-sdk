//! What tests of this SDK, and of adapters written for it elsewhere, share.
//!
//! - [`StandInCloud`]: a cloud in memory that offers everything the port has,
//!   and can be slow, offline, refuse, answer badly, lose an answer or act
//!   late.
//! - [`machines_contract`]: the tests every [`crate::ports::IMachineCloud`]
//!   passes. [`crate::machines_contract!`] runs them all, and
//!   [`IContractCloud`] is what a test does to a cloud, this one included.
//! - [`MemoryRetiredKeys`]: a record of given-up keys that forgets on drop.
pub mod machines_contract;
mod memory_retired_keys;
mod stand_in_cloud;
mod trouble;

pub use machines_contract::{Given, IContractCloud};
pub use memory_retired_keys::MemoryRetiredKeys;
pub use stand_in_cloud::StandInCloud;
pub use trouble::{Step, Trouble};

#[cfg(test)]
mod contract_catches_tests;
#[cfg(all(test, any(feature = "boat", feature = "fly", feature = "ec2")))]
pub(crate) mod held;
#[cfg(all(
    test,
    any(
        feature = "boat",
        feature = "agent37",
        feature = "fly",
        feature = "ec2"
    )
))]
pub(crate) mod http_trouble;
#[cfg(test)]
mod stand_in_cloud_tests;
