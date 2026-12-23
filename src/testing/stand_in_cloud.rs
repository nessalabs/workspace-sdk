//! A cloud in memory.
use super::{
    machines_contract::{Given, IContractCloud},
    trouble::{Step, Trouble},
};
use crate::{
    domain::machines::{
        Backstop, Idempotency, Labels, Lifetime, Limits, MachineCheckpoint, MachineError,
        MachineKey, MachineRequest, MachineState, Made, MoveKey, Need, Network, NetworkControl,
        Proven, RefusalCause, Refused, SizeOffer, Snapshot, SnapshotKey, SnapshotLimits,
        StopReason,
    },
    ports::{
        ConnectionStream, FileChannel, IConnection, IMachineCloud, RunOutput, Seen, SocketForward,
        Submitted,
    },
    Error,
};
use async_trait::async_trait;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

/// The one template it has.
const TEMPLATE: &str = "stand-in@1";
/// The most files one of its snapshots holds, in bytes.
const MAX_SNAPSHOT: u64 = 1024;

/// A cloud in memory that offers everything [`IMachineCloud`] has. It makes
/// no real machine and costs nothing.
///
/// Like Agent37, it takes no idempotency key: asked twice, it makes two
/// machines. [`Self::with_limits`] makes it a cloud that can do less, or that
/// takes the key. A test makes requests go wrong and reads what bills through
/// [`IContractCloud`]. Clones share one account.
#[derive(Clone)]
pub struct StandInCloud {
    account: Arc<Mutex<Account>>,
    limits: Limits,
}

#[derive(Default)]
struct Account {
    machines: Vec<Machine>,
    snapshots: Vec<(Snapshot, String)>,
    checkpoints: Vec<(MachineCheckpoint, String)>,
    troubles: VecDeque<(Step, Trouble)>,
    late: Vec<Effect>,
    asked: usize,
    dialed: Vec<String>,
    next: usize,
    flaw: Option<Flaw>,
}
type Effect = Box<dyn FnOnce(&mut Account) + Send>;

#[derive(Clone)]
struct Machine {
    seen: Seen,
    template: String,
    files: String,
    given: Given,
    /// The moves that ended on it, which it takes no further part in.
    ended: BTreeSet<MoveKey>,
}
impl Machine {
    /// Stop it, and hold it for `moving`.
    fn hold(&mut self, moving: &MoveKey, forgetful: bool) -> Result<(), MachineError> {
        if self.seen.hold.as_ref().is_some_and(|hold| hold != moving) {
            return Err(MachineError::Held);
        }
        if self.ended.contains(moving) && !forgetful {
            return Err(MachineError::MoveEnded);
        }
        self.seen.hold = Some(moving.clone());
        self.seen.state = MachineState::Stopped;
        Ok(())
    }
}

/// Something this cloud's adapter gets wrong on purpose, so that the shared
/// tests can be shown to notice.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Flaw {
    /// Machines are made without their key's label.
    NoLabel,
    /// A failed list is answered as an empty one.
    FailedListIsEmpty,
    /// A lost creation answer is reported as a certain refusal.
    LostIsRefused,
    /// A deletion is accepted and never done.
    NeverDeletes,
    /// A stop is accepted and never done.
    NeverStops,
    /// What a machine runs is not compared with its proof.
    AnyProof,
    /// A repeated snapshot is not listed.
    HidesSnapshots,
    /// Only the first few machines are listed.
    ListsOnePage,
    /// A stopped machine is not listed.
    HidesStopped,
    /// The size asked for is not given.
    IgnoresSize,
    /// Secret variables are shown like any other.
    ShowsSecrets,
    /// The network rule is not enforced.
    IgnoresNetwork,
    /// A machine made from a snapshot starts empty.
    RestoresNothing,
    /// A held machine can be woken.
    WakesHeld,
    /// A move that ended can start again.
    ForgetsEnded,
    /// A connection goes to some other machine.
    ConnectsElsewhere,
    /// The lifetime asked for is not passed on.
    IgnoresLifetime,
    /// A machine that runs something else is admitted.
    AdmitsAnything,
    /// Any template is called known.
    KnowsEverything,
    /// A part of the move is done before it is refused, as if nothing was.
    HoldsBeforeRefusing,
    /// A checkpoint is put on a machine before it is refused, as if nothing
    /// was.
    ArrivesBeforeRefusing,
    /// An answer that made no sense is told as a refusal.
    RefusesTheUnread,
    /// The same, when the machine is made ready.
    RefusesTheUnreadWake,
    /// A refused credential is told as any other failure.
    HidesTheCredential,
    /// A creation answers with some other machine's id.
    NamesAnother,
    /// A machine found by its key turns out not to carry it.
    Disowns,
    /// A refused deletion reads as the caller's mistake.
    BlamesTheCaller,
    /// Every list names each machine twice, and a search by key also answers
    /// machines with other keys. The SDK looks again itself, so nothing goes wrong.
    FindsLoosely,
}

/// What a request that had no answer comes to.
enum Asked<T> {
    Answered(Result<T, MachineError>),
    Lost,
    /// It took effect, and the answer made no sense.
    Garbled,
    /// The cloud called it malformed.
    Rejected,
}
impl<T> Asked<T> {
    fn known(self) -> Result<T, MachineError> {
        match self {
            Self::Answered(answer) => answer,
            Self::Lost | Self::Garbled | Self::Rejected => Err(MachineError::Provider),
        }
    }
    fn submitted(self) -> Result<Submitted<T>, MachineError> {
        match self {
            Self::Answered(answer) => answer.map(Submitted::Named),
            Self::Lost | Self::Garbled => Ok(Submitted::Unknown),
            Self::Rejected => Err(MachineError::InvalidInput),
        }
    }
}

impl Default for StandInCloud {
    fn default() -> Self {
        Self::new()
    }
}
impl StandInCloud {
    /// An empty account.
    pub fn new() -> Self {
        let mut limits = Limits::new(Backstop::HardLifetime, Idempotency::Tagged);
        limits.sizes = vec![SizeOffer {
            milli_cpus: 2000,
            memory_mib: 4096,
            min_disk_gib: 1,
            max_disk_gib: 32,
        }];
        limits.secrets = true;
        limits.network = NetworkControl::Outside;
        limits.snapshots = Some(SnapshotLimits {
            max_bytes: Some(MAX_SNAPSHOT),
            needs_running: false,
        });
        limits.connections = true;
        limits.moves = true;
        Self {
            account: Arc::default(),
            limits,
        }
    }
    /// The same account, able to do only what `limits` say. They may not
    /// promise more than [`Self::new`]'s, except to take the key itself
    /// ([`Idempotency::Native`]).
    pub fn with_limits(mut self, limits: Limits) -> Self {
        self.limits = limits;
        self
    }
    /// Change what machine `id` runs, as a cloud that replaced its image
    /// would.
    pub fn replace_template(&self, id: &str) {
        if let Some(machine) = self.account().machine(id) {
            machine.template = "stand-in@2".into();
        }
    }
    /// Begin deleting machine `id`, which this cloud otherwise does at once.
    pub fn start_deleting(&self, id: &str) {
        if let Some(machine) = self.account().machine(id) {
            machine.seen.state = MachineState::Removing;
        }
    }
    #[cfg(test)]
    pub(super) fn with_flaw(self, flaw: Flaw) -> Self {
        self.account().flaw = Some(flaw);
        self
    }

    fn account(&self) -> MutexGuard<'_, Account> {
        self.account.lock().unwrap_or_else(PoisonError::into_inner)
    }
    /// One request, with the trouble waiting for it.
    async fn ask<T: Send>(
        &self,
        step: Step,
        effect: impl FnOnce(&mut Account) -> Result<T, MachineError> + Send + 'static,
    ) -> Asked<T> {
        let trouble = {
            let mut account = self.account();
            account.asked += 1;
            let waiting = account.troubles.iter().position(|(s, _)| *s == step);
            waiting.and_then(|at| account.troubles.remove(at))
        };
        match trouble.map(|(_, trouble)| trouble) {
            None | Some(Trouble::Nothing) => Asked::Answered(effect(&mut self.account())),
            Some(Trouble::Reject) => Asked::Rejected,
            Some(Trouble::Slow(by)) => {
                tokio::time::sleep(by).await;
                Asked::Answered(effect(&mut self.account()))
            }
            Some(Trouble::Offline) => Asked::Lost,
            Some(Trouble::Refuse) if self.account().has(Flaw::HidesTheCredential) => Asked::Lost,
            Some(Trouble::Refuse) => Asked::Answered(Err(MachineError::Unauthorized)),
            Some(Trouble::AnswerBadly) => {
                let _ = effect(&mut self.account());
                Asked::Garbled
            }
            Some(Trouble::LoseAnswer) => {
                let _ = effect(&mut self.account());
                Asked::Lost
            }
            Some(Trouble::Late) => {
                self.account().late.push(Box::new(move |account| {
                    let _ = effect(account);
                }));
                Asked::Lost
            }
        }
    }
}

impl Account {
    fn has(&self, flaw: Flaw) -> bool {
        self.flaw == Some(flaw)
    }
    /// The answer for machine `id`, refused unless it runs what was asked for.
    fn judged(
        &mut self,
        id: &str,
        request: &MachineRequest,
        key: &MachineKey,
    ) -> Result<Made, MachineError> {
        let any = self.has(Flaw::AdmitsAnything);
        let disowns = self.has(Flaw::Disowns);
        let machine = self.known(id)?;
        if disowns {
            let refusal = Refused {
                cause: RefusalCause::WrongOwner,
                detail: "wrong_owner",
            };
            let proven = proof(&machine.template)?;
            return Ok(Made::new(key.clone(), id, proven, Some(refusal)));
        }
        let refusal = (machine.template != request.template() && !any).then_some(Refused {
            cause: RefusalCause::WrongImage,
            detail: "wrong_template",
        });
        Ok(Made::new(
            key.clone(),
            &machine.seen.id,
            proof(&machine.template)?,
            refusal,
        ))
    }
    /// What a machine made from `request` is given.
    fn give(&self, request: &MachineRequest) -> Given {
        let keeps = !self.has(Flaw::ShowsSecrets);
        let variables = request.variables().clone().into_iter();
        let (secret, shown) =
            variables.partition(|(name, _)| keeps && request.secrets().contains(name));
        Given {
            lifetime: (!self.has(Flaw::IgnoresLifetime)).then(|| request.lifetime()),
            shown,
            secret,
            size: request.size().filter(|_| !self.has(Flaw::IgnoresSize)),
            network: if self.has(Flaw::IgnoresNetwork) {
                Network::Open
            } else {
                request.network().clone()
            },
        }
    }
    fn machine(&mut self, id: &str) -> Option<&mut Machine> {
        self.machines.iter_mut().find(|m| m.seen.id == id)
    }
    fn known(&mut self, id: &str) -> Result<&mut Machine, MachineError> {
        self.machine(id).ok_or(MachineError::Missing)
    }
    fn add(
        &mut self,
        key: Option<MachineKey>,
        labels: Labels,
        template: &str,
        given: Given,
        files: String,
    ) -> String {
        self.next += 1;
        let id = format!("vm-{}", self.next);
        self.machines.push(Machine {
            seen: Seen {
                id: id.clone(),
                key,
                state: MachineState::Running,
                labels,
                hold: None,
            },
            template: template.into(),
            files,
            given,
            ended: BTreeSet::new(),
        });
        id
    }
}

/// What a machine on `template` is proven to run.
fn proof(template: &str) -> Result<Proven, MachineError> {
    Proven::new(
        format!("stand-in:{template}"),
        Some(format!("digest:{template}")),
    )
}
fn digest(files: &str) -> String {
    format!("sha256:{:x}", Sha256::digest(files))
}
#[async_trait]
impl IMachineCloud for StandInCloud {
    fn limits(&self) -> Limits {
        self.limits.clone()
    }
    async fn prepare(&self, request: &MachineRequest) -> Result<(), MachineError> {
        let known = request.template() == TEMPLATE;
        self.ask(Step::List, move |account| {
            (known || account.has(Flaw::KnowsEverything))
                .then_some(())
                .ok_or(MachineError::Missing)
        })
        .await
        .known()
    }
    async fn find(&self, key: &MachineKey) -> Result<Vec<Seen>, MachineError> {
        let mut found = self.list().await?;
        let loose = self.account().has(Flaw::FindsLoosely);
        found.retain(|seen| loose || seen.key.as_ref() == Some(key));
        Ok(found)
    }
    async fn read(&self, id: &str) -> Result<Option<Seen>, MachineError> {
        let id = id.to_owned();
        self.ask(Step::Read, move |account| {
            Ok(account.machine(&id).map(|machine| machine.seen.clone()))
        })
        .await
        .known()
    }
    async fn list(&self) -> Result<Vec<Seen>, MachineError> {
        let listed: Result<Vec<Seen>, _> = self
            .ask(Step::List, |account| {
                let page = if account.has(Flaw::ListsOnePage) {
                    3
                } else {
                    usize::MAX
                };
                let hidden = account.has(Flaw::HidesStopped);
                let listed = account.machines.iter().map(|m| m.seen.clone());
                Ok(listed
                    .filter(|seen| !hidden || seen.state != MachineState::Stopped)
                    .take(page)
                    .collect())
            })
            .await
            .known();
        match listed {
            Err(_) if self.account().has(Flaw::FailedListIsEmpty) => Ok(Vec::new()),
            Ok(mut listed) if self.account().has(Flaw::FindsLoosely) => {
                listed.extend(listed.clone());
                Ok(listed)
            }
            listed => listed,
        }
    }
    async fn submit(
        &self,
        request: &MachineRequest,
        key: &MachineKey,
    ) -> Result<Submitted<Made>, MachineError> {
        let asked = self
            .ask(Step::Create, {
                let (request, key) = (request.clone(), key.clone());
                let native = self.limits.idempotency == Idempotency::Native;
                move |account| {
                    let mut before = account.machines.iter();
                    let before = before.find(|m| m.seen.key.as_ref() == Some(&key));
                    if let (true, Some(id)) = (native, before.map(|m| m.seen.id.clone())) {
                        return account.judged(&id, &request, &key);
                    }
                    let files = match request.snapshot() {
                        None => String::new(),
                        Some(from) => account
                            .snapshots
                            .iter()
                            .find(|(snapshot, _)| snapshot == from)
                            .map(|(_, files)| files.clone())
                            .ok_or(MachineError::Missing)?,
                    };
                    let files = if account.has(Flaw::RestoresNothing) {
                        String::new()
                    } else {
                        files
                    };
                    let given = account.give(&request);
                    let labelled = (!account.has(Flaw::NoLabel)).then(|| key.clone());
                    let id = account.add(
                        labelled,
                        request.labels().clone(),
                        request.template(),
                        given,
                        files,
                    );
                    account.judged(&id, &request, &key)
                }
            })
            .await;
        if self.account().has(Flaw::NamesAnother) {
            let another = self.account().machines[0].seen.id.clone();
            let proven = proof(request.template())?;
            let made = Made::new(key.clone(), another, proven, None);
            return Ok(Submitted::Named(made));
        }
        match asked {
            Asked::Lost if self.account().has(Flaw::LostIsRefused) => Err(MachineError::Funds),
            // An answer can also be well formed and wrong: it names a machine
            // that does not exist.
            Asked::Garbled => Ok(Submitted::Named(Made::new(
                key.clone(),
                "vm-nobodys",
                proof(request.template())?,
                None,
            ))),
            asked => asked.submitted(),
        }
    }
    async fn adopt(
        &self,
        request: &MachineRequest,
        key: &MachineKey,
        id: &str,
    ) -> Result<Made, MachineError> {
        let unread = Made::new(
            key.clone(),
            id,
            proof(request.template())?,
            Some(Refused {
                cause: RefusalCause::Unproven,
                detail: "unread",
            }),
        );
        let (request, key, id) = (request.clone(), key.clone(), id.to_owned());
        let asked = self
            .ask(Step::Read, move |account| {
                account.judged(&id, &request, &key)
            })
            .await;
        match asked {
            Asked::Garbled if self.account().has(Flaw::RefusesTheUnread) => Ok(unread),
            asked => asked.known(),
        }
    }
    async fn ready(
        &self,
        _request: &MachineRequest,
        id: &str,
        proven: &Proven,
    ) -> Result<(), MachineError> {
        let (id, proven) = (id.to_owned(), proven.clone());
        let asked = self
            .ask(Step::Start, move |account| {
                let any = account.has(Flaw::AnyProof);
                let careless = account.has(Flaw::WakesHeld);
                let machine = account.known(&id)?;
                if machine.seen.hold.is_some() && !careless {
                    return Err(MachineError::Held);
                }
                if proof(&machine.template)? != proven && !any {
                    return Err(MachineError::AdmissionRejected(Refused {
                        cause: RefusalCause::Changed,
                        detail: "changed",
                    }));
                }
                machine.seen.state = MachineState::Running;
                Ok(())
            })
            .await;
        match asked {
            Asked::Garbled if self.account().has(Flaw::RefusesTheUnreadWake) => {
                Err(MachineError::AdmissionRejected(Refused {
                    cause: RefusalCause::Unproven,
                    detail: "unread",
                }))
            }
            asked => asked.known(),
        }
    }
    async fn stop(&self, id: &str, _reason: StopReason) -> Result<(), MachineError> {
        let id = id.to_owned();
        self.ask(Step::Stop, move |account| {
            if !account.has(Flaw::NeverStops) {
                account.known(&id)?.seen.state = MachineState::Stopped;
            }
            Ok(())
        })
        .await
        .known()
    }
    async fn delete(&self, id: &str) -> Result<(), MachineError> {
        let id = id.to_owned();
        self.ask(Step::Delete, move |account| {
            if account.has(Flaw::BlamesTheCaller) {
                return Err(MachineError::InvalidInput);
            }
            if !account.has(Flaw::NeverDeletes) {
                account.machines.retain(|machine| machine.seen.id != id);
            }
            Ok(())
        })
        .await
        .known()
    }
    async fn connect(
        &self,
        id: &str,
        forward: Option<SocketForward>,
    ) -> Result<Arc<dyn IConnection>, MachineError> {
        let id = id.to_owned();
        self.ask(Step::Read, move |account| {
            let machine = account.known(&id)?;
            if machine.seen.state != MachineState::Running {
                return Err(MachineError::NotRunning);
            }
            let to = if account.has(Flaw::ConnectsElsewhere) {
                "vm-another".into()
            } else {
                id
            };
            account.dialed.push(to);
            Ok(())
        })
        .await
        .known()?;
        Ok(Arc::new(StandInConnection {
            forwarded: forward.map(|_| "/tmp/stand-in.sock".into()),
        }))
    }
    async fn take_snapshot(
        &self,
        id: &str,
        key: &SnapshotKey,
    ) -> Result<Submitted<Snapshot>, MachineError> {
        let (id, key) = (id.to_owned(), key.clone());
        let limits = self
            .limits
            .snapshots
            .ok_or(MachineError::NotOffered(Need::Snapshots))?;
        self.ask(Step::TakeSnapshot, move |account| {
            let machine = account.known(&id)?;
            if limits.needs_running && machine.seen.state != MachineState::Running {
                return Err(MachineError::NotRunning);
            }
            let from = machine.seen.key.clone().ok_or(MachineError::Missing)?;
            let files = machine.files.clone();
            let bytes = files.len() as u64;
            if limits.max_bytes.is_some_and(|most| bytes > most) {
                return Err(MachineError::TooLarge);
            }
            account.next += 1;
            let snapshot = Snapshot {
                key,
                machine: from,
                id: format!("snap-{}", account.next),
                bytes: Some(bytes),
                digest: Some(digest(&files)),
            };
            account.snapshots.push((snapshot.clone(), files));
            Ok(snapshot)
        })
        .await
        .submitted()
    }
    async fn delete_snapshot(&self, key: &SnapshotKey) -> Result<(), MachineError> {
        let key = key.clone();
        self.ask(Step::DeleteSnapshot, move |account| {
            account
                .snapshots
                .retain(|(snapshot, _)| snapshot.key != key);
            Ok(())
        })
        .await
        .known()
    }
    async fn snapshots(&self) -> Result<Vec<Snapshot>, MachineError> {
        self.ask(Step::ListSnapshots, |account| {
            if account.has(Flaw::HidesSnapshots) {
                return Ok(Vec::new());
            }
            let mut kept: Vec<_> = account.snapshots.iter().map(|(s, _)| s.clone()).collect();
            if account.has(Flaw::FindsLoosely) {
                kept.extend(kept.clone());
            }
            Ok(kept)
        })
        .await
        .known()
    }
    async fn leave(&self, id: &str, moving: &MoveKey) -> Result<MachineCheckpoint, MachineError> {
        let (id, moving) = (id.to_owned(), moving.clone());
        self.ask(Step::Leave, move |account| {
            let taken = account.checkpoints.len();
            let careless = account.has(Flaw::HoldsBeforeRefusing);
            let forgetful = account.has(Flaw::ForgetsEnded);
            let machine = account.known(&id)?;
            let from = machine.seen.key.clone().ok_or(MachineError::Missing)?;
            machine.hold(&moving, forgetful)?;
            if careless {
                return Err(MachineError::NotRunning);
            }
            let files = machine.files.clone();
            // The machine was stopped and held first, so what an earlier
            // attempt saved is still all of it.
            let before = account.checkpoints.iter().find(|(saved, held)| {
                saved.moving == moving && saved.from == from && *held == files
            });
            if let Some((checkpoint, _)) = before {
                return Ok(checkpoint.clone());
            }
            let checkpoint = MachineCheckpoint {
                moving,
                from,
                location: format!("checkpoint-{taken}"),
                digest: digest(&files),
            };
            account.checkpoints.push((checkpoint.clone(), files));
            Ok(checkpoint)
        })
        .await
        .known()
    }
    async fn arrive(&self, id: &str, checkpoint: &MachineCheckpoint) -> Result<(), MachineError> {
        let (id, checkpoint) = (id.to_owned(), checkpoint.clone());
        self.ask(Step::Arrive, move |account| {
            let files = account
                .checkpoints
                .iter()
                .find(|(saved, _)| saved == &checkpoint)
                .map(|(_, files)| files.clone())
                .ok_or(MachineError::Missing)?;
            let forgetful = account.has(Flaw::ForgetsEnded);
            let careless = account.has(Flaw::ArrivesBeforeRefusing);
            let machine = account.known(&id)?;
            if careless {
                machine.files = files;
                return Err(MachineError::NotRunning);
            }
            machine.hold(&checkpoint.moving, forgetful)?;
            machine.files = files;
            Ok(())
        })
        .await
        .known()
    }
    async fn release(&self, id: &str, moving: &MoveKey) -> Result<(), MachineError> {
        let (id, moving) = (id.to_owned(), moving.clone());
        self.ask(Step::Release, move |account| {
            let machine = account.known(&id)?;
            if machine
                .seen
                .hold
                .as_ref()
                .is_some_and(|hold| *hold != moving)
            {
                return Err(MachineError::Held);
            }
            machine.seen.hold = None;
            machine.ended.insert(moving);
            Ok(())
        })
        .await
        .known()
    }
}

/// A connection to a machine in memory: it opens, and nothing runs in it.
struct StandInConnection {
    forwarded: Option<String>,
}
fn nothing_runs<T>() -> crate::Result<T> {
    Err(Error::Unsupported(
        "a machine of the stand-in cloud runs nothing".into(),
    ))
}
#[async_trait]
impl IConnection for StandInConnection {
    async fn stream(
        self: Arc<Self>,
        _command: &str,
        _first_line: Option<&[u8]>,
    ) -> crate::Result<ConnectionStream> {
        nothing_runs()
    }
    async fn run(
        &self,
        _command: &str,
        _input: Option<std::fs::File>,
        _timeout: Duration,
    ) -> crate::Result<RunOutput> {
        nothing_runs()
    }
    async fn files(self: Arc<Self>) -> crate::Result<FileChannel> {
        nothing_runs()
    }
    fn forwarded_socket(&self) -> Option<&str> {
        self.forwarded.as_deref()
    }
}

#[async_trait]
impl IContractCloud for StandInCloud {
    type Cloud = Self;
    fn cloud(&self) -> Self {
        self.clone()
    }
    fn request(&self) -> MachineRequest {
        let lifetime = match self.limits.backstop {
            Backstop::None => Lifetime::Unlimited,
            Backstop::HardLifetime => Lifetime::Hard(Duration::from_secs(3600)),
            Backstop::IdleSleep { shortest, .. } => Lifetime::Idle(shortest),
        };
        MachineRequest::builder(TEMPLATE, lifetime)
            .variables(BTreeMap::from([("TOKEN".into(), "stand-in-secret".into())]))
            .build()
            .expect("a fixed, valid request")
    }
    fn unenforced(&self) -> Lifetime {
        match self.limits.backstop {
            Backstop::HardLifetime => Lifetime::Idle(Duration::from_secs(600)),
            Backstop::None | Backstop::IdleSleep { .. } => {
                Lifetime::Hard(Duration::from_secs(3600))
            }
        }
    }
    fn other_proof(&self) -> Proven {
        proof("stand-in@2").expect("a fixed, valid proof")
    }
    fn trouble(&self, step: Step, trouble: Trouble) {
        self.account().troubles.push_back((step, trouble));
    }
    async fn act_late(&self) {
        let mut account = self.account();
        for effect in std::mem::take(&mut account.late) {
            effect(&mut account);
        }
    }
    fn asked(&self) -> usize {
        self.account().asked
    }
    fn billed(&self) -> Vec<(String, Option<MachineKey>)> {
        self.account()
            .machines
            .iter()
            .map(|machine| (machine.seen.id.clone(), machine.seen.key.clone()))
            .collect()
    }
    fn plant(&self, key: Option<&MachineKey>) -> String {
        self.account().add(
            key.cloned(),
            Labels::default(),
            TEMPLATE,
            Given::default(),
            String::new(),
        )
    }
    fn plant_other(&self, key: &MachineKey) -> String {
        let id = self.plant(Some(key));
        self.replace_template(&id);
        id
    }
    fn unknown_template(&self) -> Option<String> {
        Some("stand-in@none".into())
    }
    fn given(&self, id: &str) -> Option<Given> {
        self.account().machine(id).map(|m| m.given.clone())
    }
    fn dialed(&self) -> Vec<String> {
        self.account().dialed.clone()
    }
    fn files(&self, id: &str) -> Option<String> {
        self.account().machine(id).map(|m| m.files.clone())
    }
    fn work(&self, id: &str, files: &str) -> bool {
        match self.account().machine(id) {
            Some(machine) if machine.seen.state == MachineState::Running => {
                files.clone_into(&mut machine.files);
                true
            }
            _ => false,
        }
    }
}
