//! The credentials an application holds for one AWS account.
use super::AccessKey;
use crate::domain::machines::MachineError;
use async_trait::async_trait;

/// What signs a request to AWS. Its secrets are never printed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AwsCredentials {
    id: String,
    secret: AccessKey,
    session: Option<AccessKey>,
}
impl AwsCredentials {
    /// The access key with this id, which is no secret, and the session token
    /// that belongs to a temporary one.
    ///
    /// # Errors
    /// [`MachineError::InvalidInput`] for an id that is not 1 to 128 letters,
    /// digits and `_`.
    pub fn new(
        id: impl Into<String>,
        secret: AccessKey,
        session: Option<AccessKey>,
    ) -> Result<Self, MachineError> {
        let id = id.into();
        let plain = (1..=128).contains(&id.len())
            && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
        let credentials = Self {
            id,
            secret,
            session,
        };
        plain
            .then_some(credentials)
            .ok_or(MachineError::InvalidInput)
    }
    /// The access key's id.
    pub fn id(&self) -> &str {
        &self.id
    }
    /// The secret access key.
    pub fn secret(&self) -> &AccessKey {
        &self.secret
    }
    /// The session token of temporary credentials.
    pub fn session(&self) -> Option<&AccessKey> {
        self.session.as_ref()
    }
}

/// Where an adapter reads its AWS credentials: an instance role, a file, or
/// whatever the application uses. It is asked before every request, so it
/// should keep temporary ones until shortly before they expire. An
/// [`AwsCredentials`] is itself one that never changes.
#[async_trait]
pub trait IAwsCredentials: Send + Sync {
    /// The credentials to use now.
    ///
    /// # Errors
    /// As for [`super::IAccessKey::key`].
    async fn credentials(&self) -> Result<AwsCredentials, MachineError>;
}
#[async_trait]
impl IAwsCredentials for AwsCredentials {
    async fn credentials(&self) -> Result<AwsCredentials, MachineError> {
        Ok(self.clone())
    }
}
