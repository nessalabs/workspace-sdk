//! Which of a repository's own settings travel. They are named one by one: a
//! setting nobody listed may run a program or hold a credential.

/// Whether the setting `key`, as git spells it, with the name in the middle
/// kept as written, travels.
pub(crate) fn travels(key: &str) -> bool {
    let Some((section, rest)) = key.split_once('.') else {
        return false;
    };
    let last = rest.rsplit('.').next().unwrap_or_default();
    let named = rest.contains('.');
    if rest.contains(':') {
        // An address in the place of a name, which can hold a credential. No
        // remote or branch can be called that.
        return false;
    }
    match section {
        "remote" => {
            named
                && matches!(
                    last,
                    "url" | "pushurl" | "fetch" | "push" | "tagopt" | "prune"
                )
        }
        "branch" => {
            named
                && matches!(
                    last,
                    "remote" | "merge" | "rebase" | "pushremote" | "description"
                )
        }
        "submodule" => named && matches!(last, "url" | "active" | "branch"),
        "user" => matches!(rest, "name" | "email"),
        "core" => matches!(
            rest,
            "autocrlf" | "eol" | "safecrlf" | "sparsecheckout" | "sparsecheckoutcone"
        ),
        "index" => rest == "sparse",
        "pull" => rest == "rebase",
        "push" => rest == "default",
        _ => false,
    }
}

/// `key` for a person to read, without an address in the place of its name:
/// that can hold a credential.
pub(crate) fn without_address(key: &str) -> String {
    match (key.split_once('.'), key.rsplit_once('.')) {
        (Some((section, rest)), Some((_, last))) if rest.contains(':') => {
            format!("{section}.*.{last}")
        }
        _ => key.to_owned(),
    }
}

/// Whether git itself writes `key` in every repository it makes, about this
/// machine's disk. Nobody has to be told that it stays.
pub(crate) fn every_repository_has(key: &str) -> bool {
    key.starts_with("extensions.")
        || matches!(
            key,
            "core.repositoryformatversion"
                | "core.filemode"
                | "core.bare"
                | "core.logallrefupdates"
                | "core.ignorecase"
                | "core.precomposeunicode"
                | "core.symlinks"
                | "core.worktree"
        )
}

/// A setting's value without the credential an address in it carries, or
/// `None` for an address that names a program to run.
pub(crate) fn without_credentials(key: &str, value: &str) -> Option<String> {
    let last = key.rsplit('.').next().unwrap_or_default();
    // A branch can name an address where most name a remote.
    if !matches!(last, "url" | "pushurl" | "remote" | "pushremote") {
        return Some(value.to_owned());
    }
    let Some((scheme, rest)) = value.split_once("://") else {
        // `ext::` and its like start a program; `git@host:path` does not.
        return (!value.contains("::") && !value.starts_with('-')).then(|| value.to_owned());
    };
    if scheme.contains(':') || scheme == "ext" {
        return None;
    }
    let (host, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    let Some((user, host)) = host.rsplit_once('@') else {
        return Some(value.to_owned());
    };
    // Over SSH the name before `@` is an account, not a secret.
    let account = match user.split_once(':') {
        None if scheme.ends_with("ssh") => format!("{user}@"),
        Some((name, _)) if scheme.ends_with("ssh") => format!("{name}@"),
        _ => String::new(),
    };
    Some(format!("{scheme}://{account}{host}{path}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn settings_that_run_programs_or_hold_credentials_stay() {
        for key in [
            "core.fsmonitor",
            "core.hookspath",
            "core.sshcommand",
            "credential.helper",
            "alias.x",
            "filter.lfs.clean",
            "http.https://github.com/.extraheader",
            "include.path",
            "submodule.x.update",
            "remote.origin.uploadpack",
            "user.signingkey",
            "remote.url",
            "remote.https://me:pw@host/x.fetch",
        ] {
            assert!(!travels(key), "{key}");
        }
        for key in ["remote.or.igin.url", "branch.main.merge", "user.email"] {
            assert!(travels(key), "{key}");
        }
    }
    #[test]
    fn an_address_is_not_named() {
        let shown = without_address("url.https://me:pw@github.com/.insteadof");
        assert_eq!(shown, "url.*.insteadof");
        assert_eq!(without_address("alias.x"), "alias.x");
    }
    #[test]
    fn an_address_travels_without_what_signs_in() {
        let branch = without_credentials("branch.x.remote", "https://me:pw@host/x");
        assert_eq!(branch.as_deref(), Some("https://host/x"));
        let strip = |value| without_credentials("remote.o.url", value);
        for (value, expected) in [
            (
                "https://ghp_1@github.com/a/b",
                Some("https://github.com/a/b"),
            ),
            ("https://me:pw@github.com", Some("https://github.com")),
            ("https://github.com/a@b/c", Some("https://github.com/a@b/c")),
            ("ssh://git:pw@host/x", Some("ssh://git@host/x")),
            ("git@github.com:a/b", Some("git@github.com:a/b")),
            ("../sibling", Some("../sibling")),
            ("ext::sh -c x", None),
            ("ext::sh://x", None),
            ("ext://x", None),
            ("--upload-pack=x", None),
        ] {
            assert_eq!(strip(value).as_deref(), expected, "{value}");
        }
    }
}
