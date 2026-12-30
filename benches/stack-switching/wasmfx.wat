;; Port of V8's test/mjsunit/wasm/wasmfx-benchmark.js to wasmtime's
;; typed-continuations implementation. One iteration of the loop is one
;; resume + suspend round trip, which is what the benchmark measures.
(module
  (type $ft (func))
  (type $ct (cont $ft))
  (tag $yield (param i32))

  (func $generate_ints
    (local $i i32)
    (local.set $i (i32.const 0))
    (loop $l
      (suspend $yield (local.get $i))
      (local.set $i (i32.add (local.get $i) (i32.const 1)))
      (br $l)))
  (elem declare func $generate_ints)

  (func (export "resume_loop") (param $n i32) (result i32)
    (local $k (ref null $ct))
    (local $acc i32)
    (local.set $k (cont.new $ct (ref.func $generate_ints)))
    (loop $again
      (block $on_yield (result i32 (ref $ct))
        (resume $ct (on $yield $on_yield) (local.get $k))
        (unreachable))
      ;; stack here: [i32 yielded, (ref $ct)]
      (local.set $k)
      (local.set $acc (i32.add (local.get $acc)))
      (local.set $n (i32.sub (local.get $n) (i32.const 1)))
      (br_if $again (local.get $n)))
    (local.get $acc))

  ;; Creation only, to compare against `fibers.wat`'s `create_loop`.
  (func (export "create_loop") (param $n i32) (result i32)
    (local $acc i32)
    (loop $again
      ;; `ref.is_null` keeps the new reference live, so nothing here rests on
      ;; the allocation being unelidable.
      (local.set $acc
        (i32.add (local.get $acc) (ref.is_null (cont.new $ct (ref.func $generate_ints)))))
      (local.set $n (i32.sub (local.get $n) (i32.const 1)))
      (br_if $again (local.get $n)))
    (local.get $acc))
)
