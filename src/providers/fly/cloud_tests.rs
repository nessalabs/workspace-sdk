use super::*;
use crate::{
    domain::machines::{MachineRef, MachineSize, Removal},
    ports::{AccessKey, IMachines},
    providers::CloudMachines,
    testing::{held::Held, http_trouble::saying, IContractCloud, MemoryRetiredKeys, Step, Trouble},
};
use cloud_fake::{image as made_from, FakeFly, DIGEST, TOKEN};
use serde_json::json;

#[path = "cloud_fake.rs"]
mod cloud_fake;

crate::machines_contract!(FakeFly::start().await);

fn application(cloud: FlyCloud) -> CloudMachines {
    CloudMachines::builder(cloud, MemoryRetiredKeys::default())
        .build()
        .unwrap()
}
fn key() -> MachineKey {
    MachineKey::new("fly-fixture-key").unwrap()
}

#[tokio::test]
async fn a_machine_is_made_from_the_exact_image_with_its_key_as_its_name() {
    let fly = FakeFly::start().await;
    let machines = application(fly.cloud());
    let made = machines.create(&fly.request(), &key()).await.unwrap();
    let image = made_from("sandbox");
    assert_eq!(made.proven().identity(), format!("fly:{image}"));
    assert_eq!(made.proven().digest(), Some(DIGEST));
    let machine = fly.machine(made.machine().id().unwrap());
    assert_eq!(machine["name"], name(&key()));
    let expected = json!({"cpu_kind": "shared", "cpus": 1, "memory_mb": 1024});
    assert_eq!(machine["config"]["guest"], expected);
}

#[tokio::test]
async fn a_machine_is_made_as_its_config_says() {
    let fly = FakeFly::start().await;
    let config = fly.config("team-machines").with_region("ams").unwrap();
    let size = MachineSize {
        milli_cpus: 2_000,
        memory_mib: 4_096,
        disk_gib: 12,
    };
    let cloud = FlyCloud::new(config.with_size(size).unwrap()).unwrap();
    assert_eq!(cloud.limits().network, NetworkControl::InsideOnly);
    let made = application(cloud).create(&fly.request(), &key()).await;
    let machine = fly.machine(made.unwrap().machine().id().unwrap());
    assert_eq!(machine["region"], "ams");
    let expected = json!({"cpu_kind": "shared", "cpus": 2, "memory_mb": 4096});
    assert_eq!(machine["config"]["guest"], expected);
    assert_eq!(machine["config"]["rootfs"]["size_gb"], 12);
}

#[tokio::test]
async fn an_answer_that_makes_no_sense_is_no_answer() {
    let fly = FakeFly::start().await;
    let id = fly.plant(Some(&key()));
    let other = fly.machine(&fly.plant(None)).to_string();
    for answer in [other, "[]".into(), "{}".into()] {
        let config = fly.config("team-machines");
        let config = config.with_api_base(&saying(answer.clone()).await).unwrap();
        let read = FlyCloud::new(config).unwrap().read(&id).await;
        assert_eq!(read, Err(MachineError::Provider), "{answer}");
    }
    // A list is longer than any other answer.
    let mut long = fly.machine(&id);
    long["config"]["env"] = json!({"LONG": "x".repeat(5 * 1024 * 1024)});
    let base = saying(json!([long]).to_string()).await;
    let config = fly.config("team-machines").with_api_base(&base).unwrap();
    let listed = FlyCloud::new(config).unwrap().list().await;
    assert_eq!(listed.unwrap().len(), 1);

    let (cloud, asked) = (fly.cloud(), fly.asked());
    for bad in ["", "..", "a/b", "UPPER"] {
        let invalid = MachineError::InvalidInput;
        assert_eq!(cloud.read(bad).await, Err(invalid.clone()), "{bad}");
        assert_eq!(cloud.delete(bad).await, Err(invalid), "{bad}");
    }
    assert_eq!(fly.asked(), asked, "Fly was asked about no machine");
}

/// Fly leaves out what a machine was made with while it cannot reach its host.
#[tokio::test]
async fn a_machine_on_a_lost_host_is_neither_gone_nor_someone_elses() {
    for labelled in [true, false] {
        let fly = FakeFly::start().await;
        let (machines, request) = (application(fly.cloud()), fly.request());
        let made = machines.create(&request, &key()).await.unwrap();
        fly.lose_host(made.machine().id().unwrap(), labelled);
        let unknown = || MachineError::Provider;
        let again = machines.create(&request, &key()).await;
        assert_eq!(again, Err(unknown()));
        let ready = machines.ready(&request, made.machine(), made.proven());
        assert_eq!(ready.await, Err(unknown()));
        let by_key = MachineRef::new(key());
        // Its name says whose it is, and nobody else's machine is hidden.
        let found = machines.state(&by_key).await.unwrap().unwrap();
        assert_eq!(found.state, MachineState::Running);
        let another = MachineRef::new(MachineKey::new("another-machine").unwrap());
        assert_eq!(machines.state(&another).await, Ok(None));
        let state = machines.state(made.machine()).await;
        if labelled {
            assert_eq!(state.unwrap().unwrap().state, MachineState::Running);
            assert_eq!(machines.remove(&by_key).await, Ok(Removal::Removed));
            assert_eq!(fly.billed(), []);
        } else {
            assert_eq!(state, Err(unknown()));
            assert!(fly.cloud().list().await.is_err());
            // Whether the saved id is this key's stays unknown, so the
            // answer is not that all of them are gone.
            assert_eq!(machines.remove(made.machine()).await, Err(unknown()));
            assert_eq!(fly.billed(), []);
        }
    }
}

#[tokio::test]
async fn a_replaced_key_is_used_at_once_and_one_taken_away_is_not_used_again() {
    let fly = FakeFly::start().await;
    let held = Held::default();
    let config = fly.config_with("team-machines", held.clone());
    let cloud = FlyCloud::new(config).unwrap();
    assert_eq!(cloud.list().await, Err(MachineError::Unauthorized));
    assert_eq!(fly.asked(), 0, "Fly was asked without a key");
    for token in [TOKEN, "another-token"] {
        fly.take_only(token);
        assert_eq!(cloud.list().await, Err(MachineError::Unauthorized));
        held.set(Some(AccessKey::new(token).unwrap()));
        assert_eq!(cloud.list().await, Ok(vec![]));
    }
    held.set(None);
    assert_eq!(cloud.list().await, Err(MachineError::Unauthorized));
}

/// One being deleted is not there to be used, and one that is gone needs no
/// second deletion.
#[tokio::test]
async fn a_machine_being_deleted_is_never_ready() {
    let fly = FakeFly::start().await;
    let (cloud, request) = (fly.cloud(), fly.request());
    let id = fly.plant(Some(&key()));
    let proof = proven(request.template()).unwrap();
    for state in ["destroying", "destroyed"] {
        fly.set(&id, "/state", json!(state));
        let ready = cloud.ready(&request, &id, &proof).await;
        assert_eq!(ready, Err(MachineError::Missing), "{state}");
    }
    assert_eq!(cloud.delete(&id).await, Ok(()));
    assert_eq!(cloud.delete(&id).await, Ok(()));
}

/// The name alone keeps two attempts from making two, however late the
/// metadata shows.
#[tokio::test]
async fn a_name_that_is_taken_is_uncertain_and_not_a_refusal() {
    let fly = FakeFly::start().await;
    let machines = application(fly.cloud());
    let made = machines.create(&fly.request(), &key()).await.unwrap();
    let id = made.machine().id().unwrap();
    let metadata = fly.machine(id)["config"]["metadata"].clone();
    fly.set(id, "/config/metadata", json!({}));
    let again = machines.create(&fly.request(), &key()).await;
    assert_eq!(again, Err(MachineError::ProvisioningUncertain));
    fly.set(id, "/config/metadata", metadata);
    assert_eq!(machines.create(&fly.request(), &key()).await, Ok(made));
    assert_eq!(fly.billed().len(), 1);
}

#[tokio::test]
async fn every_fly_state_has_one_meaning() {
    let fly = FakeFly::start().await;
    let id = fly.plant(Some(&key()));
    let machines = application(fly.cloud());
    for (state, expected) in [
        ("created", Some(MachineState::Starting)),
        ("starting", Some(MachineState::Starting)),
        ("replacing", Some(MachineState::Starting)),
        ("something_new", Some(MachineState::Starting)),
        ("started", Some(MachineState::Running)),
        ("stopping", Some(MachineState::Stopping)),
        ("suspending", Some(MachineState::Stopping)),
        ("stopped", Some(MachineState::Stopped)),
        ("suspended", Some(MachineState::Stopped)),
        ("archived", Some(MachineState::Stopped)),
        ("failed", Some(MachineState::Failed)),
        ("destroying", Some(MachineState::Removing)),
        ("destroyed", None),
    ] {
        fly.set(&id, "/state", json!(state));
        for machine in [MachineRef::new(key()), MachineRef::new(key()).with_id(&id)] {
            let view = machines.state(&machine).await.unwrap();
            assert_eq!(view.map(|view| view.state), expected, "{state}");
        }
    }
    fly.set(&id, "/state", json!("destroying"));
    let machine = MachineRef::new(key());
    assert_eq!(machines.remove(&machine).await, Ok(Removal::Pending));
}

#[tokio::test]
async fn a_machine_is_judged_by_what_it_runs_and_never_by_a_missing_answer() {
    let fly = FakeFly::start().await;
    let (machines, request) = (application(fly.cloud()), fly.request());
    let made = machines.create(&request, &key()).await.unwrap();
    let id = made.machine().id().unwrap();

    fly.set(id, "/config/image", json!(null));
    let created = machines.create(&request, &key()).await;
    assert_eq!(created, Err(MachineError::Provider));
    let ready = machines.ready(&request, made.machine(), made.proven());
    assert_eq!(ready.await, Err(MachineError::Provider));

    let (wrong, changed) = (RefusalCause::WrongImage, RefusalCause::Changed);
    let failed = RefusalCause::Failed;
    for (path, value, found, then) in [
        ("/config/image", made_from("other"), wrong, changed),
        ("/state", "failed".into(), failed, failed),
    ] {
        fly.set(id, "/config/image", json!(made_from("sandbox")));
        fly.set(id, path, json!(value));
        let judged = machines.create(&request, &key()).await.unwrap();
        assert_eq!(judged.refusal().unwrap().cause, found);
        let ready = machines.ready(&request, made.machine(), made.proven());
        let Err(MachineError::AdmissionRejected(refused)) = ready.await else {
            panic!("it was made ready");
        };
        assert_eq!(refused.cause, then);
    }
}

/// WAKE-002 through the whole adapter.
#[tokio::test]
async fn a_machine_that_was_woken_and_is_not_ready_is_stopped_again() {
    let fly = FakeFly::start().await;
    let machines = application(fly.cloud());
    let made = machines.create(&fly.request(), &key()).await.unwrap();
    let id = made.machine().id().unwrap();
    let reason = StopReason::Idle;
    machines.stop(made.machine(), reason).await.unwrap();
    // The two reads before the wake pass, and the one after it does not.
    fly.trouble(Step::Read, Trouble::Nothing);
    fly.trouble(Step::Read, Trouble::Nothing);
    fly.trouble(Step::Read, Trouble::Offline);
    let request = fly.request();
    let ready = machines.ready(&request, made.machine(), made.proven());
    assert_eq!(ready.await, Err(MachineError::Provider));
    assert_eq!(fly.machine(id)["state"], "stopped");
}

#[tokio::test]
async fn a_refused_creation_says_why_and_an_unsure_one_does_not() {
    let fly = FakeFly::start().await;
    let machines = application(fly.cloud());
    for (status, expected) in [
        (400, MachineError::InvalidInput),
        (401, MachineError::Unauthorized),
        (403, MachineError::Unauthorized),
        (402, MachineError::Funds),
        (404, MachineError::Provider),
        (429, MachineError::Provider),
        (408, MachineError::ProvisioningUncertain),
        (409, MachineError::ProvisioningUncertain),
        (422, MachineError::ProvisioningUncertain),
        (500, MachineError::ProvisioningUncertain),
        (503, MachineError::ProvisioningUncertain),
    ] {
        fly.refuse_next(status);
        let refused = machines.create(&fly.request(), &key()).await;
        assert_eq!(refused, Err(expected), "{status}");
    }
    assert!(machines.create(&fly.request(), &key()).await.is_ok());
}

#[tokio::test]
async fn a_refused_wake_says_why() {
    let fly = FakeFly::start().await;
    let machines = application(fly.cloud());
    let made = machines.create(&fly.request(), &key()).await.unwrap();
    let request = fly.request();
    for (status, expected) in [
        (402, MachineError::Funds),
        (403, MachineError::Unauthorized),
        (422, MachineError::Provider),
    ] {
        let stopped = machines.stop(made.machine(), StopReason::Idle).await;
        assert_eq!(stopped, Ok(()));
        fly.refuse_next(status);
        let ready = machines.ready(&request, made.machine(), made.proven());
        assert_eq!(ready.await, Err(expected), "{status}");
    }
}

#[tokio::test]
async fn an_app_that_is_not_there_is_told_before_a_machine_is_asked_for() {
    let fly = FakeFly::start().await;
    let machines = application(FlyCloud::new(fly.config("another-app")).unwrap());
    let prepared = machines.prepare(&fly.request()).await;
    assert_eq!(prepared, Err(MachineError::EnvironmentUnavailable));

    // An image that could change under its name is not one.
    let asked = fly.asked();
    let lifetime = crate::domain::machines::Lifetime::Unlimited;
    let loose = MachineRequest::builder("registry.fly.io/a:latest", lifetime);
    let loose = loose.build().unwrap();
    let prepared = application(fly.cloud()).prepare(&loose).await;
    assert_eq!(prepared, Err(MachineError::InvalidInput));
    assert_eq!(fly.asked(), asked);
}

#[test]
fn an_image_is_named_by_its_digest_and_no_other_proof_is_flys() {
    let good = made_from("sandbox");
    assert_eq!(image(&proven(&good).unwrap()), Ok(good.as_str()));
    let short = &good[..good.len() - 1];
    let upper = good.replace("aaaa", "AAAA");
    for bad in ["registry.fly.io/a:latest", DIGEST, "@", short, &upper] {
        assert_eq!(proven(bad), Err(MachineError::InvalidInput), "{bad}");
    }
    let other = |digest: Option<String>| Proven::new(format!("fly:{good}"), digest).unwrap();
    for foreign in [
        Proven::new("boat:a:b:1:agents".into(), None).unwrap(),
        other(None),
        other(Some("sha256:b".into())),
    ] {
        assert_eq!(image(&foreign), Err(MachineError::InvalidInput));
    }
}

#[test]
fn a_name_is_one_keys_and_one_fly_takes() {
    let (short, long) = (
        name(&key()),
        name(&MachineKey::new("k".repeat(128)).unwrap()),
    );
    assert!(plain(&short) && plain(&long));
    assert_ne!(short, long);
    assert_ne!(short, name(&MachineKey::new("Fly-fixture-key").unwrap()));
}

#[test]
fn a_config_is_refused_what_fly_could_not_have() {
    let config = || FlyConfig::new("app", AccessKey::new("t").unwrap()).unwrap();
    for bad in ["", "Two Words", "../app"] {
        assert!(FlyConfig::new(bad, AccessKey::new("t").unwrap()).is_err());
        assert!(config().with_region(bad).is_err());
    }
    assert!(config().with_api_base("http://api.example").is_err());
    let size = |memory_mib| MachineSize {
        milli_cpus: 1_000,
        memory_mib,
        disk_gib: 8,
    };
    assert!(config().with_size(size(4_096)).is_err());
    assert!(config().with_size(size(2_048)).is_ok());
}
