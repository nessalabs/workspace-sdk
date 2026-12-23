use super::*;
use crate::{
    domain::machines::{MachineRef, Removal},
    ports::{AccessKey, AwsCredentials, IMachines},
    providers::{ec2::config::Ec2Config, waking::Patience, CloudMachines, NamedSize},
    testing::{held::Held, http_trouble::saying, IContractCloud, MemoryRetiredKeys, Step, Trouble},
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
/// Not for long, and long enough for what has to succeed.
const SOON: Patience = Patience {
    limit: Duration::from_secs(2),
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
            data: None,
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
        data: None,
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
    ec2.hide_for(5, 5);
    let made = machines.create(&ec2.request(), &key()).await.unwrap();
    assert_eq!(made.refusal(), None);

    // Then both ways of looking for it show it.
    for (index, (searches, reads)) in [(5, 0), (0, 5)].into_iter().enumerate() {
        let key = MachineKey::new(format!("ec2-late-{index}")).unwrap();
        ec2.hide_for(searches, reads);
        let made = machines.create(&ec2.request(), &key).await.unwrap();
        for machine in [made.machine(), &MachineRef::new(key)] {
            assert!(machines.state(machine).await.unwrap().is_some());
        }
    }

    // Longer than anyone waits: it is not said to be missing.
    let other = MachineKey::new("ec2-slow-key").unwrap();
    ec2.hide_for(usize::MAX, usize::MAX);
    let unsure = machines.create(&ec2.request(), &other).await;
    assert_eq!(unsure, Err(MachineError::ProvisioningUncertain));
    ec2.hide_for(0, 0);
    assert!(machines.create(&ec2.request(), &other).await.is_ok());
    assert_eq!(ec2.billed().len(), 4);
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

/// A request repeated in another subnet could make a second instance.
#[tokio::test]
async fn a_subnet_that_goes_moves_only_the_keys_it_had() {
    let ec2 = FakeEc2::start().await;
    let all = ["subnet-a", "subnet-b", "subnet-c"];
    let within = |subnets: &[&str]| {
        let subnets = subnets.iter().map(|&subnet| subnet.into()).collect();
        Ec2Cloud::new(ec2.config().with_subnets(subnets).unwrap()).unwrap()
    };
    let (before, after) = (within(&all), within(&["subnet-b", "subnet-a"]));
    let mut moved = 0;
    for index in 0..60 {
        let key = MachineKey::new(format!("ec2-subnet-{index}")).unwrap();
        match before.subnet(&key) {
            Some("subnet-c") => moved += 1,
            same => assert_eq!(after.subnet(&key), same),
        }
    }
    assert!((1..40).contains(&moved), "{moved}");
}

/// EC2 can say for a while that it does not know an instance that runs.
#[tokio::test]
async fn an_instance_is_not_called_removed_because_ec2_does_not_know_it() {
    let ec2 = FakeEc2::start().await;
    let machines = application(ec2.cloud());
    let made = machines.create(&ec2.request(), &key()).await.unwrap();
    ec2.refuse_next(400, "InvalidInstanceID.NotFound");
    let unsure = machines.remove(made.machine()).await;
    assert_eq!(unsure, Err(MachineError::Provider));
    assert_eq!(ec2.billed().len(), 1);

    ec2.hide_for(2, 2);
    let asked = std::time::Instant::now();
    let view = machines.state(made.machine()).await.unwrap();
    assert_eq!(view.map(|view| view.state), Some(MachineState::Running));
    // Three looks at one moment would be one look.
    assert!(asked.elapsed() >= ec2.config().appears.pause * 2);
    ec2.hide_for(2, 2);
    let removed = machines.remove(made.machine()).await;
    assert_eq!(removed, Ok(Removal::Removed));
    assert_eq!(ec2.billed(), []);
}

#[tokio::test]
async fn an_instance_is_made_as_its_config_says() {
    let ec2 = FakeEc2::start().await;
    ec2.add_image(FakeImage {
        id: OTHER_IMAGE,
        name: "with-data",
        created: "2026-12-01T00:00:00.000Z",
        root_gib: 8,
        data: Some("/dev/sdf"),
    });
    let size = MachineSize {
        milli_cpus: 2_000,
        memory_mib: 1_024,
        disk_gib: 9,
    };
    let sizes = vec![NamedSize::new("t3.micro", 2_000, 1_024, (8, 10))];
    let config = ec2.config().with_launch_template_version("7").unwrap();
    let config = config.with_image_tag("our-images").unwrap();
    let config = config.with_sizes(sizes, size).unwrap();
    let cloud = Ec2Cloud::new(config).unwrap();
    assert_eq!(cloud.limits().sizes.len(), 1);
    assert_eq!(cloud.limits().network, NetworkControl::InsideOnly);
    let lifetime = crate::domain::machines::Lifetime::Unlimited;
    let request = MachineRequest::builder("with-data", lifetime);
    let request = request.build().unwrap();
    let made = application(cloud).create(&request, &key()).await.unwrap();
    let form = ec2.made(made.machine().id().unwrap()).form;
    for (name, expected) in [
        ("LaunchTemplate.Version", "7"),
        ("InstanceType", "t3.micro"),
        ("BlockDeviceMapping.1.Ebs.VolumeType", "gp3"),
        ("BlockDeviceMapping.1.Ebs.VolumeSize", "9"),
        ("BlockDeviceMapping.2.DeviceName", "/dev/sdf"),
        ("BlockDeviceMapping.2.Ebs.DeleteOnTermination", "true"),
    ] {
        assert_eq!(form[name], expected, "{name}");
    }
    assert_eq!(form.get("BlockDeviceMapping.2.Ebs.VolumeSize"), None);
    let tags = ec2.made(made.machine().id().unwrap()).tags;
    assert_eq!(tags["Name"], key().as_str());
    assert_eq!(ec2.asked_images_by(), "tag:our-images");
}

#[tokio::test]
async fn an_answer_that_makes_no_sense_is_no_answer() {
    let page = |root: &str, id: &str, rest: &str| {
        format!(
            "<{root}><reservationSet><item><instancesSet><item><instanceId>{id}</instanceId>\
             <imageId>{IMAGE}</imageId><instanceState><name>running</name></instanceState></item>\
             </instancesSet></item></reservationSet>{rest}</{root}>"
        )
    };
    let (id, other) = ("i-0123456789abcdef0", "i-0123456789abcdef1");
    let root = "DescribeInstancesResponse";
    for (answer, read, listed) in [
        (page(root, id, ""), true, true),
        (page(root, other, ""), false, true),
        (page("html", id, ""), false, false),
        (format!("<{root}><reservationSet><item>"), false, false),
        // Pages without an end.
        (page(root, id, "<nextToken>1</nextToken>"), true, false),
    ] {
        let config = FakeEc2::start().await.config();
        let config = config.with_endpoint(&saying(answer.clone()).await).unwrap();
        let cloud = Ec2Cloud::new(config).unwrap();
        let (one, all) = (cloud.read(id).await, cloud.list().await);
        assert_eq!(one.is_ok(), read, "{answer}: {one:?}");
        assert_eq!(all.is_ok(), listed, "{answer}: {all:?}");
    }
    let cloud = FakeEc2::start().await.cloud();
    for bad in [
        "",
        "i-",
        "i-0123456",
        "i-0123456G",
        "i-0123456789",
        "ami-0123456789abcdef0",
    ] {
        assert_eq!(cloud.read(bad).await, Err(MachineError::InvalidInput));
    }
}

/// EC2 accepts a creation and can give it up a moment later.
#[tokio::test]
async fn a_launch_ec2_gave_up_says_so_and_uses_up_its_key() {
    let ec2 = FakeEc2::start().await;
    let machines = application(ec2.cloud());
    let (ended, ending) = ("terminated", "shutting-down");
    for (state, reason, expected) in [
        (ended, "Client.VolumeLimitExceeded", MachineError::Funds),
        (ending, "Client.InternalError", MachineError::Provider),
        (ended, "Server.InternalError", MachineError::Provider),
    ] {
        ec2.give_up_next(state, reason);
        let key = MachineKey::new(reason.replace('.', "-")).unwrap();
        let made = machines.create(&ec2.request(), &key).await;
        assert_eq!(made, Err(expected), "{reason}");
        let again = machines.create(&ec2.request(), &key).await;
        assert_eq!(again, Err(MachineError::ProvisioningUncertain));
    }
}

#[tokio::test]
async fn replaced_credentials_are_used_at_once_and_ones_taken_away_not_again() {
    let ec2 = FakeEc2::start().await;
    let held = Held::default();
    let mut config = Ec2Config::new("eu-west-1", "lt-0123456789abcdef0", held.clone()).unwrap();
    config.endpoint = ec2.config().endpoint;
    let cloud = Ec2Cloud::new(config).unwrap();
    assert_eq!(cloud.list().await, Err(MachineError::Unauthorized));
    assert_eq!(ec2.asked(), 0, "EC2 was asked without credentials");

    held.set(Some(credentials()));
    assert_eq!(cloud.list().await, Ok(vec![]));
    // An access key that lasts has no session token.
    let lasting = AccessKey::new("another/secret").unwrap();
    let lasting = AwsCredentials::new("AKIAANOTHER", lasting, None).unwrap();
    ec2.take_only(lasting.clone());
    assert_eq!(cloud.list().await, Err(MachineError::Unauthorized));
    held.set(Some(lasting));
    assert_eq!(cloud.list().await, Ok(vec![]));
    held.set(None);
    assert_eq!(cloud.list().await, Err(MachineError::Unauthorized));
}

/// One being deleted is not there to be used.
#[tokio::test]
async fn an_instance_being_deleted_is_never_ready() {
    let ec2 = FakeEc2::start().await;
    let cloud = ec2.cloud();
    let id = ec2.plant(Some(&key()));
    let request = ec2.request();
    for state in ["shutting-down", "terminated"] {
        ec2.change(&id, |made| made.state = state.into());
        let ready = cloud.ready(&request, &id, &proven(IMAGE).unwrap()).await;
        assert_eq!(ready, Err(MachineError::Missing), "{state}");
    }
}

#[tokio::test]
async fn a_request_ec2_could_not_meet_is_refused_before_it_is_sent() {
    let ec2 = FakeEc2::start().await;
    ec2.add_image(FakeImage {
        id: OTHER_IMAGE,
        name: "large-image",
        created: "2026-12-01T00:00:00.000Z",
        root_gib: 30,
        data: None,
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
    let machines = application(ec2.cloud());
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

/// The account's limits hold for a wake too.
#[tokio::test]
async fn a_refused_wake_says_why() {
    let ec2 = FakeEc2::start().await;
    let machines = application(ec2.cloud());
    let made = machines.create(&ec2.request(), &key()).await.unwrap();
    let request = ec2.request();
    for (status, code, expected) in [
        (400, "VcpuLimitExceeded", MachineError::Funds),
        (403, "UnauthorizedOperation", MachineError::Unauthorized),
        (500, "InsufficientInstanceCapacity", MachineError::Provider),
    ] {
        let stopped = machines.stop(made.machine(), StopReason::Idle).await;
        assert_eq!(stopped, Ok(()));
        ec2.refuse_next(status, code);
        let ready = machines.ready(&request, made.machine(), made.proven());
        assert_eq!(ready.await, Err(expected), "{code}");
    }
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
    for bad in [
        "http://ec2.example",
        "https://proxy.example/ec2",
        "https://",
    ] {
        assert!(config().with_endpoint(bad).is_err(), "{bad}");
    }
    assert!(config().with_subnets(vec!["../a".into()]).is_err());
    let size = MachineSize {
        milli_cpus: 2_000,
        memory_mib: 1_024,
        disk_gib: 9,
    };
    let sold = |disk| vec![NamedSize::new("t3.micro", 2_000, 1_024, disk)];
    assert!(config().with_sizes(sold((8, 10)), size).is_ok());
    assert!(config().with_sizes(sold((10, 10)), size).is_err());
    for id in ["", "AKIA/1", &"A".repeat(129)] {
        let secret = AccessKey::new("secret").unwrap();
        assert!(AwsCredentials::new(id, secret, None).is_err());
    }
    let debug = format!("{:?}", credentials());
    assert!(!debug.contains("fixture"), "{debug}");
    assert!(AccessKey::new("").is_err());
}
