;; Same loop shape, but a direct call instead of a resume/suspend round trip,
;; to show how much of the 10.5ns is the stack switch itself.
(module
  (global $i (mut i32) (i32.const 0))
  (func $next (result i32)
    (global.set $i (i32.add (global.get $i) (i32.const 1)))
    (i32.sub (global.get $i) (i32.const 1)))
  (func (export "resume_loop") (param $n i32) (result i32)
    (local $acc i32)
    (loop $again
      (local.set $acc (i32.add (local.get $acc) (call $next)))
      (local.set $n (i32.sub (local.get $n) (i32.const 1)))
      (br_if $again (local.get $n)))
    (local.get $acc))
)
