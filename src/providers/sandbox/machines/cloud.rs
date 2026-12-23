//! Boat as one of a caller's clouds, behind the provider-neutral
//! [`IMachineCloud`] port.
//!
//! ```text
//! BoatCloud ─► a person's VMs   ─► person.rs: admitted by their environment
//!          └► an organization's ─► team.rs: made from a named snapshot
//! find, read, list, stop, delete, connect: the same for both
//! ```
//!
//! The key is Boat's own idempotency key too, so two attempts at one moment
//! make one VM. Boat forgets it after a day; the label stays with the VM.
//!
//! Boat's backstop is a hard lifetime: a [`Lifetime::Idle`] is refused. A
//! credential Boat refuses is mostly [`MachineError::Provider`], not
//! [`MachineError::Unauthorized`]: [`BoatMachines`] does not tell them apart.
use super::{
    account::BoatMachines,
    environment::{AdmissionRefusal, AdmissionRejection},
    events::StopCause,
    person::Person,
    spec::MachineFailure,
    team::BoatTeam,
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

/// One Boat account's VMs for [`crate::providers::CloudMachines`]: a
/// person's, made in one of their environments, or an organization's.
#[derive(Clone)]
pub struct BoatCloud(Owner);
#[derive(Clone)]
enum Owner {
    Person(Person),
    Team(Box<BoatTeam>),
}
impl BoatCloud {
    /// `machines`' VMs, each made in the account environment
    /// `environment`, of Boat's size `machine_type` (such as `small`).
    ///
    /// # Errors
    /// [`MachineError::InvalidInput`] unless both are one plain segment, as
    /// [`super::MachineSpec::new`] takes them.
    pub fn new(
        machines: BoatMachines,
        environment: impl Into<String>,
        machine_type: impl Into<String>,
    ) -> Result<Self, MachineError> {
        let person = Person::new(machines, environment.into(), machine_type.into())?;
        Ok(Self(Owner::Person(person)))
    }
    /// The VMs of an organization.
    ///
    /// # Errors
    /// [`MachineError::InvalidInput`] for an address Boat's API cannot have, an
    /// empty machine type, or a secret file that is no absolute path.
    pub fn for_team(team: BoatTeam) -> Result<Self, MachineError> {
        team.check()?;
        Ok(Self(Owner::Team(Box::new(team))))
    }
    async fn machines(&self) -> Result<BoatMachines, MachineError> {
        match &self.0 {
            Owner::Person(person) => Ok(person.machines().clone()),
            Owner::Team(team) => team.machines().await,
        }
    }
}

#[async_trait]
impl IMachineCloud for BoatCloud {
    fn limits(&self) -> Limits {
        let mut limits = Limits::new(Backstop::HardLifetime, Idempotency::Native);
        limits.connections = true;
        if let Owner::Team(team) = &self.0 {
            limits.sizes = team.sizes().iter().map(|size| size.offer).collect();
            limits.secrets = team.keeps_secrets();
        }
        limits
    }
    async fn prepare(&self, request: &MachineRequest) -> Result<(), MachineError> {
        match &self.0 {
            Owner::Person(person) => person.prepare(request).await,
            Owner::Team(team) => team.prepare(request).await,
        }
    }
    async fn find(&self, key: &MachineKey) -> Result<Vec<Seen>, MachineError> {
        let label = Some(format!("{KEY_LABEL}={key}"));
        let found = self.machines().await?.vms(label).await.map_err(error)?;
        Ok(found.into_iter().map(seen).collect())
    }
    async fn read(&self, id: &str) -> Result<Option<Seen>, MachineError> {
        let vm = self.machines().await?.vm(id).await;
        Ok(vm.map_err(error)?.map(seen))
    }
    async fn list(&self) -> Result<Vec<Seen>, MachineError> {
        let all = self.machines().await?.vms(None).await.map_err(error)?;
        Ok(all.into_iter().map(seen).collect())
    }
    async fn submit(
        &self,
        request: &MachineRequest,
        key: &MachineKey,
    ) -> Result<Submitted<Made>, MachineError> {
        match &self.0 {
            Owner::Person(person) => person.submit(request, key).await,
            Owner::Team(team) => team.submit(request, key).await,
        }
    }
    async fn adopt(
        &self,
        request: &MachineRequest,
        key: &MachineKey,
        id: &str,
    ) -> Result<Made, MachineError> {
        match &self.0 {
            Owner::Person(person) => person.adopt(request, key, id).await,
            Owner::Team(team) => team.adopt(request, key, id).await,
        }
    }
    async fn ready(
        &self,
        request: &MachineRequest,
        id: &str,
        proven: &Proven,
    ) -> Result<(), MachineError> {
        match &self.0 {
            Owner::Person(person) => person.ready(request, id, proven).await,
            Owner::Team(team) => team.ready(request, id, proven).await,
        }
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
        let machines = self.machines().await?;
        machines.stop(id, cause).await.map_err(error)
    }
    async fn delete(&self, id: &str) -> Result<(), MachineError> {
        self.machines().await?.delete(id).await.map_err(error)
    }
    async fn connect(
        &self,
        id: &str,
        forward: Option<SocketForward>,
    ) -> Result<Arc<dyn IConnection>, MachineError> {
        let machines = self.machines().await?;
        let api = machines.api();
        match SshConnection::connect(|_directory| ssh_route::route(api, id), forward).await {
            Ok(connection) => Ok(connection),
            Err(crate::Error::Timeout(_)) => Err(MachineError::Timeout),
            Err(_) => Err(MachineError::Provider),
        }
    }
}

/// `vm` as every cloud reports one.
pub(super) fn seen(vm: Sandbox) -> Seen {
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

/// The seconds Boat lets a VM run, rounded up, so that it never stops one
/// sooner than asked; `None` for no limit.
///
/// # Errors
/// [`MachineError::InvalidInput`] for a lifetime Boat does not enforce.
pub(super) fn seconds(lifetime: Lifetime) -> Result<Option<u32>, MachineError> {
    match lifetime {
        Lifetime::Unlimited => Ok(None),
        Lifetime::Hard(duration) => duration
            .as_secs()
            .checked_add(u64::from(duration.subsec_nanos() > 0))
            .and_then(|seconds| u32::try_from(seconds).ok())
            .map(Some)
            .ok_or(MachineError::InvalidInput),
        Lifetime::Idle(_) => Err(MachineError::InvalidInput),
    }
}

/// The verdict on a VM.
///
/// # Errors
/// [`MachineError::Provider`] for a receipt that makes no sense and
/// [`MachineError::EnvironmentUnavailable`] for an account whose environment
/// cannot be used: neither says anything about the VM.
pub(super) fn refused(rejection: &AdmissionRejection) -> Result<Refused, MachineError> {
    let cause = match rejection.cause() {
        AdmissionRefusal::InvalidReceipt | AdmissionRefusal::ReceiptUnavailable => {
            return Err(MachineError::Provider)
        }
        AdmissionRefusal::EnvironmentUnavailable => {
            return Err(MachineError::EnvironmentUnavailable)
        }
        AdmissionRefusal::MissingEnvironment
        | AdmissionRefusal::WrongEnvironment
        | AdmissionRefusal::MissingVersion
        | AdmissionRefusal::WrongVersion => RefusalCause::WrongImage,
        AdmissionRefusal::EnvironmentChanged => RefusalCause::Changed,
        AdmissionRefusal::LifetimeNotEnforced => RefusalCause::LifetimeNotEnforced,
        AdmissionRefusal::WipePending => RefusalCause::Pending,
    };
    Ok(Refused {
        cause,
        detail: rejection.cause().as_str(),
    })
}

/// `failure` as every cloud reports one.
pub(super) fn error(failure: MachineFailure) -> MachineError {
    match failure {
        MachineFailure::InvalidInput => MachineError::InvalidInput,
        // Only a roll back ends uncertain, and this adapter asks for none.
        MachineFailure::Provider | MachineFailure::CleanupUncertain => MachineError::Provider,
        MachineFailure::Missing => MachineError::Missing,
        MachineFailure::EnvironmentUnavailable => MachineError::EnvironmentUnavailable,
        MachineFailure::AdmissionRejected(rejection) => {
            refused(&rejection).map_or_else(|error| error, MachineError::AdmissionRejected)
        }
        MachineFailure::ProvisioningUncertain => MachineError::ProvisioningUncertain,
    }
}

#[cfg(test)]
#[path = "cloud_tests.rs"]
mod tests;
