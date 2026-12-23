//! Fly Machines (<https://fly.io/machines>): machines of one Fly app, each
//! made from an image named by its digest, whose whole disk outlives a stop.
//!
//! [`FlyCloud`] offers them to [`crate::providers::CloudMachines`] as one of
//! a caller's clouds.
mod api;
mod cloud;
mod config;

pub use cloud::FlyCloud;
pub use config::{FlyConfig, DEFAULT_API};
