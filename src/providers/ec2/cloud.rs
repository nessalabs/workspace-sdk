//! EC2 as one of a caller's clouds, behind the provider-neutral
//! [`IMachineCloud`] port.
//!
//! ```text
//! submit ─► the account's newest image tagged with the template
//!        ─► RunInstances {client token from the key, tags: key + template + labels}
//!        ─► wait until the instance can be found ─► named, or unknown
//! adopt  ─► judge the template tag; the proof is the image the instance says it runs
//! ready  ─► waking::ready, comparing the instance's image with the proof's at every read
//! find   ─► DescribeInstances, filtered by the key's tag
//! ```
//!
//! EC2 answers a repeated client token with the instance it made for it, so
//! two attempts at one moment make one, but only within one availability zone.
//! Which zone that is can change with the launch template and the subnets, so
//! this cloud promises no more than [`Idempotency::Tagged`]. A token whose
//! instance is deleted makes no other.
//! <https://docs.aws.amazon.com/ec2/latest/devguide/ec2-api-idempotency.html>
//!
//! For a while after it made an instance, EC2 may say that there is none. That
//! answer is therefore asked for several times before it is believed, and a
//! deletion is never taken to have happened because of it.
//!
//! EC2 does not stop an instance by itself, so only
//! [`crate::domain::machines::Lifetime::Unlimited`] is offered. The variables
//! are the instance's user data: `export NAME='value'` lines that a program in
//! the image reads at its first start. Whoever may describe the instance's
//! attributes can read them, and so can any program in it, if the launch
//! template lets it reach the metadata service.
use super::{
    api::{Api, Image, Instance, NewInstance, Refusal},
    config::Ec2Config,
    sign::hex,
};
use crate::{
    domain::machines::{
        Backstop, Idempotency, Limits, MachineError, MachineKey, MachineRequest, MachineSize,
        MachineState, Made, NetworkControl, Proven, RefusalCause, Refused, StopReason, KEY_LABEL,
        TEMPLATE_LABEL,
    },
    ports::{IMachineCloud, Seen, Submitted},
    providers::{
        exports::exports,
        named_size::name_of,
        waking::{self, IWakes, Standing},
    },
};
use async_trait::async_trait;
use sha2::{Digest, Sha256};

const PROVEN_PREFIX: &str = "ec2:";
/// The longest tag value.
const MAX_TAG: usize = 256;
/// The most user data an instance is given, before it is encoded.
const MAX_USER_DATA: usize = 16 * 1024;
/// The tag the AWS console shows an instance by. No label can have its name.
const NAME_TAG: &str = "Name";
/// How many times EC2 has to say that it does not know an instance.
const LOOKS: usize = 3;
/// What EC2 answers when the account's limits do not allow an instance.
const FUNDS: [&str; 5] = [
    "InstanceLimitExceeded",
    "MaxIOPSLimitExceeded",
    "MaxSpotInstanceCountExceeded",
    "VcpuLimitExceeded",
    "VolumeLimitExceeded",
];
/// What it answers when it made nothing and may do so shortly.
const NOT_NOW: [&str; 7] = [
    "InsufficientAddressCapacity",
    "InsufficientCapacity",
    "InsufficientHostCapacity",
    "InsufficientInstanceCapacity",
    "InsufficientReservedInstanceCapacity",
    "InsufficientVolumeCapacity",
    "RequestLimitExceeded",
];
/// What it answers when it knows the client token: from another request, or
/// from an instance that is deleted.
const TOKEN_KNOWN: [&str; 2] = [
    "IdempotentParameterMismatch",
    "IdempotentInstanceTerminated",
];

/// The instances of one region of an AWS account, for
/// [`crate::providers::CloudMachines`].
///
/// A request's template is what the account's own image is tagged with. Of
/// several with one name the newest is taken. The AWS console shows an
/// instance by its key.
#[derive(Clone)]
pub struct Ec2Cloud(Api);
impl Ec2Cloud {
    /// The instances of `config`'s region.
    ///
    /// # Errors
    /// [`MachineError::InvalidInput`] for an endpoint that is no address;
    /// [`MachineError::Provider`] when no HTTP client could be made.
    pub fn new(config: Ec2Config) -> Result<Self, MachineError> {
        Api::new(config).map(Self)
    }

    /// The parts of `request` that can be checked without asking EC2: its
    /// size, instance type and user data.
    fn checked(
        &self,
        request: &MachineRequest,
    ) -> Result<(MachineSize, &str, String), MachineError> {
        let size = request.size().unwrap_or(self.0.config().size);
        let instance_type = name_of(&self.0.config().sizes, size)?;
        let variables = request.variables().iter();
        let user_data = exports(variables.map(|(name, value)| (name.as_str(), value.as_str())));
        if request.template().len() > MAX_TAG || user_data.len() > MAX_USER_DATA {
            return Err(MachineError::InvalidInput);
        }
        Ok((size, instance_type, user_data))
    }
    async fn image(
        &self,
        request: &MachineRequest,
        size: MachineSize,
    ) -> Result<Image, MachineError> {
        let image = self.0.image(request.template()).await?;
        let image = image.ok_or(MachineError::Missing)?;
        // EC2 makes no volume smaller than the image's.
        match image.root_gib <= size.disk_gib {
            true => Ok(image),
            false => Err(MachineError::InvalidInput),
        }
    }
    /// The subnet of `key`'s instance. A repeated request has to name the
    /// same one, so another key's subnet coming or going changes nothing.
    fn subnet(&self, key: &MachineKey) -> Option<&str> {
        let weight = |subnet: &&String| Sha256::digest(format!("{key} {subnet}"));
        let subnets = self.0.config().subnets.iter();
        subnets.max_by_key(weight).map(String::as_str)
    }
    /// Instance `id`, or `None` when it is deleted, or EC2 went on saying that
    /// it does not know it.
    async fn instance(&self, id: &str) -> Result<Option<Instance>, MachineError> {
        for look in 0..LOOKS {
            if look > 0 {
                tokio::time::sleep(self.0.config().appears.pause).await;
            }
            if let Some(instance) = self.0.read(id).await? {
                return Ok(state(&instance.state).is_some().then_some(instance));
            }
        }
        Ok(None)
    }
    /// Wait until EC2 shows the new instance `id`, by its key and by its id.
    /// `false` when it did not in time.
    ///
    /// # Errors
    /// [`MachineError::Funds`] or [`MachineError::Provider`] when EC2 gave the
    /// launch up after it had accepted it.
    async fn appeared(&self, key: &MachineKey, id: &str) -> Result<bool, MachineError> {
        let appears = self.0.config().appears;
        let looked = tokio::time::timeout(appears.limit, async {
            loop {
                let found = self.0.list(Some(key.as_str())).await.unwrap_or_default();
                let named = found.iter().any(|instance| instance.id == id);
                match self.0.read(id).await {
                    Ok(Some(instance)) if ended(&instance) => {
                        return Err(given_up(instance.reason.as_deref()));
                    }
                    Ok(Some(_)) if named => return Ok(true),
                    _ => tokio::time::sleep(appears.pause).await,
                }
            }
        });
        looked.await.unwrap_or(Ok(false))
    }
}

#[async_trait]
impl IMachineCloud for Ec2Cloud {
    fn limits(&self) -> Limits {
        let mut limits = Limits::new(Backstop::None, Idempotency::Tagged);
        let sizes = self.0.config().sizes.iter();
        limits.sizes = sizes.map(|size| size.offer).collect();
        limits.network = NetworkControl::InsideOnly;
        limits
    }
    /// EC2 is not asked whether the launch template exists or may be used.
    async fn prepare(&self, request: &MachineRequest) -> Result<(), MachineError> {
        let (size, ..) = self.checked(request)?;
        self.image(request, size).await.map(drop)
    }
    async fn find(&self, key: &MachineKey) -> Result<Vec<Seen>, MachineError> {
        let found = self.0.list(Some(key.as_str())).await?;
        Ok(found.into_iter().filter_map(seen).collect())
    }
    async fn read(&self, id: &str) -> Result<Option<Seen>, MachineError> {
        if !instance_id(id) {
            return Err(MachineError::InvalidInput);
        }
        Ok(self.instance(id).await?.and_then(seen))
    }
    async fn list(&self) -> Result<Vec<Seen>, MachineError> {
        let all = self.0.list(None).await?;
        Ok(all.into_iter().filter_map(seen).collect())
    }
    async fn submit(
        &self,
        request: &MachineRequest,
        key: &MachineKey,
    ) -> Result<Submitted<Made>, MachineError> {
        let (size, instance_type, user_data) = self.checked(request)?;
        let image = self.image(request, size).await?;
        let proven = proven(&image.id)?;
        let own = [
            (KEY_LABEL, key.as_str()),
            (TEMPLATE_LABEL, request.template()),
            (NAME_TAG, key.as_str()),
        ];
        let created = self
            .0
            .create(NewInstance {
                // Shorter than a key may be.
                client_token: &hex(&Sha256::digest(key.as_str())),
                image,
                instance_type,
                subnet: self.subnet(key),
                disk_gib: size.disk_gib,
                user_data: &user_data,
                tags: request.labels().iter().chain(own).collect(),
            })
            .await;
        match created {
            Ok(made) => Ok(match self.appeared(key, &made.id).await? {
                true => Submitted::Named(Made::new(key.clone(), made.id, proven, None)),
                false => Submitted::Unknown,
            }),
            Err(refusal) => ruled_out(refusal).map_or(Ok(Submitted::Unknown), Err),
        }
    }
    async fn adopt(
        &self,
        request: &MachineRequest,
        key: &MachineKey,
        id: &str,
    ) -> Result<Made, MachineError> {
        let instance = self.instance(id).await?.ok_or(MachineError::Missing)?;
        let made_from = instance.tags.get(TEMPLATE_LABEL).map(String::as_str);
        let refused = (made_from != Some(request.template())).then_some(WRONG_IMAGE);
        let proven = proven(&instance.image).map_err(|_| MachineError::Provider)?;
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
        // EC2 accepts a second stop.
        Ok(self.0.stop(id).await?)
    }
    async fn delete(&self, id: &str) -> Result<(), MachineError> {
        Ok(self.0.delete(id).await?)
    }
}

const WRONG_IMAGE: Refused = Refused {
    cause: RefusalCause::WrongImage,
    detail: "wrong_image",
};
/// One instance and the image it has to run.
struct Proved<'a> {
    cloud: &'a Ec2Cloud,
    id: &'a str,
    image: &'a str,
}
#[async_trait]
impl IWakes for Proved<'_> {
    async fn standing(&self) -> Result<Standing, MachineError> {
        let instance = self.cloud.instance(self.id).await?;
        let instance = instance.ok_or(MachineError::Missing)?;
        Ok(Standing {
            state: state(&instance.state).ok_or(MachineError::Missing)?,
            refused: (instance.image != self.image).then_some(WRONG_IMAGE),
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

/// `instance` as every cloud reports one, or `None` once it is deleted: EC2
/// describes it for about an hour after that.
fn seen(instance: Instance) -> Option<Seen> {
    let state = state(&instance.state)?;
    let tags = instance.tags.iter();
    let tags = tags.map(|(name, value)| (name.as_str(), value.as_str()));
    Some(Seen::labelled(instance.id, state, tags))
}
/// Whether it is deleted or being deleted.
fn ended(instance: &Instance) -> bool {
    matches!(state(&instance.state), None | Some(MachineState::Removing))
}
fn state(state: &str) -> Option<MachineState> {
    Some(match state {
        "running" => MachineState::Running,
        "stopping" => MachineState::Stopping,
        "stopped" => MachineState::Stopped,
        "shutting-down" => MachineState::Removing,
        "terminated" => return None,
        // `pending`, and any this SDK does not know.
        _ => MachineState::Starting,
    })
}

/// The refusal of a creation, or `None` when an instance may have been made.
fn ruled_out(refusal: Refusal) -> Option<MachineError> {
    if refusal.is_unauthorized() {
        return Some(MachineError::Unauthorized);
    }
    let (status, code) = match refusal {
        Refusal::NotSent(error) => return Some(error),
        Refusal::Unknown => return None,
        Refusal::Status(status, code) => (status, code),
    };
    match code.as_str() {
        code if TOKEN_KNOWN.contains(&code) => None,
        code if FUNDS.contains(&code) => Some(MachineError::Funds),
        code if NOT_NOW.contains(&code) => Some(MachineError::Provider),
        _ if status >= 500 || status == 408 => None,
        code if code.starts_with("InvalidAMIID") => Some(MachineError::Missing),
        code if code.starts_with("InvalidParameter")
            || code.starts_with("InvalidUserData")
            || code.starts_with("InvalidBlockDeviceMapping")
            || code == "MissingParameter" =>
        {
            Some(MachineError::InvalidInput)
        }
        _ => Some(MachineError::Provider),
    }
}

/// Why there is no instance although EC2 accepted its creation, from the
/// reason it gives, such as `Client.VolumeLimitExceeded`.
/// <https://docs.aws.amazon.com/AWSEC2/latest/UserGuide/troubleshooting-launch.html>
fn given_up(reason: Option<&str>) -> MachineError {
    let code = reason.and_then(|reason| reason.split_once('.'));
    match code.is_some_and(|(_, code)| FUNDS.contains(&code)) {
        true => MachineError::Funds,
        false => MachineError::Provider,
    }
}

/// An id EC2 could have given an instance.
fn instance_id(id: &str) -> bool {
    numbered(id, "i-")
}
/// Whether `id` is `prefix` with 8 or 17 hex digits, as EC2 names things.
fn numbered(id: &str, prefix: &str) -> bool {
    let hex = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
    id.strip_prefix(prefix)
        .is_some_and(|digits| matches!(digits.len(), 8 | 17) && digits.bytes().all(hex))
}

/// The proof of an instance that runs the image with this id: an image never
/// changes under its id.
///
/// # Errors
/// [`MachineError::InvalidInput`] for an id EC2 gives no image.
fn proven(image: &str) -> Result<Proven, MachineError> {
    if !numbered(image, "ami-") {
        return Err(MachineError::InvalidInput);
    }
    Proven::new(format!("{PROVEN_PREFIX}{image}"), None)
}
/// The id of the image an EC2 proof names.
///
/// # Errors
/// [`MachineError::InvalidInput`] for a proof that is not EC2's.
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
