# Stack-switching benchmarks

A port of V8's `test/mjsunit/wasm/wasmfx-benchmark.js` and
`reified-fibers-benchmark.js`, plus a non-switching control.

Neither V8 benchmark can be run against wasmtime as given: both are mjsunit
scripts that build their modules with V8's `WasmModuleBuilder` and time with
`performance.now()` under `d8`. The measurement itself is just a generator that
suspends in a loop and a driver that resumes it `n` times, so one iteration is
one resume + suspend round trip, and that ports to wat directly.

- `wasmfx.wat` — the round trip through **typed continuations**
  (`cont.new`/`resume`/`suspend`), which is what wasmtime implemented before
  the reified-fibers work. Exports `resume_loop(n) -> i32`, returning the sum
  of the yielded values so the generator's work cannot be elided.
- `fibers.wat` — the same round trip through **reified fibers**
  (`fiber.new`/`fiber.resume`/`fiber.suspend`). The fiber type's result list is
  both the suspend payload and the return type, so `t1* = []` and `t2* = [i32]`
  matches `wasmfx.wat`'s generator exactly.
- `plaincall.wat` — the same loop shape with a direct call in place of the round
  trip, to separate switch cost from loop overhead.

`wasmfx.wat` and `fibers.wat` also export `create_loop(n) -> i32`, which only
creates `n` fibers and never switches. That is not part of V8's benchmark; see
*Creation* below for why it is here.

## Running

The Criterion harness is the one to use. It reports per-round-trip figures
directly, because each group declares its inner loop count as its throughput:

```bash
cargo bench --bench stack_switching
```

`sweep.py` is an independent cross-check through the CLI: it runs a module at
several values of `n` and takes the slope, so process startup and compile time
cancel out. It needs no build plumbing and measures a different thing (a whole
`wasmtime run`), which is why it is kept.

```bash
python3 -I sweep.py fibers.wat resume_loop 1000000,10000000,20000000,40000000 3
```

## Results

Apple M5 Max, macOS 27.3.1, release build. Criterion, 100 samples, with the
95% confidence interval on the mean:

| Benchmark | Mechanism | Per round trip |
|---|---|---|
| `wasmfx.wat` | typed continuations | **10.38 ns** [10.33, 10.45] |
| `fibers.wat` | reified fibers | **10.51 ns** [10.49, 10.52] |
| `plaincall.wat` | direct call | **0.52 ns** [0.518, 0.521] |

**Reified fibers and typed continuations cost the same.** The gap is 1.2%, and
it is the wrong size to read anything into: the two go through the same stack
switch, the same state machine and the same payload buffers, and differ only in
a few loads and compares on the resume path. The `sweep.py` cross-check cannot
separate them at all — it put typed continuations at 10.86 ns/iteration and
fibers at 10.95 ns, with pairwise slopes varying by more than the difference.
Treat them as equal to within about 1%, and both as ~20x a direct call.

That is the result the port was for, and it is the expected one. Reified fibers
are a different surface on the same substrate, so switching through them is
neither cheaper nor dearer; what the proposal changes is what a program can
express, not what a round trip costs.

### Creation

| Benchmark | Mechanism | Per fiber created |
|---|---|---|
| `wasmfx.wat` | `cont.new` | **3.25 µs** [3.24, 3.27] |
| `fibers.wat` | `fiber.new` | **3.22 µs** [3.21, 3.24] |

Again the same, which is unsurprising since `fiber.new` reuses `cont.new`. The
figure itself is the interesting one: **creating a fiber costs about 310 round
trips.** Each one allocates a 2 MiB stack, and wasmtime frees none of them
before the store is dropped, so a program that creates fibers at any rate pays
far more for creation than for the switching the benchmark was written to
measure. Anyone sizing up the proposal on these numbers should take the 10 ns
as the cost of the mechanism and the 3.2 µs as the cost of the current
*implementation* of it, which stage 4's deallocation work is where it would
change.

## Caveats

- The two modules are not quite the same program. Typed continuations hand the
  continuation back on every suspension, so `wasmfx.wat` does an extra
  `local.set` per iteration, and `resume` checks a revision counter that fibers
  have no use for. Reified fibers skip both but pay the detached-handle check
  that `fiber.resume` needs. These are small and they pull in opposite
  directions, which is part of why a 1% gap should not be read as a ranking.
- No comparison against V8's own figures is included. That needs a d8 build of
  the reified-fibers CL, which has not been done, so these numbers say how the
  two proposals compare *within wasmtime* and nothing about how wasmtime
  compares to V8.
- Measured on one machine and one microarchitecture.
