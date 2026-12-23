//! What a caller asks a machine to be.
use super::{Lifetime, MachineError, Snapshot};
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
/// The longest template, in bytes: long enough for an image named by its
/// registry, repository and digest.
pub const MAX_TEMPLATE: usize = 384;
/// The longest network destination, in bytes: a host name, `:` and a port.
const MAX_DESTINATION: usize = 260;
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
    /// Only to these destinations; to none when empty. Each is a host name,
    /// `*.` and a host name, or an address range, and may end in `:` and one
    /// port.
    Only(BTreeSet<String>),
}

/// What one machine is made from, on whichever cloud. Every attempt under
/// one key sends the same request.
///
/// ```
/// # use std::{collections::BTreeMap, time::Duration};
/// # use workspace_sdk::domain::machines::{Lifetime, MachineRequest};
/// # fn main() -> Result<(), workspace_sdk::domain::machines::MachineError> {
/// let request = MachineRequest::builder("nessa-runtime@3", Lifetime::Idle(Duration::from_secs(900)))
///     .variables(BTreeMap::from([("ROOM".into(), "17".into())]))
///     .build()?;
/// # Ok(())
/// # }
/// ```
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
    snapshot: Option<Snapshot>,
}

/// A [`MachineRequest`] being put together. Nothing is checked before
/// [`Self::build`].
#[derive(Clone, Debug)]
#[must_use]
pub struct MachineRequestBuilder(MachineRequest);
impl MachineRequestBuilder {
    /// Set `variables` in the machine's environment. None by default.
    pub fn variables(mut self, variables: BTreeMap<String, String>) -> Self {
        self.0.variables = variables;
        self
    }
    /// The variables named here must reach the machine without its cloud
    /// showing them back to anyone who can read the account. None by default.
    pub fn secrets(mut self, secrets: BTreeSet<String>) -> Self {
        self.0.secrets = secrets;
        self
    }
    /// Carry `labels`, so that a group of machines is found again. None by
    /// default.
    pub fn labels(mut self, labels: Labels) -> Self {
        self.0.labels = labels;
        self
    }
    /// Have this shape. By default it has the one its cloud was configured
    /// with.
    pub fn size(mut self, size: MachineSize) -> Self {
        self.0.size = Some(size);
        self
    }
    /// Be held to `network` by its cloud. [`Network::Open`] by default.
    pub fn network(mut self, network: Network) -> Self {
        self.0.network = network;
        self
    }
    /// Start from the files in `snapshot`, as
    /// [`crate::ports::IMachines::take_snapshot`] answered it. By default it
    /// starts from its template's.
    pub fn snapshot(mut self, snapshot: Snapshot) -> Self {
        self.0.snapshot = Some(snapshot);
        self
    }
    /// The request, checked. Whether a cloud can meet it is
    /// [`super::Limits::meet`]'s answer, and each cloud checks the template's
    /// form.
    ///
    /// # Errors
    /// [`MachineError::InvalidInput`] for an empty template or one over
    /// [`MAX_TEMPLATE`] bytes or with anything but printable ASCII; a zero
    /// lifetime; more than [`MAX_MACHINE_VARIABLES`] variables, one not named
    /// like a shell variable (at most 128 bytes), or a value over
    /// [`MAX_MACHINE_VARIABLE`] bytes or holding NUL; a secret that names no
    /// variable; more than [`MAX_NETWORK_HOSTS`] destinations, or one that is
    /// not 1 to 260 letters, digits, `.`, `-`, `*`, `:` or `/`.
    pub fn build(self) -> Result<MachineRequest, MachineError> {
        let request = self.0;
        let template = &request.template;
        let sound = (1..=MAX_TEMPLATE).contains(&template.len())
            && template.bytes().all(|b| b.is_ascii_graphic())
            && !request.lifetime.duration().is_some_and(|d| d.is_zero())
            && request.variables.len() <= MAX_MACHINE_VARIABLES
            && request.variables.iter().all(|(name, value)| {
                variable(name) && value.len() <= MAX_MACHINE_VARIABLE && !value.contains('\0')
            })
            && request
                .secrets
                .iter()
                .all(|name| request.variables.contains_key(name))
            && match &request.network {
                Network::Open => true,
                Network::Only(hosts) => {
                    hosts.len() <= MAX_NETWORK_HOSTS && hosts.iter().all(|host| destination(host))
                }
            };
        sound.then_some(request).ok_or(MachineError::InvalidInput)
    }
}
fn variable(name: &str) -> bool {
    (1..=128).contains(&name.len())
        && !name.as_bytes()[0].is_ascii_digit()
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}
fn destination(host: &str) -> bool {
    (1..=MAX_DESTINATION).contains(&host.len())
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-*:/".contains(&b))
}

impl MachineRequest {
    /// A machine made from `template` (the cloud's image or pinned template)
    /// and stopped by its cloud as `lifetime` says.
    pub fn builder(template: impl Into<String>, lifetime: Lifetime) -> MachineRequestBuilder {
        MachineRequestBuilder(Self {
            template: template.into(),
            lifetime,
            variables: BTreeMap::new(),
            secrets: BTreeSet::new(),
            labels: Labels::default(),
            size: None,
            network: Network::Open,
            snapshot: None,
        })
    }
    /// A request that differs from this one in what is set next.
    pub fn into_builder(self) -> MachineRequestBuilder {
        MachineRequestBuilder(self)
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
    pub fn snapshot(&self) -> Option<&Snapshot> {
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
