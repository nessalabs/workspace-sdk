---- MODULE MachineWake ----
\* One call that makes a machine ready, on a cloud where a wake is only a
\* request: the machine starts later, may go away, and may be changed or
\* stopped by someone else at any moment.
EXTENDS Naturals
VARIABLES
  standing,   \* where the cloud has the machine
  runs,       \* what it runs: "Proven" or "Other"
  asked,      \* wakes the cloud has not acted on yet
  phase,      \* the call
  seen,       \* the last read: one answer that holds both facts, or None
  woke,       \* this call asked for a wake
  putBack,    \* this call asked for a stop
  wrong,      \* ghost: it answered ready without a read that allows it
  waited,     \* ghost: a wake was asked of a machine still stopping
  wakes       \* ghost: how many wakes this call asked for
vars == <<standing, runs, asked, phase, seen, woke, putBack, wrong, waited, wakes>>
None == [standing |-> "None", runs |-> "None"]
Init ==
  /\ standing \in {"Starting", "Running", "Stopping", "Stopped"}
  /\ runs \in {"Proven", "Other"}
  /\ asked = 0 /\ phase = "Looking" /\ seen = None
  /\ woke = FALSE /\ putBack = FALSE /\ wrong = FALSE /\ waited = FALSE
  /\ wakes = 0

\* The cloud, and everyone else.
Begin == /\ asked > 0 /\ standing = "Stopped" /\ asked' = asked - 1
         /\ standing' = "Starting"
         /\ UNCHANGED <<runs, phase, seen, woke, putBack, wrong, waited, wakes>>
Settle == /\ \/ standing = "Starting" /\ standing' \in {"Running", "Failed"}
             \/ standing = "Stopping" /\ standing' = "Stopped"
          /\ UNCHANGED <<runs, asked, phase, seen, woke, putBack, wrong, waited, wakes>>
Stop == /\ standing = "Running" /\ standing' = "Stopping"
        /\ UNCHANGED <<runs, asked, phase, seen, woke, putBack, wrong, waited, wakes>>
Delete == /\ standing' = "Gone" /\ standing # "Gone"
          /\ UNCHANGED <<runs, asked, phase, seen, woke, putBack, wrong, waited, wakes>>
Change == /\ runs = "Proven" /\ runs' = "Other"
          /\ UNCHANGED <<standing, asked, phase, seen, woke, putBack, wrong, waited, wakes>>
Cloud == Begin \/ Settle \/ Stop \/ Delete \/ Change

\* The call. Every decision is made on one read.
Look == /\ phase = "Looking"
        /\ seen' = [standing |-> standing, runs |-> runs] /\ phase' = "Judging"
        /\ UNCHANGED <<standing, runs, asked, woke, putBack, wrong, waited, wakes>>
Fits == seen.runs = "Proven" /\ seen.standing \notin {"Gone", "Failed"}
Ready == /\ phase = "Judging" /\ Fits /\ seen.standing = "Running"
         /\ phase' = "Ready"
         /\ wrong' = (wrong \/ seen.runs # "Proven" \/ seen.standing # "Running")
         /\ UNCHANGED <<standing, runs, asked, seen, woke, putBack, waited, wakes>>
Wake == /\ phase = "Judging" /\ Fits /\ seen.standing = "Stopped" /\ ~woke
        /\ phase' = "Looking" /\ woke' = TRUE /\ asked' \in {asked, asked + 1}
        /\ waited' = (waited \/ seen.standing # "Stopped")
        /\ wakes' = wakes + 1
        /\ UNCHANGED <<standing, runs, seen, putBack, wrong>>
Wait == /\ phase = "Judging" /\ Fits
        /\ \/ seen.standing \in {"Starting", "Stopping"}
           \/ seen.standing = "Stopped" /\ woke
        /\ phase' = "Looking"
        /\ UNCHANGED <<standing, runs, asked, seen, woke, putBack, wrong, waited, wakes>>
Refuse == /\ phase = "Judging" /\ ~Fits /\ phase' = "Failing"
          /\ UNCHANGED <<standing, runs, asked, seen, woke, putBack, wrong, waited, wakes>>
\* The time ran out, or a request had no answer.
GiveUp == /\ phase \in {"Looking", "Judging"} /\ phase' = "Failing"
          /\ UNCHANGED <<standing, runs, asked, seen, woke, putBack, wrong, waited, wakes>>
PutBack == /\ phase = "Failing" /\ woke /\ phase' = "Failed" /\ putBack' = TRUE
           /\ standing' = IF standing \in {"Starting", "Running"}
                          THEN "Stopping" ELSE standing
           /\ UNCHANGED <<runs, asked, seen, woke, wrong, waited, wakes>>
Leave == /\ phase = "Failing" /\ ~woke /\ phase' = "Failed"
         /\ UNCHANGED <<standing, runs, asked, seen, woke, putBack, wrong, waited, wakes>>

Next == Cloud \/ Look \/ Ready \/ Wake \/ Wait \/ Refuse \/ GiveUp \/ PutBack
  \/ Leave
Spec == Init /\ [][Next]_vars

ReadyWasRead == ~wrong
OnlyItsOwnWakeIsPutBack == putBack => woke
AFailedWakeIsPutBack == (phase = "Failed" /\ woke) => putBack
WakesOnlyTheStopped == ~waited
OneWake == wakes <= 1
====
