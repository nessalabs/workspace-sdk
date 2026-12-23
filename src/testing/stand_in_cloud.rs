//! A cloud in memory.
use super::{
    trouble::{Step, Trouble},
    IContractCloud,
};
use crate::{
    domain::machines::{
        Backstop, Idempotency, Labels, Lifetime, Limits, MachineCheckpoint, MachineError,
        MachineKey, MachineRef, MachineRequest, MachineState, Made, MoveKey, Proven, RefusalCause,
        Refused, SizeOffer, Snapshot, SnapshotKey, SnapshotLimits, StopReason,
    },
    ports::{
        ConnectionStream, FileChannel, IConnection, IMachineCloud, RunOutput, Seen, SocketForward,
        Submitted,
    },
    Error,
};
use async_trait::async_trait;
use std::{
    collections::{BTreeMap, VecDeque},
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
/// machines. [`Self::trouble_next`] makes requests go wrong,
/// [`Self::with_limits`] takes abilities away, and
/// [`Self::files`] and [`Self::write_files`] stand for what a machine holds.
/// Clones share one account.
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
    next: usize,
    flaw: Option<Flaw>,
}
type Effect = Box<dyn FnOnce(&mut Account) + Send>;

#[derive(Clone)]
struct Machine {
    seen: Seen,
    template: String,
    files: String,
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
}

/// What a request that had no answer comes to.
enum Asked<T> {
    Answered(Result<T, MachineError>),
    Lost,
    /// It took effect, and the answer made no sense.
    Garbled,
}
impl<T> Asked<T> {
    fn known(self) -> Result<T, MachineError> {
        match self {
            Self::Answered(answer) => answer,
            Self::Lost | Self::Garbled => Err(MachineError::Provider),
        }
    }
    fn submitted(self) -> Result<Submitted<T>, MachineError> {
        match self {
            Self::Answered(answer) => answer.map(Submitted::Named),
            Self::Lost | Self::Garbled => Ok(Submitted::Unknown),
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
        limits.network = true;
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
    /// The same account, able to do only what `limits` say.
    pub fn with_limits(mut self, limits: Limits) -> Self {
        self.limits = limits;
        self
    }
    /// Make the next request of kind `step` go wrong. Several are used up in
    /// the order they were given.
    pub fn trouble_next(&self, step: Step, trouble: Trouble) {
        self.account().troubles.push_back((step, trouble));
    }
    /// Let every [`Trouble::Late`] request take effect now.
    pub fn arrive_late(&self) {
        let mut account = self.account();
        for effect in std::mem::take(&mut account.late) {
            effect(&mut account);
        }
    }
    /// How many requests the cloud was sent.
    pub fn requests(&self) -> usize {
        self.account().asked
    }
    /// Every machine that bills now, and its key.
    pub fn bill(&self) -> Vec<(String, Option<MachineKey>)> {
        self.account()
            .machines
            .iter()
            .map(|machine| (machine.seen.id.clone(), machine.seen.key.clone()))
            .collect()
    }
    /// What machine `id` holds.
    pub fn files(&self, id: &str) -> Option<String> {
        self.account().machine(id).map(|m| m.files.clone())
    }
    /// Work in machine `id`: it then holds `files`. Nothing happens unless it
    /// runs, and this answers whether it did.
    pub fn write_files(&self, id: &str, files: &str) -> bool {
        match self.account().machine(id) {
            Some(machine) if machine.seen.state == MachineState::Running => {
                files.clone_into(&mut machine.files);
                true
            }
            _ => false,
        }
    }
    /// Put a machine in the account that this SDK did not ask for, as another
    /// program or a copy of a machine would be.
    pub fn plant(&self, key: Option<MachineKey>) -> String {
        self.account()
            .add(key, Labels::default(), TEMPLATE, String::new())
    }
    /// Change what machine `id` runs, as a cloud that replaced its image
    /// would.
    pub fn replace_template(&self, id: &str) {
        if let Some(machine) = self.account().machine(id) {
            machine.template = "stand-in@2".into();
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
            None => Asked::Answered(effect(&mut self.account())),
            Some(Trouble::Slow(by)) => {
                tokio::time::sleep(by).await;
                Asked::Answered(effect(&mut self.account()))
            }
            Some(Trouble::Offline) => Asked::Lost,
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
/// The answer for `machine`, refused unless it runs what was asked for.
fn judged(
    machine: &Machine,
    request: &MachineRequest,
    key: &MachineKey,
) -> Result<Made, MachineError> {
    let refusal = (machine.template != request.template()).then_some(Refused {
        cause: RefusalCause::WrongImage,
        detail: "wrong_template",
    });
    Ok(Made::new(
        MachineRef::new(key.clone()).with_id(&machine.seen.id),
        proof(&machine.template)?,
        refusal,
    ))
}

#[async_trait]
impl IMachineCloud for StandInCloud {
    fn limits(&self) -> Limits {
        self.limits.clone()
    }
    async fn prepare(&self, request: &MachineRequest) -> Result<(), MachineError> {
        let known = request.template() == TEMPLATE;
        self.ask(Step::List, move |_| {
            known.then_some(()).ok_or(MachineError::Missing)
        })
        .await
        .known()
    }
    async fn find(&self, key: &MachineKey) -> Result<Vec<Seen>, MachineError> {
        let mut found = self.list().await?;
        found.retain(|seen| seen.key.as_ref() == Some(key));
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
        let listed = self
            .ask(Step::List, |account| {
                Ok(account.machines.iter().map(|m| m.seen.clone()).collect())
            })
            .await
            .known();
        match listed {
            Err(_) if self.account().flaw == Some(Flaw::FailedListIsEmpty) => Ok(Vec::new()),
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
                move |account| {
                    let files = match request.snapshot() {
                        None => String::new(),
                        Some(from) => account
                            .snapshots
                            .iter()
                            .find(|(snapshot, _)| &snapshot.key == from)
                            .map(|(_, files)| files.clone())
                            .ok_or(MachineError::Missing)?,
                    };
                    let labelled = (account.flaw != Some(Flaw::NoLabel)).then(|| key.clone());
                    let id = account.add(
                        labelled,
                        request.labels().clone(),
                        request.template(),
                        files,
                    );
                    judged(account.known(&id)?, &request, &key)
                }
            })
            .await;
        match asked {
            Asked::Lost if self.account().flaw == Some(Flaw::LostIsRefused) => {
                Err(MachineError::Funds)
            }
            // An answer can also be well formed and wrong: it names a machine
            // that does not exist.
            Asked::Garbled => Ok(Submitted::Named(Made::new(
                MachineRef::new(key.clone()).with_id("vm-nobodys"),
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
        let (request, key, id) = (request.clone(), key.clone(), id.to_owned());
        self.ask(Step::Read, move |account| {
            judged(account.known(&id)?, &request, &key)
        })
        .await
        .known()
    }
    async fn ready(
        &self,
        _request: &MachineRequest,
        id: &str,
        proven: &Proven,
    ) -> Result<(), MachineError> {
        let (id, proven) = (id.to_owned(), proven.clone());
        self.ask(Step::Start, move |account| {
            let any = account.flaw == Some(Flaw::AnyProof);
            let machine = account.known(&id)?;
            if proof(&machine.template)? != proven && !any {
                return Err(MachineError::AdmissionRejected(Refused {
                    cause: RefusalCause::Changed,
                    detail: "changed",
                }));
            }
            machine.seen.state = MachineState::Running;
            Ok(())
        })
        .await
        .known()
    }
    async fn stop(&self, id: &str, _reason: StopReason) -> Result<(), MachineError> {
        let id = id.to_owned();
        self.ask(Step::Stop, move |account| {
            if account.flaw != Some(Flaw::NeverStops) {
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
            if account.flaw != Some(Flaw::NeverDeletes) {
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
        self.ask(Step::Read, move |account| account.known(&id).map(drop))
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
        self.ask(Step::TakeSnapshot, move |account| {
            let files = account.known(&id)?.files.clone();
            let bytes = files.len() as u64;
            if bytes > MAX_SNAPSHOT {
                return Err(MachineError::TooLarge);
            }
            account.next += 1;
            let snapshot = Snapshot {
                key,
                id: format!("snap-{}", account.next),
                bytes: Some(bytes),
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
            if account.flaw == Some(Flaw::HidesSnapshots) {
                return Ok(Vec::new());
            }
            Ok(account.snapshots.iter().map(|(s, _)| s.clone()).collect())
        })
        .await
        .known()
    }
    async fn leave(&self, id: &str, moving: &MoveKey) -> Result<MachineCheckpoint, MachineError> {
        let (id, moving) = (id.to_owned(), moving.clone());
        self.ask(Step::Leave, move |account| {
            let taken = account.checkpoints.len();
            let machine = account.known(&id)?;
            let from = machine.seen.key.clone().ok_or(MachineError::Missing)?;
            machine.seen.state = MachineState::Stopped;
            machine.seen.hold = Some(moving.clone());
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
                digest: format!("{}-bytes", files.len()),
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
            let machine = account.known(&id)?;
            machine.seen.state = MachineState::Stopped;
            machine.seen.hold = Some(checkpoint.moving);
            machine.files = files;
            Ok(())
        })
        .await
        .known()
    }
    async fn release(&self, id: &str, _moving: &MoveKey) -> Result<(), MachineError> {
        let id = id.to_owned();
        self.ask(Step::Release, move |account| {
            account.known(&id)?.seen.hold = None;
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
    fn cloud(&self) -> Arc<dyn IMachineCloud> {
        Arc::new(self.clone())
    }
    fn request(&self) -> MachineRequest {
        MachineRequest::new(
            TEMPLATE,
            Lifetime::Hard(Duration::from_secs(3600)),
            BTreeMap::from([("TOKEN".into(), "stand-in-secret".into())]),
        )
        .expect("a fixed, valid request")
    }
    fn unenforced(&self) -> Lifetime {
        Lifetime::Idle(Duration::from_secs(600))
    }
    fn other_proof(&self) -> Proven {
        proof("stand-in@2").expect("a fixed, valid proof")
    }
    fn trouble(&self, step: Step, trouble: Trouble) {
        self.trouble_next(step, trouble);
    }
    async fn act_late(&self) {
        self.arrive_late();
    }
    fn asked(&self) -> usize {
        self.requests()
    }
    fn billed(&self) -> Vec<(String, Option<MachineKey>)> {
        self.bill()
    }
    fn plant(&self, key: Option<&MachineKey>) -> String {
        StandInCloud::plant(self, key.cloned())
    }
}
