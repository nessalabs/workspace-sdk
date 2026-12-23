//! What a folder remembers about moves, and the only ways it changes. The
//! folder saves it before it acts on it.
use super::MoveError;
use crate::domain::machines::MoveKey;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Which folder goes on with the work. Saved once for each move.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    /// The destination.
    Moved,
    /// The source, because the move was given up.
    Returned,
}

/// Which end of a move a folder is. A folder is one end of one move, and the
/// same key never stands for the way back.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum End {
    /// The work comes from here.
    Source,
    /// The work goes here.
    Destination,
}

/// Where a folder stands.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Standing {
    /// Programs may work in it.
    Free,
    /// The work has moved away. Only a move opens it again.
    Away,
    /// It is held as the source of this move.
    Leaving(MoveKey),
    /// It is held as the destination of this move.
    Arriving(MoveKey),
}

/// The steps that put a checkpoint in place. Each is saved before it starts,
/// can be repeated, and has a step that undoes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Phase {
    /// Branches of repositories that are there already.
    Refs,
    /// What was there goes out of the way.
    Clearing,
    /// What arrived takes its place.
    Filling,
    /// What never travels goes back to where it was.
    Locals,
    /// What is checked out, staged and under way.
    Git,
}
impl Phase {
    pub const ALL: [Self; 5] = [
        Self::Refs,
        Self::Clearing,
        Self::Filling,
        Self::Locals,
        Self::Git,
    ];
}

/// How far an arrival is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Stage {
    /// Held. What was in the folder is not known yet.
    Held,
    /// What was in the folder is written down and may be replaced.
    Checked,
    /// This phase has started.
    Placing(Phase),
    /// Everything is in place and was compared with the checkpoint.
    Arrived,
    /// Being put back. This phase is undone next.
    Undoing(Phase),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum State {
    Free,
    Away,
    Leaving {
        moving: MoveKey,
    },
    Arriving {
        moving: MoveKey,
        checkpoint: String,
        was_away: bool,
        stage: Stage,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Ledger {
    version: u32,
    state: State,
    /// The moves that are over here, and which end this was. One small entry
    /// for each move.
    ended: BTreeMap<MoveKey, End>,
}
impl Default for Ledger {
    fn default() -> Self {
        Self {
            version: 1,
            state: State::Free,
            ended: BTreeMap::new(),
        }
    }
}
impl Ledger {
    pub fn standing(&self) -> Standing {
        match &self.state {
            State::Free => Standing::Free,
            State::Away => Standing::Away,
            State::Leaving { moving } => Standing::Leaving(moving.clone()),
            State::Arriving { moving, .. } => Standing::Arriving(moving.clone()),
        }
    }
    pub fn known_version(&self) -> bool {
        self.version == 1
    }
    pub fn has_ended(&self, moving: &MoveKey) -> bool {
        self.ended.contains_key(moving)
    }
    pub fn may_work(&self) -> Result<(), MoveError> {
        match self.state {
            State::Free => Ok(()),
            State::Away => Err(MoveError::Away),
            _ => Err(MoveError::Held),
        }
    }
    /// Hold the folder as the source. Repeating it changes nothing.
    pub fn leave(&mut self, asked: &MoveKey) -> Result<(), MoveError> {
        self.not_ended(asked, End::Source)?;
        match &self.state {
            State::Free => {
                self.state = State::Leaving {
                    moving: asked.clone(),
                };
                Ok(())
            }
            State::Leaving { moving } if moving == asked => Ok(()),
            State::Away => Err(MoveError::Away),
            _ => Err(MoveError::Held),
        }
    }
    /// Hold the folder as the destination for `named`, a checkpoint's digest.
    pub fn arrive(&mut self, asked: &MoveKey, named: &str) -> Result<Stage, MoveError> {
        self.not_ended(asked, End::Destination)?;
        match &self.state {
            State::Free | State::Away => {
                self.state = State::Arriving {
                    moving: asked.clone(),
                    checkpoint: named.to_owned(),
                    was_away: self.state == State::Away,
                    stage: Stage::Held,
                };
                Ok(Stage::Held)
            }
            State::Arriving {
                moving,
                checkpoint,
                stage,
                ..
            } if moving == asked => {
                if checkpoint != named {
                    return Err(MoveError::InvalidInput(
                        "another checkpoint of the same move".into(),
                    ));
                }
                Ok(*stage)
            }
            _ => Err(MoveError::Held),
        }
    }
    /// How far the arrival of `asked` is.
    pub fn stage(&self, asked: &MoveKey) -> Result<Stage, MoveError> {
        self.not_ended(asked, End::Destination)?;
        match &self.state {
            State::Arriving { moving, stage, .. } if moving == asked => Ok(*stage),
            State::Arriving { .. } | State::Leaving { .. } => Err(MoveError::Held),
            _ => Err(MoveError::InvalidInput("nothing arrives here".into())),
        }
    }
    /// Whether the work of the folder in which something arrives had left it.
    pub fn was_away(&self) -> bool {
        matches!(&self.state, State::Arriving { was_away, .. } if *was_away)
    }
    /// Whether the folder is held as the source of `asked`.
    pub fn leaving(&self, asked: &MoveKey) -> Result<(), MoveError> {
        self.not_ended(asked, End::Source)?;
        match &self.state {
            State::Leaving { moving } if moving == asked => Ok(()),
            State::Arriving { .. } | State::Leaving { .. } => Err(MoveError::Held),
            _ => Err(MoveError::InvalidInput("nothing leaves here".into())),
        }
    }
    pub fn advance(&mut self, to: Stage) {
        if let State::Arriving { stage, .. } = &mut self.state {
            *stage = to;
        }
    }
    /// End `asked` here and let programs work: as its source because it was
    /// given up, or as its destination because everything arrived.
    pub fn release(&mut self, asked: &MoveKey, end: End) -> Result<(), MoveError> {
        if self.is_over(asked, end)? {
            return Ok(());
        }
        match (&self.state, end) {
            (State::Leaving { moving }, End::Source) if moving == asked => {}
            (State::Arriving { moving, stage, .. }, End::Destination) if moving == asked => {
                if *stage != Stage::Arrived {
                    return Err(wrong("not everything has arrived"));
                }
            }
            // A move that is given up may never have reached its source, but
            // one that was decided has arrived.
            (State::Free | State::Away, End::Source) => {
                self.ended.insert(asked.clone(), end);
                return Ok(());
            }
            (State::Free | State::Away, End::Destination) => {
                return Err(wrong("nothing arrived here"))
            }
            _ => return Err(self.held_otherwise(asked)),
        }
        self.state = State::Free;
        self.ended.insert(asked.clone(), end);
        Ok(())
    }
    /// End `asked` here and leave the work to the other folder. A source is
    /// shut; a destination stands as it did, once what it had was put back.
    pub fn vacate(&mut self, asked: &MoveKey, end: End) -> Result<(), MoveError> {
        if self.is_over(asked, end)? {
            return Ok(());
        }
        let after = match (&self.state, end) {
            (State::Leaving { moving }, End::Source) if moving == asked => State::Away,
            (
                State::Arriving {
                    moving,
                    was_away,
                    stage,
                    ..
                },
                End::Destination,
            ) if moving == asked => {
                if !matches!(stage, Stage::Held | Stage::Checked) {
                    return Err(wrong("not put back yet"));
                }
                if *was_away {
                    State::Away
                } else {
                    State::Free
                }
            }
            (state @ (State::Free | State::Away), End::Destination) => state.clone(),
            (State::Free | State::Away, End::Source) => {
                return Err(wrong("nothing left this folder"))
            }
            _ => return Err(self.held_otherwise(asked)),
        };
        self.state = after;
        self.ended.insert(asked.clone(), end);
        Ok(())
    }
    fn held_otherwise(&self, asked: &MoveKey) -> MoveError {
        match &self.state {
            State::Leaving { moving } | State::Arriving { moving, .. } if moving == asked => {
                wrong(OTHER_END)
            }
            _ => MoveError::Held,
        }
    }
    fn is_over(&self, asked: &MoveKey, end: End) -> Result<bool, MoveError> {
        match self.ended.get(asked) {
            None => Ok(false),
            Some(was) if *was == end => Ok(true),
            Some(_) => Err(wrong(OTHER_END)),
        }
    }
    fn not_ended(&self, asked: &MoveKey, end: End) -> Result<(), MoveError> {
        if self.is_over(asked, end)? {
            Err(MoveError::MoveEnded)
        } else {
            Ok(())
        }
    }
}
const OTHER_END: &str = "this folder is the other end of that move: a key is never used again";
fn wrong(what: &str) -> MoveError {
    MoveError::InvalidInput(what.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    #[derive(Clone, Copy, Debug)]
    enum Ask {
        Leave,
        Arrive,
        Advance(Stage),
        Release(End),
        Vacate(End),
    }
    /// Every state two moves can bring a folder to, whatever order the
    /// requests come in.
    #[test]
    fn every_reachable_ledger_keeps_the_rules() {
        let moves = [
            MoveKey::new("move-one").unwrap(),
            MoveKey::new("move-two").unwrap(),
        ];
        let asks = [
            Ask::Leave,
            Ask::Arrive,
            Ask::Advance(Stage::Checked),
            Ask::Advance(Stage::Placing(Phase::Refs)),
            Ask::Advance(Stage::Arrived),
            Ask::Release(End::Source),
            Ask::Release(End::Destination),
            Ask::Vacate(End::Source),
            Ask::Vacate(End::Destination),
        ];
        let mut seen = vec![Ledger::default()];
        let mut waiting = VecDeque::from([Ledger::default()]);
        while let Some(ledger) = waiting.pop_front() {
            for moving in &moves {
                for ask in asks {
                    let mut next = ledger.clone();
                    let answer = match ask {
                        Ask::Leave => next.leave(moving),
                        Ask::Arrive => next.arrive(moving, "digest").map(drop),
                        Ask::Advance(stage) => next.stage(moving).map(|_| next.advance(stage)),
                        Ask::Release(end) => next.release(moving, end),
                        Ask::Vacate(end) => next.vacate(moving, end),
                    };
                    if answer.is_err() {
                        assert_eq!(next, ledger, "a refusal changed something: {ask:?}");
                    }
                    assert!(
                        ledger
                            .ended
                            .iter()
                            .all(|(key, end)| next.ended.get(key) == Some(end)),
                        "an ended move came back"
                    );
                    if ledger.has_ended(moving) {
                        assert_eq!(next, ledger, "an ended move changed something: {ask:?}");
                        let late = matches!(ask, Ask::Leave | Ask::Arrive);
                        assert!(!late || answer.is_err());
                        let end = ledger.ended[moving];
                        let own = match ask {
                            Ask::Leave => end == End::Source,
                            Ask::Arrive => end == End::Destination,
                            _ => false,
                        };
                        assert!(!own || answer == Err(MoveError::MoveEnded));
                    }
                    if let Standing::Leaving(held) | Standing::Arriving(held) = next.standing() {
                        assert!(!next.has_ended(&held), "held for a move that is over");
                    }
                    let opened = next.may_work().is_ok() && ledger.may_work().is_err();
                    assert!(
                        !opened || matches!(ask, Ask::Release(_) | Ask::Vacate(End::Destination))
                    );
                    if ledger.standing() == Standing::Away && next.may_work().is_ok() {
                        panic!("a folder whose work left was opened without a move");
                    }
                    if let State::Arriving { stage, .. } = ledger.state {
                        let done = matches!(ask, Ask::Release(_)) && opened;
                        assert!(!done || stage == Stage::Arrived);
                        let left = matches!(ask, Ask::Vacate(_)) && next != ledger;
                        assert!(!left || matches!(stage, Stage::Held | Stage::Checked));
                    }
                    if !seen.contains(&next) {
                        seen.push(next.clone());
                        waiting.push_back(next);
                    }
                }
            }
        }
        assert!(seen.len() > 30, "{}", seen.len());
    }
}
