//! What a machine was proven to run, and what a creation answers.
use super::{MachineError, MachineKey, MachineRef};
use serde::{Deserialize, Serialize};

/// The longest [`Proven`] identity or digest, in bytes.
pub const MAX_PROVEN: usize = 512;

/// What a machine was proven to run when it was admitted: its cloud's own
/// identity for it and, where the cloud reports one, an immutable digest.
/// A later readiness checks the machine against it, the digest exactly where
/// there is one, so a machine that changed what it runs is refused. Parts of
/// the identity a cloud cannot read again (such as Agent37's revision) are
/// kept for records only.
///
/// The identity is opaque to callers: save it (it serializes as
/// `{identity, digest}`) and hand it back; loading it checks it again.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "ProvenRecord")]
pub struct Proven {
    identity: String,
    digest: Option<String>,
}
impl Proven {
    /// A proof as its cloud's adapter makes it, or as a caller loads it
    /// again.
    ///
    /// # Errors
    /// [`MachineError::InvalidInput`] unless the identity, and the digest
    /// when given, are each 1 to [`MAX_PROVEN`] printable ASCII bytes.
    pub fn new(identity: String, digest: Option<String>) -> Result<Self, MachineError> {
        let plain = |value: &str| {
            !value.is_empty()
                && value.len() <= MAX_PROVEN
                && value.bytes().all(|b| b.is_ascii_graphic())
        };
        if !plain(&identity) || digest.as_deref().is_some_and(|digest| !plain(digest)) {
            return Err(MachineError::InvalidInput);
        }
        Ok(Self { identity, digest })
    }
    /// The cloud's identity for what it runs.
    pub fn identity(&self) -> &str {
        &self.identity
    }
    /// The immutable digest of what it runs, if its cloud reports one.
    pub fn digest(&self) -> Option<&str> {
        self.digest.as_deref()
    }
}

/// A saved [`Proven`], checked by [`Proven::new`] when loaded.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProvenRecord {
    identity: String,
    #[serde(default)]
    digest: Option<String>,
}
impl TryFrom<ProvenRecord> for Proven {
    type Error = MachineError;
    fn try_from(record: ProvenRecord) -> Result<Self, MachineError> {
        Self::new(record.identity, record.digest)
    }
}

/// Why a machine is refused. A refused machine is never used as it is.
/// Whether it may be removed is said at [`crate::ports::IMachines`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RefusalCause {
    /// It does not carry the caller's key: it may be someone else's. An
    /// adapter says so to [`crate::providers::CloudMachines`], which never
    /// hands such a machine out.
    WrongOwner,
    /// It runs another image, template, environment or version than asked.
    WrongImage,
    /// What it runs changed since it was admitted.
    Changed,
    /// Its cloud did not prove what it runs: it names no digest, or its
    /// environment cannot be checked. An answer that made no sense is an
    /// error instead.
    Unproven,
    /// Its cloud does not enforce the lifetime asked for.
    LifetimeNotEnforced,
    /// Its cloud has not finished cleaning it. Unlike the other causes it
    /// passes: stop it and ask again.
    Pending,
    /// It failed, or is being deleted.
    Failed,
}

/// A refusal: its cause, and the cloud's own name for it, for records and
/// people (never matched on).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refused {
    /// Why.
    pub cause: RefusalCause,
    /// The cloud's own name for why, such as `wrong_environment`.
    pub detail: &'static str,
}

/// What a creation answered: the machine, what it was proven to run, and
/// whether it was refused. A refused machine is still named, so the caller
/// can record it; whether it may be removed is said at
/// [`crate::ports::IMachines`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Made {
    machine: MachineRef,
    proven: Proven,
    refusal: Option<Refused>,
}
impl Made {
    /// A creation's answer, as an adapter makes it: the machine the cloud
    /// calls `id`, carrying `key`.
    pub fn new(
        key: MachineKey,
        id: impl Into<String>,
        proven: Proven,
        refusal: Option<Refused>,
    ) -> Self {
        Self {
            machine: MachineRef::new(key).with_id(id),
            proven,
            refusal,
        }
    }
    /// The machine, with its cloud's id. Save it.
    pub fn machine(&self) -> &MachineRef {
        &self.machine
    }
    /// What it was proven to run; for a refused machine, what it reported
    /// or what was asked for. Pass it to [`crate::ports::IMachines::ready`]
    /// only when it was not refused.
    pub fn proven(&self) -> &Proven {
        &self.proven
    }
    /// Why it was refused, if it was.
    pub fn refusal(&self) -> Option<&Refused> {
        self.refusal.as_ref()
    }
}
