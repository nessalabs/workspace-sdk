//! A person's own VMs, for [`super::BoatCloud`]: [`BoatMachines`] and its
//! checks behind the provider-neutral values.
//!
//! ```text
//! MachineRequest + (environment, machine type) ─► MachineSpec + the key as a label
//! submit, adopt ─► Created ─► Made { proven: "boat:<env id>:<version id>:<version>:<env name>" }
//! ready(proven) ─► EnvironmentIdentity ─► BoatMachines::ready
//! ```
use super::{
    account::{BoatMachines, Created},
    cloud::{error, refused, seconds, seen},
    environment::EnvironmentIdentity,
    spec::{MachineFailure, MachineSpec},
};
use crate::{
    domain::machines::{
        MachineError, MachineKey, MachineRequest, MachineState, Made, Proven, RefusalCause,
        Refused, KEY_LABEL,
    },
    ports::Submitted,
};

const PROVEN_PREFIX: &str = "boat";
/// The refusal of a VM that Boat calls failed.
pub(super) const FAILED: Refused = Refused {
    cause: RefusalCause::Failed,
    detail: "failed",
};

/// One person's VMs, made in one environment at one size.
#[derive(Clone)]
pub(super) struct Person {
    machines: BoatMachines,
    environment: String,
    machine_type: String,
}
impl Person {
    /// # Errors
    /// See [`super::BoatCloud::new`].
    pub(super) fn new(
        machines: BoatMachines,
        environment: String,
        machine_type: String,
    ) -> Result<Self, MachineError> {
        MachineSpec::new(
            "image",
            &*environment,
            &*machine_type,
            None,
            Default::default(),
        )
        .map_err(error)?;
        Ok(Self {
            machines,
            environment,
            machine_type,
        })
    }
    pub(super) fn machines(&self) -> &BoatMachines {
        &self.machines
    }

    /// Boat's spec for `request`.
    pub(super) fn spec(&self, request: &MachineRequest) -> Result<MachineSpec, MachineError> {
        MachineSpec::new(
            request.template(),
            &*self.environment,
            &*self.machine_type,
            seconds(request.lifetime())?,
            request.variables().clone(),
        )
        .map_err(error)
    }
    pub(super) async fn submit(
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
    pub(super) async fn adopt(
        &self,
        request: &MachineRequest,
        key: &MachineKey,
        id: &str,
    ) -> Result<Made, MachineError> {
        let vm = self.machines.vm(id).await.map_err(error)?;
        let state = seen(vm.ok_or(MachineError::Missing)?).state;
        // Boat wipes a new VM's inherited credentials while it starts, so it
        // cannot pass its checks before it has started.
        if state == MachineState::Starting {
            return Err(MachineError::ProvisioningUncertain);
        }
        let created = self
            .machines
            .adopt(&self.spec(request)?, id)
            .await
            .map_err(error)?;
        let refusal = match (state, created.refusal().map(refused).transpose()) {
            // Whatever its receipt says beside that: a failed VM never
            // finishes its wipe, and may have no receipt that makes sense.
            (MachineState::Failed, Ok(None) | Err(_)) => Some(FAILED),
            (MachineState::Failed, Ok(Some(refused))) if refused.cause == RefusalCause::Pending => {
                Some(FAILED)
            }
            // Only a restart ends the wipe, and `ready` restarts it and then
            // makes every check.
            (MachineState::Stopping | MachineState::Stopped, Ok(Some(refused)))
                if refused.cause == RefusalCause::Pending =>
            {
                None
            }
            (_, refusal) => refusal?,
        };
        let proven = proven(created.admission())?;
        Ok(Made::new(key.clone(), id, proven, refusal))
    }
    pub(super) async fn ready(
        &self,
        request: &MachineRequest,
        id: &str,
        proven: &Proven,
    ) -> Result<(), MachineError> {
        let identity = identity(proven)?;
        let ready = self
            .machines
            .ready(&self.spec(request)?, id, &identity)
            .await;
        let failure = match ready {
            Ok(_) => return Ok(()),
            Err(failure) => error(failure),
        };
        // Neither passes for a VM that failed.
        let may_pass = match &failure {
            MachineError::Provider => true,
            MachineError::AdmissionRejected(refused) => refused.cause == RefusalCause::Pending,
            _ => false,
        };
        if may_pass {
            if let Ok(Some(vm)) = self.machines.vm(id).await {
                if seen(vm).state == MachineState::Failed {
                    return Err(MachineError::AdmissionRejected(FAILED));
                }
            }
        }
        Err(failure)
    }
    pub(super) async fn prepare(&self, request: &MachineRequest) -> Result<(), MachineError> {
        self.machines
            .prepare(&self.spec(request)?)
            .await
            .map_err(error)
    }
}

/// A creation's answer.
fn made(created: &Created, key: &MachineKey) -> Result<Made, MachineError> {
    Ok(Made::new(
        key.clone(),
        created.vm(),
        proven(created.admission())?,
        created.refusal().map(refused).transpose()?,
    ))
}

/// What a VM was admitted under, as a proof: Boat reports no digest.
pub(super) fn proven(identity: &EnvironmentIdentity) -> Result<Proven, MachineError> {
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
pub(super) fn identity(proven: &Proven) -> Result<EnvironmentIdentity, MachineError> {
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
