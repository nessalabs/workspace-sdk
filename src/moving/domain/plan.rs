//! What to change where two machines each had their own branches and settings.
use super::Refusal;
use std::collections::{BTreeMap, BTreeSet};

/// One value that goes from what the destination has to what the source has.
/// `None` is absent.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Change<T> {
    pub from: Option<T>,
    pub to: Option<T>,
}

/// The changes that bring `current` to what `incoming` made of `base`. What
/// `incoming` left as it was in `base` stays as it is in `current`: another
/// worktree of the same repository may have changed it meanwhile.
///
/// O(n log n) in the number of names.
///
/// # Errors
/// [`Refusal::ChangedOnBoth`] for a value that changed on both sides, each in
/// its own way.
pub(crate) fn plan<T: Clone + PartialEq>(
    base: &BTreeMap<String, T>,
    current: &BTreeMap<String, T>,
    incoming: &BTreeMap<String, T>,
) -> Result<BTreeMap<String, Change<T>>, Refusal> {
    let names: BTreeSet<&String> = base
        .keys()
        .chain(current.keys())
        .chain(incoming.keys())
        .collect();
    let mut changes = BTreeMap::new();
    for name in names {
        let (was, is, wanted) = (base.get(name), current.get(name), incoming.get(name));
        if wanted == is || wanted == was {
            continue;
        }
        if is != was {
            return Err(Refusal::ChangedOnBoth(name.clone()));
        }
        changes.insert(
            name.clone(),
            Change {
                from: is.cloned(),
                to: wanted.cloned(),
            },
        );
    }
    Ok(changes)
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Every way one name can stand on the three sides.
    #[test]
    fn a_value_is_changed_only_when_the_source_alone_changed_it() {
        let values = [None, Some(1), Some(2), Some(3)];
        let map = |value: Option<i32>| value.map(|v| ("x".to_owned(), v)).into_iter().collect();
        for base in values {
            for current in values {
                for incoming in values {
                    let answer = plan(&map(base), &map(current), &map(incoming));
                    let after = match &answer {
                        Ok(changes) => changes.get("x").map_or(current, |change| {
                            assert_eq!(change.from, current);
                            change.to
                        }),
                        Err(_) => {
                            assert!(base != current && base != incoming && current != incoming);
                            continue;
                        }
                    };
                    if incoming != base {
                        assert_eq!(after, incoming);
                    } else {
                        assert_eq!(after, current);
                    }
                }
            }
        }
    }
}
