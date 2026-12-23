//! The few calls of Fly's Machines API that [`super::FlyCloud`] makes, each
//! answer read strictly and bounded.
use super::config::{plain, FlyConfig};
use crate::{
    domain::machines::{MachineError, MachineSize, KEY_LABEL},
    providers::bounded_http,
};
use reqwest::Method;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::{collections::BTreeMap, time::Duration};

/// The most that is read of a list, which Fly answers whole, with every
/// machine's variables: some hundred machines with the most a request may
/// hold, or many thousands with a few.
const MAX_LIST: usize = 64 * 1024 * 1024;

/// A machine as Fly describes it.
#[derive(Deserialize)]
pub(super) struct Machine {
    pub id: String,
    pub state: String,
    /// What it was made with. Fly leaves it out while it cannot reach the
    /// host, as its own client has it:
    /// <https://github.com/superfly/fly-go/blob/main/machine_types.go>
    config: Option<Config>,
    /// What Fly still knows of it then.
    incomplete_config: Option<Config>,
}
#[derive(Deserialize)]
struct Config {
    /// The image as it was asked for.
    image: Option<String>,
    metadata: Option<BTreeMap<String, String>>,
}
impl Machine {
    /// The image it was made from, unless Fly does not say.
    pub fn image(&self) -> Option<&str> {
        self.config.as_ref()?.image.as_deref()
    }
    /// What it is labelled with, or `None` when Fly does not know: that is
    /// not the same as a machine without labels.
    pub fn metadata(&self) -> Option<BTreeMap<String, String>> {
        match (&self.config, &self.incomplete_config) {
            (Some(config), _) => Some(config.metadata.clone().unwrap_or_default()),
            (None, Some(config)) => config.metadata.clone(),
            (None, None) => None,
        }
    }
}

/// What a machine is made of.
pub(super) struct NewMachine<'a> {
    pub name: &'a str,
    pub image: &'a str,
    pub size: MachineSize,
    pub env: &'a BTreeMap<String, String>,
    pub metadata: BTreeMap<&'a str, &'a str>,
}
#[derive(Serialize)]
struct Create<'a> {
    name: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    region: Option<&'a str>,
    config: CreateConfig<'a>,
}
#[derive(Serialize)]
struct CreateConfig<'a> {
    image: &'a str,
    guest: Guest,
    rootfs: Rootfs,
    env: &'a BTreeMap<String, String>,
    metadata: &'a BTreeMap<&'a str, &'a str>,
    restart: Restart,
    auto_destroy: bool,
    processes: [Process; 1],
}
#[derive(Serialize)]
struct Guest {
    cpu_kind: &'static str,
    cpus: u32,
    memory_mb: u32,
}
/// The root disk. Without `persist` Fly resets it at every start.
#[derive(Serialize)]
struct Rootfs {
    size_gb: u32,
    persist: &'static str,
}
#[derive(Serialize)]
struct Restart {
    policy: &'static str,
}
/// The image's own program, without the secrets of the app: Fly gives them to
/// every machine otherwise.
#[derive(Serialize)]
struct Process {
    ignore_app_secrets: bool,
}

/// Why a call has no answer to use.
pub(super) enum Refusal {
    /// It was not sent.
    NotSent(MachineError),
    /// Fly refused it with this status.
    Status(u16),
    /// There was no answer, or one that makes no sense: it may have taken
    /// effect.
    Unknown,
}
impl From<Refusal> for MachineError {
    /// For every call but a creation, whose refusals say more.
    fn from(refusal: Refusal) -> Self {
        match refusal {
            Refusal::NotSent(error) => error,
            Refusal::Status(401 | 403) => Self::Unauthorized,
            Refusal::Status(_) | Refusal::Unknown => Self::Provider,
        }
    }
}

#[derive(Clone)]
pub(super) struct Api {
    http: reqwest::Client,
    config: FlyConfig,
}
impl Api {
    pub fn new(config: FlyConfig) -> Result<Self, MachineError> {
        let http = bounded_http::client(&config.api, Duration::from_secs(60))
            .map_err(|_| MachineError::Provider)?;
        Ok(Self { http, config })
    }
    pub fn config(&self) -> &FlyConfig {
        &self.config
    }

    async fn call(
        &self,
        method: Method,
        path: &str,
        shape: impl FnOnce(reqwest::RequestBuilder) -> reqwest::RequestBuilder,
    ) -> Result<Vec<u8>, Refusal> {
        self.call_for(bounded_http::MAX_ANSWER, method, path, shape)
            .await
    }
    /// [`Self::call`] for an answer of at most `most` bytes.
    async fn call_for(
        &self,
        most: usize,
        method: Method,
        path: &str,
        shape: impl FnOnce(reqwest::RequestBuilder) -> reqwest::RequestBuilder,
    ) -> Result<Vec<u8>, Refusal> {
        let key = self.config.key.key().await.map_err(Refusal::NotSent)?;
        let url = format!("{}/v1/apps/{}{path}", self.config.api, self.config.app);
        let request = self.http.request(method, url).bearer_auth(key.expose());
        let answer = bounded_http::answer(shape(request), most).await;
        let (status, body) = answer.ok_or(Refusal::Unknown)?;
        match status.is_success() {
            true => Ok(body),
            false => Err(Refusal::Status(status.as_u16())),
        }
    }

    /// Whether the app exists.
    pub async fn app(&self) -> Result<bool, Refusal> {
        found(self.call(Method::GET, "", |request| request).await).map(|app| app.is_some())
    }
    /// The app's machines, or only those carrying `key`. Fly's documentation
    /// names no pages for them.
    pub async fn list(&self, key: Option<&str>) -> Result<Vec<Machine>, Refusal> {
        let filter = key.map(|key| (format!("metadata.{KEY_LABEL}"), key));
        let filter: Vec<_> = filter.into_iter().collect();
        let answer = self.call_for(MAX_LIST, Method::GET, "/machines", |request| {
            request.query(&filter)
        });
        decode(&answer.await?)
    }
    /// One machine, or `None` when Fly does not know it.
    pub async fn read(&self, id: &str) -> Result<Option<Machine>, Refusal> {
        let path = machine(id)?;
        let answer = self.call(Method::GET, &path, |request| request).await;
        let Some(body) = found(answer)? else {
            return Ok(None);
        };
        match decode::<Machine>(&body)? {
            machine if machine.id == id => Ok(Some(machine)),
            _ => Err(Refusal::Unknown),
        }
    }
    pub async fn create(&self, new: NewMachine<'_>) -> Result<Machine, Refusal> {
        let body = Create {
            name: new.name,
            region: self.config.region.as_deref(),
            config: CreateConfig {
                image: new.image,
                guest: Guest {
                    cpu_kind: "shared",
                    cpus: new.size.milli_cpus / 1_000,
                    memory_mb: new.size.memory_mib,
                },
                rootfs: Rootfs {
                    size_gb: new.size.disk_gib,
                    persist: "always",
                },
                env: new.env,
                metadata: &new.metadata,
                // A program that ends stops its machine, which `ready` wakes.
                restart: Restart { policy: "no" },
                auto_destroy: false,
                processes: [Process {
                    ignore_app_secrets: true,
                }],
            },
        };
        let answer = self.call(Method::POST, "/machines", |request| request.json(&body));
        decode(&answer.await?)
    }
    pub async fn start(&self, id: &str) -> Result<(), Refusal> {
        let path = machine(id)? + "/start";
        self.call(Method::POST, &path, |request| request)
            .await
            .map(drop)
    }
    pub async fn stop(&self, id: &str) -> Result<(), Refusal> {
        let path = machine(id)? + "/stop";
        self.call(Method::POST, &path, |request| request)
            .await
            .map(drop)
    }
    /// Delete a machine, running or not. One Fly does not know is accepted.
    pub async fn delete(&self, id: &str) -> Result<(), Refusal> {
        let path = machine(id)?;
        let force = [("force", "true")];
        let answer = self.call(Method::DELETE, &path, |request| request.query(&force));
        found(answer.await).map(drop)
    }
}

/// The path of machine `id`.
fn machine(id: &str) -> Result<String, Refusal> {
    match plain(id) {
        true => Ok(format!("/machines/{id}")),
        false => Err(Refusal::NotSent(MachineError::InvalidInput)),
    }
}
fn decode<T: DeserializeOwned>(body: &[u8]) -> Result<T, Refusal> {
    serde_json::from_slice(body).map_err(|_| Refusal::Unknown)
}
/// `None` for what Fly does not know.
fn found(answer: Result<Vec<u8>, Refusal>) -> Result<Option<Vec<u8>>, Refusal> {
    match answer {
        Err(Refusal::Status(404)) => Ok(None),
        answer => answer.map(Some),
    }
}
