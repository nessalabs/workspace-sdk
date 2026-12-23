use super::{IContractCloud, MemoryRetiredKeys, StandInCloud, Step, Trouble};
use crate::{
    domain::machines::{
        Applied, Backstop, Idempotency, Limits, MachineError, MachineKey, MachineRef,
        MachineRequest, MachineState, MoveKey, RefusalCause, SnapshotKey, SnapshotLimits,
        StopReason,
    },
    ports::{IMachineCloud, IMachines, IRetiredKeys},
    providers::{CloudMachines, CloudMachinesBuilder},
};
use std::{collections::BTreeSet, time::Duration};

crate::machines_contract!(StandInCloud::new());

mod with_nothing_extra {
    use super::*;
    crate::machines_contract!({
        let cloud = StandInCloud::new();
        let all = cloud.limits();
        cloud.with_limits(Limits::new(all.backstop, all.idempotency))
    });
}

mod taking_the_key_itself {
    use super::*;
    crate::machines_contract!({
        let cloud = StandInCloud::new();
        let mut limits = cloud.limits();
        limits.idempotency = Idempotency::Native;
        cloud.with_limits(limits)
    });
}

/// A stand-in cloud whose limits `change` changed.
fn changed(change: impl FnOnce(&mut Limits)) -> StandInCloud {
    let cloud = StandInCloud::new();
    let mut limits = cloud.limits();
    change(&mut limits);
    cloud.with_limits(limits)
}

mod without_a_backstop {
    use super::*;
    crate::machines_contract!(changed(|limits| limits.backstop = Backstop::None));
}

mod sleeping_when_idle {
    use super::*;
    crate::machines_contract!(changed(|limits| {
        limits.backstop = Backstop::IdleSleep {
            shortest: Duration::from_secs(60),
            longest: Duration::from_secs(3600),
        };
    }));
}

mod taking_snapshots_from_inside {
    use super::*;
    crate::machines_contract!(changed(|limits| {
        limits.snapshots = Some(SnapshotLimits {
            max_bytes: None,
            needs_running: true,
        });
    }));
}

fn builder(cloud: &StandInCloud) -> CloudMachinesBuilder {
    CloudMachines::builder(cloud.clone(), MemoryRetiredKeys::default())
}
fn machines(cloud: &StandInCloud) -> CloudMachines {
    builder(cloud).build().unwrap()
}
fn key(name: &str) -> MachineKey {
    MachineKey::new(name).unwrap()
}

#[tokio::test(start_paused = true)]
async fn a_creation_slower_than_the_budget_is_uncertain_and_found_again() {
    let cloud = StandInCloud::new();
    let machines = builder(&cloud)
        .budget(Duration::from_secs(60))
        .build()
        .unwrap();
    cloud.trouble(Step::Read, Trouble::Slow(Duration::from_secs(61)));
    let request = cloud.request();
    let late = machines.create(&request, &key("slow-machine")).await;
    assert_eq!(late, Err(MachineError::ProvisioningUncertain));
    assert_eq!(cloud.billed().len(), 1);
    let made = machines
        .create(&request, &key("slow-machine"))
        .await
        .unwrap();
    assert_eq!(made.machine().id(), Some(cloud.billed()[0].0.as_str()));
    assert_eq!(cloud.billed().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_caller_that_stops_waiting_finds_its_machine_again() {
    let cloud = StandInCloud::new();
    let machines = machines(&cloud);
    cloud.trouble(Step::Read, Trouble::Slow(Duration::from_secs(5)));
    let (request, name) = (cloud.request(), key("left-behind"));
    let waiting = tokio::time::timeout(Duration::from_secs(1), machines.create(&request, &name));
    assert!(waiting.await.is_err());
    let found = machines
        .state(&MachineRef::new(name.clone()))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(found.machine.id(), Some(cloud.billed()[0].0.as_str()));
}

#[tokio::test]
async fn a_machine_that_is_not_what_was_asked_for_is_named_and_refused() {
    let cloud = StandInCloud::new();
    let machines = machines(&cloud);
    let name = key("another-image");
    let id = cloud.plant(Some(&name));
    cloud.replace_template(&id);
    let made = machines.create(&cloud.request(), &name).await.unwrap();
    assert_eq!(made.refusal().unwrap().cause, RefusalCause::WrongImage);
    assert_eq!(made.machine().id(), Some(id.as_str()));
    machines.remove(made.machine()).await.unwrap();
    assert_eq!(cloud.billed(), []);
}

#[tokio::test]
async fn a_snapshot_holds_the_files_and_is_refused_when_too_large() {
    let cloud = StandInCloud::new();
    let machines = machines(&cloud);
    let request = cloud.request();
    let made = machines.create(&request, &key("with-files")).await.unwrap();
    let id = made.machine().id().unwrap();
    assert!(cloud.work(id, "first"));
    let saved = SnapshotKey::new("snapshot-one").unwrap();
    let saved = machines
        .take_snapshot(made.machine(), &saved)
        .await
        .unwrap();
    let saved = serde_json::from_str(&serde_json::to_string(&saved).unwrap()).unwrap();
    assert!(cloud.work(id, "second"));
    let from = request.clone().into_builder().snapshot(saved);
    let from = from.build().unwrap();
    let restored = machines
        .create(&from, &key("restored-files"))
        .await
        .unwrap();
    let files = cloud.files(restored.machine().id().unwrap());
    assert_eq!(files.as_deref(), Some("first"));

    cloud.work(id, &"x".repeat(2000));
    let big = SnapshotKey::new("snapshot-big").unwrap();
    let refused = machines.take_snapshot(made.machine(), &big).await;
    assert_eq!(refused, Err(MachineError::TooLarge));
    assert_eq!(machines.snapshots().await.unwrap().len(), 1);
}

#[tokio::test]
async fn a_snapshot_from_inside_needs_the_machine_running_unless_it_was_taken() {
    let cloud = StandInCloud::new();
    let mut limits = cloud.limits();
    limits.snapshots = Some(SnapshotLimits {
        max_bytes: None,
        needs_running: true,
    });
    let cloud = cloud.with_limits(limits);
    let machines = machines(&cloud);
    let made = machines
        .create(&cloud.request(), &key("from-inside"))
        .await
        .unwrap();
    let (taken, not) = (
        SnapshotKey::new("while-running").unwrap(),
        SnapshotKey::new("while-stopped").unwrap(),
    );
    let first = machines.take_snapshot(made.machine(), &taken).await;
    machines
        .stop(made.machine(), StopReason::Idle)
        .await
        .unwrap();
    assert_eq!(machines.take_snapshot(made.machine(), &taken).await, first);
    let refused = machines.take_snapshot(made.machine(), &not).await;
    assert_eq!(refused, Err(MachineError::NotRunning));
}

#[tokio::test]
async fn a_move_carries_everything_written_and_only_one_side_works_on() {
    let cloud = StandInCloud::new();
    let machines = machines(&cloud);
    let request = cloud.request();
    let source = machines
        .create(&request, &key("move-source"))
        .await
        .unwrap();
    let target = machines
        .create(&request, &key("move-target"))
        .await
        .unwrap();
    let ids = (
        source.machine().id().unwrap(),
        target.machine().id().unwrap(),
    );
    cloud.work(ids.0, "all the work");
    let moving = MoveKey::new("one-chats-move").unwrap();
    let checkpoint = machines.leave(source.machine(), &moving).await.unwrap();
    assert!(!cloud.work(ids.0, "written too late"));
    machines
        .arrive(target.machine(), &checkpoint)
        .await
        .unwrap();
    assert!(!cloud.work(ids.1, "written too early"));
    assert_eq!(cloud.files(ids.1).as_deref(), Some("all the work"));

    // Given up instead: the destination goes, the source works on.
    machines.remove(target.machine()).await.unwrap();
    machines.release(source.machine(), &moving).await.unwrap();
    let before = machines.state(source.machine()).await.unwrap().unwrap();
    assert_eq!(before.state, MachineState::Stopped);
    machines
        .ready(&request, source.machine(), source.proven())
        .await
        .unwrap();
    assert!(cloud.work(ids.0, "more work"));
}

#[tokio::test]
async fn a_malformed_name_never_reaches_the_cloud() {
    for bad in ["", "short", "has space here", "slash/in/it", "ünïcödé-key"] {
        assert_eq!(MachineKey::new(bad), Err(MachineError::InvalidInput));
        let saved = format!(r#"{{"key":{bad:?},"id":"vm-1"}}"#);
        assert!(serde_json::from_str::<MachineRef>(&saved).is_err());
    }
    assert!(MachineKey::new("x".repeat(129)).is_err());
    let lifetime = StandInCloud::new().request().lifetime();
    let absent = MachineRequest::builder("stand-in@1", lifetime)
        .secrets(["ABSENT".to_owned()].into())
        .build();
    assert_eq!(absent, Err(MachineError::InvalidInput));
}

#[test]
fn a_client_needs_a_time_limit() {
    let none = builder(&StandInCloud::new()).budget(Duration::ZERO).build();
    assert_eq!(none.err(), Some(MachineError::InvalidInput));
}

#[tokio::test]
async fn a_removal_never_says_that_nothing_happened() {
    let cloud = StandInCloud::new();
    let machines = machines(&cloud);
    for step in [Step::Read, Step::List, Step::Delete] {
        let name = key(&format!("half-removed-{step:?}"));
        let made = machines.create(&cloud.request(), &name).await.unwrap();
        cloud.trouble(step, Trouble::Refuse);
        let failed = machines.remove(made.machine()).await.unwrap_err();
        assert_eq!(failed.applied(), Applied::Unknown);
    }
}

#[tokio::test]
async fn a_machine_being_deleted_never_hides_the_one_that_replaced_it() {
    let cloud = StandInCloud::new();
    let machines = machines(&cloud);
    let name = key("made-again");
    let going = cloud.plant(Some(&name));
    cloud.start_deleting(&going);
    let old = MachineRef::new(name.clone()).with_id(&going);
    let view = machines.state(&old).await.unwrap().unwrap();
    assert_eq!(view.state, MachineState::Removing);
    let made = machines.create(&cloud.request(), &name).await.unwrap();
    for machine in [&old, &MachineRef::new(name.clone())] {
        let view = machines.state(machine).await.unwrap().unwrap();
        assert_eq!(&view.machine, made.machine());
    }
    machines
        .ready(&cloud.request(), &old, made.proven())
        .await
        .unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_record_too_slow_to_retire_a_key_is_told_from_a_slow_cloud() {
    struct Stuck;
    #[async_trait::async_trait]
    impl IRetiredKeys for Stuck {
        async fn retire(&self, _: &MachineKey) -> Result<(), MachineError> {
            std::future::pending().await
        }
        async fn retired(&self, _: &[MachineKey]) -> Result<BTreeSet<MachineKey>, MachineError> {
            Ok(BTreeSet::new())
        }
    }
    let cloud = StandInCloud::new();
    let machines = CloudMachines::builder(cloud.clone(), Stuck)
        .build()
        .unwrap();
    let removed = machines
        .remove(&MachineRef::new(key("never-retired")))
        .await;
    assert_eq!(removed, Err(MachineError::Records));
    assert_eq!(cloud.asked(), 0);
}

#[tokio::test]
async fn a_replayed_answer_never_hands_out_a_machine_being_deleted() {
    let cloud = changed(|limits| limits.idempotency = Idempotency::Native);
    let machines = machines(&cloud);
    let (request, key) = (cloud.request(), key("being-deleted"));
    let made = machines.create(&request, &key).await.unwrap();
    cloud.start_deleting(made.machine().id().unwrap());
    let again = machines.create(&request, &key).await;
    assert_eq!(again, Err(MachineError::ProvisioningUncertain));
}
