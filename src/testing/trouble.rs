//! The ways a cloud goes wrong.
use std::time::Duration;

/// One kind of request to a cloud.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Step {
    /// Ask for a machine.
    Create,
    /// Read one machine.
    Read,
    /// Read many machines, all of them or those carrying a key.
    List,
    /// Wake a machine.
    Start,
    /// Stop a machine.
    Stop,
    /// Delete a machine.
    Delete,
    /// Take a snapshot.
    TakeSnapshot,
    /// Delete a snapshot.
    DeleteSnapshot,
    /// Read the snapshots.
    ListSnapshots,
    /// Hold a machine and save its files for a move.
    Leave,
    /// Put saved files on a machine for a move.
    Arrive,
    /// End a machine's hold.
    Release,
}

/// What goes wrong with one request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trouble {
    /// It takes effect and is answered, this much later.
    Slow(Duration),
    /// It never reaches the cloud, and there is no answer.
    Offline,
    /// The cloud refuses the caller's credential, and does nothing.
    Refuse,
    /// The cloud calls the request malformed, and does nothing.
    Reject,
    /// It takes effect, and the answer makes no sense.
    AnswerBadly,
    /// It takes effect, and there is no answer.
    LoseAnswer,
    /// There is no answer, and it takes effect only when the test says so:
    /// a request still on its way.
    Late,
    /// Nothing goes wrong. It lets one request of its kind pass, so that a
    /// later one can be given trouble.
    Nothing,
}
impl Trouble {
    /// Every trouble after which the caller only has to ask again.
    pub const PASSING: [Self; 6] = [
        Self::Slow(Duration::from_millis(20)),
        Self::Offline,
        Self::Refuse,
        Self::Reject,
        Self::AnswerBadly,
        Self::LoseAnswer,
    ];
}
