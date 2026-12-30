;; Port of V8's test/mjsunit/wasm/reified-fibers-benchmark.js. The same
;; measurement as `wasmfx.wat`, but through the reified-fibers instructions:
;; one iteration of the loop is one fiber.resume + fiber.suspend round trip.
;;
;; The fiber type's result list is both the suspend payload and the return
;; type, so `t1* = []` (resumption delivers nothing) and `t2* = [i32]` (each
;; suspension carries the next integer) exactly matches wasmfx.wat's generator.
(module
  (type $ft (func (result i32)))
  (type $F (fiber $ft))

  ;; Entry signature is `[(ref $F) tp* t1*] -> [t2*]`; no prefix arguments and
  ;; no resume arguments, so just the self-reference.
  (func $generate_ints (param $self (ref $F)) (result i32)
    (local $i i32)
    (loop $l
      (local.get $i)
      (local.get $self)
      (fiber.suspend $F)
      (local.set $i (i32.add (local.get $i) (i32.const 1)))
      (br $l))
    (unreachable))

  (func (export "resume_loop") (param $n i32) (result i32)
    (local $f (ref null $F))
    (local $acc i32)
    (local.set $f (fiber.new $F $generate_ints))
    (loop $again
      (local.set $acc
        (i32.add (local.get $acc)
          (block $s (result i32)
            (local.get $f)
            (fiber.resume $F $s))))
      (local.set $n (i32.sub (local.get $n) (i32.const 1)))
      (br_if $again (local.get $n)))
    (local.get $acc))

  ;; Creation only, no switching: `n` fresh fibers, each of which allocates a
  ;; stack. Continuation stacks are owned by the store and never freed before
  ;; it is dropped, so this is the cost that decides whether a fiber-per-task
  ;; program is viable, and it is not what V8's benchmark measures.
  (func (export "create_loop") (param $n i32) (result i32)
    (local $acc i32)
    (loop $again
      ;; `ref.is_null` keeps the new reference live, so nothing here rests on
      ;; the allocation being unelidable.
      (local.set $acc
        (i32.add (local.get $acc) (ref.is_null (fiber.new $F $generate_ints))))
      (local.set $n (i32.sub (local.get $n) (i32.const 1)))
      (br_if $again (local.get $n)))
    (local.get $acc))
)
