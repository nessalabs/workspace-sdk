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
//! remove:  retire the key ─► find by key and by id ─► delete each ─► read each
//! others:  retired? ─► the one machine that carries the key ─► act by its id
//! ```
//!
//! The states and the model are in `docs/state/machine-key.md`.
use super::{find_or_create, CreationFailure};
use crate::{
    domain::machines::{
        Idempotency, Inventory, Labels, Limits, MachineCheckpoint, MachineError, MachineKey,
        MachineRef, MachineRequest, MachineState, MachineView, Made, MoveKey, Need, Proven,
        RefusalCause, Refused, Removal, Snapshot, SnapshotKey, StopReason,
    },
    ports::{
        IConnection, ICreationSite, IMachineCloud, IMachines, IRetiredKeys, Seen, SocketForward,
        Submitted,
    },
};
use async_trait::async_trait;
use std::{collections::BTreeMap, future::Future, sync::Arc, time::Duration};

/// The longest one whole operation may take by default: above every
/// adapter's own limits, so it ends only an adapter that forgot to.
const BUDGET: Duration = Duration::from_secs(15 * 60);

/// One cloud's machines as [`IMachines`]: the application's one entry to any
/// cloud.
///
/// ```no_run
/// # use std::sync::Arc;
/// # use workspace_sdk::{ports::{IMachineCloud, IMachines, IRetiredKeys}, providers::CloudMachines};
/// # fn choose(cloud: Arc<dyn IMachineCloud>, retired: Arc<dyn IRetiredKeys>) {
/// let machines: Arc<dyn IMachines> = Arc::new(CloudMachines::new(cloud, retired));
/// # }
/// ```
///
/// It keeps nothing itself: every answer is read from the cloud and from
/// `retired`, so any number of them, in any number of processes, may serve
/// one account.
#[derive(Clone)]
pub struct CloudMachines {
    cloud: Arc<dyn IMachineCloud>,
    retired: Arc<dyn IRetiredKeys>,
    budget: Duration,
}
impl CloudMachines {
    /// `cloud`'s machines, whose given-up keys are recorded in `retired`.
    pub fn new(cloud: Arc<dyn IMachineCloud>, retired: Arc<dyn IRetiredKeys>) -> Self {
        Self {
            cloud,
            retired,
            budget: BUDGET,
        }
    }
    /// The same machines with another limit on each whole operation, instead
    /// of 15 minutes. Running out is like losing the cloud's answer.
    pub fn with_budget(mut self, budget: Duration) -> Self {
        self.budget = budget;
        self
    }

    async fn within<T>(
        &self,
        spent: MachineError,
        work: impl Future<Output = Result<T, MachineError>> + Send,
    ) -> Result<T, MachineError> {
        tokio::time::timeout(self.budget, work)
            .await
            .unwrap_or(Err(spent))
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
        let mut found = self.cloud.find(key).await?;
        found.retain(|seen| seen.key.as_ref() == Some(key));
        Ok(found)
    }
    /// The one machine `machine` names, if it exists and carries the key.
    async fn one(&self, machine: &MachineRef) -> Result<Option<Seen>, MachineError> {
        if let Some(id) = machine.id() {
            return match self.cloud.read(id).await? {
                Some(seen) if seen.key.as_ref() == Some(machine.key()) => Ok(Some(seen)),
                Some(_) => Err(MachineError::AdmissionRejected(WRONG_OWNER)),
                None => Ok(None),
            };
        }
        let mut found = self.keyed(machine.key()).await?;
        match found.len() {
            0 | 1 => Ok(found.pop()),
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
    fn offered(&self, offered: bool, need: Need) -> Result<(), MachineError> {
        offered.then_some(()).ok_or(MachineError::NotOffered(need))
    }
}

const WRONG_OWNER: Refused = Refused {
    cause: RefusalCause::WrongOwner,
    detail: "no_such_key",
};

/// An error unless `seen` is free, or held for `moving` itself.
fn unheld(seen: &Seen, moving: Option<&MoveKey>) -> Result<(), MachineError> {
    match &seen.hold {
        Some(hold) if Some(hold) != moving => Err(MachineError::Held),
        _ => Ok(()),
    }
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
}
#[async_trait]
impl ICreationSite for SnapshotSite<'_> {
    type Target = Snapshot;
    type Error = MachineError;
    fn idempotency(&self) -> Idempotency {
        Idempotency::Tagged
    }
    async fn find(&self, _key: &str) -> Result<Vec<Snapshot>, MachineError> {
        let mut found = self.cloud.snapshots().await?;
        found.retain(|snapshot| &snapshot.key == self.key);
        // Copies under one key are all of it, taken by attempts that each
        // lost its answer: the first by id is answered every time.
        found.sort_by(|a, b| a.id.cmp(&b.id));
        found.truncate(1);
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
        // It may have been given up while the cloud was making it. Deleting
        // it here saves the caller a sweep; if this fails, `list` shows it.
        if self.is_retired(key).await? {
            if let (Some(id), true) = (made.machine().id(), owned(&made)) {
                let _ = self.cloud.delete(id).await;
            }
            return Err(MachineError::KeyRetired);
        }
        Ok(made)
    }
    /// The machine a creation's answer named, read again: a cloud can answer
    /// a retried key with a machine that is already deleted, or name one that
    /// is not the caller's.
    async fn answered(&self, made: Made, key: &MachineKey) -> Result<Made, MachineError> {
        let id = made
            .machine()
            .id()
            .ok_or(MachineError::ProvisioningUncertain)?;
        match self.cloud.read(id).await {
            Ok(Some(seen)) if seen.key.as_ref() == Some(key) => Ok(made),
            Ok(Some(_)) => Ok(Made::new(
                made.machine().clone(),
                made.proven().clone(),
                Some(WRONG_OWNER),
            )),
            // Deleted, not listed yet, or no answer: the caller has a machine
            // to look for either way.
            Ok(None) | Err(_) => Err(MachineError::ProvisioningUncertain),
        }
    }
    async fn delete_all(&self, machine: &MachineRef) -> Result<Removal, MachineError> {
        self.retired.retire(machine.key()).await?;
        let mut found = BTreeMap::new();
        // Read by id first: a cloud's search may not show it yet.
        if machine.id().is_some() {
            if let Some(seen) = self.one(machine).await? {
                found.insert(seen.id.clone(), seen);
            }
        }
        for seen in self.keyed(machine.key()).await? {
            found.insert(seen.id.clone(), seen);
        }
        if found.is_empty() {
            return Ok(Removal::NotFound);
        }
        // One failure does not keep the others running.
        let mut failure = None;
        for seen in found.values() {
            if seen.state != MachineState::Removing {
                failure = self.cloud.delete(&seen.id).await.err().or(failure);
            }
        }
        if let Some(failure) = failure {
            return Err(failure);
        }
        for id in found.keys() {
            if self.cloud.read(id).await?.is_some() {
                return Ok(Removal::Pending);
            }
        }
        Ok(Removal::Removed)
    }
}

/// Whether a creation's answer is known to be the caller's.
fn owned(made: &Made) -> bool {
    made.refusal()
        .is_none_or(|refused| refused.cause != RefusalCause::WrongOwner)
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
            unheld(&seen, None)?;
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
        self.within(MachineError::Timeout, self.delete_all(machine))
            .await
    }
    async fn list(&self, labels: &Labels) -> Result<Inventory, MachineError> {
        self.within(MachineError::Timeout, async {
            let mut inventory = Inventory::default();
            let mut keyed = Vec::new();
            for seen in self.cloud.list().await? {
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
        self.offered(self.limits().connections, Need::Connections)?;
        self.within(MachineError::Timeout, async {
            let seen = self.usable(machine).await?;
            unheld(&seen, None)?;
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
            };
            // Asked again after the machine stopped, one already taken is
            // still the answer.
            if limits.needs_running && seen.state != MachineState::Running {
                let mut taken = site.find(key.as_str()).await?;
                return taken.pop().ok_or(MachineError::NotRunning);
            }
            let (snapshot, _) = find_or_create(&site, key.as_str()).await.map_err(failed)?;
            Ok(snapshot)
        })
        .await
    }
    async fn delete_snapshot(&self, key: &SnapshotKey) -> Result<(), MachineError> {
        self.offered(self.limits().snapshots.is_some(), Need::Snapshots)?;
        self.within(MachineError::Timeout, self.cloud.delete_snapshot(key))
            .await
    }
    async fn snapshots(&self) -> Result<Vec<Snapshot>, MachineError> {
        self.offered(self.limits().snapshots.is_some(), Need::Snapshots)?;
        self.within(MachineError::Timeout, self.cloud.snapshots())
            .await
    }
    async fn leave(
        &self,
        machine: &MachineRef,
        moving: &MoveKey,
    ) -> Result<MachineCheckpoint, MachineError> {
        self.offered(self.limits().moves, Need::Moves)?;
        self.within(MachineError::Timeout, async {
            let seen = self.usable(machine).await?;
            unheld(&seen, Some(moving))?;
            self.cloud.leave(&seen.id, moving).await
        })
        .await
    }
    async fn arrive(
        &self,
        machine: &MachineRef,
        checkpoint: &MachineCheckpoint,
    ) -> Result<(), MachineError> {
        self.offered(self.limits().moves, Need::Moves)?;
        if &checkpoint.from == machine.key() {
            return Err(MachineError::InvalidInput);
        }
        self.within(MachineError::Timeout, async {
            let seen = self.usable(machine).await?;
            unheld(&seen, Some(&checkpoint.moving))?;
            self.cloud.arrive(&seen.id, checkpoint).await
        })
        .await
    }
    async fn release(&self, machine: &MachineRef, moving: &MoveKey) -> Result<(), MachineError> {
        self.offered(self.limits().moves, Need::Moves)?;
        self.within(MachineError::Timeout, async {
            let seen = self.usable(machine).await?;
            unheld(&seen, Some(moving))?;
            match seen.hold {
                Some(_) => self.cloud.release(&seen.id, moving).await,
                None => Ok(()),
            }
        })
        .await
    }
}
