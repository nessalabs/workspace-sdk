//! Amazon EC2 (<https://aws.amazon.com/ec2/>): instances made from a launch
//! template and the account's own images, whose root volume outlives a stop.
//!
//! [`Ec2Cloud`] offers them to [`crate::providers::CloudMachines`] as one of
//! a caller's clouds.
mod api;
mod cloud;
mod config;
mod sign;

pub use cloud::Ec2Cloud;
pub use config::{Ec2Config, IMAGE_TAG};
