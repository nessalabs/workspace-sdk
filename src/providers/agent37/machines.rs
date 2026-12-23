//! One Agent37 workspace's instances as a caller's machines: made under a
//! key, admitted, woken, stopped and deleted.
//!
//! ```text
//! create:  find by key ─► (none) POST /instances ─► admit
//!                       └► (lost answer) find by key again
//! ready:   GET ─► admit ─► start if stopped or asleep ─► wait for running
//! stop:    GET ─► stop unless already stopped or asleep
//! ```
//!
//! Agent37 takes no idempotency key, so a creation tags its instance with
//! the caller's key, and the SDK's one creation algorithm
//! ([`crate::providers::find_or_create`]) looks for that tag before and
//! after asking. Two creations with one key at the same moment can still
//! make two instances: callers serialize creations per key, as the SDK's
//! records do, and [`Agent37Machines::create`] refuses to choose between
//! two it finds.
use super::{
    api::{Api, Instance, NewInstance, Refusal, Status},
    config::Agent37Config,
    failure::{AdmissionRefusal, Agent37Failure},
    identity::Agent37Identity,
    spec::MachineSpec,
};
use crate::{
    domain::machines::{Idempotency, Labels, Proven, Rest, KEY_LABEL},
    ports::{ICreationSite, Submitted},
    providers::{find_or_create, CreationFailure, CreationOrigin},
};
use async_trait::async_trait;
use std::time::Duration;
use tokio::time::Instant;

/// How often a wait reads the instance again.
const POLL: Duration = Duration::from_secs(2);
/// How long making a machine ready may take by default.
const READY_BUDGET: Duration = Duration::from_secs(180);

/// What an instance was admitted under: the template release it runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Admission {
    template: String,
    revision: Option<u64>,
    digest: String,
}
impl Admission {
    /// An admission the caller saved and loads again.
    ///
    /// # Errors
    /// [`Agent37Failure::InvalidInput`] for an empty template or digest.
    pub fn restore(
        template: String,
        revision: Option<u64>,
        digest: String,
    ) -> Result<Self, Agent37Failure> {
        if template.is_empty() || digest.is_empty() {
            return Err(Agent37Failure::InvalidInput);
        }
        Ok(Self {
            template,
            revision,
            digest,
        })
    }
    /// The pinned template, as the instance names it.
    pub fn template(&self) -> &str {
        &self.template
    }
    /// The template's revision, for a workspace template.
    pub fn revision(&self) -> Option<u64> {
        self.revision
    }
    /// The image digest the instance runs.
    pub fn digest(&self) -> &str {
        &self.digest
    }
}

/// What a creation returned: the instance, what it was admitted under,
/// and whether this creation made it or found it under the key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Created {
    instance: String,
    observed: Observed,
    refusal: Option<AdmissionRefusal>,
    made: bool,
}
/// What an instance reported it runs, whether or not it was admitted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Observed {
    /// Its template, as it names it.
    pub template: String,
    /// Its template's revision, if it reported one.
    pub revision: Option<u64>,
    /// Its image digest, if it reported one.
    pub digest: Option<String>,
}
impl Created {
    /// The instance's id.
    pub fn instance(&self) -> &str {
        &self.instance
    }
    /// What it was admitted under, unless it was refused; pass it to
    /// [`Agent37Machines::ready`].
    pub fn admission(&self) -> Option<Admission> {
        if self.refusal.is_some() {
            return None;
        }
        Some(Admission {
            template: self.observed.template.clone(),
            revision: self.observed.revision,
            digest: self.observed.digest.clone()?,
        })
    }
    /// What it reported it runs.
    pub fn observed(&self) -> &Observed {
        &self.observed
    }
    /// Why it is not admitted, if it is not. A refused instance is never
    /// used; it is named so the caller can record it. Whether it may be deleted
    /// is said at [`crate::ports::IMachines`].
    pub fn refusal(&self) -> Option<AdmissionRefusal> {
        self.refusal
    }
    /// Whether this call made it, rather than finding one an earlier
    /// attempt with the same key made.
    pub fn made(&self) -> bool {
        self.made
    }
}

/// The instances of one Agent37 workspace.
///
/// `stop` and `delete` act for the whole workspace: they do not check that
/// this process made the instance. Hand an `Agent37Machines` only to code
/// that owns the workspace.
#[derive(Clone, Debug)]
pub struct Agent37Machines {
    api: Api,
    budget: Duration,
}
impl Agent37Machines {
    /// The instances of the workspace `config` reaches.
    ///
    /// # Errors
    /// [`Agent37Failure::Provider`] when no HTTP client can be built.
    pub fn new(config: Agent37Config) -> Result<Self, Agent37Failure> {
        Ok(Self {
            api: Api::new(config)?,
            budget: READY_BUDGET,
        })
    }
    /// The same workspace with another budget for each readiness.
    pub fn with_budget(mut self, budget: Duration) -> Self {
        self.budget = budget;
        self
    }

    /// Make sure machines could be made from `spec`: the key works and the
    /// pinned template release exists.
    ///
    /// # Errors
    /// [`Agent37Failure::Unauthorized`] for a refused key;
    /// [`Agent37Failure::Missing`] for a template or release that is not
    /// published.
    pub async fn prepare(&self, spec: &MachineSpec) -> Result<(), Agent37Failure> {
        self.api.template(spec.template()).await?;
        Ok(())
    }

    /// Register `identity`'s public key for every instance of the
    /// workspace. Registering it again is accepted.
    ///
    /// # Errors
    /// [`Agent37Failure::InvalidInput`] when the workspace holds its 20
    /// keys already, or refuses this one.
    pub async fn register(
        &self,
        identity: &Agent37Identity,
        name: &str,
    ) -> Result<(), Agent37Failure> {
        Ok(self.api.register_key(identity.public_key(), name).await?)
    }

    /// The instance made from `spec` under `key`: the one an earlier
    /// attempt with `key` made, or a new one. `key` must be the same on
    /// every attempt for one machine and never reused for another.
    ///
    /// An instance found or made that is not what `spec` asks for is
    /// answered with [`Created::refusal`] set, so the caller can record it.
    /// One found may hold work: whether it may be deleted is said at
    /// [`crate::ports::IMachines`].
    ///
    /// # Errors
    /// [`Agent37Failure::ProvisioningUncertain`] when an instance may have
    /// been made but was not found, or is still being made: ask again with
    /// the same key. [`Agent37Failure::Ambiguous`] when two instances carry
    /// the key. [`Agent37Failure::Funds`] when the wallet or instance limit
    /// refuses.
    pub async fn create(&self, spec: &MachineSpec, key: &str) -> Result<Created, Agent37Failure> {
        valid_key(key)?;
        let site = Creation {
            api: &self.api,
            spec,
            labels: &Labels::default(),
        };
        let (instance, origin) =
            find_or_create(&site, key)
                .await
                .map_err(|failure| match failure {
                    CreationFailure::Uncertain => Agent37Failure::ProvisioningUncertain,
                    CreationFailure::Ambiguous => Agent37Failure::Ambiguous,
                    CreationFailure::Site(failure) => failure,
                })?;
        judged(instance, spec, key, origin != CreationOrigin::FoundBefore)
    }

    /// Make `instance` ready to use: check it still runs what it was
    /// admitted under, start it if it is stopped or asleep, and wait until
    /// it runs, within the budget. A timeout can cut short a start that
    /// Agent37 in fact accepted: the instance may yet come up.
    ///
    /// # Errors
    /// [`Agent37Failure::AdmissionRejected`] when it no longer runs the
    /// admitted image, or does not say which it runs;
    /// [`Agent37Failure::Provider`] when what it says makes no sense; [`Agent37Failure::Timeout`] past the budget;
    /// [`Agent37Failure::Missing`] for an instance that is gone.
    pub async fn ready(&self, instance: &str, admitted: &Admission) -> Result<(), Agent37Failure> {
        valid_instance(instance)?;
        let deadline = Instant::now() + self.budget;
        // The budget bounds every request too, not only the waits between
        // them: a slow answer ends in Timeout, never past it.
        tokio::time::timeout_at(deadline, self.ready_by(instance, admitted, deadline))
            .await
            .map_err(|_| Agent37Failure::Timeout)?
    }
    async fn ready_by(
        &self,
        instance: &str,
        admitted: &Admission,
        deadline: Instant,
    ) -> Result<(), Agent37Failure> {
        let mut started = false;
        loop {
            // A read that fails is tried again until the deadline: it
            // changes nothing.
            if let Some(found) = self.read(instance).await? {
                still_runs(&found, admitted)?;
                match found.status {
                    Status::Running => return Ok(()),
                    status if status.gone() => {
                        return Err(Agent37Failure::AdmissionRejected(AdmissionRefusal::Failed))
                    }
                    status if status.at_rest() && !started => {
                        match self.api.lifecycle(instance, "start").await {
                            Ok(()) => started = true,
                            Err(refusal) if refusal.transient() => {}
                            Err(refusal) => return Err(refusal.into()),
                        }
                    }
                    // Starting, waking, stopping, or a start still finishing.
                    _ => {}
                }
            }
            if Instant::now() + POLL > deadline {
                return Err(Agent37Failure::Timeout);
            }
            tokio::time::sleep(POLL).await;
        }
    }

    /// `instance` as the API reads it now; `None` when the read had no
    /// answer, and an error only for one the API refused.
    async fn read(&self, instance: &str) -> Result<Option<Instance>, Agent37Failure> {
        match self.api.instance(instance).await {
            Ok(found) => Ok(Some(found)),
            Err(Refusal::Unknown) => Ok(None),
            Err(refusal) if refusal.transient() => Ok(None),
            Err(refusal) => Err(refusal.into()),
        }
    }

    /// Where `instance` stands now: [`Rest::Resting`] stopped or asleep,
    /// [`Rest::Stopping`] while it stops, [`Rest::Gone`] failed, being
    /// deleted, deleted or answered 404, and [`Rest::Running`] for every
    /// other status, including one this SDK does not know. Nothing is
    /// changed.
    ///
    /// # Errors
    /// What reading it failed with, including no answer at all: unlike a
    /// stop's own polling, a read that learned nothing is not an answer.
    pub async fn rest(&self, instance: &str) -> Result<Rest, Agent37Failure> {
        valid_instance(instance)?;
        let found = match self.api.instance(instance).await {
            Ok(found) => found,
            Err(refusal) if refusal.status() == Some(404) => return Ok(Rest::Gone),
            Err(refusal) => return Err(refusal.into()),
        };
        Ok(match found.status {
            Status::Stopped | Status::Sleeping => Rest::Resting,
            Status::Stopping => Rest::Stopping,
            Status::Failed | Status::Deleting | Status::Deleted => Rest::Gone,
            Status::Provisioning
            | Status::Running
            | Status::Starting
            | Status::Restarting
            | Status::Updating
            | Status::Waking
            | Status::Unknown => Rest::Running,
        })
    }

    /// Stop `instance`, keeping its disk. One already stopped or asleep is
    /// left as it is: either bills its disk alone.
    ///
    /// # Errors
    /// [`Agent37Failure::Timeout`] when it could not be stopped within the
    /// budget; it may still be running.
    pub async fn stop(&self, instance: &str) -> Result<(), Agent37Failure> {
        valid_instance(instance)?;
        let deadline = Instant::now() + self.budget;
        // As in `ready`, the budget bounds each request. A stop cut short
        // may still have been taken: the instance may or may not be running.
        tokio::time::timeout_at(deadline, self.stop_by(instance, deadline))
            .await
            .map_err(|_| Agent37Failure::Timeout)?
    }
    async fn stop_by(&self, instance: &str, deadline: Instant) -> Result<(), Agent37Failure> {
        loop {
            if let Some(found) = self.read(instance).await? {
                match found.status {
                    status if status.at_rest() || status.gone() => return Ok(()),
                    Status::Running => match self.api.lifecycle(instance, "stop").await {
                        Ok(()) => return Ok(()),
                        Err(refusal) if refusal.transient() => {}
                        Err(Refusal::Unknown) => {}
                        Err(refusal) => return Err(refusal.into()),
                    },
                    _ => {}
                }
            }
            if Instant::now() + POLL > deadline {
                return Err(Agent37Failure::Timeout);
            }
            tokio::time::sleep(POLL).await;
        }
    }

    /// Delete `instance` and everything on it. One already gone is
    /// accepted: the API answers the same for an instance that is not this
    /// workspace's.
    ///
    /// # Errors
    /// [`Agent37Failure::Provider`] when the deletion's outcome is unknown.
    pub async fn delete(&self, instance: &str) -> Result<(), Agent37Failure> {
        valid_instance(instance)?;
        match self.api.delete(instance).await {
            Ok(()) => Ok(()),
            Err(refusal) if refusal.status() == Some(404) => Ok(()),
            Err(refusal) => Err(refusal.into()),
        }
    }
}

/// What [`super::Agent37Cloud`] does for the SDK's own rules about keys:
/// single requests, with nothing looked for first.
impl Agent37Machines {
    pub(super) fn api(&self) -> &Api {
        &self.api
    }
    /// Ask for one instance carrying `key` and `labels`.
    pub(super) async fn submit(
        &self,
        spec: &MachineSpec,
        key: &str,
        labels: &Labels,
    ) -> Result<Submitted<Created>, Agent37Failure> {
        valid_key(key)?;
        let site = Creation {
            api: &self.api,
            spec,
            labels,
        };
        let Submitted::Named(instance) = site.submit(key).await? else {
            return Ok(Submitted::Unknown);
        };
        match judged(instance, spec, key, true) {
            Ok(created) => Ok(Submitted::Named(created)),
            // Named, and still being made: looked for again by its key.
            Err(Agent37Failure::ProvisioningUncertain) => Ok(Submitted::Unknown),
            Err(failure) => Err(failure),
        }
    }
    /// Judge `instance`, found carrying `key`, as [`Self::create`] does.
    pub(super) async fn adopt(
        &self,
        spec: &MachineSpec,
        key: &str,
        instance: &str,
    ) -> Result<Created, Agent37Failure> {
        valid_instance(instance)?;
        judged(self.api.instance(instance).await?, spec, key, false)
    }
    /// Every instance of the workspace.
    pub(super) async fn instances(&self) -> Result<Vec<Instance>, Agent37Failure> {
        Ok(self.api.instances().await?)
    }
    /// `instance`, or `None` when it is not one of the workspace's.
    pub(super) async fn instance(
        &self,
        instance: &str,
    ) -> Result<Option<Instance>, Agent37Failure> {
        valid_instance(instance)?;
        match self.api.instance(instance).await {
            Ok(found) => Ok(Some(found)),
            Err(refusal) if refusal.status() == Some(404) => Ok(None),
            Err(refusal) => Err(refusal.into()),
        }
    }
}

/// Making one instance from a spec, for the SDK's creation algorithm.
struct Creation<'a> {
    api: &'a Api,
    spec: &'a MachineSpec,
    labels: &'a Labels,
}
#[async_trait]
impl ICreationSite for Creation<'_> {
    type Target = Instance;
    type Error = Agent37Failure;
    fn idempotency(&self) -> Idempotency {
        Idempotency::Tagged
    }
    /// The live instances tagged `key`.
    async fn find(&self, key: &str) -> Result<Vec<Instance>, Agent37Failure> {
        Ok(self
            .api
            .instances()
            .await?
            .into_iter()
            .filter(|instance| instance.tag(KEY_LABEL) == Some(key))
            .filter(|instance| !matches!(instance.status, Status::Deleting | Status::Deleted))
            .collect())
    }
    async fn submit(&self, key: &str) -> Result<Submitted<Instance>, Agent37Failure> {
        let spec = self.spec;
        let name = format!(
            "{}-{}",
            spec.template_name(),
            &key[key.len().saturating_sub(12)..]
        );
        let new = NewInstance {
            template: spec.template(),
            name: &name,
            region: spec.region,
            resources: spec.size,
            metadata: self.labels.iter().chain([(KEY_LABEL, key)]).collect(),
            env: &spec.variables,
            auto_sleep: true,
            idle_timeout_seconds: spec.idle.as_secs(),
        };
        match self.api.create(&new).await {
            Ok(made) => Ok(Submitted::Named(made)),
            // No answer: it may have been made, and may still be starting.
            Err(Refusal::Unknown) => Ok(Submitted::Unknown),
            Err(refusal) => Err(refusal.into()),
        }
    }
}

/// Whether a template or digest Agent37 named has the form a [`Proven`] holds.
pub(super) fn sensible(named: &str) -> bool {
    Proven::new(named.into(), None).is_ok()
}

/// `found` still runs what it was admitted under.
///
/// # Errors
/// [`Agent37Failure::AdmissionRejected`] when it runs something else or does
/// not say, unless it failed; [`Agent37Failure::Provider`] for a template or
/// digest that makes no sense.
fn still_runs(found: &Instance, admitted: &Admission) -> Result<(), Agent37Failure> {
    if found.status.gone() {
        return Ok(());
    }
    let refused = |cause| Err(Agent37Failure::AdmissionRejected(cause));
    if found.template != admitted.template {
        return match sensible(&found.template) {
            true => refused(AdmissionRefusal::ImageChanged),
            false => Err(Agent37Failure::Provider),
        };
    }
    match found.image_digest.as_deref() {
        Some(digest) if digest == admitted.digest => Ok(()),
        None | Some("") => refused(AdmissionRefusal::MissingDigest),
        Some(digest) if !sensible(digest) => Err(Agent37Failure::Provider),
        Some(_) => refused(AdmissionRefusal::ImageChanged),
    }
}
/// `instance` as a creation's answer: admitted, or refused with why.
fn judged(
    instance: Instance,
    spec: &MachineSpec,
    key: &str,
    made: bool,
) -> Result<Created, Agent37Failure> {
    let refusal = match admit(&instance, spec, key) {
        Ok(_) => None,
        Err(Agent37Failure::AdmissionRejected(cause)) => Some(cause),
        Err(other) => return Err(other),
    };
    Ok(Created {
        observed: Observed {
            template: instance.template,
            revision: instance.template_revision,
            digest: instance.image_digest.filter(|digest| !digest.is_empty()),
        },
        instance: instance.id,
        refusal,
        made,
    })
}

/// What `instance`, tagged `key`, was admitted under, if it is what `spec`
/// asks for.
fn admit(instance: &Instance, spec: &MachineSpec, key: &str) -> Result<Admission, Agent37Failure> {
    let refused = |cause| Err(Agent37Failure::AdmissionRejected(cause));
    if instance.tag(KEY_LABEL) != Some(key) {
        return refused(AdmissionRefusal::WrongOwner);
    }
    if instance.status.gone() {
        return refused(AdmissionRefusal::Failed);
    }
    // One still being made may not name its image yet: it is judged once
    // it has finished, by asking again with the same key.
    if matches!(instance.status, Status::Provisioning | Status::Unknown) {
        return Err(Agent37Failure::ProvisioningUncertain);
    }
    if instance.template != spec.template() {
        return refused(AdmissionRefusal::WrongTemplate);
    }
    let Some(digest) = instance
        .image_digest
        .clone()
        .filter(|digest| !digest.is_empty())
    else {
        return refused(AdmissionRefusal::MissingDigest);
    };
    Ok(Admission {
        template: instance.template.clone(),
        revision: instance.template_revision,
        digest,
    })
}

/// An instance id: 10 lowercase alphanumerics, which is also a DNS label.
pub(super) fn valid_instance(id: &str) -> Result<(), Agent37Failure> {
    if id.len() == 10
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    {
        Ok(())
    } else {
        Err(Agent37Failure::InvalidInput)
    }
}

fn valid_key(key: &str) -> Result<(), Agent37Failure> {
    if (8..=128).contains(&key.len())
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        Ok(())
    } else {
        Err(Agent37Failure::InvalidInput)
    }
}

#[cfg(test)]
#[path = "machines_tests.rs"]
pub(in crate::providers::agent37) mod tests;
