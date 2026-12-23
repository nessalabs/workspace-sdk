//! Which Fly app the machines are in, and how it is reached.
use crate::{
    domain::machines::{MachineError, MachineSize, SizeOffer},
    ports::IAccessKey,
    providers::{bounded_http::private, waking::Patience},
};
use std::sync::Arc;

/// The public Machines API.
pub const DEFAULT_API: &str = "https://api.machines.dev";

/// Shared processors, and the smallest and largest memory in MiB each number
/// of them comes with, by Fly's documentation.
const SHAPES: [(u32, u32, u32); 4] = [
    (1, 256, 2_048),
    (2, 512, 4_096),
    (4, 1_024, 8_192),
    (8, 2_048, 16_384),
];
/// The largest root disk, in GiB.
const MAX_DISK: u32 = 50;

/// Every shape a request may name: each memory is twice the one before it.
pub(super) fn offers() -> Vec<SizeOffer> {
    SHAPES
        .iter()
        .flat_map(|&(cpus, least, most)| {
            let memories = std::iter::successors(Some(least), |memory| Some(memory * 2));
            memories
                .take_while(move |memory| *memory <= most)
                .map(move |memory_mib| SizeOffer {
                    milli_cpus: cpus * 1_000,
                    memory_mib,
                    min_disk_gib: 1,
                    max_disk_gib: MAX_DISK,
                })
        })
        .collect()
}

/// A Fly app that holds nothing but the caller's machines, and how it is
/// reached.
#[derive(Clone)]
pub struct FlyConfig {
    pub(super) key: Arc<dyn IAccessKey>,
    pub(super) app: String,
    pub(super) api: String,
    pub(super) region: Option<String>,
    pub(super) size: MachineSize,
    pub(super) patience: Patience,
}
impl FlyConfig {
    /// The machines of `app`, opened with `key`: a token that may deploy it.
    ///
    /// # Errors
    /// [`MachineError::InvalidInput`] for a name no Fly app has.
    pub fn new(
        app: impl Into<String>,
        key: impl IAccessKey + 'static,
    ) -> Result<Self, MachineError> {
        let app = app.into();
        if !plain(&app) {
            return Err(MachineError::InvalidInput);
        }
        Ok(Self {
            key: Arc::new(key),
            app,
            api: DEFAULT_API.into(),
            region: None,
            size: MachineSize {
                milli_cpus: 1_000,
                memory_mib: 1_024,
                disk_gib: 8,
            },
            patience: Patience::default(),
        })
    }
    /// The API at `base` instead of [`DEFAULT_API`].
    ///
    /// # Errors
    /// [`MachineError::InvalidInput`] unless it is an `https` URL, or an
    /// `http` one on this machine's loopback, with no user, query or fragment:
    /// the key is never sent in clear text across a network.
    pub fn with_api_base(mut self, base: &str) -> Result<Self, MachineError> {
        if !private(base, "https://", "http://") {
            return Err(MachineError::InvalidInput);
        }
        self.api = base.trim_end_matches('/').into();
        Ok(self)
    }
    /// Make the machines in `region`, such as `iad`, and not where Fly
    /// chooses.
    ///
    /// # Errors
    /// [`MachineError::InvalidInput`] for a name no region has.
    pub fn with_region(mut self, region: impl Into<String>) -> Result<Self, MachineError> {
        let region = region.into();
        if !plain(&region) {
            return Err(MachineError::InvalidInput);
        }
        self.region = Some(region);
        Ok(self)
    }
    /// The shape for a request that names none: one shared processor, 1 GiB
    /// of memory and 8 GiB of disk if this is not called.
    ///
    /// # Errors
    /// [`MachineError::InvalidInput`] for a shape Fly does not sell.
    pub fn with_size(mut self, size: MachineSize) -> Result<Self, MachineError> {
        if !offers().iter().any(|offer| offer.covers(size)) {
            return Err(MachineError::InvalidInput);
        }
        self.size = size;
        Ok(self)
    }
}

/// A name Fly could have given an app, a region or a machine, safe in a path:
/// 1 to 63 lower case letters, digits and `-`.
pub(super) fn plain(name: &str) -> bool {
    (1..=63).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}
