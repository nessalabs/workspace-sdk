//! The VMs of an organization, for [`super::BoatCloud`]. A person's VM is
//! admitted by the environment that decides which of their logins it holds. An
//! organization's VM is given no environment and no logins at all: it is made
//! from a saved snapshot, gets only what the request names, and carries that
//! snapshot's name as a label, because Boat does not say what a VM was made
//! from.
//!
//! ```text
//! submit ─► POST /sandboxes {from, noEnv, labels: key + snapshot} ─► named, or unknown
//! adopt  ─► info receipt ─► judge(snapshot label, state, lifetime)
//! ready  ─► waking::ready, with the same judge at every read
//! ```
use super::{
    account::BoatMachines,
    admission::{self, vm_id},
    cloud::{error, seconds, seen},
    events::{IMachineEvents, StopCause},
    spec::MachineFailure,
};
use crate::{
    domain::machines::{
        MachineError, MachineKey, MachineRequest, MachineState, Made, Proven, RefusalCause,
        Refused, KEY_LABEL, TEMPLATE_LABEL,
    },
    ports::{AccessKey, IAccessKey, Submitted},
    providers::{
        exports::exports,
        named_size::{name_of, NamedSize},
        waking::{self, IWakes, Patience, Standing},
    },
};
use async_trait::async_trait;
use sandbox_client::{
    Api, ClientConfig, CreateOptions, CreateSandboxRequest, ResumeRequest, RetryConfig, Sandbox,
    SandboxFile,
};
use serde_json::Value;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

const PROVEN_PREFIX: &str = "boat-team:";
/// The longest display name Boat takes.
const MAX_NAME: usize = 120;
/// The longest a VM may run, in seconds.
const MAX_SECONDS: u32 = 30 * 24 * 60 * 60;
/// The most its variables may hold, names and values, in bytes.
const MAX_ENV: usize = 64 * 1024;
/// The most the files it is given may hold, in bytes.
const MAX_FILES: usize = 256 * 1024;

/// What Boat answers when the organization's plan, balance or limits do not
/// allow a VM.
const FUNDS: [&str; 7] = [
    "limit_reached",
    "member_limit_reached",
    "team_member_cap_reached",
    "trial_compute_limit_reached",
    "trial_machine_class_not_allowed",
    "machine_class_plan_required",
    "plan_required",
];
/// What it answers when it made nothing and may do so shortly.
const NOT_NOW: [&str; 4] = [
    "rate_limited",
    "IP_RATE_LIMIT_EXCEEDED",
    "out_of_capacity",
    "no_ready_machine",
];
/// What it answers when it knows the key: from another request, or from one it
/// is still working on.
const KEY_KNOWN: [&str; 2] = ["idempotency_key_reused", "idempotency_in_progress"];

/// Boat's shapes, as its documentation lists them. The disk is Boat's choice.
fn sizes() -> Vec<NamedSize> {
    vec![
        NamedSize::new("small", 2_000, 4_096, (51, 51)),
        NamedSize::new("default", 4_000, 8_192, (51, 51)),
        NamedSize::new("large", 8_000, 16_384, (111, 111)),
        NamedSize::new("xlarge", 16_000, 32_768, (251, 251)),
    ]
}

/// An organization on Boat whose VMs a [`super::BoatCloud`] makes. A request's
/// template is the name of a snapshot saved in the organization. Boat gives no
/// digest of one, so that name is all a VM is held to: use a new name for new
/// contents, such as one that holds their digest.
#[derive(Clone)]
pub struct BoatTeam {
    key: Arc<dyn IAccessKey>,
    pub(super) events: Arc<dyn IMachineEvents>,
    config: Result<ClientConfig, MachineError>,
    sizes: Vec<NamedSize>,
    machine_type: String,
    secret_file: Option<String>,
    pub(super) patience: Patience,
    /// The client of the key last read, so that a new one is only made when
    /// the key changed.
    current: Arc<Mutex<Option<(AccessKey, BoatMachines)>>>,
}
impl BoatTeam {
    /// The organization that `key` belongs to: Boat always bills an
    /// organization's key to that organization. Each stop and deletion is
    /// recorded in `events`, and so is a receipt that cannot be read;
    /// creations and wakes are not.
    pub fn new(key: impl IAccessKey + 'static, events: Arc<dyn IMachineEvents>) -> Self {
        // The key is put in when it is read.
        let config = ClientConfig::new("unset")
            // `CloudMachines` and its caller ask again; a second try in here
            // would only hide a failure from them.
            .map(|config| config.with_retry(RetryConfig::disabled()))
            .map_err(|_| MachineError::InvalidInput);
        Self {
            key: Arc::new(key),
            events,
            config,
            sizes: sizes(),
            machine_type: "default".into(),
            secret_file: None,
            patience: Patience::default(),
            current: Arc::default(),
        }
    }
    /// Name the organization, by its id or name, for a key that a person made
    /// and that reaches several.
    pub fn with_org(mut self, org: impl Into<String>) -> Self {
        self.config = self.config.map(|config| config.with_org(org));
        self
    }
    /// Another address of Boat's API, such as a test server's.
    pub fn with_base_path(mut self, base: impl Into<String>) -> Self {
        self.config = self.config.and_then(|config| {
            let based = config.with_base_path(base);
            based.map_err(|_| MachineError::InvalidInput)
        });
        self
    }
    /// The shapes a request may name instead of the ones Boat documents, for
    /// an account that is offered others.
    pub fn with_sizes(mut self, sizes: Vec<NamedSize>) -> Self {
        self.sizes = sizes;
        self
    }
    /// Boat's name of the shape for a request that names none: `default` if
    /// this is not called.
    pub fn with_machine_type(mut self, machine_type: impl Into<String>) -> Self {
        self.machine_type = machine_type.into();
        self
    }
    /// Offer secret variables, by writing them to `path` in the VM when it is
    /// made, one `export NAME='value'` line each. The snapshot must hold a
    /// program that reads the file at its start, protects it, and sets them.
    /// Boat does not show the file with the VM. Whoever may run commands or
    /// read files in the VM can read it for as long as that program leaves it
    /// there, and unless the organization's settings say otherwise that is
    /// every member: a new VM of an organization is shared with all of them. Without this a secret variable is refused. Boat writes files
    /// only below `/home/user` and `/tmp`.
    pub fn with_secret_file(mut self, path: impl Into<String>) -> Self {
        self.secret_file = Some(path.into());
        self
    }

    /// Whether all of it can be used.
    pub(super) fn check(&self) -> Result<(), MachineError> {
        self.config.clone()?;
        let writable = |path: &String| {
            let below = ["/home/user/", "/tmp/"].iter();
            let mut below = below.filter_map(|root| path.strip_prefix(root));
            below.any(|rest| {
                let mut parts = rest.split('/');
                parts.all(|part| !matches!(part, "" | "." | "..")) && !rest.contains('\0')
            })
        };
        let sound = !self.machine_type.is_empty() && self.secret_file.iter().all(writable);
        sound.then_some(()).ok_or(MachineError::InvalidInput)
    }
    pub(super) fn sizes(&self) -> &[NamedSize] {
        &self.sizes
    }
    pub(super) fn keeps_secrets(&self) -> bool {
        self.secret_file.is_some()
    }

    /// The organization's VMs, opened with the key the application holds now.
    pub(super) async fn machines(&self) -> Result<BoatMachines, MachineError> {
        let key = self.key.key().await?;
        let mut current = self
            .current
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some((_, machines)) = current.as_ref().filter(|(known, _)| known == &key) {
            return Ok(machines.clone());
        }
        let mut config = self.config.clone()?;
        config.access_token = key.expose().to_owned();
        let api = Api::new(config).map_err(|_| MachineError::Provider)?;
        let machines = BoatMachines::for_team(api, self.events.clone()).map_err(error)?;
        *current = Some((key, machines.clone()));
        Ok(machines)
    }

    pub(super) async fn prepare(&self, request: &MachineRequest) -> Result<(), MachineError> {
        self.body(request, None)?;
        let machines = self.machines().await?;
        match machines.api().get_named_snapshot(request.template()).await {
            Ok(found) => match found.snapshot.status.as_str() {
                "ready" => Ok(()),
                // There will be no snapshot of this name.
                "failed" => Err(MachineError::Missing),
                // It is still being saved.
                _ => Err(MachineError::Provider),
            },
            Err(sandbox_client::Error::Api { status: 404, .. }) => Err(MachineError::Missing),
            Err(failure) => Err(refusal(&failure).unwrap_or(MachineError::Provider)),
        }
    }

    /// What Boat is asked for `request`.
    fn body(
        &self,
        request: &MachineRequest,
        key: Option<&MachineKey>,
    ) -> Result<CreateSandboxRequest, MachineError> {
        proven(request.template())?;
        let machine_type = match request.size() {
            Some(size) => name_of(&self.sizes, size)?,
            None => &self.machine_type,
        };
        let secret = |name: &str| request.secrets().contains(name);
        let variables = || request.variables().iter();
        let files = match &self.secret_file {
            Some(path) if !request.secrets().is_empty() => Some(vec![SandboxFile {
                path: path.clone(),
                content: exports(
                    variables()
                        .filter(|(name, _)| secret(name))
                        .map(|(name, value)| (name.as_str(), value.as_str())),
                ),
                encoding: None,
            }]),
            _ if request.secrets().is_empty() => None,
            _ => return Err(MachineError::InvalidInput),
        };
        let env: HashMap<_, _> = variables()
            .filter(|(name, _)| !secret(name))
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect();
        let ttl_seconds = seconds(request.lifetime())?;
        let written = files.iter().flatten().map(|file| file.content.len());
        if ttl_seconds.is_some_and(|ttl| ttl > MAX_SECONDS)
            || env.iter().map(|(n, v)| n.len() + v.len()).sum::<usize>() > MAX_ENV
            || written.sum::<usize>() > MAX_FILES
        {
            return Err(MachineError::InvalidInput);
        }
        let labels = request
            .labels()
            .iter()
            .chain([(TEMPLATE_LABEL, request.template())])
            .chain(key.map(|key| (KEY_LABEL, key.as_str())));
        Ok(CreateSandboxRequest {
            type_: Some(machine_type.to_owned()),
            ttl_seconds: Some(ttl_seconds),
            env: Some(env),
            no_env: Some(true),
            from: Some(request.template().to_owned()),
            snapshots: Some(true),
            // For people who look at the organization's list.
            name: key.map(|key| key.as_str().chars().take(MAX_NAME).collect()),
            labels: Some(
                labels
                    .map(|(name, value)| (name.to_owned(), value.to_owned()))
                    .collect(),
            ),
            files,
            ..CreateSandboxRequest::default()
        })
    }

    pub(super) async fn submit(
        &self,
        request: &MachineRequest,
        key: &MachineKey,
    ) -> Result<Submitted<Made>, MachineError> {
        let body = self.body(request, Some(key))?;
        let options = CreateOptions {
            idempotency_key: Some(key.as_str().to_owned()),
            ..CreateOptions::default()
        };
        let machines = self.machines().await?;
        match machines.api().create(Some(body), &options).await {
            Ok(created) if vm_id(&created.sandbox.id) => Ok(Submitted::Named(Made::new(
                key.clone(),
                created.sandbox.id,
                proven(request.template())?,
                None,
            ))),
            Ok(_) => Ok(Submitted::Unknown),
            Err(failure) => refusal(&failure).map_or(Ok(Submitted::Unknown), Err),
        }
    }

    pub(super) async fn adopt(
        &self,
        request: &MachineRequest,
        key: &MachineKey,
        id: &str,
    ) -> Result<Made, MachineError> {
        let vm = Vm::new(self, request, request.template(), id)?;
        let (_, refusal) = vm.judged().await?;
        // What was asked for, unless its label says something else.
        let proven = proven(request.template())?;
        Ok(Made::new(key.clone(), id, proven, refusal))
    }

    pub(super) async fn ready(
        &self,
        request: &MachineRequest,
        id: &str,
        proven: &Proven,
    ) -> Result<(), MachineError> {
        let template = proven
            .identity()
            .strip_prefix(PROVEN_PREFIX)
            .filter(|_| proven.digest().is_none())
            .ok_or(MachineError::InvalidInput)?;
        waking::ready(&Vm::new(self, request, template, id)?, self.patience).await
    }
}

/// The proof of a VM made from the snapshot `template`.
///
/// # Errors
/// [`MachineError::InvalidInput`] for a name Boat gives no snapshot: anything
/// but 1 to 128 letters, digits, `.`, `_` and `-`.
fn proven(template: &str) -> Result<Proven, MachineError> {
    let plain = (1..=128).contains(&template.len())
        && template
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b));
    if !plain {
        return Err(MachineError::InvalidInput);
    }
    Proven::new(format!("{PROVEN_PREFIX}{template}"), None)
}

/// Why Boat refused, or `None` when what was asked may have been done.
fn refusal(failure: &sandbox_client::Error) -> Option<MachineError> {
    use sandbox_client::Error;
    let (status, code) = match failure {
        Error::Api { status, code, .. } => (*status, code.as_str()),
        Error::HttpStatus { status, .. } => (*status, ""),
        Error::Config(_) => return Some(MachineError::InvalidInput),
        _ => return None,
    };
    match (status, code) {
        (_, code) if KEY_KNOWN.contains(&code) => None,
        (_, "snapshot_not_found") => Some(MachineError::Missing),
        (_, code) if FUNDS.contains(&code) => Some(MachineError::Funds),
        (_, code) if NOT_NOW.contains(&code) => Some(MachineError::Provider),
        (500.., _) | (408, _) => None,
        (400, _) => Some(MachineError::InvalidInput),
        (401 | 403, _) => Some(MachineError::Unauthorized),
        (402, _) => Some(MachineError::Funds),
        _ => Some(MachineError::Provider),
    }
}

/// One VM, the snapshot it has to be made from and the time it may run.
struct Vm<'a> {
    /// Asked for its machines each time, so that a key replaced during a long
    /// wait is used at once.
    team: &'a BoatTeam,
    template: &'a str,
    id: &'a str,
    seconds: Option<u32>,
}
impl<'a> Vm<'a> {
    fn new(
        team: &'a BoatTeam,
        request: &MachineRequest,
        template: &'a str,
        id: &'a str,
    ) -> Result<Self, MachineError> {
        if !vm_id(id) {
            return Err(MachineError::InvalidInput);
        }
        Ok(Self {
            team,
            template,
            id,
            seconds: seconds(request.lifetime())?,
        })
    }

    /// Where it stands, and why it is refused, if it is, from one receipt.
    ///
    /// # Errors
    /// [`MachineError::Missing`] when it is gone; [`MachineError::Provider`]
    /// for a receipt that makes no sense, which is never a refusal.
    async fn judged(&self) -> Result<(MachineState, Option<Refused>), MachineError> {
        let machines = self.team.machines().await?;
        let receipt = admission::info(machines.boat(), self.id)
            .await
            .map_err(|failure| match failure {
                MachineFailure::Missing => MachineError::Missing,
                _ => MachineError::Provider,
            })?;
        let vm = receipt.get("sandbox").ok_or(MachineError::Provider)?;
        let sandbox: Sandbox =
            serde_json::from_value(vm.clone()).map_err(|_| MachineError::Provider)?;
        if sandbox.id != self.id {
            return Err(MachineError::Provider);
        }
        let made_from = sandbox.labels.get(TEMPLATE_LABEL).cloned();
        let wiping = sandbox.wipe_pending_until_restart == Some(true);
        let state = seen(sandbox).state;
        // Only a running VM has a time left to run and logins left to wipe.
        let running = state == MachineState::Running;
        let refused = if made_from.as_deref() != Some(self.template) {
            Some((RefusalCause::WrongImage, "wrong_snapshot"))
        } else if state == MachineState::Failed {
            Some((RefusalCause::Failed, "failed"))
        } else if vm.get("setupStatus").and_then(Value::as_str) == Some("failed") {
            // Its files, the secrets among them, are only written once.
            Some((RefusalCause::Failed, "setup_failed"))
        } else if running && wiping {
            Some((RefusalCause::Pending, "wipe_pending"))
        } else if running && !self.held_to_its_time(vm) {
            Some((RefusalCause::LifetimeNotEnforced, "lifetime_not_enforced"))
        } else {
            None
        };
        let refused = refused.map(|(cause, detail)| Refused { cause, detail });
        Ok((state, refused))
    }
    /// Boat may let it run for less than was asked, never for longer.
    fn held_to_its_time(&self, vm: &Value) -> bool {
        let told = vm.get("ttlSeconds").and_then(Value::as_u64);
        match self.seconds {
            Some(asked) => told.is_some_and(|told| (1..=u64::from(asked)).contains(&told)),
            None => true,
        }
    }
}
#[async_trait]
impl IWakes for Vm<'_> {
    async fn standing(&self) -> Result<Standing, MachineError> {
        let (state, refused) = self.judged().await?;
        Ok(Standing { state, refused })
    }
    async fn wake(&self) -> Result<(), MachineError> {
        let resume = ResumeRequest {
            ttl_seconds: Some(self.seconds),
            ..ResumeRequest::default()
        };
        let machines = self.team.machines().await?;
        match machines.api().resume(self.id, Some(resume)).await {
            Ok(_) => Ok(()),
            Err(_) => Err(MachineError::Provider),
        }
    }
    async fn put_back(&self) {
        // Recorded by the stop itself; the failure told is the one before it.
        if let Ok(machines) = self.team.machines().await {
            let _ = machines.stop(self.id, StopCause::NotReady).await;
        }
    }
}
