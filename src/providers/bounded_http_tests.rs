use super::*;
use axum::{http::header::LOCATION, routing::get, Router};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};

/// A service whose `/ten` answers ten bytes and whose `/away` sends the
/// caller to `/ten`, and how often `/ten` was asked.
async fn service() -> (String, Arc<AtomicUsize>) {
    let asked = Arc::new(AtomicUsize::new(0));
    let count = asked.clone();
    let ten = move || {
        count.fetch_add(1, Ordering::SeqCst);
        async { "0123456789" }
    };
    let away = || async { (StatusCode::FOUND, [(LOCATION, "/ten")]) };
    let router = Router::new()
        .route("/ten", get(ten))
        .route("/away", get(away));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (base, asked)
}

#[tokio::test]
async fn an_answer_is_read_only_up_to_its_limit() {
    let (base, _) = service().await;
    let http = client(&base, Duration::from_secs(5)).unwrap();
    let ten = |most| answer(http.get(format!("{base}/ten")), most);
    let whole = Some((StatusCode::OK, b"0123456789".to_vec()));
    assert_eq!(ten(10).await, whole);
    assert_eq!(ten(9).await, None);
}

#[tokio::test]
async fn a_credential_is_not_taken_to_where_a_redirect_leads() {
    let (base, asked) = service().await;
    let http = client(&base, Duration::from_secs(5)).unwrap();
    let away = answer(http.get(format!("{base}/away")), 100).await;
    assert_eq!(away.unwrap().0, StatusCode::FOUND);
    assert_eq!(asked.load(Ordering::SeqCst), 0);
}

#[test]
fn a_credential_is_sent_encrypted_or_stays_on_this_machine() {
    for (url, expected) in [
        ("https://api.example/v1", true),
        ("http://127.0.0.1:8080", true),
        ("http://[::1]:8080", true),
        ("http://localhost:8080", true),
        ("http://api.example", false),
        ("http://10.0.0.1", false),
        ("http://localhost.example", false),
        ("http://127.0.0.1@api.example", false),
        ("https://", false),
        ("https://a b", false),
        ("https://api.example/?key=1", false),
        ("https://someone:else@api.example", false),
        ("ftp://127.0.0.1", false),
        ("api.example", false),
        ("", false),
    ] {
        assert_eq!(private(url, "https://", "http://"), expected, "{url}");
    }
}
