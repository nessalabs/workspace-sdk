//! The credential an application holds for one cloud account.
use crate::domain::machines::MachineError;
use async_trait::async_trait;
use std::fmt;

/// The longest [`AccessKey`], in bytes.
const MAX_ACCESS_KEY: usize = 8192;

/// A secret that opens a cloud account. It is never printed: `Debug` shows
/// only that one is held.
#[derive(Clone, PartialEq, Eq)]
pub struct AccessKey(zeroize::Zeroizing<String>);
impl AccessKey {
    /// # Errors
    /// [`MachineError::InvalidInput`] for a key that is empty, over 8 KiB,
    /// starts or ends with a space, or holds anything but visible ASCII and
    /// spaces, which no header could carry.
    pub fn new(key: impl Into<String>) -> Result<Self, MachineError> {
        let key = zeroize::Zeroizing::new(key.into());
        let sound = (1..=MAX_ACCESS_KEY).contains(&key.len())
            && key.bytes().all(|b| b.is_ascii_graphic() || b == b' ')
            && key.trim() == key.as_str();
        sound.then_some(Self(key)).ok_or(MachineError::InvalidInput)
    }
    /// The key itself, for the header or signature it goes into.
    pub fn expose(&self) -> &str {
        &self.0
    }
}
impl fmt::Debug for AccessKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AccessKey(..)")
    }
}

/// Where an adapter reads the key of its cloud account. It is asked each time
/// the adapter goes to the cloud, also in the middle of a long wait, so a key
/// the application replaced is used at once and one it took away is not used
/// again. An [`AccessKey`] is itself one that never
/// changes.
#[async_trait]
pub trait IAccessKey: Send + Sync {
    /// The key to use now.
    ///
    /// # Errors
    /// [`MachineError::Unauthorized`] when the application holds none, and
    /// [`MachineError::Provider`] when it could not be read. Nothing is asked
    /// of the cloud then.
    async fn key(&self) -> Result<AccessKey, MachineError>;
}
#[async_trait]
impl IAccessKey for AccessKey {
    async fn key(&self) -> Result<AccessKey, MachineError> {
        Ok(self.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_fits_a_header_and_is_never_shown() {
        let key = AccessKey::new("sk_live_1").unwrap();
        assert_eq!(format!("{key:?}"), "AccessKey(..)");
        // Fly's have two parts.
        assert!(AccessKey::new("FlyV1 fm2_a,fm2_b").is_ok());
        for bad in ["", " spaced", "spaced ", "line\nbreak", &"x".repeat(8193)] {
            assert_eq!(AccessKey::new(bad), Err(MachineError::InvalidInput));
        }
    }
}
