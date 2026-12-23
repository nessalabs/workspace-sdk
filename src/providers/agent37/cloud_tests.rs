use super::*;
use crate::{
    domain::machines::{Labels, MachineRef, Removal, KEY_LABEL},
    ports::IMachines,
    providers::{
        agent37::machines::tests::{instance, Server, DIGEST, KEY, TEMPLATE},
        CloudMachines,
    },
    testing::{Given, IContractCloud, MemoryRetiredKeys, Step, Trouble},
};
use serde_json::json;
use std::{collections::BTreeMap, time::Duration};

fn request(lifetime: Lifetime) -> MachineRequest {
    MachineRequest::builder(TEMPLATE, lifetime)
        .variables(BTreeMap::from([("NESSA_THREAD_ID".into(), "0001".into())]))
        .build()
        .unwrap()
}

#[async_trait]
impl IContractCloud for Server {
    type Cloud = Agent37Cloud;
    fn cloud(&self) -> Agent37Cloud {
        Agent37Cloud::new(self.machines.clone()).with_identity(self.identity.clone())
    }
    fn request(&self) -> MachineRequest {
        request(Lifetime::Idle(Duration::from_secs(900)))
    }
    fn unenforced(&self) -> Lifetime {
        Lifetime::Hard(Duration::from_secs(3600))
    }
    fn other_proof(&self) -> Proven {
        proof_of(&format!("agent37:{TEMPLATE}#3"), Some("sha256:other"))
    }
    fn trouble(&self, step: Step, trouble: Trouble) {
        self.trouble.next(step, trouble);
    }
    async fn act_late(&self) {
        self.trouble.act_late().await;
    }
    fn asked(&self) -> usize {
        self.trouble.asked()
    }
    fn billed(&self) -> Vec<(String, Option<MachineKey>)> {
        let fake = self.fake.lock().unwrap();
        fake.instances
            .iter()
            .map(|instance| {
                let key = instance["metadata"][KEY_LABEL].as_str();
                (
                    instance["id"].as_str().unwrap().to_owned(),
                    key.map(|key| MachineKey::new(key).unwrap()),
                )
            })
            .collect()
    }
    fn plant(&self, key: Option<&MachineKey>) -> String {
        let count = self.fake.lock().unwrap().instances.len();
        let id = format!("plant{count:05}");
        self.add(instance(&id, "running", key.map(MachineKey::as_str)));
        id
    }
    fn plant_other(&self, key: &MachineKey) -> String {
        let id = self.plant(Some(key));
        self.set(&id, "template", json!("agent37-base"));
        id
    }
    fn unknown_template(&self) -> Option<String> {
        Some("nessa-runtime@none".into())
    }
    fn given(&self, id: &str) -> Option<Given> {
        let fake = self.fake.lock().unwrap();
        let body = fake.made_from.get(id)?;
        let gb = |field: &str| body["resources"][field].as_u64().map(|n| n as u32);
        assert_eq!(body["auto_sleep"], true);
        let idle = Duration::from_secs(body["idle_timeout_seconds"].as_u64().unwrap());
        Some(Given {
            lifetime: Some(Lifetime::Idle(idle)),
            shown: serde_json::from_value(body["env"].clone()).unwrap(),
            size: gb("cpu").map(|cpu| MachineSize {
                milli_cpus: cpu * 1000,
                memory_mib: gb("memory").unwrap() * 1024,
                disk_gib: gb("disk").unwrap(),
            }),
            ..Given::default()
        })
    }
    fn dialed(&self) -> Vec<String> {
        self.fake.lock().unwrap().dialed.clone()
    }
}
crate::machines_contract!(Server::start().await);

fn application(server: &Server) -> CloudMachines {
    CloudMachines::builder(server.cloud(), MemoryRetiredKeys::default())
        .build()
        .unwrap()
}
fn key() -> MachineKey {
    MachineKey::new(KEY).unwrap()
}

#[tokio::test]
async fn a_machines_proof_names_its_release_and_digest() {
    let server = Server::start().await;
    let made = application(&server)
        .create(&server.request(), &key())
        .await
        .unwrap();
    assert_eq!(made.proven().identity(), format!("agent37:{TEMPLATE}#3"));
    assert_eq!(made.proven().digest(), Some(DIGEST));
}

#[tokio::test]
async fn every_agent37_status_has_one_meaning() {
    let server = Server::start().await;
    let id = server.plant(Some(&key()));
    let machines = application(&server);
    for (status, expected) in [
        ("provisioning", Some(MachineState::Starting)),
        ("starting", Some(MachineState::Starting)),
        ("waking", Some(MachineState::Starting)),
        ("something_new", Some(MachineState::Starting)),
        ("running", Some(MachineState::Running)),
        ("stopping", Some(MachineState::Stopping)),
        ("stopped", Some(MachineState::Stopped)),
        ("sleeping", Some(MachineState::Stopped)),
        ("failed", Some(MachineState::Failed)),
        ("deleting", Some(MachineState::Removing)),
        ("deleted", None),
    ] {
        server.set(&id, "status", status.into());
        for machine in [MachineRef::new(key()), MachineRef::new(key()).with_id(&id)] {
            let view = machines.state(&machine).await.unwrap();
            assert_eq!(view.map(|view| view.state), expected, "{status}");
        }
    }
}

#[tokio::test]
async fn a_deletion_agent37_has_not_finished_is_pending() {
    let server = Server::start().await;
    let id = server.plant(Some(&key()));
    server.set(&id, "status", "deleting".into());
    let machines = application(&server);
    let machine = MachineRef::new(key());
    assert_eq!(machines.remove(&machine).await, Ok(Removal::Pending));
    server.set(&id, "status", "deleted".into());
    assert_eq!(machines.remove(&machine).await, Ok(Removal::NotFound));
}

#[test]
fn a_size_is_one_agent37_sells() {
    let asked = |milli_cpus, memory_mib, disk_gib| {
        size(MachineSize {
            milli_cpus,
            memory_mib,
            disk_gib,
        })
    };
    assert_eq!(asked(4000, 8192, 20), Ok(Size::new(4, 8, 20).unwrap()));
    for unsold in [
        asked(4500, 8192, 20),
        asked(4000, 8193, 20),
        asked(4000, 8192, 21),
        asked(300_000, 8192, 20),
    ] {
        assert_eq!(unsold, Err(MachineError::InvalidInput));
    }
}

#[test]
fn an_unlimited_lifetime_sleeps_after_the_longest_idle_and_a_hard_one_is_refused() {
    let machines = Agent37Machines::new(crate::providers::agent37::Agent37Config::new(
        crate::providers::agent37::ApiKey::new("sk_live_fixture").unwrap(),
    ))
    .unwrap();
    let cloud = Agent37Cloud::new(machines);
    assert_eq!(
        cloud.spec(&request(Lifetime::Unlimited)).unwrap().idle,
        *IDLE.end()
    );
    assert_eq!(
        cloud
            .spec(&request(Lifetime::Idle(Duration::from_secs(600))))
            .unwrap()
            .idle,
        Duration::from_secs(600)
    );
    assert_eq!(
        cloud.spec(&request(Lifetime::Hard(Duration::from_secs(600)))),
        Err(MachineError::InvalidInput)
    );
    assert_eq!(
        cloud.spec(&request(Lifetime::Idle(Duration::from_secs(60)))),
        Err(MachineError::InvalidInput)
    );
    assert_eq!(
        cloud
            .spec(&request(Lifetime::Idle(Duration::from_millis(600_001))))
            .unwrap()
            .idle,
        Duration::from_secs(601)
    );
    assert_eq!(
        cloud.spec(&request(Lifetime::Idle(Duration::MAX))),
        Err(MachineError::InvalidInput)
    );
}

#[test]
fn an_agent37_proof_round_trips_and_nothing_else_is_agent37s() {
    let proof = proof("nessa-runtime@3", Some(3), Some("sha256:a".into())).unwrap();
    let admitted = admission(&proof).unwrap();
    assert_eq!(
        (admitted.template(), admitted.revision(), admitted.digest()),
        ("nessa-runtime@3", Some(3), "sha256:a")
    );
    let unrevised = admission(&proof_of("agent37:base@latest", Some("d"))).unwrap();
    assert_eq!(unrevised.revision(), None);
    for foreign in [
        proof_of("boat:a:b:1:agents", None),
        // Without a digest it was never admitted.
        proof_of("agent37:nessa-runtime@3#3", None),
        proof_of("agent37:nessa-runtime@3#three", Some("d")),
    ] {
        assert_eq!(
            admission(&foreign).map(drop),
            Err(MachineError::InvalidInput),
            "{foreign:?}"
        );
    }
}

fn proof_of(identity: &str, digest: Option<&str>) -> Proven {
    Proven::new(identity.into(), digest.map(Into::into)).unwrap()
}

#[tokio::test]
async fn a_list_that_says_there_is_more_is_refused() {
    for more in [json!({"has_more": true}), json!({"next_cursor": "abc"})] {
        let server = Server::start().await;
        server.fake.lock().unwrap().more = more;
        let listed = application(&server).list(&Labels::default()).await;
        assert_eq!(listed, Err(MachineError::Provider));
    }
}

#[tokio::test]
async fn a_deletion_agent37_refuses_never_reads_as_nothing_happened() {
    let server = Server::start().await;
    server.plant(Some(&key()));
    server.fake.lock().unwrap().refuses_deletion = true;
    let machines = application(&server);
    // The key is retired by now, and the machine still bills.
    let refused = machines.remove(&MachineRef::new(key())).await;
    assert_eq!(refused, Err(MachineError::Provider));
    let listed = machines.list(&Labels::default()).await.unwrap();
    assert!(listed.machines[0].retired);
}

#[tokio::test]
async fn an_answer_that_makes_no_sense_is_never_a_refusal() {
    let server = Server::start().await;
    let (machines, request) = (application(&server), server.request());
    let made = machines.create(&request, &key()).await.unwrap();
    let id = made.machine().id().unwrap().to_owned();
    let digest = json!(DIGEST);
    for (field, nonsense, sound) in [
        ("image_digest", json!("sha256:a b"), &digest),
        ("image_digest", json!("d".repeat(600)), &digest),
        ("template", json!("a b"), &json!(TEMPLATE)),
        ("template", json!(""), &json!(TEMPLATE)),
    ] {
        server.set(&id, field, nonsense);
        let created = machines.create(&request, &key()).await;
        assert_eq!(created, Err(MachineError::Provider));
        let ready = machines.ready(&request, made.machine(), made.proven());
        assert_eq!(ready.await, Err(MachineError::Provider));
        server.set(&id, field, sound.clone());
    }
    let unproven = Refused {
        cause: RefusalCause::Unproven,
        detail: "missing_digest",
    };
    for none in [json!(null), json!("")] {
        server.set(&id, "image_digest", none);
        let created = machines.create(&request, &key()).await.unwrap();
        assert_eq!(created.refusal(), Some(&unproven));
        let ready = machines.ready(&request, made.machine(), made.proven());
        let refused = MachineError::AdmissionRejected(unproven.clone());
        assert_eq!(ready.await, Err(refused));
    }
}
