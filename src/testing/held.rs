//! A credential that a test replaces or takes away.
use crate::{domain::machines::MachineError, ports};
use async_trait::async_trait;
use std::sync::{Arc, Mutex};

/// What an application holds now, or nothing.
pub(crate) struct Held<T>(Arc<Mutex<Option<T>>>);
impl<T> Clone for Held<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}
impl<T> Default for Held<T> {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(None)))
    }
}
impl<T: Clone> Held<T> {
    pub fn set(&self, credential: Option<T>) {
        *self.0.lock().unwrap() = credential;
    }
    fn get(&self) -> Result<T, MachineError> {
        let held = self.0.lock().unwrap().clone();
        held.ok_or(MachineError::Unauthorized)
    }
}
#[async_trait]
impl ports::IAccessKey for Held<ports::AccessKey> {
    async fn key(&self) -> Result<ports::AccessKey, MachineError> {
        self.get()
    }
}
#[async_trait]
impl ports::IAwsCredentials for Held<ports::AwsCredentials> {
    async fn credentials(&self) -> Result<ports::AwsCredentials, MachineError> {
        self.get()
    }
}
