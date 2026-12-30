use crate::isa::aarch64::inst::regs;
use crate::machinst::Reg;

/// The `stack_switch` instruction loads information about the stack to switch
/// to and stores information about the current stack by receiving pointers to
/// memory laid out as in the struct `ControlContext` below.
///
/// ```
/// #[repr(C)]
/// pub struct ControlContext {
///     pub stack_pointer: *mut u8,
///     pub frame_pointer: *mut u8,
///     pub instruction_pointer: *mut u8,
/// }
/// ```
///
/// This layout is identical to the one used by the x64 backend, and is
/// deliberately chosen to make frame pointer walking possible: putting the
/// frame pointer next to the corresponding IP means a `ControlContext` can sit
/// in a frame pointer chain. On aarch64 that falls out particularly neatly,
/// since the ordinary frame record is `[x29] = parent FP`, `[x29, #8] = parent
/// LR`, matching `frame_pointer_offset` and `ip_offset` below.
///
/// We never actually interact with values of that type in Cranelift, but are
/// only interested in its layout for the purposes of generating code.
pub struct ControlContextLayout {
    pub stack_pointer_offset: usize,
    pub frame_pointer_offset: usize,
    pub ip_offset: usize,
}

pub fn control_context_layout() -> ControlContextLayout {
    ControlContextLayout {
        stack_pointer_offset: 0,
        frame_pointer_offset: 8,
        ip_offset: 16,
    }
}

/// The register used for handing over the payload when switching stacks.
///
/// We must use a fixed register for sending and receiving the payload: When
/// switching from one stack to another using two matching `stack_switch`
/// instructions, they must agree on the register where the payload is, similar
/// to a calling convention. The same holds when `stack_switch`-ing to a newly
/// initialized stack, where the entry trampoline must know which register the
/// payload is in.
///
/// We use `x0`, the first argument register under AAPCS64, mirroring the x64
/// backend's choice of `rdi`.
pub fn payload_register() -> Reg {
    regs::xreg(0)
}
