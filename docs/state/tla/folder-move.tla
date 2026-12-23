---- MODULE FolderMove ----
\* The work of one folder goes from folder A to folder B, and once more after
\* that: back, or away again when the first move was given up. Every request
\* can be lost, repeated, or take effect at any later moment.
EXTENDS Integers
CONSTANTS
  MaxVersion, \* how often the work changes, at most
  Moves       \* {1}, or {1, 2} for a second move, which can start while the
              \* first is not over everywhere
VARIABLES
  now,      \* the move that is under way
  from,     \* the folder each move starts from
  decision, \* each move's saved decision: "Open", "Moved" or "Returned"
  standing, \* each folder: "Free", "Leaving", "Arriving" or "Away"
  moving,   \* the move a folder is held for, 0 when none
  was,      \* how an arriving folder stood before
  ended,    \* the moves that are over, kept in each folder
  works,    \* whether a program holds a permit to work in the folder
  tree,     \* the version of the work in the folder, 0 when empty, Half in between
  own,      \* the folder holds changes that no checkpoint has
  before,   \* what an arriving folder held, None until it was checked
  seen,     \* whether it held changes of its own when it was checked
  captured, \* the version each move's checkpoint holds, None until taken
  arrived,  \* the moves whose checkpoint is in place and checked
  latest,   \* ghost: the newest version of the work
  replaced, \* ghost: a checkpoint replaced changes nobody else had
  left      \* ghost: a move was decided without the source's last changes
vars == <<now, from, decision, standing, moving, was, ended, works, tree, own, before,
          seen, captured, arrived, latest, replaced, left>>
Folders == {"A", "B"}
Half == -1
None == -2
Other(f) == IF f = "A" THEN "B" ELSE "A"
To(m) == Other(from[m])
Init ==
  /\ now = 1 /\ from = [m \in Moves |-> "A"] /\ decision = [m \in Moves |-> "Open"]
  /\ standing = [f \in Folders |-> "Free"] /\ moving = [f \in Folders |-> 0]
  /\ was = [f \in Folders |-> "Free"] /\ ended = [f \in Folders |-> {}]
  /\ works = [f \in Folders |-> FALSE] /\ tree = [f \in Folders |-> IF f = "A" THEN 1 ELSE 0]
  /\ own = [f \in Folders |-> f = "A"] /\ before = [f \in Folders |-> None]
  /\ seen = [f \in Folders |-> FALSE]
  /\ captured = [m \in Moves |-> None] /\ arrived = {}
  /\ latest = 1 /\ replaced = FALSE /\ left = FALSE

\* A program asks the folder itself and nobody else. An empty folder has none of
\* this work, so nobody opens it for it.
Begin(f) ==
  /\ standing[f] = "Free" /\ tree[f] # 0
  /\ ~works[f] /\ works' = [works EXCEPT ![f] = TRUE]
  /\ UNCHANGED <<now, from, decision, standing, moving, was, ended, tree, own, before, seen, captured, arrived, latest, replaced, left>>
Work(f) ==
  /\ works[f] /\ latest < MaxVersion
  /\ latest' = latest + 1 /\ tree' = [tree EXCEPT ![f] = latest'] /\ own' = [own EXCEPT ![f] = TRUE]
  /\ UNCHANGED <<now, from, decision, standing, moving, was, ended, works, before, seen, captured, arrived, replaced, left>>
\* It finished, or its process died.
End(f) ==
  /\ works[f] /\ works' = [works EXCEPT ![f] = FALSE]
  /\ UNCHANGED <<now, from, decision, standing, moving, was, ended, tree, own, before, seen, captured, arrived, latest, replaced, left>>
\* Someone's editor, which asks nobody, saves a file. While the files are being
\* put in place a change is set aside, which the tests check and not this model.
Stray(f) ==
  /\ ~own[f] /\ tree[f] # Half
  /\ own' = [own EXCEPT ![f] = TRUE]
  /\ UNCHANGED <<now, from, decision, standing, moving, was, ended, works, tree, before, seen, captured, arrived, latest, replaced, left>>

\* A request can be repeated and can take effect at any later moment, so once it
\* could have been sent it stays possible for ever, also after the decision.
\* The hold and the list of ended moves are read by the step that acts.
Hold(m) ==
  /\ m <= now
  /\ LET f == from[m] IN
     /\ standing[f] = "Free" /\ m \notin ended[f]
     /\ standing' = [standing EXCEPT ![f] = "Leaving"] /\ moving' = [moving EXCEPT ![f] = m]
  /\ UNCHANGED <<now, from, decision, was, ended, works, tree, own, before, seen, captured, arrived, latest, replaced, left>>
Capture(m) ==
  LET f == from[m] IN
  /\ standing[f] = "Leaving" /\ moving[f] = m /\ captured[m] = None
  /\ ~works[f]
  /\ captured' = [captured EXCEPT ![m] = tree[f]] /\ own' = [own EXCEPT ![f] = FALSE]
  /\ UNCHANGED <<now, from, decision, standing, moving, was, ended, works, tree, before, seen, arrived, latest, replaced, left>>
HoldArriving(m) ==
  /\ captured[m] # None
  /\ LET f == To(m) IN
     /\ standing[f] \in {"Free", "Away"} /\ m \notin ended[f]
     /\ was' = [was EXCEPT ![f] = standing[f]] /\ before' = [before EXCEPT ![f] = None]
     /\ standing' = [standing EXCEPT ![f] = "Arriving"] /\ moving' = [moving EXCEPT ![f] = m]
  /\ UNCHANGED <<now, from, decision, ended, works, tree, own, seen, captured, arrived, latest, replaced, left>>
\* The folder is empty, or exactly what it was when its work last left it.
Check(m) ==
  LET f == To(m) IN
  /\ standing[f] = "Arriving" /\ moving[f] = m /\ before[f] = None /\ ~works[f]
  /\ ~own[f]
  /\ before' = [before EXCEPT ![f] = tree[f]] /\ seen' = [seen EXCEPT ![f] = own[f]]
  /\ UNCHANGED <<now, from, decision, standing, moving, was, ended, works, tree, own, captured, arrived, latest, replaced, left>>
\* Everything was received, which took a while, so the folder is looked at again.
StartPlacing(m) ==
  LET f == To(m) IN
  /\ standing[f] = "Arriving" /\ moving[f] = m /\ before[f] # None /\ m \notin arrived
  /\ own[f] => seen[f]
  /\ tree' = [tree EXCEPT ![f] = Half] /\ replaced' = (replaced \/ own[f])
  /\ UNCHANGED <<now, from, decision, standing, moving, was, ended, works, own, before, seen, captured, arrived, latest, left>>
FinishPlacing(m) ==
  LET f == To(m) IN
  /\ standing[f] = "Arriving" /\ moving[f] = m /\ tree[f] = Half
  /\ tree' = [tree EXCEPT ![f] = captured[m]] /\ arrived' = arrived \cup {m}
  /\ UNCHANGED <<now, from, decision, standing, moving, was, ended, works, own, before, seen, captured, latest, replaced, left>>

\* The mover saves one decision. It looks at the source once more first.
DecideMoved ==
  /\ decision[now] = "Open" /\ now \in arrived
  /\ ~own[from[now]]
  /\ decision' = [decision EXCEPT ![now] = "Moved"] /\ left' = (left \/ own[from[now]])
  /\ UNCHANGED <<now, from, standing, moving, was, ended, works, tree, own, before, seen, captured, arrived, latest, replaced>>
DecideReturned ==
  /\ decision[now] = "Open"
  /\ decision' = [decision EXCEPT ![now] = "Returned"]
  /\ UNCHANGED <<now, from, standing, moving, was, ended, works, tree, own, before, seen, captured, arrived, latest, replaced, left>>
\* The folder that goes on working. It ends the move there for good.
Release(m) ==
  LET f == IF decision[m] = "Moved" THEN To(m) ELSE from[m] IN
  /\ decision[m] # "Open" /\ m \notin ended[f]
  /\ ended' = [ended EXCEPT ![f] = @ \cup {m}]
  /\ IF moving[f] = m
     THEN standing' = [standing EXCEPT ![f] = "Free"] /\ moving' = [moving EXCEPT ![f] = 0]
     ELSE UNCHANGED <<standing, moving>>
  /\ UNCHANGED <<now, from, decision, was, works, tree, own, before, seen, captured, arrived, latest, replaced, left>>
\* The other folder. A source stays shut; a destination gets back what it had.
Vacate(m) ==
  LET f == IF decision[m] = "Moved" THEN from[m] ELSE To(m) IN
  /\ decision[m] # "Open" /\ m \notin ended[f]
  /\ ended' = [ended EXCEPT ![f] = @ \cup {m}]
  /\ IF moving[f] = m
     THEN /\ standing' = [standing EXCEPT ![f] = IF f = from[m] THEN "Away" ELSE was[f]]
          /\ moving' = [moving EXCEPT ![f] = 0]
          /\ tree' = [tree EXCEPT ![f] = IF f # from[m] /\ before[f] # None THEN before[f] ELSE @]
          \* What someone changed in the files that go away again is kept beside them.
          /\ own' = [own EXCEPT ![f] = @ /\ (f = from[m] \/ (m \notin arrived /\ tree[f] # Half))]
     ELSE UNCHANGED <<standing, moving, tree, own>>
  /\ UNCHANGED <<now, from, decision, was, works, before, seen, captured, arrived, latest, replaced, left>>
NextMove ==
  /\ now = 1 /\ 2 \in Moves /\ decision[1] # "Open" /\ now' = 2
  /\ from' = [from EXCEPT ![2] = IF decision[1] = "Moved" THEN To(1) ELSE from[1]]
  /\ UNCHANGED <<decision, standing, moving, was, ended, works, tree, own, before, seen, captured, arrived, latest, replaced, left>>

Next ==
  \/ \E f \in Folders : Begin(f) \/ Work(f) \/ End(f) \/ Stray(f)
  \/ \E m \in Moves : Hold(m) \/ Capture(m) \/ HoldArriving(m) \/ Check(m)
       \/ StartPlacing(m) \/ FinishPlacing(m) \/ Release(m) \/ Vacate(m)
  \/ DecideMoved \/ DecideReturned \/ NextMove
Spec == Init /\ [][Next]_vars

OnlyOneWorks == ~(works["A"] /\ works["B"])
WorksOnTheLatest == \A f \in Folders : works[f] => tree[f] = latest
NothingReplaced == ~replaced
NothingLeftBehind == ~left
NeverStuck == \A f \in Folders : moving[f] \notin ended[f]
SomewhereToWork == ~(standing["A"] = "Away" /\ standing["B"] = "Away")
PutBackWhole == \A f \in Folders : standing[f] \in {"Free", "Away"} => tree[f] # Half
====
