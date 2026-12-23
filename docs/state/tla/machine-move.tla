---- MODULE MachineMove ----
\* One move of one chat from a source machine to a destination. Every request
\* to the cloud can be lost, asked again, or take effect much later, also
\* after the move was settled.
EXTENDS Naturals
VARIABLES
  source,       \* "Running", "Stopped" or "Removed"
  held,         \* the source is held for the move
  captured,     \* the checkpoint exists
  current,      \* ghost: the checkpoint holds everything the source did
  destination,  \* "Stopped", "Running" or "Removed"
  kept,         \* the destination is held for the move
  arrived,      \* the checkpoint is on the destination
  settled,      \* "Open", "Moved" or "Returned": the application's saved decision
  ended,        \* the machines whose release took effect, each on its own cloud
  sent,         \* requests that have not taken effect yet
  worked,       \* ghost: the destination did work of its own
  overwritten   \* ghost: a checkpoint replaced that work
vars == <<source, held, captured, current, destination, kept, arrived, settled,
          ended, sent, worked, overwritten>>
Requests == {"WakeSource", "WakeDestination", "Leave", "Arrive"}
Init ==
  /\ source = "Running" /\ held = FALSE /\ captured = FALSE /\ current = FALSE
  /\ destination = "Stopped" /\ kept = FALSE /\ arrived = FALSE
  /\ settled = "Open" /\ ended = {} /\ sent = {}
  /\ worked = FALSE /\ overwritten = FALSE

\* Work goes on wherever the chat's machine runs.
WorkAtSource ==
  /\ source = "Running" /\ current' = FALSE
  /\ UNCHANGED <<source, held, captured, destination, kept, arrived, settled, ended, sent, worked, overwritten>>
WorkAtDestination ==
  /\ destination = "Running" /\ worked' = TRUE
  /\ UNCHANGED <<source, held, captured, current, destination, kept, arrived, settled, ended, sent, overwritten>>

\* The caller asks for a wake at any time, and for the other two while the move
\* is open. A destination is first made ready once the move was decided for it.
Send(request) ==
  /\ request \in {"Leave", "Arrive"} => settled = "Open"
  /\ request = "Arrive" => captured
  /\ request = "WakeDestination" => settled = "Moved"
  /\ sent' = sent \cup {request}
  /\ UNCHANGED <<source, held, captured, current, destination, kept, arrived, settled, ended, worked, overwritten>>

\* Each cloud judges a request when it takes effect, not when it was sent.
WakeSource ==
  /\ "WakeSource" \in sent /\ sent' = sent \ {"WakeSource"}
  /\ source' = IF source = "Stopped" /\ ~held THEN "Running" ELSE source
  /\ UNCHANGED <<held, captured, current, destination, kept, arrived, settled, ended, worked, overwritten>>
WakeDestination ==
  /\ "WakeDestination" \in sent /\ sent' = sent \ {"WakeDestination"}
  /\ destination' = IF destination = "Stopped" /\ ~kept THEN "Running" ELSE destination
  /\ UNCHANGED <<source, held, captured, current, kept, arrived, settled, ended, worked, overwritten>>
Leave ==
  /\ "Leave" \in sent /\ sent' = sent \ {"Leave"}
  /\ IF source # "Removed" /\ "Source" \notin ended
     THEN /\ source' = "Stopped" /\ held' = TRUE
          /\ captured' = TRUE /\ current' = (current \/ ~captured)
     ELSE UNCHANGED <<source, held, captured, current>>
  /\ UNCHANGED <<destination, kept, arrived, settled, ended, worked, overwritten>>
Arrive ==
  /\ "Arrive" \in sent /\ sent' = sent \ {"Arrive"}
  /\ IF destination # "Removed" /\ "Destination" \notin ended
     THEN /\ destination' = "Stopped" /\ kept' = TRUE /\ arrived' = TRUE
          /\ overwritten' = (overwritten \/ worked)
     ELSE UNCHANGED <<destination, kept, arrived, overwritten>>
  /\ UNCHANGED <<source, held, captured, current, settled, ended, worked>>

SettleMoved ==
  /\ settled = "Open" /\ arrived /\ settled' = "Moved"
  /\ UNCHANGED <<source, held, captured, current, destination, kept, arrived, ended, sent, worked, overwritten>>
SettleReturned ==
  /\ settled = "Open" /\ settled' = "Returned"
  /\ UNCHANGED <<source, held, captured, current, destination, kept, arrived, ended, sent, worked, overwritten>>
\* A release ends the move on its machine for good, held or not.
ReleaseSource ==
  /\ settled = "Returned" /\ held' = FALSE /\ ended' = ended \cup {"Source"}
  /\ UNCHANGED <<source, captured, current, destination, kept, arrived, settled, sent, worked, overwritten>>
ReleaseDestination ==
  /\ settled = "Moved" /\ kept' = FALSE /\ ended' = ended \cup {"Destination"}
  /\ UNCHANGED <<source, held, captured, current, destination, arrived, settled, sent, worked, overwritten>>
\* A source that was moved away from may be removed, never woken.
RemoveSource ==
  /\ settled = "Moved" /\ source' = "Removed"
  /\ UNCHANGED <<held, captured, current, destination, kept, arrived, settled, ended, sent, worked, overwritten>>
RemoveDestination ==
  /\ settled = "Returned" /\ destination' = "Removed"
  /\ UNCHANGED <<source, held, captured, current, kept, arrived, settled, ended, sent, worked, overwritten>>

Next == WorkAtSource \/ WorkAtDestination \/ (\E request \in Requests : Send(request))
  \/ WakeSource \/ WakeDestination \/ Leave \/ Arrive
  \/ SettleMoved \/ SettleReturned \/ ReleaseSource \/ ReleaseDestination
  \/ RemoveSource \/ RemoveDestination
Spec == Init /\ [][Next]_vars

NeverBoth == ~(source = "Running" /\ destination = "Running")
NothingLeftBehind == destination = "Running" => current
\* The work is never on two removed machines, nor on none that has it.
SomewhereToGo == source = "Removed" => (arrived /\ settled = "Moved" /\ destination # "Removed")
NewWorkIsKept == ~overwritten
\* A source whose move was given up and released can work again.
NeverStuck == "Source" \in ended => ~held
====
