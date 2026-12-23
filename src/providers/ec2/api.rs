//! The few actions of the EC2 Query API that [`super::Ec2Cloud`] uses, each
//! answer read strictly and bounded.
use super::{
    config::Ec2Config,
    sign::{authorization, form, now, Request, Scope},
};
use crate::{
    domain::machines::{MachineError, KEY_LABEL},
    providers::bounded_http,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use reqwest::Url;
use roxmltree::{Document, Node};
use std::{collections::BTreeMap, time::Duration};

const VERSION: &str = "2016-11-15";
const FORM: &str = "application/x-www-form-urlencoded; charset=utf-8";
/// The most instances on one page of a list: few enough that a page is well
/// below what is read of one answer.
const PER_PAGE: usize = 100;
/// The most pages of one list.
const MAX_PAGES: usize = 500;
/// What EC2 calls an instance it does not know.
const NO_INSTANCE: &str = "InvalidInstanceID.NotFound";

/// An instance as EC2 describes it.
#[derive(Clone)]
pub(super) struct Instance {
    /// Why EC2 last changed its state, such as `Client.InternalError`.
    pub reason: Option<String>,
    pub id: String,
    pub state: String,
    /// The id of the image it was made from.
    pub image: String,
    pub tags: BTreeMap<String, String>,
}
/// An image an instance can be made from.
pub(super) struct Image {
    pub id: String,
    pub root_device: String,
    pub root_gib: u32,
    /// Its other volumes, by their device names.
    pub data_devices: Vec<String>,
}
/// What an instance is made of.
pub(super) struct NewInstance<'a> {
    pub client_token: &'a str,
    pub image: Image,
    pub instance_type: &'a str,
    pub subnet: Option<&'a str>,
    pub disk_gib: u32,
    pub user_data: &'a str,
    pub tags: BTreeMap<&'a str, &'a str>,
}

/// What EC2 answers when it does not take the credentials, or not for this.
const UNAUTHORIZED: [&str; 9] = [
    "AuthFailure",
    "Blocked",
    "ExpiredToken",
    "InvalidClientTokenId",
    "MissingAuthenticationToken",
    "OptInRequired",
    "RequestExpired",
    "SignatureDoesNotMatch",
    "UnauthorizedOperation",
];
/// What EC2 answers when the account's limits do not allow an instance to be made or
/// started.
pub(super) const FUNDS: [&str; 5] = [
    "InstanceLimitExceeded",
    "MaxIOPSLimitExceeded",
    "MaxSpotInstanceCountExceeded",
    "VcpuLimitExceeded",
    "VolumeLimitExceeded",
];

/// Why an action has no answer to use.
#[derive(Debug)]
pub(super) enum Refusal {
    /// It was not sent.
    NotSent(MachineError),
    /// EC2 refused it, with this status and code.
    Status(u16, String),
    /// There was no answer, or one that makes no sense: it may have taken
    /// effect.
    Unknown,
}
impl Refusal {
    /// What it says against the account: its credentials and what they may
    /// do, or its limits.
    pub fn account(&self) -> Option<MachineError> {
        match self {
            Self::Status(_, code) if UNAUTHORIZED.contains(&code.as_str()) => {
                Some(MachineError::Unauthorized)
            }
            Self::Status(_, code) if FUNDS.contains(&code.as_str()) => Some(MachineError::Funds),
            _ => None,
        }
    }
}
impl From<Refusal> for MachineError {
    /// For every action but a creation, whose refusals say more.
    fn from(refusal: Refusal) -> Self {
        match refusal {
            Refusal::NotSent(error) => error,
            refusal => refusal.account().unwrap_or(Self::Provider),
        }
    }
}

type Pairs = Vec<(String, String)>;
fn pair(name: impl Into<String>, value: impl Into<String>) -> (String, String) {
    (name.into(), value.into())
}

#[derive(Clone)]
pub(super) struct Api {
    http: reqwest::Client,
    config: Ec2Config,
    endpoint: Url,
    host: String,
}
impl Api {
    pub fn new(config: Ec2Config) -> Result<Self, MachineError> {
        let endpoint = Url::parse(&config.endpoint).map_err(|_| MachineError::InvalidInput)?;
        let host = endpoint.host_str().ok_or(MachineError::InvalidInput)?;
        let host = match endpoint.port() {
            Some(port) => format!("{host}:{port}"),
            None => host.to_owned(),
        };
        let http = bounded_http::client(&config.endpoint, Duration::from_secs(60))
            .map_err(|_| MachineError::Provider)?;
        Ok(Self {
            http,
            config,
            endpoint,
            host,
        })
    }
    pub fn config(&self) -> &Ec2Config {
        &self.config
    }

    async fn call(&self, action: &str, mut pairs: Pairs) -> Result<String, Refusal> {
        let credentials = self.config.credentials.credentials().await;
        let credentials = credentials.map_err(Refusal::NotSent)?;
        pairs.push(pair("Action", action));
        pairs.push(pair("Version", VERSION));
        let (body, date) = (form(&pairs), now());
        let mut headers = vec![
            ("content-type", FORM),
            ("host", &self.host),
            ("x-amz-date", &date),
        ];
        let session = credentials.session();
        headers.extend(session.map(|token| ("x-amz-security-token", token.expose())));
        let scope = Scope {
            region: &self.config.region,
            service: "ec2",
            date: &date,
        };
        let signed = Request {
            method: "POST",
            query: "",
            headers: &headers,
            body: body.as_bytes(),
        };
        let authorization = authorization(&credentials, &scope, &signed);
        let mut request = self
            .http
            .post(self.endpoint.clone())
            .header("authorization", authorization);
        for (name, value) in headers {
            request = request.header(name, value);
        }
        let answer = bounded_http::answer(request.body(body), bounded_http::MAX_ANSWER).await;
        let (status, body) = answer.ok_or(Refusal::Unknown)?;
        let body = String::from_utf8(body).map_err(|_| Refusal::Unknown)?;
        match status.is_success() {
            true => Ok(body),
            false => Err(Refusal::Status(status.as_u16(), code(&body))),
        }
    }

    /// Every instance, or only those tagged with `key`, also ones deleted a
    /// short while ago.
    pub async fn list(&self, key: Option<&str>) -> Result<Vec<Instance>, Refusal> {
        let mut found = Vec::new();
        let mut next: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let mut pairs = vec![pair("MaxResults", PER_PAGE.to_string())];
            if let Some(key) = key {
                pairs.push(pair("Filter.1.Name", format!("tag:{KEY_LABEL}")));
                pairs.push(pair("Filter.1.Value.1", key));
            }
            pairs.extend(next.take().map(|token| pair("NextToken", token)));
            let (instances, token) = described(&self.call("DescribeInstances", pairs).await?)?;
            found.extend(instances);
            match token {
                Some(token) => next = Some(token),
                None => return Ok(found),
            }
        }
        Err(Refusal::Unknown)
    }
    /// One instance, or `None` when EC2 does not know it. For a while it may
    /// not know one it just made.
    pub async fn read(&self, id: &str) -> Result<Option<Instance>, Refusal> {
        let pairs = vec![pair("InstanceId.1", id)];
        let answer = match self.call("DescribeInstances", pairs).await {
            Err(Refusal::Status(_, code)) if code == NO_INSTANCE => return Ok(None),
            answer => answer?,
        };
        match described(&answer)?.0.pop() {
            Some(instance) if instance.id != id => Err(Refusal::Unknown),
            found => Ok(found),
        }
    }
    /// The newest of the account's own images that is called `name`.
    pub async fn image(&self, name: &str) -> Result<Option<Image>, Refusal> {
        let tag = &self.config.image_tag;
        let pairs = vec![
            pair("Owner.1", "self"),
            pair("Filter.1.Name", format!("tag:{tag}")),
            pair("Filter.1.Value.1", name),
            pair("Filter.2.Name", "state"),
            pair("Filter.2.Value.1", "available"),
        ];
        let answer = self.call("DescribeImages", pairs).await?;
        read(&answer, |root| {
            // `*` and `?` in a filter stand for other text.
            let named = |image: &Node<'_, '_>| tags(*image).get(tag).is_some_and(|t| t == name);
            // Dates are written so that the later one sorts last.
            let newest = items(root, "imagesSet")
                .filter(named)
                .max_by_key(|image| (text(*image, "creationDate"), text(*image, "imageId")));
            match newest {
                Some(newest) => image(newest).map(Some),
                None => Some(None),
            }
        })
    }
    pub async fn create(&self, new: NewInstance<'_>) -> Result<Instance, Refusal> {
        let mut pairs = vec![
            pair("ClientToken", new.client_token),
            pair("MinCount", "1"),
            pair("MaxCount", "1"),
            pair(
                "LaunchTemplate.LaunchTemplateId",
                &self.config.launch_template,
            ),
            pair(
                "LaunchTemplate.Version",
                &self.config.launch_template_version,
            ),
            pair("ImageId", new.image.id),
            pair("InstanceType", new.instance_type),
            // Shutting down from inside keeps the disk too.
            pair("InstanceInitiatedShutdownBehavior", "stop"),
            pair(
                "BlockDeviceMapping.1.Ebs.VolumeSize",
                new.disk_gib.to_string(),
            ),
            pair("BlockDeviceMapping.1.Ebs.VolumeType", "gp3"),
            pair("UserData", STANDARD.encode(new.user_data)),
        ];
        // Every volume goes with the instance, whatever the image says.
        let devices = [new.image.root_device].into_iter();
        for (index, device) in devices.chain(new.image.data_devices).enumerate() {
            let mapping = format!("BlockDeviceMapping.{}", index + 1);
            pairs.push(pair(format!("{mapping}.DeviceName"), device));
            pairs.push(pair(format!("{mapping}.Ebs.Encrypted"), "true"));
            pairs.push(pair(format!("{mapping}.Ebs.DeleteOnTermination"), "true"));
        }
        pairs.extend(new.subnet.map(|subnet| pair("SubnetId", subnet)));
        for (at, kind) in [(1, "instance"), (2, "volume")] {
            let specification = format!("TagSpecification.{at}");
            pairs.push(pair(format!("{specification}.ResourceType"), kind));
            for (index, (name, value)) in new.tags.iter().enumerate() {
                let tag = format!("{specification}.Tag.{}", index + 1);
                pairs.push(pair(format!("{tag}.Key"), *name));
                pairs.push(pair(format!("{tag}.Value"), *value));
            }
        }
        let answer = self.call("RunInstances", pairs).await?;
        read(&answer, |root| {
            instance(items(root, "instancesSet").next()?)
        })
    }
    pub async fn start(&self, id: &str) -> Result<(), Refusal> {
        let pairs = vec![pair("InstanceId.1", id)];
        self.call("StartInstances", pairs).await.map(drop)
    }
    pub async fn stop(&self, id: &str) -> Result<(), Refusal> {
        let pairs = vec![pair("InstanceId.1", id)];
        self.call("StopInstances", pairs).await.map(drop)
    }
    /// Delete an instance and its volumes. One already deleted is accepted for
    /// as long as EC2 describes it. One EC2 says it does not know is not: it
    /// may still run.
    /// <https://docs.aws.amazon.com/ec2/latest/devguide/eventual-consistency.html>
    pub async fn delete(&self, id: &str) -> Result<(), Refusal> {
        let pairs = vec![pair("InstanceId.1", id)];
        self.call("TerminateInstances", pairs).await.map(drop)
    }
}

/// What `shape` makes of `answer`, or [`Refusal::Unknown`] when it is no XML
/// or `shape` finds something missing.
fn read<T>(answer: &str, shape: impl FnOnce(Node<'_, '_>) -> Option<T>) -> Result<T, Refusal> {
    let document = Document::parse(answer).map_err(|_| Refusal::Unknown)?;
    shape(document.root_element()).ok_or(Refusal::Unknown)
}
/// The code in EC2's description of a failure, empty for one that is not
/// EC2's.
fn code(answer: &str) -> String {
    let code = read(answer, |root| {
        let mut nodes = root.descendants();
        let code = nodes.find(|node| node.has_tag_name("Code"))?;
        code.text().map(str::to_owned)
    });
    code.unwrap_or_default()
}
fn child<'a, 'd>(node: Node<'a, 'd>, name: &str) -> Option<Node<'a, 'd>> {
    let mut children = node.children();
    children.find(|child| child.tag_name().name() == name)
}
fn items<'a, 'd: 'a>(node: Node<'a, 'd>, set: &str) -> impl Iterator<Item = Node<'a, 'd>> {
    let items = child(node, set).into_iter().flat_map(|set| set.children());
    items.filter(|item| item.tag_name().name() == "item")
}
/// What `node`'s child `name` holds, unless it is empty or not there.
fn text(node: Node<'_, '_>, name: &str) -> Option<String> {
    child(node, name)?.text().map(str::to_owned)
}
fn tags(node: Node<'_, '_>) -> BTreeMap<String, String> {
    items(node, "tagSet")
        .filter_map(|tag| Some((text(tag, "key")?, text(tag, "value").unwrap_or_default())))
        .collect()
}
fn instance(node: Node<'_, '_>) -> Option<Instance> {
    Some(Instance {
        id: text(node, "instanceId")?,
        state: text(child(node, "instanceState")?, "name")?,
        image: text(node, "imageId")?,
        reason: child(node, "stateReason").and_then(|reason| text(reason, "code")),
        tags: tags(node),
    })
}
fn image(node: Node<'_, '_>) -> Option<Image> {
    let root_device = text(node, "rootDeviceName")?;
    let mut root_gib = None;
    let mut data_devices = Vec::new();
    for device in items(node, "blockDeviceMapping") {
        // Without this it is a disk of the host, which goes with the instance.
        let Some(volume) = child(device, "ebs") else {
            continue;
        };
        match text(device, "deviceName")? {
            name if name == root_device => root_gib = text(volume, "volumeSize")?.parse().ok(),
            name => data_devices.push(name),
        }
    }
    Some(Image {
        id: text(node, "imageId")?,
        root_gib: root_gib?,
        root_device,
        data_devices,
    })
}
/// The instances on one page, and the token of the next.
fn described(answer: &str) -> Result<(Vec<Instance>, Option<String>), Refusal> {
    read(answer, |root| {
        if root.tag_name().name() != "DescribeInstancesResponse" {
            return None;
        }
        let instances = items(root, "reservationSet")
            .flat_map(|reservation| items(reservation, "instancesSet"));
        let instances: Option<_> = instances.map(instance).collect();
        Some((instances?, text(root, "nextToken")))
    })
}
