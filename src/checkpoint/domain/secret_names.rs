//! Names that hold secrets by convention. No checkpoint carries them.

/// Folders that hold sign-ins and keys, in lowercase.
pub(crate) const SECRET_DIRECTORIES: [&str; 5] = [".ssh", ".aws", ".azure", ".kube", ".gnupg"];

/// Whether a file called `name`, in lowercase, holds a secret by convention.
pub(crate) fn never_carried_secret(name: &str) -> bool {
    matches!(
        name,
        "auth.json"
            | "credentials.json"
            | ".npmrc"
            | ".pypirc"
            | "id_rsa"
            | "id_dsa"
            | "id_ecdsa"
            | "id_ed25519"
            | ".env"
    ) || name.starts_with(".env.")
        || [".pem", ".key", ".p12", ".pfx"]
            .iter()
            .any(|ending| name.ends_with(ending))
}
