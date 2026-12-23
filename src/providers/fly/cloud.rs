//! Fly as one of a caller's clouds, behind the provider-neutral
//! [`IMachineCloud`] port.
//!
//! ```text
//! submit ─► POST machines {name from the key, metadata: key + labels} ─► named, or unknown
//! judge  ─► the image Fly was asked for, compared with the proof's; the state
//! ready  ─► waking::ready, with the same judge at every read
//! find   ─► the app's machines whose metadata, or else name, is the key's
//! ```
//!
//! Fly has no idempotency key, but a machine's name is its app's only one of
//! it: a second creation under a key is refused while the first machine
//! exists. A machine is found by its metadata, and by its name only when Fly
//! does not show the metadata.
//!
//! Fly does not stop a machine by itself, so only
//! [`crate::domain::machines::Lifetime::Unlimited`] is offered. It shows a
//! machine's variables to whoever may read the app.
use super::{
    api::{Api, Machine, NewMachine, Refusal},
    config::{offers, plain, FlyConfig},
};
use crate::{
    domain::machines::{
        Backstop, Idempotency, Limits, MachineError, MachineKey, MachineRequest, MachineState,
        Made, NetworkControl, Proven, RefusalCause, Refused, StopReason, KEY_LABEL,
    },
    ports::{IMachineCloud, Seen, Submitted},
    providers::waking::{self, IWakes, Standing},
};
use async_trait::async_trait;
use sha2::{Digest, Sha256};

const PROVEN_PREFIX: &str = "fly:";

/// The machines of one Fly app, for [`crate::providers::CloudMachines`].
///
/// A request's template is an image with its digest,
/// `<registry>/<name>@sha256:<64 hex digits>`, that Fly can pull. Whether it
/// exists is only known once a machine is made from it.
#[derive(Clone)]
pub struct FlyCloud(Api);
impl FlyCloud {
    /// The machines of `config`'s app.
    ///
    /// # Errors
    /// [`MachineError::Provider`] when no HTTP client could be made.
    pub fn new(config: FlyConfig) -> Result<Self, MachineError> {
        Api::new(config).map(Self)
    }
}

#[async_trait]
impl IMachineCloud for FlyCloud {
    fn limits(&self) -> Limits {
        let mut limits = Limits::new(Backstop::None, Idempotency::Tagged);
        limits.sizes = offers();
        limits.network = NetworkControl::InsideOnly;
        limits
    }
    /// Fly is not asked about the template: it has no answer to that.
    async fn prepare(&self, request: &MachineRequest) -> Result<(), MachineError> {
        proven(request.template())?;
        match self.0.app().await? {
            true => Ok(()),
            false => Err(MachineError::EnvironmentUnavailable),
        }
    }
    async fn find(&self, key: &MachineKey) -> Result<Vec<Seen>, MachineError> {
        let own = name(key);
        let mut found = Vec::new();
        for machine in self.0.list().await? {
            match machine.metadata() {
                Some(labels) if labels.get(KEY_LABEL).map(String::as_str) != Some(key.as_str()) => {
                }
                Some(_) => found.extend(seen(machine).transpose()?),
                // Its name is the key's, which Fly always knows.
                None if machine.name == own => {
                    let labels = [(KEY_LABEL, key.as_str())];
                    let state = state(&machine.state);
                    found.extend(state.map(|state| Seen::labelled(machine.id, state, labels)));
                }
                None => {}
            }
        }
        Ok(found)
    }
    async fn read(&self, id: &str) -> Result<Option<Seen>, MachineError> {
        self.0.read(id).await?.and_then(seen).transpose()
    }
    async fn list(&self) -> Result<Vec<Seen>, MachineError> {
        let all = self.0.list().await?;
        all.into_iter().filter_map(seen).collect()
    }
    async fn submit(
        &self,
        request: &MachineRequest,
        key: &MachineKey,
    ) -> Result<Submitted<Made>, MachineError> {
        let proven = proven(request.template())?;
        let labels = request.labels().iter();
        let created = self
            .0
            .create(NewMachine {
                name: &name(key),
                image: request.template(),
                size: request.size().unwrap_or(self.0.config().size),
                env: request.variables(),
                metadata: labels.chain([(KEY_LABEL, key.as_str())]).collect(),
            })
            .await;
        match created {
            // One that makes no sense is found by its key and read again.
            Ok(machine) if plain(&machine.id) => Ok(judged(&machine, request.template())
                .map_or(Submitted::Unknown, |refused| {
                    Submitted::Named(Made::new(key.clone(), machine.id, proven, refused))
                })),
            Ok(_) => Ok(Submitted::Unknown),
            Err(refusal) => ruled_out(refusal).map_or(Ok(Submitted::Unknown), Err),
        }
    }
    async fn adopt(
        &self,
        request: &MachineRequest,
        key: &MachineKey,
        id: &str,
    ) -> Result<Made, MachineError> {
        let machine = self.0.read(id).await?.ok_or(MachineError::Missing)?;
        let refused = judged(&machine, request.template())?;
        let proven = proven(request.template())?;
        Ok(Made::new(key.clone(), id, proven, refused))
    }
    async fn ready(
        &self,
        _request: &MachineRequest,
        id: &str,
        proven: &Proven,
    ) -> Result<(), MachineError> {
        let machine = Proved {
            cloud: self,
            id,
            image: image(proven)?,
        };
        waking::ready(&machine, self.0.config().patience).await
    }
    async fn stop(&self, id: &str, _reason: StopReason) -> Result<(), MachineError> {
        match self.read(id).await? {
            Some(seen) if seen.rests() => Ok(()),
            _ => Ok(self.0.stop(id).await?),
        }
    }
    async fn delete(&self, id: &str) -> Result<(), MachineError> {
        Ok(self.0.delete(id).await?)
    }
}

/// One machine and the image it has to run.
struct Proved<'a> {
    cloud: &'a FlyCloud,
    id: &'a str,
    image: &'a str,
}
#[async_trait]
impl IWakes for Proved<'_> {
    async fn standing(&self) -> Result<Standing, MachineError> {
        let machine = self.cloud.0.read(self.id).await?;
        let machine = machine.ok_or(MachineError::Missing)?;
        Ok(Standing {
            state: state(&machine.state).ok_or(MachineError::Missing)?,
            refused: judged(&machine, self.image)?,
        })
    }
    async fn wake(&self) -> Result<(), MachineError> {
        Ok(self.cloud.0.start(self.id).await?)
    }
    async fn put_back(&self) {
        // The failure told is the one before it.
        let _ = self.cloud.0.stop(self.id).await;
    }
}

/// Why `machine` is refused as one that runs `image`, if it is.
///
/// # Errors
/// [`MachineError::Provider`] when Fly did not say what it runs, which is no
/// verdict.
fn judged(machine: &Machine, image: &str) -> Result<Option<Refused>, MachineError> {
    let runs = machine.image().ok_or(MachineError::Provider)?;
    let refused = |cause, detail| Some(Refused { cause, detail });
    Ok(if runs != image {
        refused(RefusalCause::WrongImage, "wrong_image")
    } else if state(&machine.state) == Some(MachineState::Failed) {
        refused(RefusalCause::Failed, "failed")
    } else {
        None
    })
}

/// `machine` as every cloud reports one, or `None` once it is deleted: Fly
/// still answers for a while after that.
///
/// # Errors
/// [`MachineError::Provider`] when Fly does not know its labels: it may be any
/// key's machine.
fn seen(machine: Machine) -> Option<Result<Seen, MachineError>> {
    let state = state(&machine.state)?;
    let Some(labels) = machine.metadata() else {
        return Some(Err(MachineError::Provider));
    };
    let labels = labels.iter();
    let labels = labels.map(|(name, value)| (name.as_str(), value.as_str()));
    Some(Ok(Seen::labelled(machine.id, state, labels)))
}
fn state(state: &str) -> Option<MachineState> {
    Some(match state {
        "started" => MachineState::Running,
        "stopping" | "suspending" => MachineState::Stopping,
        // An archived one can be started too.
        "stopped" | "suspended" | "archived" => MachineState::Stopped,
        "failed" => MachineState::Failed,
        "destroying" => MachineState::Removing,
        "destroyed" => return None,
        // `created`, `starting`, `replacing`, and any this SDK does not know.
        _ => MachineState::Starting,
    })
}

/// The refusal of a creation, or `None` when a machine may have been made: a
/// name that is taken is the key's own machine.
fn ruled_out(refusal: Refusal) -> Option<MachineError> {
    match refusal {
        Refusal::NotSent(error) => Some(error),
        Refusal::Unknown | Refusal::Status(408 | 409 | 422 | 500..) => None,
        Refusal::Status(400) => Some(MachineError::InvalidInput),
        Refusal::Status(401 | 403) => Some(MachineError::Unauthorized),
        Refusal::Status(402) => Some(MachineError::Funds),
        Refusal::Status(_) => Some(MachineError::Provider),
    }
}

/// The name of `key`'s machine. Fly's names are shorter than a key may be.
fn name(key: &MachineKey) -> String {
    let digest = Sha256::digest(key.as_str());
    let hex: String = digest[..20].iter().map(|b| format!("{b:02x}")).collect();
    format!("m-{hex}")
}

/// The proof of a machine that runs `image`.
///
/// # Errors
/// [`MachineError::InvalidInput`] unless it is named by its digest.
fn proven(image: &str) -> Result<Proven, MachineError> {
    let (name, digest) = image.split_once('@').ok_or(MachineError::InvalidInput)?;
    let hex = digest.strip_prefix("sha256:").unwrap_or_default();
    let exact = hex.len() == 64
        && hex
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    if name.is_empty() || !exact {
        return Err(MachineError::InvalidInput);
    }
    Proven::new(format!("{PROVEN_PREFIX}{image}"), Some(digest.into()))
}
/// The image a Fly proof names.
///
/// # Errors
/// [`MachineError::InvalidInput`] for a proof that is not Fly's.
fn image(proof: &Proven) -> Result<&str, MachineError> {
    proof
        .identity()
        .strip_prefix(PROVEN_PREFIX)
        .filter(|image| proven(image).as_ref() == Ok(proof))
        .ok_or(MachineError::InvalidInput)
}

#[cfg(test)]
#[path = "cloud_tests.rs"]
mod tests;
