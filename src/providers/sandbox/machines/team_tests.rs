//! An organization's VMs, against a stand-in of its Boat account.
use super::{
    cloud_fake::{FakeBoat, SNAPSHOT},
    *,
};
use crate::{
    domain::machines::{MachineSize, Need, TEMPLATE_LABEL},
    ports::AccessKey,
    providers::{
        sandbox::machines::account::tests::{sandbox, Events},
        NamedSize,
    },
    testing::{held::Held, http_trouble::saying, Step, Trouble},
};
use serde_json::json;
use std::{collections::BTreeSet, sync::Arc};

const TOKEN: &str = "fixture-token";
fn token(token: &str) -> AccessKey {
    AccessKey::new(token).unwrap()
}
async fn start() -> FakeBoat {
    FakeBoat::start_team(token(TOKEN)).await
}

crate::machines_contract!(start().await);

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

    held.set(Some(token(TOKEN)));
    let made = create().await.unwrap();
    boat.take_only(&["another-token"]);
    let refused = machines.prepare(&request).await;
    assert_eq!(refused, Err(MachineError::Unauthorized));
    assert_eq!(create().await, Err(MachineError::Unauthorized));
    let stopped = machines.stop(made.machine(), StopReason::Idle).await;
    assert_eq!(stopped, Err(MachineError::Unauthorized));
    held.set(Some(token("another-token")));
    assert_eq!(create().await.as_ref(), Ok(&made));
    held.set(None);
    assert_eq!(create().await, Err(MachineError::Unauthorized));
}

#[tokio::test]
async fn a_key_replaced_during_a_wait_is_used_for_the_rest_of_it() {
    let held = Held::default();
    held.set(Some(token(TOKEN)));
    let boat = FakeBoat::start_team(held.clone()).await;
    let (machines, request) = (application(&boat), boat.request());
    let made = machines.create(&request, &key()).await.unwrap();
    let id = made.machine().id().unwrap();
    boat.set(id, "state", json!("provisioning"));
    let ready = machines.ready(&request, made.machine(), made.proven());
    // The second request from now is sent once the first is answered.
    let two_more = || async {
        let asked = boat.asked();
        while boat.asked() < asked + 2 {
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
    };
    let replaced = async {
        two_more().await;
        boat.take_only(&[TOKEN, "another-token"]);
        held.set(Some(token("another-token")));
        two_more().await;
        boat.take_only(&["another-token"]);
        two_more().await;
        boat.set(id, "state", json!("ready"));
    };
    assert_eq!(tokio::join!(ready, replaced).0, Ok(()));
}

#[tokio::test]
async fn a_vm_is_asked_for_as_the_team_says() {
    let sizes = vec![NamedSize::new("huge", 32_000, 65_536, (500, 500))];
    let boat = FakeBoat::start_team_as(token(TOKEN), |team| {
        let team = team.with_org("org_1").with_machine_type("large");
        team.with_sizes(sizes)
    })
    .await;
    boat.be("org_1");
    let (machines, request) = (application(&boat), boat.request());
    let made = machines.create(&request, &key()).await.unwrap();
    let id = made.machine().id().unwrap();
    assert_eq!(boat.made_from(id)["type"], "large");
    // Through the receipt, the wake and the stop too.
    machines
        .stop(made.machine(), StopReason::Idle)
        .await
        .unwrap();
    let ready = machines.ready(&request, made.machine(), made.proven());
    assert_eq!(ready.await, Ok(()));

    let size = machines.limits().sizes[0];
    let sized = request.into_builder().size(MachineSize {
        milli_cpus: size.milli_cpus,
        memory_mib: size.memory_mib,
        disk_gib: size.max_disk_gib,
    });
    let another = MachineKey::new("another-size").unwrap();
    let made = machines.create(&sized.build().unwrap(), &another).await;
    let made = made.unwrap();
    assert_eq!(boat.made_from(made.machine().id().unwrap())["type"], "huge");
}

#[tokio::test]
async fn a_snapshot_has_to_be_ready_before_a_vm_is_asked_for() {
    let boat = start().await;
    let machines = application(&boat);
    for (status, expected) in [
        ("saving", Err(MachineError::Provider)),
        ("failed", Err(MachineError::Missing)),
        ("ready", Ok(())),
    ] {
        boat.snapshot_is(status);
        let prepared = machines.prepare(&boat.request()).await;
        assert_eq!(prepared, expected, "{status}");
    }
}

#[tokio::test]
async fn stops_and_deletions_are_recorded() {
    let events = Arc::new(Events::default());
    let kept = events.clone();
    let boat = FakeBoat::start_team_as(token(TOKEN), |mut team| {
        team.events = kept;
        team
    })
    .await;
    let machines = application(&boat);
    let made = machines.create(&boat.request(), &key()).await.unwrap();
    machines
        .stop(made.machine(), StopReason::Idle)
        .await
        .unwrap();
    // Boat lets only the member who made a VM delete it.
    boat.trouble(Step::Delete, Trouble::Refuse);
    let refused = machines.remove(made.machine()).await;
    assert_eq!(refused, Err(MachineError::Unauthorized));
    assert!(events.text().contains("\"unauthorized\""));
    machines.remove(made.machine()).await.unwrap();
    let recorded = events.text();
    for event in [
        "StopRequested",
        "StopAnswered",
        "DeletionRequested",
        "DeletionAnswered",
    ] {
        assert!(recorded.contains(event), "{recorded}");
    }
}

/// WAKE-002 through the whole adapter.
#[tokio::test]
async fn a_vm_that_was_woken_and_is_not_ready_is_stopped_again() {
    let boat = start().await;
    let (machines, request) = (application(&boat), boat.request());
    let made = machines.create(&request, &key()).await.unwrap();
    let id = made.machine().id().unwrap();
    machines
        .stop(made.machine(), StopReason::Idle)
        .await
        .unwrap();
    // The two reads before the wake pass, and the one after it does not.
    boat.trouble(Step::Read, Trouble::Nothing);
    boat.trouble(Step::Read, Trouble::Nothing);
    boat.trouble(Step::Read, Trouble::Offline);
    let ready = machines.ready(&request, made.machine(), made.proven());
    assert_eq!(ready.await, Err(MachineError::Provider));
    assert_eq!(boat.woken_for().len(), 1);
    assert_eq!(boat.state(id), "archived");
}

#[tokio::test]
async fn an_answer_about_another_vm_is_no_answer() {
    let mut other = sandbox();
    other["sandbox"]["id"] = json!("bx_98765432");
    let base = saying(other.to_string()).await;
    let team = BoatTeam::new(token(TOKEN), Arc::new(Events::default()));
    let cloud = BoatCloud::for_team(team.with_base_path(base)).unwrap();
    let request = request(SNAPSHOT, Lifetime::Unlimited);
    let adopted = cloud.adopt(&request, &key(), "bx_23456789").await;
    assert_eq!(adopted, Err(MachineError::Provider));
    for bad in ["", "bx 1", "../bx_23456789"] {
        let adopted = cloud.adopt(&request, &key(), bad).await;
        assert_eq!(adopted, Err(MachineError::InvalidInput), "{bad}");
    }
}

#[tokio::test]
async fn a_request_boat_would_not_take_is_refused_before_it_is_sent() {
    let boat = start().await;
    let machines = application(&boat);
    let day = std::time::Duration::from_secs(24 * 60 * 60);
    let long = |count: usize, length: usize| -> BTreeMap<_, _> {
        let many = (0..count).map(|n| (format!("V{n}"), "x".repeat(length)));
        many.collect()
    };
    let asked = |template: &str, days: u32, variables: BTreeMap<String, String>, secret| {
        let secrets = if secret {
            variables.keys().cloned().collect()
        } else {
            BTreeSet::new()
        };
        request(template, Lifetime::Hard(day * days))
            .into_builder()
            .variables(variables)
            .secrets(secrets)
            .build()
            .unwrap()
    };
    for (request, expected) in [
        (asked(SNAPSHOT, 30, long(1, 8), false), Ok(())),
        (
            asked(SNAPSHOT, 31, long(1, 8), false),
            Err(MachineError::InvalidInput),
        ),
        (
            asked(SNAPSHOT, 1, long(20, 4_000), false),
            Err(MachineError::InvalidInput),
        ),
        (asked(SNAPSHOT, 1, long(20, 4_000), true), Ok(())),
        (
            asked(SNAPSHOT, 1, long(64, 4_096), true),
            Err(MachineError::InvalidInput),
        ),
        (
            asked("a/b", 1, long(1, 8), false),
            Err(MachineError::InvalidInput),
        ),
        (
            asked("not-saved", 1, long(1, 8), false),
            Err(MachineError::Missing),
        ),
    ] {
        assert_eq!(machines.prepare(&request).await, expected);
    }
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
        // The file with its secrets was not written.
        (
            "setupStatus",
            json!("failed"),
            Ok(Some(RefusalCause::Failed)),
        ),
        ("setupStatus", json!("completed"), Ok(None)),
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

    let identity = made.proven().identity().to_owned();
    for foreign in [
        Proven::new("boat:a:b:1:agents".into(), None).unwrap(),
        Proven::new(identity, Some("sha256:b".into())).unwrap(),
    ] {
        let ready = machines.ready(&request, made.machine(), &foreign).await;
        assert_eq!(ready, Err(MachineError::InvalidInput));
    }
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
        (403, "plan_required", MachineError::Funds),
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

/// A plan that does not allow a wake says nothing against the credential.
#[tokio::test]
async fn a_refused_wake_says_why() {
    let boat = start().await;
    let machines = application(&boat);
    let made = machines.create(&boat.request(), &key()).await.unwrap();
    for (status, code, expected) in [
        (403, "plan_required", MachineError::Funds),
        (402, "billing_required", MachineError::Funds),
        (403, "forbidden", MachineError::Unauthorized),
        (400, "invalid_request", MachineError::Provider),
        (503, "out_of_capacity", MachineError::Provider),
    ] {
        let stopped = machines.stop(made.machine(), StopReason::Idle).await;
        assert_eq!(stopped, Ok(()));
        boat.refuse_next(status, code);
        let request = boat.request();
        let ready = machines.ready(&request, made.machine(), made.proven());
        assert_eq!(ready.await, Err(expected), "{status} {code}");
    }
}

#[test]
fn a_team_is_refused_what_boat_could_not_take() {
    let team = || BoatTeam::new(token(TOKEN), Arc::new(Events::default()));
    for bad in [
        team().with_base_path("not an address"),
        team().with_machine_type(""),
        team().with_secret_file("relative/path"),
        team().with_secret_file("/etc/env"),
        team().with_secret_file("/tmp/"),
        team().with_secret_file("/tmp/../etc/env"),
        team().with_secret_file("/tmp/nul\0"),
    ] {
        assert_eq!(
            BoatCloud::for_team(bad).err(),
            Some(MachineError::InvalidInput)
        );
    }
    assert!(BoatCloud::for_team(team().with_org("org_1")).is_ok());
}
