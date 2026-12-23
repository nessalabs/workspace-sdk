use super::{
    super::{
        environment::EnvironmentIdentity,
        person::{identity, proven, Person, FAILED},
    },
    *,
};
use crate::{
    domain::machines::MachineRef,
    ports::IMachines,
    providers::CloudMachines,
    testing::{IContractCloud, MemoryRetiredKeys},
};
use cloud_fake::FakeBoat;
use std::{collections::BTreeMap, time::Duration};

#[path = "cloud_fake.rs"]
mod cloud_fake;
#[path = "team_tests.rs"]
mod team;

fn request(template: &str, lifetime: Lifetime) -> MachineRequest {
    MachineRequest::builder(template, lifetime)
        .variables(BTreeMap::from([(
            "WORKSPACE".into(),
            "fixture-workspace".into(),
        )]))
        .build()
        .unwrap()
}

crate::machines_contract!(FakeBoat::start().await);

fn application(boat: &FakeBoat) -> CloudMachines {
    CloudMachines::builder(boat.cloud(), MemoryRetiredKeys::default())
        .build()
        .unwrap()
}
fn key() -> MachineKey {
    MachineKey::new("boat-fixture-key").unwrap()
}

#[tokio::test]
async fn a_vm_is_found_by_its_label_after_boat_forgot_the_key() {
    let boat = FakeBoat::start().await;
    let machines = application(&boat);
    let made = machines.create(&boat.request(), &key()).await.unwrap();
    boat.forget_keys();
    assert_eq!(machines.create(&boat.request(), &key()).await, Ok(made));
    assert_eq!(boat.billed().len(), 1);
}

#[tokio::test]
async fn a_replayed_answer_that_names_a_deleted_vm_hands_out_nothing() {
    let boat = FakeBoat::start().await;
    let request = boat.request();
    let made = application(&boat).create(&request, &key()).await.unwrap();
    application(&boat).remove(made.machine()).await.unwrap();
    // Another application's record does not know the key was given up, and
    // Boat still answers it with the VM it deleted.
    let replayed = application(&boat).create(&request, &key()).await;
    assert_eq!(replayed, Err(MachineError::ProvisioningUncertain));
    assert_eq!(boat.billed(), []);
}

#[tokio::test]
async fn a_found_vm_gets_the_checks_a_new_one_does() {
    for (field, value, expected) in [
        (
            "state",
            "provisioning",
            Err(MachineError::ProvisioningUncertain),
        ),
        ("state", "error", Ok(RefusalCause::Failed)),
        ("environment", "another", Ok(RefusalCause::WrongImage)),
        // It could not be judged, so it is not refused either.
        ("access", "shared", Err(MachineError::Provider)),
    ] {
        let boat = FakeBoat::start().await;
        let id = boat.plant(Some(&key()));
        boat.set(&id, field, value.into());
        let made = application(&boat).create(&boat.request(), &key()).await;
        let judged = made.map(|made| {
            assert_eq!(made.machine().id(), Some(id.as_str()));
            made.refusal().unwrap().cause
        });
        assert_eq!(judged, expected, "{field} {value}");
        assert_eq!(boat.billed().len(), 1);
    }
}

/// Boat ends a pending wipe only when the VM restarts.
#[tokio::test]
async fn a_vm_with_a_wipe_pending_passes_once_it_was_stopped() {
    let boat = FakeBoat::start().await;
    let (machines, request) = (application(&boat), boat.request());
    let id = boat.plant(Some(&key()));
    boat.set(&id, "wipePendingUntilRestart", true.into());
    let running = machines.create(&request, &key()).await.unwrap();
    assert_eq!(running.refusal().unwrap().cause, RefusalCause::Pending);
    let reason = StopReason::NotAdmitted;
    machines.stop(running.machine(), reason).await.unwrap();
    let made = machines.create(&request, &key()).await.unwrap();
    assert_eq!(made.refusal(), None);
    machines
        .ready(&request, made.machine(), made.proven())
        .await
        .unwrap();

    // A receipt that makes no sense never reads as a changed machine.
    boat.set(&id, "access", "shared".into());
    let ready = machines.ready(&request, made.machine(), made.proven());
    assert_eq!(ready.await, Err(MachineError::Provider));
    boat.set(&id, "access", "owner".into());

    // A wipe never ends on a VM that failed.
    boat.set(&id, "state", "error".into());
    boat.set(&id, "wipePendingUntilRestart", true.into());
    let failed = machines.create(&request, &key()).await.unwrap();
    assert_eq!(failed.refusal().unwrap().cause, RefusalCause::Failed);
    let ready = machines.ready(&request, made.machine(), made.proven());
    let refused = MachineError::AdmissionRejected(FAILED);
    assert_eq!(ready.await, Err(refused));
    // Nor does its receipt have to make sense.
    boat.set(&id, "wipePendingUntilRestart", false.into());
    boat.set(&id, "setupError", "boom".into());
    let failed = machines.create(&request, &key()).await.unwrap();
    assert_eq!(failed.refusal(), Some(&FAILED));
    let ready = machines.ready(&request, made.machine(), made.proven());
    let refused = MachineError::AdmissionRejected(FAILED);
    assert_eq!(ready.await, Err(refused));
    boat.set(&id, "setupError", serde_json::Value::Null);

    // The restart makes the checks the wipe came before.
    boat.set(&id, "state", "archived".into());
    boat.set(&id, "wipePendingUntilRestart", true.into());
    boat.set(&id, "environment", "another".into());
    let made = machines.create(&request, &key()).await.unwrap();
    let ready = machines.ready(&request, made.machine(), made.proven());
    let Err(MachineError::AdmissionRejected(refused)) = ready.await else {
        panic!("it was made ready");
    };
    assert_eq!(refused.cause, RefusalCause::WrongImage);
}

/// What is wrong with the account is not held against the VM.
#[tokio::test]
async fn an_account_whose_environment_cannot_be_used_refuses_no_vm() {
    let boat = FakeBoat::start().await;
    let (machines, request) = (application(&boat), boat.request());
    let made = machines.create(&request, &key()).await.unwrap();
    boat.change_environment("passSecrets", true.into());
    let unusable = MachineError::EnvironmentUnavailable;
    let created = machines.create(&request, &key()).await;
    assert_eq!(created, Err(unusable.clone()));
    let ready = machines.ready(&request, made.machine(), made.proven());
    assert_eq!(ready.await, Err(unusable));
}

#[tokio::test]
async fn every_boat_state_has_one_meaning() {
    let boat = FakeBoat::start().await;
    let id = boat.plant(Some(&key()));
    let machines = application(&boat);
    for (state, expected) in [
        ("init", MachineState::Starting),
        ("cloning", MachineState::Starting),
        ("something_new", MachineState::Starting),
        ("ready", MachineState::Running),
        ("idle", MachineState::Running),
        ("running", MachineState::Running),
        ("archiving", MachineState::Stopping),
        ("archived", MachineState::Stopped),
        ("error", MachineState::Failed),
        ("cancelled", MachineState::Failed),
    ] {
        boat.set(&id, "state", state.into());
        let view = machines.state(&MachineRef::new(key())).await;
        assert_eq!(view.unwrap().unwrap().state, expected, "{state}");
    }
}

#[test]
fn a_boat_proof_names_its_environment_exactly_and_nothing_else_is_boats() {
    let expected = EnvironmentIdentity::new(
        "11111111-1111-4111-8111-111111111111".into(),
        "agents".into(),
        "22222222-2222-4222-8222-222222222222".into(),
        2,
    )
    .unwrap();
    let proof = proven(&expected).unwrap();
    assert_eq!(identity(&proof).unwrap(), expected);
    for foreign in [
        Proven::new("agent37:t@1#1".into(), Some("sha256:a".into())).unwrap(),
        Proven::new(format!("{}:extra", proof.identity()), None).unwrap(),
        Proven::new(proof.identity().into(), Some("sha256:a".into())).unwrap(),
        Proven::new("boat:not-a-uuid:x:1:agents".into(), None).unwrap(),
    ] {
        assert_eq!(
            identity(&foreign),
            Err(MachineError::InvalidInput),
            "{foreign:?}"
        );
    }
}

#[test]
fn a_lifetime_is_carried_in_whole_seconds_rounded_up() {
    let person = person();
    let spec = |lifetime| person.spec(&request("bsh_fixture", lifetime));
    assert_eq!(spec(Lifetime::Unlimited).unwrap().lifetime(), None);
    assert_eq!(
        spec(Lifetime::Hard(Duration::from_millis(1500)))
            .unwrap()
            .lifetime(),
        Some(2)
    );
    for too_long in [Duration::from_secs(u64::from(u32::MAX) + 1), Duration::MAX] {
        assert_eq!(
            spec(Lifetime::Hard(too_long)),
            Err(MachineError::InvalidInput)
        );
    }
    assert_eq!(
        spec(Lifetime::Idle(Duration::from_secs(600))),
        Err(MachineError::InvalidInput)
    );
}

fn person() -> Person {
    let config = sandbox_client::ClientConfig::new("fixture-token").unwrap();
    let machines = BoatMachines::for_account(
        sandbox_client::Api::new(config).unwrap(),
        std::sync::Arc::new(NoEvents),
    )
    .unwrap();
    Person::new(machines, "agents".into(), "small".into()).unwrap()
}
struct NoEvents;
impl super::super::IMachineEvents for NoEvents {
    fn record(&self, _: super::super::MachineEvent) {}
}

#[test]
fn a_cloud_is_refused_an_environment_or_size_boat_could_not_take() {
    let person = person();
    assert!(BoatCloud::new(person.machines().clone(), "two words", "small").is_err());
    assert!(BoatCloud::new(person.machines().clone(), "agents", "").is_err());
}
