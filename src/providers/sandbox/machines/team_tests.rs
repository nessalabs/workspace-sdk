//! An organization's VMs, against a stand-in of its Boat account.
use super::{
    cloud_fake::{FakeBoat, SNAPSHOT},
    *,
};
use crate::{
    domain::machines::{Need, TEMPLATE_LABEL},
    ports::{AccessKey, IAccessKey},
    providers::sandbox::machines::account::tests::Events,
};
use serde_json::json;
use std::{
    collections::BTreeSet,
    sync::{Arc, Mutex},
};

const TOKEN: &str = "fixture-token";
fn token(token: &str) -> AccessKey {
    AccessKey::new(token).unwrap()
}
async fn start() -> FakeBoat {
    FakeBoat::start_team(token(TOKEN)).await
}

crate::machines_contract!(start().await);

/// What the application holds now, or nothing.
#[derive(Clone, Default)]
struct Held(Arc<Mutex<Option<AccessKey>>>);
#[async_trait]
impl IAccessKey for Held {
    async fn key(&self) -> Result<AccessKey, MachineError> {
        let held = self.0.lock().unwrap().clone();
        held.ok_or(MachineError::Unauthorized)
    }
}

#[tokio::test]
async fn a_replaced_key_is_used_at_once_and_one_taken_away_is_not_used_again() {
    let held = Held::default();
    let boat = FakeBoat::start_team(held.clone()).await;
    let machines = application(&boat);
    let asked = boat.asked();
    let (request, key) = (boat.request(), key());
    let create = || machines.create(&request, &key);
    let none = machines.prepare(&request).await;
    assert_eq!(none, Err(MachineError::Unauthorized));
    assert_eq!(boat.asked(), asked, "Boat was asked without a key");

    *held.0.lock().unwrap() = Some(token(TOKEN));
    let made = create().await.unwrap();
    boat.rotate("another-token");
    assert!(create().await.is_err());
    *held.0.lock().unwrap() = Some(token("another-token"));
    assert_eq!(create().await.as_ref(), Ok(&made));
    *held.0.lock().unwrap() = None;
    assert_eq!(create().await, Err(MachineError::Unauthorized));
}

#[tokio::test]
async fn a_vm_gets_no_logins_and_only_what_was_asked_for() {
    let boat = start().await;
    // Longer than the names Boat takes.
    let long = MachineKey::new("k".repeat(128)).unwrap();
    let plain = boat.request();
    let variables = BTreeMap::from([
        ("PLAIN".to_owned(), "1".to_owned()),
        ("TOKEN".to_owned(), "it's\na 'secret'".to_owned()),
    ]);
    let request = plain
        .into_builder()
        .variables(variables)
        .secrets(BTreeSet::from(["TOKEN".into()]))
        .build()
        .unwrap();
    let made = application(&boat).create(&request, &long).await.unwrap();
    let body = boat.made_from(made.machine().id().unwrap());
    let expected = json!({
        "from": SNAPSHOT, "type": "default", "ttlSeconds": 3600, "noEnv": true,
        "snapshots": true, "name": "k".repeat(120), "env": {"PLAIN": "1"},
        "labels": {KEY_LABEL: long.as_str(), TEMPLATE_LABEL: SNAPSHOT},
        "files": [{"path": "/home/user/.boot/env",
            "content": "export TOKEN='it'\\''s\na '\\''secret'\\'''\n"}],
    });
    assert_eq!(body, expected);
    assert_eq!(made.proven().identity(), format!("boat-team:{SNAPSHOT}"));
}

#[tokio::test]
async fn a_secret_needs_a_file_to_be_kept_in() {
    let events = Arc::new(Events::default());
    let cloud = BoatCloud::for_team(BoatTeam::new(token(TOKEN), events)).unwrap();
    let machines = CloudMachines::builder(cloud, MemoryRetiredKeys::default())
        .build()
        .unwrap();
    let secret = request(SNAPSHOT, Lifetime::Unlimited)
        .into_builder()
        .secrets(BTreeSet::from(["WORKSPACE".into()]))
        .build()
        .unwrap();
    let refused = machines.prepare(&secret).await;
    assert_eq!(refused, Err(MachineError::NotOffered(Need::Secrets)));
}

#[tokio::test]
async fn a_found_vm_is_judged_by_its_own_receipt() {
    let labels = |template: &str| json!({KEY_LABEL: key().as_str(), TEMPLATE_LABEL: template});
    let unlabelled = json!({KEY_LABEL: key().as_str()});
    for (field, value, expected) in [
        ("state", json!("error"), Ok(Some(RefusalCause::Failed))),
        ("state", json!("provisioning"), Ok(None)),
        (
            "labels",
            labels("other"),
            Ok(Some(RefusalCause::WrongImage)),
        ),
        ("labels", unlabelled, Ok(Some(RefusalCause::WrongImage))),
        (
            "wipePendingUntilRestart",
            json!(true),
            Ok(Some(RefusalCause::Pending)),
        ),
        // Longer than asked, without a limit, and shorter.
        (
            "ttlSeconds",
            json!(3601),
            Ok(Some(RefusalCause::LifetimeNotEnforced)),
        ),
        (
            "ttlSeconds",
            json!(null),
            Ok(Some(RefusalCause::LifetimeNotEnforced)),
        ),
        ("ttlSeconds", json!(60), Ok(None)),
        ("state", json!(7), Err(MachineError::Provider)),
    ] {
        let boat = start().await;
        let machines = application(&boat);
        let id = boat.plant(Some(&key()));
        boat.set(&id, field, value.clone());
        let made = machines.create(&boat.request(), &key()).await;
        let judged = made.map(|made| made.refusal().map(|refused| refused.cause));
        assert_eq!(judged, expected, "{field} {value}");
    }
}

#[tokio::test]
async fn a_vm_is_woken_with_its_limit_and_judged_again() {
    let boat = start().await;
    let (machines, request) = (application(&boat), boat.request());
    let made = machines.create(&request, &key()).await.unwrap();
    let id = made.machine().id().unwrap();
    machines
        .stop(made.machine(), StopReason::Idle)
        .await
        .unwrap();
    // Neither says anything while the VM rests.
    boat.set(id, "ttlSeconds", json!(null));
    boat.set(id, "wipePendingUntilRestart", json!(true));
    let ready = machines.ready(&request, made.machine(), made.proven());
    assert_eq!(ready.await, Ok(()));
    assert_eq!(boat.woken_for(), [json!(3600)]);

    boat.set(id, "ttlSeconds", json!(null));
    let ready = machines.ready(&request, made.machine(), made.proven());
    let Err(MachineError::AdmissionRejected(refused)) = ready.await else {
        panic!("it may run for ever");
    };
    assert_eq!(refused.cause, RefusalCause::LifetimeNotEnforced);
    boat.set(id, "ttlSeconds", json!(3600));

    let foreign = Proven::new("boat:a:b:1:agents".into(), None).unwrap();
    let ready = machines.ready(&request, made.machine(), &foreign).await;
    assert_eq!(ready, Err(MachineError::InvalidInput));
}

#[tokio::test]
async fn a_refused_creation_says_why_and_an_unsure_one_does_not() {
    let boat = start().await;
    let machines = application(&boat);
    for (index, (status, code, expected)) in [
        (400, "invalid_request", MachineError::InvalidInput),
        (401, "unauthorized", MachineError::Unauthorized),
        (403, "forbidden", MachineError::Unauthorized),
        (403, "machine_class_plan_required", MachineError::Funds),
        (402, "billing_required", MachineError::Funds),
        (429, "member_limit_reached", MachineError::Funds),
        (429, "rate_limited", MachineError::Provider),
        (503, "out_of_capacity", MachineError::Provider),
        (404, "snapshot_not_found", MachineError::Missing),
        (
            409,
            "idempotency_in_progress",
            MachineError::ProvisioningUncertain,
        ),
        (
            409,
            "idempotency_key_reused",
            MachineError::ProvisioningUncertain,
        ),
        (500, "internal", MachineError::ProvisioningUncertain),
        (503, "unavailable", MachineError::ProvisioningUncertain),
    ]
    .into_iter()
    .enumerate()
    {
        boat.refuse_next(status, code);
        let key = MachineKey::new(format!("refused-{index}")).unwrap();
        let refused = machines.create(&boat.request(), &key).await;
        assert_eq!(refused, Err(expected), "{status} {code}");
        assert!(machines.create(&boat.request(), &key).await.is_ok());
    }
}

#[test]
fn a_team_is_refused_what_boat_could_not_take() {
    let team = || BoatTeam::new(token(TOKEN), Arc::new(Events::default()));
    for bad in [
        team().with_base_path("not an address"),
        team().with_machine_type(""),
        team().with_secret_file("relative/path"),
        team().with_secret_file("/nul\0"),
    ] {
        assert_eq!(
            BoatCloud::for_team(bad).err(),
            Some(MachineError::InvalidInput)
        );
    }
    assert!(BoatCloud::for_team(team().with_org("org_1")).is_ok());
}
