//! Clouds that sell shapes by name.
use crate::domain::machines::{MachineError, MachineSize, SizeOffer};

/// One shape a cloud sells, and the cloud's own name for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NamedSize {
    /// The cloud's name for it, such as `small` or `t4g.medium`.
    pub name: String,
    /// What it is.
    pub offer: SizeOffer,
}
impl NamedSize {
    /// `name`, with this many thousandths of a core, MiB of memory, and GiB
    /// of disk from the first to the second.
    pub fn new(
        name: impl Into<String>,
        milli_cpus: u32,
        memory_mib: u32,
        disk_gib: (u32, u32),
    ) -> Self {
        Self {
            name: name.into(),
            offer: SizeOffer {
                milli_cpus,
                memory_mib,
                min_disk_gib: disk_gib.0,
                max_disk_gib: disk_gib.1,
            },
        }
    }
}

/// The name of the shape among `sizes` that covers `asked`.
///
/// # Errors
/// [`MachineError::InvalidInput`] when none does.
pub(super) fn name_of(sizes: &[NamedSize], asked: MachineSize) -> Result<&str, MachineError> {
    let found = sizes.iter().find(|size| size.offer.covers(asked));
    found
        .map(|size| size.name.as_str())
        .ok_or(MachineError::InvalidInput)
}
