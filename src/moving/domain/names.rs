//! Which names stay on their machine.
use crate::checkpoint::domain::{never_carried_secret, SECRET_DIRECTORIES};

/// Endings of files that only show how a secret file looks.
const EXAMPLES: [&str; 5] = [".example", ".sample", ".template", ".dist", ".defaults"];

/// Whether `path` names a file that usually holds a secret, by its own name or
/// by a folder it is in.
pub(crate) fn secret_path(path: &str) -> bool {
    let lower = path.to_lowercase();
    let mut parts = lower.split('/').rev();
    let name = parts.next().unwrap_or_default();
    if parts.any(|folder| SECRET_DIRECTORIES.contains(&folder))
        || SECRET_DIRECTORIES.contains(&name)
    {
        return true;
    }
    if EXAMPLES.iter().any(|ending| name.ends_with(ending)) {
        return false;
    }
    never_carried_secret(name)
        || matches!(
            name,
            ".envrc"
                | ".netrc"
                | "_netrc"
                | ".git-credentials"
                | ".htpasswd"
                | ".vault-token"
                | ".token"
                | "token"
                | "credentials"
                | "secrets.json"
                | "secrets.toml"
                | "secrets.yaml"
                | "secrets.yml"
        )
        || [".jks", ".keystore", ".kdbx", ".token", ".ppk"]
            .iter()
            .any(|ending| name.ends_with(ending))
        || (name.starts_with("service-account") && name.ends_with(".json"))
}

/// Whether what is at `path` travels as a secret although git ignores it: such
/// a file, or a folder that holds sign-ins and what is in it. A folder that has
/// only the name of such a file, like a Python environment called `.env`, is
/// none.
pub(crate) fn holds_secrets(path: &str, is_folder: bool) -> bool {
    let in_one = |path: &str| {
        path.to_lowercase()
            .split('/')
            .any(|folder| SECRET_DIRECTORIES.contains(&folder))
    };
    in_one(path) || (!is_folder && secret_path(path))
}

/// Whether a folder called `name` is made again from the project's own files.
/// Only asked where no repository says what to ignore.
pub(crate) fn rebuilt_name(name: &str) -> bool {
    matches!(
        name,
        "node_modules" | ".venv" | "venv" | "__pycache__" | ".cache" | ".turbo" | ".next"
    )
}

/// Whether `name` is this SDK's own folder in a project, however it is
/// written: a disk may not tell the cases apart.
pub(crate) fn control_name(name: &str) -> bool {
    matches!(
        name.to_lowercase().as_str(),
        ".workspace-sdk" | ".workspace"
    )
}

/// Whether a disk could take `name` for `.git`.
pub(crate) fn git_name(name: &str) -> bool {
    let plain: String = name
        .chars()
        .filter(|c| !matches!(c, '\u{200c}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{206a}'..='\u{206f}' | '\u{feff}'))
        .collect();
    plain.eq_ignore_ascii_case(".git")
}

/// Whether git may be told to write or delete `path` in a folder's
/// repository.
pub(crate) fn may_be_tracked(path: &str) -> bool {
    !path.is_empty()
        && path.split('/').enumerate().all(|(depth, name)| {
            !matches!(name, "" | "." | "..")
                && !git_name(name)
                && !(depth == 0 && name.eq_ignore_ascii_case(".workspace-sdk"))
        })
}

/// Whether a file of a repository's own folder travels, by its path there.
/// These say where a merge, rebase, pick or bisect stands. Hooks and settings
/// that run programs are not among them.
pub(crate) fn travelling_state(path: &str) -> bool {
    matches!(
        path,
        "MERGE_HEAD"
            | "MERGE_MSG"
            | "MERGE_MODE"
            | "MERGE_RR"
            | "MERGE_AUTOSTASH"
            | "AUTO_MERGE"
            | "SQUASH_MSG"
            | "CHERRY_PICK_HEAD"
            | "REVERT_HEAD"
            | "REBASE_HEAD"
            | "ORIG_HEAD"
            | "BISECT_ANCESTORS_OK"
            | "BISECT_EXPECTED_REV"
            | "BISECT_LOG"
            | "BISECT_NAMES"
            | "BISECT_START"
            | "BISECT_TERMS"
            | "BISECT_FIRST_PARENT"
            | "info/exclude"
            | "info/sparse-checkout"
    ) || ["rebase-merge/", "rebase-apply/", "sequencer/"]
        .iter()
        .any(|folder| path.starts_with(folder))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn secrets_are_known_by_name_and_examples_of_them_are_not_secrets() {
        for path in [
            ".env",
            "app/.ENV.local",
            "certs/server.key",
            ".ssh/config",
            "a/.aws/anything",
            "deploy/service-account-prod.json",
        ] {
            assert!(secret_path(path), "{path}");
        }
        for path in [".env.example", "src/token.rs", "environment.ts", "keys.md"] {
            assert!(!secret_path(path), "{path}");
        }
    }
    #[test]
    fn git_is_found_in_every_spelling_a_disk_could_take_for_it() {
        assert!(git_name(".GIT") && git_name(".g\u{200c}it"));
        assert!(!git_name(".gitignore"));
        assert!(may_be_tracked("a/.workspace/b") && may_be_tracked(".gitmodules"));
        for path in [
            "../x",
            "/x",
            ".git/hooks/x",
            "a/.GIT/x",
            ".Workspace-SDK/move/x",
        ] {
            assert!(!may_be_tracked(path), "{path}");
        }
    }
}
