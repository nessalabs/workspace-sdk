//! The EC2 Query API with an account behind it, for the shared contract. It
//! answers in the shapes of Amazon's documentation, checks every signature,
//! and refuses what that says EC2 refuses; it was never compared with a live
//! account.
use super::super::{
    super::{
        config::Ec2Config,
        sign::{authorization, form, hex, now, Request as Signed, Scope},
    },
    *,
};
use crate::{
    domain::machines::Lifetime,
    ports::{AccessKey, AwsCredentials},
    providers::{exports::read_by_a_shell, waking::Patience},
    testing::{
        http_trouble::{layer, HttpTrouble, Wire},
        Given, IContractCloud, Step, Trouble,
    },
};
use axum::{
    extract::State,
    http::{HeaderMap, Method, StatusCode, Uri},
    middleware::from_fn_with_state,
    response::{IntoResponse, Response},
    routing::post,
    Router,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Mutex},
    time::Duration,
};

const REGION: &str = "eu-west-1";
pub(super) const TEMPLATE: &str = "registry.example/sandbox@sha256:abc";
pub(super) const IMAGE: &str = "ami-0123456789abcdef0";
pub(super) const OTHER_IMAGE: &str = "ami-00000000000000bad";
const LAUNCH_TEMPLATE: &str = "lt-0123456789abcdef0";
/// Few enough that the contract reads more than one page.
const PER_PAGE: usize = 3;

/// How long a test waits for this account.
const SOON: Patience = Patience {
    limit: Duration::from_secs(5),
    pause: Duration::from_millis(10),
};

type Form = BTreeMap<String, String>;
fn read_form(body: &[u8]) -> Form {
    let url = format!("http://form/?{}", std::str::from_utf8(body).unwrap());
    let url = reqwest::Url::parse(&url).unwrap();
    url.query_pairs().into_owned().collect()
}
/// The kind of an action, which only its form says.
fn step(_: &Method, _: &Uri, body: &[u8]) -> Option<Step> {
    let form = read_form(body);
    match form["Action"].as_str() {
        "RunInstances" => Some(Step::Create),
        "DescribeInstances" if form.contains_key("InstanceId.1") => Some(Step::Read),
        "DescribeInstances" => Some(Step::List),
        "StartInstances" => Some(Step::Start),
        "StopInstances" => Some(Step::Stop),
        "TerminateInstances" => Some(Step::Delete),
        _ => None,
    }
}
fn refused(status: u16, code: &str) -> Response {
    let body = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Response><Errors><Error>\
         <Code>{code}</Code><Message>no &amp; no</Message></Error></Errors>\
         <RequestID>r-1</RequestID></Response>"
    );
    (StatusCode::from_u16(status).unwrap(), body).into_response()
}
fn answered(action: &str, content: &str) -> Response {
    let xmlns = "http://ec2.amazonaws.com/doc/2016-11-15/";
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<{action}Response xmlns=\"{xmlns}\">\
         <requestId>r-1</requestId>{content}</{action}Response>"
    )
    .into_response()
}

#[derive(Clone)]
pub(super) struct Made {
    pub(super) id: String,
    pub(super) state: String,
    pub(super) image: String,
    pub(super) tags: Form,
    pub(super) reason: Option<&'static str>,
    /// The request it was made from.
    pub(super) form: Form,
}
impl Made {
    fn xml(&self) -> String {
        let escape = |text: &str| text.replace('&', "&amp;").replace('<', "&lt;");
        let tags = self.tags.iter().map(|(name, value)| {
            let (name, value) = (escape(name), escape(value));
            format!("<item><key>{name}</key><value>{value}</value></item>")
        });
        let reason = self.reason.map_or(String::new(), |code| {
            format!("<stateReason><code>{code}</code><message>no</message></stateReason>")
        });
        format!(
            "<item><instanceId>{}</instanceId><imageId>{}</imageId><instanceState>\
             <code>16</code><name>{}</name></instanceState>{reason}<tagSet>{}</tagSet></item>",
            self.id,
            self.image,
            self.state,
            tags.collect::<String>()
        )
    }
}
pub(super) struct Image {
    pub(super) id: &'static str,
    pub(super) name: &'static str,
    pub(super) created: &'static str,
    pub(super) root_gib: u32,
    /// Its other volume.
    pub(super) data: Option<&'static str>,
}
#[derive(Default)]
struct Account {
    instances: Vec<Made>,
    images: Vec<Image>,
    /// By zone too, which a subnet has one of: EC2 knows a token only there.
    tokens: HashMap<(Option<String>, String), (Form, String)>,
    next: usize,
    refuse_next: Option<(u16, &'static str)>,
    /// Searches that do not show the newest instance yet, and reads by id.
    hidden: (usize, usize),
    /// Accept the next creation, then leave it in this state for this reason.
    give_up_next: Option<(&'static str, &'static str)>,
    /// The filter images were last looked for with.
    images_by: String,
    credentials: Option<AwsCredentials>,
}
impl Account {
    fn add(&mut self, tags: Form, form: Form) -> Made {
        self.next += 1;
        let made = Made {
            id: format!("i-{:017x}", self.next),
            state: "running".into(),
            image: form.get("ImageId").map_or(IMAGE, String::as_str).into(),
            tags,
            reason: None,
            form,
        };
        self.instances.push(made.clone());
        made
    }
    fn one(&mut self, id: &str) -> Option<&mut Made> {
        self.instances.iter_mut().find(|made| made.id == id)
    }
    /// Whether the signature is the account's own.
    fn admits(&self, headers: &HeaderMap, body: &[u8]) -> bool {
        let held = self.credentials.as_ref().unwrap();
        let header = |name: &str| headers.get(name).map_or("", |v| v.to_str().unwrap());
        let mut signed = vec![
            ("content-type", header("content-type")),
            ("host", header("host")),
            ("x-amz-date", header("x-amz-date")),
        ];
        if let Some(session) = held.session() {
            signed.push(("x-amz-security-token", session.expose()));
            if header("x-amz-security-token") != session.expose() {
                return false;
            }
        }
        let request = Signed {
            method: "POST",
            query: "",
            headers: &signed,
            body,
        };
        let scope = Scope {
            region: REGION,
            service: "ec2",
            date: header("x-amz-date"),
        };
        // EC2 takes a request for five minutes; a test has no reason to come
        // near that.
        header("x-amz-date")[..8] == now()[..8]
            && header("authorization") == authorization(held, &scope, &request)
    }

    fn run(&mut self, form: Form) -> Response {
        if let Some((status, code)) = self.refuse_next.take() {
            return refused(status, code);
        }
        let token = (form.get("SubnetId").cloned(), form["ClientToken"].clone());
        if let Some((before, id)) = self.tokens.get(&token).cloned() {
            let made = self.one(&id).unwrap();
            return match made.state.as_str() {
                _ if before != form => refused(400, "IdempotentParameterMismatch"),
                "terminated" | "shutting-down" => refused(400, "IdempotentInstanceTerminated"),
                _ => answered(
                    "RunInstances",
                    &format!("<instancesSet>{}</instancesSet>", made.xml()),
                ),
            };
        }
        if let Err(code) = self.sound(&form) {
            return refused(400, code);
        }
        let made = self.add(tags_of(&form, 1), form.clone());
        self.tokens.insert(token, (form, made.id.clone()));
        let mut answer = made;
        answer.state = "pending".into();
        if let Some((state, reason)) = self.give_up_next.take() {
            let made = self.one(&answer.id).unwrap();
            (made.state, made.reason) = (state.into(), Some(reason));
        }
        let set = format!("<instancesSet>{}</instancesSet>", answer.xml());
        answered("RunInstances", &set)
    }
    /// How EC2 refuses a request, by its documentation.
    fn sound(&self, form: &Form) -> Result<(), &'static str> {
        let get = |name: &str| form.get(name).map_or("", String::as_str);
        let image = self.images.iter().find(|image| image.id == get("ImageId"));
        let image = image.ok_or("InvalidAMIID.NotFound")?;
        let disk: u32 = get("BlockDeviceMapping.1.Ebs.VolumeSize").parse().unwrap();
        if get("BlockDeviceMapping.1.DeviceName") != "/dev/xvda" || disk < image.root_gib {
            return Err("InvalidBlockDeviceMapping");
        }
        // Without these a volume is not encrypted, or bills after the
        // instance is gone.
        for (at, device) in ["/dev/xvda"].into_iter().chain(image.data).enumerate() {
            let volume_is = |name: &str| get(&format!("BlockDeviceMapping.{}.{name}", at + 1));
            assert_eq!(volume_is("DeviceName"), device);
            assert_eq!(volume_is("Ebs.Encrypted"), "true");
            assert_eq!(volume_is("Ebs.DeleteOnTermination"), "true");
        }
        let user_data = STANDARD.decode(get("UserData")).unwrap();
        let (instance, volume) = (tags_of(form, 1), tags_of(form, 2));
        let tagged = instance.len() <= 50
            && instance.keys().all(|name| !name.starts_with("aws:"))
            && instance.values().all(|value| value.len() <= 256);
        let sound = tagged
            && user_data.len() <= 16 * 1024
            && get("ClientToken").len() <= 64
            && get("LaunchTemplate.LaunchTemplateId") == LAUNCH_TEMPLATE
            && (get("MinCount"), get("MaxCount")) == ("1", "1");
        if !sound {
            return Err("InvalidParameterValue");
        }
        // Without this the disk is lost when the instance shuts itself down.
        assert_eq!(get("InstanceInitiatedShutdownBehavior"), "stop");
        assert_eq!(get("TagSpecification.1.ResourceType"), "instance");
        assert_eq!(get("TagSpecification.2.ResourceType"), "volume");
        assert_eq!(instance, volume);
        Ok(())
    }
    fn describe(&mut self, form: &Form) -> Response {
        let left = match form.contains_key("InstanceId.1") {
            true => &mut self.hidden.1,
            false => &mut self.hidden.0,
        };
        let hidden = usize::from(*left > 0);
        *left = left.saturating_sub(1);
        let shown = &self.instances[..self.instances.len() - hidden.min(self.instances.len())];
        if let Some(id) = form.get("InstanceId.1") {
            // The two may not be used together.
            assert_eq!(form.get("MaxResults"), None);
            return match shown.iter().find(|made| &made.id == id) {
                Some(made) => answered("DescribeInstances", &reservations([made])),
                None => refused(400, "InvalidInstanceID.NotFound"),
            };
        }
        let wanted: Vec<_> = shown
            .iter()
            .filter(|made| filtered(form, &made.tags))
            .collect();
        // More could be longer than what the adapter reads of one answer.
        let asked: usize = form["MaxResults"].parse().unwrap();
        assert!((5..=100).contains(&asked), "{asked} on a page");
        let from = form.get("NextToken").map_or(0, |t| t.parse().unwrap());
        let page = wanted.iter().skip(from).take(PER_PAGE);
        let mut content = reservations(page.copied());
        if wanted.len() > from + PER_PAGE {
            let next = from + PER_PAGE;
            content += &format!("<nextToken>{next}</nextToken>");
        }
        answered("DescribeInstances", &content)
    }
    fn images(&mut self, form: &Form) -> Response {
        assert_eq!(form["Owner.1"], "self");
        assert_eq!(form["Filter.2.Name"], "state");
        assert_eq!(form["Filter.2.Value.1"], "available");
        self.images_by = form["Filter.1.Name"].clone();
        let tag = form["Filter.1.Name"].strip_prefix("tag:").unwrap();
        let images = self.images.iter().map(|image| {
            let (tag, name) = (tag.to_owned(), image.name.to_owned());
            (image, Form::from([(tag, name)]))
        });
        let shown = images.filter(|(_, tags)| filtered(form, tags));
        let items = shown.map(|(image, _)| {
            let data = image.data.map_or(String::new(), |device| {
                format!("<item><deviceName>{device}</deviceName><ebs><volumeSize>1</volumeSize></ebs></item>")
            });
            format!(
                "<item><imageId>{}</imageId><creationDate>{}</creationDate>\
                 <rootDeviceName>/dev/xvda</rootDeviceName><blockDeviceMapping>\
                 <item><deviceName>/dev/sdb</deviceName><virtualName>ephemeral0</virtualName></item>\
                 <item><deviceName>/dev/xvda</deviceName><ebs><volumeSize>{}</volumeSize></ebs></item>\
                 {data}</blockDeviceMapping><tagSet><item><key>{tag}</key><value>{}</value></item></tagSet>\
                 </item>",
                image.id, image.created, image.root_gib, image.name
            )
        });
        let items: String = items.collect();
        answered("DescribeImages", &format!("<imagesSet>{items}</imagesSet>"))
    }
    fn change(&mut self, action: &str, form: &Form) -> Response {
        if let Some((status, code)) = self.refuse_next.take() {
            return refused(status, code);
        }
        let Some(made) = self.one(&form["InstanceId.1"]) else {
            return refused(400, "InvalidInstanceID.NotFound");
        };
        let state = match (action, made.state.as_str()) {
            ("StartInstances", "stopped" | "running") => "running",
            ("StopInstances", "running" | "stopped") => "stopped",
            ("TerminateInstances", _) => "terminated",
            _ => return refused(400, "IncorrectInstanceState"),
        };
        made.state = state.into();
        answered(action, "<instancesSet/>")
    }
}
/// Each instance in a reservation of its own, as they were asked for.
fn reservations<'a>(made: impl IntoIterator<Item = &'a Made>) -> String {
    let items = made.into_iter().map(|made| {
        let instances = format!("<instancesSet>{}</instancesSet>", made.xml());
        format!("<item><reservationId>r-1</reservationId>{instances}</item>")
    });
    let items: String = items.collect();
    format!("<reservationSet>{items}</reservationSet>")
}
fn tags_of(form: &Form, specification: usize) -> Form {
    let tag = |at: usize, part: &str| {
        let name = format!("TagSpecification.{specification}.Tag.{at}.{part}");
        form.get(&name).cloned()
    };
    (1..)
        .map_while(|at| Some((tag(at, "Key")?, tag(at, "Value")?)))
        .collect()
}
/// Whether `tags` pass the first filter, where `*` stands for any text.
fn filtered(form: &Form, tags: &Form) -> bool {
    let Some(name) = form.get("Filter.1.Name") else {
        return true;
    };
    let value = tags.get(name.strip_prefix("tag:").unwrap());
    let wanted = form["Filter.1.Value.1"].as_str();
    value.is_some_and(|value| match wanted.strip_suffix('*') {
        Some(start) => value.starts_with(start),
        None => value == wanted,
    })
}

type Shared = Arc<Mutex<Account>>;
async fn act(
    State(account): State<Shared>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let mut account = account.lock().unwrap();
    if !account.admits(&headers, &body) {
        return refused(401, "AuthFailure");
    }
    let form = read_form(&body);
    assert_eq!(form["Version"], "2016-11-15");
    match form["Action"].as_str() {
        "RunInstances" => account.run(form),
        "DescribeInstances" => account.describe(&form),
        "DescribeImages" => account.images(&form),
        action => account.change(action, &form),
    }
}

/// One AWS account that can go wrong.
pub(super) struct FakeEc2 {
    account: Shared,
    trouble: Arc<HttpTrouble>,
    base: String,
    task: tokio::task::JoinHandle<()>,
}
impl Drop for FakeEc2 {
    fn drop(&mut self) {
        self.task.abort();
    }
}
pub(super) fn credentials() -> AwsCredentials {
    let secret = AccessKey::new("fixture/secret+key").unwrap();
    let session = AccessKey::new("fixture//session==").unwrap();
    AwsCredentials::new("AKIAFIXTURE", secret, Some(session)).unwrap()
}
impl FakeEc2 {
    pub(super) async fn start() -> Self {
        let account = Shared::default();
        {
            let mut account = account.lock().unwrap();
            account.credentials = Some(credentials());
            account.images.push(Image {
                id: IMAGE,
                name: TEMPLATE,
                created: "2026-12-01T00:00:00.000Z",
                root_gib: 8,
                data: None,
            });
        }
        let trouble = Arc::new(HttpTrouble::on(Wire {
            step,
            refused: || refused(401, "AuthFailure"),
            rejected: || refused(400, "InvalidParameterValue"),
        }));
        let router = Router::new()
            .route("/", post(act))
            .layer(from_fn_with_state(trouble.clone(), layer))
            .with_state(account.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        Self {
            account,
            trouble,
            base,
            task,
        }
    }
    pub(super) fn config(&self) -> Ec2Config {
        let config = Ec2Config::new(REGION, LAUNCH_TEMPLATE, credentials()).unwrap();
        let mut config = config.with_endpoint(&self.base).unwrap();
        config.patience = SOON;
        config.appears = SOON;
        config
    }
    pub(super) fn add_image(&self, image: Image) {
        self.account.lock().unwrap().images.push(image);
    }
    pub(super) fn change(&self, id: &str, change: impl FnOnce(&mut Made)) {
        change(self.account.lock().unwrap().one(id).unwrap());
    }
    pub(super) fn made(&self, id: &str) -> Made {
        self.account.lock().unwrap().one(id).unwrap().clone()
    }
    /// Refuse the next creation, start, stop or deletion.
    pub(super) fn refuse_next(&self, status: u16, code: &'static str) {
        self.account.lock().unwrap().refuse_next = Some((status, code));
    }
    /// Accept the next creation, then leave it in this state for this reason.
    pub(super) fn give_up_next(&self, state: &'static str, reason: &'static str) {
        self.account.lock().unwrap().give_up_next = Some((state, reason));
    }
    /// Take only `credentials` from now on.
    pub(super) fn take_only(&self, credentials: AwsCredentials) {
        self.account.lock().unwrap().credentials = Some(credentials);
    }
    /// The filter images were last looked for with.
    pub(super) fn asked_images_by(&self) -> String {
        self.account.lock().unwrap().images_by.clone()
    }
    /// Do not show the newest instance in this many searches, nor in this many
    /// reads by its id.
    pub(super) fn hide_for(&self, searches: usize, reads: usize) {
        self.account.lock().unwrap().hidden = (searches, reads);
    }
}

#[async_trait]
impl IContractCloud for FakeEc2 {
    type Cloud = Ec2Cloud;
    fn cloud(&self) -> Ec2Cloud {
        Ec2Cloud::new(self.config()).unwrap()
    }
    fn request(&self) -> MachineRequest {
        MachineRequest::builder(TEMPLATE, Lifetime::Unlimited)
            .variables(BTreeMap::from([("WORKSPACE".into(), "it's w-1".into())]))
            .build()
            .unwrap()
    }
    fn unenforced(&self) -> Lifetime {
        Lifetime::Hard(Duration::from_secs(3600))
    }
    fn other_proof(&self) -> Proven {
        proven(OTHER_IMAGE).unwrap()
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
        let account = self.account.lock().unwrap();
        let billed = account.instances.iter().filter(|m| m.state != "terminated");
        billed
            .map(|made| {
                let key = made.tags.get(KEY_LABEL);
                (
                    made.id.clone(),
                    key.map(|key| MachineKey::new(key).unwrap()),
                )
            })
            .collect()
    }
    fn plant(&self, key: Option<&MachineKey>) -> String {
        let tags = match key {
            Some(key) => Form::from([
                (KEY_LABEL.into(), key.as_str().into()),
                (TEMPLATE_LABEL.into(), TEMPLATE.into()),
            ]),
            None => Form::from([("someone".into(), "else's".into())]),
        };
        self.account.lock().unwrap().add(tags, Form::new()).id
    }
    fn plant_other(&self, key: &MachineKey) -> String {
        let id = self.plant(Some(key));
        self.change(&id, |made| {
            made.image = OTHER_IMAGE.into();
            made.tags.insert(TEMPLATE_LABEL.into(), "another".into());
        });
        id
    }
    fn unknown_template(&self) -> Option<String> {
        // To EC2 this is a pattern that every image passes.
        Some("*".into())
    }
    fn given(&self, id: &str) -> Option<Given> {
        let form = self.account.lock().unwrap().one(id)?.form.clone();
        let user_data = STANDARD.decode(&form["UserData"]).unwrap();
        // The shapes as Amazon's documentation gives them.
        let (milli_cpus, memory_mib) = match form["InstanceType"].as_str() {
            "c7g.medium" => (1_000, 2_048),
            "m7g.medium" => (1_000, 4_096),
            "t4g.small" => (2_000, 2_048),
            "t4g.medium" => (2_000, 4_096),
            "t4g.large" => (2_000, 8_192),
            "t4g.xlarge" => (4_000, 16_384),
            other => panic!("{other} is no instance type"),
        };
        let disk = &form["BlockDeviceMapping.1.Ebs.VolumeSize"];
        Some(Given {
            lifetime: Some(Lifetime::Unlimited),
            shown: read_by_a_shell(&String::from_utf8(user_data).unwrap()),
            size: Some(MachineSize {
                milli_cpus,
                memory_mib,
                disk_gib: disk.parse().unwrap(),
            }),
            ..Given::default()
        })
    }
    fn dialed(&self) -> Vec<String> {
        Vec::new()
    }
}

#[test]
fn the_stand_in_refuses_a_changed_request() {
    let account = Account {
        credentials: Some(credentials()),
        ..Account::default()
    };
    let body = form(&[("Action".into(), "DescribeInstances".into())]);
    let date = now();
    let held = credentials();
    let session = held.session().unwrap().expose().to_owned();
    let signed = [
        ("content-type", "text/plain"),
        ("host", "ec2.test"),
        ("x-amz-date", date.as_str()),
        ("x-amz-security-token", session.as_str()),
    ];
    let scope = Scope {
        region: REGION,
        service: "ec2",
        date: &date,
    };
    let request = Signed {
        method: "POST",
        query: "",
        headers: &signed,
        body: body.as_bytes(),
    };
    let mut headers = HeaderMap::new();
    for (name, value) in signed {
        headers.insert(name, value.parse().unwrap());
    }
    let authorization = authorization(&held, &scope, &request);
    headers.insert("authorization", authorization.parse().unwrap());
    assert!(account.admits(&headers, body.as_bytes()));
    assert!(!account.admits(&headers, hex(body.as_bytes()).as_bytes()));
    headers.remove("x-amz-security-token");
    assert!(!account.admits(&headers, body.as_bytes()));
}
