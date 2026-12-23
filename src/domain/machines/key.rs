//! What a machine, a snapshot and a move are named by before they exist.
use super::MachineError;
use serde::{Deserialize, Serialize};
use std::fmt;

/// The label a cloud keeps a machine's [`MachineKey`] under. A machine is
/// the caller's exactly when it carries it.
pub const KEY_LABEL: &str = "workspace_sdk_key";

/// The label that holds the [`super::MachineRequest::template`] a machine was
/// made from, on a cloud that does not say it itself.
pub const TEMPLATE_LABEL: &str = "workspace_sdk_template";

macro_rules! key {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        ///
        /// 8 to 128 letters, digits, `-` and `_`. It is written where the
        /// cloud's account can read it, so it must not hold a secret. It
        /// serializes as its text and is checked again when loaded.
        #[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(try_from = "String", into = "String")]
        pub struct $name(String);
        impl $name {
            /// # Errors
            /// [`MachineError::InvalidInput`] for any other text.
            pub fn new(name: impl Into<String>) -> Result<Self, MachineError> {
                let name = name.into();
                let plain = (8..=128).contains(&name.len())
                    && name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'));
                plain.then_some(Self(name)).ok_or(MachineError::InvalidInput)
            }
            /// Its text.
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }
        impl TryFrom<String> for $name {
            type Error = MachineError;
            fn try_from(name: String) -> Result<Self, MachineError> {
                Self::new(name)
            }
        }
        impl From<$name> for String {
            fn from(key: $name) -> Self {
                key.0
            }
        }
        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

key! {
    /// One machine's name, chosen and saved by the caller before it asks for
    /// the machine, and never used for another.
    MachineKey
}
key! {
    /// One snapshot's name, chosen and saved by the caller before it is taken.
    SnapshotKey
}
key! {
    /// One move between two machines, chosen and saved by the caller before
    /// it starts.
    MoveKey
}

/// A machine as its caller names it: by its key and, once a cloud answered
/// one, its id. The id only saves a search: a machine is the caller's when it
/// carries the key, so a wrong id never reaches another machine. Save it
/// again after [`crate::ports::IMachines::create`] answers.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MachineRef {
    key: MachineKey,
    #[serde(default)]
    id: Option<String>,
}
impl MachineRef {
    /// A machine whose cloud has not named it, or whose id was lost.
    pub fn new(key: MachineKey) -> Self {
        Self { key, id: None }
    }
    /// The same machine with the id its cloud gave it. Its adapter checks the
    /// id's form before using it.
    pub fn with_id(mut self, id: impl Into<String>) -> Self {
        self.id = Some(id.into());
        self
    }
    /// The caller's name for it.
    pub fn key(&self) -> &MachineKey {
        &self.key
    }
    /// The cloud's id for it, if known.
    pub fn id(&self) -> Option<&str> {
        self.id.as_deref()
    }
}
