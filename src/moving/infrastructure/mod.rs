//! Folders on this machine, folders on another one, and the file that keeps
//! what each move came to.
mod control;
mod disk;
mod folder;
mod git;
mod layout;
mod place;
mod records;
mod remote;
mod secrets;
mod serve;
mod walk;
mod wire;

#[cfg(test)]
mod tests;

pub use control::WorkPermit;
pub use folder::{Folder, FolderBuilder};
pub use records::FileMoveRecords;
pub use remote::RemoteFolder;
pub use secrets::ignored_secrets;
pub use serve::{serve, SERVE_ARGUMENT};
