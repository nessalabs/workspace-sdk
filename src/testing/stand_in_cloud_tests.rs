use super::{IContractCloud, MemoryRetiredKeys, StandInCloud, Step, Trouble};
use crate::{
    domain::machines::{
        Limits, MachineError, MachineKey, MachineRef, MachineRequest, MachineState, MoveKey,
        RefusalCause, SnapshotKey, SnapshotLimits, StopReason,
    },
    ports::{IMachineCloud, IMachines},
    providers::CloudMachines,
};
use std::{sync::Arc, time::Duration};

crate::machines_contract!(StandInCloud::new());

mod with_nothing_extra {
    use super::*;
    crate::machines_contract!({
        let cloud = StandInCloud::new();
        let all = cloud.limits();
        cloud.with_limits(Limits::new(all.backstop, all.idempotency))
    });
}

fn machines(cloud: &StandInCloud) -> CloudMachines {
    CloudMachines::new(
        Arc::new(cloud.clone()),
        Arc::new(MemoryRetiredKeys::default()),
    )
}
fn key(name: &str) -> MachineKey {
    MachineKey::new(name).unwrap()
}

#[tokio::test(start_paused = true)]
async fn a_creation_slower_than_the_budget_is_uncertain_and_found_again() {
    let cloud = StandInCloud::new();
    let machines = machines(&cloud).with_budget(Duration::from_secs(60));
    cloud.trouble_next(Step::Read, Trouble::Slow(Duration::from_secs(61)));
    let request = cloud.request();
    let late = machines.create(&request, &key("slow-machine")).await;
    assert_eq!(late, Err(MachineError::ProvisioningUncertain));
    assert_eq!(cloud.bill().len(), 1);
    let made = machines
        .create(&request, &key("slow-machine"))
        .await
        .unwrap();
    assert_eq!(made.machine().id(), Some(cloud.bill()[0].0.as_str()));
    assert_eq!(cloud.bill().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_caller_that_stops_waiting_finds_its_machine_again() {
    let cloud = StandInCloud::new();
    let machines = machines(&cloud);
    cloud.trouble_next(Step::Read, Trouble::Slow(Duration::from_secs(5)));
    let (request, name) = (cloud.request(), key("left-behind"));
    let waiting = tokio::time::timeout(Duration::from_secs(1), machines.create(&request, &name));
    assert!(waiting.await.is_err());
    let found = machines
        .state(&MachineRef::new(name.clone()))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(found.machine.id(), Some(cloud.bill()[0].0.as_str()));
}

#[tokio::test]
async fn a_machine_that_is_not_what_was_asked_for_is_named_and_refused() {
    let cloud = StandInCloud::new();
    let machines = machines(&cloud);
    let name = key("another-image");
    let id = cloud.plant(Some(name.clone()));
    cloud.replace_template(&id);
    let made = machines.create(&cloud.request(), &name).await.unwrap();
    assert_eq!(made.refusal().unwrap().cause, RefusalCause::WrongImage);
    assert_eq!(made.machine().id(), Some(id.as_str()));
    machines.remove(made.machine()).await.unwrap();
    assert_eq!(cloud.bill(), []);
}

#[tokio::test]
async fn a_snapshot_holds_the_files_and_is_refused_when_too_large() {
    let cloud = StandInCloud::new();
    let machines = machines(&cloud);
    let request = cloud.request();
    let made = machines.create(&request, &key("with-files")).await.unwrap();
    let id = made.machine().id().unwrap();
    assert!(cloud.write_files(id, "first"));
    let saved = SnapshotKey::new("snapshot-one").unwrap();
    machines
        .take_snapshot(made.machine(), &saved)
        .await
        .unwrap();
    assert!(cloud.write_files(id, "second"));
    let from = request.clone().from_snapshot(saved);
    let restored = machines
        .create(&from, &key("restored-files"))
        .await
        .unwrap();
    let files = cloud.files(restored.machine().id().unwrap());
    assert_eq!(files.as_deref(), Some("first"));

    cloud.write_files(id, &"x".repeat(2000));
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
    cloud.write_files(ids.0, "all the work");
    let moving = MoveKey::new("one-chats-move").unwrap();
    let checkpoint = machines.leave(source.machine(), &moving).await.unwrap();
    assert!(!cloud.write_files(ids.0, "written too late"));
    machines
        .arrive(target.machine(), &checkpoint)
        .await
        .unwrap();
    assert!(!cloud.write_files(ids.1, "written too early"));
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
    assert!(cloud.write_files(ids.0, "more work"));
}

#[tokio::test]
async fn a_malformed_name_never_reaches_the_cloud() {
    for bad in ["", "short", "has space here", "slash/in/it", "ünïcödé-key"] {
        assert_eq!(MachineKey::new(bad), Err(MachineError::InvalidInput));
        let saved = format!(r#"{{"key":{bad:?},"id":"vm-1"}}"#);
        assert!(serde_json::from_str::<MachineRef>(&saved).is_err());
    }
    assert!(MachineKey::new("x".repeat(129)).is_err());
    let request: Result<MachineRequest, _> = MachineRequest::new(
        "stand-in@1",
        StandInCloud::new().request().lifetime(),
        Default::default(),
    );
    assert!(request
        .unwrap()
        .with_secrets(["ABSENT".to_owned()].into())
        .is_err());
}
