//! Fly's Machines API with an app behind it, for the shared contract. It
//! answers in the shapes of Fly's documentation and refuses what that says
//! Fly refuses; it was never compared with a live app.
use super::super::{super::config::FlyConfig, *};
use crate::testing::{
    http_trouble::{layer, HttpTrouble},
    Given, IContractCloud, Step, Trouble,
};
use crate::{
    domain::machines::{Lifetime, MachineSize},
    ports::{AccessKey, IAccessKey},
    providers::waking::Patience,
};
use axum::{
    extract::{Path, Query, Request, State},
    http::StatusCode,
    middleware::{from_fn_with_state, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::Duration,
};

/// As `fly tokens create deploy` prints one.
pub(super) const TOKEN: &str = "FlyV1 fm2_fixture,fm2_other";
const APP: &str = "team-machines";
pub(super) const DIGEST: &str =
    "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
/// What one machine is made from here.
pub(super) fn image(name: &str) -> String {
    format!("registry.fly.io/{name}@{DIGEST}")
}

#[derive(Default)]
struct App {
    machines: Vec<Value>,
    next: usize,
    refuse_next: Option<u16>,
    /// Machines on a host Fly cannot reach, and whether it still knows their
    /// labels.
    unreachable: BTreeMap<String, bool>,
    token: String,
}
impl App {
    fn add(&mut self, name: Option<&Value>, region: Option<&Value>, config: Value) -> Value {
        self.next += 1;
        let id = format!("d891{:010x}", self.next);
        let name = name
            .cloned()
            .unwrap_or_else(|| json!(format!("their-{id}")));
        let machine = json!({
            "id": id, "name": name, "state": "started", "region": region.unwrap_or(&json!("iad")),
            "instance_id": "01H", "private_ip": "fdaa::1", "config": config,
            "image_ref": {"registry": "registry.fly.io", "digest": "sha256:platform"},
            "created_at": "2026-12-23T08:00:00Z",
        });
        self.machines.push(machine.clone());
        machine
    }
    fn machine(&mut self, id: &str) -> Option<&mut Value> {
        self.machines.iter_mut().find(|machine| machine["id"] == id)
    }
}
impl App {
    /// `machine` as Fly tells it, in the shape of its own client's types.
    fn shown(&self, machine: &Value) -> Value {
        let mut shown = machine.clone();
        let id = machine["id"].as_str().unwrap();
        if let Some(labelled) = self.unreachable.get(id) {
            let config = shown.as_object_mut().unwrap().remove("config").unwrap();
            shown["host_status"] = json!("unreachable");
            if *labelled {
                shown["incomplete_config"] = json!({"metadata": config["metadata"]});
            }
        }
        shown
    }
}
type Shared = Arc<Mutex<App>>;

fn refused(status: u16) -> Response {
    let status = StatusCode::from_u16(status).unwrap();
    (status, Json(json!({"error": "no"}))).into_response()
}
async fn admit(State(app): State<Shared>, request: Request, next: Next) -> Response {
    let sent = request.headers().get("authorization").cloned();
    let expected = format!("Bearer {}", app.lock().unwrap().token);
    match sent.is_some_and(|sent| sent == expected.as_str()) {
        true => next.run(request).await,
        false => refused(401),
    }
}
/// Whether Fly would take `body`.
fn sound(body: &Value) -> bool {
    let config = &body["config"];
    let (cpus, memory) = (&config["guest"]["cpus"], &config["guest"]["memory_mb"]);
    let (cpus, memory) = (cpus.as_u64().unwrap(), memory.as_u64().unwrap());
    let disk = config["rootfs"]["size_gb"].as_u64().unwrap();
    [1, 2, 4, 8].contains(&cpus)
        && memory.is_multiple_of(256)
        && (cpus * 256..=cpus * 2_048).contains(&memory)
        && (1..=50).contains(&disk)
        && body["name"].as_str().is_some_and(|name| name.len() <= 63)
}
async fn create(State(app): State<Shared>, Json(body): Json<Value>) -> Response {
    let mut app = app.lock().unwrap();
    if let Some(status) = app.refuse_next.take() {
        return refused(status);
    }
    if !sound(&body) {
        return refused(400);
    }
    let config = &body["config"];
    // Without each of these a stop loses the disk or the machine, a machine
    // that ended starts again, or it is given the app's secrets.
    assert_eq!(config["rootfs"]["persist"], "always");
    assert_eq!(config["auto_destroy"], false);
    assert_eq!(config["restart"]["policy"], "no");
    let expected = json!([{"ignore_app_secrets": true}]);
    assert_eq!(config["processes"], expected);
    if app.machines.iter().any(|m| m["name"] == body["name"]) {
        return refused(409);
    }
    let mut created = app.add(body.get("name"), body.get("region"), config.clone());
    created["state"] = json!("created");
    Json(created).into_response()
}
async fn list(
    State(app): State<Shared>,
    Query(query): Query<BTreeMap<String, String>>,
) -> Json<Value> {
    let app = app.lock().unwrap();
    let matches = |machine: &&Value| {
        query.iter().all(|(name, value)| {
            let name = name.strip_prefix("metadata.").unwrap();
            machine["config"]["metadata"][name] == value.as_str()
        })
    };
    let shown = app.machines.iter().filter(matches);
    Json(shown.map(|machine| app.shown(machine)).collect())
}
async fn one(State(app): State<Shared>, Path(id): Path<String>) -> Response {
    let mut app = app.lock().unwrap();
    match app.machine(&id).cloned() {
        Some(machine) => Json(app.shown(&machine)).into_response(),
        None => refused(404),
    }
}
async fn delete(
    State(app): State<Shared>,
    Path(id): Path<String>,
    Query(query): Query<BTreeMap<String, String>>,
) -> Response {
    let mut app = app.lock().unwrap();
    let Some(machine) = app.machine(&id) else {
        return refused(404);
    };
    let forced = query.get("force").is_some_and(|force| force == "true");
    if machine["state"] == "started" && !forced {
        return refused(412);
    }
    app.machines.retain(|machine| machine["id"] != id.as_str());
    Json(json!({"ok": true})).into_response()
}
async fn change(State(app): State<Shared>, Path((id, action)): Path<(String, String)>) -> Response {
    let mut app = app.lock().unwrap();
    let Some(machine) = app.machine(&id) else {
        return refused(404);
    };
    let state = match (action.as_str(), machine["state"].as_str().unwrap()) {
        ("start", "stopped" | "suspended") => "started",
        ("stop", "started" | "starting") => "stopped",
        _ => return refused(412),
    };
    machine["state"] = json!(state);
    Json(json!({"ok": true})).into_response()
}

/// One Fly app that can go wrong.
pub(super) struct FakeFly {
    app: Shared,
    trouble: Arc<HttpTrouble>,
    base: String,
    task: tokio::task::JoinHandle<()>,
}
impl Drop for FakeFly {
    fn drop(&mut self) {
        self.task.abort();
    }
}
impl FakeFly {
    pub(super) async fn start() -> Self {
        let app = Shared::default();
        app.lock().unwrap().token = TOKEN.into();
        let trouble = Arc::new(HttpTrouble::default());
        let machines = format!("/v1/apps/{APP}/machines");
        let router = Router::new()
            .route(
                &format!("/v1/apps/{APP}"),
                get(|| async { Json(json!({"name": APP, "status": "deployed"})) }),
            )
            .route(&machines, post(create).get(list))
            .route(&format!("{machines}/{{id}}"), get(one).delete(delete))
            .route(&format!("{machines}/{{id}}/{{action}}"), post(change))
            .layer(from_fn_with_state(app.clone(), admit))
            .layer(from_fn_with_state(trouble.clone(), layer))
            .with_state(app.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/", listener.local_addr().unwrap());
        let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        Self {
            app,
            trouble,
            base,
            task,
        }
    }
    /// How the app called `app` here is reached.
    pub(super) fn config(&self, app: &str) -> FlyConfig {
        self.config_with(app, AccessKey::new(TOKEN).unwrap())
    }
    /// The same, opened with `key`.
    pub(super) fn config_with(&self, app: &str, key: impl IAccessKey + 'static) -> FlyConfig {
        let config = FlyConfig::new(app, key).unwrap();
        let mut config = config.with_api_base(&self.base).unwrap();
        config.patience = Patience {
            limit: Duration::from_secs(5),
            pause: Duration::from_millis(10),
        };
        config
    }
    /// Change what `path` of machine `id` says.
    pub(super) fn set(&self, id: &str, path: &str, value: Value) {
        let mut app = self.app.lock().unwrap();
        *app.machine(id).unwrap().pointer_mut(path).unwrap() = value;
    }
    pub(super) fn machine(&self, id: &str) -> Value {
        self.app.lock().unwrap().machine(id).unwrap().clone()
    }
    /// Lose the host of machine `id`, and its labels too unless `labelled`.
    pub(super) fn lose_host(&self, id: &str, labelled: bool) {
        let mut app = self.app.lock().unwrap();
        app.unreachable.insert(id.into(), labelled);
    }
    /// Take only `token` from now on.
    pub(super) fn take_only(&self, token: &str) {
        self.app.lock().unwrap().token = token.into();
    }
    /// Refuse the next creation.
    pub(super) fn refuse_next(&self, status: u16) {
        self.app.lock().unwrap().refuse_next = Some(status);
    }
}

#[async_trait]
impl IContractCloud for FakeFly {
    type Cloud = FlyCloud;
    fn cloud(&self) -> FlyCloud {
        FlyCloud::new(self.config(APP)).unwrap()
    }
    fn request(&self) -> MachineRequest {
        MachineRequest::builder(image("sandbox"), Lifetime::Unlimited)
            .variables(BTreeMap::from([("WORKSPACE".into(), "w-1".into())]))
            .build()
            .unwrap()
    }
    fn unenforced(&self) -> Lifetime {
        Lifetime::Hard(Duration::from_secs(3600))
    }
    fn other_proof(&self) -> Proven {
        proven(&image("another")).unwrap()
    }
    fn trouble(&self, step: Step, trouble: Trouble) {
        self.trouble.next(step, trouble);
    }
    async fn act_late(&self) {
        self.trouble.act_late().await;
    }
    fn asked(&self) -> usize {
        self.trouble.asked()
    }
    fn billed(&self) -> Vec<(String, Option<MachineKey>)> {
        let app = self.app.lock().unwrap();
        let billed = app.machines.iter().map(|machine| {
            let key = machine["config"]["metadata"][KEY_LABEL].as_str();
            let id = machine["id"].as_str().unwrap().to_owned();
            (id, key.map(|key| MachineKey::new(key).unwrap()))
        });
        billed.collect()
    }
    fn plant(&self, key: Option<&MachineKey>) -> String {
        let metadata = match key {
            Some(key) => json!({ KEY_LABEL: key.as_str() }),
            None => json!({"someone": "else's"}),
        };
        let config = json!({"image": image("sandbox"), "metadata": metadata});
        let machine = self.app.lock().unwrap().add(None, None, config);
        machine["id"].as_str().unwrap().to_owned()
    }
    fn plant_other(&self, key: &MachineKey) -> String {
        let id = self.plant(Some(key));
        self.set(&id, "/config/image", json!(image("another")));
        id
    }
    fn unknown_template(&self) -> Option<String> {
        None
    }
    fn given(&self, id: &str) -> Option<Given> {
        let config = self.app.lock().unwrap().machine(id)?["config"].clone();
        let number = |path: &str| config.pointer(path)?.as_u64().map(|n| n as u32);
        Some(Given {
            lifetime: Some(Lifetime::Unlimited),
            shown: serde_json::from_value(config["env"].clone()).unwrap(),
            size: Some(MachineSize {
                milli_cpus: number("/guest/cpus")? * 1_000,
                memory_mib: number("/guest/memory_mb")?,
                disk_gib: number("/rootfs/size_gb")?,
            }),
            ..Given::default()
        })
    }
    fn dialed(&self) -> Vec<String> {
        Vec::new()
    }
}
