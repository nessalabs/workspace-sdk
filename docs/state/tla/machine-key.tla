---- MODULE MachineKey ----
\* One key and every machine a cloud makes under it. The caller serializes its
\* own attempts; answers can be lost and requests can land late, even after
\* the key was retired. Machine 9 is someone else's.
EXTENDS Naturals, FiniteSets
VARIABLES
  retired,      \* the caller's durable record says the key is given up
  sent,         \* creation requests the cloud has not acted on yet
  live,         \* machines the cloud runs and bills
  labelled,     \* machines that carry the key where the cloud lists it
  made,         \* machines ever made under the key, so ids are never reused
  phase,        \* the caller's one attempt
  using,        \* the machine the last attempt handed out, 0 for none
  blind,        \* ghost: a search called the key free though it had a machine
  guessed,      \* ghost: a machine was handed out while two carried the key
  late,         \* ghost: a machine was handed out after its key was retired
  removed       \* ghost: a deletion was asked under the key
vars == <<retired, sent, live, labelled, made, phase, using, blind, guessed, late, removed>>
Foreign == 9
Keyed == live \cap labelled
Init ==
  /\ retired = FALSE /\ sent = 0 /\ live = {Foreign} /\ labelled = {} /\ made = 0
  /\ phase = "Idle" /\ using = 0
  /\ blind = FALSE /\ guessed = FALSE /\ late = FALSE /\ removed = FALSE

Begin ==
  /\ phase = "Idle" /\ ~retired
  /\ phase' = "Finding"
  /\ UNCHANGED <<retired, sent, live, labelled, made, using, blind, guessed, late, removed>>
FindOne ==
  /\ phase = "Finding" /\ Cardinality(Keyed) = 1
  /\ using' \in Keyed /\ phase' = "Named"
  /\ guessed' = (guessed \/ Cardinality(Keyed) > 1)
  /\ UNCHANGED <<retired, sent, live, labelled, made, blind, late, removed>>
FindSeveral ==
  /\ phase = "Finding" /\ Cardinality(Keyed) > 1
  /\ phase' = "Idle"
  /\ UNCHANGED <<retired, sent, live, labelled, made, using, blind, guessed, late, removed>>
FindNone ==
  /\ phase = "Finding" /\ Keyed = {}
  /\ phase' = "Sending" /\ blind' = (blind \/ live # {Foreign})
  /\ UNCHANGED <<retired, sent, live, labelled, made, using, guessed, late, removed>>
Send ==
  /\ phase = "Sending" /\ made + sent < 2
  /\ sent' = sent + 1 /\ phase' = "Waiting"
  /\ UNCHANGED <<retired, live, labelled, made, using, blind, guessed, late, removed>>
Land ==
  /\ sent > 0 /\ sent' = sent - 1 /\ made' = made + 1
  /\ live' = live \cup {made + 1}
  /\ labelled' = labelled \cup {made + 1}
  /\ UNCHANGED <<retired, phase, using, blind, guessed, late, removed>>
Answer ==
  /\ phase = "Waiting" /\ sent = 0 /\ made > 0
  /\ using' = made /\ phase' = "Named"
  /\ UNCHANGED <<retired, sent, live, labelled, made, blind, guessed, late, removed>>
\* The answer, or the caller itself, is lost: the next attempt starts again.
Lose ==
  /\ phase \in {"Finding", "Sending", "Waiting", "Named"}
  /\ phase' = "Idle" /\ using' = 0
  /\ UNCHANGED <<retired, sent, live, labelled, made, blind, guessed, late, removed>>
\* The record is read again after the machine is named and before it is used.
HandOut ==
  /\ phase = "Named" /\ ~retired /\ using \in live
  /\ phase' = "Using" /\ late' = (late \/ retired \/ removed)
  /\ UNCHANGED <<retired, sent, live, labelled, made, using, blind, guessed, removed>>
Refuse ==
  /\ phase = "Named" /\ (retired \/ using \notin live)
  /\ phase' = "Idle" /\ using' = 0
  /\ UNCHANGED <<retired, sent, live, labelled, made, blind, guessed, late, removed>>
Again ==
  /\ phase = "Using" /\ phase' = "Idle" /\ using' = 0
  /\ UNCHANGED <<retired, sent, live, labelled, made, blind, guessed, late, removed>>

Retire ==
  /\ ~retired /\ retired' = TRUE
  /\ UNCHANGED <<sent, live, labelled, made, phase, using, blind, guessed, late, removed>>
\* Asked as often as it takes, and by whoever finds a retired key listed.
Delete ==
  /\ retired /\ Keyed # {}
  /\ live' = live \ Keyed /\ removed' = TRUE
  /\ UNCHANGED <<retired, sent, labelled, made, phase, using, blind, guessed, late>>

Next == Begin \/ FindOne \/ FindSeveral \/ FindNone \/ Send \/ Land \/ Answer
  \/ Lose \/ HandOut \/ Refuse \/ Again \/ Retire \/ Delete
Spec == Init /\ [][Next]_vars

AlwaysFindable == (live \ {Foreign}) \subseteq labelled
NoSecondOverAKnownOne == ~blind
NeverChosen == ~guessed
RemovedStaysRemoved == ~late
OthersUntouched == Foreign \in live
\* Whatever a retired key still bills, including what lands late, can be swept.
RetiredIsSwept == (retired /\ live # {Foreign}) => ENABLED Delete
====
