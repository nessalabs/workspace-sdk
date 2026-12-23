//! The caller's record of what each move came to.
use crate::{
    domain::machines::MoveKey,
    moving::{Decision, MoveError},
};
use async_trait::async_trait;

/// Which way each move was decided, kept by the application for as long as a
/// folder may still be held for the move.
///
/// This is what keeps two folders from both going on with the work, so every
/// process that can carry the same move must see the same record.
#[async_trait]
pub trait IMoveRecords: Send + Sync {
    /// The decision that was saved for `moving`, if any.
    ///
    /// # Errors
    /// [`MoveError::Records`] when it cannot tell. Never `None` instead.
    async fn decision(&self, moving: &MoveKey) -> Result<Option<Decision>, MoveError>;
    /// Save `decision` for `moving`, durably, unless one was saved before, and
    /// answer the one that stands. Two calls at once save one of them.
    ///
    /// # Errors
    /// [`MoveError::Records`] when it may not have been saved.
    async fn decide(&self, moving: &MoveKey, decision: Decision) -> Result<Decision, MoveError>;
}
