//! The credentials an application holds for one AWS account.
use super::AccessKey;
use crate::domain::machines::MachineError;
use async_trait::async_trait;

/// What signs a request to AWS. Its secrets are never printed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AwsCredentials {
    /// The access key's id, which is no secret.
    pub id: String,
    /// The secret access key.
    pub secret: AccessKey,
    /// The session token of temporary credentials.
    pub session: Option<AccessKey>,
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
