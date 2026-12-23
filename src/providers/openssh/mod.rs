//! Live connections into a provider's machine over the system's OpenSSH.
mod agent;
mod connection;
mod directories;
mod keys;
#[cfg(feature = "boat")]
pub(in crate::providers) use connection::HOST_ALIAS;
pub(in crate::providers) use connection::{Dial, Route, SshConnection};
pub(in crate::providers) use keys::{ed25519_key, KeyPair};
