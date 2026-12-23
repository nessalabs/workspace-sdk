//! Boat's sandbox routes with an account behind them, for the shared
//! contract: many VMs, their labels, and Boat's idempotency keys, for a person
//! and for an organization. The receipts are the recorded ones the account's
//! own tests use.
use super::super::super::account::tests::{environment, sandbox, Events};
use super::super::*;
use crate::testing::{
    http_trouble::{layer, HttpTrouble},
    Given, IContractCloud, Step, Trouble,
};
use crate::{
    domain::machines::{MachineSize, TEMPLATE_LABEL},
    ports::IAccessKey,
    providers::{exports::read_by_a_shell, waking::Patience},
};
use axum::{
    body::Bytes,
    extract::{Path, Query, Request, State},
    http::{HeaderMap, StatusCode},
    middleware::{from_fn_with_state, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use sandbox_client::{Api, RetryConfig};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashMap},
    sync::Mutex,
    time::Duration,
};

/// Few enough that the contract reads more than one page.
const PER_PAGE: usize = 3;
const TOKEN: &str = "fixture-token";
/// The one snapshot the organization saved.
pub(super) const SNAPSHOT: &str = "team-image-1";
/// Where the organization's image reads its secret variables.
const SECRET_FILE: &str = "/home/user/.boot/env";

#[derive(Default)]
struct Account {
    vms: Vec<Value>,
    keys: HashMap<String, (String, Value)>,
    next: usize,
    /// The body each VM was made from.
    made_from: HashMap<String, Value>,
    dialed: Vec<String>,
    environment: Value,
    /// An organization's account, with no environments and no person.
    team: bool,
    /// The credentials it takes.
    tokens: Vec<String>,
    /// The organization every request has to name, if any.
    org: Option<String>,
    /// How far the organization's snapshot is.
    snapshot: String,
    /// What the next creation, or the next wake, is refused with.
    refuse_next: Option<(u16, &'static str)>,
    /// The limit each VM was last woken with.
    woken_for: Vec<Value>,
}
impl Account {
    /// A VM as Boat describes one, ready to use.
    fn add(&mut self, labels: Value, ttl: Value) -> Value {
        self.next += 1;
        // Boat's ids are eight characters without 0 or 1.
        let digits: String = format!("{:08o}", self.next)
            .bytes()
            .map(|b| char::from(b + 2))
            .collect();
        let mut vm = sandbox()["sandbox"].take();
        vm["id"] = json!(format!("bx_{digits}"));
        vm["labels"] = labels;
        vm["ttlSeconds"] = ttl;
        self.vms.push(vm.clone());
        vm
    }
    fn vm(&mut self, id: &str) -> Option<&mut Value> {
        self.vms.iter_mut().find(|vm| vm["id"] == id)
    }
}
type Shared = Arc<Mutex<Account>>;

fn missing() -> Response {
    let body = json!({"ok": false, "error": {"code": "not_found", "message": "no"}});
    (StatusCode::NOT_FOUND, Json(body)).into_response()
}
fn problem(status: u16, code: &str) -> Response {
    let status = StatusCode::from_u16(status).unwrap();
    let body = json!({"ok": false, "error": {"code": code, "message": "no"}});
    (status, Json(body)).into_response()
}
/// How Boat refuses an organization's `request`, by its documented limits.
fn unsound(request: &Value) -> Option<Response> {
    if request["from"] != SNAPSHOT {
        return Some(problem(404, "snapshot_not_found"));
    }
    let count = |field: &str| match &request[field] {
        Value::Object(entries) => entries.len(),
        Value::Array(entries) => entries.len(),
        _ => 0,
    };
    let files = request["files"].to_string().len();
    let sound = request["name"].as_str().is_some_and(|n| n.len() <= 120)
        && count("labels") <= 20
        && count("env") <= 100
        && count("files") <= 32
        && files <= 256 * 1024
        && request["noEnv"] == true
        && request["snapshots"] == true
        && request.get("environment").is_none();
    (!sound).then(|| problem(400, "invalid_request"))
}
/// Every request carries a credential, and in an organization's account names
/// exactly the organization it should.
async fn admit(State(account): State<Shared>, request: Request, next: Next) -> Response {
    let admitted = {
        let account = account.lock().unwrap();
        let header = |name: &str| {
            request
                .headers()
                .get(name)
                .map(|sent| sent.to_str().unwrap())
        };
        let token = header("authorization").and_then(|sent| sent.strip_prefix("Bearer "));
        let mut tokens = account.tokens.iter();
        (!account.team || header("x-boat-org") == account.org.as_deref())
            && tokens.any(|known| Some(known.as_str()) == token)
    };
    if !admitted {
        return problem(401, "unauthorized");
    }
    next.run(request).await
}
async fn snapshot(State(account): State<Shared>, Path(name): Path<String>) -> Response {
    let account = account.lock().unwrap();
    if !account.team || name != SNAPSHOT {
        return missing();
    }
    let snapshot = json!({"name": name, "status": account.snapshot, "sourceSandboxId": "bx_23456789",
        "createdAt": "2026-12-23T08:00:00Z"});
    Json(json!({"ok": true, "type": "named_snapshot.info", "snapshot": snapshot})).into_response()
}
async fn create(
    State(account): State<Shared>,
    headers: HeaderMap,
    Json(request): Json<Value>,
) -> Response {
    let mut account = account.lock().unwrap();
    if let Some((status, code)) = account.refuse_next.take() {
        return problem(status, code);
    }
    if account.team {
        if let Some(problem) = unsound(&request) {
            return problem;
        }
    }
    let key = headers["idempotency-key"].to_str().unwrap().to_owned();
    assert_eq!(request["labels"][KEY_LABEL], json!(key));
    let (vm, status) = match account.keys.get(&key) {
        Some((_, before)) if *before != request => {
            let body = json!({"ok": false, "error": {"code": "idempotency_key_reused"}});
            return (StatusCode::CONFLICT, Json(body)).into_response();
        }
        Some((id, _)) => {
            // Boat replays the answer whether or not the VM still exists.
            let id = id.clone();
            let gone = json!({"id": id, "state": "ready", "environment": "agents",
                "environmentVersion": 2});
            (account.vm(&id).cloned().unwrap_or(gone), "ready")
        }
        None => {
            let vm = account.add(request["labels"].clone(), request["ttlSeconds"].clone());
            let id = vm["id"].as_str().unwrap().to_owned();
            account.made_from.insert(id.clone(), request.clone());
            account.keys.insert(key, (id, request));
            (vm, "provisioning")
        }
    };
    Json(json!({"ok": true, "type": "sandbox.created", "status": status, "sandbox": vm}))
        .into_response()
}
async fn list(
    State(account): State<Shared>,
    Query(query): Query<BTreeMap<String, String>>,
) -> Json<Value> {
    let account = account.lock().unwrap();
    let label = query.get("label").map(|l| l.split_once('=').unwrap());
    let wanted = account
        .vms
        .iter()
        .filter(|vm| label.is_none_or(|(name, value)| vm["labels"][name] == value));
    let from: usize = query.get("cursor").map_or(0, |c| c.parse().unwrap());
    let all: Vec<_> = wanted.cloned().collect();
    let more = all.len() > from + PER_PAGE;
    let page: Vec<_> = all.into_iter().skip(from).take(PER_PAGE).collect();
    Json(
        json!({"ok": true, "type": "sandboxes.list", "sandboxes": page, "pageInfo": {
            "nextCursor": more.then(|| (from + PER_PAGE).to_string()), "hasMore": more,
            "limit": PER_PAGE,
        }}),
    )
}
async fn environments(State(account): State<Shared>) -> Json<Value> {
    let environment = account.lock().unwrap().environment.clone();
    Json(json!({"ok": true, "type": "environments.list", "environments": [environment]}))
}
async fn one(State(account): State<Shared>, Path(id): Path<String>) -> Response {
    match account.lock().unwrap().vm(&id) {
        Some(vm) => {
            Json(json!({"ok": true, "type": "sandbox.info", "sandbox": vm})).into_response()
        }
        None => missing(),
    }
}
async fn delete(State(account): State<Shared>, Path(id): Path<String>) -> Response {
    let mut account = account.lock().unwrap();
    if account.vm(&id).is_none() {
        return missing();
    }
    account.vms.retain(|vm| vm["id"] != id.as_str());
    let operation = json!({"id": "op_1", "kind": "sandbox", "targetId": id, "reason": "requested",
        "status": "pending", "attemptCount": 0, "requestedAt": "2026-12-23T08:00:00Z",
        "completedAt": null});
    let body = json!({"ok": true, "type": "deletion.accepted", "operation": operation});
    (StatusCode::ACCEPTED, Json(body)).into_response()
}
async fn change(
    State(account): State<Shared>,
    Path((id, action)): Path<(String, String)>,
    body: Bytes,
) -> Response {
    let account = &mut *account.lock().unwrap();
    // Nothing here to sign in to: the connection fails after this.
    if action == "sshkey" {
        account.dialed.push(id);
        return missing();
    }
    let Some(vm) = account.vms.iter_mut().find(|vm| vm["id"] == id.as_str()) else {
        return missing();
    };
    if action == "resume" {
        if let Some((status, code)) = account.refuse_next.take() {
            return problem(status, code);
        }
        let body: Value = serde_json::from_slice(&body).unwrap_or_default();
        let limit = body["ttlSeconds"].clone();
        if account.team {
            vm["ttlSeconds"] = limit.clone();
            account.woken_for.push(limit);
        }
        vm["wipePendingUntilRestart"] = json!(false);
    }
    vm["state"] = json!(match action.as_str() {
        "stop" => "archived",
        "resume" => "ready",
        _ => return missing(),
    });
    Json(json!({"ok": true, "type": "sandbox.changed", "id": id, "status": vm["state"]}))
        .into_response()
}

/// One Boat account that can go wrong.
pub(super) struct FakeBoat {
    account: Shared,
    trouble: Arc<HttpTrouble>,
    cloud: BoatCloud,
    task: tokio::task::JoinHandle<()>,
}
impl Drop for FakeBoat {
    fn drop(&mut self) {
        self.task.abort();
    }
}
impl FakeBoat {
    /// A person's account.
    pub(super) async fn start() -> Self {
        Self::serve(false, |base| {
            // The client asks a failed read again by itself; here every
            // trouble has to reach the adapter.
            let config = sandbox_client::ClientConfig::new(TOKEN)
                .unwrap()
                .with_base_path(base)
                .unwrap()
                .with_retry(RetryConfig {
                    max_attempts: 1,
                    ..RetryConfig::default()
                });
            let api = Api::new(config).unwrap();
            let machines = BoatMachines::for_account(api, Arc::new(Events::default())).unwrap();
            BoatCloud::new(machines, "agents", "small").unwrap()
        })
        .await
    }
    /// An organization's account, opened with `key`.
    pub(super) async fn start_team(key: impl IAccessKey + 'static) -> Self {
        Self::start_team_as(key, |team| team).await
    }
    /// The same, with `change` made to how it is opened.
    pub(super) async fn start_team_as(
        key: impl IAccessKey + 'static,
        change: impl FnOnce(BoatTeam) -> BoatTeam,
    ) -> Self {
        Self::serve(true, |base| {
            let mut team = BoatTeam::new(key, Arc::new(Events::default()))
                .with_base_path(base)
                .with_secret_file(SECRET_FILE);
            team.patience = Patience {
                limit: Duration::from_secs(5),
                pause: Duration::from_millis(10),
            };
            BoatCloud::for_team(change(team)).unwrap()
        })
        .await
    }
    async fn serve(team: bool, cloud: impl FnOnce(&str) -> BoatCloud) -> Self {
        let account = Shared::default();
        let trouble = Arc::new(HttpTrouble::default());
        {
            let mut account = account.lock().unwrap();
            account.environment = environment();
            account.tokens = vec![TOKEN.into()];
            account.team = team;
            account.snapshot = "ready".into();
        }
        let router = Router::new()
            .route(
                "/api/v1/me",
                get(|| async {
                    Json(json!({"ok": true, "type": "me",
                    "user": {"id": "11111111-1111-4111-8111-111111111111"}}))
                }),
            )
            .route("/api/v1/environments", get(environments))
            .route("/api/v1/named-snapshots/{name}", get(snapshot))
            .route("/api/v1/sandboxes", post(create).get(list))
            .route("/api/v1/sandboxes/{id}", get(one).delete(delete))
            .route("/api/v1/sandboxes/{id}/{action}", post(change))
            .layer(from_fn_with_state(account.clone(), admit))
            .layer(from_fn_with_state(trouble.clone(), layer))
            .with_state(account.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/api/v1", listener.local_addr().unwrap());
        let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        Self {
            account,
            trouble,
            cloud: cloud(&base),
            task,
        }
    }
    pub(super) fn set(&self, id: &str, field: &str, value: Value) {
        self.account.lock().unwrap().vm(id).unwrap()[field] = value;
    }
    pub(super) fn change_environment(&self, field: &str, value: Value) {
        self.account.lock().unwrap().environment[field] = value;
    }
    /// Take only `tokens` from now on.
    pub(super) fn take_only(&self, tokens: &[&str]) {
        let tokens = tokens.iter().map(|&token| token.into()).collect();
        self.account.lock().unwrap().tokens = tokens;
    }
    /// Take only requests that name the organization `org`.
    pub(super) fn be(&self, org: &str) {
        self.account.lock().unwrap().org = Some(org.into());
    }
    pub(super) fn snapshot_is(&self, status: &str) {
        self.account.lock().unwrap().snapshot = status.into();
    }
    /// Where the VM `id` stands.
    pub(super) fn state(&self, id: &str) -> Value {
        self.account.lock().unwrap().vm(id).unwrap()["state"].clone()
    }
    /// Refuse the next creation, or the next wake.
    pub(super) fn refuse_next(&self, status: u16, code: &'static str) {
        self.account.lock().unwrap().refuse_next = Some((status, code));
    }
    pub(super) fn woken_for(&self) -> Vec<Value> {
        self.account.lock().unwrap().woken_for.clone()
    }
    /// What the VM `id` was made from.
    pub(super) fn made_from(&self, id: &str) -> Value {
        self.account.lock().unwrap().made_from[id].clone()
    }
    fn is_team(&self) -> bool {
        self.account.lock().unwrap().team
    }
    /// Forget every idempotency key, as Boat does after a day.
    pub(super) fn forget_keys(&self) {
        self.account.lock().unwrap().keys.clear();
    }
}

#[async_trait]
impl IContractCloud for FakeBoat {
    type Cloud = BoatCloud;
    fn cloud(&self) -> BoatCloud {
        self.cloud.clone()
    }
    fn request(&self) -> MachineRequest {
        let template = if self.is_team() {
            SNAPSHOT
        } else {
            "bsh_fixture"
        };
        super::request(template, Lifetime::Hard(Duration::from_secs(3600)))
    }
    fn unenforced(&self) -> Lifetime {
        Lifetime::Idle(Duration::from_secs(600))
    }
    fn other_proof(&self) -> Proven {
        if self.is_team() {
            return Proven::new("boat-team:another-image".into(), None).unwrap();
        }
        let version = "33333333-3333-4333-8333-333333333333";
        Proven::new(
            format!("boat:11111111-1111-4111-8111-111111111111:{version}:3:agents"),
            None,
        )
        .unwrap()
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
        let account = self.account.lock().unwrap();
        account
            .vms
            .iter()
            .map(|vm| {
                let key = vm["labels"][KEY_LABEL].as_str();
                (
                    vm["id"].as_str().unwrap().to_owned(),
                    key.map(|key| MachineKey::new(key).unwrap()),
                )
            })
            .collect()
    }
    fn plant(&self, key: Option<&MachineKey>) -> String {
        let mut labels = match key {
            Some(key) => json!({ KEY_LABEL: key.as_str() }),
            None => json!({"someone": "else's"}),
        };
        if key.is_some() && self.is_team() {
            labels[TEMPLATE_LABEL] = json!(SNAPSHOT);
        }
        let vm = self.account.lock().unwrap().add(labels, json!(3600));
        vm["id"].as_str().unwrap().to_owned()
    }
    fn plant_other(&self, key: &MachineKey) -> String {
        let id = self.plant(Some(key));
        match self.is_team() {
            true => {
                let labels = json!({ KEY_LABEL: key.as_str(), TEMPLATE_LABEL: "another-image" });
                self.set(&id, "labels", labels);
            }
            false => self.set(&id, "environment", json!("another")),
        }
        id
    }
    fn unknown_template(&self) -> Option<String> {
        Some("no-such-image".into())
    }
    fn given(&self, id: &str) -> Option<Given> {
        let account = self.account.lock().unwrap();
        let body = account.made_from.get(id)?;
        let env = body["env"].clone();
        let seconds = body["ttlSeconds"].as_u64();
        Some(Given {
            lifetime: Some(seconds.map_or(Lifetime::Unlimited, |s| {
                Lifetime::Hard(Duration::from_secs(s))
            })),
            shown: serde_json::from_value(env).unwrap(),
            secret: match body["files"].as_array() {
                Some(files) => {
                    assert_eq!((files.len(), &files[0]["path"]), (1, &json!(SECRET_FILE)));
                    read_by_a_shell(files[0]["content"].as_str().unwrap())
                }
                None => BTreeMap::new(),
            },
            size: match (account.team, body["type"].as_str()) {
                // The shapes as Boat's documentation gives them.
                (true, Some("small")) => Some((2_000, 4_096, 51)),
                (true, Some("default")) => Some((4_000, 8_192, 51)),
                (true, Some("large")) => Some((8_000, 16_384, 111)),
                (true, Some("xlarge")) => Some((16_000, 32_768, 251)),
                _ => None,
            }
            .map(|(milli_cpus, memory_mib, disk_gib)| MachineSize {
                milli_cpus,
                memory_mib,
                disk_gib,
            }),
            ..Given::default()
        })
    }
    fn dialed(&self) -> Vec<String> {
        self.account.lock().unwrap().dialed.clone()
    }
}
