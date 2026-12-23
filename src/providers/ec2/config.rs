//! Which part of an AWS account the instances are made in.
use crate::{
    domain::machines::{MachineError, MachineSize},
    ports::IAwsCredentials,
    providers::{
        bounded_http::private,
        named_size::{name_of, NamedSize},
        waking::Patience,
    },
};
use reqwest::Url;
use std::{sync::Arc, time::Duration};

/// The tag that holds an image's name, which a request names as its
/// template.
pub const IMAGE_TAG: &str = "workspace_sdk_image";

/// Arm instances with little beside their processors. The root volume is
/// bought apart from them.
fn sizes() -> Vec<NamedSize> {
    let disk = (8, 50);
    vec![
        NamedSize::new("c7g.medium", 1_000, 2_048, disk),
        NamedSize::new("m7g.medium", 1_000, 4_096, disk),
        NamedSize::new("t4g.small", 2_000, 2_048, disk),
        NamedSize::new("t4g.medium", 2_000, 4_096, disk),
        NamedSize::new("t4g.large", 2_000, 8_192, disk),
        NamedSize::new("t4g.xlarge", 4_000, 16_384, disk),
    ]
}

/// One region of an AWS account, and the launch template that says everything
/// a request does not: the security groups, the instance role, how the
/// metadata service answers.
///
/// Every instance of the region is listed. The volumes of the image are
/// encrypted and deleted with an instance; the launch template must add none,
/// or they stay and cost money after it.
#[derive(Clone)]
pub struct Ec2Config {
    pub(super) credentials: Arc<dyn IAwsCredentials>,
    pub(super) region: String,
    pub(super) endpoint: String,
    pub(super) launch_template: String,
    pub(super) launch_template_version: String,
    pub(super) image_tag: String,
    pub(super) subnets: Vec<String>,
    pub(super) sizes: Vec<NamedSize>,
    pub(super) size: MachineSize,
    pub(super) patience: Patience,
    /// How long a new instance may take to be found.
    pub(super) appears: Patience,
}
impl Ec2Config {
    /// Instances in `region` made from the launch template with the id
    /// `launch_template`, in its default version.
    ///
    /// # Errors
    /// [`MachineError::InvalidInput`] for a region or id AWS could not have
    /// named.
    pub fn new(
        region: impl Into<String>,
        launch_template: impl Into<String>,
        credentials: impl IAwsCredentials + 'static,
    ) -> Result<Self, MachineError> {
        let region = plain(region.into())?;
        Ok(Self {
            credentials: Arc::new(credentials),
            endpoint: format!("https://ec2.{region}.amazonaws.com/"),
            region,
            launch_template: plain(launch_template.into())?,
            launch_template_version: "$Default".into(),
            image_tag: IMAGE_TAG.into(),
            subnets: Vec::new(),
            sizes: sizes(),
            size: MachineSize {
                milli_cpus: 2_000,
                memory_mib: 4_096,
                disk_gib: 20,
            },
            patience: Patience::default(),
            appears: Patience {
                limit: Duration::from_secs(30),
                pause: Duration::from_secs(1),
            },
        })
    }
    /// The API at `endpoint`, for a region whose address is not
    /// `ec2.<region>.amazonaws.com`, or a private one.
    ///
    /// # Errors
    /// [`MachineError::InvalidInput`] unless it is an `https` URL, or an
    /// `http` one on this machine's loopback, without a path.
    pub fn with_endpoint(mut self, endpoint: &str) -> Result<Self, MachineError> {
        let whole =
            Url::parse(endpoint).is_ok_and(|url| url.path() == "/" && url.query().is_none());
        if !whole || !private(endpoint, "https://", "http://") {
            return Err(MachineError::InvalidInput);
        }
        self.endpoint = endpoint.into();
        Ok(self)
    }
    /// One version of the launch template instead of its default one.
    ///
    /// # Errors
    /// [`MachineError::InvalidInput`] for a version AWS could not have named.
    pub fn with_launch_template_version(
        mut self,
        version: impl Into<String>,
    ) -> Result<Self, MachineError> {
        self.launch_template_version = plain(version.into())?;
        Ok(self)
    }
    /// Find images by this tag instead of [`IMAGE_TAG`].
    ///
    /// # Errors
    /// [`MachineError::InvalidInput`] for a name that is not 1 to 128 letters,
    /// digits, `-`, `_`, `.` or `$`.
    pub fn with_image_tag(mut self, tag: impl Into<String>) -> Result<Self, MachineError> {
        self.image_tag = plain(tag.into())?;
        Ok(self)
    }
    /// Spread the instances over `subnets` instead of using the launch
    /// template's. A key always gets the same one of the same subnets. A
    /// request repeated in another availability zone makes a second instance,
    /// so take a subnet away only when no creation is waiting to be repeated.
    ///
    /// # Errors
    /// [`MachineError::InvalidInput`] for an id AWS could not have named.
    pub fn with_subnets(mut self, subnets: Vec<String>) -> Result<Self, MachineError> {
        self.subnets = subnets.into_iter().map(plain).collect::<Result<_, _>>()?;
        Ok(self)
    }
    /// The instance types a request may name instead of the Arm ones this SDK
    /// knows, and the shape for a request that names none, which is one of
    /// them. Without this it has two processors, 4 GiB of memory and 20 GiB of
    /// disk.
    ///
    /// # Errors
    /// [`MachineError::InvalidInput`] when none of `sizes` covers `size`, or
    /// one has a name AWS could not have given.
    pub fn with_sizes(
        mut self,
        sizes: Vec<NamedSize>,
        size: MachineSize,
    ) -> Result<Self, MachineError> {
        name_of(&sizes, size)?;
        for size in &sizes {
            plain(size.name.clone())?;
        }
        (self.sizes, self.size) = (sizes, size);
        Ok(self)
    }
}

/// `name`, if AWS could have given it.
fn plain(name: String) -> Result<String, MachineError> {
    let sound = (1..=128).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.$".contains(&b));
    sound.then_some(name).ok_or(MachineError::InvalidInput)
}
