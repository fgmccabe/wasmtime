//! Stage 2 tests: the fiber *type* layer as the embedder sees it.
//!
//! These check the paths a host can reach without any fiber instruction being
//! lowered, in particular that none of the "not supported yet" sites can be
//! reached as a panic from safe public API.

use wasmtime::*;

fn engine() -> Engine {
    let mut config = Config::default();
    config.wasm_function_references(true);
    config.wasm_exceptions(true);
    config.wasm_stack_switching(true);
    config.wasm_reified_fibers(true);
    // Fiber types live in the type section, so recursive types are needed.
    config.wasm_gc(true);
    Engine::new(&config).unwrap()
}

/// A `fiberref` table must be refused, not panic.
#[test]
fn host_table_of_fiberref_is_refused() {
    let engine = engine();
    let mut store = Store::new(&engine, ());
    let ty = TableType::new(RefType::FIBERREF, 0, Some(0)).unwrap();
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        Table::new(&mut store, ty, Ref::Func(None))
    }));
    match res {
        Ok(Ok(_)) => panic!("a table of fiber references should not be creatable"),
        Ok(Err(e)) => {
            let msg = format!("{e:?}");
            assert!(
                msg.contains("type mismatch") || msg.contains("fiber"),
                "unexpected error: {msg}"
            );
        }
        Err(_) => panic!("Table::new panicked instead of returning an error"),
    }
}

/// A module-declared `fiberref` table must be refused, not panic.
#[test]
fn module_table_of_fiberref_is_refused() {
    let engine = engine();
    let err = Module::new(
        &engine,
        r#"(module
             (type $sig (func (param i32) (result i32)))
             (type $F (fiber $sig))
             (table 1 (ref null $F)))"#,
    )
    .unwrap_err();
    assert!(
        format!("{err:?}").contains("tables of fiber references"),
        "unexpected error: {err:?}"
    );
}

/// A fiber type whose signature lives in the *same* recursion group.
#[test]
fn fiber_signature_inside_same_rec_group() {
    let engine = engine();
    Module::new(
        &engine,
        r#"(module
             (rec
               (type $sig (func (param i32) (result i32)))
               (type $F (fiber $sig)))
             (func (export "f") (result i32)
               (ref.is_null (ref.null $F))))"#,
    )
    .expect("a fiber type may name a signature in its own rec group");
}

/// A fiber type declared as a subtype of another fiber type.
#[test]
fn declared_fiber_subtyping() {
    let engine = engine();
    let module = Module::new(
        &engine,
        r#"(module
             (rec
               (type $sig (sub (func (param i32) (result i32))))
               (type $F1 (sub (fiber $sig)))
               (type $F2 (sub $F1 (fiber $sig))))
             (func (export "up") (param $f (ref null $F2)) (result (ref null $F1))
               (local.get $f)))"#,
    );
    let module = match module {
        Ok(m) => m,
        Err(e) => panic!("declared fiber subtyping rejected: {e:?}"),
    };

    // The wasm type system accepted `(ref null $F2) -> (ref null $F1)` above,
    // so $F2 <: $F1. Check what the *public API* says about the same pair.
    let mut store = Store::new(&engine, ());
    let instance = Instance::new(&mut store, &module, &[]).unwrap();
    let f = instance.get_func(&mut store, "up").unwrap();
    let ty = f.ty(&store);
    let f2 = ty
        .params()
        .next()
        .unwrap()
        .unwrap_ref()
        .heap_type()
        .unwrap_concrete_fiber()
        .clone();
    let f1 = ty
        .results()
        .next()
        .unwrap()
        .unwrap_ref()
        .heap_type()
        .unwrap_concrete_fiber()
        .clone();
    // `Display` for a concrete fiber carries the registered type index.
    assert_ne!(
        format!("{}", HeapType::from(f1.clone())),
        format!("{}", HeapType::from(f2.clone())),
        "the two fiber types should be distinct"
    );

    // KNOWN GAP, mirroring `ContType::matches`: `FiberType::matches` is
    // identity on the registered type index, so it reports `false` for a pair
    // the wasm type system (and import matching) accepts as a subtype. If this
    // assertion ever starts failing, real fiber subtyping has been
    // implemented and the doc comment on `FiberType::matches` should go.
    assert!(
        !f2.matches(&f1),
        "fiber subtyping is implemented now -- update FiberType::matches docs"
    );
}

/// Inspecting the type of an export that mentions `fiberref` must not panic.
#[test]
fn host_can_read_fiber_types_of_exports() {
    let engine = engine();
    let mut store = Store::new(&engine, ());
    let module = Module::new(
        &engine,
        r#"(module
             (type $sig (func (param i32) (result i32)))
             (type $F (fiber $sig))
             (func (export "take") (param (ref null $F)) (result i32) (i32.const 0))
             (func (export "make") (result (ref null $F)) (ref.null $F))
             (global (export "g") (ref null $F) (ref.null nofiber)))"#,
    )
    .unwrap();

    // Via the module's own type information.
    for exp in module.exports() {
        let s = format!("{:?}", exp.ty());
        assert!(!s.is_empty());
    }

    // ...and via an instance, which goes through the engine type registry.
    let instance = Instance::new(&mut store, &module, &[]).unwrap();

    let take = instance.get_func(&mut store, "take").unwrap();
    let ty = take.ty(&store);
    let param = ty.params().next().unwrap();
    let hty = param.unwrap_ref().heap_type().clone();
    assert!(
        hty.is_concrete_fiber(),
        "expected a concrete fiber, got {hty}"
    );
    assert_eq!(hty.top(), HeapTopType::Fiber);
    assert_eq!(hty.bottom(), HeapBottomType::NoFiber);
    assert!(!hty.is_top());
    assert!(!hty.is_bottom());

    let make = instance.get_func(&mut store, "make").unwrap();
    assert!(
        make.ty(&store)
            .results()
            .next()
            .unwrap()
            .unwrap_ref()
            .heap_type()
            .is_concrete_fiber()
    );

    let g = instance.get_global(&mut store, "g").unwrap();
    let gty = g.ty(&store);
    assert!(gty.content().unwrap_ref().heap_type().is_concrete_fiber());

    // `fiber` and `nofiber` round-trip through the public lattice.
    assert!(HeapType::Fiber.is_top());
    assert!(HeapType::NoFiber.is_bottom());
    assert!(HeapType::NoFiber.matches(&HeapType::Fiber));
    assert!(HeapType::NoFiber.matches(&hty));
    assert!(hty.matches(&HeapType::Fiber));
    assert!(!HeapType::Fiber.matches(&hty));
    assert!(!HeapType::Fiber.matches(&HeapType::Cont));
    assert!(!HeapType::NoFiber.matches(&HeapType::NoCont));
}

/// The feature must be gated, and must require stack switching.
#[test]
fn feature_gating() {
    let mut config = Config::default();
    config.wasm_function_references(true);
    config.wasm_exceptions(true);
    config.wasm_gc(true);
    config.wasm_reified_fibers(true);
    let err = Engine::new(&config).unwrap_err();
    assert!(
        format!("{err:?}").contains("requires the stack switching feature"),
        "unexpected error: {err:?}"
    );

    // With the feature off, a fiber type is a validation error.
    let mut config = Config::default();
    config.wasm_function_references(true);
    config.wasm_gc(true);
    let engine = Engine::new(&config).unwrap();
    let err = Module::new(
        &engine,
        r#"(module
             (type $sig (func (param i32) (result i32)))
             (type $F (fiber $sig)))"#,
    )
    .unwrap_err();
    assert!(
        format!("{err:?}").contains("reified fibers is disabled"),
        "unexpected error: {err:?}"
    );
}

/// A fiber reference inside a GC-managed object is refused at *declaration*,
/// not at first access: `gc::byte_size_and_alignment` would size the field as
/// a 4-byte `VMGcRef` while a fiber reference is a pointer.
#[test]
fn fiber_refs_in_gc_objects_are_refused_at_declaration() {
    let engine = engine();

    let cases = [
        (
            "struct field",
            r#"(module
                 (type $sig (func (param i32) (result i32)))
                 (type $F (fiber $sig))
                 (type $s (struct (field (ref null $F)))))"#,
            "struct and array fields of fiber reference type",
        ),
        (
            "array field",
            r#"(module
                 (type $sig (func (param i32) (result i32)))
                 (type $F (fiber $sig))
                 (type $a (array (ref null $F))))"#,
            "struct and array fields of fiber reference type",
        ),
        (
            "tag parameter",
            r#"(module
                 (type $sig (func (param i32) (result i32)))
                 (type $F (fiber $sig))
                 (tag $t (param (ref null $F))))"#,
            "tag parameters of fiber reference type",
        ),
    ];

    for (what, wat, expected) in cases {
        match Module::new(&engine, wat) {
            Ok(_) => panic!("{what}: a fiber reference in a GC object should be refused"),
            Err(e) => assert!(
                format!("{e:?}").contains(expected),
                "{what}: unexpected error: {e:?}"
            ),
        }
    }

    // Tags and GC aggregates without fiber references are unaffected.
    Module::new(
        &engine,
        r#"(module
             (type $s (struct (field i32)))
             (tag $t (param i32))
             (func (export "boom") (throw $t (i32.const 1))))"#,
    )
    .expect("ordinary tags and structs still work");
}
