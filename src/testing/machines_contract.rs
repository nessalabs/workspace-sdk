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
        Applied, Idempotency, Inventory, Labels, Lifetime, MachineCheckpoint, MachineError,
        MachineKey, MachineRef, MachineRequest, MachineSize, MachineState, MachineView, Made,
        MoveKey, Need, Network, NetworkControl, Proven, RefusalCause, Removal, Snapshot,
        SnapshotKey, StopReason,
    },
    ports::{IMachineCloud, IMachines, IRetiredKeys},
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
/// More machines than a stand-in service should answer on one page.
const MANY: usize = 9;

/// What a cloud's service was told to give one machine.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Given {
    /// How long it lets the machine run, or rest unused:
    /// [`Lifetime::Unlimited`] when it was given no limit.
    pub lifetime: Option<Lifetime>,
    /// The variables it shows to whoever reads the account.
    pub shown: BTreeMap<String, String>,
    /// The variables it only gives to the machine.
    pub secret: BTreeMap<String, String>,
    /// The shape, if one was named.
    pub size: Option<MachineSize>,
    /// Where it lets the machine connect to.
    pub network: Network,
}

/// An adapter under test, and the stand-in service behind it.
#[async_trait]
pub trait IContractCloud: Send + Sync {
    /// The adapter.
    type Cloud: IMachineCloud + 'static;
    /// The adapter. Asked for twice, both reach the same account.
    fn cloud(&self) -> Self::Cloud;
    /// What an admitted machine is made from here, with at least one
    /// variable.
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
    /// The same, of a machine that runs something else than
    /// [`Self::request`] asks for.
    fn plant_other(&self, key: &MachineKey) -> String;
    /// A template the service can say it does not know, or `None` where it
    /// only finds out while it makes a machine.
    fn unknown_template(&self) -> Option<String>;
    /// What the service was told to give machine `id`.
    fn given(&self, id: &str) -> Option<Given>;
    /// The machines a connection was opened towards, in order.
    fn dialed(&self) -> Vec<String>;
    /// What machine `id` holds. Asked only where snapshots or moves are
    /// offered.
    fn files(&self, _id: &str) -> Option<String> {
        None
    }
    /// Work in machine `id`, so that it holds `files`, and answer whether it
    /// ran. Asked only where snapshots or moves are offered.
    fn work(&self, _id: &str, _files: &str) -> bool {
        false
    }
}

/// Run every test of the contract, each as a `#[tokio::test]` of its own, on
/// what the expression answers: an [`IContractCloud`] with an empty account.
///
/// The crate that uses it needs the `testing` feature, `tokio` with `macros`
/// and `rt` among its test dependencies, and `async-trait` to implement
/// [`IContractCloud`]. The expression may `.await`.
#[macro_export]
macro_rules! machines_contract {
    ($fresh:expr) => {
        $crate::machines_contract!(@each $fresh;
            what_a_cloud_cannot_do_is_told_first,
            a_machine_is_given_what_was_asked_for,
            a_connection_goes_to_the_machine_asked_for,
            a_machine_that_is_not_what_was_asked_for_is_refused,
            an_error_that_says_nothing_happened_is_true,
            a_key_names_one_machine,
            the_longest_key_is_kept_whole,
            lost_answers_make_one_machine,
            several_machines_are_never_chosen_between,
            a_removed_machine_stays_removed,
            a_machine_given_up_while_it_is_made_is_removed,
            a_late_machine_is_swept,
            other_machines_are_never_touched,
            a_failed_read_is_never_an_empty_answer,
            a_refused_credential_is_told_as_one,
            nothing_happens_without_the_record_of_retired_keys,
            a_machine_is_held_to_its_proof,
            every_step_can_be_repeated,
            every_machine_is_listed,
            machines_are_found_by_label,
            a_snapshot_is_taken_once,
            a_held_machine_stays_stopped,
            a_late_step_never_undoes_a_move,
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
fn client(subject: &impl IContractCloud, retired: &Arc<MemoryRetiredKeys>) -> CloudMachines {
    CloudMachines::builder(subject.cloud(), retired.clone())
        .build()
        .expect("a valid budget")
}
fn id(made: &Made) -> &str {
    made.machine().id().expect("a made machine has an id")
}
/// The application's side: its record of retired keys, and one client.
struct Application {
    retired: Arc<MemoryRetiredKeys>,
    machines: CloudMachines,
}
impl Application {
    fn new(subject: &impl IContractCloud) -> Self {
        let retired = Arc::new(MemoryRetiredKeys::default());
        Self {
            machines: client(subject, &retired),
            retired,
        }
    }
    /// The same application after a restart.
    fn restarted(&self, subject: &impl IContractCloud) -> Self {
        Self {
            machines: client(subject, &self.retired),
            retired: self.retired.clone(),
        }
    }
    async fn make(&self, subject: &impl IContractCloud, key: &MachineKey) -> Made {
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
fn under(subject: &impl IContractCloud, key: &MachineKey) -> Vec<String> {
    subject
        .billed()
        .into_iter()
        .filter(|(_, carried)| carried.as_ref() == Some(key))
        .map(|(id, _)| id)
        .collect()
}

/// MACHINE-007: a request the cloud cannot meet is refused before it is
/// asked, and one it says it can is met.
pub async fn what_a_cloud_cannot_do_is_told_first(subject: &impl IContractCloud) {
    let app = Application::new(subject);
    let machines = &app.machines;
    let limits = machines.limits();
    let plain = subject.request();
    let change = || plain.clone().into_builder();
    let otherwise = MachineRequest::builder(plain.template(), subject.unenforced());
    let mut unmet = vec![
        (otherwise, Need::Lifetime),
        (
            change().size(MachineSize {
                milli_cpus: 1,
                memory_mib: 1,
                disk_gib: 1,
            }),
            Need::Size,
        ),
    ];
    if !limits.secrets {
        let secret = change().secrets(BTreeSet::from([variable(&plain)]));
        unmet.push((secret, Need::Secrets));
    }
    if limits.network != NetworkControl::Outside {
        let closed = Network::Only(BTreeSet::new());
        unmet.push((change().network(closed), Need::Network));
    }
    let snapshot = SnapshotKey::new("contract-snapshot").unwrap();
    if limits.snapshots.is_none() {
        let never_taken = Snapshot {
            key: snapshot.clone(),
            machine: key("never-saved"),
            id: "snapshot-1".into(),
            bytes: None,
            digest: None,
        };
        unmet.push((change().snapshot(never_taken), Need::Snapshots));
    }
    let made = app.make(subject, &key("first")).await;
    let before = subject.asked();
    for (request, need) in unmet {
        let request = &request.build().unwrap();
        let refused = MachineError::NotOffered(need);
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
        let checkpoint = MachineCheckpoint {
            moving: moving.clone(),
            from: key("elsewhere"),
            location: "checkpoint-1".into(),
            digest: "none".into(),
        };
        let arrived = machines.arrive(machine, &checkpoint).await;
        assert_eq!(arrived, Err(refused.clone()));
        assert_eq!(machines.release(machine, &moving).await, Err(refused));
    }
    if !limits.connections {
        let refused = MachineError::NotOffered(Need::Connections);
        assert_eq!(machines.connect(machine, None).await.err(), Some(refused));
    }
    assert_eq!(subject.asked(), before, "the cloud was asked");

    machines.prepare(&plain).await.unwrap();
    if let Some(unknown) = subject.unknown_template() {
        let unknown = MachineRequest::builder(unknown, plain.lifetime());
        let unknown = machines.prepare(&unknown.build().unwrap()).await;
        assert_eq!(unknown, Err(MachineError::Missing));
    }
}
/// The name of a variable `request` holds.
fn variable(request: &MachineRequest) -> String {
    let name = request.variables().keys().next();
    name.expect("the contract's request holds a variable")
        .clone()
}

/// MACHINE-007: whatever a cloud says it can do reaches the machine: its
/// variables, each size, a secret nobody is shown, a network rule.
pub async fn a_machine_is_given_what_was_asked_for(subject: &impl IContractCloud) {
    let app = Application::new(subject);
    let limits = app.machines.limits();
    let plain = subject.request();
    let change = || plain.clone().into_builder();
    let mut requests = vec![change()];
    for offer in &limits.sizes {
        for disk_gib in [offer.min_disk_gib, offer.max_disk_gib] {
            requests.push(change().size(MachineSize {
                milli_cpus: offer.milli_cpus,
                memory_mib: offer.memory_mib,
                disk_gib,
            }));
        }
    }
    if limits.secrets {
        requests.push(change().secrets(BTreeSet::from([variable(&plain)])));
    }
    if limits.network == NetworkControl::Outside {
        requests.push(change().network(Network::Only(BTreeSet::new())));
        let one = BTreeSet::from(["example.com:443".to_owned()]);
        requests.push(change().network(Network::Only(one)));
    }
    for (index, request) in requests.into_iter().enumerate() {
        let request = request.build().unwrap();
        let made = app
            .machines
            .create(&request, &key(&format!("given-{index}")))
            .await
            .unwrap();
        assert_eq!(made.refusal(), None);
        let given = subject.given(id(&made)).expect("it exists");
        assert_eq!(given.lifetime, Some(request.lifetime()));
        let secret = |name: &String| request.secrets().contains(name);
        for (name, value) in request.variables() {
            let (told, hidden) = match secret(name) {
                true => (&given.secret, &given.shown),
                false => (&given.shown, &given.secret),
            };
            assert_eq!(told.get(name), Some(value), "{name}");
            assert_eq!(hidden.get(name), None, "{name}");
        }
        if request.size().is_some() {
            assert_eq!(given.size, request.size());
        }
        assert_eq!(&given.network, request.network());
    }
}

/// A machine that runs something else than was asked for is named and
/// refused, whether it was found or is being asked for again.
pub async fn a_machine_that_is_not_what_was_asked_for_is_refused(subject: &impl IContractCloud) {
    let app = Application::new(subject);
    let key = key("something-else");
    let planted = subject.plant_other(&key);
    for _ in 0..2 {
        let made = app.machines.create(&subject.request(), &key).await.unwrap();
        assert_eq!(id(&made), planted);
        assert!(made.refusal().is_some(), "it was admitted");
    }
    app.remove(&MachineRef::new(key.clone())).await;
    assert_eq!(under(subject, &key), Vec::<String>::new());
}

/// Everything about one machine that a caller could tell changed.
async fn standing(app: &Application, subject: &impl IContractCloud, key: &MachineKey) -> String {
    let retired = app.retired.retired(std::slice::from_ref(key)).await;
    let view = app.view(&MachineRef::new(key.clone())).await;
    let limits = app.machines.limits();
    let snapshots = match limits.snapshots {
        Some(_) => app.machines.snapshots().await.expect("a working list"),
        None => Vec::new(),
    };
    let billed = under(subject, key);
    let files: Vec<_> = match limits.snapshots.is_some() || limits.moves {
        true => billed.iter().map(|id| subject.files(id)).collect(),
        false => Vec::new(),
    };
    format!("{retired:?} {view:?} {snapshots:?} {billed:?} {files:?}")
}
/// An application whose errors about one machine are checked.
struct Honest<'a, S> {
    app: &'a Application,
    subject: &'a S,
    key: &'a MachineKey,
}
impl<S: IContractCloud> Honest<'_, S> {
    /// Ask until it is answered, the first time with `troubles`. An error
    /// that says that nothing happened is checked every time.
    async fn asks<T, F: Future<Output = Result<T, MachineError>>>(
        &self,
        troubles: &[(Step, Trouble)],
        ask: impl Fn() -> F,
    ) -> T {
        let mut troubles = troubles;
        let mut last = None;
        for _ in 0..ATTEMPTS {
            let before = standing(self.app, self.subject, self.key).await;
            for (step, trouble) in std::mem::take(&mut troubles) {
                self.subject.trouble(*step, *trouble);
            }
            let error = match ask().await {
                Ok(answer) => return answer,
                Err(error) => error,
            };
            if error.applied() == Applied::No {
                let after = standing(self.app, self.subject, self.key).await;
                assert_eq!(after, before, "{error:?} says that nothing happened");
            }
            let judged = matches!(error, MachineError::AdmissionRejected(_));
            assert!(!judged, "{error:?} is a verdict on a good machine");
            last = Some(error);
            tokio::time::sleep(PAUSE).await;
        }
        panic!("asking again never helped: {last:?}");
    }
}
/// MACHINE-011, MACHINE-012: whatever goes wrong with one request of an operation, after
/// others of it took effect, [`MachineError::applied`] never says `No` when
/// something changed, and no failure is told as a refusal of the machine.
pub async fn an_error_that_says_nothing_happened_is_true(subject: &impl IContractCloud) {
    let app = &Application::new(subject);
    let machines = &app.machines;
    let request = &subject.request();
    for (index, trouble) in Trouble::PASSING.into_iter().enumerate() {
        let key = |name: &str| key(&format!("truth-{name}-{index}"));
        // The machine was made without an answer, and is read after that.
        for (name, first) in [("lost", Trouble::LoseAnswer), ("made", Trouble::Nothing)] {
            let key = &key(name);
            let honest = Honest { app, subject, key };
            let troubles = [(Step::Create, first), (Step::Read, trouble)];
            let create = || machines.create(request, key);
            let made = honest.asks(&troubles, create).await;
            let refusal = made.refusal();
            assert_eq!(refusal, None, "a verdict on a good machine");
        }

        let made = app.make(subject, &key("lost")).await;
        let (machine, key) = (made.machine(), made.machine().key());
        let honest = Honest { app, subject, key };
        for step in [Step::Read, Step::Stop] {
            let stop = || machines.stop(machine, StopReason::Idle);
            honest.asks(&[(step, trouble)], stop).await;
        }
        app.reaches(machine, MachineState::Stopped).await;
        // Its first read finds the machine, and the next ones judge it.
        let (first, next) = ((Step::Read, trouble), (Step::Read, Trouble::Nothing));
        for troubles in [vec![first], vec![next, first], vec![(Step::Start, trouble)]] {
            again(|| machines.stop(machine, StopReason::Idle)).await;
            app.reaches(machine, MachineState::Stopped).await;
            let ready = || machines.ready(request, machine, made.proven());
            honest.asks(&troubles, ready).await;
        }
        if machines.limits().snapshots.is_some() {
            let name = &SnapshotKey::new(format!("contract-truth-{index}")).unwrap();
            let take = || machines.take_snapshot(machine, name);
            honest.asks(&[(Step::TakeSnapshot, trouble)], take).await;
            let delete = || machines.delete_snapshot(name);
            honest
                .asks(&[(Step::DeleteSnapshot, trouble)], delete)
                .await;
        }
        if machines.limits().moves {
            let moving = &MoveKey::new(format!("contract-truth-{index}")).unwrap();
            assert!(subject.work(id(&made), "all the work"));
            let leave = || machines.leave(machine, moving);
            let checkpoint = &honest.asks(&[(Step::Leave, trouble)], leave).await;

            let target = self::key(&format!("truth-target-{index}"));
            let target = app.make(subject, &target).await;
            let target = target.machine();
            let key = target.key();
            let honest = Honest { app, subject, key };
            let arrive = || machines.arrive(target, checkpoint);
            honest.asks(&[(Step::Arrive, trouble)], arrive).await;
            let release = || machines.release(target, moving);
            honest.asks(&[(Step::Release, trouble)], release).await;
        }

        // The deletion is taken, and the read that would confirm it fails.
        let troubles = [(Step::Read, Trouble::Nothing), (Step::Read, trouble)];
        honest.asks(&troubles, || machines.remove(machine)).await;
        app.remove(machine).await;
    }
}

/// Where connections are offered, one goes to the machine asked for, and
/// none to a machine that rests or was given up. Signing in is not part of
/// the contract: a stand-in service has nothing to sign in to.
pub async fn a_connection_goes_to_the_machine_asked_for(subject: &impl IContractCloud) {
    let app = Application::new(subject);
    let machines = &app.machines;
    if !machines.limits().connections {
        return;
    }
    let (one, other) = (
        app.make(subject, &key("reached")).await,
        app.make(subject, &key("not-reached")).await,
    );
    let _ = machines.connect(one.machine(), None).await;
    assert_eq!(subject.dialed(), [id(&one)]);

    again(|| machines.stop(other.machine(), StopReason::Idle)).await;
    app.reaches(other.machine(), MachineState::Stopped).await;
    let resting = machines.connect(other.machine(), None).await;
    assert_eq!(resting.err(), Some(MachineError::NotRunning));
    app.remove(one.machine()).await;
    let gone = machines.connect(one.machine(), None).await;
    assert_eq!(gone.err(), Some(MachineError::KeyRetired));
    assert_eq!(subject.dialed(), [id(&one)]);
}

/// MACHINE-001, MACHINE-002: a key names one machine, on every attempt and
/// after a restart, whether or not its id was kept.
pub async fn a_key_names_one_machine(subject: &impl IContractCloud) {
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

    // A machine at rest is as much the key's as one that runs.
    again(|| app.machines.stop(&unknown, StopReason::Idle)).await;
    app.reaches(made.machine(), MachineState::Stopped).await;
    app.reaches(&unknown, MachineState::Stopped).await;
    assert_eq!(app.listed().await.machines.len(), 1);
    let found = app.make(subject, &key).await;
    assert_eq!(found.machine(), made.machine());
    assert_eq!(under(subject, &key).len(), 1);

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
/// MACHINE-001 for a key longer than what some clouds take as a name.
pub async fn the_longest_key_is_kept_whole(subject: &impl IContractCloud) {
    let application = Application::new(subject);
    let long = |end: &str| MachineKey::new("k".repeat(127) + end).expect("a valid key");
    let (one, other) = (long("1"), long("2"));
    let made = application.make(subject, &one).await;
    let request = subject.request();
    let again = again(|| application.machines.create(&request, &one)).await;
    assert_eq!(id(&again), id(&made));
    let another = application.make(subject, &other).await;
    assert_ne!(id(&another), id(&made), "two keys share a machine");
    assert_eq!(subject.billed().len(), 2);
}

/// MACHINE-001, MACHINE-002: whatever goes wrong while a machine is asked
/// for, asking again answers the one machine there is.
pub async fn lost_answers_make_one_machine(subject: &impl IContractCloud) {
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
pub async fn several_machines_are_never_chosen_between(subject: &impl IContractCloud) {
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
pub async fn a_removed_machine_stays_removed(subject: &impl IContractCloud) {
    let app = Application::new(subject);
    let request = subject.request();
    for step in [Step::Delete, Step::List, Step::Read] {
        for (index, trouble) in Trouble::PASSING.into_iter().enumerate() {
            let key = key(&format!("gone-{step:?}-{index}"));
            let made = app.make(subject, &key).await;
            subject.trouble(step, trouble);
            let _ = app.machines.remove(made.machine()).await;
            // A search that failed keeps no machine whose id is known.
            if step == Step::List {
                assert_eq!(under(subject, &key), Vec::<String>::new());
            }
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
pub async fn a_machine_given_up_while_it_is_made_is_removed(subject: &impl IContractCloud) {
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
pub async fn a_late_machine_is_swept(subject: &impl IContractCloud) {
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

/// MACHINE-006: an id is only a hint. A machine that does not carry the key
/// is never changed by it, and one that does is still found and removed when
/// the saved id is wrong, gone or no id at all.
pub async fn other_machines_are_never_touched(subject: &impl IContractCloud) {
    let app = Application::new(subject);
    let machines = &app.machines;
    let request = subject.request();
    let theirs = subject.plant(None);
    let another = app.make(subject, &key("another")).await;
    let gone = app.make(subject, &key("gone-before")).await;
    app.remove(gone.machine()).await;
    let ids = [theirs.as_str(), id(&another), id(&gone), "../nobody's"];
    for (index, id) in ids.into_iter().enumerate() {
        let nothing = MachineRef::new(key(&format!("nothing-{index}"))).with_id(id);
        let missing = MachineError::Missing;
        let stopped = machines.stop(&nothing, StopReason::Closed).await;
        assert_eq!(stopped, Err(missing.clone()));
        assert_eq!(app.view(&nothing).await, None);
        let ready = machines.ready(&request, &nothing, another.proven()).await;
        assert_eq!(ready, Err(missing));
        // One with no key at all may be one the caller pays for.
        let nothing_removed = match id == theirs {
            true => Removal::Unkeyed,
            false => Removal::NotFound,
        };
        assert_eq!(machines.remove(&nothing).await, Ok(nothing_removed));

        let mine = app.make(subject, &key(&format!("mine-{index}"))).await;
        let misnamed = MachineRef::new(mine.machine().key().clone()).with_id(id);
        let view = app.view(&misnamed).await.expect("found by its key");
        assert_eq!(&view.machine, mine.machine());
        app.remove(&misnamed).await;
        assert_eq!(under(subject, mine.machine().key()), Vec::<String>::new());
    }
    let listed = app.listed().await;
    assert_eq!(listed.unkeyed, [theirs]);
    assert_eq!(listed.machines.len(), 1);
    assert_eq!(&listed.machines[0].machine, another.machine());
    assert_eq!(listed.machines[0].state, MachineState::Running);
    assert!(!listed.machines[0].retired);
}

/// MACHINE-008: a cloud that cannot be read is never answered as one with
/// nothing in it.
pub async fn a_failed_read_is_never_an_empty_answer(subject: &impl IContractCloud) {
    let app = Application::new(subject);
    let key = key("unread");
    let made = app.make(subject, &key).await;
    for trouble in [
        Trouble::Offline,
        Trouble::Refuse,
        Trouble::Reject,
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

/// A step refused for the credential alone is told as that and nothing else:
/// asking again does not help until the application has another credential. A
/// creation is left out, since a cloud may answer it as uncertain.
pub async fn a_refused_credential_is_told_as_one(subject: &impl IContractCloud) {
    let app = Application::new(subject);
    let made = app.make(subject, &key("refused")).await;
    let machine = made.machine();
    let refuse = |step| subject.trouble(step, Trouble::Refuse);

    refuse(Step::List);
    let listed = app.machines.list(&Labels::default()).await;
    assert_eq!(listed.err(), Some(MachineError::Unauthorized), "list");
    refuse(Step::Read);
    let read = app.machines.state(machine).await;
    assert_eq!(read.err(), Some(MachineError::Unauthorized), "read");
    refuse(Step::Stop);
    let stopped = app.machines.stop(machine, StopReason::Idle).await;
    assert_eq!(stopped, Err(MachineError::Unauthorized), "stop");

    let stopped = app.machines.stop(machine, StopReason::Idle).await;
    assert_eq!(stopped, Ok(()));
    refuse(Step::Start);
    let request = subject.request();
    let woken = app.machines.ready(&request, machine, made.proven()).await;
    assert_eq!(woken, Err(MachineError::Unauthorized), "start");
    refuse(Step::Delete);
    let removed = app.machines.remove(machine).await;
    assert_eq!(removed, Err(MachineError::Unauthorized), "delete");
    assert_eq!(subject.billed().len(), 1);
    app.remove(machine).await;
    assert_eq!(subject.billed(), []);
}

/// MACHINE-004: with the application's own record down, no machine is made,
/// used or deleted, and none is shown as if it were not retired.
pub async fn nothing_happens_without_the_record_of_retired_keys(subject: &impl IContractCloud) {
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
pub async fn a_machine_is_held_to_its_proof(subject: &impl IContractCloud) {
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
    let Err(MachineError::AdmissionRejected(refused)) = other else {
        panic!("it was held to nothing: {other:?}");
    };
    assert_eq!(refused.cause, RefusalCause::Changed);
}

/// MACHINE-009: stopping and waking can be asked again after anything, and
/// asked twice.
pub async fn every_step_can_be_repeated(subject: &impl IContractCloud) {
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

/// MACHINE-001: every machine that bills is listed, however many there are.
pub async fn every_machine_is_listed(subject: &impl IContractCloud) {
    let app = Application::new(subject);
    for index in 0..MANY {
        let key = key(&format!("many-{index}"));
        subject.plant((index % 2 == 0).then_some(&key));
    }
    let listed = app.listed().await;
    let keyed = listed.machines.iter().map(|view| {
        let id = view.machine.id().expect("a listed machine has an id");
        (id.to_owned(), Some(view.machine.key().clone()))
    });
    let unkeyed = listed.unkeyed.iter().map(|id| (id.clone(), None));
    let mut shown: Vec<_> = keyed.chain(unkeyed).collect();
    shown.sort();
    let mut billed = subject.billed();
    billed.sort();
    assert_eq!(shown.len(), MANY);
    assert_eq!(shown, billed);

    // MACHINE-008: whichever page cannot be read, nothing is answered.
    let before = subject.asked();
    app.listed().await;
    let pages = subject.asked() - before;
    for page in 0..pages {
        for trouble in [Trouble::Offline, Trouble::Refuse, Trouble::AnswerBadly] {
            for _ in 0..page {
                subject.trouble(Step::List, Trouble::Nothing);
            }
            subject.trouble(Step::List, trouble);
            let listed = app.machines.list(&Labels::default()).await;
            assert!(listed.is_err(), "page {page} {trouble:?}");
        }
    }
}

/// A group of machines is found again by the caller's labels, and a machine
/// with no key is shown apart.
pub async fn machines_are_found_by_label(subject: &impl IContractCloud) {
    let app = Application::new(subject);
    let group = |name: &str| {
        Labels::new(BTreeMap::from([
            ("group".into(), name.into()),
            ("purpose".into(), "contract".into()),
        ]))
        .unwrap()
    };
    for name in ["blue", "green"] {
        let request = subject.request().into_builder().labels(group(name));
        let request = request.build().unwrap();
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
/// names the machine it is of, is restored under a key like any machine, and
/// is gone once deleted.
pub async fn a_snapshot_is_taken_once(subject: &impl IContractCloud) {
    let app = Application::new(subject);
    let machines = &app.machines;
    if machines.limits().snapshots.is_none() {
        return;
    }
    let made = app.make(subject, &key("saved")).await;
    let other = app.make(subject, &key("not-saved")).await;
    let machine = made.machine();
    for step in [Step::TakeSnapshot, Step::ListSnapshots] {
        for (index, trouble) in Trouble::PASSING.into_iter().enumerate() {
            let name = SnapshotKey::new(format!("contract-{step:?}-{index}")).unwrap();
            let files = format!("{step:?} {index}");
            assert!(subject.work(id(&made), &files));
            subject.trouble(step, trouble);
            let taken = again(|| machines.take_snapshot(machine, &name)).await;
            assert_eq!(&taken.machine, machine.key());
            let repeated = machines.take_snapshot(machine, &name).await;
            assert_eq!(repeated.as_ref(), Ok(&taken));
            let foreign = machines.take_snapshot(other.machine(), &name).await;
            assert_eq!(foreign, Err(MachineError::KeyTaken));
            let kept = machines.snapshots().await.unwrap();
            let copies = kept.iter().filter(|s| s.key == name).count();
            assert_eq!(copies, 1, "{step:?} {trouble:?}");

            let restored = key(&format!("restored-{step:?}-{index}"));
            let request = subject.request().into_builder().snapshot(taken.clone());
            let request = request.build().unwrap();
            let first = machines.create(&request, &restored).await.unwrap();
            assert_eq!(subject.files(id(&first)).as_ref(), Some(&files));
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

    // One that lands late lies beside the one that was answered. Neither is
    // chosen, and the answer that was saved still means the same files.
    let name = SnapshotKey::new("contract-late-snapshot").unwrap();
    assert!(subject.work(id(&made), "before"));
    subject.trouble(Step::TakeSnapshot, Trouble::Late);
    let lost = machines.take_snapshot(machine, &name).await;
    assert_eq!(lost, Err(MachineError::ProvisioningUncertain));
    let taken = machines.take_snapshot(machine, &name).await.unwrap();
    assert!(subject.work(id(&made), "after"));
    subject.act_late().await;
    let several = machines.take_snapshot(machine, &name).await;
    assert_eq!(several, Err(MachineError::Ambiguous));
    again(|| machines.stop(machine, StopReason::Idle)).await;
    app.reaches(machine, MachineState::Stopped).await;
    let several = machines.take_snapshot(machine, &name).await;
    assert_eq!(several, Err(MachineError::Ambiguous));
    let request = subject.request().into_builder().snapshot(taken);
    let restored = machines
        .create(&request.build().unwrap(), &key("restored-late"))
        .await
        .unwrap();
    assert_eq!(subject.files(id(&restored)).as_deref(), Some("before"));
    machines.delete_snapshot(&name).await.unwrap();
    let kept = machines.snapshots().await.unwrap();
    assert!(kept.iter().all(|snapshot| snapshot.key != name));
}

/// MOVE-001, where moves are offered: a machine held for a move cannot be
/// made ready or connected to by anyone until that move releases it, and each
/// step can be repeated.
pub async fn a_held_machine_stays_stopped(subject: &impl IContractCloud) {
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

        assert!(subject.work(id(&source), "all the work"));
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
        assert_eq!(subject.files(id(&target)).as_deref(), Some("all the work"));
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

/// MOVE-001, MOVE-005, where moves are offered: a step that takes effect long
/// after it was asked never wakes a machine that was left since, and never
/// stops or overwrites one that was released since.
pub async fn a_late_step_never_undoes_a_move(subject: &impl IContractCloud) {
    let app = Application::new(subject);
    let machines = &app.machines;
    if !machines.limits().moves {
        return;
    }
    let request = subject.request();
    let source = app.make(subject, &key("late-source")).await;
    let target = app.make(subject, &key("late-target")).await;
    let moving = MoveKey::new("contract-late-move").unwrap();
    let ended = MachineError::MoveEnded;

    again(|| machines.stop(source.machine(), StopReason::Idle)).await;
    app.reaches(source.machine(), MachineState::Stopped).await;
    subject.trouble(Step::Start, Trouble::Late);
    let woken = machines
        .ready(&request, source.machine(), source.proven())
        .await;
    assert!(woken.is_err());
    let checkpoint = machines.leave(source.machine(), &moving).await.unwrap();
    subject.act_late().await;
    let view = app.view(source.machine()).await.unwrap();
    assert_eq!(view.state, MachineState::Stopped);
    assert_eq!(view.hold.as_ref(), Some(&moving));

    subject.trouble(Step::Arrive, Trouble::Late);
    let arrived = machines.arrive(target.machine(), &checkpoint).await;
    assert!(arrived.is_err());
    machines
        .arrive(target.machine(), &checkpoint)
        .await
        .unwrap();
    machines.release(target.machine(), &moving).await.unwrap();
    machines
        .ready(&request, target.machine(), target.proven())
        .await
        .unwrap();
    assert!(subject.work(id(&target), "new work"));
    subject.act_late().await;
    let arrived = machines.arrive(target.machine(), &checkpoint).await;
    assert_eq!(arrived, Err(ended.clone()));
    app.reaches(target.machine(), MachineState::Running).await;
    assert_eq!(subject.files(id(&target)).as_deref(), Some("new work"));

    // Given up before the first step was answered.
    let kept = app.make(subject, &key("late-kept")).await;
    subject.trouble(Step::Leave, Trouble::Late);
    assert!(machines.leave(kept.machine(), &moving).await.is_err());
    machines.release(kept.machine(), &moving).await.unwrap();
    subject.act_late().await;
    let left = machines.leave(kept.machine(), &moving).await;
    assert_eq!(left, Err(ended));
    let view = app.view(kept.machine()).await.unwrap();
    assert_eq!((view.state, view.hold), (MachineState::Running, None));
}
