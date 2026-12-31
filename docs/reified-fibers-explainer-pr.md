# Draft: explainer feedback from the wasmtime implementation

**This is not wasmtime documentation.** It is a draft of changes to propose
against
[`WebAssembly/stack-switching`](https://github.com/WebAssembly/stack-switching/blob/main/proposals/stack-switching/design-notes/reified-fibers/Explainer.md),
written while implementing reified fibers in wasmtime (stages 0-3 and 5; see
`reified-fibers-design.md`). Line numbers refer to the explainer as of
2026-12-30.

Each item gives the explainer's current text, what the implementation ran into,
and wording to replace it with. The wording is meant to be pasteable, not
final.

## Summary

| # | Item | Kind |
|---|---|---|
| A1 | What a suspended chain looks like, and what resuming its target does | **Normative gap** |
| A2 | "Resumable" is detachment, not a state | **Normative gap** |
| A3 | `fiber.new`'s function needs no `elem declare` | Clarification |
| A4 | How fibers and typed continuations nest | Clarification |
| A5 | `fiber.resume_throw_ref` | No change needed |
| B1 | Entry function result type: `-> []` vs `-> [t2*]` | **Contradicts V8** |
| B2 | `fiber.resume` operand order | **Contradicts V8** |
| B3 | Immediates, and fiber-type syntax | **Contradicts V8** |
| C1 | `fiber.resume` has no formal execution rule | Editorial |
| C2 | `resume_throw` discards a fiber it says may suspend again | Editorial |
| C3 | The `fiber.suspend` validation note names the wrong type | Editorial |
| C4 | A missing operand in a `resume_throw_ref` trap rule | Editorial |

A1, A2, B1 and B2 are the ones that changed code. The rest are a reader's
corrections.

## What has been acted on

Two branches are pushed to `WebAssembly/stack-switching`, neither yet opened as
a PR:

| Branch | Covers |
|---|---|
| `reified-fibers-suspended-chain` | A1, A2 |
| `reified-fibers-match-implementation` | B1, B2, B3 |

They conflict in one eight-line region of `fiber.resume`'s Execution list;
whichever lands second needs a trivial resolution.

**B2 was decided against the recommendation below.** This draft argued for
keeping the explainer's symmetry and changing the engines instead. On review the
asymmetry was kept and the explainer changed to match, because it tracks a real
distinction (`fiber.resume` hands its operands to the fiber named beneath them,
`fiber.suspend` hands them to the resumer and names a fiber only to say how far
up the chain to suspend) and because changing it would have put wasmtime's
benchmark modules out of step with V8's. The B2 section below is left as
written, as the record of the case that was not taken.

A3, A4, A5 and C1 to C4 have not been proposed to anyone yet.

---

## Part A — the five items

### A1. Say what a suspended chain looks like, and what resuming its target does

**Current text.** The `fiber.suspend` execution rules (line 465, 468) say:

> - All fibers in the chain between the current fiber and `f` (inclusive) are suspended.
> - When `f` is subsequently resumed, execution continues immediately after its suspension point. If `f` was the fiber that initiated the suspension via `fiber.suspend`, the resume arguments `v1*` are pushed onto its stack.

and the "Execution Flow" walkthrough of the heterogeneous example (line 330)
says:

> Execution resumes **inside the generator**, immediately after the I/O suspension point. The **Task's** intermediate logic is never even aware that the suspension happened.

**What the implementation found.** Line 330 is the only place the explainer
says what resuming an ancestor actually does, and it is prose inside an example
walkthrough rather than part of the instruction's semantics. Read on its own,
line 468 says "execution continues immediately after *its* suspension point",
where `f` is the target — but the target's suspension point is a
`fiber.resume`, not a `fiber.suspend`, so continuing there would re-resume the
chain rather than continue it, and the sentence's second clause only covers the
case where the target *is* the suspender.

Three things follow from line 330 that the normative text should say:

1. Resuming the target re-enters the **chain head**, the innermost fiber, which
   is the one that executed `fiber.suspend`. An engine therefore needs to get
   from the target back to the head. The only links the explainer specifies
   are "resume parent" links, which run from head towards target, i.e. the
   wrong way, and it never says an engine needs anything else. Wasmtime stores
   the head on the target when it suspends. (Advantage 4, "Stable References",
   promises that *user code* needs no bookkeeping across a suspension; that is
   a different claim and still holds.)
2. The resume arguments are delivered to the **head's** `fiber.suspend`, not to
   the target.
3. Their type is the **target's** `t1*`, because both the `fiber.suspend` that
   named the target and the `fiber.resume` that resumes it are keyed to the
   target's fiber type. This is sound even when the chain mixes fiber types,
   and it is worth saying, because the natural misreading — that the resume
   arguments are typed by the fiber that receives them — is unsound. Wasmtime
   has a test for exactly the explainer's heterogeneous example with the two
   fiber types given different resume signatures.

**Correcting something I said earlier about this item:** the explainer does
describe this behaviour, in the example walkthrough. What it lacks is the
behaviour in the normative text, not the behaviour. (It is V8's
`WasmFiberObject`, not the explainer, that carries no parent link.)

**Proposed wording.** Replace the two bullets at lines 465-468 with:

> - All fibers in the chain from the current fiber up to and including `f` are suspended. Call the current fiber — the one that executed `fiber.suspend` — the **head** of that chain.
> - The chain is detached from `f`'s resume parent, so that `f` becomes the only member of the chain that may be resumed (see `fiber.resume`).
> - Control is transferred back to the **resumer of `f`** (breaking to the label `$L` specified in the `fiber.resume $L` call that most recently activated `f`).
> - The suspend values `v2*` are pushed onto the resumer's stack.
> - When `f` is subsequently resumed, the whole chain is re-attached and execution continues in the **head**, immediately after the `fiber.suspend` that suspended the chain — not in `f`, unless `f` is itself the head. The resume arguments `v1*` are pushed onto the head's stack. Their types are `f`'s resume types `t1*`, which are also the result types of the `fiber.suspend` that named `f`; the head's own fiber type does not enter into it. Fibers strictly between the head and `f` resume where they were, inside the `fiber.resume` that activated the fiber below them.

and add to the "Design Decision: Stacked Fibers" section:

> Note what an engine must be able to do: given the target of a suspension, reach the head of the chain that suspended with it. The "resume parent" links run from head towards target, so following them alone is not enough. An implementation needs either a pointer in the other direction recorded when the chain suspends, or a search of its live fibers. Wasmtime records the head on the target, which costs nothing extra because a suspended target has no resume parent to store.

### A2. Define "resumable" as detachment, not as a state

**Current text.** `fiber.resume`'s execution rules (line 389):

> - If `f` is currently active (already running on some stack) or exhausted (has returned), trap.

**What the implementation found.** This is not a sufficient condition, and
taking it as one is a memory-safety bug rather than a wrong answer. Once a
chain suspends, every fiber in it — head, target, and anything between — is
"suspended": not active, not exhausted. So the predicate as written admits all
of them, while only the target may be resumed. Resuming the head of a suspended
chain passes the stated test, then overwrites a resume parent link that is
still live, and corrupts the chain. In wasmtime that was a segfault, and it is
the one bug of the implementation that the explainer's text actively invites.

The sufficient predicate is **detachment**: a fiber may be resumed only if it
has no resume parent. A fresh fiber has none; `fiber.suspend` removes the
target's; every other member of a suspended chain keeps one. It costs a load
and a compare on the resume path.

**Proposed wording.** Replace line 389 with:

> - If `f` has a resume parent, trap. A fiber has no resume parent when it has just been created, or when it is the target of a suspension that detached it (see `fiber.suspend`); in every other case it has one, which covers a fiber that is currently running, a fiber that is the resume parent of a running fiber, and any member of a suspended chain other than the chain's target.
> - If `f` is exhausted — it has returned, or trapped — trap.

and add, under "Trap Handling":

> Note that "suspended" is not on its own a sufficient condition for a fiber to be resumable. When a nested fiber suspends to a distant ancestor, every fiber in the detached chain is suspended, but only the ancestor that was named as the suspension target may be resumed; resuming any other member of the chain traps. This is why `fiber.resume`'s condition is stated in terms of the resume parent rather than in terms of a state.

### A3. Say that `fiber.new`'s function needs no `elem declare`

**Current text.** `fiber.new`'s validation (lines 358-362) lists the fiber
type, the function's signature, and the instruction's type. Nothing about the
declared function set.

**What the implementation found.** `fiber.new` names its function by static
index, as `call` does, and does not produce a `funcref`, so there is no reason
to require the function to be declared. V8's decoder does not require it:
`visit_ref_func` consults `is_function_referenced` and `visit_fiber_new` does
not. Wasmtime's own internals assume the opposite — only functions in the
declared set get the slot that `fiber.new` needs — so matching V8 meant
scanning fiber-typed modules' code sections and flagging those functions
itself. An engine built on `ref.func`'s machinery will hit this, and the
explainer's silence reads as an oversight rather than a decision.

**Proposed wording.** Add to `fiber.new`'s validation:

> - `$func_idx` need **not** be in the module's set of declared functions. Unlike `ref.func`, `fiber.new` names its function by static index and never produces a `funcref`, so no declaration is required. Engines that derive their function-reference metadata from the declared set will need to account for `fiber.new` separately.

### A4. Say how fibers and typed continuations nest

**Current text.** None. The explainer positions reified fibers as "replacing
the concept of reified continuations" (line 3) and never says what happens in a
module that uses both, though both proposals live in the same repository and an
engine may well implement both — wasmtime does.

**What the implementation found.** The two compose without interacting, but
only if an engine is deliberate about it, and the reasoning is short enough to
be worth writing down:

- A tag `suspend` from inside a fiber resolves through handler lists. A fiber
  never joins one, because `fiber.resume` installs no tag handlers. So the
  suspension walks straight past the fiber boundary to the nearest enclosing
  `resume` that handles the tag, which is what a reader would hope for.
- A `fiber.suspend` can never arrive at a `resume`, and a tag `suspend` can
  never arrive at a `fiber.resume`. Wasmtime gives fiber suspension its own
  control effect so that if either ever did, it traps loudly instead of being
  dispatched to handler zero.

**Proposed wording.** Add a section after "Design Decision: Stacked Fibers":

> ## Interaction with Typed Continuations
>
> An engine may implement both this proposal and the typed-continuations proposal. The two mechanisms nest freely and do not interact:
>
> - A fiber installs no tag handlers. A `suspend` executed inside a fiber therefore resolves to the nearest enclosing `resume` that handles its tag, passing through the fiber boundary as it would pass through an ordinary call.
> - Correspondingly, `fiber.suspend` searches only the chain of resume parents and ignores tag handlers, so it cannot be answered by a `resume`, and a tag `suspend` cannot be answered by a `fiber.resume`.
>
> Engines are encouraged to make a cross-mechanism arrival a trap rather than letting it fall into the other mechanism's dispatch, since the two carry different payloads.

### A5. `fiber.resume_throw_ref` — no change needed

The explainer specifies it fully, at line 420, with validation, execution and
formal rules. The gap is on the implementation side: the V8 CL omits it, and
wasmtime followed the CL, so neither has it. Nothing to change in the
explainer; worth raising on the CL instead, or noting in the explainer's status
if one is added.

---

## Part B — where the explainer and the V8 implementation contradict each other

These are not gaps. On each of them the explainer says one thing, the V8 CL
implements another, and wasmtime followed the CL in order to be comparable
against it. Each needs a decision, not just wording.

### B1. Entry function result type

**Current text.** Line 25:

> The target function must have a signature that matches `[ (ref $F), $prefix_args..., $t1... ] -> []`, where `$t1...` are the resume arguments of the fiber type. *(Note: The function must not return any values. When a fiber completes by returning, control falls through to the instruction after `fiber.resume` with an empty stack contribution from the fiber.)*

restated at line 361 (`[(ref $F) tp* t1*] -> []`), and relied on by every
example — the generator's consumer has to `return` out of its handler block
because the return path cannot supply the block's `i32`.

**What V8 and wasmtime do.** The entry function returns `[t2*]`, the same
types a suspension carries, and `fiber.resume` pushes `t2*` on the return path
too. The suspend type and the return type are **fused**. So the block around
`fiber.resume` unifies both paths, and the generator's consumer can fall
through:

```wasm
(block $s (result i32)
  (local.get $f)
  (fiber.resume $F $s))   ;; i32 from either path
```

**Which is better is a real question.** Fusing them means a resumer that does
not care why it got control need not branch, and it is what makes the
round-trip benchmark's driver a three-line loop. Separating them is more
honest, since a final value and a yielded value are different things, and it
lets a fiber return nothing while yielding a lot. But the explainer should not
describe one while the reference implementation does the other.

**Proposed wording**, if fusing wins (what V8 does):

> - The target function must have a signature that matches `[ (ref $F), $prefix_args..., $t1... ] -> [$t2...]`, where `$t1...` are the resume arguments of the fiber type and `$t2...` its suspend types. *(Note: a fiber's suspend types are also its return types. When a fiber completes by returning, its results are pushed at the instruction after `fiber.resume`, which is the same shape the suspension block receives, so a resumer that does not need to distinguish the two cases need not branch on them.)*

with `fiber.resume`'s type becoming `[(ref $F) t1*] -> [t2*]` and the examples
losing their `return`s. If separating wins, the explainer stands and the V8 CL
needs an issue.

### B2. `fiber.resume` operand order

**Current text.** Line 385:

> - The instruction has type `[t1* (ref $F)] -> []`.

so the fiber reference is on **top**, above the resume arguments — matching
`fiber.suspend`, where line 455 puts the reference on top of the suspend
values. The explainer is self-consistent.

**What V8 and wasmtime do.** `fiber.resume` takes the fiber reference
**below** the resume arguments, `[(ref $F) t1*] -> [t2*]`, while
`fiber.suspend` keeps it on top. The pair is asymmetric.

There is a case for the asymmetry: the arguments next to the instruction are
the ones it passes on, so `fiber.resume`'s resume arguments and
`fiber.suspend`'s payload sit in the same place, and the reference goes
wherever is left. There is a better case for the explainer's symmetry — one
rule to remember, and `fiber.resume_throw` already puts the reference on top
above its exception arguments, which V8 would have to make asymmetric too. This
one looks like an implementation accident rather than a design decision, and it
is cheap to change in an engine.

**Proposed action.** No explainer change; raise it against the V8 CL, and if
the asymmetry is deliberate, the explainer should state it and say why.

> **Not taken.** The opposite was done: the explainer now types all three
> resuming instructions with the reference underneath, and states why the pair
> is asymmetric. See "What has been acted on" above.

### B3. Immediates, and fiber-type syntax

**Current text.** The explainer is internally inconsistent here. The
specification section writes `fiber.new $F $func_idx` (line 355) but its own
introductory sketch writes `fiber.new $func_index` (line 21) and the examples
write `fiber.new $gen_func` (lines 98, 282), both with no fiber type. The
specification writes `fiber.resume $L` and a bare `fiber.suspend`, with the
fiber type recovered from the operand's static type. Fiber types are written
inline throughout: the spelling `(type $F (fiber (param $t1...) (result
$t2...)))` at line 14 and in every example, and the grammar
`fiber_type ::= fiber (param <valtype>*) (result <valtype>*)` at line 344.

**What V8 and wasmtime do.** Every instruction carries the fiber type as an
immediate — `fiber.new $F $func`, `fiber.resume $F $L`, `fiber.suspend $F`,
`fiber.resume_throw $F $L $tag` — and a fiber type names a function type by
index, `(type $ft (func ...)) (type $F (fiber $ft))`, as `cont` does in the
typed-continuations proposal.

Both of V8's choices look right. An explicit immediate keeps validation from
depending on inference through a nullable or bottom operand type, which is
where `ref.null nofiber` would otherwise need special handling; and a type index
is what makes a fiber type expressible in a recursion group, which it has to be
in a module that builds fibers over recursive types. The explainer's inline
form also cannot be written in the binary format without inventing a new
encoding.

**Proposed wording.** Change line 344 to:

```
fiber_type ::= fiber <typeidx>
```

> where the referenced type must be a function type. Its parameters `t1*` are the fiber's resume types and its results `t2*` its suspend types. Naming the signature by index rather than inline lets a fiber type appear in a recursion group alongside the types it mentions, and matches `cont` in the typed-continuations proposal.

and give every instruction its fiber-type immediate, in the specification
section and in the examples alike, so the two agree.

---

## Part C — editorial and formal slips

### C1. `fiber.resume` has no formal execution rule

`fiber.new`, `fiber.resume_throw`, `fiber.resume_throw_ref` and
`fiber.suspend` each end with a *Formal execution semantics* block.
`fiber.resume` — the instruction the other three are described by reference to
— has none. Adding it would also force the questions in A1 and A2 to be
answered precisely.

### C2. `resume_throw` discards a fiber it says may suspend again

Line 417:

> - and `S' = S with fibers[fa] = epsilon`

but the prose above it (line 409) says:

> **On Suspend:** If the fiber catches the exception and subsequently executes `fiber.suspend`, control transfers to the resumer's label `$L` as usual.

A fiber whose entry in `S.fibers` has been set to `epsilon` cannot suspend
again, nor be resumed again, which also contradicts advantage 4's promise that
a fiber reference "remains stable throughout the entire lifetime of a task".
The same rule appears at line 443 for `resume_throw_ref`. Presumably the
intent is that the store entry is replaced by the fiber's new state on
suspension and emptied only when it is exhausted; the rules should say so.

### C3. The `fiber.suspend` validation note names the wrong type

Line 456:

> - *(Note: Statically, this instruction is only valid if it is reachable within a fiber context that can provide resume arguments of type `t1*`).*

The resume arguments come from whoever resumes the **target**, typed by the
target's fiber type, and nothing about the enclosing fiber constrains them —
which is the whole point of the heterogeneous example, where a `$GenFiber`
fiber suspends a `$TaskFiber` and receives that type's resume arguments.
Suggested replacement:

> - *(Note: `t1*` here are the **target's** resume types, taken from `$F`, and are supplied by whoever resumes the target. The fiber executing `fiber.suspend` may have a different fiber type with different resume types; that type does not constrain this instruction.)*

### C4. A missing operand in a `resume_throw_ref` trap rule

Line 439:

```
* `S; F; (ref.null $F) (fiber.resume_throw_ref $L)  -->  S; F; trap`
```

The instruction takes an `exnref` below the fiber reference, so the
null-fiber-reference rule should read
`S; F; (ref.exn ea) (ref.null $F) (fiber.resume_throw_ref $L)`, or the
exception operand should be elided as `v` in both trap rules.

---

## How I would split these up

Four PRs, in this order:

1. **A2 and A1** together, as "specify the state of a suspended chain". These
   are the two that changed code, A2 is a memory-safety trap for an
   implementer, and A1 is the text A2's condition has to refer to.
2. **C1-C4**, as a single editorial pass. No decisions required.
3. **A3 and A4**, as two short clarifying additions.
4. **B1, B2 and B3** each as an issue rather than a PR, because each needs a
   decision between the explainer and the V8 CL, and B1 in particular changes
   every example.

A5 needs an issue against the V8 CL, not the explainer.
