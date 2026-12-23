//! Boat's sandbox routes with an account behind them, for the shared
//! contract: many VMs, their labels, and Boat's idempotency keys. The receipts
//! are the recorded ones the account's own tests use.
use super::super::super::account::tests::{environment, sandbox, Events};
use super::super::*;
use crate::testing::{
    http_trouble::{layer, HttpTrouble},
    Given, IContractCloud, Step, Trouble,
};
use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    middleware::from_fn_with_state,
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

#[derive(Default)]
struct Account {
    vms: Vec<Value>,
    keys: HashMap<String, (String, Value)>,
    next: usize,
    /// The body each VM was made from.
    made_from: HashMap<String, Value>,
    dialed: Vec<String>,
    environment: Value,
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
async fn create(
    State(account): State<Shared>,
    headers: HeaderMap,
    Json(request): Json<Value>,
) -> Response {
    let mut account = account.lock().unwrap();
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
) -> Response {
    let mut account = account.lock().unwrap();
    // Nothing here to sign in to: the connection fails after this.
    if action == "sshkey" {
        account.dialed.push(id);
        return missing();
    }
    let Some(vm) = account.vm(&id) else {
        return missing();
    };
    if action == "resume" {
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
    pub(super) async fn start() -> Self {
        let account = Shared::default();
        let trouble = Arc::new(HttpTrouble::default());
        account.lock().unwrap().environment = environment();
        let router = Router::new()
            .route(
                "/api/v1/me",
                get(|| async {
                    Json(json!({"ok": true, "type": "me",
                    "user": {"id": "11111111-1111-4111-8111-111111111111"}}))
                }),
            )
            .route("/api/v1/environments", get(environments))
            .route(
                "/api/v1/named-snapshots/{name}",
                get(|| async { missing() }),
            )
            .route("/api/v1/sandboxes", post(create).get(list))
            .route("/api/v1/sandboxes/{id}", get(one).delete(delete))
            .route("/api/v1/sandboxes/{id}/{action}", post(change))
            .layer(from_fn_with_state(trouble.clone(), layer))
            .with_state(account.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/api/v1", listener.local_addr().unwrap());
        let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        // The client asks a failed read again by itself; here every trouble
        // has to reach the adapter.
        let config = sandbox_client::ClientConfig::new("fixture-token")
            .unwrap()
            .with_base_path(&base)
            .unwrap()
            .with_retry(RetryConfig {
                max_attempts: 1,
                ..RetryConfig::default()
            });
        let machines =
            BoatMachines::for_account(Api::new(config).unwrap(), Arc::new(Events::default()))
                .unwrap();
        Self {
            account,
            trouble,
            cloud: BoatCloud::new(machines, "agents", "small").unwrap(),
            task,
        }
    }
    pub(super) fn set(&self, id: &str, field: &str, value: Value) {
        self.account.lock().unwrap().vm(id).unwrap()[field] = value;
    }
    pub(super) fn change_environment(&self, field: &str, value: Value) {
        self.account.lock().unwrap().environment[field] = value;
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
        super::request(Lifetime::Hard(Duration::from_secs(3600)))
    }
    fn unenforced(&self) -> Lifetime {
        Lifetime::Idle(Duration::from_secs(600))
    }
    fn other_proof(&self) -> Proven {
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
        let labels = match key {
            Some(key) => json!({ KEY_LABEL: key.as_str() }),
            None => json!({"someone": "else's"}),
        };
        let vm = self.account.lock().unwrap().add(labels, json!(3600));
        vm["id"].as_str().unwrap().to_owned()
    }
    fn plant_other(&self, key: &MachineKey) -> String {
        let id = self.plant(Some(key));
        self.set(&id, "environment", json!("another"));
        id
    }
    fn unknown_template(&self) -> String {
        "no-such-image".into()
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
            ..Given::default()
        })
    }
    fn dialed(&self) -> Vec<String> {
        self.account.lock().unwrap().dialed.clone()
    }
}
