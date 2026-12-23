//! [`Trouble`] for a fake of a cloud's HTTP service: a layer in front of its
//! routes.
use super::{Step, Trouble};
use axum::{
    body::{to_bytes, Body},
    extract::{Request, State},
    http::{Method, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    Json,
};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};
use tokio::{sync::oneshot, task::JoinHandle};

/// What goes wrong next, and what is still on its way.
#[derive(Default)]
pub(crate) struct HttpTrouble {
    waiting: Mutex<VecDeque<(Step, Trouble)>>,
    late: Mutex<Vec<(oneshot::Sender<()>, JoinHandle<()>)>>,
    asked: Mutex<usize>,
}
impl HttpTrouble {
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

/// The kind of request, read the same way for Agent37's `instances` and
/// Boat's `sandboxes`.
fn step(method: &Method, path: &str) -> Option<Step> {
    let mut rest = path
        .split('/')
        .skip_while(|part| !matches!(*part, "instances" | "sandboxes"))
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

/// The layer: a gateway that loses, delays, refuses or garbles.
pub(crate) async fn layer(
    State(trouble): State<Arc<HttpTrouble>>,
    request: Request,
    next: Next,
) -> Response {
    let lost = || (StatusCode::BAD_GATEWAY, "upstream gone").into_response();
    let in_scope =
        request.uri().path().contains("instances") || request.uri().path().contains("sandboxes");
    let found = step(request.method(), request.uri().path()).filter(|_| in_scope);
    match trouble.take(found) {
        None | Some(Trouble::Nothing) => next.run(request).await,
        Some(Trouble::Slow(by)) => {
            tokio::time::sleep(by).await;
            next.run(request).await
        }
        Some(Trouble::Offline) => lost(),
        Some(Trouble::Refuse) => (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({"error": {"code": "unauthorized", "message": "no"}})),
        )
            .into_response(),
        Some(Trouble::Reject) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": {"code": "invalid_request", "message": "no"}})),
        )
            .into_response(),
        Some(Trouble::AnswerBadly) => {
            next.run(request).await;
            (StatusCode::OK, "{").into_response()
        }
        Some(Trouble::LoseAnswer) => {
            next.run(request).await;
            lost()
        }
        Some(Trouble::Late) => {
            // Read whole before answering: the caller hangs up then.
            let (head, body) = request.into_parts();
            let body = to_bytes(body, 1024 * 1024).await.unwrap();
            let (go, arrive) = oneshot::channel();
            let arriving = tokio::spawn(async move {
                if arrive.await.is_ok() {
                    next.run(Request::from_parts(head, Body::from(body))).await;
                }
            });
            trouble.late.lock().unwrap().push((go, arriving));
            lost()
        }
    }
}
