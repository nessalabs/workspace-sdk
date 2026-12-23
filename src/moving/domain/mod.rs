//! What a move is about, without reading or writing anything.
mod checkpoint;
mod error;
mod ledger;
mod names;
mod plan;
mod settings;

pub(crate) use checkpoint::{check_blob, check_path, hex, sha256, KEPT_REFS};
pub use checkpoint::{
    Blob, Checkpoint, Entry, Head, Index, LeftBehind, Need, Piece, Repository, StateFile, Why,
    MAX_BATCH, MAX_ENTRIES,
};
pub use error::{MoveError, Refusal};
pub use ledger::{Decision, Standing};
pub(crate) use ledger::{Ledger, Phase, Stage};
pub(crate) use names::{control_name, git_name, rebuilt_name, secret_path, travelling_state};
pub(crate) use plan::{plan, Change};
pub(crate) use settings::{travels, without_credentials};
