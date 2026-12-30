;;! bulk_memory = true
;;! gc = true
;;! function_references = true
;;! reference_types = true
;;! reified_fibers = true

;; Stage 2: the fiber *type* layer. These tests declare fiber types, form
;; `fiberref`/`nofiber` values and exercise fiber subtyping, but never execute
;; a fiber instruction -- those are lowered in stage 3.

(module
  (type $sig (func (param i32) (result i32)))
  (type $F (fiber $sig))
  (type $G (fiber $sig))

  ;; A fiber type inside a recursion group.
  (rec
    (type $H (fiber $sig))
    (type $other (struct (field i32)))
  )

  ;; `nofiber` is a subtype of every fiber type, so it initializes any of them.
  (global (export "g-f") (ref null $F) (ref.null nofiber))
  (global (export "g-h") (ref null $H) (ref.null nofiber))
  (global (export "g-top") fiberref (ref.null nofiber))

  ;; A concrete fiber ref is a subtype of `fiber`.
  (global $src (ref null $F) (ref.null $F))
  (global (export "g-up") fiberref (global.get $src))

  (func (export "null-is-null") (result i32)
    (ref.is_null (ref.null $F))
  )

  (func (export "null-top-is-null") (result i32)
    (ref.is_null (ref.null fiber))
  )

  (func (export "null-bottom-is-null") (result i32)
    (ref.is_null (ref.null nofiber))
  )

  ;; Fiber refs flow through locals, params and results.
  (func $round (param $f (ref null $F)) (result (ref null $F))
    (local.get $f)
  )
  (func (export "round-trip") (result i32)
    (ref.is_null (call $round (ref.null $F)))
  )

  ;; ...and through `select` and block types.
  (func (export "select-null") (param $c i32) (result i32)
    (ref.is_null
      (select (result (ref null $F))
        (ref.null $F)
        (ref.null nofiber)
        (local.get $c)))
  )

  (func (export "block-null") (result i32)
    (block (result (ref null $F))
      (ref.null $F)
    )
    (ref.is_null)
  )
)

(assert_return (invoke "null-is-null") (i32.const 1))
(assert_return (invoke "null-top-is-null") (i32.const 1))
(assert_return (invoke "null-bottom-is-null") (i32.const 1))
(assert_return (invoke "round-trip") (i32.const 1))
(assert_return (invoke "select-null" (i32.const 0)) (i32.const 1))
(assert_return (invoke "select-null" (i32.const 1)) (i32.const 1))
(assert_return (invoke "block-null") (i32.const 1))

;; Distinct fiber types over the same signature are still distinct nominally,
;; but both are subtypes of `fiber`.
(assert_invalid
  (module
    (type $sig (func (param i32) (result i32)))
    (type $F (fiber $sig))
    (type $sig2 (func (param i64) (result i64)))
    (type $G (fiber $sig2))
    (func (param $f (ref $F)) (result (ref $G)) (local.get $f))
  )
  "type mismatch")

;; A fiber type must name a function type.
(assert_invalid
  (module
    (type $s (struct (field i32)))
    (type $F (fiber $s))
  )
  "fiber type must refer to a signature index")
