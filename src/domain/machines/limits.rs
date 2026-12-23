//! What a cloud can do, told before anything is asked of it.
use super::{Backstop, MachineError, MachineRequest, MachineSize, Network};

/// Something a caller may need of a cloud.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Need {
    /// The request's [`super::Lifetime`], enforced by the cloud.
    Lifetime,
    /// The request's [`MachineSize`].
    Size,
    /// Variables the cloud never shows back.
    Secrets,
    /// The request's [`Network`], enforced by the cloud.
    Network,
    /// Snapshots, taken and restored.
    Snapshots,
    /// A direct connection to a running machine.
    Connections,
    /// Holding a machine while its work moves to another.
    Moves,
}

/// Whether two creations under one key at the same moment can make two
/// machines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Idempotency {
    /// They cannot, for as long as the cloud remembers the key: its creation
    /// takes the key itself.
    Native,
    /// They can: a machine is only found by its label. Callers serialize
    /// attempts for one key.
    Tagged,
}

/// Who holds a machine to a [`Network`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetworkControl {
    /// The cloud, from outside the machine, where nothing in it can undo the
    /// rule. Only then may a request name a rule.
    Outside,
    /// Not the cloud, but a program the caller runs as root in the machine
    /// can. A request that names a rule is refused, so that nobody takes it
    /// for the cloud's; the caller decides whether its own program is enough.
    InsideOnly,
    /// Nobody, as far as the adapter knows.
    None,
}

/// One shape a cloud sells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SizeOffer {
    /// Processor time, in thousandths of a core.
    pub milli_cpus: u32,
    /// Memory, in MiB.
    pub memory_mib: u32,
    /// The smallest disk it comes with, in GiB.
    pub min_disk_gib: u32,
    /// The largest, in GiB.
    pub max_disk_gib: u32,
}
impl SizeOffer {
    /// Whether it is `size`: the same processor time and memory, with a disk
    /// within its range.
    pub fn covers(&self, size: MachineSize) -> bool {
        self.milli_cpus == size.milli_cpus
            && self.memory_mib == size.memory_mib
            && (self.min_disk_gib..=self.max_disk_gib).contains(&size.disk_gib)
    }
}

/// How a cloud takes snapshots.
///
/// Where a cloud keeps none itself, its adapter is built with the place to
/// put them and uploads there from inside the machine. The caller of
/// [`crate::ports::IMachines`] never passes an address or a credential for it,
/// and sees only that the machine must be running.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SnapshotLimits {
    /// The most one may hold, in bytes, if there is a limit.
    pub max_bytes: Option<u64>,
    /// Whether the machine must be running, because the snapshot is taken
    /// from inside it.
    pub needs_running: bool,
}

/// Everything one configured cloud can and cannot do.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Limits {
    /// Which lifetimes it enforces itself.
    pub backstop: Backstop,
    /// Whether attempts at the same moment can make two machines.
    pub idempotency: Idempotency,
    /// The shapes a request may name. When empty, every machine has the
    /// shape the cloud was configured with.
    pub sizes: Vec<SizeOffer>,
    /// Whether it keeps secret variables from being shown back.
    pub secrets: bool,
    /// Who enforces a [`Network`] other than [`Network::Open`].
    pub network: NetworkControl,
    /// How it takes snapshots, if it does.
    pub snapshots: Option<SnapshotLimits>,
    /// Whether it opens connections to a machine.
    pub connections: bool,
    /// Whether it holds machines for a move.
    pub moves: bool,
}
impl Limits {
    /// A cloud that can do nothing beyond making, stopping and removing
    /// machines. Its adapter sets what else it can do, so a limit added here
    /// later is a "cannot" until an adapter says otherwise.
    pub fn new(backstop: Backstop, idempotency: Idempotency) -> Self {
        Self {
            backstop,
            idempotency,
            sizes: Vec::new(),
            secrets: false,
            network: NetworkControl::None,
            snapshots: None,
            connections: false,
            moves: false,
        }
    }
    /// Whether a machine could be made from `request` here.
    ///
    /// # Errors
    /// [`MachineError::NotOffered`] with the first need it cannot meet.
    pub fn meet(&self, request: &MachineRequest) -> Result<(), MachineError> {
        let unmet = [
            (!self.backstop.enforces(request.lifetime()), Need::Lifetime),
            (
                request
                    .size()
                    .is_some_and(|size| !self.sizes.iter().any(|offer| offer.covers(size))),
                Need::Size,
            ),
            (
                !request.secrets().is_empty() && !self.secrets,
                Need::Secrets,
            ),
            (
                request.network() != &Network::Open && self.network != NetworkControl::Outside,
                Need::Network,
            ),
            (
                request.snapshot().is_some() && self.snapshots.is_none(),
                Need::Snapshots,
            ),
        ];
        match unmet.into_iter().find(|(unmet, _)| *unmet) {
            Some((_, need)) => Err(MachineError::NotOffered(need)),
            None => Ok(()),
        }
    }
}
