//! What a caller asks a machine to be.
use super::{Lifetime, MachineError, SnapshotKey};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
};

/// The most variables one machine is made with.
pub const MAX_MACHINE_VARIABLES: usize = 64;
/// The longest variable value, in bytes.
pub const MAX_MACHINE_VARIABLE: usize = 4096;
/// The most labels one machine carries.
pub const MAX_LABELS: usize = 16;
/// The longest label value, in bytes.
pub const MAX_LABEL: usize = 256;
/// The most destinations one machine may be allowed.
pub const MAX_NETWORK_HOSTS: usize = 256;
/// What the SDK's own label names start with.
const RESERVED: &str = "workspace_sdk";

/// The caller's labels on a machine, for finding a group of them again.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Labels(BTreeMap<String, String>);
impl Labels {
    /// # Errors
    /// [`MachineError::InvalidInput`] for more than [`MAX_LABELS`], a name
    /// that is not a lowercase letter followed by at most 62 lowercase
    /// letters, digits or `_`, a name starting `workspace_sdk`, or a value
    /// that is not 1 to [`MAX_LABEL`] printable ASCII bytes without spaces.
    pub fn new(labels: BTreeMap<String, String>) -> Result<Self, MachineError> {
        if labels.len() > MAX_LABELS || !labels.iter().all(|(name, value)| well_formed(name, value))
        {
            return Err(MachineError::InvalidInput);
        }
        Ok(Self(labels))
    }
    /// The labels among those a cloud reports that a caller of this SDK could
    /// have written. Another program's labels are left out.
    pub fn reported<'a>(all: impl IntoIterator<Item = (&'a str, &'a str)>) -> Self {
        Self(
            all.into_iter()
                .filter(|(name, value)| well_formed(name, value))
                .map(|(name, value)| (name.to_owned(), value.to_owned()))
                .collect(),
        )
    }
    /// Each name and its value.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.0
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
    }
    /// Whether every one of `wanted` is here with the same value.
    pub fn contain(&self, wanted: &Labels) -> bool {
        wanted
            .0
            .iter()
            .all(|(name, value)| self.0.get(name) == Some(value))
    }
}
fn well_formed(name: &str, value: &str) -> bool {
    name.len() <= 63
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        && !name.starts_with(RESERVED)
        && (1..=MAX_LABEL).contains(&value.len())
        && value.bytes().all(|b| b.is_ascii_graphic())
}

/// A machine's shape.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MachineSize {
    /// Processor time, in thousandths of a core.
    pub milli_cpus: u32,
    /// Memory, in MiB.
    pub memory_mib: u32,
    /// Disk, in GiB.
    pub disk_gib: u32,
}

/// Where a machine's own connections may go. The caller decides the rule; a
/// cloud only enforces it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Network {
    /// Anywhere. Nothing is asked of the cloud.
    #[default]
    Open,
    /// Only to these host names or address ranges; to none when empty.
    Only(BTreeSet<String>),
}

/// What one machine is made from, on whichever cloud. Every attempt under
/// one key sends the same request.
///
/// Its `Debug` shows variable names only, never their values.
#[derive(Clone, PartialEq, Eq)]
pub struct MachineRequest {
    template: String,
    lifetime: Lifetime,
    variables: BTreeMap<String, String>,
    secrets: BTreeSet<String>,
    labels: Labels,
    size: Option<MachineSize>,
    network: Network,
    snapshot: Option<SnapshotKey>,
}
impl MachineRequest {
    /// A machine made from `template` (the cloud's image or pinned
    /// template), stopped by its cloud as `lifetime` says, holding
    /// `variables` in its environment. Each cloud checks the template's
    /// form.
    ///
    /// # Errors
    /// [`MachineError::InvalidInput`] for an empty template or one over 128
    /// bytes or with anything but printable ASCII, a zero lifetime, more than
    /// [`MAX_MACHINE_VARIABLES`] variables, a variable not named like a
    /// shell variable (at most 128 bytes), or a value over
    /// [`MAX_MACHINE_VARIABLE`] bytes or holding NUL.
    pub fn new(
        template: impl Into<String>,
        lifetime: Lifetime,
        variables: BTreeMap<String, String>,
    ) -> Result<Self, MachineError> {
        let template = template.into();
        let named = |name: &str| {
            !name.is_empty()
                && name.len() <= 128
                && !name.as_bytes()[0].is_ascii_digit()
                && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        };
        if template.is_empty()
            || template.len() > 128
            || !template.bytes().all(|b| b.is_ascii_graphic())
            || lifetime.duration().is_some_and(|d| d.is_zero())
            || variables.len() > MAX_MACHINE_VARIABLES
            || variables.iter().any(|(name, value)| {
                !named(name) || value.len() > MAX_MACHINE_VARIABLE || value.contains('\0')
            })
        {
            return Err(MachineError::InvalidInput);
        }
        Ok(Self {
            template,
            lifetime,
            variables,
            secrets: BTreeSet::new(),
            labels: Labels::default(),
            size: None,
            network: Network::Open,
            snapshot: None,
        })
    }
    /// The same machine carrying `labels`.
    pub fn with_labels(mut self, labels: Labels) -> Self {
        self.labels = labels;
        self
    }
    /// The same machine in this shape. Without one, its cloud's configured
    /// shape is used.
    pub fn with_size(mut self, size: MachineSize) -> Self {
        self.size = Some(size);
        self
    }
    /// The same machine, whose variables named in `secrets` must reach it
    /// without its cloud showing them back to anyone who can read the
    /// account.
    ///
    /// # Errors
    /// [`MachineError::InvalidInput`] for a name that is not one of its
    /// variables.
    pub fn with_secrets(mut self, secrets: BTreeSet<String>) -> Result<Self, MachineError> {
        if !secrets.iter().all(|name| self.variables.contains_key(name)) {
            return Err(MachineError::InvalidInput);
        }
        self.secrets = secrets;
        Ok(self)
    }
    /// The same machine, held to `network` by its cloud.
    ///
    /// # Errors
    /// [`MachineError::InvalidInput`] for more than [`MAX_NETWORK_HOSTS`]
    /// hosts, or one that is not 1 to 253 letters, digits, `.`, `-`, `*`,
    /// `:` or `/`.
    pub fn with_network(mut self, network: Network) -> Result<Self, MachineError> {
        if let Network::Only(hosts) = &network {
            let plain = |host: &String| {
                (1..=253).contains(&host.len())
                    && host
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b".-*:/".contains(&b))
            };
            if hosts.len() > MAX_NETWORK_HOSTS || !hosts.iter().all(plain) {
                return Err(MachineError::InvalidInput);
            }
        }
        self.network = network;
        Ok(self)
    }
    /// The same machine, starting from the files in `snapshot` instead of its
    /// template's.
    pub fn from_snapshot(mut self, snapshot: SnapshotKey) -> Self {
        self.snapshot = Some(snapshot);
        self
    }
    /// The image or pinned template.
    pub fn template(&self) -> &str {
        &self.template
    }
    /// How its cloud stops it when nothing else does.
    pub fn lifetime(&self) -> Lifetime {
        self.lifetime
    }
    /// Variables set in it when it is made, secret ones included.
    pub fn variables(&self) -> &BTreeMap<String, String> {
        &self.variables
    }
    /// The names of the variables that are secret.
    pub fn secrets(&self) -> &BTreeSet<String> {
        &self.secrets
    }
    /// The caller's labels on it.
    pub fn labels(&self) -> &Labels {
        &self.labels
    }
    /// The shape asked for, if any.
    pub fn size(&self) -> Option<MachineSize> {
        self.size
    }
    /// Where its connections may go.
    pub fn network(&self) -> &Network {
        &self.network
    }
    /// The snapshot it starts from, if any.
    pub fn snapshot(&self) -> Option<&SnapshotKey> {
        self.snapshot.as_ref()
    }
}
impl fmt::Debug for MachineRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MachineRequest")
            .field("template", &self.template)
            .field("lifetime", &self.lifetime)
            .field("variables", &self.variables.keys().collect::<Vec<_>>())
            .field("secrets", &self.secrets)
            .field("labels", &self.labels)
            .field("size", &self.size)
            .field("network", &self.network)
            .field("snapshot", &self.snapshot)
            .finish()
    }
}
