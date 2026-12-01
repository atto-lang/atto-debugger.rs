-------------------------- MODULE SchedulerDrain --------------------------
EXTENDS Naturals, FiniteSets

Domains == {0, 1}
Workers == {"w0", "w1"}
Owners == Workers \cup {"queued", "suspended", "done"}
Modes == {"parallel", "draining", "single"}
VARIABLES mode, owner, cleanup
vars == <<mode, owner, cleanup>>

Init ==
  /\ mode = "parallel"
  /\ owner = [d \in Domains |-> "queued"]
  /\ cleanup = [d \in Domains |-> 0]

RequestDrain ==
  /\ mode = "parallel"
  /\ mode' = "draining"
  /\ UNCHANGED <<owner, cleanup>>

CommitSingle ==
  /\ mode = "draining"
  /\ \A d \in Domains : owner[d] \notin Workers
  /\ mode' = "single"
  /\ UNCHANGED <<owner, cleanup>>

Dispatch(d, w) ==
  /\ owner[d] = "queued"
  /\ mode # "draining"
  /\ (mode = "single" => w = "w0")
  /\ \A e \in Domains : owner[e] # w
  /\ owner' = [owner EXCEPT ![d] = w]
  /\ UNCHANGED <<mode, cleanup>>

Suspend(d) ==
  /\ owner[d] \in Workers
  /\ owner' = [owner EXCEPT ![d] = "suspended"]
  /\ UNCHANGED <<mode, cleanup>>

Wake(d) ==
  /\ owner[d] = "suspended"
  /\ owner' = [owner EXCEPT ![d] = "queued"]
  /\ UNCHANGED <<mode, cleanup>>

Retire(d) ==
  /\ owner[d] # "done"
  /\ owner' = [owner EXCEPT ![d] = "done"]
  /\ cleanup' = [cleanup EXCEPT ![d] = @ + 1]
  /\ UNCHANGED mode

Next ==
  \/ RequestDrain
  \/ CommitSingle
  \/ \E d \in Domains, w \in Workers : Dispatch(d, w)
  \/ \E d \in Domains : Suspend(d) \/ Wake(d) \/ Retire(d)

Spec == Init /\ [][Next]_vars

TypeOK ==
  /\ mode \in Modes
  /\ owner \in [Domains -> Owners]
  /\ cleanup \in [Domains -> {0, 1}]

Exclusive ==
  \A w \in Workers : Cardinality({d \in Domains : owner[d] = w}) <= 1

SingleWorker ==
  mode = "single" => \A d \in Domains : owner[d] # "w1"

Cleanup ==
  \A d \in Domains : cleanup[d] = (IF owner[d] = "done" THEN 1 ELSE 0)

=============================================================================
