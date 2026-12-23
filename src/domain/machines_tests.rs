use super::*;
use std::{collections::BTreeMap, time::Duration};

fn variables(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}

fn holding(pairs: &[(&str, &str)]) -> MachineRequestBuilder {
    MachineRequest::builder("t", Lifetime::Unlimited).variables(variables(pairs))
}

#[test]
fn a_request_is_checked_when_built() {
    let on = |template: &str| MachineRequest::builder(template, Lifetime::Unlimited);
    let digest = "a".repeat(64);
    let image =
        format!("123456789012.dkr.ecr.eu-central-1.amazonaws.com/team/runtime@sha256:{digest}");
    for good in [on("nessa-runtime@3"), on(&image), holding(&[("A_1", "x")])] {
        assert!(good.build().is_ok());
    }
    let long = "x".repeat(MAX_MACHINE_VARIABLE + 1);
    let many = (0..=MAX_MACHINE_VARIABLES).map(|i| (format!("V{i}"), String::new()));
    let to = |host: &str| on("t").network(Network::Only([host.to_owned()].into()));
    let everywhere = (0..=MAX_NETWORK_HOSTS).map(|i| format!("{i}.example.com"));
    for bad in [
        on(""),
        on("has space"),
        on(&"x".repeat(MAX_TEMPLATE + 1)),
        MachineRequest::builder("t", Lifetime::Hard(Duration::ZERO)),
        holding(&[("1A", "x")]),
        holding(&[("A-B", "x")]),
        holding(&[("A", "x\0")]),
        holding(&[("A", &long)]),
        on("t").variables(many.collect()),
        holding(&[("TOKEN", "x")]).secrets(["OTHER".to_owned()].into()),
        to(""),
        to("two hosts"),
        to("a\nb"),
        on("t").network(Network::Only(everywhere.collect())),
    ] {
        assert_eq!(bad.build(), Err(MachineError::InvalidInput));
    }
    let only = ["*.example.com:443", "10.0.0.0/8"].map(String::from);
    let only = on("t").network(Network::Only(only.into()));
    assert!(only.build().is_ok());
}

#[test]
fn a_requests_debug_never_shows_variable_values() {
    let builder = holding(&[("TOKEN", "hidden-value")]).secrets(["TOKEN".to_owned()].into());
    let shown = format!("{builder:?} {:?}", builder.clone().build());
    assert!(shown.contains("TOKEN"));
    assert!(!shown.contains("hidden-value"));
}

#[test]
fn each_backstop_enforces_only_its_own_lifetimes() {
    let idle = Backstop::IdleSleep {
        shortest: Duration::from_secs(300),
        longest: Duration::from_secs(3600),
    };
    let minutes = |m: u64| Duration::from_secs(m * 60);
    assert!(idle.enforces(Lifetime::Unlimited));
    assert!(idle.enforces(Lifetime::Idle(minutes(5))));
    assert!(idle.enforces(Lifetime::Idle(minutes(60))));
    assert!(!idle.enforces(Lifetime::Idle(minutes(4))));
    assert!(!idle.enforces(Lifetime::Idle(minutes(61))));
    // An idle sleep is never a hard cap: open connections keep it awake.
    assert!(!idle.enforces(Lifetime::Hard(minutes(10))));
    assert!(Backstop::HardLifetime.enforces(Lifetime::Hard(minutes(10))));
    assert!(Backstop::HardLifetime.enforces(Lifetime::Unlimited));
    assert!(!Backstop::HardLifetime.enforces(Lifetime::Idle(minutes(10))));
}

#[test]
fn a_proof_is_plain_and_bounded() {
    assert!(Proven::new("agent37:t@3".into(), Some("sha256:ab".into())).is_ok());
    assert!(Proven::new("boat:a:b".into(), None).is_ok());
    for (identity, digest) in [
        ("", None),
        ("has space", None),
        ("ok", Some(String::new())),
        ("ok", Some("a\nb".into())),
    ] {
        assert_eq!(
            Proven::new(identity.into(), digest),
            Err(MachineError::InvalidInput)
        );
    }
    assert!(Proven::new("x".repeat(MAX_PROVEN + 1), None).is_err());
}

#[test]
fn a_saved_proof_is_checked_again_when_loaded() {
    let proof = Proven::new("agent37:t@1#1".into(), Some("sha256:a".into())).unwrap();
    let saved = serde_json::to_string(&proof).unwrap();
    assert_eq!(saved, r#"{"identity":"agent37:t@1#1","digest":"sha256:a"}"#);
    assert_eq!(serde_json::from_str::<Proven>(&saved).unwrap(), proof);
    assert!(serde_json::from_str::<Proven>(r#"{"identity":"has space"}"#).is_err());
    assert!(serde_json::from_str::<Proven>(r#"{"identity":"x","extra":1}"#).is_err());
}

#[test]
fn labels_are_plain_bounded_and_never_the_sdks_own() {
    let labels = |pairs: &[(&str, &str)]| Labels::new(variables(pairs));
    assert!(labels(&[("project", "a-1")]).is_ok());
    for bad in [
        labels(&[("Project", "a")]),
        labels(&[("", "a")]),
        labels(&[("1st", "a")]),
        labels(&[("project", "")]),
        labels(&[("project", "a b")]),
        labels(&[("project", &"x".repeat(MAX_LABEL + 1))]),
        labels(&[(&"x".repeat(64), "a")]),
        labels(&[(KEY_LABEL, "stolen-key")]),
        labels(&[("workspace_sdk_other", "a")]),
    ] {
        assert_eq!(bad, Err(MachineError::InvalidInput));
    }
    let many = (0..=MAX_LABELS)
        .map(|i| (format!("l{i}"), "x".into()))
        .collect();
    assert!(Labels::new(many).is_err());
    let reported = Labels::reported([
        (KEY_LABEL, "some-key-1"),
        ("project", "a-1"),
        ("Other Tool", "x"),
    ]);
    assert_eq!(reported, labels(&[("project", "a-1")]).unwrap());
    assert!(reported.contain(&Labels::default()));
    assert!(!Labels::default().contain(&reported));
}

#[test]
fn a_cloud_offers_nothing_it_does_not_name() {
    let limits = Limits::new(Backstop::HardLifetime, Idempotency::Tagged);
    let request = holding(&[("A", "x")]).build().unwrap();
    let of = |size| request.clone().into_builder().size(size).build().unwrap();
    assert_eq!(limits.meet(&request), Ok(()));
    let size = MachineSize {
        milli_cpus: 2000,
        memory_mib: 4096,
        disk_gib: 8,
    };
    let mut sized = limits.clone();
    sized.sizes = vec![SizeOffer {
        milli_cpus: 2000,
        memory_mib: 4096,
        min_disk_gib: 2,
        max_disk_gib: 8,
    }];
    let asked = |size| sized.meet(&of(size));
    assert_eq!(asked(size), Ok(()));
    let unsold = Err(MachineError::NotOffered(Need::Size));
    assert_eq!(
        asked(MachineSize {
            disk_gib: 9,
            ..size
        }),
        unsold
    );
    assert_eq!(
        asked(MachineSize {
            disk_gib: 1,
            ..size
        }),
        unsold
    );
    assert_eq!(
        asked(MachineSize {
            memory_mib: 4095,
            ..size
        }),
        unsold
    );
    assert_eq!(limits.meet(&of(size)), unsold);
}

#[test]
fn a_cloud_without_a_backstop_takes_no_finite_lifetime() {
    let limits = Limits::new(Backstop::None, Idempotency::Tagged);
    let of = |lifetime| MachineRequest::builder("t", lifetime).build().unwrap();
    assert_eq!(limits.meet(&of(Lifetime::Unlimited)), Ok(()));
    let day = Duration::from_secs(86_400);
    for lifetime in [Lifetime::Hard(day), Lifetime::Idle(day)] {
        let refused = Err(MachineError::NotOffered(Need::Lifetime));
        assert_eq!(limits.meet(&of(lifetime)), refused);
    }
}

#[test]
fn a_network_rule_is_taken_only_by_a_cloud_that_enforces_it_from_outside() {
    let closed = holding(&[]).network(Network::Only(Default::default()));
    let closed = closed.build().unwrap();
    let mut limits = Limits::new(Backstop::HardLifetime, Idempotency::Tagged);
    let refused = Err(MachineError::NotOffered(Need::Network));
    for (control, expected) in [
        (NetworkControl::None, refused.clone()),
        (NetworkControl::InsideOnly, refused),
        (NetworkControl::Outside, Ok(())),
    ] {
        limits.network = control;
        assert_eq!(limits.meet(&closed), expected, "{control:?}");
    }
}
