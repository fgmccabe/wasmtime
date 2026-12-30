//! Lowering for the reified-fibers instructions.
//!
//! A fiber is represented by a `VMContRef`: its fields are exactly what a fiber
//! needs (state and resume-parent link in `common_stack_information`, the
//! stack, the entry `func_ref` held inside that stack, and `args`/`values` for
//! the payloads), and continuations are already store-owned allocations that
//! live for the store's lifetime, which is what makes a fiber reference a
//! stable, reusable, non-GC-managed pointer. See
//! `docs/reified-fibers-design.md` sec. 8.
//!
//! So a fiber reference is a bare `*mut VMContRef`, one pointer wide, with no
//! fat pointer and no revision check: fibers are reusable by design, and the
//! revision counter exists only for one-shot checking.
//!
//! Two fields of `VMContRef` go unused by fibers: `revision`, and the
//! `handlers`/`first_switch_handler_index` of its stack information, since
//! `fiber.resume` installs no tag handlers.
//!
//! `last_ancestor` carries a different meaning here than it does for
//! continuations, because the two mechanisms detach a chain at opposite ends.
//! `suspend` detaches at the far end of the chain and hands back the *head*,
//! so a continuation records the far end. `fiber.suspend $f` detaches at `$f`,
//! which the explainer allows to be an ancestor of the running fiber, and `$f`
//! is what you resume afterwards -- so `$f` is both the far end and the handle,
//! and what it needs to record is the other end. For a fiber, therefore:
//!
//!   `last_ancestor` is the **head** of the suspended chain, i.e. the
//!   innermost fiber, the one that resumes when this fiber is resumed.
//!
//! The two degenerate cases agree with `cont_new`'s initialization of the
//! field to the continuation itself: a fresh fiber is its own chain head, and
//! so is a fiber that suspended itself.

use super::control_effect::ControlEffect;
use super::instructions::{
    emit_stack_switch, stack_switching_helpers as helpers, types_need_gc_ref_markers,
    vmcontref_store_payloads, vmctx_load_stack_chain, vmctx_store_stack_chain,
};
use crate::func_environ::gc;
use crate::translate::set_block_params;
use crate::trap::TranslateTrap;
use cranelift_codegen::ir::condcodes::*;
use cranelift_codegen::ir::types::*;
use cranelift_codegen::ir::{self, BlockArg, InstBuilder};
use cranelift_frontend::FunctionBuilder;
use wasmtime_environ::{FuncIndex, TagIndex, WasmResult, WasmValType};

/// How `fiber.resume` and `fiber.resume_throw` deliver control to the fiber.
#[derive(Clone, Copy)]
pub(crate) enum ResumeKind<'a> {
    /// `fiber.resume`: hand the fiber the resume arguments.
    Values(&'a [ir::Value]),
    /// `fiber.resume_throw`: raise a tag at the fiber's suspension point.
    Throw {
        tag_index: TagIndex,
        args: &'a [ir::Value],
    },
}

/// Traps unless the fiber is one that `fiber.resume` can resume.
///
/// Two conditions. First the state: a fiber may be resumed while `Fresh` (it
/// has never run) or `Suspended` (it suspended and is waiting). Resuming one
/// that is `Running` or a `Parent` would re-enter a live stack, and one that
/// has `Returned` or `Trapped` is finished. These are V8's
/// `kCreated`/`kSuspended` versus `kRunning`/`kMoribund`.
///
/// Second, the fiber has to be the *handle* of its suspended chain rather than
/// some fiber inside it. `fiber.suspend` marks both ends of the chain
/// `Suspended` -- the target because it is the handle, and the head because it
/// genuinely stopped running -- so the state alone does not distinguish them
/// when the target was an ancestor. A detached handle is exactly a fiber whose
/// parent link is null: `cont_new` leaves a fresh fiber's null, and
/// `fiber.suspend` nulls its target's, while the head of a deeper chain keeps
/// its link to its own resumer. Without this check, resuming such a head
/// overwrites that link and corrupts the chain, which segfaults rather than
/// trapping.
fn trap_if_not_resumable<'a>(
    env: &mut crate::func_environ::FuncEnvironment<'a>,
    builder: &mut FunctionBuilder,
    csi: &helpers::VMCommonStackInformation,
) {
    let state = csi.load_state(env, builder);
    let is_fresh = builder.ins().icmp_imm_u(
        IntCC::Equal,
        state,
        i64::from(wasmtime_environ::STACK_STATE_FRESH_DISCRIMINANT),
    );
    let is_suspended = builder.ins().icmp_imm_u(
        IntCC::Equal,
        state,
        i64::from(wasmtime_environ::STACK_STATE_SUSPENDED_DISCRIMINANT),
    );
    let right_state = builder.ins().bor(is_fresh, is_suspended);

    let parent = csi.get_parent(env, builder);
    let detached = builder.ins().icmp_imm_u(IntCC::Equal, parent, 0);

    let resumable = builder.ins().band(right_state, detached);
    env.trapz(builder, resumable, crate::TRAP_FIBER_NOT_RESUMABLE);
}

/// Searches the chain of active stacks from `start` upwards for `target_fiber`.
///
/// Unlike `suspend`, which resolves its target from a tag's handler list,
/// `fiber.suspend` names the fiber to suspend directly, so this walks the
/// chain comparing addresses. A `VMCommonStackInformation` sits at offset zero
/// of its `VMContRef`, so a fiber reference and its stack information are the
/// same address and compare equal.
///
/// The operand names the fiber *being suspended*, not the one to switch to:
/// the entry function receives its own fiber as its first parameter precisely
/// so that it can suspend itself, which is what the benchmark's hot loop does.
/// Naming an ancestor instead suspends that fiber and everything it resumed.
/// Either way control goes to the named fiber's resumer.
///
/// Traps if `target_fiber` is neither the running stack nor one of its
/// ancestors.
///
/// In pseudo-code:
///
/// current = start
/// loop {
///   let Some(parent) = current.parent else { break };
///   if current == target_fiber {
///     goto on_match(current, parent)
///   }
///   current = parent
/// }
/// trap(fiber_not_an_ancestor)
///
/// Returns the stack information of `target_fiber`'s resumer, read here
/// because the caller detaches the chain at `target_fiber` and so destroys the
/// link. Suspending the running fiber is the first comparison, so that case
/// leaves the loop immediately.
fn search_ancestor_fiber<'a>(
    env: &mut crate::func_environ::FuncEnvironment<'a>,
    builder: &mut FunctionBuilder,
    start: ir::Value,
    target_fiber: ir::Value,
) -> helpers::VMCommonStackInformation {
    let handle_link = builder.create_block();
    let compare = builder.create_block();
    let on_match = builder.create_block();
    let on_no_match = builder.create_block();

    builder.ins().jump(handle_link, &[BlockArg::Value(start)]);

    builder.append_block_param(handle_link, env.pointer_type());
    builder.switch_to_block(handle_link);
    let current = builder.block_params(handle_link)[0];
    let current_csi = helpers::VMCommonStackInformation { address: current };
    // A stack with no parent is the bottom of the chain. The initial stack is
    // not a fiber, so reaching it means the target was not in the chain.
    let parent = current_csi.get_parent(env, builder);
    builder.ins().brif(parent, compare, &[], on_no_match, &[]);

    {
        builder.switch_to_block(compare);
        let found = builder.ins().icmp(IntCC::Equal, current, target_fiber);
        builder.ins().brif(
            found,
            on_match,
            &[],
            handle_link,
            &[BlockArg::Value(parent)],
        );
    }

    {
        builder.switch_to_block(on_no_match);
        builder.set_cold_block(on_no_match);
        env.trap(builder, crate::TRAP_FIBER_NOT_AN_ANCESTOR);
    }

    builder.seal_block(handle_link);
    builder.seal_block(compare);
    builder.seal_block(on_match);
    builder.seal_block(on_no_match);

    builder.switch_to_block(on_match);

    // `parent` is defined in `handle_link`, which dominates `on_match`.
    helpers::VMCommonStackInformation { address: parent }
}

/// Lowers `fiber.new $F $func`.
///
/// The entry function's type is `[(ref $F) tp* t1*] -> [t2*]`: it receives the
/// fiber itself, then the prefix arguments captured here, then the resume
/// arguments supplied by the first `fiber.resume`. Those are exactly the
/// contents of the `args` payload buffer, filled in two steps, so this is
/// `cont.new` followed by what `cont.bind` does.
pub(crate) fn translate_fiber_new<'a>(
    env: &mut crate::func_environ::FuncEnvironment<'a>,
    builder: &mut FunctionBuilder,
    func_index: FuncIndex,
    fiber_ref_type: WasmValType,
    prefix_args: &[ir::Value],
    prefix_arg_types: &[WasmValType],
    entry_param_types: &[WasmValType],
    return_types: &[WasmValType],
) -> WasmResult<ir::Value> {
    debug_assert_eq!(prefix_args.len(), prefix_arg_types.len());

    // `fiber.new` names its entry function by index rather than taking a
    // `funcref` operand, so unlike `cont.new` there is nothing to null-check.
    let func = env.translate_ref_func(builder.cursor(), func_index)?;

    let nargs = builder
        .ins()
        .iconst(I32, i64::try_from(entry_param_types.len()).unwrap());
    let nreturns = builder
        .ins()
        .iconst(I32, i64::try_from(return_types.len()).unwrap());

    // The GC-reference markers for the `args` buffer are allocated once, here,
    // but written in two steps: the prefix arguments below and the resume
    // arguments at the first `fiber.resume`. So this flag has to cover every
    // entry parameter, not just the prefix. The marker buffer is zeroed on
    // allocation and zero means "not a GC reference", so a slot whose marker is
    // never written is correctly treated as opaque. The leading fiber
    // reference is not a GC reference either (see stage 2).
    let gc_refs = builder.ins().iconst(
        I32,
        i64::from(u8::from(types_need_gc_ref_markers(entry_param_types))),
    );

    let cont_new_func = env.builtin_functions.cont_new(&mut builder.func);
    let vmctx = env.vmctx_val(&mut builder.cursor());
    let call_inst = env.call_builtin(
        builder,
        cont_new_func,
        &[vmctx, func, nargs, nreturns, gc_refs],
    );
    let fiberref = *builder.func.dfg.inst_results(call_inst).first().unwrap();

    // Store `[fiberref, tp*]`. The fiber is `Fresh`, so these land in `args`,
    // ahead of the resume arguments the first `fiber.resume` appends.
    let mut values = Vec::with_capacity(1 + prefix_args.len());
    values.push(fiberref);
    values.extend_from_slice(prefix_args);
    let mut types = Vec::with_capacity(1 + prefix_arg_types.len());
    types.push(fiber_ref_type);
    types.extend_from_slice(prefix_arg_types);
    vmcontref_store_payloads(env, builder, &values, &types, fiberref);

    Ok(fiberref)
}

/// Lowers `fiber.resume $F $depth` and `fiber.resume_throw $F $tag $depth`.
///
/// This is `resume`'s shape without its tag dispatch. A fiber carries no
/// handler list, so the suspend path has a single static target -- the block
/// named by `$depth` -- in place of `resume`'s jump table, and there is no
/// revision check because a fiber reference is not one-shot.
///
///        previous block
///              |
///        resume_block
///       /      |      \
///      /       |       \
/// return    suspend    trap
///  block     block     block
///              |
///        `$depth`'s block
pub(crate) fn translate_fiber_resume<'a>(
    env: &mut crate::func_environ::FuncEnvironment<'a>,
    builder: &mut FunctionBuilder,
    fiberref: ir::Value,
    resume_kind: ResumeKind<'_>,
    resume_arg_types: &[WasmValType],
    result_types: &[WasmValType],
    suspend_target: ir::Block,
) -> WasmResult<Vec<ir::Value>> {
    let resume_block = builder.create_block();
    let return_block = builder.create_block();
    let suspend_block = builder.create_block();
    let trap_block = builder.create_block();
    let nonreturn_block = builder.create_block();
    let unexpected_block = builder.create_block();
    let throw_blocks = match resume_kind {
        ResumeKind::Throw { .. } => Some((builder.create_block(), builder.create_block())),
        ResumeKind::Values(_) => None,
    };

    let vmctx = env.vmctx_val(&mut builder.cursor());

    builder.ins().jump(resume_block, &[]);

    let (vm_runtime_limits_ptr, parent_csi, yielding_fiberref) = {
        builder.switch_to_block(resume_block);
        builder.seal_block(resume_block);

        // The typing rules for `fiber.resume` allow a null reference.
        env.trapz(builder, fiberref, crate::TRAP_NULL_REFERENCE);

        let vmfiber = helpers::VMContRef::new(fiberref);
        let fiber_csi = vmfiber.common_stack_information(env);
        trap_if_not_resumable(env, builder, &fiber_csi);

        // The fiber that actually starts running is the head of this fiber's
        // suspended chain: itself, unless a descendant suspended it by naming
        // it as an ancestor. The payloads belong to the head, because the head
        // is the fiber whose `fiber.suspend` -- or whose entry function --
        // reads them.
        let head = helpers::VMContRef::new(vmfiber.get_last_ancestor(env, builder));
        let head_csi = head.common_stack_information(env);

        match resume_kind {
            ResumeKind::Values(resume_args) => {
                debug_assert_eq!(resume_args.len(), resume_arg_types.len());
                if resume_args.len() > 0 {
                    // A `Fresh` fiber has not consumed its entry parameters
                    // yet, so these append to `args` after the fiber reference
                    // and prefix arguments. A `Suspended` one takes them
                    // through `values`, where its `fiber.suspend` reads them.
                    // `vmcontref_store_payloads` picks the buffer by state.
                    vmcontref_store_payloads(
                        env,
                        builder,
                        resume_args,
                        resume_arg_types,
                        head.address,
                    );
                }
            }
            ResumeKind::Throw { tag_index, args } => {
                // Materializing the exception can allocate and fail, so do it
                // after the fiber has been validated.
                let exnref = gc::translate_exn_new(env, builder, tag_index, args)?;
                let was_invoked = head_csi.was_invoked(env, builder);

                let (invoked_throw_block, fresh_throw_block) = throw_blocks.unwrap();
                builder.ins().brif(
                    was_invoked,
                    invoked_throw_block,
                    &[],
                    fresh_throw_block,
                    &[],
                );

                // A fresh fiber has not entered its entry function, so there is
                // no suspension point inside it to raise the tag at. Throwing
                // into it terminates it without running any of its body, and
                // the exception surfaces here instead.
                builder.switch_to_block(fresh_throw_block);
                builder.seal_block(fresh_throw_block);
                builder.set_cold_block(fresh_throw_block);
                head_csi.set_state_trapped(env, builder);
                head.args(env, builder).clear(env, builder, true);
                head.values(env, builder).clear(env, builder, true);
                gc::translate_exn_throw_ref(env, builder, exnref)?;

                builder.switch_to_block(invoked_throw_block);
                builder.seal_block(invoked_throw_block);
                let values = head.values(env, builder);
                values.store_data_entries(env, builder, &[exnref]);
            }
        }

        // Splice the chain on. This fiber is the chain's outermost member --
        // `fiber.suspend` detaches at its target -- so it is the one whose
        // parent link is reattached here.
        let original_stack_chain = vmctx_load_stack_chain(env, builder, vmctx);
        fiber_csi.set_parent(env, builder, original_stack_chain);

        // The chain is attached again, so there is no suspended chain to
        // record.
        let zero = builder.ins().iconst(env.pointer_type(), 0);
        vmfiber.set_last_ancestor(env, builder, zero);

        vmctx_store_stack_chain(env, builder, vmctx, head.address);

        let parent_csi = helpers::VMCommonStackInformation {
            address: original_stack_chain,
        };
        // Order matters: at depth zero these are the same object, and
        // `Running` has to be the state that survives.
        fiber_csi.set_state_parent(env, builder);
        head_csi.set_state_running(env, builder);
        parent_csi.set_state_parent(env, builder);

        let vm_runtime_limits_ptr = env
            .alias_regions
            .vmctx()
            .store_context()
            .load(&mut builder.cursor(), vmctx);
        parent_csi.load_limits_from_vmcontext(env, builder, vm_runtime_limits_ptr, true);
        // The head's limits are the ones its own suspension saved.
        head_csi.write_limits_to_vmcontext(env, builder, vm_runtime_limits_ptr);

        // No handler list is installed: a fiber handles no tags. A stack's
        // handler list is owned by whichever `resume` made it a parent, and
        // every `resume` clears it again below, so it is already empty here.
        // A `suspend` to a tag from inside the fiber therefore walks straight
        // past this stack, as it should -- `fiber.resume` handles no tags.

        let resume_payload = match resume_kind {
            ResumeKind::Values(_) => ControlEffect::encode_resume(builder),
            ResumeKind::Throw { .. } => ControlEffect::encode_resume_throw(builder),
        }
        .to_u64();

        // The control context lives in this fiber's own stack: a suspension
        // that named it stored the head's registers there, and `cont_new`
        // prepared it for a fresh one.
        let fiber_stack = vmfiber.get_fiber_stack(env, builder);
        let control_context_ptr = fiber_stack.load_control_context(env, builder);

        let result = emit_stack_switch(
            env,
            builder,
            control_context_ptr,
            control_context_ptr,
            resume_payload,
            parent_csi.address,
            fiber_csi.address,
        );

        // Whatever switched back may not be the fiber we resumed: it may have
        // resumed others in turn. If it suspended, its chain is already
        // detached.
        let yielding_fiberref = vmctx_load_stack_chain(env, builder, vmctx);

        vmctx_store_stack_chain(env, builder, vmctx, original_stack_chain);
        parent_csi.set_state_running(env, builder);

        // Restore the invariant relied on above.
        let handler_list = parent_csi.get_handler_list(env, builder);
        handler_list.clear(env, builder, true);
        parent_csi.set_first_switch_handler_index(env, builder, zero);

        // An ordinary return is encoded as zero, so it costs a single branch.
        let result = ControlEffect::from_u64(result);
        builder
            .ins()
            .brif(result.to_u64(), nonreturn_block, &[], return_block, &[]);

        builder.switch_to_block(nonreturn_block);
        builder.seal_block(nonreturn_block);
        let is_trap = result.is_trap(builder);
        let not_trap_block = builder.create_block();
        builder
            .ins()
            .brif(is_trap, trap_block, &[], not_trap_block, &[]);

        builder.switch_to_block(not_trap_block);
        builder.seal_block(not_trap_block);
        let is_fiber_suspend = result.is_fiber_suspend(builder);
        builder
            .ins()
            .brif(is_fiber_suspend, suspend_block, &[], unexpected_block, &[]);

        (vm_runtime_limits_ptr, parent_csi, yielding_fiberref)
    };

    // Only `Return`, `Trap` and `FiberSuspend` can arrive at a `fiber.resume`:
    // a `suspend` to a tag resolves through handler lists, which a fiber never
    // joins, and a `switch` needs a tag too. Anything else means the two
    // mechanisms have been wired together wrongly, so fail loudly rather than
    // treating the payload as a suspension.
    {
        builder.switch_to_block(unexpected_block);
        builder.seal_block(unexpected_block);
        builder.set_cold_block(unexpected_block);
        env.trap(builder, crate::TRAP_UNREACHABLE);
    }

    // A trap in the fiber terminates it. The resumer cannot catch it, so
    // restore this stack's entry handler and retrap here, which propagates the
    // terminal effect out to the nearest host frame.
    {
        builder.switch_to_block(trap_block);
        builder.seal_block(trap_block);
        builder.set_cold_block(trap_block);

        let trapped_fiber = helpers::VMContRef::new(yielding_fiberref);
        trapped_fiber
            .common_stack_information(env)
            .set_state_trapped(env, builder);

        parent_csi.write_limits_to_vmcontext(env, builder, vm_runtime_limits_ptr);

        trapped_fiber.args(env, builder).clear(env, builder, true);
        trapped_fiber.values(env, builder).clear(env, builder, true);

        gc::translate_raise(env, builder)?;
    }

    // The fiber suspended to us. Its payload types are the fiber's result
    // types -- `fiber.suspend` and an ordinary return carry the same `t2*`
    // (design sec. 3.1) -- so both paths out of here produce the same values,
    // one to `$depth`'s block and one as this instruction's results.
    {
        builder.switch_to_block(suspend_block);
        builder.seal_block(suspend_block);
        env.on_catch_block_entry(builder);

        let suspended_fiber = helpers::VMContRef::new(yielding_fiberref);
        let suspended_csi = suspended_fiber.common_stack_information(env);

        // The suspend site has already marked it `Suspended`, set its
        // `last_ancestor` and detached the chain there.
        suspended_csi.load_limits_from_vmcontext(env, builder, vm_runtime_limits_ptr, false);
        parent_csi.write_limits_to_vmcontext(env, builder, vm_runtime_limits_ptr);

        let values = suspended_fiber.values(env, builder);
        let suspend_args = values.load_data_entries(env, builder, result_types);
        values.clear(env, builder, false);

        set_block_params(env, builder, suspend_target, &suspend_args);
        builder.ins().jump(suspend_target, &[]);
    }

    // The fiber's entry function returned.
    {
        builder.switch_to_block(return_block);
        builder.seal_block(return_block);

        let returned_fiber = helpers::VMContRef::new(yielding_fiberref);

        parent_csi.write_limits_to_vmcontext(env, builder, vm_runtime_limits_ptr);
        returned_fiber
            .common_stack_information(env)
            .set_state_returned(env, builder);

        // Return values come back through `args`, as they do for `resume`.
        let payloads = returned_fiber.args(env, builder);
        let return_values = payloads.load_data_entries(env, builder, result_types);
        payloads.clear(env, builder, true);

        Ok(return_values)
    }
}

/// Lowers `fiber.suspend $F`.
///
/// `suspend` resolves its target from a tag's handler list; this one is handed
/// the fiber to suspend to, so it walks the resume-parent chain for that exact
/// fiber and suspends everything between it and the current stack.
pub(crate) fn translate_fiber_suspend<'a>(
    env: &mut crate::func_environ::FuncEnvironment<'a>,
    builder: &mut FunctionBuilder,
    fiberref: ir::Value,
    suspend_args: &[ir::Value],
    suspend_arg_types: &[WasmValType],
    resume_result_types: &[WasmValType],
) -> WasmResult<Vec<ir::Value>> {
    debug_assert_eq!(suspend_args.len(), suspend_arg_types.len());

    // The typing rules for `fiber.suspend` allow a null reference.
    env.trapz(builder, fiberref, crate::TRAP_NULL_REFERENCE);

    let vmctx = env.vmctx_val(&mut builder.cursor());
    let active_stack_chain = vmctx_load_stack_chain(env, builder, vmctx);

    let resumer_csi = search_ancestor_fiber(env, builder, active_stack_chain, fiberref);

    // The search found a parent, so the active stack is a fiber rather than the
    // initial stack and can be read as one. The chain being detached runs from
    // the active fiber (its head) down to the target, which the search just
    // confirmed is in the chain.
    let active_fiber = helpers::VMContRef::new(active_stack_chain);
    let target_fiber = helpers::VMContRef::new(fiberref);

    // Record the head on the target, since the target is the handle a later
    // `fiber.resume` uses. At depth zero these are the same fiber.
    target_fiber.set_last_ancestor(env, builder, active_stack_chain);

    // Room for the suspend payload and for what the next resume sends back,
    // including a possible exception reference from `fiber.resume_throw`.
    let values = active_fiber.values(env, builder);
    let required_capacity = u32::try_from(std::cmp::max(
        1,
        std::cmp::max(suspend_args.len(), resume_result_types.len()),
    ))
    .expect("Number of stack switching payloads should fit in u32");

    let needs_gc_ref_markers = types_need_gc_ref_markers(suspend_arg_types)
        || types_need_gc_ref_markers(resume_result_types);
    let existing_storage = env.stack_switching.values_storage;
    env.stack_switching.values_storage = Some(values.prepare_stack_storage(
        env,
        builder,
        required_capacity,
        suspend_arg_types,
        needs_gc_ref_markers,
        existing_storage,
    ));

    if suspend_args.len() > 0 {
        values.store_data_entries(env, builder, suspend_args);
    }

    // Both ends of the detached chain are suspended: the head because it has
    // stopped running, and the target because it is what gets resumed and so
    // must pass `fiber.resume`'s state check. Fibers strictly between them
    // stay `Parent`, which means resuming one of those traps instead of
    // corrupting the chain -- see `docs/reified-fibers-design.md` sec. 8.1.
    active_fiber
        .common_stack_information(env)
        .set_state_suspended(env, builder);
    let target_csi = target_fiber.common_stack_information(env);
    target_csi.set_state_suspended(env, builder);
    let null = builder.ins().iconst(env.pointer_type(), 0);
    target_csi.set_parent(env, builder, null);

    let suspend_payload = ControlEffect::encode_fiber_suspend(builder).to_u64();

    // Switch through the control context in the target's stack, which is the
    // one `fiber.resume` will load from.
    let fiber_stack = target_fiber.get_fiber_stack(env, builder);
    let control_context_ptr = fiber_stack.load_control_context(env, builder);

    let result = emit_stack_switch(
        env,
        builder,
        control_context_ptr,
        control_context_ptr,
        suspend_payload,
        target_csi.address,
        resumer_csi.address,
    );

    // An ordinary `fiber.resume` sends back the resume arguments;
    // `fiber.resume_throw` sends an exception to raise here.
    let return_values = super::instructions::load_resume_values_or_throw(
        env,
        builder,
        ControlEffect::from_u64(result),
        active_fiber,
        resume_result_types,
    );

    if needs_gc_ref_markers {
        let zero = builder.ins().iconst(env.pointer_type(), 0);
        values.set_gc_ref_data(env, builder, zero);
    }

    return_values
}
