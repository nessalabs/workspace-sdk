---- MODULE MachineMove ----
\* One move of one chat from a source machine to a destination. Each step's
\* answer can be lost, so a step is asked again; readiness may be asked of
\* either machine at any time.
EXTENDS Naturals
VARIABLES
  source,       \* "Running", "Stopped" or "Removed"
  held,         \* the source is held for the move
  captured,     \* the checkpoint exists
  current,      \* ghost: the checkpoint holds everything the source did
  destination,  \* "Stopped", "Running" or "Removed"
  arrived,      \* the checkpoint is on the destination
  settled       \* "Open", "Moved" or "Returned"
vars == <<source, held, captured, current, destination, arrived, settled>>
Init ==
  /\ source = "Running" /\ held = FALSE /\ captured = FALSE /\ current = FALSE
  /\ destination = "Stopped" /\ arrived = FALSE /\ settled = "Open"

\* Work goes on wherever the chat's machine runs.
Work ==
  /\ source = "Running" /\ current' = FALSE
  /\ UNCHANGED <<source, held, captured, destination, arrived, settled>>
Hold ==
  /\ settled = "Open" /\ source \in {"Running", "Stopped"} /\ held' = TRUE
  /\ source' = "Stopped"
  /\ UNCHANGED <<captured, current, destination, arrived, settled>>
Capture ==
  /\ held /\ source = "Stopped" /\ settled = "Open"
  /\ captured' = TRUE /\ current' = TRUE
  /\ UNCHANGED <<source, held, destination, arrived, settled>>
Arrive ==
  /\ captured /\ settled = "Open" /\ destination = "Stopped"
  /\ arrived' = TRUE
  /\ UNCHANGED <<source, held, captured, current, destination, settled>>
ReadySource ==
  /\ source = "Stopped" /\ ~held
  /\ source' = "Running"
  /\ UNCHANGED <<held, captured, current, destination, arrived, settled>>
\* The destination is held for the move too, until the move is settled.
ReadyDestination ==
  /\ destination = "Stopped" /\ settled = "Moved"
  /\ destination' = "Running"
  /\ UNCHANGED <<source, held, captured, current, arrived, settled>>
RemoveDestination ==
  /\ settled = "Open" /\ destination' = "Removed" /\ arrived' = FALSE
  /\ UNCHANGED <<source, held, captured, current, settled>>
SettleMoved ==
  /\ settled = "Open" /\ arrived
  /\ settled' = "Moved"
  /\ UNCHANGED <<source, held, captured, current, destination, arrived>>
SettleReturned ==
  /\ settled = "Open" /\ held
  /\ settled' = "Returned" /\ held' = FALSE
  /\ UNCHANGED <<source, captured, current, destination, arrived>>
\* A source that was moved away from may be removed, never woken.
RemoveSource ==
  /\ settled = "Moved" /\ source' = "Removed"
  /\ UNCHANGED <<held, captured, current, destination, arrived, settled>>

Next == Work \/ Hold \/ Capture \/ Arrive \/ ReadySource \/ ReadyDestination
  \/ RemoveDestination \/ SettleMoved \/ SettleReturned \/ RemoveSource
Spec == Init /\ [][Next]_vars

NeverBoth == ~(source = "Running" /\ destination = "Running")
NothingLeftBehind == destination = "Running" => current
SomewhereToGo == source = "Removed" => (arrived /\ settled = "Moved")
====
