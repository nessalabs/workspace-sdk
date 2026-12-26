//! Moving the files of one piece of work from one machine to another, and
//! back, without losing or mixing anything.
//!
//! A [`Folder`] is one end of a move: a project's folder that can be held, on
//! this machine or, through [`RemoteFolder`], on another. The hold is kept in
//! the folder itself, so it needs nothing from the cloud the machine runs on
//! and leaves other work on the same machine alone. A [`Mover`] carries a
//! [`Checkpoint`] between two ends and saves which of them goes on working.
//!
//! The rules (FOLDER-001 to FOLDER-011) and the order they are kept in are in
//! `docs/state/folder-move.md`.
mod application;
mod domain;
mod infrastructure;
mod ports;

pub use application::{Carried, Mover};
pub use domain::{
    Blob, Checkpoint, Decision, End, Entry, Head, Index, LeftBehind, MoveError, Need, Piece,
    Refusal, Repository, Secrets, Standing, StateFile, Why, MAX_BATCH, MAX_ENTRIES,
};
pub use infrastructure::{
    ignored_secrets, serve, FileMoveRecords, Folder, FolderBuilder, RemoteFolder, WorkPermit,
    SERVE_ARGUMENT,
};
pub use ports::{IFolder, IMoveRecords, Packed};
