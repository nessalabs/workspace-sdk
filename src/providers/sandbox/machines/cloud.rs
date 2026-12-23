//! Boat as one of a caller's clouds: [`BoatMachines`] behind the
//! provider-neutral [`IMachineCloud`] port.
//!
//! ```text
//! MachineRequest + (environment, machine type) ─► MachineSpec + the key as a label
//! submit, adopt ─► Created ─► Made { proven: "boat:<env id>:<version id>:<version>:<env name>" }
//! ready(proven) ─► EnvironmentIdentity ─► BoatMachines::ready
//! find ─► the account's list, filtered by the key's label
//! ```
//!
//! The key is Boat's own idempotency key too, so two attempts at one moment
//! make one VM. Boat forgets it after a day; the label stays with the VM.
//!
//! Boat's backstop is a hard lifetime: a [`Lifetime::Idle`] is refused. A
//! credential Boat refuses is [`MachineError::Provider`], not
//! [`MachineError::Unauthorized`]: [`BoatMachines`] does not tell them apart.
use super::{
    account::{BoatMachines, Created},
    environment::{AdmissionRefusal, AdmissionRejection, EnvironmentIdentity},
    events::StopCause,
    spec::{MachineFailure, MachineSpec},
};
use crate::{
    domain::machines::{
        Backstop, Idempotency, Labels, Lifetime, Limits, MachineError, MachineKey, MachineRequest,
        MachineState, Made, Proven, RefusalCause, Refused, StopReason, KEY_LABEL,
    },
    ports::{IConnection, IMachineCloud, Seen, SocketForward, Submitted},
    providers::{openssh::SshConnection, sandbox::ssh_route},
};
use async_trait::async_trait;
use sandbox_client::{Sandbox, SandboxState};
use std::sync::Arc;

const PROVEN_PREFIX: &str = "boat";

/// One Boat account's VMs, made in one environment at one size, for
/// [`crate::providers::CloudMachines`].
#[derive(Clone)]
pub struct BoatCloud {
    machines: BoatMachines,
    environment: String,
    machine_type: String,
}
impl BoatCloud {
    /// `machines`' VMs, each made in the account environment
    /// `environment`, of Boat's size `machine_type` (such as `small`).
    ///
    /// # Errors
    /// [`MachineError::InvalidInput`] unless both are one plain segment, as
    /// [`MachineSpec::new`] takes them.
    pub fn new(
        machines: BoatMachines,
        environment: impl Into<String>,
        machine_type: impl Into<String>,
    ) -> Result<Self, MachineError> {
        let cloud = Self {
            machines,
            environment: environment.into(),
            machine_type: machine_type.into(),
        };
        MachineSpec::new(
            "image",
            &*cloud.environment,
            &*cloud.machine_type,
            None,
            Default::default(),
        )
        .map_err(error)?;
        Ok(cloud)
    }

    /// Boat's spec for `request`.
    fn spec(&self, request: &MachineRequest) -> Result<MachineSpec, MachineError> {
        let lifetime = match request.lifetime() {
            Lifetime::Unlimited => None,
            // Rounded up, so Boat never stops one sooner than asked.
            Lifetime::Hard(duration) => Some(
                duration
                    .as_secs()
                    .checked_add(u64::from(duration.subsec_nanos() > 0))
                    .and_then(|seconds| u32::try_from(seconds).ok())
                    .ok_or(MachineError::InvalidInput)?,
            ),
            Lifetime::Idle(_) => return Err(MachineError::InvalidInput),
        };
        MachineSpec::new(
            request.template(),
            &*self.environment,
            &*self.machine_type,
            lifetime,
            request.variables().clone(),
        )
        .map_err(error)
    }
}

#[async_trait]
impl IMachineCloud for BoatCloud {
    fn limits(&self) -> Limits {
        let mut limits = Limits::new(Backstop::HardLifetime, Idempotency::Native);
        limits.connections = true;
        limits
    }
    async fn prepare(&self, request: &MachineRequest) -> Result<(), MachineError> {
        self.machines
            .prepare(&self.spec(request)?)
            .await
            .map_err(error)
    }
    async fn find(&self, key: &MachineKey) -> Result<Vec<Seen>, MachineError> {
        let found = self
            .machines
            .vms(Some(format!("{KEY_LABEL}={key}")))
            .await
            .map_err(error)?;
        Ok(found.into_iter().map(seen).collect())
    }
    async fn read(&self, id: &str) -> Result<Option<Seen>, MachineError> {
        Ok(self.machines.vm(id).await.map_err(error)?.map(seen))
    }
    async fn list(&self) -> Result<Vec<Seen>, MachineError> {
        let all = self.machines.vms(None).await.map_err(error)?;
        Ok(all.into_iter().map(seen).collect())
    }
    async fn submit(
        &self,
        request: &MachineRequest,
        key: &MachineKey,
    ) -> Result<Submitted<Made>, MachineError> {
        let labels = request
            .labels()
            .iter()
            .chain([(KEY_LABEL, key.as_str())])
            .map(|(name, value)| (name.to_owned(), value.to_owned()))
            .collect();
        let spec = self.spec(request)?.with_labels(labels);
        match self.machines.create(&spec, key.as_str()).await {
            // `adopt` is the one judge of a machine: it is found by its key.
            Ok(created) if created.refusal().is_some() => Ok(Submitted::Unknown),
            Ok(created) => Ok(Submitted::Named(made(&created, key)?)),
            Err(MachineFailure::ProvisioningUncertain) => Ok(Submitted::Unknown),
            Err(failure) => Err(error(failure)),
        }
    }
    async fn adopt(
        &self,
        request: &MachineRequest,
        key: &MachineKey,
        id: &str,
    ) -> Result<Made, MachineError> {
        let state = match self.read(id).await? {
            Some(seen) => seen.state,
            None => return Err(MachineError::Missing),
        };
        // Boat wipes a new VM's inherited credentials while it starts, so it
        // cannot pass its checks before it has started.
        if state == MachineState::Starting {
            return Err(MachineError::ProvisioningUncertain);
        }
        let spec = self.spec(request)?;
        let mut created = self.machines.adopt(&spec, id).await.map_err(error)?;
        // A receipt that makes no sense says nothing about the machine, which
        // someone may be working on: that is a failure, never a refusal.
        if created.refusal().is_some_and(unread) {
            created = self.machines.adopt(&spec, id).await.map_err(error)?;
        }
        if created.refusal().is_some_and(unread) {
            return Err(MachineError::Provider);
        }
        let made = made(&created, key)?;
        let refusal = match (state, made.refusal()) {
            // Its wipe never ends either.
            (MachineState::Failed, refusal)
                if refusal.is_none_or(|refused| refused.cause == RefusalCause::Pending) =>
            {
                Some(Refused {
                    cause: RefusalCause::Failed,
                    detail: "failed",
                })
            }
            // Only a restart ends the wipe, and `ready` restarts it and then
            // makes every check.
            (MachineState::Stopping | MachineState::Stopped, Some(refused))
                if refused.cause == RefusalCause::Pending =>
            {
                None
            }
            (_, refusal) => refusal.cloned(),
        };
        Ok(Made::new(key.clone(), id, made.proven().clone(), refusal))
    }
    async fn ready(
        &self,
        request: &MachineRequest,
        id: &str,
        proven: &Proven,
    ) -> Result<(), MachineError> {
        let identity = identity(proven)?;
        self.machines
            .ready(&self.spec(request)?, id, &identity)
            .await
            .map(drop)
            .map_err(error)
    }
    async fn stop(&self, id: &str, reason: StopReason) -> Result<(), MachineError> {
        // Boat does not say how it answers a second stop.
        if let Some(seen) = self.read(id).await? {
            if matches!(seen.state, MachineState::Stopping | MachineState::Stopped) {
                return Ok(());
            }
        }
        let cause = match reason {
            StopReason::Idle => StopCause::Idle,
            StopReason::Closed => StopCause::Closed,
            StopReason::NotReady => StopCause::NotReady,
            StopReason::NotAdmitted => StopCause::NotAdmitted,
        };
        self.machines.stop(id, cause).await.map_err(error)
    }
    async fn delete(&self, id: &str) -> Result<(), MachineError> {
        self.machines.delete(id).await.map_err(error)
    }
    async fn connect(
        &self,
        id: &str,
        forward: Option<SocketForward>,
    ) -> Result<Arc<dyn IConnection>, MachineError> {
        let api = self.machines.api();
        match SshConnection::connect(|_directory| ssh_route::route(api, id), forward).await {
            Ok(connection) => Ok(connection),
            Err(crate::Error::Timeout(_)) => Err(MachineError::Timeout),
            Err(_) => Err(MachineError::Provider),
        }
    }
}

/// Whether a VM was refused only because its receipt could not be read, which
/// one bad answer is enough for.
fn unread(rejection: &AdmissionRejection) -> bool {
    matches!(
        rejection.cause(),
        AdmissionRefusal::ReceiptUnavailable | AdmissionRefusal::InvalidReceipt
    )
}

/// `vm` as every cloud reports one.
fn seen(vm: Sandbox) -> Seen {
    let labels = || {
        vm.labels
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
    };
    Seen {
        key: vm
            .labels
            .get(KEY_LABEL)
            .and_then(|key| MachineKey::new(key).ok()),
        labels: Labels::reported(labels()),
        state: match vm.state {
            SandboxState::Ready | SandboxState::Idle | SandboxState::Running => {
                MachineState::Running
            }
            SandboxState::Archiving => MachineState::Stopping,
            SandboxState::Archived => MachineState::Stopped,
            SandboxState::Error | SandboxState::Cancelled => MachineState::Failed,
            SandboxState::Init
            | SandboxState::Provisioning
            | SandboxState::Provisioned
            | SandboxState::Cloning
            | SandboxState::Unknown => MachineState::Starting,
        },
        hold: None,
        id: vm.id,
    }
}

/// A creation's answer.
fn made(created: &Created, key: &MachineKey) -> Result<Made, MachineError> {
    Ok(Made::new(
        key.clone(),
        created.vm(),
        proven(created.admission())?,
        created.refusal().map(refused),
    ))
}

/// What a VM was admitted under, as a proof: Boat reports no digest.
fn proven(identity: &EnvironmentIdentity) -> Result<Proven, MachineError> {
    Proven::new(
        format!(
            "{PROVEN_PREFIX}:{}:{}:{}:{}",
            identity.id(),
            identity.version_id(),
            identity.version(),
            identity.name()
        ),
        None,
    )
}

/// The environment identity a Boat proof names.
///
/// # Errors
/// [`MachineError::InvalidInput`] for a proof that is not Boat's.
fn identity(proven: &Proven) -> Result<EnvironmentIdentity, MachineError> {
    let mut parts = proven.identity().splitn(5, ':');
    let (Some(PROVEN_PREFIX), Some(id), Some(version_id), Some(version), Some(name), None) = (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        proven.digest(),
    ) else {
        return Err(MachineError::InvalidInput);
    };
    let version = version.parse().map_err(|_| MachineError::InvalidInput)?;
    EnvironmentIdentity::new(id.into(), name.into(), version_id.into(), version)
        .map_err(|_| MachineError::InvalidInput)
}

fn refused(rejection: &AdmissionRejection) -> Refused {
    let cause = rejection.cause();
    Refused {
        cause: match cause {
            AdmissionRefusal::MissingEnvironment
            | AdmissionRefusal::WrongEnvironment
            | AdmissionRefusal::MissingVersion
            | AdmissionRefusal::WrongVersion => RefusalCause::WrongImage,
            AdmissionRefusal::EnvironmentChanged => RefusalCause::Changed,
            AdmissionRefusal::EnvironmentUnavailable
            | AdmissionRefusal::InvalidReceipt
            | AdmissionRefusal::ReceiptUnavailable => RefusalCause::Unproven,
            AdmissionRefusal::LifetimeNotEnforced => RefusalCause::LifetimeNotEnforced,
            AdmissionRefusal::WipePending => RefusalCause::Pending,
        },
        detail: cause.as_str(),
    }
}

fn error(failure: MachineFailure) -> MachineError {
    match failure {
        MachineFailure::InvalidInput => MachineError::InvalidInput,
        // Only a roll back ends uncertain, and this adapter asks for none.
        MachineFailure::Provider | MachineFailure::CleanupUncertain => MachineError::Provider,
        MachineFailure::Missing => MachineError::Missing,
        MachineFailure::EnvironmentUnavailable => MachineError::EnvironmentUnavailable,
        MachineFailure::AdmissionRejected(rejection) if unread(&rejection) => {
            MachineError::Provider
        }
        MachineFailure::AdmissionRejected(rejection) => {
            MachineError::AdmissionRejected(refused(&rejection))
        }
        MachineFailure::ProvisioningUncertain => MachineError::ProvisioningUncertain,
    }
}

#[cfg(test)]
#[path = "cloud_tests.rs"]
mod tests;
