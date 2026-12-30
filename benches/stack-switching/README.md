# Stack-switching round-trip benchmark

A port of V8's `test/mjsunit/wasm/wasmfx-benchmark.js` to wasmtime's
typed-continuations implementation, plus a non-switching control.

V8's benchmark cannot be run against wasmtime as given: it is an mjsunit script
that builds its module with V8's `WasmModuleBuilder` and runs under
`d8 --wasm-wasmfx`. `wasmfx.wat` reproduces the same measurement — a generator
that `suspend`s in a loop and a driver that `resume`s it `n` times, so one
iteration is one resume + suspend round trip.

- `wasmfx.wat` — the round-trip loop, `resume_loop(n) -> i32`, returning the sum
  of the yielded values so the generator's work cannot be elided.
- `plaincall.wat` — the same loop shape with a direct call in place of the
  round trip, to separate switch cost from loop overhead.
- `sweep.py` — runs each at several values of `n` and takes the slope, which
  cancels process startup and compile time.

## Running

```console
python3 -I sweep.py wasmfx.wat resume_loop 1000000,10000000,20000000,40000000 5
python3 -I sweep.py plaincall.wat resume_loop 1000000,10000000,20000000,40000000 5
```

## Results

Apple M5 Max, macOS 27.3.1, release build, best of 5 per point:

| Benchmark | ns / iteration |
|---|---|
| `wasmfx.wat` (resume + suspend) | 10.51 |
| `plaincall.wat` (direct call) | 0.51 |

So a resume/suspend round trip costs roughly 10 ns net, about 20x a direct
call. Both fits were linear in `n`; the per-iteration figure for `wasmfx.wat`
varied between 9.8 and 11.7 ns across adjacent points, so treat it as ~10-11 ns
rather than a precise 10.51.

These numbers are for the *typed-continuations* proposal, which is what
wasmtime implements today. They are the baseline that a reified-fibers
implementation should be compared against. No comparison against V8's own
figures is included here: that needs a d8 build of the reified-fibers CL, which
has not been done.

This measures via the CLI rather than Criterion. A Criterion harness under
`benches/` would give better statistics and is the right eventual home; the
slope method is used here because it needs no new build plumbing.
