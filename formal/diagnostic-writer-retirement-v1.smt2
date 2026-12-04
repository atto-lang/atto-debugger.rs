; Abstract serialized admission/retirement protocol. Not a memory-order proof.
; State: phase 0 dormant, 1 active, 2 retiring; generation and writer credits.
(set-logic QF_LIA)
(declare-const p Int)
(declare-const g Int)
(declare-const w Int)
(declare-const cap Int)
(declare-const sampled Int)
(define-fun valid ((phase Int) (gen Int) (writers Int)) Bool
 (and (<= 0 phase 2) (>= gen 0) (>= cap 0) (<= 0 writers cap)
      (=> (= phase 0) (= writers 0))))
(define-fun may-admit () Bool
 (and (= p 1) (= sampled g) (< w cap)))
(define-fun may-retire () Bool (and (= p 2) (= w 0)))
(assert (valid p g w))
; Admission preserves bounded writer credits.
(push) (assert may-admit) (assert (not (valid p g (+ w 1)))) (check-sat) (pop)
; Closing admission does not erase outstanding credits.
(push) (assert (= p 1)) (assert (not (valid 2 g w))) (check-sat) (pop)
; Completion preserves credits even during retirement.
(push) (assert (> w 0)) (assert (not (valid p g (- w 1)))) (check-sat) (pop)
; Retirement cannot reclaim with an outstanding credit.
(push) (assert may-retire) (assert (or (> w 0) (not (valid 0 g w)))) (check-sat) (pop)
; A restart from dormant changes generation, with no old writers.
(push) (assert (= p 0)) (assert (or (= g (+ g 1)) (not (valid 1 (+ g 1) w)))) (check-sat) (pop)
; An old-generation advisory sample cannot grant a credit.
(push) (assert (< sampled g)) (assert may-admit) (check-sat) (pop)
; A completion reduces the retirement rank, under a completion-progress assumption.
(push) (assert (and (= p 2) (> w 0))) (assert (or (< (- w 1) 0) (>= (- w 1) w))) (check-sat) (pop)
; Fault witnesses: omitted zero-writer guard, generation guard, active-phase guard.
(push) (assert (and (= p 2) (> w 0))) (assert (not (valid 0 g w))) (check-sat) (pop)
(push) (assert (and (= p 1) (< sampled g) (< w cap))) (assert (not may-admit)) (check-sat) (pop)
(push) (assert (and (= p 2) (= sampled g) (< w cap))) (assert (not may-admit)) (check-sat) (pop)
