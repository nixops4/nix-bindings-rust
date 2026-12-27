//! Workarounds for bugs in old Nix versions. Remove a workaround when we no
//! longer support the versions that need it.

/// Corrects the `EvalState *` that Nix < 2.34.1 passes to primop callbacks
/// (<https://github.com/NixOS/nix/pull/15383>).
///
/// Those versions pass a pointer to the C++ `nix::EvalState`, cast to the C
/// API's `EvalState`, which is a different struct that contains or references
/// it. Any use of that pointer is undefined behavior.
/// The definition of the C API's struct is not public and differs between
/// versions, so we find out which pointer Nix passes for each `EvalState`, and use
/// it to look up the `EvalState`.
///
/// The fix could be backported to any version, so we also find out whether Nix
/// has it. A Nix with the fix passes a temporary `EvalState`. It is correct as it
/// is, but its address can differ between calls.
#[cfg(not(nix_at_least = "2.34.1"))]
pub(crate) mod callback_state {
    use crate::eval_state::EvalState;
    use crate::primop::PrimOp;
    use anyhow::Result;
    use nix_bindings_expr_sys as raw;
    use nix_bindings_util::check_call;
    use nix_bindings_util::context::Context;
    use nix_bindings_util_sys as raw_util;
    use std::cell::Cell;
    use std::collections::HashMap;
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};
    use std::sync::{LazyLock, OnceLock, RwLock};

    /// Maps the address that callbacks receive to that of the C API's `EvalState`.
    static STATES: LazyLock<RwLock<HashMap<usize, usize>>> = LazyLock::new(RwLock::default);

    /// Whether Nix passes the C API's `EvalState`. Set by [`register`].
    static NIX_HAS_FIX: OnceLock<bool> = OnceLock::new();

    /// The `user_data` of [`probe_callback`], which calls itself once.
    struct Probe {
        eval_state: *mut raw::EvalState,
        function: Cell<*mut raw::Value>,
        arg: *mut raw::Value,
        inner_result: *mut raw::Value,
        /// The pointer that the outer call receives
        outer: Cell<*mut raw::EvalState>,
        /// The pointer that the inner call receives
        inner: Cell<*mut raw::EvalState>,
    }

    /// Calls a primop in `eval_state` to find out whether Nix has the fix, and stores
    /// the answer in [`NIX_HAS_FIX`]. Without the fix, also records in [`STATES`] which
    /// pointer the callbacks receive.
    pub(crate) fn register(eval_state: &mut EvalState) -> Result<()> {
        let arg = eval_state.new_value_int(0)?;
        let inner_result = eval_state.new_value_uninitialized()?;
        // `probe_callback` runs only during `call`, so it can borrow this.
        let probe = Probe {
            eval_state: unsafe { eval_state.raw_ptr() },
            function: Cell::new(null_mut()),
            arg: unsafe { arg.raw_ptr() },
            inner_result: unsafe { inner_result.raw_ptr() },
            outer: Cell::new(null_mut()),
            inner: Cell::new(null_mut()),
        };
        let mut args = [c"x".as_ptr(), null()];
        let mut ctx = Context::new();
        // Not `PrimOp::new`, because its adapter looks up the entry that this function adds.
        let op = unsafe {
            check_call!(raw::alloc_primop(
                &mut ctx,
                Some(probe_callback),
                1,
                c"nix-bindings-rust-probe".as_ptr(),
                args.as_mut_ptr(),
                c"".as_ptr(),
                &probe as *const Probe as *mut c_void
            ))?
        };
        let f = PrimOp { ptr: op }.to_value(eval_state)?;
        probe.function.set(unsafe { f.raw_ptr() });
        eval_state.call(f, arg.clone())?;

        // The inner call runs during the outer one. If Nix passes temporaries, both
        // exist at that time, so their addresses differ.
        let has_fix = probe.outer != probe.inner;
        // Fails if an earlier `EvalState` set it. That value is the same, because both
        // use the same Nix library.
        let _ = NIX_HAS_FIX.set(has_fix);
        if !has_fix {
            STATES
                .write()
                .unwrap()
                .insert(probe.outer.get() as usize, probe.eval_state as usize);
        }
        Ok(())
    }

    /// Call before freeing `eval_state`, because its addresses can be reused.
    pub(crate) fn unregister(eval_state: *mut raw::EvalState) {
        STATES
            .write()
            .unwrap()
            .retain(|_, correct| *correct != eval_state as usize);
    }

    unsafe extern "C" fn probe_callback(
        user_data: *mut c_void,
        context_out: *mut raw_util::c_context,
        state: *mut raw::EvalState,
        _args: *mut *mut raw::Value,
        ret: *mut raw::Value,
    ) {
        let probe = &*(user_data as *const Probe);
        if probe.outer.get().is_null() {
            probe.outer.set(state);
            let err = raw::value_call(
                context_out,
                probe.eval_state,
                probe.function.get(),
                probe.arg,
                probe.inner_result,
            );
            if err != raw_util::err_NIX_OK {
                return;
            }
        } else {
            probe.inner.set(state);
        }
        raw::init_int(context_out, ret, 0);
    }

    /// Returns `None` if this crate did not create the [`EvalState`], unless Nix is
    /// known to have the backported fix.
    pub(crate) fn correct_pointer(received: *mut raw::EvalState) -> Option<*mut raw::EvalState> {
        if nix_has_fix() == Some(true) {
            return Some(received);
        }
        STATES
            .read()
            .unwrap()
            .get(&(received as usize))
            .map(|correct| *correct as *mut raw::EvalState)
    }

    /// `None` until this crate has created an [`EvalState`].
    fn nix_has_fix() -> Option<bool> {
        NIX_HAS_FIX.get().copied()
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn unregister_removes_only_the_given_eval_state() {
            // Not addresses of real `EvalState`s, so other tests cannot add the same ones.
            STATES.write().unwrap().extend([(1, 2), (3, 4)]);
            unregister(2 as *mut raw::EvalState);
            let entries = [1, 3].map(|received| STATES.read().unwrap().get(&received).copied());
            unregister(4 as *mut raw::EvalState);
            assert_eq!(entries, [None, Some(4)]);
        }

        #[test]
        #[cfg(nix_at_least = "2.26")]
        fn primop_in_an_eval_state_that_we_did_not_create() {
            use crate::eval_state::{gc_register_my_thread, EvalStateBuilder};
            use crate::primop::PrimOpMeta;
            use nix_bindings_store::store::Store;
            use std::ptr::NonNull;

            let _guard = gc_register_my_thread().unwrap();
            // Creating it finds out whether Nix has the fix.
            let _ours = EvalState::new(Store::open(None, []).unwrap(), []).unwrap();
            let builder = EvalStateBuilder::new(Store::open(None, []).unwrap()).unwrap();
            let mut ctx = Context::new();
            let foreign =
                unsafe { check_call!(raw::eval_state_build(&mut ctx, builder.raw_ptr())) }.unwrap();
            {
                let mut es =
                    unsafe { EvalState::from_raw_borrowed(NonNull::new(foreign).unwrap()) };
                let primop = PrimOp::new(
                    PrimOpMeta {
                        name: c"testFunction",
                        args: [c"a"],
                        doc: c"test function",
                    },
                    Box::new(|_es, [a]| Ok(a.clone())),
                )
                .unwrap();
                let f = primop.to_value(&mut es).unwrap();
                let a = es.new_value_int(2).unwrap();
                let result = es.call(f, a);
                if nix_has_fix().unwrap() {
                    assert_eq!(es.require_int(&result.unwrap()).unwrap(), 2);
                } else {
                    assert_eq!(
                        result.err().unwrap().to_string(),
                        "\u{1b}[31;1merror:\u{1b}[0m\n       … while calling the '\u{1b}[35;1mtestFunction\u{1b}[0m' builtin\n\n       \u{1b}[31;1merror:\u{1b}[0m Error from custom function: \u{1b}[35;1mnix-bindings-expr: with Nix < 2.34.1, primops only work in an EvalState created by nix-bindings-expr\u{1b}[0m"
                    );
                }
            }
            unsafe { raw::state_free(foreign) };
        }
    }
}
