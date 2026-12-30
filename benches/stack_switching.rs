//! How much a wasm stack switch costs.
//!
//! A port of V8's `test/mjsunit/wasm/wasmfx-benchmark.js` and
//! `reified-fibers-benchmark.js`. Both are mjsunit scripts that build their
//! modules with V8's `WasmModuleBuilder` and time with `performance.now()`
//! under `d8`, so neither can be pointed at wasmtime as given. The
//! measurement, though, is just a generator that suspends in a loop and a
//! driver that resumes it `n` times, which ports to wat directly. The modules
//! live next door in `benches/stack-switching/`.
//!
//! Each benchmark's inner loop runs [`N`] round trips, and the group declares
//! that as its throughput, so Criterion reports the per-round-trip figure
//! directly. Three routines, measured against the same engine configuration:
//!
//! - `typed-continuations` — `cont.new` / `resume` / `suspend`, which is the
//!   stack-switching proposal wasmtime implemented before this work.
//! - `reified-fibers` — `fiber.new` / `fiber.resume` / `fiber.suspend`.
//! - `direct-call` — the same loop shape with a plain call in place of the
//!   round trip, which is the floor: it says how much of each figure is the
//!   loop itself rather than the switch.
//!
//! The `create` group is not part of V8's benchmark. It measures `fiber.new`
//! and `cont.new` on their own, because a stack is allocated there and is not
//! freed until the store is dropped, so creation rather than switching is what
//! decides whether a fiber-per-task program is affordable.

use criterion::{BatchSize, Criterion, Throughput, criterion_group, criterion_main};
use wasmtime::{Config, Engine, Instance, Module, Store, TypedFunc};

/// Round trips per Criterion iteration.
///
/// At the ~10ns/round-trip that typed continuations cost, this puts one
/// iteration at about a millisecond, which is far enough above the clock's
/// resolution and the per-iteration store setup to measure cleanly, while
/// staying short enough that Criterion still collects its full sample count.
const N: u32 = 100_000;

/// Fibers created per Criterion iteration in the `create` group.
///
/// Much smaller than [`N`]: each one allocates a stack that lives until the
/// store is dropped at the end of the iteration, so this trades sample size
/// for a bounded footprint.
const N_CREATE: u32 = 1_000;

const TYPED_CONTINUATIONS: &str = include_str!("stack-switching/wasmfx.wat");
const DIRECT_CALL: &str = include_str!("stack-switching/plaincall.wat");
const REIFIED_FIBERS: &str = include_str!("stack-switching/fibers.wat");

criterion_main!(benches);
criterion_group!(benches, round_trip, create);

/// The engine every routine here is measured against.
///
/// All the proposals are on for all three routines, including `direct-call`,
/// so that the floor is measured under the same compiler configuration as the
/// two switching routines rather than a cheaper one.
fn engine() -> Engine {
    let mut config = Config::default();
    config.wasm_function_references(true);
    config.wasm_exceptions(true);
    config.wasm_stack_switching(true);
    // Fiber and continuation types live in the type section, which needs
    // recursive types.
    config.wasm_gc(true);
    config.wasm_reified_fibers(true);
    Engine::new(&config).expect("stack-switching engine configuration")
}

fn round_trip(c: &mut Criterion) {
    bench_loop(
        c,
        "round-trip",
        "resume_loop",
        N,
        &[
            ("typed-continuations", TYPED_CONTINUATIONS),
            ("reified-fibers", REIFIED_FIBERS),
            ("direct-call", DIRECT_CALL),
        ],
    );
}

fn create(c: &mut Criterion) {
    bench_loop(
        c,
        "create",
        "create_loop",
        N_CREATE,
        &[
            ("typed-continuations", TYPED_CONTINUATIONS),
            ("reified-fibers", REIFIED_FIBERS),
        ],
    );
}

/// Measure `export(n)` for each named module, reporting per-`n` figures.
fn bench_loop(c: &mut Criterion, group_name: &str, export: &str, n: u32, modules: &[(&str, &str)]) {
    let engine = engine();

    let mut group = c.benchmark_group(group_name);
    group.throughput(Throughput::Elements(n.into()));

    for &(name, wat) in modules {
        // Stack switching is only lowered for some targets, and the fiber
        // instructions only when the `reified-fibers` feature is on. Rather
        // than guess at a `cfg` for either, compile the module and skip the
        // routine if it is not supported here, saying so rather than quietly
        // reporting two figures where there should be three.
        let module = match Module::new(&engine, wat) {
            Ok(module) => module,
            Err(e) => {
                eprintln!("skipping `{name}`: {e:?}");
                continue;
            }
        };

        group.bench_function(name, |b| {
            // A fresh store per iteration. Continuation stacks are owned by
            // the store and are not freed until it is dropped, so reusing one
            // store would accumulate a stack per iteration; `iter_batched`
            // keeps the setup out of the measurement.
            b.iter_batched(
                || {
                    let mut store = Store::new(&engine, ());
                    let instance = Instance::new(&mut store, &module, &[])
                        .expect("instantiate benchmark module");
                    let func: TypedFunc<u32, u32> = instance
                        .get_typed_func(&mut store, export)
                        .unwrap_or_else(|e| panic!("`{export}` export: {e:?}"));
                    (store, func)
                },
                |(store, func)| {
                    std::hint::black_box(func.call(store, n).expect("benchmark loop"));
                },
                BatchSize::PerIteration,
            );
        });
    }

    group.finish();
}
