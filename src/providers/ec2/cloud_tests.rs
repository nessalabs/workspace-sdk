use super::*;
use crate::{
    domain::machines::{MachineRef, Removal},
    ports::{AccessKey, IMachines},
    providers::{ec2::config::Ec2Config, waking::Patience, CloudMachines, NamedSize},
    testing::{IContractCloud, MemoryRetiredKeys, Step, Trouble},
};
use cloud_fake::{credentials, FakeEc2, Image as FakeImage, IMAGE, OTHER_IMAGE, TEMPLATE};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

#[path = "cloud_fake.rs"]
mod cloud_fake;

crate::machines_contract!(FakeEc2::start().await);

fn application(cloud: Ec2Cloud) -> CloudMachines {
    CloudMachines::builder(cloud, MemoryRetiredKeys::default())
        .build()
        .unwrap()
}
fn key() -> MachineKey {
    MachineKey::new("ec2-fixture-key").unwrap()
}
const SOON: Patience = Patience {
    limit: Duration::from_millis(400),
    pause: Duration::from_millis(10),
};

#[tokio::test]
async fn an_instance_is_made_from_the_newest_image_of_that_name() {
    let ec2 = FakeEc2::start().await;
    for (id, name, created) in [
        (
            "ami-0aaaaaaaaaaaaaaaa",
            TEMPLATE,
            "2026-12-03T00:00:00.000Z",
        ),
        (
            "ami-0bbbbbbbbbbbbbbbb",
            TEMPLATE,
            "2026-12-02T00:00:00.000Z",
        ),
        ("ami-0cccccccccccccccc", "newer", "2026-12-04T00:00:00.000Z"),
    ] {
        ec2.add_image(FakeImage {
            id,
            name,
            created,
            root_gib: 8,
        });
    }
    let machines = application(ec2.cloud());
    let made = machines.create(&ec2.request(), &key()).await.unwrap();
    assert_eq!(made.proven().identity(), "ec2:ami-0aaaaaaaaaaaaaaaa");
    let form = ec2.made(made.machine().id().unwrap()).form;
    assert_eq!(form["ImageId"], "ami-0aaaaaaaaaaaaaaaa");
    assert_eq!(form["LaunchTemplate.Version"], "$Default");
    assert_eq!(form.get("SubnetId"), None);
    // A new image changes nothing about an instance that was made.
    ec2.add_image(FakeImage {
        id: OTHER_IMAGE,
        name: TEMPLATE,
        created: "2026-12-05T00:00:00.000Z",
        root_gib: 8,
    });
    assert_eq!(machines.create(&ec2.request(), &key()).await, Ok(made));
}

/// EC2 may say for a while that an instance it just made is not there.
#[tokio::test]
async fn an_instance_that_does_not_show_yet_is_waited_for() {
    let ec2 = FakeEc2::start().await;
    let mut config = ec2.config();
    config.appears = SOON;
    let machines = application(Ec2Cloud::new(config).unwrap());
    ec2.hide_for(5);
    let made = machines.create(&ec2.request(), &key()).await.unwrap();
    assert_eq!(made.refusal(), None);

    // Longer than anyone waits: it is not said to be missing.
    let other = MachineKey::new("ec2-slow-key").unwrap();
    ec2.hide_for(usize::MAX);
    let unsure = machines.create(&ec2.request(), &other).await;
    assert_eq!(unsure, Err(MachineError::ProvisioningUncertain));
    ec2.hide_for(0);
    assert!(machines.create(&ec2.request(), &other).await.is_ok());
    assert_eq!(ec2.billed().len(), 2);
}

/// A client token whose instance was deleted makes no other.
#[tokio::test]
async fn a_key_whose_instance_someone_deleted_stays_uncertain() {
    let ec2 = FakeEc2::start().await;
    let machines = application(ec2.cloud());
    let made = machines.create(&ec2.request(), &key()).await.unwrap();
    let id = made.machine().id().unwrap();
    ec2.change(id, |made| made.state = "terminated".into());
    let again = machines.create(&ec2.request(), &key()).await;
    assert_eq!(again, Err(MachineError::ProvisioningUncertain));
    assert_eq!(ec2.billed(), []);
}

#[tokio::test]
async fn a_key_always_gets_the_same_subnet_and_not_every_key_the_same_one() {
    let ec2 = FakeEc2::start().await;
    let subnets = vec!["subnet-a".to_owned(), "subnet-b".to_owned()];
    let config = ec2.config().with_subnets(subnets).unwrap();
    let machines = application(Ec2Cloud::new(config).unwrap());
    let mut used = BTreeSet::new();
    for index in 0..12 {
        let key = MachineKey::new(format!("ec2-subnet-{index}")).unwrap();
        // The second attempt sends the same request, or EC2 refuses it.
        ec2.trouble(Step::List, Trouble::Nothing);
        ec2.trouble(Step::Create, Trouble::LoseAnswer);
        let made = machines.create(&ec2.request(), &key).await.unwrap();
        let form = ec2.made(made.machine().id().unwrap()).form;
        used.insert(form["SubnetId"].clone());
    }
    assert_eq!(used.len(), 2);
}

#[tokio::test]
async fn a_request_ec2_could_not_meet_is_refused_before_it_is_sent() {
    let ec2 = FakeEc2::start().await;
    ec2.add_image(FakeImage {
        id: OTHER_IMAGE,
        name: "large-image",
        created: "2026-12-01T00:00:00.000Z",
        root_gib: 30,
    });
    let machines = application(ec2.cloud());
    let long = BTreeMap::from([("LONG".to_owned(), "x".repeat(4_000))]);
    let many = (0..5).map(|n| (format!("LONG_{n}"), "x".repeat(4_000)));
    let request = |template: &str, variables: BTreeMap<String, String>| {
        MachineRequest::builder(template, crate::domain::machines::Lifetime::Unlimited)
            .variables(variables)
            .build()
            .unwrap()
    };
    assert_eq!(machines.prepare(&request(TEMPLATE, long)).await, Ok(()));
    for unmet in [
        // The volume would be smaller than the image's.
        request("large-image", BTreeMap::new()),
        request(TEMPLATE, many.collect()),
        request(&"t".repeat(257), BTreeMap::new()),
    ] {
        let invalid = MachineError::InvalidInput;
        assert_eq!(machines.prepare(&unmet).await, Err(invalid.clone()));
        assert_eq!(machines.create(&unmet, &key()).await, Err(invalid));
    }
    assert_eq!(ec2.billed(), []);
}

#[tokio::test]
async fn every_ec2_state_has_one_meaning() {
    let ec2 = FakeEc2::start().await;
    let id = ec2.plant(Some(&key()));
    let machines = application(ec2.cloud());
    for (state, expected) in [
        ("pending", Some(MachineState::Starting)),
        ("something_new", Some(MachineState::Starting)),
        ("running", Some(MachineState::Running)),
        ("stopping", Some(MachineState::Stopping)),
        ("stopped", Some(MachineState::Stopped)),
        ("shutting-down", Some(MachineState::Removing)),
        ("terminated", None),
    ] {
        ec2.change(&id, |made| made.state = state.into());
        for machine in [MachineRef::new(key()), MachineRef::new(key()).with_id(&id)] {
            let view = machines.state(&machine).await.unwrap();
            assert_eq!(view.map(|view| view.state), expected, "{state}");
        }
    }
    ec2.change(&id, |made| made.state = "terminated".into());
    let machine = MachineRef::new(key());
    assert_eq!(machines.remove(&machine).await, Ok(Removal::NotFound));
}

#[tokio::test]
async fn an_instance_that_was_woken_and_is_not_ready_is_stopped_again() {
    let ec2 = FakeEc2::start().await;
    let mut config = ec2.config();
    config.patience = SOON;
    let machines = application(Ec2Cloud::new(config).unwrap());
    let made = machines.create(&ec2.request(), &key()).await.unwrap();
    let reason = StopReason::Idle;
    machines.stop(made.machine(), reason).await.unwrap();
    // The two reads before the wake pass, and the one after it does not.
    ec2.trouble(Step::Read, Trouble::Nothing);
    ec2.trouble(Step::Read, Trouble::Nothing);
    ec2.trouble(Step::Read, Trouble::Offline);
    let request = ec2.request();
    let ready = machines.ready(&request, made.machine(), made.proven());
    assert_eq!(ready.await, Err(MachineError::Provider));
    let id = made.machine().id().unwrap();
    assert_eq!(ec2.made(id).state, "stopped");
}

#[tokio::test]
async fn a_refused_creation_says_why_and_an_unsure_one_does_not() {
    let ec2 = FakeEc2::start().await;
    let machines = application(ec2.cloud());
    let unsure = || MachineError::ProvisioningUncertain;
    for (status, code, expected) in [
        (400, "InvalidParameterValue", MachineError::InvalidInput),
        (400, "MissingParameter", MachineError::InvalidInput),
        (400, "InvalidBlockDeviceMapping", MachineError::InvalidInput),
        (400, "InvalidUserData.Malformed", MachineError::InvalidInput),
        (400, "InvalidAMIID.NotFound", MachineError::Missing),
        (400, "VcpuLimitExceeded", MachineError::Funds),
        (400, "InstanceLimitExceeded", MachineError::Funds),
        (401, "AuthFailure", MachineError::Unauthorized),
        (403, "UnauthorizedOperation", MachineError::Unauthorized),
        (400, "RequestExpired", MachineError::Unauthorized),
        (503, "RequestLimitExceeded", MachineError::Provider),
        (500, "InsufficientInstanceCapacity", MachineError::Provider),
        (400, "Unsupported", MachineError::Provider),
        (400, "IdempotentParameterMismatch", unsure()),
        (500, "InternalError", unsure()),
        (503, "Unavailable", unsure()),
    ] {
        ec2.refuse_next(status, code);
        let refused = machines.create(&ec2.request(), &key()).await;
        assert_eq!(refused, Err(expected), "{status} {code}");
    }
    assert!(machines.create(&ec2.request(), &key()).await.is_ok());
}

#[test]
fn only_an_ec2_proof_names_an_image() {
    assert_eq!(image(&proven(IMAGE).unwrap()), Ok(IMAGE));
    for bad in [
        "",
        "ami-",
        "ami-0123456",
        "ami-0123456G",
        "i-0123456789abcdef0",
    ] {
        assert_eq!(proven(bad), Err(MachineError::InvalidInput), "{bad}");
    }
    for foreign in [
        Proven::new("fly:a@sha256:b".into(), None).unwrap(),
        Proven::new(format!("ec2:{IMAGE}"), Some("sha256:b".into())).unwrap(),
    ] {
        assert_eq!(image(&foreign), Err(MachineError::InvalidInput));
    }
}

#[test]
fn a_config_is_refused_what_aws_could_not_have() {
    let config = || Ec2Config::new("eu-west-1", "lt-1", credentials()).unwrap();
    assert!(Ec2Config::new("eu west", "lt-1", credentials()).is_err());
    assert!(Ec2Config::new("eu-west-1", "", credentials()).is_err());
    assert!(config().with_endpoint("http://ec2.example").is_err());
    assert!(config().with_subnets(vec!["../a".into()]).is_err());
    let size = MachineSize {
        milli_cpus: 2_000,
        memory_mib: 1_024,
        disk_gib: 9,
    };
    let sold = |disk| vec![NamedSize::new("t3.micro", 2_000, 1_024, disk)];
    assert!(config().with_sizes(sold((8, 10)), size).is_ok());
    assert!(config().with_sizes(sold((10, 10)), size).is_err());
    let debug = format!("{:?}", credentials());
    assert!(!debug.contains("fixture"), "{debug}");
    assert!(AccessKey::new("").is_err());
}
