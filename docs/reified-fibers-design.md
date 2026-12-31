# Reified Fibers in Wasmtime — Implementation Design

Status: **Stages 0-3 and 5 implemented; Stage 4 still proposal.**

Feedback for the upstream explainer, drawn from what stages 1-3 ran into, is
drafted separately in [`reified-fibers-explainer-pr.md`](reified-fibers-explainer-pr.md).
Two branches of it have been pushed to `WebAssembly/stack-switching`, neither yet
opened as a PR:

- `reified-fibers-suspended-chain` — the two normative gaps (what state a suspended
  chain is in, and what "resumable" means). See §8.1, which describes the `last_ancestor`
  repurposing those gaps were found through.
- `reified-fibers-match-implementation` — the three places the explainer and the V8 CL
  contradicted each other, all resolved the implementation's way. This retires §3.1 and
  §3.2 below.

| Stage | State |
|---|---|
| 0 — Cranelift aarch64 `stack_switch` | **done**, 56 stack-switching wast tests now run and pass on arm64 |
| 1 — wasm-tools frontend | **done**, in a `reified-fibers` branch of a local wasm-tools clone, patched in via `[patch.crates-io]` |
| 2 — wasmtime type layer | **done**, a fiber-typed module now compiles and instantiates; the four instructions stop at Cranelift |
| 3 — Cranelift lowering | **done**, all four instructions lower to stack switches; see §8.1 |
| 4 — runtime | not started |
| 5 — benchmarks | **done**, both proposals measured and equal within ~1%; see §10.1 |

The §3 divergences are **all settled** — every one as recommended, i.e. following V8.
Two of them (§3.1, §3.2) are no longer divergences at all: the explainer has since been
edited to match, on the branch named above. §3.3 is untouched and still open.

Sources:

- [Reified Fibers Explainer][explainer] (WebAssembly/stack-switching, `design-notes/reified-fibers/`)
- [V8 CL 8253813][cl] — "[wasm][reified-fibers] WebAssembly Reified Fibers (Unified Prototype)",
  patchset `cb47726`, 9,562 insertions / 562 deletions across 128 files, status NEW (unmerged).

[explainer]: https://github.com/WebAssembly/stack-switching/blob/main/proposals/stack-switching/design-notes/reified-fibers/Explainer.md
[cl]: https://chromium-review.googlesource.com/c/v8/v8/+/8253813

---

## 1. Summary

Reified fibers replace the typed-continuations model's one-shot `contref` values with
*stable, multi-use fiber references*. A fiber reference identifies the same fiber for its
whole lifetime, so a scheduler can hold one in a table instead of threading a fresh
continuation value through every resume. Suspension targets a named fiber rather than a
tag, and a suspend arrives at the resumer as a *branch to a block label* rather than a
handler clause.

Wasmtime already implements the typed-continuations proposal (`cont.new`, `resume`,
`suspend`, `switch`) on top of a Cranelift `stack_switch` instruction and a runtime
`FiberStack`. Reified fibers reuse that stack-switching substrate almost entirely; what
changes is the type layer, the validation rules, the instruction lowering, and the
heap object that represents a fiber.

**Two things gate this work and are worth settling before code is written:**

1. Cranelift lowers `stack_switch` for **x86_64 only**. aarch64, riscv64, s390x and Pulley
   have no lowering at all. On this arm64 machine wasmtime refuses the feature outright
   (`the wasm_stack_switching feature is not supported on this compiler configuration`).
   Running anything — reified fibers *or* the existing typed-continuations baseline —
   requires implementing aarch64 `stack_switch` first. That is Stage 0 below.
2. The explainer and the V8 CL **disagree on the shape of a fiber type**. This is not a
   detail; it changes every signature in the proposal. See §3. *(Settled: implemented
   V8's way, and the explainer has since been edited to match.)*

---

## 2. What the sources actually specify

The explainer is a *design note*, not normative spec text, and **defines no binary
encoding**. Everything in this section that concerns encoding or precise validation comes
from the V8 CL, which is the only executable specification of the two.

### 2.1 Binary encoding (from `src/wasm/wasm-constants.h`, `wasm-opcodes.h`)

| Item | Code | Notes |
|---|---|---|
| fiber type definition | `0x57` | `fiber <sig_index>` — composite type, parallel to `cont` (`0x5d`) |
| `fiberref` heap type | `0x59` (−0x27) | |
| `nofiber` heap type | `0x58` (−0x28) | bottom of the fiber hierarchy |
| `fiber.new` | `0xe7` | immediates: `fiber_type_idx`, `func_idx` |
| `fiber.resume` | `0xe8` | immediates: `fiber_type_idx`, `branch_depth` |
| `fiber.suspend` | `0xe9` | immediate: `fiber_type_idx` |
| `fiber.resume_throw` | `0xea` | immediates: `fiber_type_idx`, `tag_idx`, `branch_depth` |

**Verified against upstream wasm-tools:** `0x57`, `0x58` and `0x59` are unassigned in
`wasmparser` 0.264.0's heap-type table (which assigns `0x5d` cont, `0x5e` array,
`0x5f` struct, `0x68` contref, `0x75` nocont). V8's choices can be adopted as-is with
no encoding conflict.

Note `0x58`/`0x59` sit in the numeric region otherwise used for *prefix bytes* rather than
the abstract-heap-type region where `contref` (`0x68`) lives. That is internally
consistent and collision-free, but it is an odd choice that a future spec PR may revisit.

**`fiber.resume_throw_ref`** — the explainer's fifth instruction — **is not implemented in
the V8 CL.** Only four opcodes exist. Decision needed (§3.4).

### 2.2 A fiber type is a function type (from `src/wasm/struct-types.h`, `module-decoder-impl.h`)

```
fiber_type := 0x57 <sig_index>
```

V8's `FiberType` holds a single `ModuleTypeIndex` (`fiberfun_typeindex()`) pointing at a
**function type**, exactly as `ContType` does. The decoder errors with
`"fiber type must refer to a signature index"` otherwise. Given that signature
`[t1*] -> [t2*]`:

- `t1*` (the **parameters**) are the **resume types** — values handed *into* the fiber each
  time it is resumed.
- `t2*` (the **results**) are the **suspend types** *and* the **return types** — V8 uses
  the same list for both.

### 2.3 Validation (from `src/wasm/function-body-decoder-impl.h`, `DECODE(Fiber*)`)

```wat
fiber.new $F $func
```
- `$func`'s signature must be `[(ref $F), tp*, t1*] -> [t2*]`:
  first parameter is the fiber reference itself; then zero or more *prefix* args `tp*`;
  then the resume params `t1*`. Results must equal the fiber's `t2*`.
- Errors enforced verbatim: `"fiber function must take at least one argument (the fiber)"`,
  `"first argument of fiber function must be a fiber ref of the correct type"`,
  `"fiber function return types must match fiber return types"`,
  `"fiber function must take at least fiber ref and resume arguments"`,
  `"fiber function resume parameter types must match fiber resume parameter types"`.
- Stack effect: pops only `tp*`; pushes `(ref $F)` (exact, when custom descriptors are on).

```wat
fiber.resume $F $depth
```
- Pops `t1*`, then `(ref $F)` — **the fiber ref sits below the resume args.**
- Branch target at `$depth` receives `t2*` (the suspend path).
- Fall-through pushes `t2*` (the return path).
- Marked as possibly throwing. Traps if the fiber is running or moribund.

```wat
fiber.suspend $F
```
- Pops `(ref $F)` from the top, then `t2*` beneath it — **fiber ref on top here.**
- Pushes `t1*` (the resume args delivered when the fiber is next resumed).

```wat
fiber.resume_throw $F $tag $depth
```
- Pops the tag's params, then `(ref $F)`.
- Branch target and fall-through both get `t2*`, as for `fiber.resume`.

### 2.4 Runtime state and subtyping

`WasmFiberObject` (`src/wasm/wasm-objects.h`) carries `fiber_type_index`, `func_index`,
`stack_obj` and a four-valued state:

```
kCreated = 0, kSuspended = 1, kRunning = 2, kMoribund = 3
```

Subtyping — which **the explainer does not specify at all** — is implemented in
`src/wasm/wasm-subtyping.cc`: a `NoFiber <: Fiber` hierarchy, plus
`ValidFiberSubtypeDefinition`, which is covariant in the underlying signature
(`IsHeapSubtypeOf` on the two `fiberfun_typeindex()`es).

---

## 3. Divergences that needed a decision — **all settled**

These are places where the two sources the brief names as "information and verification"
genuinely conflict. Every one was resolved **in favour of V8**, and Stage 1 implements it
that way, for one reason: the explainer defines no binary encoding and cannot be executed,
so V8's CL is the only thing an implementation can be verified against. The five
validation errors in Stage 1 are worded exactly as V8's decoder words them, so a failure
here can be compared directly against `d8`.

**Since then, §3.1 and §3.2 have stopped being divergences.** The explainer was edited to
match the implementation on both, on branch `reified-fibers-match-implementation`. They
are kept here because they record why the implementation looks the way it does, and
because the PR is not open yet, let alone merged. §3.3 to §3.5 are unchanged.

| § | Conflict | Decision | Explainer |
|---|---|---|---|
| 3.1 | Fiber type shape | **V8**: `fiber <sig_index>`, suspend and return lists fused | **now matches** |
| 3.2 | `fiber.resume` operand order | **V8**: fiber reference *below* the resume arguments | **now matches** |
| 3.3 | Subtyping | **V8**: `nofiber <: fiber`, covariant in the signature | **still silent** |
| 3.4 | `fiber.resume_throw_ref` | **Deferred**: not in the V8 CL, left out | specifies it fully |
| 3.5 | Trap conditions | **V8**: trap on `kRunning` and `kMoribund` | restated on the other branch |

The one carried risk is §3.3's covariance; see the note there. It is the only §3 entry the
explainer work did **not** touch, and the only one where the explainer still says nothing
at all.

### 3.1 Fiber type shape — **the significant one**

| | Explainer | V8 CL |
|---|---|---|
| Syntax | `fiber (param t1*) (result t2*)` | `fiber <sig_index>` |
| `t2*` means | suspend types only | suspend types **and** return types |
| Entry function | `[(ref $F) tp* t1*] -> []` (returns nothing) | `[(ref $F) tp* t1*] -> [t2*]` |
| Fall-through after `resume` | nothing | `t2*` |

The explainer's model cannot express "this fiber returns an `i32` when it finishes" at all;
V8 fixes that by fusing the return and suspend lists. The cost is that a fiber cannot have
a return type different from its suspend type — a generator yielding `i32` must also
*return* `i32`.

**Recommendation: follow V8.** It is executable, it is strictly more expressive, and it
keeps the encoding parallel to `cont`. Record the fusion as a known limitation.

**Resolved.** Done as recommended, and the explainer now says the same: a fiber type names
a function type by index, the entry function returns `[t2*]`, and `fiber.resume` pushes
`t2*` on both paths. The fusion limitation stands, and is now stated in the explainer
rather than only here.

### 3.2 Operand order for `fiber.resume`

The explainer types it `[t1* (ref $F)] -> []` (ref on top); V8 pops the args first and the
ref beneath them, i.e. `[(ref $F) t1*]`. The explainer's own examples all use zero resume
args, so they cannot distinguish the two. **Recommendation: follow V8**, which also reads
naturally in source order (`local.get $f`, push args, `fiber.resume`). Note the asymmetry
with `fiber.suspend`, where both sources agree the ref is on top.

**Resolved.** Done as recommended, and the explainer now types all three resuming
instructions with the reference underneath while `fiber.suspend` keeps it on top. The
asymmetry is no longer unexplained: `fiber.resume` hands its operands *to* the fiber named
beneath them, whereas `fiber.suspend` hands them to the resumer and names a fiber only to
say how far up the chain to suspend, so the reference is adjacent to the instruction
exactly when it is not the destination of the values. Worth noting that an earlier draft of
the feedback argued the other way, for symmetry; the asymmetry was kept because it tracks
that distinction and because changing it would have put wasmtime's benchmark modules out of
step with V8's.

### 3.3 Subtyping

The explainer is silent. **Recommendation: implement V8's rules** (`nofiber <: fiber`,
covariant in the signature) and flag the covariance for spec review — covariance in both
params and results is unsound in general, and V8 gets away with it here only because
`fiber.resume`/`fiber.suspend` both re-check against the *static* `$F` immediate rather
than the dynamic fiber type. Worth confirming before copying.

**Still open.** Unlike §3.1 and §3.2, this one was *not* put to the explainer, which
remains silent on fiber subtyping. So there is nothing yet to agree or disagree with: the
covariance is wasmtime's and V8's behaviour with no specification behind it, and the
soundness question above is unanswered. See also §3.3's note in §7.3 on real fiber
subtyping, which is still deferred.

### 3.4 `fiber.resume_throw_ref`

In the explainer, absent from V8. **Recommendation: defer to a follow-up.** It is
mechanically similar to `fiber.resume_throw` once exception plumbing exists, and leaving it
out keeps Stage 3 smaller.

### 3.5 Trap conditions

The explainer says "trap if the fiber is active or exhausted". V8's four states make that
precise: trap on `kRunning` and `kMoribund`; `kCreated` and `kSuspended` are resumable.
Adopt V8's state machine.

---

## 4. Where wasmtime stands today

| Component | File | Lines | Reusable for fibers? |
|---|---|---|---|
| Typed-cont lowering | `crates/cranelift/src/func_environ/stack_switching/instructions.rs` | 2,303 | Partly — structure, not semantics |
| Control-effect encoding | `.../stack_switching/control_effect.rs` | 93 | **Yes**, extend with a fiber discriminant |
| Fat pointers | `.../stack_switching/fatpointer.rs` | 42 | Probably not — fibers need identity, not a fat pointer |
| Runtime VM objects | `crates/wasmtime/src/runtime/vm/stack_switching.rs` | 319 | **Yes**, as the model for `VMFiberObject` |
| Fiber stacks | `.../stack_switching/stack/unix.rs` (+ `unix/x86_64.rs`) | 559 + 143 | **Yes**, this is the substrate |
| Environ discriminants | `crates/environ/src/stack_switching.rs` | 44 | **Yes** |
| Cranelift `stack_switch` | `cranelift/codegen/src/isa/x64/inst/stack_switch.rs` + emit | 49 + ~100 | **x64 only — see Stage 0** |

The substrate is in good shape. The `ControlContext { sp@0, fp@8, ip@16 }` layout is
deliberately arranged so a control context can sit in a frame-pointer chain, which is
exactly what aarch64's `[x29] = saved fp, [x29+8] = saved lr` convention wants. **The
layout needs no change for aarch64.**

---

## 5. Stage 0 — Cranelift aarch64 `stack_switch` (prerequisite)

Chosen over targeting x86_64 so that the implementation and its benchmarks run natively on
the development machine. This is a self-contained piece of work with value independent of
fibers: it unblocks the whole stack-switching proposal on arm64.

### 5.1 How the x64 version works

`Inst::StackSwitchBasic { store_context_ptr, load_context_ptr, in_payload0, out_payload0 }`:

1. Marked as clobbering **all** registers, so regalloc spills and reloads everything.
   No register save/restore is written by hand.
2. Payload travels in a fixed register (`rdi`), agreed on by both sides of a switch and by
   the entry trampoline.
3. Two scratch registers are picked *manually* from `ALL_CLOBBERS` minus the operands —
   asking regalloc for early defs triggers `TooManyLiveRegs`.
4. Emit: exchange `rsp` and `rbp` with the two contexts via scratch; load target IP from
   `load_ctx+16`; `lea` the resume label into scratch and store it to `store_ctx+16`;
   `jmp` to the target IP; bind the resume label; re-emit the stack map.

### 5.2 aarch64 port

| Concern | x64 | aarch64 |
|---|---|---|
| Payload register | `rdi` | `x0` (AAPCS64 arg 0) |
| Frame pointer | `rbp` | `x29` |
| Stack pointer | `rsp`, directly movable | `sp` **is not a GPR** in `ldr`/`str` — must round-trip through a scratch: `ldr xT,[ctx]` / `mov sp,xT`, and `mov xT,sp` / `str xT,[ctx]` |
| Resume address | `lea` RIP-relative | `adr xT, <label>` using the existing `LabelUse::Adr21` fixup (±1 MiB) |
| Indirect jump | `jmp r/m64` | `br xT` (`Inst::IndirectBr`) |
| Scratch regs | `ALL_CLOBBERS` minus operands | same trick; **note `ALL_CLOBBERS` is private in `aarch64/abi.rs:1716`** and must be made `pub(crate)` as it is in x64 |

Additional aarch64-specific work with no x64 counterpart:

- **BTI.** When `isa_flags.use_bti()` is set, an indirect `br` may only land on a `bti j`
  (or `jc`) instruction. The resume label must therefore be preceded by `Inst::Bti`
  (already available, `inst/emit.rs:3924`) in BTI builds, or the switch back will fault.
- **`adr` range.** `Adr21` reaches ±1 MiB. A `stack_switch` in a function large enough to
  push its own resume label out of range needs an `adrp`+`add` fallback. Assert the range
  and fall back rather than silently truncating.
- **SP alignment.** aarch64 faults on SP-relative access with a misaligned SP, where x86
  merely degrades. `FiberStack::initialize`'s layout must be checked to keep SP 16-byte
  aligned at every switch point, not only at call boundaries.
- **Pointer authentication.** `br` to an unsigned address is fine, but if
  `sign_return_address` is on, the trampoline's own frame must not claim a signed return
  address it does not have.

### 5.3 Runtime trampoline

`crates/wasmtime/src/runtime/vm/stack_switching/stack/unix.rs:550` has `mod x86_64;` and
`:557` a `compile_error!` for every other architecture. An `aarch64.rs` sibling must
provide `wasmtime_continuation_start`, mirroring the x64 naked-asm stub:

- The x64 stub `pop`s four arguments into `rdi/rsi/rdx/rcx`. aarch64 has no `pop`; use
  `ldp x0,x1,[sp],#16` / `ldp x2,x3,[sp],#16`, matching the order `FiberStack::initialize`
  writes them. `initialize` itself is architecture-independent and should stay that way.
- On return it must encode the trap-vs-return control effect into `x0` and restore
  `sp`/`x29`/IP from the control context at `[x29]`, `[x29,#8]`, `[x29,#-8]`, then `br`.
- An ASan variant is needed for `cfg(asan)`, calling `fiber_exit` around `fiber_start`.
- A `#[test] test_control_effect_payloads` mirroring the x64 one.

### 5.4 Wiring and tests

- `inst.isle`: add `StackSwitchBasic` to the aarch64 `MInst` enum plus a
  `aarch64_stack_switch_basic` constructor.
- `lower.isle`: a `stack_switch` rule gated on `(StackSwitchModel.Basic)`, as x64 does at
  `lower.isle:4180`.
- `inst/mod.rs`: operand collection with `reg_fixed_use`/`reg_fixed_def` on `x0`,
  all-clobbers, pretty-printing.
- `config.rs:3340` already maps Darwin/Linux to the `"basic"` model, so no change there —
  the gate that currently fails is purely the missing ISA lowering.
- New filetests mirroring `isa/x64/stack_switch.clif` and `stack_switch_stack_map.clif`.
  These verify emitted code **without executing it**, so they also serve as the review
  artifact before anything runs.
- Then: the 56 existing `tests/misc_testsuite/stack-switching/*.wast` files should pass
  on aarch64 unchanged. That is the real acceptance criterion for Stage 0, and it exercises
  the substrate far harder than any fiber test will.

---

## 6. Stage 1 — wasm-tools frontend

`wasmparser`, `wasm-encoder`, `wast` and `wat` live in the **separate `bytecodealliance/wasm-tools`
repository** and are consumed from crates.io (`0.264.0`, pinned in `Cargo.toml:374`).
Wasmtime cannot see new instructions until wasm-tools does, so this stage needs a
wasm-tools clone and a `[patch.crates-io]` path override in the wasmtime workspace.

Work, following `ContType` as the template throughout:

- `readers/core/types.rs`: `FiberType(PackedIndex)`, `CompositeInnerType::Fiber`,
  `0x57` in the composite-type match (`:2128` area), `fiberref`/`nofiber` abstract heap
  types, `Display`.
- `readers/core/types/matches.rs`: subtyping per §3.3.
- `lib.rs`: the four operators in the `for_each_operator!` macro with their immediates and
  arities (`:785` area, next to `ContNew`).
- `arity.rs`: stack arity. `fiber.resume` and `fiber.resume_throw` are the awkward ones —
  their arity depends on the fiber signature *and* they branch, so they need the custom
  treatment `resume` already gets.
- `validator/operators.rs`: the five `fiber.new` checks, the pop/push orders from §2.3, and
  the branch-target type check against `$depth`. This is the bulk of the stage.
- A `WasmFeatures::REIFIED_FIBERS` flag, off by default.
- `wasm-encoder` + `wast`/`wat` so tests can be written in text form at all.

### 6.1 Outcome

Done, on a `reified-fibers` branch of a `bytecodealliance/wasm-tools` clone at tag
`v1.264.0` (matching the pin above), wired in through a `[patch.crates-io]` block at the
end of wasmtime's `Cargo.toml`. All thirteen family crates are patched together: they share
wasmparser's types, so a patched `wasmparser` beside a published `wast` would compile but
leave the text format without fibers.

Encoding is V8's, byte for byte — verified on a built module: the type section emits
`57 00` for `(fiber $sig)`, and the instructions emit `e7`/`e8`/`e9`/`ea`.

Two things the plan above did not anticipate:

- **`Instruction` has a size ratchet.** `wast`'s `assert_instruction_not_too_large`
  caps the enum at 88 bytes, and `FiberResumeThrow`'s three `Index` values (32 bytes
  each) pushed it to 104. Boxed, as `block` and `call_indirect` already are, rather
  than loosening the ratchet — `.wat` parsing allocates a lot of these.
- **Two crates outside the parser needed arms.** `wasm-smith` does not generate fiber
  types and the JSON spec-test schema has no representation for fiber references; both
  are explicit errors rather than silent fallbacks.

Wasmtime itself needs four arms to keep compiling against the patched parser, all in
`crates/environ`: `convert_composite_type` and `convert_heap_type` return
`wasm_unsupported!`, and two `lookup_heap_type` sites in `compile/module_types.rs` are
`unreachable!`. Those two really are unreachable in Stage 1 — wasmtime never sets
`WasmFeatures::REIFIED_FIBERS`, so validation rejects a fiber type before any type is
interned. Confirmed by running a fiber module: it fails with "cannot define fiber types
when reified fibers is disabled", from wasmparser, with no panic.

Tests: `tests/cli/reified-fibers/fiber.wast` in the wasm-tools tree — three valid modules
(a generator that suspends in a loop, `nofiber` subtyping, `fiber.resume_throw`) and ten
`assert_invalid` cases covering all five of V8's `fiber.new` errors, both operand orders,
the branch-target type check and an out-of-range label. The binary round-trips
byte-identically through `print` and `parse`. wasm-tools: 2,004 tests pass, 0 fail.
Wasmtime's own 112 stack-switching wast tests still pass.

---

## 7. Stage 2 — wasmtime type layer

- `crates/environ`: `WasmFiberType`, translation in the type-conversion layer, a
  `fiber_type_index -> signature` map on the module, engine-level type canonicalisation
  and the `ModuleTypes` plumbing.
- `crates/wasmtime/src/config.rs`: `wasm_reified_fibers(bool)`, feature gate, and the same
  platform/`stack_switch_model` check the existing feature performs.
- `Cargo.toml`: a `reified-fibers` feature implying `stack-switching`.

### 7.1 Outcome

Done as designed. What landed:

**`crates/environ/src/types.rs`** — `WasmHeapType` gains `Fiber`, `ConcreteFiber(..)` and
`NoFiber`; `WasmHeapTopType::Fiber` and `WasmHeapBottomType::NoFiber` give fibers their own
hierarchy, parallel to `cont`. `WasmFiberType` wraps the signature's
`EngineOrModuleTypeIndex`, and `WasmCompositeInnerType::Fiber` carries it, with the usual
`is_fiber`/`as_fiber`/`unwrap_fiber` trio and `TypeTrace` on both. `convert_fiber_type`
reads wasmparser's `FiberType`, resolving its `PackedIndex` to a `ConcreteFunc` signature
index.

`is_vmgcref_type()` returns false for the fiber hierarchy: a fiber is not a GC-managed
object, so `FrameValType::FiberRef` is one pointer, not the fat two-pointer `ContRef`.

**Where fibers are explicitly *not* supported yet**, each with a stated reason rather than
a bare `unreachable!`:

| Site | Behaviour |
|---|---|
| `environ/src/gc.rs`, `cranelift/src/func_environ/gc.rs` | `"Reified fibers are not compatible with GC, yet"` |
| `convert_table_type` | `"tables of fiber references"` — rejected at translation, which is the gate `wasm_to_table_type`'s `unreachable!` relies on |
| element segments | `"reading of `fiberref` element segments"` |
| host API (`values.rs`, `externals/global.rs`, `debug.rs`) | `unimplemented!`, mirroring `contref` |
| C API | `abort("missing support for fiberref")`, mirroring `contref` |

**`crates/wasmtime/src/runtime/types.rs`** — the public API gains `HeapType::Fiber`,
`NoFiber` and `ConcreteFiber(FiberType)`, plus `RefType::FIBERREF`/`NULLFIBERREF` and a
`FiberType` wrapper modelled on `ContType`. This was not optional: a module may export a
function or global whose type mentions `fiberref`, and `HeapType::from_wasm_type` has no
error channel, so a host inspecting such an export would otherwise panic.

`FiberType::matches` is identity on the registered type index — V8's covariance (§3.3) is
*not* implemented, and the doc comment says so.

**Config and features** — `Config::wasm_reified_fibers(bool)`, a `reified-fibers` cargo
feature implying `stack-switching`, and `--wasm reified-fibers` on the CLI. Rather than
duplicate the platform and `stack_switch_model` checks, the wasm feature *requires*
`STACK_SWITCHING`:

```
$ wasmtime compile -W reified-fibers,stack-switching=n gen.wat
Error: the reified fibers feature requires the stack switching feature
```

so every existing gate — Pulley, Winch, non-x64/aarch64 Unix, the compile-time feature,
the inlining conflict, `stack_switch_model` — covers reified fibers too, and each was
widened to name `REIFIED_FIBERS` alongside `STACK_SWITCHING`.

### 7.2 What this buys, verified

With the flag off, nothing changes; with it on, the type layer accepts fibers:

| Check | Result |
|---|---|
| `gen.wat` (uses `fiber.suspend`), flag **off** | `cannot define fiber types when reified fibers is disabled` |
| `gen.wat`, flag **on** | reaches Cranelift: `Unsupported feature: operator FiberSuspend { fiber_type_index: 1 }` — stage 3's job, and no panic |
| `typeonly.wat` — three fiber types, one in a `rec` group, a `(ref null $F)` result and a `nofiber`-initialised global | compiles to a 50 KiB `.cwasm` and instantiates; `--invoke id 42` returns `42` |
| `(table 1 (ref null $F))` | `Unsupported feature: tables of fiber references` |
| `cargo check` with `reified-fibers`, `--all-features`, and without the feature | all clean |
| `tests/misc_testsuite/reified-fibers/fiber-types.wast` | passes on Cranelift/arm64 |

The new wast test covers the type layer only — `ref.null` on all three fiber heap types,
`nofiber <: $F` in global initializers, fiber refs through locals, params, results,
`select` and block types, and two `assert_invalid` cases (distinct fiber types over
different signatures do not interconvert; a fiber type must name a function type). The
harness learned `reified_fibers` as a test-config option, implying `stack_switching`, with
the same per-backend `should_fail` rules.

### 7.3 Review findings

Stage 2 was reviewed before starting stage 3. Four things came out of it.

**1. Fiber references inside GC-managed objects were accepted at declaration
and only refused at first access.** `gc::byte_size_and_alignment` sizes *every*
`WasmValType::Ref` as a 4-byte `VMGcRef`, but a fiber reference is a pointer.
So `(struct (field (ref null $F)))` loaded fine and registered a GC layout with
a wrongly-sized field; the only thing stopping it being used was the
"Reified fibers are not compatible with GC, yet" error on each access path.
A tag was worse: `define_exception_type_for_tag` turns every tag parameter into
an exn field, and the tag section synthesizes that type eagerly, so
`(tag $t (param (ref null $F)))` registered a bad layout even when never
thrown.

Fixed by moving the gate to declaration — `convert_field_type` rejects
`"struct and array fields of fiber reference type"`, and a new
`check_tag_has_no_fiber_params` on both tag-declaration paths rejects
`"tag parameters of fiber reference type"`. Containment no longer depends on
every access path remembering to error.

*The same hazard exists today for `contref`, and is not contained at all:*
`(struct (field (ref null $C)))` with `struct.new` compiles clean, with the
16-byte fat contref sized as 4 bytes. That is an upstream wasmtime issue, not
one this work introduced, and is worth reporting separately.

**2. Four fiber table-lowering arms in `func_environ.rs` were dead code.**
`convert_table_type` rejects fiber tables, so `translate_table_get`,
`translate_table_set` and the element-segment initializer can never see one.
They carried plausible-looking plain loads and stores that had never run and
could not be tested. Replaced with `unreachable!` naming the gate, so stage 4
writes them deliberately instead of inheriting them. `translate_ref_null`'s
fiber arm is genuinely reachable, is exercised by the wast test, and stays.

**3. `FiberType::matches` disagrees with the wasm type system.** A module
declaring `(type $F2 (sub $F1 (fiber $sig)))` validates, instantiates, and
passes `(ref null $F2)` where `(ref null $F1)` is expected — the engine type
registry honours the declared supertype. But the public `FiberType::matches`
is identity on the registered type index, so a host asking the same question
gets `false`. `ContType::matches` has the identical gap, with a
`TODO(dhil)`. Left as-is and pinned by an assertion in
`tests/all/reified_fibers.rs` that fails once real fiber subtyping lands.

**4. A coredump of a module with a `fiberref` global panics**, at
`externals/global.rs`'s `unimplemented!`, because the coredump builder reads
every global's value. Reachable from the CLI with `-D coredump=...`. A
`contref` global panics identically at the neighbouring line, so this is the
pre-existing host-API gap rather than a new one; stage 4 should give both a
value representation.

Also checked and found sound: `convert_fiber_type` handles a signature in the
fiber's own recursion group; `environ/src/gc.rs`'s fiber `unimplemented!` is
dead for the same reason the cont one beside it is; `Table::new` with
`RefType::FIBERREF` errors rather than panicking, because `Ref` has no fiber
variant so the initial-value check always fails first (now stated at the
`unreachable!` that depends on it); and the fiber lattice —
`top`/`bottom`/`is_top`/`is_bottom`/`matches` — is consistent for all three
heap types, including that fibers and continuations do not interconvert.

`tests/all/reified_fibers.rs` covers the embedder paths: 7 tests, all passing.
Note that `tests/all/stack_switching.rs` is still gated to linux/x86_64, so
stage 0's aarch64 work is covered by the wast tests but not by those.

---

## 8. Stage 3 — Cranelift lowering

Where the real semantic work is. `instructions.rs` (2,303 lines) is the reference for how
`resume`/`suspend` are lowered today; fibers differ in three ways that matter:

1. **Identity, not linearity.** A `contref` is one-shot and consumed by `resume`; a fiber
   ref is stable and reusable. The fat-pointer representation
   (`fatpointer.rs`) exists to carry a revision counter for one-shot checking, and is
   probably the wrong representation here. A fiber ref should be a plain GC-managed
   reference to a `VMFiberObject`, with the `kCreated/kSuspended/kRunning/kMoribund` state
   checked dynamically on resume.
2. **Suspend targets an ancestor by reference.** `fiber.suspend $F` pops a *specific*
   fiber and must walk the resume-parent chain from the current fiber upward looking for
   it, suspending every fiber in between, and trapping if it is not found. Typed
   continuations resolve the handler statically from the tag; this walk is dynamic and has
   no counterpart in the existing lowering. It is also the main performance risk: the
   benchmark's hot loop suspends to its immediate parent, so the walk must special-case
   depth 1.
3. **Suspend arrives as a branch.** `fiber.resume $F $depth` must produce a two-way
   control-flow join — fall-through on return, branch to `$depth` on suspend — driven by
   the control-effect discriminant the switch returns in the payload register. Extend
   `ControlEffect` with a fiber-suspend discriminant rather than reusing the handler-index
   encoding.

### 8.1 Outcome

Implemented. Notes 2 and 3 held up; note 1 was wrong in both halves and is corrected
below. The lowering is `crates/cranelift/src/func_environ/stack_switching/fiber.rs`
(~570 lines), beside the continuation lowering it borrows from.

**Representation: a fiber is a `VMContRef`.** Note 1 proposed a GC-managed
`VMFiberObject`; neither half survived contact with the code.

- `VMContRef`'s fields already *are* the `VMFiberObject` bullet list of §9, field for
  field: state and resume-parent link in `common_stack_information`, the `stack`, the
  entry `func_ref` (held inside that stack by `stack.initialize`), and the prefix args
  captured by `fiber.new` (the `args` payload buffer).
- Continuations are **never deallocated** — `store.rs`'s `allocate_continuation` says so,
  and they live in a `Vec<Box<VMContRef>>` for the store's lifetime. So a `contref` is
  already a store-owned, stable, non-GC-managed pointer, which is exactly what stage 2
  decided a fiber reference is (`is_vmgcref_type() == false`, one pointer wide). Making
  fibers GC-managed would have been a step away from the working model, not towards it.

So a fiber reference is a bare `*mut VMContRef`: no fat pointer, no revision check, since
fibers are reusable by design and the revision counter exists only for one-shot checking.
A fiber leaves `revision` and the `handlers`/`first_switch_handler_index` of its stack
information unused — about 24 bytes against a 1 MiB stack.

The alternative, a parallel `VMFiberObject`, would have duplicated the compile-time
mirror, the runtime allocator, stack initialization and the limits and ASan plumbing for
no semantic gain. The cost of reuse is coupling: a change to either mechanism now has to
consider the other.

**`last_ancestor` means something different for a fiber.** The two mechanisms detach a
chain at opposite ends. `suspend` detaches at the far end and hands the *head* back to the
handler, so a continuation records the far end. `fiber.suspend $f` detaches at `$f`, and
`$f` is also the handle you resume afterwards — so `$f` is both the far end and the handle,
and what it has to record is the *other* end. For a fiber, therefore:

> `last_ancestor` is the **head** of the suspended chain: the innermost fiber, the one that
> resumes when this fiber is resumed.

Both degenerate cases agree with `cont_new`'s initialization of the field to the
continuation itself — a fresh fiber is its own chain head, and so is one that suspended
itself — so no new field was needed and `cont_new` is reused verbatim.

**Ancestor suspension works.** The explainer is explicit that this is the point of the
design ("A deeply nested component can yield directly to a distant ancestor"), that the
search starts at the running fiber, that every fiber between it and the target is
suspended, and that control goes to *the target's resumer*. `search_ancestor_fiber`
implements the walk; suspending oneself is its first comparison, so the benchmark's hot
loop leaves the loop immediately and note 2's "special-case depth 1" is simply what the
loop shape already does.

Of a chain `head → … → target`, only the two ends are marked `Suspended`: the target
because it is the handle, the head because it genuinely stopped running. Fibers strictly
between them stay `Parent`. The explainer says all of them are suspended, but it also
leaves open "whether a suspended fiber keeps its resumer link", and resuming an
intermediate would need a second pointer the reused representation has no room for, so
resuming one traps instead. That is the conservative reading; widening it belongs with
stage 4's state machine.

Marking both ends `Suspended` means the state alone no longer says which fiber is the
resumable *handle*, and resuming the head instead of the target overwrote its still-intact
parent link — a **segfault**, caught by a test that stashes the head in a global. So
`fiber.resume` also requires the fiber's parent link to be null, which is exactly what
being a detached handle means: `cont_new` leaves a fresh fiber's null and `fiber.suspend`
nulls its target's, while a deeper chain's head keeps its link. One load and one compare
on the resume path, and the only cases it rejects are ones that had no coherent meaning.

**`fiber.new` entry functions have to be flagged as escaping.** V8's decoder does not
require the entry to be in the declared set the way `ref.func` does — §2.3 lists the
checks it does perform, and that is not among them — so a valid module need carry no
`(elem declare ...)`. But lowering needs a `VMFuncRef` for the entry, and only escaping
functions get a `func_ref` slot in the `vmctx`, so without this a valid module tripped an
assertion in `translate_ref_defined_func` instead of compiling.
`ModuleEnvironment::flag_fiber_entry_funcs_escaped` scans each body for `fiber.new`, gated
on the module having declared a fiber type at all, so no other module pays for the extra
decode.

**What landed**

| Piece | Where |
|---|---|
| The four lowerings | `cranelift/src/func_environ/stack_switching/fiber.rs` |
| `CONTROL_EFFECT_FIBER_SUSPEND_DISCRIMINANT` (6) | `environ/src/stack_switching.rs` |
| `encode_fiber_suspend` / `is_fiber_suspend` | `.../stack_switching/control_effect.rs` |
| `Trap::FiberNotResumable`, `Trap::FiberNotAnAncestor` (56, 57) | `environ/src/trap_encoding.rs`, `c-api` |
| `fiber_arguments`/`fiber_returns`/`fiber_ref_type`/`fiber_entry_params` | `cranelift/src/func_environ.rs` |
| Operator wiring, `fiber_branch_destination` | `cranelift/src/translate/code_translator.rs` |
| Entry-function escape flagging | `environ/src/compile/module_environ.rs` |

`emit_stack_switch`, `vmctx_load_stack_chain`, `vmctx_store_stack_chain`,
`types_need_gc_ref_markers`, `load_resume_values_or_throw` and
`VMCommonStackInformation::load_state` were widened to `pub(super)`/`pub`; they are shared
machinery rather than continuation-specific.

A fiber installs no tag handlers, so `fiber.resume` has a single static suspend target in
place of `resume`'s jump table, and a `suspend` to a tag from inside a fiber walks straight
past the fiber boundary — `fiber.resume` handles no tags. Only `Return`, `Trap` and
`FiberSuspend` can therefore arrive at a `fiber.resume`; anything else traps rather than
being read as a suspension.

### 8.2 Verified

`tests/misc_testsuite/reified-fibers/fiber-exec.wast` and the stage-3 half of
`tests/all/reified_fibers.rs`:

| Behaviour | Result |
|---|---|
| resume → suspend → resume → return, payloads both ways | `round_trip(7) == 208` |
| prefix args captured by `fiber.new` | `prefix_args() == 1327` |
| the benchmark's shape, N round trips | `resume_loop(1000) == 1000`, 100k by hand |
| ancestor suspension at depth 1, chain restored on resume | `suspend_ancestor() == 1136` |
| `fiber.resume_throw` caught at the fiber's suspension point | `throw_into_suspended() == 1042` |
| `fiber.resume_throw` into a fresh fiber surfaces at the resumer | `assert_exception` |
| null fiber ref, to both `resume` and `suspend` | `null reference` |
| resuming a returned fiber, and a running one | `fiber is not resumable` |
| suspending a fiber outside the active chain | `fiber is not an ancestor…` |
| a trap inside a fiber propagates to the resumer | `unreachable` |
| both trap codes reach the embedder as `Trap` variants | `fiber_traps_surface_as_trap_codes` |
| a `fiber.new` entry needs no `(elem declare)` | `fiber_entry_function_needs_no_elem_declare` |
| the instructions are refused with the feature off | `fiber_instructions_need_the_feature` |

Still deferred: `fiber.resume_throw_ref` (§3.4, absent from the V8 CL), and real fiber
subtyping (§3.3).

---

## 9. Stage 4 — runtime

**Mostly absorbed by stage 3.** Reusing `VMContRef` (§8.1) meant the allocator, the stack
initializer, the limits and ASan plumbing, trap propagation and `fiber.resume_throw` all
came for free, and three of the five bullets this section used to carry are done:

| Original bullet | Status |
|---|---|
| `VMFiberObject`: state, parent link, stack, entry `func_ref`, prefix args | **Done** — it is `VMContRef`; see §8.1 |
| Trap propagation from a fiber to its resumer, per §3.5 | **Done** — the `trap_block` path, tested |
| `fiber.resume_throw` raising a tag at the suspension point | **Done** — reuses `CONTROL_EFFECT_RESUME_THROW_DISCRIMINANT` |

What is actually left:

- **GC integration.** A suspended fiber holds a live stack that must be traced.
  `tests/misc_testsuite/gc/component-async-suspended-fiber-roots.wast` shows the existing
  pattern for suspended-stack roots. Stage 2 gates fiber references out of GC objects
  outright, so nothing is unsound today, but the gate is a placeholder for this work.
- **Resuming an intermediate fiber.** Of a suspended chain `head → … → target`, only the
  two ends are marked `Suspended`; see §8.1 for why, and for what a second pointer would
  buy.
- **Host and C API value representation.** `values.rs`, `externals/global.rs`, `debug.rs`
  and the C API still `unimplemented!`/`abort` on a `fiberref`, mirroring `contref`.
- **A real `TableElementType` for fibers**, which would retire
  `convert_table_type`'s rejection and the `unreachable!`s that rejection guards.
- **Deallocation.** Fibers inherit the continuation model: never freed, held by the store
  until it drops. Fine for the benchmark, wrong for a long-lived scheduler.

---

## 10. Stage 5 — benchmarks

**The CL's benchmarks cannot run on wasmtime.** They are V8 mjsunit scripts
(`test/mjsunit/wasm/*.js`) that `load('test/mjsunit/wasm/wasm-module-builder.js')`, build
modules with V8's `WasmModuleBuilder`, instantiate through the JS API, and time with
`performance.now()` under `d8 --wasm-reified-fibers`. Running them as given requires a d8
build of the CL, not wasmtime.

The measurement itself ports cleanly. `reified-fibers-benchmark.js` is:

- a fiber whose body is `loop { local.get 0; fiber.suspend; br 0 }` — suspends forever;
- a driver `resume_loop(n)` that resumes it `n` times inside
  `loop { block { local.get $f; fiber.resume $depth } ... br_if }`;
- reported as nanoseconds per iteration.

So it measures **one resume+suspend round trip**, nothing else. The port is a `.wat` module
plus a Criterion harness under `benches/`, which gives better statistics than
`performance.now()` deltas anyway.

Three comparison points are worth having, and the first two exist today:

| Benchmark | Mechanism | Status |
|---|---|---|
| `wasmfx-benchmark.js` equivalent | typed continuations (`cont.new`/`resume`/`suspend`) | wasmtime supports this — **blocked on Stage 0 only** |
| `fiber-benchmark.js` equivalent | host-side `crates/fiber` switching | already works on aarch64 |
| `reified-fibers-benchmark.js` equivalent | reified fibers | needs Stages 1–4 |

**This suggests useful intermediate milestones:** after Stage 0, the typed-continuations
baseline can be measured on arm64 and compared against V8's own wasmfx numbers. That is a
real, reportable result long before fibers work, and it validates the whole substrate.


### 10.1 Outcome

Done. `benches/stack_switching.rs` is the Criterion harness; `fibers.wat` joins
`wasmfx.wat` and `plaincall.wat` in `benches/stack-switching/`, and its README
carries the numbers and the caveats. Apple M5 Max, release build:

| Mechanism | Per round trip |
|---|---|
| typed continuations | 10.38 ns |
| reified fibers | 10.51 ns |
| direct call | 0.52 ns |

**The two proposals cost the same to switch through.** The 1.2% gap is smaller
than the difference between the two modules' own loop bodies, and the `sweep.py`
cross-check cannot resolve it at all. This is the expected answer given stage
3's decision to represent a fiber as a `VMContRef`: the same switch, the same
state machine, the same payload buffers, so the surface changes and the cost
does not.

The figure the port did *not* set out to find is the one worth carrying
forward. `fiber.new` and `cont.new` both cost **~3.2 µs**, about 310 round
trips, because each allocates a 2 MiB stack that is not freed until the store
is dropped. So on today's implementation the cost of a fiber is dominated by
creating it, not by using it, and the deallocation work in section 9 is where
that changes. The plan above says the round-trip benchmark "measures one
resume+suspend round trip, nothing else" as though that were only a statement
of what it covers; it is also the reason the benchmark alone cannot say whether
fibers are affordable.

The third comparison point in the table above -- host-side `crates/fiber`
switching, the `fiber-benchmark.js` equivalent -- was not measured. It needs
`wasmtime-fiber` as a dev-dependency of the root crate, which it is not today,
and it answers a different question (what the host runtime's switch costs)
than the one the CL's benchmarks ask.

---

## 11. Effort and risk

| Stage | Scope | Rough size |
|---|---|---|
| 0 — aarch64 `stack_switch` | 2 crates, naked asm, filetests | ~600–900 lines, high care |
| 1 — wasm-tools frontend | separate repo, 6 files | ~700–1,000 lines, mostly mechanical |
| 2 — wasmtime types | environ + config | ~300 lines |
| 3 — Cranelift lowering | the hard semantics | ~1,200–1,800 lines |
| 4 — runtime + GC | objects, tracing, traps | ~600–900 lines |
| 5 — benchmarks | port + harness | ~200 lines |

For scale: V8 needed 9,562 insertions with an existing stack-switching implementation,
seven architecture backends already in place, and two compilers to teach. A wasmtime
equivalent is smaller — one compiler, one architecture to start — but Stage 0 is work V8
did not have to do.

Principal risks:

1. **Stage 0 is subtle.** Hand-written stack switching interacts with regalloc, stack maps,
   unwind info, ASan and BTI. The failure mode is corruption that passes tests and crashes
   later. Mitigation: filetests first, then the full existing `.wast` suite as acceptance.
2. **The suspend walk (§8.2)** has no precedent in the existing lowering and is the main
   place where the benchmark's numbers could come out bad for structural reasons.
3. **The spec is unsettled.** The explainer is a design note; the CL is unmerged and
   conflicts with it. Anything built now tracks a moving target, and §3's decisions may be
   overtaken.
4. **Encoding may be reassigned.** `0x57`–`0x59` are free today but unblessed by any spec
   PR.

## 12. Verification strategy

- **Stage 0:** Cranelift filetests (no execution needed) → existing
  `tests/misc_testsuite/stack-switching/*.wast` on aarch64 → the 6,135-test suite for
  regressions.
- **Stages 1–2:** validator unit tests, positive and negative, against the exact V8 error
  conditions in §2.3.
- **Stages 3–4:** port the CL's own tests. `reified-fibers.js` (491 lines) and
  `reified-fibers-throw.js` (151) are the substantive ones, and `stack-switching-depth.js`
  (590) specifically exercises the deep-suspend chain from §8.2.
- **Stage 5:** Criterion, with the typed-continuations baseline measured first.
