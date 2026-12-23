//! How long a machine may run when nothing stops it.
use std::time::Duration;

/// How a machine's cloud stops it if its caller never does: the backstop
/// against one left running and billing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lifetime {
    /// No limit the caller asks for. Every cloud takes it. One whose backstop is idle sleep
    /// still sleeps it after its longest idle time; it keeps its disk, and
    /// [`crate::ports::IMachines::ready`] wakes it.
    Unlimited,
    /// After it has run this long, whatever moves through it.
    Hard(Duration),
    /// After this long with nothing moving through it. An open connection's
    /// keepalives count as movement.
    Idle(Duration),
}
impl Lifetime {
    /// The duration it names, if any.
    pub fn duration(self) -> Option<Duration> {
        match self {
            Self::Unlimited => None,
            Self::Hard(duration) | Self::Idle(duration) => Some(duration),
        }
    }
}

/// Which [`Lifetime`]s other than [`Lifetime::Unlimited`] a cloud enforces
/// itself. An application decides
/// which it requires before choosing a cloud.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backstop {
    /// None: a machine nobody stops runs and bills for good. The application
    /// alone sees to it.
    None,
    /// A hard lifetime, which the cloud reports back and is checked.
    HardLifetime,
    /// Idle sleep, within these bounds; never a hard lifetime.
    IdleSleep {
        /// The shortest idle time it takes.
        shortest: Duration,
        /// The longest.
        longest: Duration,
    },
}
impl Backstop {
    /// Whether a machine of `lifetime` can be made on this cloud.
    /// [`Lifetime::Unlimited`] always can.
    pub fn enforces(self, lifetime: Lifetime) -> bool {
        match (self, lifetime) {
            (_, Lifetime::Unlimited) | (Self::HardLifetime, Lifetime::Hard(_)) => true,
            (Self::IdleSleep { shortest, longest }, Lifetime::Idle(idle)) => {
                (shortest..=longest).contains(&idle)
            }
            _ => false,
        }
    }
}
