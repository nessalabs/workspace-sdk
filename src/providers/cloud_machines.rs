//! Every rule about a machine's key, for every cloud.
//!
//! ```text
//! create:  retired? ─► find by key ─► one ─► adopt ──────────┐
//!                                  ├► several ─► Ambiguous   │
//!                                  └► none ─► submit ─► read ┤
//!                                        lost ─► find again ─┘
//!                                                            └► retired meanwhile?
//!                                                                 no ─► Made
//!                                                                 yes ─► delete, KeyRetired
//! remove:  retire the key ─► delete the named one ─► find by key ─► delete each ─► read each
//! others:  retired? ─► the one machine that carries the key ─► act by its id
//! ```
//!
//! An id is only a hint: the key decides which machine is meant. Whether a
//! machine may be woken or written while it is held for a move is the
//! adapter's to refuse, in the request that would do it.
//!
//! The states and the model are in `docs/state/machine-key.md`.
use super::{creation, find_or_create, CreationFailure};
use crate::{
    domain::machines::{
        Applied, Idempotency, Inventory, Labels, Limits, MachineCheckpoint, MachineError,
        MachineKey, MachineRef, MachineRequest, MachineState, MachineView, Made, MoveKey, Need,
        Proven, RefusalCause, Removal, Snapshot, SnapshotKey, StopReason,
    },
    ports::{
        IConnection, ICreationSite, IMachineCloud, IMachines, IRetiredKeys, Seen, SocketForward,
        Submitted,
    },
};
use async_trait::async_trait;
use std::{collections::BTreeSet, future::Future, sync::Arc, time::Duration};
use tokio::time::Instant;

/// The longest one whole operation may take by default. An adapter ends its
/// own requests sooner; one configured to wait longer than this needs a
/// larger limit here too.
const BUDGET: Duration = Duration::from_secs(15 * 60);

/// One cloud's machines as [`IMachines`]: the application's one entry to any
/// cloud.
///
/// ```no_run
/// # use std::sync::Arc;
/// # use workspace_sdk::{
/// #     domain::machines::MachineError,
/// #     ports::{IMachineCloud, IMachines, IRetiredKeys},
/// #     providers::CloudMachines,
/// # };
/// # fn choose(
/// #     cloud: impl IMachineCloud + 'static,
/// #     retired: impl IRetiredKeys + 'static,
/// # ) -> Result<(), MachineError> {
/// let machines: Arc<dyn IMachines> = Arc::new(CloudMachines::builder(cloud, retired).build()?);
/// # Ok(())
/// # }
/// ```
///
/// It keeps nothing itself: every answer is read from the cloud and from
/// `retired`, so any number of them, in any number of processes, may serve
/// one account. Clones share the cloud and the record.
#[derive(Clone)]
pub struct CloudMachines {
    cloud: Arc<dyn IMachineCloud>,
    retired: Arc<dyn IRetiredKeys>,
    budget: Duration,
}

/// [`CloudMachines`] being put together.
#[must_use]
pub struct CloudMachinesBuilder(CloudMachines);
impl CloudMachinesBuilder {
    /// The limit on each whole operation, 15 minutes by default. Running out
    /// is like losing the cloud's answer. It must be above the longest wait
    /// the cloud's adapter was configured with, or it ends that wait early.
    pub fn budget(mut self, budget: Duration) -> Self {
        self.0.budget = budget;
        self
    }
    /// The machines.
    ///
    /// # Errors
    /// [`MachineError::InvalidInput`] for a zero budget.
    pub fn build(self) -> Result<CloudMachines, MachineError> {
        match self.0.budget.is_zero() {
            true => Err(MachineError::InvalidInput),
            false => Ok(self.0),
        }
    }
}

impl CloudMachines {
    /// `cloud`'s machines, whose given-up keys are recorded in `retired`.
    pub fn builder(
        cloud: impl IMachineCloud + 'static,
        retired: impl IRetiredKeys + 'static,
    ) -> CloudMachinesBuilder {
        CloudMachinesBuilder(Self {
            cloud: Arc::new(cloud),
            retired: Arc::new(retired),
            budget: BUDGET,
        })
    }

    async fn within<T>(
        &self,
        spent: MachineError,
        work: impl Future<Output = Result<T, MachineError>> + Send,
    ) -> Result<T, MachineError> {
        within(self.budget, spent, work).await
    }
    async fn is_retired(&self, key: &MachineKey) -> Result<bool, MachineError> {
        Ok(self
            .retired
            .retired(std::slice::from_ref(key))
            .await?
            .contains(key))
    }
    async fn not_retired(&self, key: &MachineKey) -> Result<(), MachineError> {
        match self.is_retired(key).await? {
            true => Err(MachineError::KeyRetired),
            false => Ok(()),
        }
    }
    /// Every machine carrying `key`: an adapter's search is not trusted to
    /// have compared it exactly.
    async fn keyed(&self, key: &MachineKey) -> Result<Vec<Seen>, MachineError> {
        let mut found = once(self.cloud.find(key).await?, |seen| &seen.id);
        found.retain(|seen| seen.key.as_ref() == Some(key));
        Ok(found)
    }
    /// The machine with `machine`'s id, whatever key it carries. An id that is
    /// gone, or no id at all, is no answer.
    async fn hinted(&self, machine: &MachineRef) -> Result<Option<Seen>, MachineError> {
        let Some(id) = machine.id() else {
            return Ok(None);
        };
        match self.cloud.read(id).await {
            Err(MachineError::InvalidInput) => Ok(None),
            read => read,
        }
    }
    /// The one machine `machine` names, if it exists and carries the key. One
    /// being deleted only counts when no other does.
    async fn one(&self, machine: &MachineRef) -> Result<Option<Seen>, MachineError> {
        let hinted = self.hinted(machine).await?;
        let named = hinted.filter(|seen| seen.key.as_ref() == Some(machine.key()));
        if named
            .as_ref()
            .is_some_and(|seen| seen.state != MachineState::Removing)
        {
            return Ok(named);
        }
        let (mut going, mut staying): (Vec<_>, Vec<_>) = self
            .keyed(machine.key())
            .await?
            .into_iter()
            .partition(|seen| seen.state == MachineState::Removing);
        match staying.len() {
            0 => Ok(named.or(going.pop())),
            1 => Ok(staying.pop()),
            _ => Err(MachineError::Ambiguous),
        }
    }
    /// The one machine `machine` names, still the caller's to use.
    async fn usable(&self, machine: &MachineRef) -> Result<Seen, MachineError> {
        self.not_retired(machine.key()).await?;
        match self.one(machine).await? {
            Some(seen) if seen.state != MachineState::Removing => Ok(seen),
            _ => Err(MachineError::Missing),
        }
    }
}

/// `work`, or `spent` when it takes longer than `budget`.
async fn within<T>(
    budget: Duration,
    spent: MachineError,
    work: impl Future<Output = Result<T, MachineError>> + Send,
) -> Result<T, MachineError> {
    tokio::time::timeout(budget, work)
        .await
        .unwrap_or(Err(spent))
}

/// `found` with each `id` once: a list read in pages can repeat one.
fn once<T>(mut found: Vec<T>, id: impl Fn(&T) -> &str) -> Vec<T> {
    let mut ids = BTreeSet::new();
    found.retain(|one| ids.insert(id(one).to_owned()));
    found
}
/// Every snapshot `cloud` keeps for this SDK.
async fn snapshots(cloud: &dyn IMachineCloud) -> Result<Vec<Snapshot>, MachineError> {
    Ok(once(cloud.snapshots().await?, |snapshot| &snapshot.id))
}

/// An error unless `offered`.
fn needs(offered: bool, need: Need) -> Result<(), MachineError> {
    offered.then_some(()).ok_or(MachineError::NotOffered(need))
}

fn view(seen: Seen, key: MachineKey, retired: bool) -> MachineView {
    MachineView {
        machine: MachineRef::new(key).with_id(seen.id),
        state: seen.state,
        labels: seen.labels,
        hold: seen.hold,
        retired,
    }
}

/// What a creation came to: a machine an earlier attempt made, or an answer.
enum Target {
    Found(String),
    Answered(Made),
}
/// The creation of one machine.
struct MachineSite<'a> {
    machines: &'a CloudMachines,
    request: &'a MachineRequest,
    key: &'a MachineKey,
}
#[async_trait]
impl ICreationSite for MachineSite<'_> {
    type Target = Target;
    type Error = MachineError;
    /// Always looked for first: a cloud that takes the key itself forgets it
    /// after a while, and would then make a second machine.
    fn idempotency(&self) -> Idempotency {
        Idempotency::Tagged
    }
    async fn find(&self, _key: &str) -> Result<Vec<Target>, MachineError> {
        let mut found = self.machines.keyed(self.key).await?;
        found.retain(|seen| seen.state != MachineState::Removing);
        Ok(found
            .into_iter()
            .map(|seen| Target::Found(seen.id))
            .collect())
    }
    async fn submit(&self, _key: &str) -> Result<Submitted<Target>, MachineError> {
        Ok(
            match self.machines.cloud.submit(self.request, self.key).await? {
                Submitted::Named(made) => Submitted::Named(Target::Answered(made)),
                Submitted::Unknown => Submitted::Unknown,
            },
        )
    }
}

/// The creation of one snapshot of machine `id`.
struct SnapshotSite<'a> {
    cloud: &'a dyn IMachineCloud,
    id: &'a str,
    key: &'a SnapshotKey,
    machine: &'a MachineKey,
}
#[async_trait]
impl ICreationSite for SnapshotSite<'_> {
    type Target = Snapshot;
    type Error = MachineError;
    fn idempotency(&self) -> Idempotency {
        Idempotency::Tagged
    }
    async fn find(&self, _key: &str) -> Result<Vec<Snapshot>, MachineError> {
        let mut found = snapshots(self.cloud).await?;
        // Several under one key are answered as several, as for machines.
        found.retain(|snapshot| &snapshot.key == self.key);
        if found.iter().any(|kept| &kept.machine != self.machine) {
            return Err(MachineError::KeyTaken);
        }
        Ok(found)
    }
    async fn submit(&self, _key: &str) -> Result<Submitted<Snapshot>, MachineError> {
        self.cloud.take_snapshot(self.id, self.key).await
    }
}

fn failed(failure: CreationFailure<MachineError>) -> MachineError {
    match failure {
        CreationFailure::Uncertain => MachineError::ProvisioningUncertain,
        CreationFailure::Ambiguous => MachineError::Ambiguous,
        CreationFailure::Site(error) => error,
    }
}

impl CloudMachines {
    async fn make(&self, request: &MachineRequest, key: &MachineKey) -> Result<Made, MachineError> {
        self.not_retired(key).await?;
        let site = MachineSite {
            machines: self,
            request,
            key,
        };
        let made = match find_or_create(&site, key.as_str()).await.map_err(failed)?.0 {
            Target::Found(id) => self.cloud.adopt(request, key, &id).await?,
            Target::Answered(made) => self.answered(made, key).await?,
        };
        // Its label changed since it was found: it is not the caller's now.
        if made
            .refusal()
            .is_some_and(|refused| refused.cause == RefusalCause::WrongOwner)
        {
            return Err(MachineError::ProvisioningUncertain);
        }
        // It may have been given up while the cloud was making it. Deleting
        // it here saves the caller a sweep; if this fails, `list` shows it.
        if self.is_retired(key).await? {
            if let Some(id) = made.machine().id() {
                let _ = self.cloud.delete(id).await;
            }
            return Err(MachineError::KeyRetired);
        }
        Ok(made)
    }
    /// The machine a creation's answer named, once it was read carrying the
    /// key: a cloud can answer a retried key with a machine that is already
    /// deleted, or name one that is not the caller's.
    async fn answered(&self, made: Made, key: &MachineKey) -> Result<Made, MachineError> {
        match self.hinted(made.machine()).await {
            Ok(Some(seen))
                if seen.key.as_ref() == Some(key) && seen.state != MachineState::Removing =>
            {
                Ok(made)
            }
            // Deleted, being deleted, not listed yet, someone else's, or no answer: the
            // caller has a machine to look for either way.
            _ => Err(MachineError::ProvisioningUncertain),
        }
    }
    /// Delete every machine of a key that was just retired.
    async fn sweep(&self, machine: &MachineRef) -> Result<Removal, MachineError> {
        let mut sweep = Sweep::default();
        // The named one first: a search may not show it yet, or fail.
        let hinted = self.hinted(machine).await.map(Vec::from_iter);
        let (named, unkeyed) = match hinted {
            Ok(mut seen) => {
                let unkeyed = seen.iter().any(|seen| seen.key.is_none());
                seen.retain(|seen| seen.key.as_ref() == Some(machine.key()));
                (Ok(seen), unkeyed)
            }
            Err(error) => (Err(error), false),
        };
        sweep.delete(self, named).await;
        sweep.delete(self, self.keyed(machine.key()).await).await;
        if let Some(failure) = sweep.failure {
            return Err(failure);
        }
        for id in &sweep.asked {
            if self.cloud.read(id).await?.is_some() {
                return Ok(Removal::Pending);
            }
        }
        Ok(match (sweep.asked.is_empty(), unkeyed) {
            (false, _) => Removal::Removed,
            (true, true) => Removal::Unkeyed,
            (true, false) => Removal::NotFound,
        })
    }
}

/// The deletions of one removal. One failure keeps no other machine running.
#[derive(Default)]
struct Sweep {
    asked: BTreeSet<String>,
    failure: Option<MachineError>,
}
impl Sweep {
    /// Delete what was `found`, except what was already asked for.
    async fn delete(&mut self, machines: &CloudMachines, found: Result<Vec<Seen>, MachineError>) {
        for seen in found.unwrap_or_else(|failure| {
            self.failure = Some(failure);
            Vec::new()
        }) {
            let new = self.asked.insert(seen.id.clone());
            if new && seen.state != MachineState::Removing {
                if let Err(failure) = machines.cloud.delete(&seen.id).await {
                    self.failure = Some(failure);
                }
            }
        }
    }
}

#[async_trait]
impl IMachines for CloudMachines {
    fn limits(&self) -> Limits {
        self.cloud.limits()
    }
    async fn prepare(&self, request: &MachineRequest) -> Result<(), MachineError> {
        self.limits().meet(request)?;
        self.within(MachineError::Timeout, self.cloud.prepare(request))
            .await
    }
    async fn create(
        &self,
        request: &MachineRequest,
        key: &MachineKey,
    ) -> Result<Made, MachineError> {
        self.limits().meet(request)?;
        self.within(MachineError::ProvisioningUncertain, self.make(request, key))
            .await
    }
    async fn ready(
        &self,
        request: &MachineRequest,
        machine: &MachineRef,
        proven: &Proven,
    ) -> Result<(), MachineError> {
        self.limits().meet(request)?;
        self.within(MachineError::Timeout, async {
            let seen = self.usable(machine).await?;
            self.cloud.ready(request, &seen.id, proven).await
        })
        .await
    }
    async fn state(&self, machine: &MachineRef) -> Result<Option<MachineView>, MachineError> {
        self.within(MachineError::Timeout, async {
            let Some(seen) = self.one(machine).await? else {
                return Ok(None);
            };
            let retired = self.is_retired(machine.key()).await?;
            Ok(Some(view(seen, machine.key().clone(), retired)))
        })
        .await
    }
    async fn stop(&self, machine: &MachineRef, reason: StopReason) -> Result<(), MachineError> {
        self.within(MachineError::Timeout, async {
            match self.one(machine).await? {
                Some(seen) => self.cloud.stop(&seen.id, reason).await,
                None => Err(MachineError::Missing),
            }
        })
        .await
    }
    async fn remove(&self, machine: &MachineRef) -> Result<Removal, MachineError> {
        let began = Instant::now();
        self.within(MachineError::Records, self.retired.retire(machine.key()))
            .await?;
        let left = self.budget.saturating_sub(began.elapsed());
        let swept = within(left, MachineError::Timeout, self.sweep(machine));
        swept.await.map_err(|failure| match failure.applied() {
            // The key was retired, whatever the cloud then said.
            Applied::No => MachineError::Provider,
            Applied::Unknown => failure,
        })
    }
    async fn list(&self, labels: &Labels) -> Result<Inventory, MachineError> {
        self.within(MachineError::Timeout, async {
            let mut inventory = Inventory::default();
            let mut keyed = Vec::new();
            for seen in once(self.cloud.list().await?, |seen| &seen.id) {
                if !seen.labels.contain(labels) {
                    continue;
                }
                match seen.key.clone() {
                    Some(key) => keyed.push((key, seen)),
                    None => inventory.unkeyed.push(seen.id),
                }
            }
            let keys: Vec<_> = keyed.iter().map(|(key, _)| key.clone()).collect();
            let retired = self.retired.retired(&keys).await?;
            inventory.machines = keyed
                .into_iter()
                .map(|(key, seen)| {
                    let retired = retired.contains(&key);
                    view(seen, key, retired)
                })
                .collect();
            Ok(inventory)
        })
        .await
    }
    async fn connect(
        &self,
        machine: &MachineRef,
        forward: Option<SocketForward>,
    ) -> Result<Arc<dyn IConnection>, MachineError> {
        needs(self.limits().connections, Need::Connections)?;
        self.within(MachineError::Timeout, async {
            let seen = self.usable(machine).await?;
            if seen.hold.is_some() {
                return Err(MachineError::Held);
            }
            if seen.state != MachineState::Running {
                return Err(MachineError::NotRunning);
            }
            self.cloud.connect(&seen.id, forward).await
        })
        .await
    }
    async fn take_snapshot(
        &self,
        machine: &MachineRef,
        key: &SnapshotKey,
    ) -> Result<Snapshot, MachineError> {
        let limits = self
            .limits()
            .snapshots
            .ok_or(MachineError::NotOffered(Need::Snapshots))?;
        self.within(MachineError::ProvisioningUncertain, async {
            let seen = self.usable(machine).await?;
            let site = SnapshotSite {
                cloud: self.cloud.as_ref(),
                id: &seen.id,
                key,
                machine: machine.key(),
            };
            // Asked again after the machine stopped, one already taken is
            // still the answer.
            if limits.needs_running && seen.state != MachineState::Running {
                let taken = creation::one(site.find(key.as_str()).await?).map_err(failed)?;
                return taken.ok_or(MachineError::NotRunning);
            }
            let (snapshot, _) = find_or_create(&site, key.as_str()).await.map_err(failed)?;
            Ok(snapshot)
        })
        .await
    }
    async fn delete_snapshot(&self, key: &SnapshotKey) -> Result<(), MachineError> {
        needs(self.limits().snapshots.is_some(), Need::Snapshots)?;
        self.within(MachineError::Timeout, self.cloud.delete_snapshot(key))
            .await
    }
    async fn snapshots(&self) -> Result<Vec<Snapshot>, MachineError> {
        needs(self.limits().snapshots.is_some(), Need::Snapshots)?;
        self.within(MachineError::Timeout, snapshots(self.cloud.as_ref()))
            .await
    }
    async fn leave(
        &self,
        machine: &MachineRef,
        moving: &MoveKey,
    ) -> Result<MachineCheckpoint, MachineError> {
        needs(self.limits().moves, Need::Moves)?;
        self.within(MachineError::Timeout, async {
            let seen = self.usable(machine).await?;
            self.cloud.leave(&seen.id, moving).await
        })
        .await
    }
    async fn arrive(
        &self,
        machine: &MachineRef,
        checkpoint: &MachineCheckpoint,
    ) -> Result<(), MachineError> {
        needs(self.limits().moves, Need::Moves)?;
        if &checkpoint.from == machine.key() {
            return Err(MachineError::InvalidInput);
        }
        self.within(MachineError::Timeout, async {
            let seen = self.usable(machine).await?;
            self.cloud.arrive(&seen.id, checkpoint).await
        })
        .await
    }
    async fn release(&self, machine: &MachineRef, moving: &MoveKey) -> Result<(), MachineError> {
        needs(self.limits().moves, Need::Moves)?;
        self.within(MachineError::Timeout, async {
            let seen = self.usable(machine).await?;
            // Also when it is not held: an earlier step may still arrive.
            self.cloud.release(&seen.id, moving).await
        })
        .await
    }
}
