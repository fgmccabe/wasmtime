// A WORD OF CAUTION
//
// This entire file basically needs to be kept in sync with itself. It's not
// really possible to modify just one bit of this file without understanding
// all the other bits. Documentation tries to reference various bits here and
// there but try to make sure to read over everything before tweaking things!
//
// Also at this time this file is heavily based off the x86_64 file, so you'll
// probably want to read that one as well.

use core::arch::naked_asm;

#[inline(never)] // FIXME(rust-lang/rust#148307)
pub fn wasmtime_continuation_start_address() -> *const () {
    wasmtime_continuation_start as *const ()
}

// This is a pretty special function that has no real signature. Its use is to
// be the "base" function of all fibers. This entrypoint is used in
// `FiberStack::initialize` to bootstrap the execution of a new fiber.
//
// Note that this function is never called directly. It is only ever entered
// when a `stack_switch` instruction loads its address when switching to a stack
// prepared by `FiberStack::initialize`. In particular it is entered with an
// indirect branch (`br`), not a call, so under BTI it needs a landing pad and
// the link register holds nothing meaningful on entry.
//
// Executing `stack_switch` on a stack prepared by `FiberStack::initialize` as
// described in the comment on `FiberStack::initialize` leads to the following
// values in various registers when execution of wasmtime_continuation_start
// begins:
//
// SP:  TOS - 0x40 - (16 * `args_capacity`)
//                 - align_up(`args_capacity`, 16)
// x29: TOS - 0x10

// ASan and non-ASan builds have nearly identical assembly
// stubs. However, ASan requires a special sequence after
// `fiber_start` returns. This sequence must call `fiber_exit` to
// abandon the stack appropriately.
//
// This macro provides maximal sharing for the two stubs, while
// allowing ASan build to preserve the arguments/result and invoke
// `fiber_exit`. Meanwhile, a non-ASan build supplies empty fragments
// such that no overhead is incurred.
macro_rules! define_wasmtime_continuation_start {
    ($before_start:literal, $after_start:literal $(, $fiber_exit:path)?) => {
        #[unsafe(naked)]
        pub(crate) unsafe extern "C" fn wasmtime_continuation_start() {
            naked_asm!(
                concat!(
                    "
        // TODO: Restore DWARF information for this function. In the meantime,
        // debugging is possible using frame pointer walking.

        // We are entered via an indirect branch from `stack_switch`, so this
        // must be a valid BTI landing pad. `bti` sits in the HINT encoding
        // space, so this is a no-op where BTI is not implemented or not
        // enabled, and costs us nothing to emit unconditionally.
        bti jc

        //
        // Note that the next 2 instructions amount to calling fiber_start
        // with the following arguments:
        // 1. func_ref            (x0)
        // 2. caller_vmctx        (x1)
        // 3. args                (x2, of type *mut VMHostArray)
        // 4. return_value_count  (x3)
        //
        // The launch record sits at the bottom of the prepared stack in the
        // order return_value_count, args, caller_vmctx, func_ref (ascending
        // addresses), so a pair of post-indexed `ldp`s lands each word in the
        // register the AAPCS64 call needs it in.
        //

        ldp x3, x2, [sp], #16 // return_value_count, args
        ldp x1, x0, [sp], #16 // caller_vmctx, func_ref
        ",
                    $before_start,
                    "
        // Note that x29 already contains the right frame pointer to build a
        // frame pointer chain including the parent continuation:
        // The current value of x29 is where we store the parent x29 in the
        // control context, and the parent return address sits right above it,
        // which is exactly the aarch64 frame record layout.
        bl {fiber_start}
        ",
                    $after_start,
                    "
        // A failed array call means that the continuation trapped. Preserve
        // this information as the control effect sent to the parent stack.
        // `fiber_start` returns a bool in w0.
        cbz w0, 2f
        mov x0, #0
        b 3f
    2:
        // The trap control effect is the trap discriminant in the high 32 bits
        // of the payload, which is a single `movz` with a shift of 32.
        movz x0, #{trap_control_effect_discriminant}, lsl #32
    3:

        // Return to the parent continuation.
        // x29 is callee-saved (no matter if it's used as a frame pointer or
        // not), so its value is still TOS - 0x10.
        // Use that fact to obtain saved parent x29, SP, and PC from the control
        // context near TOS. All three have to be read out before x29 is
        // overwritten. Note that the SP slot sits at a negative offset, which
        // needs the unscaled `ldur` rather than `ldr`.
        ldr  x1,  [x29, #8]   // putting new PC in temp register
        ldur x2,  [x29, #-8]  // putting new SP in temp register
        ldr  x29, [x29]       // new frame pointer

        mov sp, x2
        br  x1
        "
                ),
                fiber_start = sym super::fiber_start,
                $(fiber_exit = sym $fiber_exit,)?
                trap_control_effect_discriminant = const (
                    wasmtime_environ::CONTROL_EFFECT_TRAP_DISCRIMINANT
                ),
            );
        }
    };
}

#[cfg(asan)]
define_wasmtime_continuation_start!(
    "
        // Keep the args pointer and fiber_start's result across the ASan exit
        // hook. Reserving 16 bytes preserves the call site stack alignment.
        str x2, [sp, #-16]!
    ",
    "
        str w0, [sp, #8]

        // This begins ASan's terminal stack switch handshake.
        ldr x0, [sp]
        bl {fiber_exit}
        ldr w0, [sp, #8]
        add sp, sp, #16
    ",
    crate::vm::stack_switching::asan::fiber_exit
);

#[cfg(not(asan))]
define_wasmtime_continuation_start!("", "");

#[test]
fn test_control_effect_payloads() {
    // These assumptions are baked into `wasmtime_continuation_start`.
    assert_eq!(wasmtime_environ::CONTROL_EFFECT_RETURN_DISCRIMINANT, 0);
}
