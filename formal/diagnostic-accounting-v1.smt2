; Host-local abstract recorder accounting. No runtime refinement claim.
; Counts are mathematical integers; real finite counters require saturation handling.
(set-logic QF_LIA)
(declare-const cap Int)
(declare-const kept Int)
(declare-const drained Int)
(declare-const dropped Int)
(declare-const admitted Int)
(define-fun inv ((k Int) (r Int) (d Int) (a Int)) Bool
  (and (>= cap 0) (<= 0 k cap) (>= r 0) (>= d 0) (= a (+ k r d))))
(assert (inv kept drained dropped admitted))
; 1: storing an event into a non-full recorder preserves the invariant.
(push) (assert (< kept cap))
(assert (not (inv (+ kept 1) drained dropped (+ admitted 1))))
(check-sat) (pop)
; 2: drop-newest at capacity, including zero capacity.
(push) (assert (= kept cap))
(assert (not (inv kept drained (+ dropped 1) (+ admitted 1))))
(check-sat) (pop)
; 3: draining one retained event preserves conservation.
(push) (assert (> kept 0))
(assert (not (inv (- kept 1) (+ drained 1) dropped admitted)))
(check-sat) (pop)
; 4: reset of the next epoch has a valid empty inventory.
(push) (assert (not (inv 0 0 0 0))) (check-sat) (pop)
; 5: every exact admitted event has one of three dispositions.
(push) (assert (> kept admitted)) (check-sat) (pop)
; Fault controls: intentionally broken transitions must have a witness.
(push) (assert (= kept cap))
(assert (not (inv kept drained dropped (+ admitted 1))))
(check-sat) (pop)
(push) (assert (= kept cap))
(assert (not (inv (+ kept 1) drained dropped (+ admitted 1))))
(check-sat) (pop)
(push) (assert (> kept 0))
(assert (not (inv (- kept 1) drained dropped admitted)))
(check-sat) (pop)
; Saturating observed values: exact evidence must not be inferred from clamping.
(declare-const limit Int)
(declare-const total Int)
(declare-const total2 Int)
(define-fun clamp ((x Int)) Int (ite (> x limit) limit x))
(push) (assert (and (> limit 0) (<= 0 total limit)))
(assert (not (= (clamp total) total))) (check-sat) (pop)
(push) (assert (and (> limit 0) (> total limit) (> total2 limit) (distinct total total2)))
(assert (= (clamp total) (clamp total2))) (check-sat) (pop)
