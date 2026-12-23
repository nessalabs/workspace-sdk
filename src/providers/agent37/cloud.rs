//! Agent37 as one of a caller's clouds: [`Agent37Machines`] behind the
//! provider-neutral [`IMachineCloud`] port.
//!
//! ```text
//! MachineRequest (+ size) ─► MachineSpec
//! submit, adopt ─► Created ─► Made { proven: "agent37:<template>[#<revision>]" + image digest }
//! ready(proven) ─► Admission ─► Agent37Machines::ready
//! find, list ─► every instance of the workspace: Agent37 has no filter
//! ```
//!
//! Agent37's backstop is idle sleep, within [`IDLE`]: a [`Lifetime::Hard`]
//! is refused, and [`Lifetime::Unlimited`] sleeps after the longest idle
//! time, keeping its disk; [`crate::ports::IMachines::ready`] wakes it. A key
//! is found through the instance's metadata alone: Agent37 forgets a deleted
//! instance's.
use super::{
    api::{Instance, Status},
    failure::{AdmissionRefusal, Agent37Failure},
    machines::{sensible, valid_instance, Admission, Agent37Machines, Created},
    provider::USER,
    spec::{MachineSpec, Size, IDLE, SHAPES},
    target, Agent37Identity,
};
use crate::{
    domain::machines::{
        Backstop, Idempotency, Labels, Lifetime, Limits, MachineError, MachineKey, MachineRequest,
        MachineSize, MachineState, Made, Need, Proven, RefusalCause, Refused, SizeOffer,
        StopReason, KEY_LABEL,
    },
    ports::{IConnection, IMachineCloud, Seen, SocketForward, Submitted},
};
use async_trait::async_trait;
use std::{sync::Arc, time::Duration};

const PROVEN_PREFIX: &str = "agent37:";

/// One Agent37 workspace's instances, for [`crate::providers::CloudMachines`].
#[derive(Clone, Debug)]
pub struct Agent37Cloud {
    machines: Agent37Machines,
    size: Option<Size>,
    identity: Option<Arc<Agent37Identity>>,
}
impl Agent37Cloud {
    /// `machines`' instances, of Agent37's smallest shape where a request
    /// names none.
    pub fn new(machines: Agent37Machines) -> Self {
        Self {
            machines,
            size: None,
            identity: None,
        }
    }
    /// The same instances, connected to as `identity`, whose key was
    /// registered with [`Agent37Machines::register`]. Without one there are
    /// no connections.
    pub fn with_identity(mut self, identity: Arc<Agent37Identity>) -> Self {
        self.identity = Some(identity);
        self
    }
    /// The same instances in another shape where a request names none.
    pub fn with_size(mut self, size: Size) -> Self {
        self.size = Some(size);
        self
    }

    /// Agent37's spec for `request`.
    fn spec(&self, request: &MachineRequest) -> Result<MachineSpec, MachineError> {
        let idle = match request.lifetime() {
            Lifetime::Unlimited => *IDLE.end(),
            // Whole seconds, rounded up, so it never sleeps sooner than asked.
            Lifetime::Idle(idle) => Duration::from_secs(
                idle.as_secs()
                    .checked_add(u64::from(idle.subsec_nanos() > 0))
                    .ok_or(MachineError::InvalidInput)?,
            ),
            Lifetime::Hard(_) => return Err(MachineError::InvalidInput),
        };
        let spec = MachineSpec::new(request.template(), idle, request.variables().clone())
            .map_err(error)?;
        let size = match request.size() {
            Some(asked) => Some(size(asked)?),
            None => self.size,
        };
        Ok(match size {
            Some(size) => spec.with_size(size),
            None => spec,
        })
    }
}

const MIB_PER_GB: u32 = 1024;

/// Agent37's name for a shape one of [`SHAPES`] covers.
fn size(asked: MachineSize) -> Result<Size, MachineError> {
    let cpu = u8::try_from(asked.milli_cpus / 1000).map_err(|_| MachineError::InvalidInput)?;
    let memory =
        u16::try_from(asked.memory_mib / MIB_PER_GB).map_err(|_| MachineError::InvalidInput)?;
    let disk = u16::try_from(asked.disk_gib).map_err(|_| MachineError::InvalidInput)?;
    if !asked.milli_cpus.is_multiple_of(1000) || !asked.memory_mib.is_multiple_of(MIB_PER_GB) {
        return Err(MachineError::InvalidInput);
    }
    Size::new(cpu, memory, disk).map_err(error)
}

#[async_trait]
impl IMachineCloud for Agent37Cloud {
    fn limits(&self) -> Limits {
        let mut limits = Limits::new(
            Backstop::IdleSleep {
                shortest: *IDLE.start(),
                longest: *IDLE.end(),
            },
            Idempotency::Tagged,
        );
        limits.sizes = SHAPES
            .iter()
            .map(|(cpu, memory, disk)| SizeOffer {
                milli_cpus: u32::from(*cpu) * 1000,
                memory_mib: u32::from(*memory) * MIB_PER_GB,
                min_disk_gib: u32::from(*disk.start()),
                max_disk_gib: u32::from(*disk.end()),
            })
            .collect();
        limits.connections = self.identity.is_some();
        limits
    }
    async fn prepare(&self, request: &MachineRequest) -> Result<(), MachineError> {
        self.machines
            .prepare(&self.spec(request)?)
            .await
            .map_err(error)
    }
    async fn find(&self, key: &MachineKey) -> Result<Vec<Seen>, MachineError> {
        let mut found = self.list().await?;
        found.retain(|seen| seen.key.as_ref() == Some(key));
        Ok(found)
    }
    async fn read(&self, id: &str) -> Result<Option<Seen>, MachineError> {
        valid_instance(id).map_err(error)?;
        let found = self.machines.instance(id).await.map_err(asked)?;
        Ok(found.and_then(seen))
    }
    async fn list(&self) -> Result<Vec<Seen>, MachineError> {
        let all = self.machines.instances().await.map_err(asked)?;
        Ok(all.into_iter().filter_map(seen).collect())
    }
    async fn submit(
        &self,
        request: &MachineRequest,
        key: &MachineKey,
    ) -> Result<Submitted<Made>, MachineError> {
        let submitted = self
            .machines
            .submit(&self.spec(request)?, key.as_str(), request.labels())
            .await
            .map_err(error)?;
        Ok(match submitted {
            // One that makes no sense is found by its key and read again.
            Submitted::Named(created) => {
                made(&created, request, key).map_or(Submitted::Unknown, Submitted::Named)
            }
            Submitted::Unknown => Submitted::Unknown,
        })
    }
    async fn adopt(
        &self,
        request: &MachineRequest,
        key: &MachineKey,
        id: &str,
    ) -> Result<Made, MachineError> {
        let created = self
            .machines
            .adopt(&self.spec(request)?, key.as_str(), id)
            .await
            .map_err(asked)?;
        made(&created, request, key)
    }
    async fn ready(
        &self,
        _request: &MachineRequest,
        id: &str,
        proven: &Proven,
    ) -> Result<(), MachineError> {
        self.machines
            .ready(id, &admission(proven)?)
            .await
            .map_err(asked)
    }
    async fn stop(&self, id: &str, _reason: StopReason) -> Result<(), MachineError> {
        self.machines.stop(id).await.map_err(asked)
    }
    async fn delete(&self, id: &str) -> Result<(), MachineError> {
        self.machines.delete(id).await.map_err(asked)
    }
    async fn connect(
        &self,
        id: &str,
        forward: Option<SocketForward>,
    ) -> Result<Arc<dyn IConnection>, MachineError> {
        let identity = self
            .identity
            .clone()
            .ok_or(MachineError::NotOffered(Need::Connections))?;
        match target::connect(self.machines.api(), identity, id, USER, forward).await {
            Ok(connection) => Ok(connection),
            Err(crate::Error::Timeout(_)) => Err(MachineError::Timeout),
            Err(_) => Err(MachineError::Provider),
        }
    }
}

/// `instance` as every cloud reports one; `None` once it is deleted.
fn seen(instance: Instance) -> Option<Seen> {
    let state = match instance.status {
        Status::Running => MachineState::Running,
        Status::Stopping => MachineState::Stopping,
        Status::Stopped | Status::Sleeping => MachineState::Stopped,
        Status::Failed => MachineState::Failed,
        Status::Deleting => MachineState::Removing,
        Status::Deleted => return None,
        Status::Provisioning
        | Status::Starting
        | Status::Restarting
        | Status::Updating
        | Status::Waking
        | Status::Unknown => MachineState::Starting,
    };
    Some(Seen {
        key: instance
            .tag(KEY_LABEL)
            .and_then(|key| MachineKey::new(key).ok()),
        labels: Labels::reported(instance.labels()),
        state,
        hold: None,
        id: instance.id,
    })
}

/// A creation's answer.
///
/// # Errors
/// [`MachineError::Provider`] when what the instance says it runs makes no
/// sense: that says nothing about the instance, unless it failed.
fn made(
    created: &Created,
    request: &MachineRequest,
    key: &MachineKey,
) -> Result<Made, MachineError> {
    let observed = created.observed();
    let reported = proof(
        &observed.template,
        observed.revision,
        observed.digest.clone(),
    );
    let proven = match (reported, created.refusal()) {
        (Ok(proven), _) if sensible(&observed.template) => proven,
        (_, Some(AdmissionRefusal::Failed)) => proof(request.template(), None, None)?,
        _ => return Err(MachineError::Provider),
    };
    Ok(Made::new(
        key.clone(),
        created.instance(),
        proven,
        created.refusal().map(refused),
    ))
}

fn proof(
    template: &str,
    revision: Option<u64>,
    digest: Option<String>,
) -> Result<Proven, MachineError> {
    let identity = match revision {
        Some(revision) => format!("{PROVEN_PREFIX}{template}#{revision}"),
        None => format!("{PROVEN_PREFIX}{template}"),
    };
    Proven::new(identity, digest)
}

/// The admission an Agent37 proof names.
///
/// # Errors
/// [`MachineError::InvalidInput`] for a proof that is not Agent37's or
/// names no digest.
fn admission(proven: &Proven) -> Result<Admission, MachineError> {
    let named = proven
        .identity()
        .strip_prefix(PROVEN_PREFIX)
        .ok_or(MachineError::InvalidInput)?;
    let (template, revision) = match named.rsplit_once('#') {
        Some((template, revision)) => (
            template,
            Some(revision.parse().map_err(|_| MachineError::InvalidInput)?),
        ),
        None => (named, None),
    };
    let digest = proven.digest().ok_or(MachineError::InvalidInput)?;
    Admission::restore(template.into(), revision, digest.into()).map_err(error)
}

fn refused(cause: AdmissionRefusal) -> Refused {
    let (cause, detail) = match cause {
        AdmissionRefusal::WrongTemplate => (RefusalCause::WrongImage, "wrong_template"),
        AdmissionRefusal::MissingDigest => (RefusalCause::Unproven, "missing_digest"),
        AdmissionRefusal::ImageChanged => (RefusalCause::Changed, "image_changed"),
        AdmissionRefusal::WrongOwner => (RefusalCause::WrongOwner, "wrong_owner"),
        AdmissionRefusal::Failed => (RefusalCause::Failed, "failed"),
    };
    Refused { cause, detail }
}

/// A failure of an operation on an instance Agent37 named. Agent37 refusing a
/// request as malformed says nothing about the requests before it, so it is
/// not the caller's invalid input.
fn asked(failure: Agent37Failure) -> MachineError {
    match failure {
        Agent37Failure::InvalidInput => MachineError::Provider,
        failure => error(failure),
    }
}

fn error(failure: Agent37Failure) -> MachineError {
    match failure {
        Agent37Failure::InvalidInput => MachineError::InvalidInput,
        Agent37Failure::Unauthorized => MachineError::Unauthorized,
        Agent37Failure::Missing => MachineError::Missing,
        Agent37Failure::Funds => MachineError::Funds,
        Agent37Failure::AdmissionRejected(cause) => MachineError::AdmissionRejected(refused(cause)),
        Agent37Failure::ProvisioningUncertain => MachineError::ProvisioningUncertain,
        Agent37Failure::Ambiguous => MachineError::Ambiguous,
        Agent37Failure::Timeout => MachineError::Timeout,
        Agent37Failure::Provider => MachineError::Provider,
    }
}

#[cfg(test)]
#[path = "cloud_tests.rs"]
mod tests;
