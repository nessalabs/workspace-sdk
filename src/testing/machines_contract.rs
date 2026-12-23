//! The tests every cloud adapter passes. They run through
//! [`CloudMachines`], as an application does, against a stand-in for the
//! cloud's own service: never against an account that bills.
//!
//! Each function is one test on an empty account, and panics when a rule of
//! `docs/state/machine-key.md` or `docs/state/machine-move.md` is broken. An
//! optional ability is tested only where [`IMachineCloud::limits`] offers it.
use super::{MemoryRetiredKeys, Step, Trouble};
use crate::{
    domain::machines::{
        Idempotency, Inventory, Labels, Lifetime, MachineError, MachineKey, MachineRef,
        MachineRequest, MachineSize, MachineState, MachineView, Made, MoveKey, Need, Network,
        Proven, Removal, SnapshotKey, StopReason,
    },
    ports::{IMachineCloud, IMachines},
    providers::CloudMachines,
};
use async_trait::async_trait;
use std::{
    collections::{BTreeMap, BTreeSet},
    future::Future,
    sync::Arc,
    time::Duration,
};

/// How often a test asks again before it says that asking again does not
/// help, and how long it waits in between.
const ATTEMPTS: usize = 20;
const PAUSE: Duration = Duration::from_millis(50);

/// An adapter under test, and the stand-in service behind it.
#[async_trait]
pub trait IContractCloud: Send + Sync {
    /// The adapter. Asked for twice, both reach the same account.
    fn cloud(&self) -> Arc<dyn IMachineCloud>;
    /// What an admitted machine is made from here.
    fn request(&self) -> MachineRequest;
    /// A lifetime this cloud does not enforce.
    fn unenforced(&self) -> Lifetime;
    /// A proof of something else than what [`Self::request`]'s machine runs.
    fn other_proof(&self) -> Proven;
    /// Make the next request of kind `step` to the service go wrong.
    fn trouble(&self, step: Step, trouble: Trouble);
    /// Let every [`Trouble::Late`] request take effect, and wait for it.
    async fn act_late(&self);
    /// How many requests the service was sent.
    fn asked(&self) -> usize;
    /// Every machine that bills now, with the key in its label.
    fn billed(&self) -> Vec<(String, Option<MachineKey>)>;
    /// Put a running machine in the account without the adapter, carrying
    /// `key` or none, and answer its id.
    fn plant(&self, key: Option<&MachineKey>) -> String;
}

/// Run every test of the contract, each as a `#[tokio::test]` of its own, on
/// what the expression answers: an [`IContractCloud`] with an empty account.
#[macro_export]
macro_rules! machines_contract {
    ($fresh:expr) => {
        $crate::machines_contract!(@each $fresh;
            what_a_cloud_cannot_do_is_told_first,
            a_key_names_one_machine,
            lost_answers_make_one_machine,
            several_machines_are_never_chosen_between,
            a_removed_machine_stays_removed,
            a_machine_given_up_while_it_is_made_is_removed,
            a_late_machine_is_swept,
            other_machines_are_never_touched,
            a_failed_read_is_never_an_empty_answer,
            nothing_happens_without_the_record_of_retired_keys,
            a_machine_is_held_to_its_proof,
            every_step_can_be_repeated,
            machines_are_found_by_label,
            a_snapshot_is_taken_once,
            a_held_machine_stays_stopped,
        );
    };
    (@each $fresh:expr; $($case:ident,)*) => {
        $(
            #[tokio::test]
            async fn $case() {
                let subject = $fresh;
                $crate::testing::machines_contract::$case(&subject).await;
            }
        )*
    };
}

fn key(name: &str) -> MachineKey {
    MachineKey::new(format!("contract-{name}")).expect("a valid key")
}
/// The application's side: its record of retired keys, and one client.
struct Application {
    retired: Arc<MemoryRetiredKeys>,
    machines: CloudMachines,
}
impl Application {
    fn new(subject: &dyn IContractCloud) -> Self {
        let retired = Arc::new(MemoryRetiredKeys::default());
        Self {
            machines: CloudMachines::new(subject.cloud(), retired.clone()),
            retired,
        }
    }
    /// The same application after a restart.
    fn restarted(&self, subject: &dyn IContractCloud) -> Self {
        Self {
            machines: CloudMachines::new(subject.cloud(), self.retired.clone()),
            retired: self.retired.clone(),
        }
    }
    async fn make(&self, subject: &dyn IContractCloud, key: &MachineKey) -> Made {
        let request = subject.request();
        let made = again(|| self.machines.create(&request, key)).await;
        assert_eq!(made.refusal(), None);
        assert_eq!(made.machine().key(), key);
        made
    }
    async fn view(&self, machine: &MachineRef) -> Option<MachineView> {
        self.machines.state(machine).await.expect("a working read")
    }
    async fn reaches(&self, machine: &MachineRef, wanted: MachineState) {
        for _ in 0..ATTEMPTS {
            if self.view(machine).await.map(|view| view.state) == Some(wanted) {
                return;
            }
            tokio::time::sleep(PAUSE).await;
        }
        panic!("it never became {wanted:?}");
    }
    async fn remove(&self, machine: &MachineRef) {
        for _ in 0..ATTEMPTS {
            if let Ok(Removal::Removed | Removal::NotFound) = self.machines.remove(machine).await {
                return;
            }
            tokio::time::sleep(PAUSE).await;
        }
        panic!("it was never removed");
    }
    async fn listed(&self) -> Inventory {
        self.machines
            .list(&Labels::default())
            .await
            .expect("a working list")
    }
}
/// Ask until it is answered.
async fn again<T, F: Future<Output = Result<T, MachineError>>>(ask: impl Fn() -> F) -> T {
    let mut last = None;
    for _ in 0..ATTEMPTS {
        match ask().await {
            Ok(answer) => return answer,
            Err(error) => last = Some(error),
        }
        tokio::time::sleep(PAUSE).await;
    }
    panic!("asking again never helped: {last:?}");
}
/// The machines that bill under `key`.
fn under(subject: &dyn IContractCloud, key: &MachineKey) -> Vec<String> {
    subject
        .billed()
        .into_iter()
        .filter(|(_, carried)| carried.as_ref() == Some(key))
        .map(|(id, _)| id)
        .collect()
}

/// MACHINE-007: a request the cloud cannot meet is refused before it is
/// asked, and one it says it can is met.
pub async fn what_a_cloud_cannot_do_is_told_first(subject: &dyn IContractCloud) {
    let app = Application::new(subject);
    let machines = &app.machines;
    let limits = machines.limits();
    let plain = subject.request();
    let copy = |lifetime| {
        MachineRequest::new(plain.template(), lifetime, plain.variables().clone()).unwrap()
    };
    let name = plain.variables().keys().next().cloned();
    let mut unmet = vec![
        (copy(subject.unenforced()), Need::Lifetime),
        (
            plain.clone().with_size(MachineSize {
                milli_cpus: 1,
                memory_mib: 1,
                disk_gib: 1,
            }),
            Need::Size,
        ),
    ];
    if let (false, Some(name)) = (limits.secrets, name) {
        let secret = plain.clone().with_secrets(BTreeSet::from([name])).unwrap();
        unmet.push((secret, Need::Secrets));
    }
    if !limits.network {
        let closed = Network::Only(BTreeSet::new());
        unmet.push((plain.clone().with_network(closed).unwrap(), Need::Network));
    }
    let snapshot = SnapshotKey::new("contract-snapshot").unwrap();
    if limits.snapshots.is_none() {
        unmet.push((
            plain.clone().from_snapshot(snapshot.clone()),
            Need::Snapshots,
        ));
    }
    let made = app.make(subject, &key("first")).await;
    let before = subject.asked();
    for (request, need) in &unmet {
        let refused = MachineError::NotOffered(*need);
        assert_eq!(machines.prepare(request).await, Err(refused.clone()));
        let create = machines.create(request, &key("unmet")).await;
        assert_eq!(create, Err(refused.clone()));
        let ready = machines.ready(request, made.machine(), made.proven()).await;
        assert_eq!(ready, Err(refused));
    }
    let (machine, moving) = (made.machine(), MoveKey::new("contract-move").unwrap());
    if limits.snapshots.is_none() {
        let refused = MachineError::NotOffered(Need::Snapshots);
        let taken = machines.take_snapshot(machine, &snapshot).await;
        assert_eq!(taken, Err(refused.clone()));
        assert_eq!(machines.snapshots().await, Err(refused.clone()));
        assert_eq!(machines.delete_snapshot(&snapshot).await, Err(refused));
    }
    if !limits.moves {
        let refused = MachineError::NotOffered(Need::Moves);
        let left = machines.leave(machine, &moving).await;
        assert_eq!(left, Err(refused.clone()));
        assert_eq!(machines.release(machine, &moving).await, Err(refused));
    }
    if !limits.connections {
        let refused = MachineError::NotOffered(Need::Connections);
        assert_eq!(machines.connect(machine, None).await.err(), Some(refused));
    }
    assert_eq!(subject.asked(), before, "the cloud was asked");

    machines.prepare(&plain).await.unwrap();
    for (index, offer) in limits.sizes.iter().enumerate() {
        let sized = plain.clone().with_size(MachineSize {
            milli_cpus: offer.milli_cpus,
            memory_mib: offer.memory_mib,
            disk_gib: offer.max_disk_gib,
        });
        let made = machines
            .create(&sized, &key(&format!("size-{index}")))
            .await
            .unwrap();
        assert_eq!(made.refusal(), None);
    }
}

/// MACHINE-001, MACHINE-002: a key names one machine, on every attempt and
/// after a restart, whether or not its id was kept.
pub async fn a_key_names_one_machine(subject: &dyn IContractCloud) {
    let app = Application::new(subject);
    let key = key("one-machine");
    let unknown = MachineRef::new(key.clone());
    assert_eq!(app.view(&unknown).await, None);
    let stopped = app.machines.stop(&unknown, StopReason::Closed).await;
    assert_eq!(stopped, Err(MachineError::Missing));

    let made = app.make(subject, &key).await;
    let app = app.restarted(subject);
    assert_eq!(app.make(subject, &key).await, made);
    assert_eq!(under(subject, &key).len(), 1);
    let by_key = app.view(&unknown).await.unwrap();
    assert_eq!(&by_key.machine, made.machine());
    assert_eq!(app.view(made.machine()).await, Some(by_key.clone()));
    assert_eq!(app.listed().await.machines, [by_key]);

    if app.machines.limits().idempotency == Idempotency::Native {
        let other = self::key("at-once");
        let request = subject.request();
        let (one, two) = tokio::join!(
            app.machines.create(&request, &other),
            app.machines.create(&request, &other)
        );
        assert_eq!(one.unwrap().machine(), two.unwrap().machine());
        assert_eq!(under(subject, &other).len(), 1);
    }
}

/// MACHINE-001, MACHINE-002: whatever goes wrong while a machine is asked
/// for, asking again answers the one machine there is.
pub async fn lost_answers_make_one_machine(subject: &dyn IContractCloud) {
    let app = Application::new(subject);
    for step in [Step::List, Step::Create, Step::Read] {
        for (index, trouble) in Trouble::PASSING.into_iter().enumerate() {
            let key = key(&format!("{step:?}-{index}"));
            subject.trouble(step, trouble);
            let made = app.make(subject, &key).await;
            let billed = under(subject, &key);
            assert_eq!(billed.len(), 1, "{step:?} {trouble:?}");
            assert_eq!(made.machine().id(), Some(billed[0].as_str()));
            // The same when there is already one to be found.
            if step != Step::Create {
                subject.trouble(step, trouble);
                assert_eq!(app.make(subject, &key).await, made);
                assert_eq!(under(subject, &key), billed, "{step:?} {trouble:?}");
            }
        }
    }
    assert!(
        subject.billed().iter().all(|(_, key)| key.is_some()),
        "a machine carries no key"
    );
}

/// MACHINE-003: several machines under one key are all shown, none is
/// chosen, and all are removed.
pub async fn several_machines_are_never_chosen_between(subject: &dyn IContractCloud) {
    let app = Application::new(subject);
    let key = key("several");
    let twins = BTreeSet::from([subject.plant(Some(&key)), subject.plant(Some(&key))]);
    let machine = MachineRef::new(key.clone());
    let ambiguous = MachineError::Ambiguous;
    let created = app.machines.create(&subject.request(), &key).await;
    assert_eq!(created, Err(ambiguous.clone()));
    assert_eq!(app.machines.state(&machine).await, Err(ambiguous.clone()));
    let stopped = app.machines.stop(&machine, StopReason::Closed).await;
    assert_eq!(stopped, Err(ambiguous));
    let shown: BTreeSet<_> = app
        .listed()
        .await
        .machines
        .into_iter()
        .filter_map(|view| view.machine.id().map(str::to_owned))
        .collect();
    assert_eq!(shown, twins);
    // Even from the id of one of them.
    let one = machine.with_id(twins.first().unwrap());
    app.remove(&one).await;
    assert_eq!(under(subject, &key), Vec::<String>::new());
}

/// MACHINE-004: a removed machine stays removed, whoever asks for it again
/// and whatever went wrong while it was removed.
pub async fn a_removed_machine_stays_removed(subject: &dyn IContractCloud) {
    let app = Application::new(subject);
    let request = subject.request();
    for step in [Step::Delete, Step::List, Step::Read] {
        for (index, trouble) in Trouble::PASSING.into_iter().enumerate() {
            let key = key(&format!("gone-{step:?}-{index}"));
            let made = app.make(subject, &key).await;
            subject.trouble(step, trouble);
            let _ = app.machines.remove(made.machine()).await;
            // Given up from the first ask, whatever it answered.
            let app = app.restarted(subject);
            let retired = MachineError::KeyRetired;
            let created = app.machines.create(&request, &key).await;
            assert_eq!(created, Err(retired.clone()), "{step:?} {trouble:?}");
            let ready = app
                .machines
                .ready(&request, made.machine(), made.proven())
                .await;
            assert_eq!(ready, Err(retired));
            app.remove(made.machine()).await;
            assert_eq!(under(subject, &key), Vec::<String>::new());
            assert_eq!(app.view(made.machine()).await, None);
            let again = app.machines.remove(&MachineRef::new(key)).await;
            assert_eq!(again, Ok(Removal::NotFound));
        }
    }
}

/// MACHINE-004: a machine given up while it was still being made is never
/// handed out, and does not stay.
pub async fn a_machine_given_up_while_it_is_made_is_removed(subject: &dyn IContractCloud) {
    let app = Application::new(subject);
    let key = key("given-up");
    let machine = MachineRef::new(key.clone());
    subject.trouble(Step::Create, Trouble::Slow(Duration::from_millis(600)));
    let request = subject.request();
    let (created, removed) = tokio::join!(app.machines.create(&request, &key), async {
        tokio::time::sleep(Duration::from_millis(200)).await;
        app.machines.remove(&machine).await
    });
    assert_eq!(created, Err(MachineError::KeyRetired));
    assert_eq!(removed, Ok(Removal::NotFound));
    app.remove(&machine).await;
    assert_eq!(under(subject, &key), Vec::<String>::new());
}

/// MACHINE-005: a machine that appears after its key was given up is shown
/// as retired, and can be removed by whoever finds it. One that appears
/// beside another is shown too.
pub async fn a_late_machine_is_swept(subject: &dyn IContractCloud) {
    let app = Application::new(subject);
    let key = key("late");
    let machine = MachineRef::new(key.clone());
    subject.trouble(Step::Create, Trouble::Late);
    let created = app.machines.create(&subject.request(), &key).await;
    assert_eq!(created, Err(MachineError::ProvisioningUncertain));
    assert_eq!(app.machines.remove(&machine).await, Ok(Removal::NotFound));
    subject.act_late().await;
    assert_eq!(under(subject, &key).len(), 1);
    let listed = app.restarted(subject).listed().await.machines;
    assert_eq!(listed.len(), 1);
    assert!(listed[0].retired);
    app.remove(&listed[0].machine).await;
    assert_eq!(under(subject, &key), Vec::<String>::new());

    let beside = self::key("late-beside");
    subject.trouble(Step::Create, Trouble::Late);
    let lost = app.machines.create(&subject.request(), &beside).await;
    assert_eq!(lost, Err(MachineError::ProvisioningUncertain));
    app.make(subject, &beside).await;
    subject.act_late().await;
    let billed = under(subject, &beside).len();
    if app.machines.limits().idempotency == Idempotency::Native {
        assert_eq!(billed, 1);
    }
    assert_eq!(app.listed().await.machines.len(), billed);
    app.remove(&MachineRef::new(beside.clone())).await;
    assert_eq!(under(subject, &beside), Vec::<String>::new());
}

/// MACHINE-006: a machine that does not carry the key is never changed, even
/// by its id.
pub async fn other_machines_are_never_touched(subject: &dyn IContractCloud) {
    let app = Application::new(subject);
    let theirs = subject.plant(None);
    let other = key("another");
    let another = app.make(subject, &other).await;
    let request = subject.request();
    for id in [theirs.as_str(), another.machine().id().unwrap()] {
        let wrong = MachineRef::new(key("wrong-id")).with_id(id);
        let refused = |answer: Result<(), MachineError>| {
            assert!(
                matches!(answer, Err(MachineError::AdmissionRejected(_))),
                "{answer:?}"
            );
        };
        refused(app.machines.stop(&wrong, StopReason::Closed).await);
        refused(app.machines.state(&wrong).await.map(drop));
        refused(app.machines.ready(&request, &wrong, another.proven()).await);
    }
    for id in [theirs.as_str(), another.machine().id().unwrap()] {
        let wrong = MachineRef::new(key("wrong-removal")).with_id(id);
        let removed = app.machines.remove(&wrong).await;
        assert!(
            matches!(removed, Err(MachineError::AdmissionRejected(_))),
            "{removed:?}"
        );
    }
    let listed = app.listed().await;
    assert_eq!(listed.unkeyed, [theirs]);
    assert_eq!(listed.machines.len(), 1);
    assert_eq!(listed.machines[0].state, MachineState::Running);
    assert!(!listed.machines[0].retired);
}

/// MACHINE-008: a cloud that cannot be read is never answered as one with
/// nothing in it.
pub async fn a_failed_read_is_never_an_empty_answer(subject: &dyn IContractCloud) {
    let app = Application::new(subject);
    let key = key("unread");
    let made = app.make(subject, &key).await;
    for trouble in [
        Trouble::Offline,
        Trouble::Refuse,
        Trouble::AnswerBadly,
        Trouble::LoseAnswer,
    ] {
        subject.trouble(Step::List, trouble);
        let listed = app.machines.list(&Labels::default()).await;
        assert!(listed.is_err(), "{trouble:?}");
        subject.trouble(Step::List, trouble);
        let found = app.machines.state(&MachineRef::new(key.clone())).await;
        assert!(found.is_err(), "{trouble:?}");
        subject.trouble(Step::Read, trouble);
        let read = app.machines.state(made.machine()).await;
        assert!(read.is_err(), "{trouble:?}");
    }
}

/// MACHINE-004: with the application's own record down, no machine is made,
/// used or deleted, and none is shown as if it were not retired.
pub async fn nothing_happens_without_the_record_of_retired_keys(subject: &dyn IContractCloud) {
    let app = Application::new(subject);
    let made = app.make(subject, &key("recorded")).await;
    let billed = subject.billed();
    let request = subject.request();
    app.retired.break_down(true);
    let broken = MachineError::Records;
    let before = subject.asked();
    let created = app.machines.create(&request, &key("unrecorded")).await;
    assert_eq!(created, Err(broken.clone()));
    let ready = app
        .machines
        .ready(&request, made.machine(), made.proven())
        .await;
    assert_eq!(ready, Err(broken.clone()));
    let removed = app.machines.remove(made.machine()).await;
    assert_eq!(removed, Err(broken.clone()));
    assert_eq!(subject.asked(), before, "the cloud was asked");
    let listed = app.machines.list(&Labels::default()).await;
    assert_eq!(listed, Err(broken));
    assert_eq!(subject.billed(), billed);
    app.retired.break_down(false);
    app.remove(made.machine()).await;
}

/// A machine is ready only when it still runs exactly what it was proven to,
/// and a proof survives being saved.
pub async fn a_machine_is_held_to_its_proof(subject: &dyn IContractCloud) {
    let app = Application::new(subject);
    let made = app.make(subject, &key("proven")).await;
    let request = subject.request();
    let saved = serde_json::to_string(&(made.machine(), made.proven())).unwrap();
    let (machine, proven): (MachineRef, Proven) = serde_json::from_str(&saved).unwrap();
    app.machines
        .ready(&request, &machine, &proven)
        .await
        .unwrap();
    let other = app
        .machines
        .ready(&request, &machine, &subject.other_proof())
        .await;
    assert!(
        matches!(other, Err(MachineError::AdmissionRejected(_))),
        "{other:?}"
    );
}

/// MACHINE-009: stopping and waking can be asked again after anything, and
/// asked twice.
pub async fn every_step_can_be_repeated(subject: &dyn IContractCloud) {
    let app = Application::new(subject);
    let made = app.make(subject, &key("repeated")).await;
    let (machine, request) = (made.machine(), subject.request());
    let machines = &app.machines;
    for trouble in Trouble::PASSING {
        for step in [Step::Stop, Step::Read] {
            subject.trouble(step, trouble);
            again(|| machines.stop(machine, StopReason::Idle)).await;
            app.reaches(machine, MachineState::Stopped).await;
            again(|| machines.stop(machine, StopReason::Idle)).await;
            app.reaches(machine, MachineState::Stopped).await;
            if machines.limits().connections {
                let resting = machines.connect(machine, None).await.err();
                assert_eq!(resting, Some(MachineError::NotRunning));
            }
            let step = if step == Step::Stop {
                Step::Start
            } else {
                step
            };
            subject.trouble(step, trouble);
            again(|| machines.ready(&request, machine, made.proven())).await;
            app.reaches(machine, MachineState::Running).await;
        }
    }
    assert_eq!(under(subject, machine.key()).len(), 1);
}

/// A group of machines is found again by the caller's labels, and a machine
/// with no key is shown apart.
pub async fn machines_are_found_by_label(subject: &dyn IContractCloud) {
    let app = Application::new(subject);
    let group = |name: &str| {
        Labels::new(BTreeMap::from([
            ("group".into(), name.into()),
            ("purpose".into(), "contract".into()),
        ]))
        .unwrap()
    };
    for name in ["blue", "green"] {
        let request = subject.request().with_labels(group(name));
        app.machines.create(&request, &key(name)).await.unwrap();
    }
    let theirs = subject.plant(None);
    let blue = app.machines.list(&group("blue")).await.unwrap();
    assert_eq!(blue.unkeyed, Vec::<String>::new());
    assert_eq!(blue.machines.len(), 1);
    assert_eq!(blue.machines[0].machine.key(), &key("blue"));
    assert_eq!(blue.machines[0].labels, group("blue"));
    let red = app.machines.list(&group("red")).await.unwrap();
    assert_eq!(red, Inventory::default());
    let all = app.listed().await;
    assert_eq!((all.machines.len(), all.unkeyed), (2, vec![theirs]));
}

/// MACHINE-009, where snapshots are offered: a snapshot is taken once,
/// restored under a key like any machine, and gone once deleted.
pub async fn a_snapshot_is_taken_once(subject: &dyn IContractCloud) {
    let app = Application::new(subject);
    let machines = &app.machines;
    if machines.limits().snapshots.is_none() {
        return;
    }
    let made = app.make(subject, &key("saved")).await;
    let machine = made.machine();
    for step in [Step::TakeSnapshot, Step::ListSnapshots] {
        for (index, trouble) in Trouble::PASSING.into_iter().enumerate() {
            let name = SnapshotKey::new(format!("contract-{step:?}-{index}")).unwrap();
            subject.trouble(step, trouble);
            let taken = again(|| machines.take_snapshot(machine, &name)).await;
            assert_eq!(machines.take_snapshot(machine, &name).await, Ok(taken));
            let kept = machines.snapshots().await.unwrap();
            let copies = kept.iter().filter(|s| s.key == name).count();
            assert_eq!(copies, 1, "{step:?} {trouble:?}");

            let restored = key(&format!("restored-{step:?}-{index}"));
            let request = subject.request().from_snapshot(name.clone());
            let first = machines.create(&request, &restored).await.unwrap();
            subject.trouble(Step::DeleteSnapshot, trouble);
            again(|| machines.delete_snapshot(&name)).await;
            machines.delete_snapshot(&name).await.unwrap();
            let kept = machines.snapshots().await.unwrap();
            assert!(kept.iter().all(|s| s.key != name));
            // The machine made from it is still the key's machine.
            assert_eq!(machines.create(&request, &restored).await, Ok(first));
            let nothing = machines
                .create(&request, &key(&format!("too-late-{step:?}-{index}")))
                .await;
            assert_eq!(nothing, Err(MachineError::Missing));
        }
    }
}

/// MOVE-001, where moves are offered: a machine held for a move cannot be
/// made ready or connected to by anyone until that move releases it, and each
/// step can be repeated.
pub async fn a_held_machine_stays_stopped(subject: &dyn IContractCloud) {
    let app = Application::new(subject);
    let machines = &app.machines;
    if !machines.limits().moves {
        return;
    }
    let request = subject.request();
    for (index, trouble) in Trouble::PASSING.into_iter().enumerate() {
        let source = app.make(subject, &key(&format!("source-{index}"))).await;
        let target = app.make(subject, &key(&format!("target-{index}"))).await;
        let moving = MoveKey::new(format!("contract-move-{index}")).unwrap();
        let other = MoveKey::new(format!("contract-other-{index}")).unwrap();
        let held = MachineError::Held;

        subject.trouble(Step::Leave, trouble);
        let checkpoint = again(|| machines.leave(source.machine(), &moving)).await;
        let repeated = machines.leave(source.machine(), &moving).await;
        assert_eq!(repeated.as_ref(), Ok(&checkpoint));
        let itself = machines.arrive(source.machine(), &checkpoint).await;
        assert_eq!(itself, Err(MachineError::InvalidInput));
        subject.trouble(Step::Arrive, trouble);
        again(|| machines.arrive(target.machine(), &checkpoint)).await;
        machines
            .arrive(target.machine(), &checkpoint)
            .await
            .unwrap();
        for made in [&source, &target] {
            // Whoever asks, also after a restart.
            let app = app.restarted(subject);
            let ready = app
                .machines
                .ready(&request, made.machine(), made.proven())
                .await;
            assert_eq!(ready, Err(held.clone()));
            let connected = app.machines.connect(made.machine(), None).await;
            assert_eq!(connected.err(), Some(held.clone()));
            let left = app.machines.leave(made.machine(), &other).await;
            assert_eq!(left, Err(held.clone()));
            let released = app.machines.release(made.machine(), &other).await;
            assert_eq!(released, Err(held.clone()));
            let view = app.view(made.machine()).await.unwrap();
            assert_eq!(view.state, MachineState::Stopped);
            assert_eq!(view.hold.as_ref(), Some(&moving));
        }

        // Moved: the destination works, the source never does again.
        subject.trouble(Step::Release, trouble);
        again(|| machines.release(target.machine(), &moving)).await;
        machines.release(target.machine(), &moving).await.unwrap();
        machines
            .ready(&request, target.machine(), target.proven())
            .await
            .unwrap();
        let woken = machines
            .ready(&request, source.machine(), source.proven())
            .await;
        assert_eq!(woken, Err(held));
        app.remove(source.machine()).await;
        assert_eq!(under(subject, source.machine().key()), Vec::<String>::new());
    }
}
