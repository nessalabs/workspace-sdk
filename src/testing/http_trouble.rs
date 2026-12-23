//! [`Trouble`] for a fake of a cloud's HTTP service: a layer in front of its
//! routes.
use super::{Step, Trouble};
use axum::{
    body::{to_bytes, Body},
    extract::{Request, State},
    http::{Method, StatusCode, Uri},
    middleware::Next,
    response::{IntoResponse, Response},
    Json,
};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};
use tokio::{sync::oneshot, task::JoinHandle};

/// How one service is spoken to.
#[derive(Clone, Copy)]
pub(crate) struct Wire {
    /// The kind of a request, from its method, address and body.
    pub step: fn(&Method, &Uri, &[u8]) -> Option<Step>,
    /// How it refuses a credential.
    pub refused: fn() -> Response,
    /// How it refuses a malformed request.
    pub rejected: fn() -> Response,
}
impl Default for Wire {
    fn default() -> Self {
        Self {
            step,
            refused: || problem(StatusCode::UNAUTHORIZED, "unauthorized"),
            rejected: || problem(StatusCode::BAD_REQUEST, "invalid_request"),
        }
    }
}
fn problem(status: StatusCode, code: &str) -> Response {
    let body = serde_json::json!({"error": {"code": code, "message": "no"}});
    (status, Json(body)).into_response()
}

/// What goes wrong next, and what is still on its way.
#[derive(Default)]
pub(crate) struct HttpTrouble {
    wire: Wire,
    waiting: Mutex<VecDeque<(Step, Trouble)>>,
    late: Mutex<Vec<(oneshot::Sender<()>, JoinHandle<()>)>>,
    asked: Mutex<usize>,
}
impl HttpTrouble {
    #[cfg(feature = "ec2")]
    pub fn on(wire: Wire) -> Self {
        Self {
            wire,
            ..Self::default()
        }
    }
    pub fn next(&self, step: Step, trouble: Trouble) {
        self.waiting.lock().unwrap().push_back((step, trouble));
    }
    pub fn asked(&self) -> usize {
        *self.asked.lock().unwrap()
    }
    /// Let the requests still on their way arrive, and wait until they did.
    pub async fn act_late(&self) {
        let late = std::mem::take(&mut *self.late.lock().unwrap());
        for (go, arriving) in late {
            go.send(()).unwrap();
            arriving.await.unwrap();
        }
    }
    fn take(&self, step: Option<Step>) -> Option<Trouble> {
        *self.asked.lock().unwrap() += 1;
        let mut waiting = self.waiting.lock().unwrap();
        let at = waiting.iter().position(|(s, _)| Some(*s) == step)?;
        waiting.remove(at).map(|(_, trouble)| trouble)
    }
}

/// The kind of request, read the same way for Agent37's `instances`, Boat's
/// `sandboxes` and Fly's `machines`.
fn step(method: &Method, uri: &Uri, _: &[u8]) -> Option<Step> {
    let mut rest = uri
        .path()
        .split('/')
        .skip_while(|part| !matches!(*part, "instances" | "sandboxes" | "machines"))
        .skip(1);
    match (method.as_str(), rest.next(), rest.next()) {
        ("POST", None, _) => Some(Step::Create),
        ("GET", None, _) => Some(Step::List),
        ("GET", Some(_), None) => Some(Step::Read),
        ("DELETE", Some(_), None) => Some(Step::Delete),
        ("POST", Some(_), Some("start" | "resume")) => Some(Step::Start),
        ("POST", Some(_), Some("stop")) => Some(Step::Stop),
        _ => None,
    }
}

/// The address of a service that says `body` to everything. It serves for as
/// long as the test's runtime runs.
#[cfg(any(feature = "boat", feature = "fly", feature = "ec2"))]
pub(crate) async fn saying(body: String) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let router = axum::Router::new().fallback(move || async move { body });
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    base
}

/// The layer: a gateway that loses, delays, refuses or garbles.
pub(crate) async fn layer(
    State(trouble): State<Arc<HttpTrouble>>,
    request: Request,
    next: Next,
) -> Response {
    let lost = || (StatusCode::BAD_GATEWAY, "upstream gone").into_response();
    // Read whole before anything is answered: the caller hangs up then.
    let (head, body) = request.into_parts();
    let body = to_bytes(body, 1024 * 1024).await.unwrap();
    let found = (trouble.wire.step)(&head.method, &head.uri, &body);
    let request = Request::from_parts(head, Body::from(body));
    match trouble.take(found) {
        None | Some(Trouble::Nothing) => next.run(request).await,
        Some(Trouble::Slow(by)) => {
            tokio::time::sleep(by).await;
            next.run(request).await
        }
        Some(Trouble::Offline) => lost(),
        Some(Trouble::Refuse) => (trouble.wire.refused)(),
        Some(Trouble::Reject) => (trouble.wire.rejected)(),
        Some(Trouble::AnswerBadly) => {
            next.run(request).await;
            (StatusCode::OK, "{").into_response()
        }
        Some(Trouble::LoseAnswer) => {
            next.run(request).await;
            lost()
        }
        Some(Trouble::Late) => {
            let (go, arrive) = oneshot::channel();
            let arriving = tokio::spawn(async move {
                if arrive.await.is_ok() {
                    next.run(request).await;
                }
            });
            trouble.late.lock().unwrap().push((go, arriving));
            lost()
        }
    }
}
