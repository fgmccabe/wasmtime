;;! bulk_memory = true
;;! gc = true
;;! function_references = true
;;! reference_types = true
;;! exceptions = true
;;! reified_fibers = true

;; Stage 3: executing the four fiber instructions. `fiber-types.wast` covers
;; the type layer; everything here actually switches stacks.

(module
  (type $ft (func (param i32) (result i32)))
  (type $F (fiber $ft))
  (tag $t (param i32))

  ;; ---- one resume/suspend round trip -------------------------------------

  ;; `[(ref $F) t1*] -> [t2*]`, no prefix arguments. Suspends once carrying
  ;; x+1, then returns twice whatever the next resume sends.
  (func $once (param $f (ref $F)) (param $x i32) (result i32)
    (i32.add (local.get $x) (i32.const 1))
    (local.get $f)
    (fiber.suspend $F)
    (i32.mul (i32.const 2)))

  (func (export "round_trip") (param $x i32) (result i32)
    (local $f (ref null $F))
    (local $suspended i32)
    (local.set $f (fiber.new $F $once))
    (local.set $suspended
      (block $s (result i32)
        (local.get $f) (local.get $x)
        (fiber.resume $F $s)
        (unreachable)))
    (block $s2 (result i32)
      (local.get $f) (i32.const 100)
      (fiber.resume $F $s2)
      (return (i32.add (local.get $suspended))))
    (unreachable))

  ;; ---- prefix arguments captured by fiber.new ----------------------------

  ;; `tp* = [i64 i32]`: these are stored into the fiber's argument buffer at
  ;; `fiber.new` time, ahead of the resume arguments.
  (func $prefixed (param $f (ref $F)) (param $pa i64) (param $pb i32)
                  (param $x i32) (result i32)
    (i32.add (i32.wrap_i64 (local.get $pa)) (local.get $pb))
    (local.get $f)
    (fiber.suspend $F)
    (i32.add (local.get $x)))

  (func (export "prefix_args") (result i32)
    (local $f (ref null $F))
    (local $seen i32)
    (i64.const 1000)
    (i32.const 20)
    (local.set $f (fiber.new $F $prefixed))
    (local.set $seen
      (block $s (result i32)
        (local.get $f) (i32.const 7)
        (fiber.resume $F $s)
        (unreachable)))
    (block $s2 (result i32)
      (local.get $f) (i32.const 300)
      (fiber.resume $F $s2)
      (return (i32.add (local.get $seen))))
    (unreachable))

  ;; ---- the benchmark's shape: suspend forever, resumed N times -----------

  (func $forever (param $f (ref $F)) (param $x i32) (result i32)
    (local $acc i32)
    (loop $l
      (local.set $acc (i32.add (local.get $acc) (local.get $x)))
      (local.set $x
        (block $s (result i32)
          (local.get $acc)
          (local.get $f)
          (fiber.suspend $F)))
      (br $l))
    (unreachable))

  (func (export "resume_loop") (param $n i32) (result i32)
    (local $f (ref null $F))
    (local $i i32)
    (local $last i32)
    (local.set $f (fiber.new $F $forever))
    (loop $l
      (local.set $last
        (block $s (result i32)
          (local.get $f) (i32.const 1)
          (fiber.resume $F $s)
          (unreachable)))
      (local.set $i (i32.add (local.get $i) (i32.const 1)))
      (br_if $l (i32.lt_s (local.get $i) (local.get $n))))
    (local.get $last))

  ;; ---- suspending an ancestor, not just oneself -------------------------

  ;; `$deep` receives the outer fiber as a prefix argument and suspends *it*,
  ;; which suspends both and hands control to the outer fiber's resumer. The
  ;; explainer's "yield directly to a distant ancestor".
  (func $deep (param $f (ref $F)) (param $outer (ref null $F)) (param $x i32)
              (result i32)
    (i32.add (local.get $x) (i32.const 1))
    (local.get $outer)
    (fiber.suspend $F)
    (i32.add (i32.const 100)))

  (func $middle (param $f (ref $F)) (param $x i32) (result i32)
    (local $g (ref null $F))
    (local.get $f)
    (local.set $g (fiber.new $F $deep))
    (block $s (result i32)
      (local.get $g) (local.get $x)
      (fiber.resume $F $s)
      (return (i32.add (i32.const 1000))))
    (unreachable))

  (func (export "suspend_ancestor") (result i32)
    (local $o (ref null $F))
    (local $seen i32)
    (local.set $o (fiber.new $F $middle))
    (local.set $seen
      (block $s (result i32)
        (local.get $o) (i32.const 5)
        (fiber.resume $F $s)
        (unreachable)))
    (block $s2 (result i32)
      (local.get $o) (i32.const 30)
      (fiber.resume $F $s2)
      (return (i32.add (local.get $seen))))
    (unreachable))

  ;; ---- fiber.resume_throw -----------------------------------------------

  ;; Raises the tag at the fiber's own suspension point, where it catches it.
  (func $catcher (param $f (ref $F)) (param $x i32) (result i32)
    (block $caught (result i32)
      (try_table (result i32) (catch $t $caught)
        (local.get $x)
        (local.get $f)
        (fiber.suspend $F))
      (return))
    (i32.add (i32.const 1000)))

  (func (export "throw_into_suspended") (result i32)
    (local $f (ref null $F))
    (local.set $f (fiber.new $F $catcher))
    (drop (block $s (result i32)
      (local.get $f) (i32.const 5)
      (fiber.resume $F $s)
      (unreachable)))
    (block $s2 (result i32)
      (local.get $f) (i32.const 42)
      (fiber.resume_throw $F $t $s2)
      (return))
    (unreachable))

  ;; A fresh fiber has no suspension point, so the exception surfaces in the
  ;; resumer instead of inside the fiber.
  (func (export "throw_into_fresh") (result i32)
    (local $f (ref null $F))
    (local.set $f (fiber.new $F $catcher))
    (block $s (result i32)
      (local.get $f) (i32.const 42)
      (fiber.resume_throw $F $t $s)
      (return))
    (unreachable))

  ;; ---- traps --------------------------------------------------------------

  (func (export "resume_null") (result i32)
    (block $s (result i32)
      (ref.null $F) (i32.const 1)
      (fiber.resume $F $s)
      (return))
    (unreachable))

  (func (export "suspend_null") (param $x i32) (result i32)
    (local $f (ref null $F))
    (local.set $f (fiber.new $F $suspends_null))
    (block $s (result i32)
      (local.get $f) (local.get $x)
      (fiber.resume $F $s)
      (return))
    (unreachable))
  (func $suspends_null (param $f (ref $F)) (param $x i32) (result i32)
    (local.get $x)
    (ref.null $F)
    (fiber.suspend $F))

  (func $returns_now (param $f (ref $F)) (param $x i32) (result i32)
    (local.get $x))

  (func (export "resume_returned") (result i32)
    (local $f (ref null $F))
    (local.set $f (fiber.new $F $returns_now))
    (drop (block $s (result i32)
      (local.get $f) (i32.const 1)
      (fiber.resume $F $s)))
    (block $s2 (result i32)
      (local.get $f) (i32.const 2)
      (fiber.resume $F $s2)
      (return))
    (unreachable))

  ;; Resuming the fiber that is currently running, from inside itself.
  (func $self_resume (param $f (ref $F)) (param $x i32) (result i32)
    (block $s (result i32)
      (local.get $f) (i32.const 1)
      (fiber.resume $F $s)
      (return))
    (unreachable))
  (func (export "resume_running") (result i32)
    (local $f (ref null $F))
    (local.set $f (fiber.new $F $self_resume))
    (block $s (result i32)
      (local.get $f) (i32.const 1)
      (fiber.resume $F $s)
      (return))
    (unreachable))

  ;; Suspending a fiber that is not in the chain of active fibers at all.
  (func $suspends_stranger (param $f (ref $F)) (param $x i32) (result i32)
    (local.get $x)
    (fiber.new $F $returns_now)
    (fiber.suspend $F))
  (func (export "suspend_stranger") (result i32)
    (local $f (ref null $F))
    (local.set $f (fiber.new $F $suspends_stranger))
    (block $s (result i32)
      (local.get $f) (i32.const 1)
      (fiber.resume $F $s)
      (return))
    (unreachable))

  ;; Regression: resuming the *head* of a chain suspended by an ancestor.
  ;;
  ;; `fiber.suspend` marks both ends of the chain `Suspended`, so the state
  ;; alone does not say which one is the resumable handle. Resuming the head
  ;; overwrote its still-intact parent link and segfaulted; it must trap.
  (global $head (mut (ref null $F)) (ref.null $F))
  (func $stashes (param $f (ref $F)) (param $outer (ref null $F)) (param $x i32)
                 (result i32)
    (global.set $head (local.get $f))
    (i32.add (local.get $x) (i32.const 1))
    (local.get $outer)
    (fiber.suspend $F)
    (i32.add (i32.const 100)))
  (func $stash_middle (param $f (ref $F)) (param $x i32) (result i32)
    (local $g (ref null $F))
    (local.get $f)
    (local.set $g (fiber.new $F $stashes))
    (block $s (result i32)
      (local.get $g) (local.get $x)
      (fiber.resume $F $s)
      (return (i32.add (i32.const 1000))))
    (unreachable))
  (func (export "resume_chain_head") (result i32)
    (local $o (ref null $F))
    (local.set $o (fiber.new $F $stash_middle))
    (drop (block $s (result i32)
      (local.get $o) (i32.const 5)
      (fiber.resume $F $s)
      (unreachable)))
    (block $s2 (result i32)
      (global.get $head) (i32.const 30)
      (fiber.resume $F $s2)
      (return))
    (unreachable))

  ;; A trap inside a fiber is not catchable by its resumer; it propagates out.
  (func $traps (param $f (ref $F)) (param $x i32) (result i32)
    (unreachable))
  (func (export "inner_trap") (result i32)
    (local $f (ref null $F))
    (local.set $f (fiber.new $F $traps))
    (block $s (result i32)
      (local.get $f) (i32.const 1)
      (fiber.resume $F $s)
      (return))
    (unreachable))
)

;; resume(7) suspends with 8; resume(100) returns 200; 200 + 8.
(assert_return (invoke "round_trip" (i32.const 7)) (i32.const 208))
(assert_return (invoke "round_trip" (i32.const 0)) (i32.const 201))

;; prefix 1000 + 20 seen on suspend; 300 + 7 returned.
(assert_return (invoke "prefix_args") (i32.const 1327))

(assert_return (invoke "resume_loop" (i32.const 1)) (i32.const 1))
(assert_return (invoke "resume_loop" (i32.const 10)) (i32.const 10))
(assert_return (invoke "resume_loop" (i32.const 1000)) (i32.const 1000))

;; inner suspends the outer fiber with 5+1; resuming it restores the whole
;; chain, inner returns 30+100, outer adds 1000; 1130 + 6.
(assert_return (invoke "suspend_ancestor") (i32.const 1136))

(assert_return (invoke "throw_into_suspended") (i32.const 1042))
(assert_exception (invoke "throw_into_fresh"))

(assert_trap (invoke "resume_null") "null reference")
(assert_trap (invoke "suspend_null" (i32.const 1)) "null reference")
(assert_trap (invoke "resume_returned") "fiber is not resumable")
(assert_trap (invoke "resume_running") "fiber is not resumable")
(assert_trap (invoke "suspend_stranger") "fiber is not an ancestor of the current fiber")
(assert_trap (invoke "inner_trap") "unreachable")
(assert_trap (invoke "resume_chain_head") "fiber is not resumable")

;; ---- a chain whose fibers have different types ---------------------------

;; The shape of the explainer's "Heterogeneous Stacked Suspension" example: a
;; generator inside a task inside the embedder, where the generator can yield
;; locally or suspend the whole chain past the task. Here the two fiber types
;; are given *different* resume signatures, which pins down that a suspension's
;; result type comes from the target's fiber type rather than the suspending
;; fiber's, and that resuming the target re-enters at the chain head.
(module
  (type $tt (func (param i64) (result i32)))
  (type $Ft (fiber $tt))          ;; task: resumed with i64, yields i32
  (type $gt (func (param i32) (result i32)))
  (type $Fg (fiber $gt))          ;; generator: resumed with i32, yields i32

  (func $gen (param $gen_self (ref $Fg)) (param $task_self (ref $Ft))
             (param $cmd i32) (result i32)
    (local $deep i64)
    ;; Past the task, to the task's resumer. Typed by $Ft, so it hands back an
    ;; i64 even though the fiber running it is a $Fg.
    (i32.const 100)
    (local.get $task_self)
    (local.set $deep (fiber.suspend $Ft))
    ;; To our own resumer, typed by $Fg.
    (i32.add (i32.wrap_i64 (local.get $deep)) (local.get $cmd))
    (local.get $gen_self)
    (fiber.suspend $Fg)
    (unreachable))

  (func $task (param $self (ref $Ft)) (param $first i64) (result i32)
    (local $g (ref null $Fg))
    (local.get $self)
    (local.set $g (fiber.new $Fg $gen))
    (block $y (result i32)
      (local.get $g) (i32.const 5)
      (fiber.resume $Fg $y)
      (unreachable))
    (i32.add (i32.wrap_i64 (local.get $first))))

  (func (export "heterogeneous_chain") (result i32)
    (local $t (ref null $Ft))
    (local $deep i32)
    (local.set $t (fiber.new $Ft $task))
    (local.set $deep
      (block $s (result i32)
        (local.get $t) (i64.const 7)
        (fiber.resume $Ft $s)
        (unreachable)))
    ;; Resuming the task re-enters inside $gen, which is the chain head, and
    ;; delivers the i64 there rather than to the task.
    (block $s2 (result i32)
      (local.get $t) (i64.const 42)
      (fiber.resume $Ft $s2)
      ;; 42 wrapped + cmd 5 = 47, yielded to the task, + first 7 = 54 returned.
      (return (i32.add (local.get $deep))))
    (unreachable))
)

(assert_return (invoke "heterogeneous_chain") (i32.const 154))
