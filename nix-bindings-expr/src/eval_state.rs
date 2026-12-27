//! # Nix Expression Evaluation
//!
//! This module provides the core [`EvalState`] type for evaluating Nix expressions
//! and extracting typed values from the results.
//!
//! ## Overview
//!
//! The [`EvalState`] manages the evaluation context for Nix expressions, including:
//! - Expression parsing and evaluation with [`eval_from_string`](EvalState::eval_from_string)
//! - Type-safe value extraction with [`require_*`](EvalState#implementations) methods
//! - Memory management and garbage collection integration
//! - Store integration for derivations and store paths
//! - Custom function creation with [`PrimOp`](crate::primop::PrimOp) and [`new_value_thunk`](EvalState::new_value_thunk)
//!
//! ### Construction
//!
//! Create an [`EvalState`] using [`EvalState::new`] or [`EvalStateBuilder`] for advanced configuration:
//!
#![cfg_attr(nix_at_least = "2.26", doc = "```rust")]
#![cfg_attr(not(nix_at_least = "2.26"), doc = "```rust,ignore")]
//! # use nix_bindings_expr::eval_state::{EvalState, EvalStateBuilder, test_init, gc_register_my_thread};
//! # use nix_bindings_store::store::Store;
//! # use std::collections::HashMap;
//! # fn example() -> anyhow::Result<()> {
//! # test_init(); let guard = gc_register_my_thread()?;
//! let store = Store::open(None, HashMap::new())?;
//!
//! // Simple creation
//! let mut es = EvalState::new(store.clone(), [])?;
//!
//! // With custom lookup paths
//! let mut es = EvalStateBuilder::new(store)?
//!     .lookup_path(["nixpkgs=/path/to/nixpkgs"])?
//!     .build()?;
//! # drop(guard);
//! # Ok(())
//! # }
//! ```
//!
//! ## Value Extraction
//!
//! All `require_*` methods perform these steps:
//! 1. **Evaluation**: Force evaluation of thunks as needed
//! 2. **Type checking**: Verify the value matches the expected type
//! 3. **Extraction**: Return the typed Rust value or an error
//!
//! Methods with `_strict` in their name also evaluate their return values before returning them.
//!
//! ### Evaluation Strictness
//!
//! - **Lazy methods** (e.g., [`require_list_size`](EvalState::require_list_size)):
//!   Evaluate only the structure needed
//! - **Strict methods** (e.g., [`require_list_strict`](EvalState::require_list_strict)):
//!   Force full evaluation of all contained values
//! - **Selecting methods** (e.g., [`require_list_select_idx`](EvalState::require_list_select_idx) (Nix >= 2.32) and [`require_list_select_idx_strict`](EvalState::require_list_select_idx_strict)):
//!   Evaluate the container; with `_strict`, also the accessed element
//!
//! ## Laziness and Strictness
//!
//! The terms "lazy" and "strict" in this API refer to Nix's [Weak Head Normal Form (WHNF)](https://nix.dev/manual/nix/latest/language/evaluation.html#values)
//! evaluation model, not the kind of deep strictness that is exercised by functions such as `builtins.toJSON` or `builtins.deepSeq`.
//!
//! - **WHNF evaluation**: Values are evaluated just enough to determine their type and basic structure
//! - **Deep evaluation**: All nested values are recursively forced (like `builtins.deepSeq`)
//!
//! For example, a list in WHNF has its length determined but individual elements may remain unevaluated thunks.
//! Methods marked as "strict" in this API force WHNF evaluation of their results, but do not perform deep evaluation
//! of arbitrarily nested structures unless explicitly documented otherwise.
//!
//! ### Thread Safety and Memory Management
//!
//! Before using [`EvalState`] in a thread, register it with the (process memory) garbage collector:
//!
//! ```rust,no_run
//! # use nix_bindings_expr::eval_state::{init, gc_register_my_thread, test_init};
//! # fn example() -> anyhow::Result<()> {
//! # test_init(); // Use test_init() in tests
//! init()?; // Initialize Nix library
//! let guard = gc_register_my_thread()?; // Register thread with GC
//! // Now safe to use EvalState in this thread
//! drop(guard);
//! # Ok(())
//! # }
//! ```
//!
//! ## Error Handling
//!
//! Evaluation methods return [`Result`] types. Common error scenarios include:
//! - **Type mismatches**: Expected type doesn't match actual value type
//! - **Evaluation errors**: Nix expressions that throw or have undefined behavior
//! - **Bounds errors**: Out-of-range access for indexed operations
//!
//! ## Examples
//!
//! ```rust
//! use nix_bindings_expr::eval_state::{EvalState, test_init, gc_register_my_thread};
//! use nix_bindings_store::store::Store;
//! use std::collections::HashMap;
//!
//! # fn main() -> anyhow::Result<()> {
//! test_init(); // init() in non-test code
//! let guard = gc_register_my_thread()?;
//!
//! let store = Store::open(None, HashMap::new())?;
//! let mut es = EvalState::new(store, [])?;
//!
//! // Evaluate a list expression
//! let list_value = es.eval_from_string("[1 2 3]", "<example>")?;
//!
//! // Check the size (lazy - doesn't evaluate elements)
//! let size = es.require_list_size(&list_value)?;
//! println!("List has {} elements", size);
//!
//! // Access specific elements (evaluates only accessed elements)
//! if let Some(first) = es.require_list_select_idx_strict(&list_value, 0)? {
//!     let value = es.require_int(&first)?;
//!     println!("First element: {}", value);
//! }
//!
//! // Process all elements (evaluates all elements)
//! let all_elements: Vec<_> = es.require_list_strict(&list_value)?;
//! for element in all_elements {
//!     let value = es.require_int(&element)?;
//!     println!("Element: {}", value);
//! }
//!
//! drop(guard);
//! # Ok(())
//! # }
//! ```

use crate::primop;
use crate::value::{Int, Value, ValueType};
use anyhow::Context as _;
use anyhow::{bail, Result};
use cstr::cstr;
use nix_bindings_bdwgc_sys as gc;
use nix_bindings_expr_sys as raw;
use nix_bindings_store::path::StorePath;
use nix_bindings_store::store::Store;
use nix_bindings_store_sys as raw_store;
use nix_bindings_util::context::Context;
use nix_bindings_util::string_return::{
    callback_get_result_string, callback_get_result_string_data,
};
use nix_bindings_util::{check_call, check_call_opt_key, result_string_init};
use std::ffi::{c_char, CStr, CString, OsStr};
use std::iter::FromIterator;
use std::os::raw::c_uint;
use std::os::unix::ffi::OsStrExt as _;
use std::path::PathBuf;
use std::ptr::{null, null_mut, NonNull};
use std::sync::LazyLock;

pub mod unsorted;

static INIT: LazyLock<Result<()>> = LazyLock::new(|| unsafe {
    gc::GC_allow_register_threads();
    check_call!(raw::libexpr_init(&mut Context::new()))?;
    Ok(())
});

pub fn init() -> Result<()> {
    let x = INIT.as_ref();
    match x {
        Ok(_) => Ok(()),
        Err(e) => {
            // Couldn't just clone the error, so we have to print it here.
            Err(anyhow::format_err!("nix_bindings_expr::init error: {}", e))
        }
    }
}

fn lookup_path_to_c<'a>(path: impl IntoIterator<Item = &'a str>) -> Result<Vec<CString>> {
    path.into_iter()
        .map(|entry| {
            CString::new(entry).with_context(|| format!("lookup path {entry:?} contains null byte"))
        })
        .collect()
}

/// Returns a null-terminated array of pointers, which borrow from `strings`.
fn null_terminated(strings: &[CString]) -> Vec<*const c_char> {
    strings
        .iter()
        .map(|s| s.as_ptr())
        .chain(std::iter::once(null()))
        .collect()
}

/// A string value with its associated [store paths](https://nix.dev/manual/nix/stable/store/store-path.html).
///
/// Represents a Nix string with references to store paths.
pub struct RealisedString {
    /// The string content.
    pub s: String,
    /// Store paths referenced by the string.
    pub paths: Vec<StorePath>,
}

pub(crate) struct EvalStateRef {
    eval_state: NonNull<raw::EvalState>,
    /// When `true`, `Drop` calls `nix_state_free`.
    /// When `false`, the pointer is borrowed (e.g. from a primop callback's transient wrapper) and must not be freed.
    owned: bool,
}
impl EvalStateRef {
    /// Returns a raw pointer to the underlying EvalState.
    ///
    /// # Safety
    ///
    /// The caller must ensure that the pointer is not used beyond the lifetime of the underlying [raw::EvalState].
    unsafe fn as_ptr(&self) -> *mut raw::EvalState {
        self.eval_state.as_ptr()
    }
}
impl Drop for EvalStateRef {
    fn drop(&mut self) {
        if self.owned {
            #[cfg(not(nix_at_least = "2.34.1"))]
            crate::primop::compat::callback_state::unregister(self.eval_state.as_ptr());
            unsafe {
                raw::state_free(self.eval_state.as_ptr());
            }
        }
    }
}
/// Builder for configuring and creating an [`EvalState`].
///
/// Provides advanced configuration options for evaluation context setup.
/// Use [`EvalState::new`] for simple cases or this builder for custom configuration.
///
/// Requires Nix 2.26.0 or later.
///
/// # Examples
///
/// ```rust
/// # use nix_bindings_expr::eval_state::{EvalState, EvalStateBuilder, test_init, gc_register_my_thread};
/// # use nix_bindings_store::store::Store;
/// # use std::collections::HashMap;
/// # fn example() -> anyhow::Result<()> {
/// # test_init();
/// # let guard = gc_register_my_thread()?;
/// let store = Store::open(None, HashMap::new())?;
///
/// let mut es: EvalState = EvalStateBuilder::new(store)?
///     .lookup_path(["nixpkgs=/path/to/nixpkgs", "home-manager=/path/to/hm"])?
///     .build()?;
///
/// let value = es.eval_from_string("<nixpkgs>", /* path display: */ "in-memory")?;
/// # drop(guard);
/// # Ok(())
/// # }
/// ```
#[cfg(nix_at_least = "2.26")]
pub struct EvalStateBuilder {
    eval_state_builder: *mut raw::eval_state_builder,
    lookup_path: Vec<CString>,
    load_ambient_settings: bool,
    #[cfg(nix_at_least = "2.36.0pre")]
    settings: Vec<(CString, CString)>,
    store: Store,
}
#[cfg(nix_at_least = "2.26")]
impl Drop for EvalStateBuilder {
    fn drop(&mut self) {
        unsafe {
            raw::eval_state_builder_free(self.eval_state_builder);
        }
    }
}
#[cfg(nix_at_least = "2.26")]
impl EvalStateBuilder {
    /// Creates a new [`EvalStateBuilder`].
    pub fn new(store: Store) -> Result<EvalStateBuilder> {
        let mut context = Context::new();
        let eval_state_builder =
            unsafe { check_call!(raw::eval_state_builder_new(&mut context, store.raw_ptr())) }?;
        Ok(EvalStateBuilder {
            store,
            eval_state_builder,
            lookup_path: Vec::new(),
            load_ambient_settings: true,
            #[cfg(nix_at_least = "2.36.0pre")]
            settings: Vec::new(),
        })
    }
    /// Sets the [lookup path](https://nix.dev/manual/nix/latest/language/constructs/lookup-path.html) for Nix expression evaluation.
    pub fn lookup_path<'a>(mut self, path: impl IntoIterator<Item = &'a str>) -> Result<Self> {
        self.lookup_path = lookup_path_to_c(path)?;
        Ok(self)
    }
    /// Sets whether to load settings from the ambient environment.
    ///
    /// When enabled (default), calls `nix_eval_state_builder_load` to load settings
    /// from NIX_CONFIG and other environment variables. When disabled, only the
    /// explicitly configured settings are used.
    pub fn load_ambient_settings(mut self, load: bool) -> Self {
        self.load_ambient_settings = load;
        self
    }

    /// Sets a single evaluator setting (as documented in the Nix manual) on the builder.
    ///
    /// Like [`lookup_path`](Self::lookup_path), this is applied in [`build`](Self::build),
    /// after ambient settings are loaded (see [`load_ambient_settings`](Self::load_ambient_settings)).
    /// An explicitly set setting therefore always wins over a value from `nix.conf` or
    /// `NIX_CONFIG`, regardless of call order. An unknown setting name is reported as
    /// an error from `build`, not from this method.
    ///
    /// Requires Nix >= 2.36.0pre (`nix_eval_state_builder_set_setting`).
    #[cfg(nix_at_least = "2.36.0pre")]
    pub fn set_setting(mut self, key: &str, value: &str) -> Result<Self> {
        let key_c = CString::new(key).with_context(|| {
            format!("EvalStateBuilder::set_setting: key {key:?} contains null byte")
        })?;
        let value_c = CString::new(value).with_context(|| {
            format!("EvalStateBuilder::set_setting: value {value:?} contains null byte")
        })?;
        self.settings.push((key_c, value_c));
        Ok(self)
    }
    /// Builds the configured [`EvalState`].
    pub fn build(&self) -> Result<EvalState> {
        // Make sure the library is initialized
        init()?;

        let mut context = Context::new();

        // Load settings from global configuration (including readOnlyMode = false).
        // This is necessary for path coercion to work (adding files to the store).
        if self.load_ambient_settings {
            unsafe {
                check_call!(raw::eval_state_builder_load(
                    &mut context,
                    self.eval_state_builder
                ))?;
            }
        }

        // After ambient settings load, so that `EvalStateBuilder::set_setting` takes priority.
        #[cfg(nix_at_least = "2.36.0pre")]
        for (key, value) in &self.settings {
            unsafe {
                check_call!(raw::eval_state_builder_set_setting(
                    &mut context,
                    self.eval_state_builder,
                    key.as_ptr(),
                    value.as_ptr()
                ))?;
            }
        }

        let mut lookup_path = null_terminated(&self.lookup_path);

        unsafe {
            check_call!(raw::eval_state_builder_set_lookup_path(
                &mut context,
                self.eval_state_builder,
                lookup_path.as_mut_ptr()
            ))?;
        }

        let eval_state =
            unsafe { check_call!(raw::eval_state_build(&mut context, self.eval_state_builder)) }?;
        unsafe { EvalState::from_raw_owned(eval_state, context) }
    }
    /// Returns a raw pointer to the underlying eval state builder.
    ///
    /// # Safety
    ///
    /// The caller must ensure that the pointer is not used beyond the lifetime of this builder.
    // TODO: This function should be marked `unsafe`.
    pub fn raw_ptr(&self) -> *mut raw::eval_state_builder {
        self.eval_state_builder
    }
}

pub struct EvalState {
    pub(crate) eval_state: EvalStateRef,
    pub(crate) context: Context,
}
impl EvalState {
    /// Creates a new EvalState with basic configuration.
    ///
    /// For more options, use [EvalStateBuilder] (Nix >= 2.26).
    ///
    /// > **Note for Nix < 2.26:** evaluator settings from `nix.conf` and `NIX_CONFIG` are
    /// > applied after the evaluator is created. `restrict-eval` and `pure-eval` then do not
    /// > restrict access to files, `nix-path` has no effect, and fetcher settings are not loaded.
    pub fn new<'a>(store: Store, lookup_path: impl IntoIterator<Item = &'a str>) -> Result<Self> {
        #[cfg(nix_at_least = "2.26")]
        {
            EvalStateBuilder::new(store)?
                .lookup_path(lookup_path)?
                .build()
        }
        #[cfg(not(nix_at_least = "2.26"))]
        {
            init()?;

            let lookup_path = lookup_path_to_c(lookup_path)?;
            let mut lookup_path_ptrs = null_terminated(&lookup_path);

            let mut context = Context::new();
            let eval_state = unsafe {
                check_call!(raw::state_create(
                    &mut context,
                    lookup_path_ptrs.as_mut_ptr(),
                    store.raw_ptr()
                ))
            }?;
            unsafe { EvalState::from_raw_owned(eval_state, context) }
        }
    }

    /// Takes ownership of a newly created raw `EvalState *`.
    ///
    /// # Safety
    ///
    /// `eval_state` must be a valid pointer, and the caller must not free it.
    unsafe fn from_raw_owned(eval_state: *mut raw::EvalState, context: Context) -> Result<Self> {
        #[cfg_attr(nix_at_least = "2.34.1", allow(unused_mut))]
        let mut eval_state = EvalState {
            eval_state: EvalStateRef {
                eval_state: NonNull::new(eval_state)
                    .unwrap_or_else(|| panic!("Nix returned a null EvalState without an error")),
                owned: true,
            },
            context,
        };
        #[cfg(not(nix_at_least = "2.34.1"))]
        crate::primop::compat::callback_state::register(&mut eval_state)?;
        Ok(eval_state)
    }

    /// Returns a raw pointer to the raw Nix C API EvalState.
    ///
    /// # Safety
    ///
    /// The caller must ensure that the pointer is not used beyond the lifetime of this `EvalState`.
    pub unsafe fn raw_ptr(&self) -> *mut raw::EvalState {
        self.eval_state.as_ptr()
    }

    /// Wraps a raw `EvalState *` borrowed from the Nix C API.
    ///
    /// # Safety
    ///
    /// The returned `EvalState` must not outlive the underlying pointer.
    pub(crate) unsafe fn from_raw_borrowed(ptr: NonNull<raw::EvalState>) -> Self {
        EvalState {
            eval_state: EvalStateRef {
                eval_state: ptr,
                owned: false,
            },
            context: Context::new(),
        }
    }

    /// Parses and evaluates a Nix expression `expr`.
    ///
    /// Expressions can contain relative paths such as `./.` that are resolved relative to the given `path`.
    ///
    /// # Examples
    ///
    /// ```
    /// # use nix_bindings_expr::eval_state::{EvalState, test_init, gc_register_my_thread};
    /// use nix_bindings_store::store::Store;
    /// use nix_bindings_expr::value::Value;
    /// use std::collections::HashMap;
    ///
    /// # fn main() -> anyhow::Result<()> {
    /// # test_init();
    /// # let guard = gc_register_my_thread()?;
    /// # let mut es = EvalState::new(Store::open(None, HashMap::new())?, [])?;
    /// let v: Value = es.eval_from_string("42", ".")?;
    /// assert_eq!(es.require_int(&v)?, 42);
    /// # drop(guard);
    /// # Ok(())
    /// # }
    /// ```
    #[doc(alias = "nix_expr_eval_from_string")]
    #[doc(alias = "parse")]
    #[doc(alias = "eval")]
    #[doc(alias = "evaluate")]
    pub fn eval_from_string(&mut self, expr: &str, path: &str) -> Result<Value> {
        let expr_ptr =
            CString::new(expr).with_context(|| "eval_from_string: expr contains null byte")?;
        let path_ptr =
            CString::new(path).with_context(|| "eval_from_string: path contains null byte")?;
        unsafe {
            let value = self.new_value_uninitialized()?;
            check_call!(raw::expr_eval_from_string(
                &mut self.context,
                self.eval_state.as_ptr(),
                expr_ptr.as_ptr(),
                path_ptr.as_ptr(),
                value.raw_ptr()
            ))?;
            Ok(value)
        }
    }

    /// Forces [evaluation](https://nix.dev/manual/nix/latest/language/evaluation.html) of a value to [weak head normal form](https://nix.dev/manual/nix/latest/language/evaluation.html?highlight=WHNF#values).
    ///
    /// Converts [thunks](https://nix.dev/manual/nix/latest/language/evaluation.html#laziness) to their evaluated form. Does not modify already-evaluated values.
    ///
    /// Does not perform deep evaluation of nested structures.
    ///
    /// See also: [Shared Evaluation State](Value#shared-evaluation-state)
    #[doc(alias = "evaluate")]
    #[doc(alias = "strict")]
    pub fn force(&mut self, v: &Value) -> Result<()> {
        unsafe {
            check_call!(raw::value_force(
                &mut self.context,
                self.eval_state.as_ptr(),
                v.raw_ptr()
            ))
        }?;
        Ok(())
    }

    /// Returns the type of a value without forcing [evaluation](https://nix.dev/manual/nix/latest/language/evaluation.html).
    ///
    /// Returns [`None`] if the value is a [thunk](https://nix.dev/manual/nix/latest/language/evaluation.html#laziness), failed or not yet evaluated.
    ///
    /// Returns [`Some`] if the value is already evaluated.
    ///
    /// See also: [Shared Evaluation State](Value#shared-evaluation-state)
    #[doc(alias = "type_of")]
    #[doc(alias = "value_type_lazy")]
    #[doc(alias = "nix_get_type")]
    #[doc(alias = "get_type")]
    #[doc(alias = "nix_value_type")]
    pub fn value_type_unforced(&mut self, value: &Value) -> Option<ValueType> {
        let r = unsafe { check_call!(raw::get_type(&mut self.context, value.raw_ptr())) };
        // .unwrap(): no reason for this to fail, as it does not evaluate
        ValueType::from_raw(r.unwrap())
    }
    /// Returns the [type][`ValueType`] of a value, [forcing][`EvalState::force`] [evaluation](https://nix.dev/manual/nix/latest/language/evaluation.html) if necessary.
    ///
    /// Forces evaluation if [`value_type_unforced`](Self::value_type_unforced) returns [`None`], that is, for a [thunk](https://nix.dev/manual/nix/latest/language/evaluation.html#laziness), failed or not yet evaluated.
    ///
    /// Evaluation may fail, producing an [`Err`].
    ///
    /// Guarantees a definitive result if [`Ok`], thanks to the language being [pure](https://nix.dev/manual/nix/latest/language/index.html?highlight=pure#nix-language) and [lazy](https://nix.dev/manual/nix/latest/language/index.html?highlight=lazy#nix-language).
    #[doc(alias = "type_of")]
    #[doc(alias = "value_type_strict")]
    #[doc(alias = "nix_get_type")]
    #[doc(alias = "get_type")]
    #[doc(alias = "nix_value_type_strict")]
    pub fn value_type(&mut self, value: &Value) -> Result<ValueType> {
        match self.value_type_unforced(value) {
            Some(a) => Ok(a),
            None => {
                self.force(value)?;
                match self.value_type_unforced(value) {
                    Some(a) => Ok(a),
                    None => {
                        panic!("Nix value must not be thunk after being forced.")
                    }
                }
            }
        }
    }
    /// Extracts the value from an [integer][`ValueType::Int`] Nix value.
    ///
    /// Forces [evaluation](https://nix.dev/manual/nix/latest/language/evaluation.html) to WHNF and verifies the value is an integer.
    ///
    /// Returns the integer value if successful, or an [`Err`] if evaluation failed or the value is not an integer.
    ///
    /// # Examples
    ///
    /// ```rust
    /// # use nix_bindings_expr::eval_state::{EvalState, test_init, gc_register_my_thread};
    /// # use nix_bindings_store::store::Store;
    /// # use std::collections::HashMap;
    /// # fn example() -> anyhow::Result<()> {
    /// # test_init();
    /// # let guard = gc_register_my_thread()?;
    /// let store = Store::open(None, HashMap::new())?;
    /// let mut es = EvalState::new(store, [])?;
    ///
    /// let value = es.eval_from_string("42", "<example>")?;
    /// let int_val = es.require_int(&value)?;
    /// assert_eq!(int_val, 42);
    /// # drop(guard);
    /// # Ok(())
    /// # }
    /// ```
    #[doc(alias = "integer")]
    #[doc(alias = "number")]
    #[doc(alias = "nix_get_int")]
    #[doc(alias = "get_int")]
    pub fn require_int(&mut self, v: &Value) -> Result<Int> {
        let t = self.value_type(v)?;
        if t != ValueType::Int {
            bail!("expected an int, but got a {:?}", t);
        }
        unsafe { check_call!(raw::get_int(&mut self.context, v.raw_ptr())) }
    }

    /// Extracts the value from a [boolean][`ValueType::Bool`] Nix value.
    ///
    /// Forces [evaluation](https://nix.dev/manual/nix/latest/language/evaluation.html) to WHNF and verifies the value is a boolean.
    ///
    /// Returns the boolean value if successful, or an [`Err`] if evaluation failed or the value is not a boolean.
    #[doc(alias = "boolean")]
    #[doc(alias = "nix_get_bool")]
    #[doc(alias = "get_bool")]
    pub fn require_bool(&mut self, v: &Value) -> Result<bool> {
        let t = self.value_type(v)?;
        if t != ValueType::Bool {
            bail!("expected a bool, but got a {:?}", t);
        }
        unsafe { check_call!(raw::get_bool(&mut self.context, v.raw_ptr())) }
    }

    /// Extracts the value from a [float][`ValueType::Float`] Nix value.
    ///
    /// Floats should not be in the Nix language. Avoid them if you can.
    ///
    /// Forces [evaluation](https://nix.dev/manual/nix/latest/language/evaluation.html) to WHNF and verifies the value is a float.
    /// An [integer][`ValueType::Int`] is not converted; it is an error like any other type.
    ///
    /// Returns the float value if successful, or an [`Err`] if evaluation failed or the value is not a float.
    #[doc(alias = "double")]
    #[doc(alias = "nix_get_float")]
    #[doc(alias = "get_float")]
    pub fn require_float(&mut self, v: &Value) -> Result<f64> {
        let t = self.value_type(v)?;
        if t != ValueType::Float {
            bail!("expected a float, but got a {:?}", t);
        }
        unsafe { check_call!(raw::get_float(&mut self.context, v.raw_ptr())) }
    }

    /// Extracts the file system path from a [path][`ValueType::Path`] Nix value.
    ///
    /// Forces [evaluation](https://nix.dev/manual/nix/latest/language/evaluation.html) to WHNF and verifies the value is a path.
    ///
    /// A system path is absolute, relative to the presumed file system root of the evaluating process.
    /// This is the only kind of path value that Nix currently exposes.
    /// If Nix exposes path values with other roots, expect an error for those.
    ///
    /// Returns the path if successful, or an [`Err`] if evaluation failed or the value is not a path.
    #[doc(alias = "path")]
    #[doc(alias = "nix_get_path_string")]
    #[doc(alias = "get_path_string")]
    #[doc(alias = "require_path")]
    pub fn require_system_path(&mut self, v: &Value) -> Result<PathBuf> {
        let t = self.value_type(v)?;
        if t != ValueType::Path {
            bail!("expected a path, but got a {:?}", t);
        }
        // The string is valid while the value is; copy it out right away.
        let s = unsafe { check_call!(raw::get_path_string(&mut self.context, v.raw_ptr())) }?;
        let bytes = unsafe { CStr::from_ptr(s) }.to_bytes();
        Ok(PathBuf::from(OsStr::from_bytes(bytes)))
    }

    /// Extracts all elements from a [list][`ValueType::List`] Nix value.
    ///
    /// Forces [evaluation](https://nix.dev/manual/nix/latest/language/evaluation.html) to WHNF and verifies the value is a list.
    ///
    /// Returns the contained values in the specified container type (e.g., [`Vec`], [`VecDeque`][`std::collections::VecDeque`], etc.).
    ///
    /// This is [strict](https://nix.dev/manual/nix/latest/language/evaluation.html#strictness) - all list elements will be evaluated.
    ///
    /// # Examples
    ///
    /// ```rust,no_run
    /// # use nix_bindings_expr::value::Value;
    /// # use std::collections::{VecDeque, LinkedList};
    /// # fn example(es: &mut nix_bindings_expr::eval_state::EvalState, list_value: &Value) -> anyhow::Result<()> {
    /// let vec: Vec<Value> = es.require_list_strict(&list_value)?;
    /// let deque: VecDeque<Value> = es.require_list_strict(&list_value)?;
    /// let linked_list = es.require_list_strict::<LinkedList<Value>>(&list_value)?;
    /// # Ok(())
    /// # }
    /// ```
    #[doc(alias = "collect")]
    #[doc(alias = "to_vec")]
    #[doc(alias = "all")]
    #[doc(alias = "nix_get_list_size")]
    #[doc(alias = "nix_get_list_byidx")]
    pub fn require_list_strict<C>(&mut self, value: &Value) -> Result<C>
    where
        C: FromIterator<Value>,
    {
        let t = self.value_type(value)?;
        if t != ValueType::List {
            bail!("expected a list, but got a {:?}", t);
        }
        let size = unsafe { check_call!(raw::get_list_size(&mut self.context, value.raw_ptr())) }?;

        (0..size)
            .map(|i| {
                let element_ptr = unsafe {
                    check_call!(raw::get_list_byidx(
                        &mut self.context,
                        value.raw_ptr(),
                        self.eval_state.as_ptr(),
                        i
                    ))
                }?;
                Ok(unsafe { Value::new(element_ptr) })
            })
            .collect()
    }

    /// Extracts the attribute names from an [attribute set][`ValueType::AttrSet`] Nix value.
    ///
    /// Forces [evaluation](https://nix.dev/manual/nix/latest/language/evaluation.html) to WHNF and verifies the value is an attribute set.
    ///
    /// The names are sorted in byte-wise lexicographic order. From Nix 2.32, `nix_api_value.h` documents this, at `nix_get_attr_name_byidx`, as the order Nix uses when it sorts attributes.
    /// For valid UTF-8 this is also the order by Unicode scalar value, and it is the order of [`String`]'s [`Ord`]. Invalid UTF-8 produces an error, so in that case, sorting does not apply.
    ///
    /// See [`Self::require_attrs`] (Nix >= 2.32) for the names together with the values, and [`unsorted`] for a variant without the sorting.
    #[doc(alias = "keys")]
    #[doc(alias = "attributes")]
    #[doc(alias = "fields")]
    pub fn require_attrs_names(&mut self, v: &Value) -> Result<Vec<String>> {
        self.attrs_names_unsorted(v).map(|mut v| {
            v.sort();
            v
        })
    }

    /// Extracts all attributes from an [attribute set][`ValueType::AttrSet`] Nix value, sorted by name, without evaluating the attribute values.
    ///
    /// Forces [evaluation](https://nix.dev/manual/nix/latest/language/evaluation.html) to WHNF and verifies the value is an attribute set.
    /// The returned values may be unevaluated [thunks](https://nix.dev/manual/nix/latest/language/evaluation.html#laziness).
    ///
    /// Returns the `(name, value)` pairs in the specified container type (e.g., [`Vec`], [`BTreeMap`][`std::collections::BTreeMap`]).
    /// The container receives the pairs in the order of [`Self::require_attrs_names`].
    ///
    /// Returns [`Err`] if evaluation of the attribute set failed, the value is not an attribute set, or a name is not valid UTF-8.
    ///
    /// # Examples
    ///
    /// ```rust,no_run
    /// # use nix_bindings_expr::value::Value;
    /// # use std::collections::BTreeMap;
    /// # fn example(es: &mut nix_bindings_expr::eval_state::EvalState, attrs_value: &Value) -> anyhow::Result<()> {
    /// let vec: Vec<(String, Value)> = es.require_attrs(&attrs_value)?;
    /// let map: BTreeMap<String, Value> = es.require_attrs(&attrs_value)?;
    /// # Ok(())
    /// # }
    /// ```
    #[cfg(nix_at_least = "2.32" /* get_attr_byidx_lazy */)]
    #[doc(alias = "entries")]
    #[doc(alias = "items")]
    #[doc(alias = "to_vec")]
    #[doc(alias = "all")]
    #[doc(alias = "nix_get_attr_byidx_lazy")]
    pub fn require_attrs<C>(&mut self, v: &Value) -> Result<C>
    where
        C: FromIterator<(String, Value)>,
    {
        let t = self.value_type(v)?;
        if t != ValueType::AttrSet {
            bail!("expected an attrset, but got a {:?}", t);
        }
        let size = unsafe { check_call!(raw::get_attrs_size(&mut self.context, v.raw_ptr())) }?;
        let mut attrs = (0..size)
            // SAFETY: `v` is an evaluated attribute set; checked above.
            .map(|i| unsafe { self.get_attr_byidx_lazy(v, i) })
            .collect::<Result<Vec<_>>>()?;
        attrs.sort_by(|(a, _), (b, _)| a.cmp(b));
        Ok(attrs.into_iter().collect())
    }

    /// Selects an attribute name and value by index, without evaluating the value.
    ///
    /// Returns [`Err`] if `idx` is out of bounds. `nix_api_util.h` documents `NIX_ERR_KEY` for that case, as an error that typically indicates incorrect usage.
    ///
    /// # Safety
    ///
    /// The caller must ensure that `v` is an evaluated attribute set.
    /// `nix_api_value.h` requires the value passed to `nix_get_attr_byidx_lazy` to be an evaluated attribute set.
    #[cfg(nix_at_least = "2.32")]
    unsafe fn get_attr_byidx_lazy(&mut self, v: &Value, idx: c_uint) -> Result<(String, Value)> {
        let mut name_ptr: *const c_char = null();
        let v2 = self.context.check_one_call_or_key_none(|ctx| unsafe {
            raw::get_attr_byidx_lazy(
                ctx,
                v.raw_ptr(),
                self.eval_state.as_ptr(),
                idx,
                &mut name_ptr,
            )
        })?;
        let Some(v2) = v2 else {
            bail!("attribute index {idx} is out of bounds");
        };
        let value = unsafe { Value::new(v2) };
        let name = unsafe { std::ffi::CStr::from_ptr(name_ptr) }
            .to_str()
            .map_err(|e| anyhow::format_err!("Nix attrset key is not valid UTF-8: {}", e))?
            .to_owned();
        Ok((name, value))
    }

    /// See [`unsorted::EvalStateUnsortedExt::require_attrs_names_unsorted`].
    fn attrs_names_unsorted(&mut self, v: &Value) -> Result<Vec<String>> {
        let t = self.value_type(v)?;
        if t != ValueType::AttrSet {
            bail!("expected an attrset, but got a {:?}", t);
        }
        let n = unsafe { check_call!(raw::get_attrs_size(&mut self.context, v.raw_ptr())) }?;
        let mut attrs = Vec::with_capacity(n as usize);
        for i in 0..n {
            let cstr_ptr: *const c_char = unsafe {
                check_call!(raw::get_attr_name_byidx(
                    &mut self.context,
                    v.raw_ptr(),
                    self.eval_state.as_ptr(),
                    i as c_uint
                ))
            }?;
            let cstr = unsafe { std::ffi::CStr::from_ptr(cstr_ptr) };
            let s = cstr
                .to_str()
                .map_err(|e| anyhow::format_err!("Nix attrset key is not valid UTF-8: {}", e))?;
            attrs.insert(i as usize, s.to_owned());
        }
        Ok(attrs)
    }

    /// Returns whether an [attribute set][`ValueType::AttrSet`] Nix value has an attribute, like [`builtins.hasAttr`](https://nix.dev/manual/nix/latest/language/builtins.html#builtins-hasAttr).
    ///
    /// Forces [evaluation](https://nix.dev/manual/nix/latest/language/evaluation.html) to WHNF and verifies the value is an attribute set.
    /// Does not evaluate the attribute value.
    ///
    /// Returns [`Err`] if evaluation of the attribute set failed or the value is not an attribute set.
    #[doc(alias = "has_attr")]
    #[doc(alias = "hasAttr")]
    #[doc(alias = "contains_key")]
    #[doc(alias = "nix_has_attr_byname")]
    #[doc(alias = "has_attr_byname")]
    pub fn require_attrs_has(&mut self, v: &Value, attr_name: &str) -> Result<bool> {
        let t = self.value_type(v)?;
        if t != ValueType::AttrSet {
            bail!("expected an attrset, but got a {:?}", t);
        }
        let attr_name = CString::new(attr_name)
            .with_context(|| "require_attrs_has: attrName contains null byte")?;
        unsafe {
            check_call!(raw::has_attr_byname(
                &mut self.context,
                v.raw_ptr(),
                self.eval_state.as_ptr(),
                attr_name.as_ptr()
            ))
        }
    }

    /// Selects an attribute value from an [attribute set][`ValueType::AttrSet`] Nix value, without evaluating the attribute value.
    ///
    /// Forces [evaluation](https://nix.dev/manual/nix/latest/language/evaluation.html) to WHNF and verifies the value is an attribute set.
    /// The returned value may be an unevaluated [thunk](https://nix.dev/manual/nix/latest/language/evaluation.html#laziness).
    ///
    /// Returns the attribute value if found, or an [`Err`] if evaluation of the attribute set failed, the attribute doesn't exist, or the value is not an attribute set.
    ///
    /// See [`Self::require_attrs_select_strict`] for a variant that also evaluates the attribute value.
    #[cfg(nix_at_least = "2.32" /* get_attr_byname_lazy */)]
    #[doc(alias = "get_attr")]
    #[doc(alias = "attribute")]
    #[doc(alias = "field")]
    #[doc(alias = "nix_get_attr_byname_lazy")]
    #[doc(alias = "get_attr_byname_lazy")]
    pub fn require_attrs_select(&mut self, v: &Value, attr_name: &str) -> Result<Value> {
        let t = self.value_type(v)?;
        if t != ValueType::AttrSet {
            bail!("expected an attrset, but got a {:?}", t);
        }
        let attr_name = CString::new(attr_name)
            .with_context(|| "require_attrs_select: attrName contains null byte")?;
        // SAFETY: `v` is an evaluated attribute set; checked above.
        match unsafe { self.get_attr_byname_lazy(v, &attr_name) }? {
            Some(v) => Ok(v),
            None => bail!("attribute `{}` not found", attr_name.to_string_lossy()),
        }
    }

    /// Selects an optional attribute value from an [attribute set][`ValueType::AttrSet`] Nix value, without evaluating the attribute value.
    ///
    /// Forces [evaluation](https://nix.dev/manual/nix/latest/language/evaluation.html) to WHNF and verifies the value is an attribute set.
    /// The returned value may be an unevaluated [thunk](https://nix.dev/manual/nix/latest/language/evaluation.html#laziness).
    ///
    /// Returns [`Err`] if evaluation of the attribute set failed or the value is not an attribute set.
    ///
    /// Returns `Ok(None)` if the attribute is not present.
    ///
    /// Returns `Ok(Some(value))` if the attribute is present.
    ///
    /// See [`Self::require_attrs_select_opt_strict`] for a variant that also evaluates the attribute value.
    #[cfg(nix_at_least = "2.32" /* get_attr_byname_lazy */)]
    #[doc(alias = "nix_get_attr_byname_lazy")]
    #[doc(alias = "get_attr_byname_lazy")]
    #[doc(alias = "get_attr_opt")]
    #[doc(alias = "try_get")]
    #[doc(alias = "maybe_get")]
    pub fn require_attrs_select_opt(
        &mut self,
        v: &Value,
        attr_name: &str,
    ) -> Result<Option<Value>> {
        let t = self.value_type(v)?;
        if t != ValueType::AttrSet {
            bail!("expected an attrset, but got a {:?}", t);
        }
        let attr_name = CString::new(attr_name)
            .with_context(|| "require_attrs_select_opt: attrName contains null byte")?;
        // SAFETY: `v` is an evaluated attribute set; checked above.
        unsafe { self.get_attr_byname_lazy(v, &attr_name) }
    }

    /// Selects an attribute value by name, without evaluating the value.
    ///
    /// # Safety
    ///
    /// The caller must ensure that `v` is an evaluated attribute set.
    /// `nix_api_value.h` requires the value passed to `nix_get_attr_byname_lazy` to be an evaluated attribute set.
    #[cfg(nix_at_least = "2.32")]
    unsafe fn get_attr_byname_lazy(
        &mut self,
        v: &Value,
        attr_name: &std::ffi::CStr,
    ) -> Result<Option<Value>> {
        let v2 = unsafe {
            check_call_opt_key!(raw::get_attr_byname_lazy(
                &mut self.context,
                v.raw_ptr(),
                self.eval_state.as_ptr(),
                attr_name.as_ptr()
            ))
        }?;
        Ok(v2.map(|x| unsafe { Value::new(x) }))
    }

    /// Extracts an attribute value from an [attribute set][`ValueType::AttrSet`] Nix value.
    ///
    /// Forces [evaluation](https://nix.dev/manual/nix/latest/language/evaluation.html) to WHNF and verifies the value is an attribute set.
    /// Also forces the selected attribute value to WHNF.
    ///
    /// Returns the attribute value if found, or an [`Err`] if evaluation failed, the attribute doesn't exist, or the value is not an attribute set.
    #[doc(alias = "get_attr")]
    #[doc(alias = "attribute")]
    #[doc(alias = "field")]
    pub fn require_attrs_select_strict(&mut self, v: &Value, attr_name: &str) -> Result<Value> {
        let t = self.value_type(v)?;
        if t != ValueType::AttrSet {
            bail!("expected an attrset, but got a {:?}", t);
        }
        let attr_name = CString::new(attr_name)
            .with_context(|| "require_attrs_select_strict: attrName contains null byte")?;
        unsafe {
            let v2 = check_call!(raw::get_attr_byname(
                &mut self.context,
                v.raw_ptr(),
                self.eval_state.as_ptr(),
                attr_name.as_ptr()
            ));
            match v2 {
                Ok(v2) => Ok(Value::new(v2)),
                Err(e) => {
                    // As of Nix 2.26, the error message is not helpful when it
                    // is simply missing, so we provide a better one. (Note that
                    // missing attributes requested by Nix expressions OTOH is a
                    // different error message which works fine.)
                    if e.to_string() == "missing attribute" {
                        bail!("attribute `{}` not found", attr_name.to_string_lossy());
                    } else {
                        Err(e)
                    }
                }
            }
        }
    }

    /// Extracts an optional attribute value from an [attribute set][`ValueType::AttrSet`] Nix value.
    ///
    /// Forces [evaluation](https://nix.dev/manual/nix/latest/language/evaluation.html) to WHNF and verifies the value is an attribute set.
    /// Also forces the selected attribute value to WHNF, if present.
    ///
    /// Returns [`Err`] if evaluation failed or the value is not an attribute set.
    ///
    /// Returns `Ok(None)` if the attribute is not present.
    ///
    /// Returns `Ok(Some(value))` if the attribute is present.
    #[doc(alias = "nix_get_attr_byname")]
    #[doc(alias = "get_attr_byname")]
    #[doc(alias = "get_attr_opt")]
    #[doc(alias = "try_get")]
    #[doc(alias = "maybe_get")]
    pub fn require_attrs_select_opt_strict(
        &mut self,
        v: &Value,
        attr_name: &str,
    ) -> Result<Option<Value>> {
        let t = self.value_type(v)?;
        if t != ValueType::AttrSet {
            bail!("expected an attrset, but got a {:?}", t);
        }
        let attr_name = CString::new(attr_name)
            .with_context(|| "require_attrs_select_opt_strict: attrName contains null byte")?;
        let v2 = unsafe {
            check_call_opt_key!(raw::get_attr_byname(
                &mut self.context,
                v.raw_ptr(),
                self.eval_state.as_ptr(),
                attr_name.as_ptr()
            ))
        }?;
        Ok(v2.map(|x| unsafe { Value::new(x) }))
    }

    /// Returns the number of elements in a [list][`ValueType::List`] Nix value.
    ///
    /// Forces [evaluation](https://nix.dev/manual/nix/latest/language/evaluation.html) to WHNF and verifies the value is a list.
    ///
    /// Individual elements remain as lazy [thunks](https://nix.dev/manual/nix/latest/language/evaluation.html#laziness) and are not evaluated.
    #[doc(alias = "length")]
    #[doc(alias = "count")]
    #[doc(alias = "len")]
    #[doc(alias = "nix_get_list_size")]
    #[doc(alias = "get_list_size")]
    pub fn require_list_size(&mut self, v: &Value) -> Result<u32> {
        let t = self.value_type(v)?;
        if t != ValueType::List {
            bail!("expected a list, but got a {:?}", t);
        }
        let ret = unsafe { check_call!(raw::get_list_size(&mut self.context, v.raw_ptr())) }?;
        Ok(ret)
    }

    /// Selects an element from a [list][`ValueType::List`] Nix value by index, without evaluating the element.
    ///
    /// Forces [evaluation](https://nix.dev/manual/nix/latest/language/evaluation.html) to WHNF and verifies the value is a list.
    /// The returned value may be an unevaluated [thunk](https://nix.dev/manual/nix/latest/language/evaluation.html#laziness).
    ///
    /// Returns `Ok(Some(value))` if the element is found.
    ///
    /// Returns `Ok(None)` if the index is out of bounds.
    ///
    /// Returns [`Err`] if evaluation of the list failed or the value is not a list.
    ///
    /// See [`Self::require_list_select_idx_strict`] for a variant that also evaluates the element.
    #[cfg(nix_at_least = "2.32" /* get_list_byidx_lazy */)]
    #[doc(alias = "get")]
    #[doc(alias = "index")]
    #[doc(alias = "at")]
    #[doc(alias = "nix_get_list_byidx_lazy")]
    #[doc(alias = "get_list_byidx_lazy")]
    pub fn require_list_select_idx(&mut self, v: &Value, idx: u32) -> Result<Option<Value>> {
        let t = self.value_type(v)?;
        if t != ValueType::List {
            bail!("expected a list, but got a {:?}", t);
        }
        // SAFETY: `v` is an evaluated list; checked above.
        let v2 = unsafe {
            check_call_opt_key!(raw::get_list_byidx_lazy(
                &mut self.context,
                v.raw_ptr(),
                self.eval_state.as_ptr(),
                idx
            ))
        }?;
        Ok(v2.map(|x| unsafe { Value::new(x) }))
    }

    /// Extracts an element from a [list][`ValueType::List`] Nix value by index.
    ///
    /// Forces [evaluation](https://nix.dev/manual/nix/latest/language/evaluation.html) to WHNF and verifies the value is a list.
    /// Forces the selected element to WHNF, similar to [`Self::require_attrs_select_strict`].
    ///
    /// Returns `Ok(Some(value))` if the element is found.
    ///
    /// Returns `Ok(None)` if the index is out of bounds.
    ///
    /// Returns [`Err`] if evaluation failed, the element contains an error (e.g., `throw`), or the value is not a list.
    #[doc(alias = "get")]
    #[doc(alias = "index")]
    #[doc(alias = "at")]
    #[doc(alias = "nix_get_list_byidx")]
    #[doc(alias = "get_list_byidx")]
    pub fn require_list_select_idx_strict(&mut self, v: &Value, idx: u32) -> Result<Option<Value>> {
        let t = self.value_type(v)?;
        if t != ValueType::List {
            bail!("expected a list, but got a {:?}", t);
        }

        // From Nix 2.32, `nix_api_util.h` documents `NIX_ERR_KEY` for a list index
        // that is out of bounds. The headers of older versions do not say what
        // `nix_get_list_byidx` does with one, so the index is checked here.
        #[cfg(not(nix_at_least = "2.32"))]
        {
            let size = unsafe { check_call!(raw::get_list_size(&mut self.context, v.raw_ptr())) }?;
            if idx >= size {
                return Ok(None);
            }
        }

        let v2 = unsafe {
            check_call_opt_key!(raw::get_list_byidx(
                &mut self.context,
                v.raw_ptr(),
                self.eval_state.as_ptr(),
                idx
            ))
        }?;
        Ok(v2.map(|x| unsafe { Value::new(x) }))
    }

    /// Creates a new [string][`ValueType::String`] Nix value.
    ///
    /// Returns a string value without any [string context](https://nix.dev/manual/nix/latest/language/string-context.html).
    #[doc(alias = "make_string")]
    #[doc(alias = "create_string")]
    #[doc(alias = "string_value")]
    pub fn new_value_str(&mut self, s: &str) -> Result<Value> {
        let s = CString::new(s).with_context(|| "new_value_str: contains null byte")?;
        let v = unsafe {
            let value = self.new_value_uninitialized()?;
            check_call!(raw::init_string(
                &mut self.context,
                value.raw_ptr(),
                s.as_ptr()
            ))?;
            value
        };
        Ok(v)
    }

    /// Creates a new [integer][`ValueType::Int`] Nix value.
    #[doc(alias = "make_int")]
    #[doc(alias = "create_int")]
    #[doc(alias = "int_value")]
    #[doc(alias = "integer_value")]
    pub fn new_value_int(&mut self, i: Int) -> Result<Value> {
        let v = unsafe {
            let value = self.new_value_uninitialized()?;
            check_call!(raw::init_int(&mut self.context, value.raw_ptr(), i))?;
            value
        };
        Ok(v)
    }

    /// Creates a new [boolean][`ValueType::Bool`] Nix value.
    #[doc(alias = "make_bool")]
    #[doc(alias = "create_bool")]
    #[doc(alias = "bool_value")]
    #[doc(alias = "boolean_value")]
    pub fn new_value_bool(&mut self, b: bool) -> Result<Value> {
        let v = unsafe {
            let value = self.new_value_uninitialized()?;
            check_call!(raw::init_bool(&mut self.context, value.raw_ptr(), b))?;
            value
        };
        Ok(v)
    }

    /// Creates a new [`null`][`ValueType::Null`] Nix value.
    #[doc(alias = "make_null")]
    #[doc(alias = "create_null")]
    #[doc(alias = "null_value")]
    pub fn new_value_null(&mut self) -> Result<Value> {
        let v = unsafe {
            let value = self.new_value_uninitialized()?;
            check_call!(raw::init_null(&mut self.context, value.raw_ptr()))?;
            value
        };
        Ok(v)
    }

    /// Creates a new [float][`ValueType::Float`] Nix value.
    ///
    /// Floats should not be in the Nix language.
    /// Avoid them if possible.
    #[doc(alias = "make_float")]
    #[doc(alias = "create_float")]
    #[doc(alias = "float_value")]
    #[doc(alias = "double_value")]
    pub fn new_value_float(&mut self, f: f64) -> Result<Value> {
        let v = unsafe {
            let value = self.new_value_uninitialized()?;
            check_call!(raw::init_float(&mut self.context, value.raw_ptr(), f))?;
            value
        };
        Ok(v)
    }

    /// Creates a new [thunk](https://nix.dev/manual/nix/latest/language/evaluation.html#laziness) Nix value.
    ///
    /// The [thunk](https://nix.dev/manual/nix/latest/language/evaluation.html#laziness) will lazily evaluate to the result of the given Rust function when forced.
    /// The Rust function will be called with the current [`EvalState`] and must not return a thunk.
    ///
    /// The name is shown in stack traces.
    #[doc(alias = "make_thunk")]
    #[doc(alias = "create_thunk")]
    #[doc(alias = "lazy_value")]
    pub fn new_value_thunk(
        &mut self,
        name: &str,
        f: Box<dyn Fn(&mut EvalState) -> Result<Value>>,
    ) -> Result<Value> {
        // Nix doesn't have a function for creating a thunk, so we have to
        // create a function and pass it a dummy argument.
        let name = CString::new(name).with_context(|| "new_thunk: name contains null byte")?;
        let primop = primop::PrimOp::new(
            primop::PrimOpMeta {
                // name is observable in stack traces, ie if the thunk returns Err
                name: name.as_c_str(),
                // doc is unlikely to be observable, so we provide a constant one for simplicity.
                doc: cstr!("Performs an on demand computation, implemented outside the Nix language in native code."),
                // like doc, unlikely to be observed
                args: [CString::new("internal_unused").unwrap().as_c_str()],
            },
            Box::new(move |eval_state, _dummy: &[Value; 1]| f(eval_state)),
        )?;

        let p = primop.to_value(self)?;
        self.new_value_apply(&p, &p)
    }

    /// Not exposed, because the caller must always explicitly handle the context or not accept one at all.
    fn get_string(&mut self, value: &Value) -> Result<String> {
        let mut r = result_string_init!();
        unsafe {
            check_call!(raw::get_string(
                &mut self.context,
                value.raw_ptr(),
                Some(callback_get_result_string),
                callback_get_result_string_data(&mut r)
            ))?;
        };
        r
    }
    /// Extracts a string value from a [string][`ValueType::String`] Nix value.
    ///
    /// Forces [evaluation](https://nix.dev/manual/nix/latest/language/evaluation.html) to WHNF and verifies the value is a string.
    /// Returns the string value if successful, or an [`Err`] if evaluation failed or the value is not a string.
    ///
    /// NOTE: this will be replaced by two methods, one that also returns the context, and one that checks that the context is empty.
    #[doc(alias = "str")]
    #[doc(alias = "text")]
    #[doc(alias = "nix_get_string")]
    #[doc(alias = "get_string")]
    pub fn require_string(&mut self, value: &Value) -> Result<String> {
        let t = self.value_type(value)?;
        if t != ValueType::String {
            bail!("expected a string, but got a {:?}", t);
        }
        self.get_string(value)
    }
    /// Realises a [string][`ValueType::String`] Nix value with context information.
    ///
    /// Forces [evaluation](https://nix.dev/manual/nix/latest/language/evaluation.html) to WHNF, verifies the value is a string, and builds any derivations
    /// referenced in the [string context](https://nix.dev/manual/nix/latest/language/string-context.html) if required.
    #[doc(alias = "realize_string")]
    #[doc(alias = "string_with_context")]
    #[doc(alias = "build_string")]
    pub fn realise_string(
        &mut self,
        value: &Value,
        is_import_from_derivation: bool,
    ) -> Result<RealisedString> {
        let t = self.value_type(value)?;
        if t != ValueType::String {
            bail!("expected a string, but got a {:?}", t);
        }

        let rs = unsafe {
            check_call!(raw::string_realise(
                &mut self.context,
                self.eval_state.as_ptr(),
                value.raw_ptr(),
                is_import_from_derivation
            ))
        }?;

        let s = unsafe {
            let start = raw::realised_string_get_buffer_start(rs) as *const std::os::raw::c_char;
            let size = raw::realised_string_get_buffer_size(rs);
            let slice = std::slice::from_raw_parts(start.cast::<u8>(), size);
            String::from_utf8(slice.to_vec())
                .map_err(|e| anyhow::format_err!("Nix string is not valid UTF-8: {}", e))?
        };

        let paths = unsafe {
            let n = raw::realised_string_get_store_path_count(rs);
            let mut paths = Vec::with_capacity(n as usize);
            for i in 0..n {
                let path = raw::realised_string_get_store_path(rs, i);
                let path = NonNull::new(path as *mut raw_store::StorePath).ok_or_else(|| {
                    anyhow::format_err!(
                        "nix_realised_string_get_store_path returned a null pointer"
                    )
                })?;
                paths.push(StorePath::new_raw_clone(path));
            }
            paths
        };

        // We've converted the nix_realised_string to a native struct containing copies, so we can free it now.
        unsafe {
            raw::realised_string_free(rs);
        }

        Ok(RealisedString { s, paths })
    }

    /// Applies a function to an argument and returns the result.
    ///
    /// Forces [evaluation](https://nix.dev/manual/nix/latest/language/evaluation.html) of the function application.
    /// For a lazy version, see [`Self::new_value_apply`].
    #[doc(alias = "nix_value_call")]
    #[doc(alias = "value_call")]
    #[doc(alias = "apply")]
    #[doc(alias = "invoke")]
    #[doc(alias = "execute")]
    pub fn call(&mut self, f: Value, a: Value) -> Result<Value> {
        let value = self.new_value_uninitialized()?;
        unsafe {
            check_call!(raw::value_call(
                &mut self.context,
                self.eval_state.as_ptr(),
                f.raw_ptr(),
                a.raw_ptr(),
                value.raw_ptr()
            ))
        }?;
        Ok(value)
    }

    /// Apply a sequence of [function applications](https://nix.dev/manual/nix/latest/language/operators.html#function-application).
    ///
    /// When argument `f` is a curried function, this applies each argument in sequence.
    /// Equivalent to the Nix expression `f arg1 arg2 arg3`.
    ///
    /// Returns a [`Value`] in at least weak head normal form if successful.
    ///
    /// Returns an [`Err`]
    /// - if `f` did not evaluate to a function
    /// - if `f arg1` had any problems
    /// - if `f arg1` did not evaluate to a function (for `(f arg1) arg2`)
    /// - etc
    ///
    /// # Examples
    ///
    /// ```rust
    /// # use nix_bindings_expr::eval_state::{EvalState, test_init, gc_register_my_thread};
    /// # use nix_bindings_store::store::Store;
    /// # use std::collections::HashMap;
    /// # fn example() -> anyhow::Result<()> {
    /// # test_init();
    /// # let guard = gc_register_my_thread()?;
    /// let store = Store::open(None, HashMap::new())?;
    /// let mut es = EvalState::new(store, [])?;
    ///
    /// // Create a curried function: x: y: x + y
    /// let f = es.eval_from_string("x: y: x + y", "<example>")?;
    /// let arg1 = es.eval_from_string("5", "<example>")?;
    /// let arg2 = es.eval_from_string("3", "<example>")?;
    ///
    /// // Equivalent to: (x: y: x + y) 5 3
    /// let result = es.call_multi(&f, &[arg1, arg2])?;
    /// let value = es.require_int(&result)?;
    /// assert_eq!(value, 8);
    /// # drop(guard);
    /// # Ok(())
    /// # }
    /// ```
    #[doc(alias = "nix_value_call_multi")]
    #[doc(alias = "value_call_multi")]
    #[doc(alias = "apply_multi")]
    #[doc(alias = "curry")]
    #[doc(alias = "call_with_args")]
    pub fn call_multi(&mut self, f: &Value, args: &[Value]) -> Result<Value> {
        let value = self.new_value_uninitialized()?;
        unsafe {
            let mut args_ptrs = args.iter().map(|a| a.raw_ptr()).collect::<Vec<_>>();
            check_call!(raw::value_call_multi(
                &mut self.context,
                self.eval_state.as_ptr(),
                f.raw_ptr(),
                args_ptrs.len(),
                args_ptrs.as_mut_ptr(),
                value.raw_ptr()
            ))
        }?;
        Ok(value)
    }

    /// Applies a function to an argument lazily, creating a [thunk](https://nix.dev/manual/nix/latest/language/evaluation.html#laziness).
    ///
    /// Does not force [evaluation](https://nix.dev/manual/nix/latest/language/evaluation.html) of the function application.
    /// For an eager version, see [`Self::call`].
    #[doc(alias = "lazy_apply")]
    #[doc(alias = "thunk_apply")]
    #[doc(alias = "defer_call")]
    pub fn new_value_apply(&mut self, f: &Value, a: &Value) -> Result<Value> {
        let value = self.new_value_uninitialized()?;
        unsafe {
            check_call!(raw::init_apply(
                &mut self.context,
                value.raw_ptr(),
                f.raw_ptr(),
                a.raw_ptr()
            ))
        }?;
        Ok(value)
    }

    pub(crate) fn new_value_uninitialized(&mut self) -> Result<Value> {
        unsafe {
            let value = check_call!(raw::alloc_value(
                &mut self.context,
                self.eval_state.as_ptr()
            ))?;
            Ok(Value::new(value))
        }
    }

    /// Alias of [`primop::PrimOp::to_value`].
    ///
    /// Prefer `to_value`; this alias will be deprecated in a later release.
    pub fn new_value_primop(&mut self, primop: primop::PrimOp) -> Result<Value> {
        primop.to_value(self)
    }

    /// Creates a new [attribute set][`ValueType::AttrSet`] Nix value from name-value pairs.
    ///
    /// Accepts any [`IntoIterator`] of `(String, Value)` pairs, if its iterator has an exact size.
    /// Common usage includes [`Vec`], [`std::collections::HashMap`], and array literals.
    ///
    /// # Errors
    ///
    /// Returns an error if the iterator yields a different number of items than
    /// its [`ExactSizeIterator::len`] reported.
    ///
    /// # Examples
    ///
    /// ```rust
    /// # use nix_bindings_expr::eval_state::{EvalState, test_init, gc_register_my_thread};
    /// # use nix_bindings_store::store::Store;
    /// # use std::collections::HashMap;
    /// # fn example() -> anyhow::Result<()> {
    /// # test_init();
    /// # let guard = gc_register_my_thread()?;
    /// let store = Store::open(None, HashMap::new())?;
    /// let mut es = EvalState::new(store, [])?;
    /// let a = es.new_value_int(1)?;
    /// let b = es.new_value_int(2)?;
    /// let c = es.new_value_int(3)?;
    /// let d = es.new_value_int(4)?;
    ///
    /// // From array
    /// let attrs1 = es.new_value_attrs([
    ///     ("x".to_string(), a),
    ///     ("y".to_string(), b)
    /// ])?;
    ///
    /// // From HashMap
    /// let mut map = HashMap::new();
    /// map.insert("foo".to_string(), c);
    /// map.insert("bar".to_string(), d);
    /// let attrs2 = es.new_value_attrs(map)?;
    /// # drop(guard);
    /// # Ok(())
    /// # }
    /// ```
    #[doc(alias = "make_attrs")]
    #[doc(alias = "create_attrset")]
    #[doc(alias = "object")]
    #[doc(alias = "record")]
    pub fn new_value_attrs<I>(&mut self, attrs: I) -> Result<Value>
    where
        I: IntoIterator<Item = (String, Value)>,
        I::IntoIter: ExactSizeIterator,
    {
        let mut iter = attrs.into_iter();
        let capacity = iter.len();
        let bindings_builder = BindingsBuilder::new(self, capacity)?;
        // `ExactSizeIterator::len` is not a safety guarantee, and
        // `nix_bindings_builder_insert` may not check.
        let mut count = 0;
        for (name, value) in iter.by_ref().take(capacity) {
            count += 1;
            let name =
                CString::new(name).with_context(|| "new_value_attrs: name contains null byte")?;
            unsafe {
                check_call!(raw::bindings_builder_insert(
                    &mut self.context,
                    bindings_builder.ptr,
                    name.as_ptr(),
                    value.raw_ptr()
                ))?;
            }
        }
        if count < capacity {
            bail!(
                "new_value_attrs: iterator yielded only {} of the {} items its len() promised",
                count,
                capacity
            );
        }
        if iter.next().is_some() {
            bail!(
                "new_value_attrs: iterator yielded more items than its len() of {}",
                capacity
            );
        }
        let value = self.new_value_uninitialized()?;
        unsafe {
            check_call!(raw::make_attrs(
                &mut self.context,
                value.raw_ptr(),
                bindings_builder.ptr
            ))?;
        }
        Ok(value)
    }

    /// Creates a new [list][`ValueType::List`] Nix value from values.
    ///
    /// Accepts any [`IntoIterator`] whose iterator has an exact size, such as a [`Vec`] or an array.
    /// Does not force the elements.
    ///
    /// # Errors
    ///
    /// Returns an error if the iterator yields a different number of items than its
    /// [`ExactSizeIterator::len`] reported, if that length is larger than [`u32::MAX`],
    /// or if Nix fails to create the list.
    ///
    /// # Examples
    ///
    /// ```rust
    /// # use nix_bindings_expr::eval_state::{EvalState, test_init, gc_register_my_thread};
    /// # use nix_bindings_store::store::Store;
    /// # use std::collections::HashMap;
    /// # fn example() -> anyhow::Result<()> {
    /// # test_init();
    /// # let guard = gc_register_my_thread()?;
    /// let store = Store::open(None, HashMap::new())?;
    /// let mut es = EvalState::new(store, [])?;
    /// let a = es.new_value_int(1)?;
    /// let b = es.new_value_str("two")?;
    /// let list = es.new_value_list([a, b])?;
    /// assert_eq!(es.require_list_size(&list)?, 2);
    /// # drop(guard);
    /// # Ok(())
    /// # }
    /// ```
    #[doc(alias = "make_list")]
    #[doc(alias = "create_list")]
    #[doc(alias = "array")]
    pub fn new_value_list<I>(&mut self, items: I) -> Result<Value>
    where
        I: IntoIterator<Item = Value>,
        I::IntoIter: ExactSizeIterator,
    {
        let mut iter = items.into_iter();
        let size = iter.len();
        // Every index is below the size, so this one check covers the
        // `unsigned int` index of `nix_list_builder_insert`, before the allocation.
        let size_u32 = u32::try_from(size).with_context(|| {
            format!(
                "new_value_list: len() of {} does not fit the unsigned int index of nix_list_builder_insert",
                size
            )
        })?;
        let list_builder = ListBuilder::new(self, size)?;
        // `nix_list_builder_insert` requires an index below the size, and this
        // `unsafe` code is responsible for that. `len()` does not settle it:
        // any type can implement `ExactSizeIterator`, without the scrutiny
        // that `unsafe` code gets.
        let mut count = 0;
        for (index, value) in (0..size_u32).zip(iter.by_ref()) {
            unsafe {
                check_call!(raw::list_builder_insert(
                    &mut self.context,
                    list_builder.ptr,
                    index,
                    value.raw_ptr()
                ))?;
            }
            count += 1;
        }
        // `nix_make_list` requires every index below the size to be set.
        if count < size {
            bail!(
                "new_value_list: iterator yielded only {} of the {} items its len() promised",
                count,
                size
            );
        }
        if iter.next().is_some() {
            bail!(
                "new_value_list: iterator yielded more items than its len() of {}",
                size
            );
        }
        let value = self.new_value_uninitialized()?;
        unsafe {
            check_call!(raw::make_list(
                &mut self.context,
                list_builder.ptr,
                value.raw_ptr()
            ))?;
        }
        Ok(value)
    }
}

// Internal RAII helper, like BindingsBuilder
struct ListBuilder {
    ptr: *mut raw::ListBuilder,
}
impl Drop for ListBuilder {
    fn drop(&mut self) {
        unsafe {
            raw::list_builder_free(self.ptr);
        }
    }
}
impl ListBuilder {
    fn new(eval_state: &mut EvalState, size: usize) -> Result<Self> {
        let ptr = unsafe {
            check_call!(raw::make_list_builder(
                &mut eval_state.context,
                eval_state.eval_state.as_ptr(),
                size
            ))
        }?;
        Ok(ListBuilder { ptr })
    }
}

// Internal RAII helper; could be refactored and made pub
struct BindingsBuilder {
    ptr: *mut raw::BindingsBuilder,
}
impl Drop for BindingsBuilder {
    fn drop(&mut self) {
        unsafe {
            raw::bindings_builder_free(self.ptr);
        }
    }
}
impl BindingsBuilder {
    fn new(eval_state: &mut EvalState, capacity: usize) -> Result<Self> {
        let ptr = unsafe {
            check_call!(raw::make_bindings_builder(
                &mut eval_state.context,
                eval_state.eval_state.as_ptr(),
                capacity
            ))
        }?;
        Ok(BindingsBuilder { ptr })
    }
}

/// Triggers garbage collection immediately.
#[doc(alias = "garbage_collect")]
#[doc(alias = "collect")]
#[doc(alias = "gc")]
pub fn gc_now() {
    unsafe {
        raw::gc_now();
    }
}

/// RAII guard for thread registration with the garbage collector.
///
/// Automatically unregisters the thread when dropped.
pub struct ThreadRegistrationGuard {
    must_unregister: bool,
}
impl Drop for ThreadRegistrationGuard {
    fn drop(&mut self) {
        if self.must_unregister {
            unsafe {
                gc::GC_unregister_my_thread();
            }
        }
    }
}

fn gc_register_my_thread_do_it() -> Result<()> {
    unsafe {
        let mut sb: gc::GC_stack_base = gc::GC_stack_base {
            mem_base: null_mut(),
        };
        let r = gc::GC_get_stack_base(&mut sb);
        if r as u32 != gc::GC_SUCCESS {
            Err(anyhow::format_err!("GC_get_stack_base failed: {}", r))?;
        }
        gc::GC_register_my_thread(&sb);
        Ok(())
    }
}

#[doc(alias = "register_thread")]
#[doc(alias = "thread_setup")]
#[doc(alias = "gc_register")]
pub fn gc_register_my_thread() -> Result<ThreadRegistrationGuard> {
    init()?;
    unsafe {
        let already_done = gc::GC_thread_is_registered();
        if already_done != 0 {
            return Ok(ThreadRegistrationGuard {
                must_unregister: false,
            });
        }
        gc_register_my_thread_do_it()?;
        Ok(ThreadRegistrationGuard {
            must_unregister: true,
        })
    }
}

/// Initialize the Nix library for testing. This includes some modifications to the Nix settings, that must not be used in production.
/// Use at your own peril, in rust test suites.
#[doc(alias = "test_initialize")]
#[doc(alias = "test_setup")]
pub fn test_init() {
    init().unwrap();

    // During development, we encountered a problem where the build hook
    // would cause the test suite to reinvokes itself, causing an infinite loop.
    // While _NIX_TEST_NO_SANDBOX=1 should prevent this, we may also set the
    // build hook to "" to prevent this.
    nix_bindings_util::settings::set("build-hook", "").unwrap();

    // When testing in the sandbox, the default build dir would be a parent of the storeDir,
    // which causes an error. So we set a custom build dir here.
    // Only available on linux
    if cfg!(target_os = "linux") {
        nix_bindings_util::settings::set("sandbox-build-dir", "/custom-build-dir-for-test")
            .unwrap();
    }
    std::env::set_var("_NIX_TEST_NO_SANDBOX", "1");

    // The tests run offline
    nix_bindings_util::settings::set("substituters", "").unwrap();
}

#[cfg(test)]
mod tests {
    use super::unsorted::EvalStateUnsortedExt as _;
    use super::*;
    use cstr::cstr;
    use ctor::ctor;
    use std::collections::HashMap;
    use std::fs::read_dir;
    use std::io::Write as _;
    use std::sync::{Arc, Mutex};

    #[ctor]
    fn setup() {
        test_init();

        // Configure Nix settings for the test suite
        // Set max-call-depth to 1000 (lower than default 10000) for the
        // eval_state_builder_loads_max_call_depth test case, while
        // giving other tests sufficient room for normal evaluation.
        std::env::set_var("NIX_CONFIG", "max-call-depth = 1000");
    }

    /// Run a function while making sure that the current thread is registered with the GC.
    pub fn gc_registering_current_thread<F, R>(f: F) -> Result<R>
    where
        F: FnOnce() -> R,
    {
        let guard = gc_register_my_thread()?;
        let r = f();
        drop(guard);
        Ok(r)
    }

    #[test]
    fn eval_state_new_and_drop() {
        gc_registering_current_thread(|| {
            // very basic test: make sure initialization doesn't crash
            let store = Store::open(None, HashMap::new()).unwrap();
            let _e = EvalState::new(store, []).unwrap();
        })
        .unwrap();
    }

    // EvalState wraps a raw pointer and must not cross threads, because
    // `nix_c_primop_wrapper` references a transient `EvalState *` that
    // becomes invalid as soon as control returns back to the evaluator.
    // We can't let a Send/Sync impl let a callback stash the borrowed wrapper
    // on a different thread.
    static_assertions::assert_not_impl_any!(EvalState: Send, Sync);

    #[test]
    fn eval_state_lookup_path_null_byte() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, []).unwrap();
            let error = EvalState::new(store, ["a\0b=/x"]).err().unwrap();
            assert_eq!(
                format!("{error:#}"),
                r#"lookup path "a\0b=/x" contains null byte: nul byte found in provided data at position: 1"#
            );
        })
        .unwrap();
    }

    #[test]
    fn eval_state_lookup_path() {
        let import_expression = "import <test_file0> + import <test_file1>";
        let integer0 = 83;
        let integer1 = 103;
        let mut test_file0 = tempfile::NamedTempFile::new().unwrap();
        let mut test_file1 = tempfile::NamedTempFile::new().unwrap();
        writeln!(test_file0, "{integer0}").unwrap();
        writeln!(test_file1, "{integer1}").unwrap();
        gc_registering_current_thread(|| {
            let mut es = EvalState::new(Store::open(None, HashMap::new()).unwrap(), []).unwrap();
            assert!(es.eval_from_string(import_expression, "<test>").is_err());

            let mut es = EvalState::new(
                Store::open(None, HashMap::new()).unwrap(),
                [
                    format!("test_file0={}", test_file0.path().to_str().unwrap()).as_str(),
                    format!("test_file1={}", test_file1.path().to_str().unwrap()).as_str(),
                ],
            )
            .unwrap();
            let ie = &es.eval_from_string(import_expression, "<test>").unwrap();
            let v = es.require_int(ie).unwrap();
            assert_eq!(v, integer0 + integer1);
        })
        .unwrap();
        test_file0.close().unwrap();
        test_file1.close().unwrap();
    }

    #[test]
    fn eval_state_eval_from_string() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = es.eval_from_string("1", "<test>").unwrap();
            let v2 = v.clone();
            es.force(&v).unwrap();
            let t = es.value_type_unforced(&v);
            assert!(t == Some(ValueType::Int));
            let t2 = es.value_type_unforced(&v2);
            assert!(t2 == Some(ValueType::Int));
            gc_now();
        })
        .unwrap();
    }

    #[test]
    fn eval_state_value_bool() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = es.eval_from_string("true", "<test>").unwrap();
            es.force(&v).unwrap();
            let t = es.value_type_unforced(&v);
            assert!(t == Some(ValueType::Bool));
            let b = es.require_bool(&v).unwrap();
            assert!(b);

            let v = es.eval_from_string("false", "<test>").unwrap();
            es.require_bool(&v).unwrap();
            let b = es.require_bool(&v).unwrap();
            assert!(!b);
        })
        .unwrap();
    }

    #[test]
    #[cfg(nix_at_least = "2.36.0pre")]
    fn eval_state_builder_set_setting_null_byte() {
        gc_registering_current_thread(|| {
            let error = |key, value| {
                let builder = EvalStateBuilder::new(Store::open(None, []).unwrap()).unwrap();
                format!("{:#}", builder.set_setting(key, value).err().unwrap())
            };
            assert_eq!(
                error("a\0b", "c"),
                r#"EvalStateBuilder::set_setting: key "a\0b" contains null byte: nul byte found in provided data at position: 1"#
            );
            assert_eq!(
                error("a", "b\0c"),
                r#"EvalStateBuilder::set_setting: value "b\0c" contains null byte: nul byte found in provided data at position: 1"#
            );
        })
        .unwrap();
    }

    #[test]
    #[cfg(nix_at_least = "2.36.0pre" /* eval_state_builder_set_setting */)]
    fn eval_state_builder_set_setting() {
        // Test whether setting eval settings via the C-api actually apply.
        gc_registering_current_thread(|| {
            // Presence of builtins.currentSystem is used as an indicater whether pure-eval is used or not.
            fn has_current_system(es: &mut EvalState) -> bool {
                let v = es
                    .eval_from_string("builtins ? currentSystem", "<test>")
                    .unwrap();
                es.force(&v).unwrap();
                es.require_bool(&v).unwrap()
            }

            // A builder with no settings evaluates impurely.
            let mut impure = EvalStateBuilder::new(Store::open(None, HashMap::new()).unwrap())
                .unwrap()
                .build()
                .unwrap();
            assert!(has_current_system(&mut impure));

            // A builder with pure-eval applied has no builtins.currentSystem
            let builder = EvalStateBuilder::new(Store::open(None, HashMap::new()).unwrap())
                .unwrap()
                .set_setting("pure-eval", "true")
                .unwrap();
            let mut pure = builder.build().unwrap();
            assert!(!has_current_system(&mut pure));

            // An unknown setting errors out on build.
            let unknown = EvalStateBuilder::new(Store::open(None, HashMap::new()).unwrap())
                .unwrap()
                .set_setting("not-a-nix-setting", "x")
                .unwrap()
                .build();
            assert!(unknown.is_err());
        })
        .unwrap();
    }

    #[test]
    fn eval_state_value_int() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = es.eval_from_string("1", "<test>").unwrap();
            es.force(&v).unwrap();
            let t = es.value_type(&v).unwrap();
            assert!(t == ValueType::Int);
            let i = es.require_int(&v).unwrap();
            assert!(i == 1);
        })
        .unwrap();
    }

    #[test]
    fn eval_state_require_int_forces_thunk() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let f = es.eval_from_string("x: x + 1", "<test>").unwrap();
            let a = es.eval_from_string("2", "<test>").unwrap();
            let v = es.new_value_apply(&f, &a).unwrap();
            let t = es.value_type_unforced(&v);
            assert!(t.is_none());
            let i = es.require_int(&v).unwrap();
            assert!(i == 3);
        })
        .unwrap();
    }

    #[test]
    fn eval_state_require_bool_forces_thunk() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let f = es.eval_from_string("x: !x", "<test>").unwrap();
            let a = es.eval_from_string("true", "<test>").unwrap();
            let v = es.new_value_apply(&f, &a).unwrap();
            let t = es.value_type_unforced(&v);
            assert!(t.is_none());
            let i = es.require_bool(&v).unwrap();
            assert!(!i);
        })
        .unwrap();
    }

    /// A helper that turns an expression into a thunk.
    fn make_thunk(es: &mut EvalState, expr: &str) -> Value {
        // This would be silly in real code, but it works for the current Nix implementation.
        // A Nix implementation that applies the identity function eagerly would be a valid
        // Nix implementation, but annoying because we'll have to change this helper to do
        // something more complicated that isn't optimized away.
        let f = es.eval_from_string("x: x", "<test>").unwrap();
        let v = es.eval_from_string(expr, "<test>").unwrap();
        es.new_value_apply(&f, &v).unwrap()
    }

    #[test]
    fn make_thunk_helper_works() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = make_thunk(&mut es, "1");
            let t = es.value_type_unforced(&v);
            assert!(t.is_none());
        })
        .unwrap();
    }

    /// Asserts that the error text of `e` ends in a line that contains `message`.
    ///
    /// The lines before the last are the Nix trace, which can quote the `abort` expression, so
    /// they are not searched. The rest of the last line is Nix's wording, which the test does
    /// not pin.
    #[track_caller]
    fn assert_aborted_with(e: &anyhow::Error, message: &str) {
        let s = format!("{e:#}");
        let last = s.lines().last().unwrap();
        assert!(
            last.contains(message),
            "the last line does not contain {message:?}: {s}"
        );
    }

    /// Returns a thunk that aborts with `message` when forced.
    fn make_abort_thunk(es: &mut EvalState, message: &str) -> Value {
        let f = es
            .eval_from_string(&format!("_: abort \"{message}\""), "<test>")
            .unwrap();
        es.new_value_apply(&f, &f).unwrap()
    }

    #[test]
    fn eval_state_value_type_failed_thunk_rethrows() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = make_abort_thunk(&mut es, "test failed thunk abort message");
            for _ in 0..2 {
                let e = es.require_int(&v).err().unwrap();
                assert_aborted_with(&e, "test failed thunk abort message");
                assert!(es.value_type_unforced(&v).is_none());
            }
        })
        .unwrap();
    }

    #[test]
    #[cfg(nix_at_least = "2.34.0pre")]
    fn eval_state_value_type_failed_thunk_retries_recoverable_error() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, []).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let call_count = std::cell::Cell::new(0u32);
            let v = es
                .new_value_thunk(
                    "recoverable_test",
                    Box::new(move |es: &mut EvalState| {
                        let count = call_count.get();
                        call_count.set(count + 1);
                        if count == 0 {
                            Err(primop::RecoverableError::new("transient failure").into())
                        } else {
                            es.new_value_int(42)
                        }
                    }),
                )
                .unwrap();
            let e = es.require_int(&v).err().unwrap();
            assert!(
                e.to_string().contains("transient failure"),
                "unexpected error: {e:#}"
            );
            assert!(es.value_type_unforced(&v).is_none());
            assert_eq!(es.require_int(&v).unwrap(), 42);
        })
        .unwrap();
    }

    #[test]
    fn eval_state_value_attrs_names_empty() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = es.eval_from_string("{ }", "<test>").unwrap();
            es.force(&v).unwrap();
            let t = es.value_type_unforced(&v);
            assert!(t == Some(ValueType::AttrSet));
            let attrs = es.require_attrs_names_unsorted(&v).unwrap();
            assert_eq!(attrs.len(), 0);
        })
        .unwrap()
    }

    #[test]
    fn eval_state_require_attrs_names_unsorted_forces_thunk() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = make_thunk(&mut es, "{ a = 1; b = 2; }");
            let t = es.value_type_unforced(&v);
            assert!(t.is_none());
            let attrs = es.require_attrs_names_unsorted(&v).unwrap();
            assert_eq!(attrs.len(), 2);
        })
        .unwrap()
    }

    #[test]
    fn eval_state_require_attrs_names_unsorted_bad_type() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = es.eval_from_string("1", "<test>").unwrap();
            es.force(&v).unwrap();
            let r = es.require_attrs_names_unsorted(&v);
            assert!(r.is_err());
            assert_eq!(
                r.unwrap_err().to_string(),
                "expected an attrset, but got a Int"
            );
        })
        .unwrap()
    }

    #[test]
    fn eval_state_value_attrs_names_example() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let expr = r#"{ a = throw "nope a"; b = throw "nope b"; }"#;
            let v = es.eval_from_string(expr, "<test>").unwrap();
            let attrs = es.require_attrs_names(&v).unwrap();
            assert_eq!(attrs.len(), 2);
            assert_eq!(attrs[0], "a");
            assert_eq!(attrs[1], "b");
        })
        .unwrap();
    }

    /// An attribute set whose sorted names differ between orders that agree on ASCII.
    /// By signed `char`, `é`, U+FFFD and U+1F600 sort before `Z`, because their bytes are 0x80 and above.
    /// By UTF-16 code unit, U+1F600 (a surrogate pair from 0xD83D) sorts before U+FFFD.
    const ATTRS_ORDER_EXAMPLE: &str =
        // Nix has no escape for U+FFFD, so the Rust literal puts the character itself into the Nix source.
        "{ \"😀\" = 1; \"z\" = 2; \"\u{FFFD}\" = 3; \"é\" = 4; \"aa\" = 5; \"Z\" = 6; \"\" = 7; \"a\" = 8; }";

    /// The expected names of [`ATTRS_ORDER_EXAMPLE`], in byte order.
    fn attrs_order_example_names() -> Vec<String> {
        ["", "Z", "a", "aa", "z", "é", "\u{FFFD}", "😀"]
            .map(String::from)
            .to_vec()
    }

    /// `builtins.attrNames` of `expr`, as Nix sorts it.
    fn nix_attr_names(es: &mut EvalState, expr: &str) -> Vec<String> {
        let v = es
            .eval_from_string(&format!("builtins.attrNames ({expr})"), "<test>")
            .unwrap();
        let elems: Vec<Value> = es.require_list_strict(&v).unwrap();
        elems
            .iter()
            .map(|e| es.require_string(e).unwrap())
            .collect()
    }

    #[test]
    fn eval_state_require_attrs_names_order_matches_nix() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            assert_eq!(
                nix_attr_names(&mut es, ATTRS_ORDER_EXAMPLE),
                attrs_order_example_names()
            );
            let v = es.eval_from_string(ATTRS_ORDER_EXAMPLE, "<test>").unwrap();
            assert_eq!(
                es.require_attrs_names(&v).unwrap(),
                attrs_order_example_names()
            );
            #[cfg(nix_at_least = "2.32")]
            {
                let attrs: Vec<(String, Value)> = es.require_attrs(&v).unwrap();
                let names: Vec<String> = attrs.into_iter().map(|(n, _)| n).collect();
                assert_eq!(names, attrs_order_example_names());
            }
        })
        .unwrap();
    }

    #[test]
    fn eval_state_require_attrs_select_strict() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let expr = r#"{ a = "aye"; b = "bee"; }"#;
            let v = es.eval_from_string(expr, "<test>").unwrap();
            let a = es.require_attrs_select_strict(&v, "a").unwrap();
            let b = es.require_attrs_select_strict(&v, "b").unwrap();
            assert_eq!(es.require_string(&a).unwrap(), "aye");
            assert_eq!(es.require_string(&b).unwrap(), "bee");
            let missing = es.require_attrs_select_strict(&v, "c");
            match missing {
                Ok(_) => panic!("expected an error"),
                Err(e) => {
                    let s = format!("{e:#}");
                    if !s.contains("attribute `c` not found") {
                        eprintln!("unexpected error message: {}", s);
                        panic!();
                    }
                }
            }
        })
        .unwrap()
    }

    #[test]
    fn eval_state_require_attrs_select_strict_forces_thunk() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let expr = r#"{ a = "aye"; b = "bee"; }"#;
            let v = make_thunk(&mut es, expr);
            assert!(es.value_type_unforced(&v).is_none());
            let r = es.require_attrs_select_strict(&v, "a");
            assert!(r.is_ok());
        })
        .unwrap()
    }

    #[test]
    fn eval_state_require_attrs_select_strict_error() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let expr = r#"{ a = throw "oh no the error"; }"#;
            let v = es.eval_from_string(expr, "<test>").unwrap();
            let r = es.require_attrs_select_strict(&v, "a");
            match r {
                Ok(_) => panic!("expected an error"),
                Err(e) => {
                    if !e.to_string().contains("oh no the error") {
                        eprintln!("unexpected error message: {}", e);
                        panic!();
                    }
                }
            }
        })
        .unwrap()
    }

    #[test]
    fn eval_state_require_attrs_select_opt_strict() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let expr = r#"{ a = "aye"; b = "bee"; }"#;
            let v = es.eval_from_string(expr, "<test>").unwrap();
            let a = es
                .require_attrs_select_opt_strict(&v, "a")
                .unwrap()
                .unwrap();
            let b = es
                .require_attrs_select_opt_strict(&v, "b")
                .unwrap()
                .unwrap();
            assert_eq!(es.require_string(&a).unwrap(), "aye");
            assert_eq!(es.require_string(&b).unwrap(), "bee");
            let c = es.require_attrs_select_opt_strict(&v, "c").unwrap();
            assert!(c.is_none());
        })
        .unwrap()
    }

    #[test]
    fn eval_state_require_attrs_select_opt_strict_forces_thunk() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let expr = r#"{ a = "aye"; b = "bee"; }"#;
            let v = make_thunk(&mut es, expr);
            assert!(es.value_type_unforced(&v).is_none());
            let r = es.require_attrs_select_opt_strict(&v, "a");
            assert!(r.is_ok());
        })
        .unwrap()
    }

    #[test]
    fn eval_state_require_attrs_select_opt_strict_error() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let expr = r#"{ a = throw "oh no the error"; }"#;
            let v = es.eval_from_string(expr, "<test>").unwrap();
            let r = es.require_attrs_select_opt_strict(&v, "a");
            match r {
                Ok(_) => panic!("expected an error"),
                Err(e) => {
                    if !e.to_string().contains("oh no the error") {
                        eprintln!("unexpected error message: {}", e);
                        panic!();
                    }
                }
            }
        })
        .unwrap()
    }

    const ATTRS_EXAMPLE_1: &str =
        r#"{ foo = abort "test attribute foo's abort message"; bar = 1; "a.b" = 2; "" = 3; }"#;

    const FOO_ABORT_MESSAGE: &str = "test attribute foo's abort message";

    #[test]
    fn eval_state_require_attrs_select_strict_forces_value() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = es.eval_from_string(ATTRS_EXAMPLE_1, "<test>").unwrap();
            let e = es.require_attrs_select_strict(&v, "foo").err().unwrap();
            assert_aborted_with(&e, FOO_ABORT_MESSAGE);
            let e = es.require_attrs_select_opt_strict(&v, "foo").err().unwrap();
            assert_aborted_with(&e, FOO_ABORT_MESSAGE);
        })
        .unwrap()
    }

    #[test]
    fn eval_state_require_attrs_select_strict_forces_value_to_whnf() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = es
                .eval_from_string(
                    r#"{ a = [ (abort "test nested abort message") ]; }"#,
                    "<test>",
                )
                .unwrap();
            let a = es.require_attrs_select_strict(&v, "a").unwrap();
            assert_eq!(es.require_list_size(&a).unwrap(), 1);
            let a = es
                .require_attrs_select_opt_strict(&v, "a")
                .unwrap()
                .unwrap();
            assert_eq!(es.require_list_size(&a).unwrap(), 1);
        })
        .unwrap()
    }

    #[test]
    fn eval_state_require_attrs_select_strict_quoted_names() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = es.eval_from_string(ATTRS_EXAMPLE_1, "<test>").unwrap();
            let a_b = es.require_attrs_select_strict(&v, "a.b").unwrap();
            assert_eq!(es.require_int(&a_b).unwrap(), 2);
            let empty = es.require_attrs_select_strict(&v, "").unwrap();
            assert_eq!(es.require_int(&empty).unwrap(), 3);
            let a_b = es
                .require_attrs_select_opt_strict(&v, "a.b")
                .unwrap()
                .unwrap();
            assert_eq!(es.require_int(&a_b).unwrap(), 2);
            let empty = es.require_attrs_select_opt_strict(&v, "").unwrap().unwrap();
            assert_eq!(es.require_int(&empty).unwrap(), 3);
        })
        .unwrap()
    }

    #[test]
    fn eval_state_require_attrs_select_strict_attrs_thunk_aborts() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = make_abort_thunk(&mut es, "test strict attrs abort message");
            let e = es.require_attrs_select_strict(&v, "a").err().unwrap();
            assert_aborted_with(&e, "test strict attrs abort message");
            let e = es.require_attrs_select_opt_strict(&v, "a").err().unwrap();
            assert_aborted_with(&e, "test strict attrs abort message");
        })
        .unwrap()
    }

    #[test]
    fn eval_state_require_attrs_select_strict_nul_in_name() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = es.eval_from_string(ATTRS_EXAMPLE_1, "<test>").unwrap();
            let e = es.require_attrs_select_strict(&v, "a\0b").err().unwrap();
            assert_eq!(
                format!("{e:#}"),
                "require_attrs_select_strict: attrName contains null byte: nul byte found in provided data at position: 1"
            );
            let e = es
                .require_attrs_select_opt_strict(&v, "a\0b")
                .err()
                .unwrap();
            assert_eq!(
                format!("{e:#}"),
                "require_attrs_select_opt_strict: attrName contains null byte: nul byte found in provided data at position: 1"
            );
        })
        .unwrap()
    }

    #[test]
    fn eval_state_require_attrs_names_invalid_utf8() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = es
                .eval_from_string(r#"{ ${builtins.substring 0 1 "é"} = 1; }"#, "<test>")
                .unwrap();
            let e = es.require_attrs_names(&v).err().unwrap();
            assert_eq!(
                format!("{e:#}"),
                "Nix attrset key is not valid UTF-8: incomplete utf-8 byte sequence from index 0"
            );
        })
        .unwrap()
    }

    #[test]
    #[cfg(nix_at_least = "2.32")]
    fn eval_state_require_attrs_select_does_not_force_value() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = es.eval_from_string(ATTRS_EXAMPLE_1, "<test>").unwrap();
            let foo = es.require_attrs_select(&v, "foo").unwrap();
            let e = es.force(&foo).err().unwrap();
            assert_aborted_with(&e, FOO_ABORT_MESSAGE);
            let bar = es.require_attrs_select(&v, "bar").unwrap();
            assert_eq!(es.require_int(&bar).unwrap(), 1);
        })
        .unwrap()
    }

    #[test]
    #[cfg(nix_at_least = "2.32")]
    fn eval_state_require_attrs_select_opt_does_not_force_value() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = es.eval_from_string(ATTRS_EXAMPLE_1, "<test>").unwrap();
            let foo = es.require_attrs_select_opt(&v, "foo").unwrap().unwrap();
            let e = es.force(&foo).err().unwrap();
            assert_aborted_with(&e, FOO_ABORT_MESSAGE);
            let bar = es.require_attrs_select_opt(&v, "bar").unwrap().unwrap();
            assert_eq!(es.require_int(&bar).unwrap(), 1);
        })
        .unwrap()
    }

    #[test]
    #[cfg(nix_at_least = "2.32")]
    fn eval_state_require_attrs_select_absent() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = es.eval_from_string(ATTRS_EXAMPLE_1, "<test>").unwrap();
            let lazy = es.require_attrs_select(&v, "c").err().unwrap();
            let strict = es.require_attrs_select_strict(&v, "c").err().unwrap();
            assert_eq!(format!("{lazy:#}"), "attribute `c` not found");
            assert_eq!(format!("{strict:#}"), "attribute `c` not found");
            assert!(es.require_attrs_select_opt(&v, "c").unwrap().is_none());
            assert!(es
                .require_attrs_select_opt_strict(&v, "c")
                .unwrap()
                .is_none());
        })
        .unwrap()
    }

    #[test]
    #[cfg(nix_at_least = "2.32")]
    fn eval_state_require_attrs_select_quoted_names() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = es.eval_from_string(ATTRS_EXAMPLE_1, "<test>").unwrap();
            let a_b = es.require_attrs_select(&v, "a.b").unwrap();
            assert_eq!(es.require_int(&a_b).unwrap(), 2);
            let empty = es.require_attrs_select(&v, "").unwrap();
            assert_eq!(es.require_int(&empty).unwrap(), 3);
            let a_b = es.require_attrs_select_opt(&v, "a.b").unwrap().unwrap();
            assert_eq!(es.require_int(&a_b).unwrap(), 2);
            let empty = es.require_attrs_select_opt(&v, "").unwrap().unwrap();
            assert_eq!(es.require_int(&empty).unwrap(), 3);
        })
        .unwrap()
    }

    #[test]
    #[cfg(nix_at_least = "2.32")]
    fn eval_state_require_attrs_select_not_attrs() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = es.eval_from_string("[ 1 ]", "<test>").unwrap();
            let e = es.require_attrs_select(&v, "a").err().unwrap();
            assert_eq!(format!("{e:#}"), "expected an attrset, but got a List");
            let e = es.require_attrs_select_opt(&v, "a").err().unwrap();
            assert_eq!(format!("{e:#}"), "expected an attrset, but got a List");
        })
        .unwrap()
    }

    #[test]
    #[cfg(nix_at_least = "2.32")]
    fn eval_state_require_attrs_select_attrs_thunk_aborts() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = make_abort_thunk(&mut es, "test attrs abort message");
            let e = es.require_attrs_select(&v, "a").err().unwrap();
            assert_aborted_with(&e, "test attrs abort message");
            let e = es.require_attrs_select_opt(&v, "a").err().unwrap();
            assert_aborted_with(&e, "test attrs abort message");
        })
        .unwrap()
    }

    #[test]
    #[cfg(nix_at_least = "2.32")]
    fn eval_state_require_attrs_select_nul_in_name() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = es.eval_from_string(ATTRS_EXAMPLE_1, "<test>").unwrap();
            let e = es.require_attrs_select(&v, "a\0b").err().unwrap();
            assert_eq!(
                format!("{e:#}"),
                "require_attrs_select: attrName contains null byte: nul byte found in provided data at position: 1"
            );
            let e = es.require_attrs_select_opt(&v, "a\0b").err().unwrap();
            assert_eq!(
                format!("{e:#}"),
                "require_attrs_select_opt: attrName contains null byte: nul byte found in provided data at position: 1"
            );
        })
        .unwrap()
    }

    #[test]
    #[cfg(nix_at_least = "2.32")]
    fn eval_state_require_attrs_select_idx_unsorted_does_not_force_value() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = es.eval_from_string(ATTRS_EXAMPLE_1, "<test>").unwrap();
            let names = es.require_attrs_names_unsorted(&v).unwrap();
            let mut selected_names = Vec::new();
            for (i, expected_name) in names.iter().enumerate() {
                let (name, value) = es.require_attrs_select_idx_unsorted(&v, i as u32).unwrap();
                assert_eq!(&name, expected_name);
                selected_names.push(name.clone());
                match name.as_str() {
                    "foo" => {
                        let e = es.force(&value).err().unwrap();
                        assert_aborted_with(&e, FOO_ABORT_MESSAGE);
                    }
                    "bar" => assert_eq!(es.require_int(&value).unwrap(), 1),
                    "a.b" => assert_eq!(es.require_int(&value).unwrap(), 2),
                    "" => assert_eq!(es.require_int(&value).unwrap(), 3),
                    _ => panic!("unexpected attribute name: {name}"),
                }
            }
            selected_names.sort();
            assert_eq!(selected_names, vec!["", "a.b", "bar", "foo"]);
        })
        .unwrap()
    }

    #[test]
    #[cfg(nix_at_least = "2.32")]
    fn eval_state_require_attrs_select_idx_unsorted_invalid_utf8() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = es
                .eval_from_string(r#"{ ${builtins.substring 0 1 "é"} = 1; }"#, "<test>")
                .unwrap();
            let e = es.require_attrs_select_idx_unsorted(&v, 0).err().unwrap();
            assert_eq!(
                format!("{e:#}"),
                "Nix attrset key is not valid UTF-8: incomplete utf-8 byte sequence from index 0"
            );
        })
        .unwrap()
    }

    #[test]
    #[cfg(nix_at_least = "2.32")]
    fn eval_state_require_attrs_select_idx_unsorted_out_of_bounds() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = es.eval_from_string(ATTRS_EXAMPLE_1, "<test>").unwrap();
            let e = es.require_attrs_select_idx_unsorted(&v, 4).err().unwrap();
            assert_eq!(format!("{e:#}"), "attribute index 4 is out of bounds");
            let e = es
                .require_attrs_select_idx_unsorted(&v, u32::MAX)
                .err()
                .unwrap();
            assert_eq!(
                format!("{e:#}"),
                "attribute index 4294967295 is out of bounds"
            );
        })
        .unwrap()
    }

    #[test]
    #[cfg(nix_at_least = "2.32")]
    fn eval_state_require_attrs_select_idx_unsorted_errors() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = es.eval_from_string("[ ]", "<test>").unwrap();
            let e = es.require_attrs_select_idx_unsorted(&v, 0).err().unwrap();
            assert_eq!(format!("{e:#}"), "expected an attrset, but got a List");

            let v = make_abort_thunk(&mut es, "test idx abort message");
            let e = es.require_attrs_select_idx_unsorted(&v, 0).err().unwrap();
            assert_aborted_with(&e, "test idx abort message");
        })
        .unwrap()
    }

    #[test]
    fn eval_state_require_attrs_has() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = es.eval_from_string(ATTRS_EXAMPLE_1, "<test>").unwrap();
            assert!(es.require_attrs_has(&v, "bar").unwrap());
            assert!(!es.require_attrs_has(&v, "c").unwrap());
            // Does not evaluate the attribute value
            assert!(es.require_attrs_has(&v, "foo").unwrap());
            assert!(es.require_attrs_has(&v, "a.b").unwrap());
            assert!(es.require_attrs_has(&v, "").unwrap());
            assert!(!es.require_attrs_has(&v, "a").unwrap());
        })
        .unwrap()
    }

    #[test]
    fn eval_state_require_attrs_has_forces_attrs() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = make_thunk(&mut es, "{ a = 1; }");
            assert!(es.value_type_unforced(&v).is_none());
            assert!(es.require_attrs_has(&v, "a").unwrap());
        })
        .unwrap()
    }

    #[test]
    fn eval_state_require_attrs_has_errors() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = es.eval_from_string("[ ]", "<test>").unwrap();
            let e = es.require_attrs_has(&v, "a").err().unwrap();
            assert_eq!(format!("{e:#}"), "expected an attrset, but got a List");

            let v = make_abort_thunk(&mut es, "test has abort message");
            let e = es.require_attrs_has(&v, "a").err().unwrap();
            assert_aborted_with(&e, "test has abort message");

            let v = es.eval_from_string(ATTRS_EXAMPLE_1, "<test>").unwrap();
            let e = es.require_attrs_has(&v, "a\0b").err().unwrap();
            assert_eq!(
                format!("{e:#}"),
                "require_attrs_has: attrName contains null byte: nul byte found in provided data at position: 1"
            );
        })
        .unwrap()
    }

    #[test]
    #[cfg(nix_at_least = "2.32")]
    fn eval_state_require_attrs_does_not_force_values() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = es.eval_from_string(ATTRS_EXAMPLE_1, "<test>").unwrap();
            let attrs: Vec<(String, Value)> = es.require_attrs(&v).unwrap();
            let names: Vec<&str> = attrs.iter().map(|(n, _)| n.as_str()).collect();
            assert_eq!(names, vec!["", "a.b", "bar", "foo"]);
            assert_eq!(es.require_int(&attrs[0].1).unwrap(), 3);
            assert_eq!(es.require_int(&attrs[1].1).unwrap(), 2);
            assert_eq!(es.require_int(&attrs[2].1).unwrap(), 1);
            let e = es.force(&attrs[3].1).err().unwrap();
            assert_aborted_with(&e, FOO_ABORT_MESSAGE);
        })
        .unwrap()
    }

    #[test]
    #[cfg(nix_at_least = "2.32")]
    fn eval_state_require_attrs_container() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = es.eval_from_string(ATTRS_EXAMPLE_1, "<test>").unwrap();
            let attrs: std::collections::BTreeMap<String, Value> = es.require_attrs(&v).unwrap();
            let names: Vec<&str> = attrs.keys().map(String::as_str).collect();
            assert_eq!(names, vec!["", "a.b", "bar", "foo"]);
            assert_eq!(es.require_int(&attrs["a.b"]).unwrap(), 2);
        })
        .unwrap()
    }

    #[test]
    #[cfg(nix_at_least = "2.32")]
    fn eval_state_require_attrs_empty() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = es.eval_from_string("{ }", "<test>").unwrap();
            let attrs: Vec<(String, Value)> = es.require_attrs(&v).unwrap();
            assert!(attrs.is_empty());
        })
        .unwrap()
    }

    #[test]
    #[cfg(nix_at_least = "2.32")]
    fn eval_state_require_attrs_forces_attrs() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = make_thunk(&mut es, "{ a = 1; }");
            assert!(es.value_type_unforced(&v).is_none());
            let attrs: Vec<(String, Value)> = es.require_attrs(&v).unwrap();
            assert_eq!(attrs.len(), 1);
            assert_eq!(attrs[0].0, "a");
            assert_eq!(es.require_int(&attrs[0].1).unwrap(), 1);
        })
        .unwrap()
    }

    #[test]
    #[cfg(nix_at_least = "2.32")]
    fn eval_state_require_attrs_errors() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = es.eval_from_string("[ ]", "<test>").unwrap();
            let e = es.require_attrs::<Vec<_>>(&v).err().unwrap();
            assert_eq!(format!("{e:#}"), "expected an attrset, but got a List");

            let v = make_abort_thunk(&mut es, "test require_attrs abort message");
            let e = es.require_attrs::<Vec<_>>(&v).err().unwrap();
            assert_aborted_with(&e, "test require_attrs abort message");

            let v = es
                .eval_from_string(r#"{ ${builtins.substring 0 1 "é"} = 1; }"#, "<test>")
                .unwrap();
            let e = es.require_attrs::<Vec<_>>(&v).err().unwrap();
            assert_eq!(
                format!("{e:#}"),
                "Nix attrset key is not valid UTF-8: incomplete utf-8 byte sequence from index 0"
            );
        })
        .unwrap()
    }

    #[test]
    fn eval_state_value_string() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = es.eval_from_string("\"hello\"", "<test>").unwrap();
            es.force(&v).unwrap();
            let t = es.value_type_unforced(&v);
            assert!(t == Some(ValueType::String));
            let s = es.require_string(&v).unwrap();
            assert!(s == "hello");
        })
        .unwrap();
    }

    #[test]
    fn eval_state_value_string_forces_thunk() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = make_thunk(&mut es, "\"hello\"");
            assert!(es.value_type_unforced(&v).is_none());
            let s = es.require_string(&v).unwrap();
            assert!(s == "hello");
        })
        .unwrap();
    }

    #[test]
    fn eval_state_value_string_unexpected_bool() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = es.eval_from_string("true", "<test>").unwrap();
            es.force(&v).unwrap();
            let r = es.require_string(&v);
            assert!(r.is_err());
            // TODO: safe print value (like Nix would)
            assert_eq!(
                r.unwrap_err().to_string(),
                "expected a string, but got a Bool"
            );
        })
        .unwrap()
    }

    #[test]
    fn eval_state_value_string_unexpected_path_value() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = es.eval_from_string("/foo", "<test>").unwrap();
            es.force(&v).unwrap();
            let r = es.require_string(&v);
            assert!(r.is_err());
            assert_eq!(
                r.unwrap_err().to_string(),
                "expected a string, but got a Path"
            );
        })
        .unwrap()
    }

    #[test]
    fn eval_state_value_string_bad_utf() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = es
                .eval_from_string("builtins.substring 0 1 \"ü\"", "<test>")
                .unwrap();
            es.force(&v).unwrap();
            let t = es.value_type_unforced(&v);
            assert!(t == Some(ValueType::String));
            let r = es.require_string(&v);
            assert!(r.is_err());
            assert!(r
                .unwrap_err()
                .to_string()
                .contains("Nix string is not valid UTF-8"));
        })
        .unwrap();
    }

    #[test]
    fn eval_state_value_string_unexpected_context() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = es
                .eval_from_string("(derivation { name = \"hello\"; system = \"dummy\"; builder = \"cmd.exe\"; }).outPath", "<test>")
                .unwrap();
            es.force(&v).unwrap();
            let t = es.value_type_unforced(&v);
            assert!(t == Some(ValueType::String));
            // TODO
            // let r = es.require_string_without_context(&v);
            // assert!(r.is_err());
            // assert!(r.unwrap_err().to_string().contains("unexpected context"));
        })
        .unwrap();
    }

    #[test]
    fn eval_state_new_string() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = es.new_value_str("hello").unwrap();
            es.force(&v).unwrap();
            let t = es.value_type_unforced(&v);
            assert!(t == Some(ValueType::String));
            let s = es.require_string(&v).unwrap();
            assert!(s == "hello");
        })
        .unwrap();
    }

    #[test]
    fn eval_state_new_string_empty() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = es.new_value_str("").unwrap();
            es.force(&v).unwrap();
            let t = es.value_type_unforced(&v);
            assert!(t == Some(ValueType::String));
            let s = es.require_string(&v).unwrap();
            assert!(s.is_empty());
        })
        .unwrap();
    }

    #[test]
    fn eval_state_new_string_invalid() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let r = es.new_value_str("hell\0no");
            match r {
                Ok(_) => panic!("expected an error"),
                Err(e) => {
                    if !e.to_string().contains("contains null byte") {
                        eprintln!("{}", e);
                        panic!();
                    }
                }
            }
        })
        .unwrap();
    }

    #[test]
    fn eval_state_new_int() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = es.new_value_int(42).unwrap();
            es.force(&v).unwrap();
            let t = es.value_type_unforced(&v);
            assert!(t == Some(ValueType::Int));
            let i = es.require_int(&v).unwrap();
            assert!(i == 42);
        })
        .unwrap();
    }

    #[test]
    fn eval_state_new_bool() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            for b in [true, false] {
                let v = es.new_value_bool(b).unwrap();
                assert_eq!(es.value_type(&v).unwrap(), ValueType::Bool);
                assert_eq!(es.require_bool(&v).unwrap(), b);
            }
        })
        .unwrap();
    }

    #[test]
    fn eval_state_require_bool_on_null() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = es.eval_from_string("null", "<test>").unwrap();
            assert_eq!(
                format!("{:#}", es.require_bool(&v).unwrap_err()),
                "expected a bool, but got a Null"
            );
        })
        .unwrap();
    }

    #[test]
    fn eval_state_new_null() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = es.new_value_null().unwrap();
            assert_eq!(es.value_type(&v).unwrap(), ValueType::Null);
        })
        .unwrap();
    }

    #[test]
    fn eval_state_value_null() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = es.eval_from_string("null", "<test>").unwrap();
            assert_eq!(es.value_type(&v).unwrap(), ValueType::Null);
        })
        .unwrap();
    }

    /// Float values are compared within a tolerance: the representation is Nix's concern.
    const FLOAT_TOLERANCE: f64 = 1e-9;

    #[test]
    fn eval_state_new_float() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = es.new_value_float(1.5).unwrap();
            assert_eq!(es.value_type(&v).unwrap(), ValueType::Float);
            let f = es.require_float(&v).unwrap();
            assert!((f - 1.5).abs() < FLOAT_TOLERANCE, "got {f}");
        })
        .unwrap();
    }

    #[test]
    fn eval_state_value_float() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = es.eval_from_string("1.5", "<test>").unwrap();
            assert_eq!(es.value_type(&v).unwrap(), ValueType::Float);
            let f = es.require_float(&v).unwrap();
            assert!((f - 1.5).abs() < FLOAT_TOLERANCE, "got {f}");
        })
        .unwrap();
    }

    #[test]
    fn eval_state_require_float_type_errors() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            fn err(es: &mut EvalState, v: &Value) -> String {
                format!("{:#}", es.require_float(v).unwrap_err())
            }

            let v = es.eval_from_string("1", "<test>").unwrap();
            assert_eq!(err(&mut es, &v), "expected a float, but got a Int");

            let v = es.eval_from_string("\"1.5\"", "<test>").unwrap();
            assert_eq!(err(&mut es, &v), "expected a float, but got a String");

            // An application, so that require_float is what forces the abort
            let f = es
                .eval_from_string("_: abort \"test float's abort message\"", "<test>")
                .unwrap();
            let a = es.new_value_null().unwrap();
            let v = es.new_value_apply(&f, &a).unwrap();
            // Nix renders this message; only check that it is passed through
            let e = err(&mut es, &v);
            assert!(e.contains("test float's abort message"), "got {e}");
        })
        .unwrap();
    }

    #[test]
    fn eval_state_require_system_path() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = es
                .eval_from_string("/foo/bar + \"/baz\"", "<test>")
                .unwrap();
            assert_eq!(es.value_type(&v).unwrap(), ValueType::Path);
            assert_eq!(
                es.require_system_path(&v).unwrap(),
                std::path::PathBuf::from("/foo/bar/baz")
            );
        })
        .unwrap();
    }

    #[test]
    fn eval_state_require_system_path_not_utf8() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            // The first byte of the two-byte UTF-8 encoding of "ÿ"
            let v = es
                .eval_from_string("/foo + (\"/\" + builtins.substring 0 1 \"ÿ\")", "<test>")
                .unwrap();
            assert_eq!(
                es.require_system_path(&v).unwrap(),
                std::path::PathBuf::from(OsStr::from_bytes(b"/foo/\xc3"))
            );
        })
        .unwrap();
    }

    #[test]
    fn eval_state_require_system_path_on_string() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = es.eval_from_string("\"/foo/bar\"", "<test>").unwrap();
            assert_eq!(
                format!("{:#}", es.require_system_path(&v).unwrap_err()),
                "expected a path, but got a String"
            );
        })
        .unwrap();
    }

    #[test]
    fn eval_state_value_attrset() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = es.eval_from_string("{ }", "<test>").unwrap();
            es.force(&v).unwrap();
            let t = es.value_type_unforced(&v);
            assert!(t == Some(ValueType::AttrSet));
        })
        .unwrap();
    }

    #[test]
    fn eval_state_value_list() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = es.eval_from_string("[ ]", "<test>").unwrap();
            es.force(&v).unwrap();
            let t = es.value_type_unforced(&v);
            assert!(t == Some(ValueType::List));
        })
        .unwrap();
    }

    #[test]
    fn eval_state_value_list_strict_empty() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = es.eval_from_string("[]", "<test>").unwrap();
            es.force(&v).unwrap();
            let list: Vec<Value> = es.require_list_strict(&v).unwrap();
            assert_eq!(list.len(), 0);
        })
        .unwrap();
    }

    #[test]
    fn eval_state_value_list_strict_int() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = es.eval_from_string("[42]", "<test>").unwrap();
            es.force(&v).unwrap();
            let list: Vec<Value> = es.require_list_strict(&v).unwrap();
            assert_eq!(list.len(), 1);
            assert_eq!(es.require_int(&list[0]).unwrap(), 42);
        })
        .unwrap();
    }

    #[test]
    fn eval_state_value_list_strict_int_bool() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = es.eval_from_string("[42 true]", "<test>").unwrap();
            es.force(&v).unwrap();
            let list: Vec<Value> = es.require_list_strict(&v).unwrap();
            assert_eq!(list.len(), 2);
            assert_eq!(es.require_int(&list[0]).unwrap(), 42);
            assert!(es.require_bool(&list[1]).unwrap());
        })
        .unwrap();
    }

    #[test]
    fn eval_state_value_list_strict_error() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = es.eval_from_string(r#"[(throw "_evaluated_item_")]"#, "<test>").unwrap();
            es.force(&v).unwrap();
            // This should fail because require_list_strict evaluates all elements
            let result: Result<Vec<Value>, _> = es.require_list_strict(&v);
            assert!(result.is_err());
            match result {
                Err(error_msg) => {
                    let error_str = error_msg.to_string();
                    assert!(error_str.contains("_evaluated_item_"));
                }
                Ok(_) => panic!("unexpected success. The item should have been evaluated and its error propagated.")
            }
        })
        .unwrap();
    }

    #[test]
    fn eval_state_value_list_strict_generic_container() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = es.eval_from_string("[1 2 3]", "<test>").unwrap();

            // Test with Vec
            let vec: Vec<Value> = es.require_list_strict(&v).unwrap();
            assert_eq!(vec.len(), 3);

            // Test with VecDeque
            let deque: std::collections::VecDeque<Value> = es.require_list_strict(&v).unwrap();
            assert_eq!(deque.len(), 3);

            // Verify contents are the same
            assert_eq!(es.require_int(&vec[0]).unwrap(), 1);
            assert_eq!(es.require_int(&deque[0]).unwrap(), 1);
        })
        .unwrap();
    }

    #[test]
    fn eval_state_realise_string() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let expr = r#"
                ''
                    a derivation output: ${
                        derivation { name = "letsbuild";
                            system = builtins.currentSystem;
                            builder = "/bin/sh";
                            args = [ "-c" "echo foo > $out" ];
                            }}
                    a path: ${builtins.toFile "just-a-file" "ooh file good"}
                    a derivation path by itself: ${
                        builtins.unsafeDiscardOutputDependency
                            (derivation {
                                name = "not-actually-built-yet";
                                system = builtins.currentSystem;
                                builder = "/bin/sh";
                                args = [ "-c" "echo foo > $out" ];
                            }).drvPath}
                ''
            "#;
            let v = es.eval_from_string(expr, "<test>").unwrap();
            es.force(&v).unwrap();
            let rs = es.realise_string(&v, false).unwrap();

            assert!(rs.s.starts_with("a derivation output:"));
            assert!(rs.s.contains("-letsbuild\n"));
            assert!(!rs.s.contains("-letsbuild.drv"));
            assert!(rs.s.contains("a path:"));
            assert!(rs.s.contains("-just-a-file"));
            assert!(!rs.s.contains("-just-a-file.drv"));
            assert!(!rs.s.contains("ooh file good"));
            assert!(rs.s.ends_with("-not-actually-built-yet.drv\n"));

            assert_eq!(rs.paths.len(), 3);
            let mut names: Vec<String> = rs.paths.iter().map(|p| p.name().unwrap()).collect();
            names.sort();
            assert_eq!(names[0], "just-a-file");
            assert_eq!(names[1], "letsbuild");
            assert_eq!(names[2], "not-actually-built-yet.drv");
        })
        .unwrap();
    }

    #[test]
    fn eval_state_call() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let f = es.eval_from_string("x: x + 1", "<test>").unwrap();
            let a = es.eval_from_string("2", "<test>").unwrap();
            let v = es.call(f, a).unwrap();
            es.force(&v).unwrap();
            let t = es.value_type_unforced(&v);
            assert!(t == Some(ValueType::Int));
            let i = es.require_int(&v).unwrap();
            assert!(i == 3);
        })
        .unwrap();
    }

    #[test]
    fn eval_state_call_multi() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            // This is a function that takes two arguments.
            let f = es.eval_from_string("x: y: x - y", "<test>").unwrap();
            let a = es.eval_from_string("2", "<test>").unwrap();
            let b = es.eval_from_string("3", "<test>").unwrap();
            let v = es.call_multi(&f, &[a, b]).unwrap();
            let t = es.value_type_unforced(&v);
            assert!(t == Some(ValueType::Int));
            let i = es.require_int(&v).unwrap();
            assert!(i == -1);
        })
        .unwrap();
    }

    #[test]
    fn eval_state_apply() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            // This is a function that takes two arguments.
            let f = es.eval_from_string("x: x + 1", "<test>").unwrap();
            let a = es.eval_from_string("2", "<test>").unwrap();
            let v = es.new_value_apply(&f, &a).unwrap();
            assert!(es.value_type_unforced(&v).is_none());
            es.force(&v).unwrap();
            let t = es.value_type_unforced(&v);
            assert!(t == Some(ValueType::Int));
            let i = es.require_int(&v).unwrap();
            assert!(i == 3);
        })
        .unwrap();
    }

    #[test]
    fn eval_state_call_fail_body() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let f = es.eval_from_string("x: x + 1", "<test>").unwrap();
            let a = es.eval_from_string("true", "<test>").unwrap();
            let r = es.call(f, a);
            match r {
                Ok(_) => panic!("expected an error"),
                Err(e) => {
                    if !e.to_string().contains("cannot coerce") {
                        eprintln!("{}", e);
                        panic!();
                    }
                }
            }
        })
        .unwrap();
    }

    #[test]
    fn eval_state_call_multi_fail_body() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            // This is a function that takes two arguments.
            let f = es.eval_from_string("x: y: x - y", "<test>").unwrap();
            let a = es.eval_from_string("2", "<test>").unwrap();
            let b = es.eval_from_string("true", "<test>").unwrap();
            let r = es.call_multi(&f, &[a, b]);
            match r {
                Ok(_) => panic!("expected an error"),
                Err(e) => {
                    if !e.to_string().contains("expected an integer but found") {
                        eprintln!("{}", e);
                        panic!();
                    }
                }
            }
        })
        .unwrap();
    }

    #[test]
    fn eval_state_apply_fail_body() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let f = es.eval_from_string("x: x + 1", "<test>").unwrap();
            let a = es.eval_from_string("true", "<test>").unwrap();
            // Lazy => no error
            let r = es.new_value_apply(&f, &a).unwrap();
            // Force it => error
            let res = es.force(&r);
            match res {
                Ok(_) => panic!("expected an error"),
                Err(e) => {
                    if !e.to_string().contains("cannot coerce") {
                        eprintln!("{}", e);
                        panic!();
                    }
                }
            }
        })
        .unwrap();
    }

    /// This tests the behavior of `call`, which is strict, unlike `new_value_apply`.
    #[test]
    fn eval_state_call_fail_args() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let f = es.eval_from_string("{x}: x + 1", "<test>").unwrap();
            let a = es.eval_from_string("{}", "<test>").unwrap();
            let r = es.call(f, a);
            match r {
                Ok(_) => panic!("expected an error"),
                Err(e) => {
                    if !e.to_string().contains("called without required argument") {
                        eprintln!("{}", e);
                        panic!();
                    }
                }
            }
        })
        .unwrap();
    }

    #[test]
    fn eval_state_call_multi_fail_args() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            // This is a function that takes two arguments.
            let f = es.eval_from_string("{x}: {y}: x - y", "<test>").unwrap();
            let a = es.eval_from_string("{x = 2;}", "<test>").unwrap();
            let b = es.eval_from_string("{}", "<test>").unwrap();
            let r = es.call_multi(&f, &[a, b]);
            match r {
                Ok(_) => panic!("expected an error"),
                Err(e) => {
                    if !e.to_string().contains("called without required argument") {
                        eprintln!("{}", e);
                        panic!();
                    }
                }
            }
        })
        .unwrap();
    }

    /// This tests the behavior of `new_value_apply`, which is lazy, unlike `call`.
    #[test]
    fn eval_state_apply_fail_args_lazy() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let f = es.eval_from_string("{x}: x + 1", "<test>").unwrap();
            let a = es.eval_from_string("{}", "<test>").unwrap();
            // Lazy => no error
            let r = es.new_value_apply(&f, &a).unwrap();
            // Force it => error
            let res = es.force(&r);
            match res {
                Ok(_) => panic!("expected an error"),
                Err(e) => {
                    if !e.to_string().contains("called without required argument") {
                        eprintln!("{}", e);
                        panic!();
                    }
                }
            }
        })
        .unwrap();
    }

    #[test]
    fn store_open_params() {
        gc_registering_current_thread(|| {
            let store = tempfile::tempdir().unwrap();
            let store_path = store.path().to_str().unwrap();
            let state = tempfile::tempdir().unwrap();
            let state_path = state.path().to_str().unwrap();
            let log = tempfile::tempdir().unwrap();
            let log_path = log.path().to_str().unwrap();

            let mut es = EvalState::new(
                Store::open(
                    Some("local"),
                    HashMap::from([
                        ("store", store_path),
                        ("state", state_path),
                        ("log", log_path),
                    ])
                    .iter()
                    .map(|(a, b)| (*a, *b)),
                )
                .unwrap(),
                [],
            )
            .unwrap();

            let expr = r#"
                ''
                    a derivation output: ${
                        derivation { name = "letsbuild";
                            system = builtins.currentSystem;
                            builder = "/bin/sh";
                            args = [ "-c" "echo foo > $out" ];
                            }}
                    a path: ${builtins.toFile "just-a-file" "ooh file good"}
                    a derivation path by itself: ${
                        builtins.unsafeDiscardOutputDependency
                            (derivation {
                                name = "not-actually-built-yet";
                                system = builtins.currentSystem;
                                builder = "/bin/sh";
                                args = [ "-c" "echo foo > $out" ];
                            }).drvPath}
                ''
            "#;
            let derivations: [&[u8]; 3] = [
                b"letsbuild.drv",
                b"just-a-file",
                b"not-actually-built-yet.drv",
            ];
            let _ = es.eval_from_string(expr, "<test>").unwrap();

            // assert that all three `derivations` are inside the store and the `state` directory is not empty either.
            let store_contents: Vec<_> = read_dir(store.path())
                .unwrap()
                .map(|dir_entry| dir_entry.unwrap().file_name())
                .collect();
            for derivation in derivations {
                assert!(store_contents
                    .iter()
                    .any(|f| f.as_encoded_bytes().ends_with(derivation)));
            }
            assert!(!empty(read_dir(state.path()).unwrap()));

            store.close().unwrap();
            state.close().unwrap();
            log.close().unwrap();
        })
        .unwrap();
    }

    fn empty(foldable: impl IntoIterator) -> bool {
        foldable.into_iter().all(|_| false)
    }

    #[test]
    fn eval_state_primop_anon_call() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, []).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let bias: Arc<Mutex<Int>> = Arc::new(Mutex::new(0));
            let bias_control = bias.clone();

            let primop = primop::PrimOp::new(
                primop::PrimOpMeta {
                    name: cstr!("testFunction"),
                    args: [cstr!("a"), cstr!("b")],
                    doc: cstr!("anonymous test function"),
                },
                Box::new(move |es, [a, b]| {
                    let a = es.require_int(a)?;
                    let b = es.require_int(b)?;
                    let c = *bias.lock().unwrap();
                    es.new_value_int(a + b + c)
                }),
            )
            .unwrap();

            let f = primop.to_value(&mut es).unwrap();

            {
                *bias_control.lock().unwrap() = 10;
            }
            let a = es.new_value_int(2).unwrap();
            let b = es.new_value_int(3).unwrap();
            let fa = es.call(f, a).unwrap();
            let v = es.call(fa, b).unwrap();
            es.force(&v).unwrap();
            let t = es.value_type(&v).unwrap();
            assert!(t == ValueType::Int);
            let i = es.require_int(&v).unwrap();
            assert!(i == 15);
        })
        .unwrap();
    }

    #[test]
    fn eval_state_new_value_primop() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, []).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let primop = primop::PrimOp::new(
                primop::PrimOpMeta {
                    name: cstr!("testFunction"),
                    args: [cstr!("a")],
                    doc: cstr!("test function"),
                },
                Box::new(|es, [a]| {
                    let a = es.require_int(a)?;
                    es.new_value_int(a + 1)
                }),
            )
            .unwrap();

            let f = es.new_value_primop(primop).unwrap();

            let a = es.new_value_int(2).unwrap();
            let v = es.call(f, a).unwrap();
            assert_eq!(es.require_int(&v).unwrap(), 3);
        })
        .unwrap();
    }

    /// Without `primop::compat::callback_state`, this test crashes with Nix < 2.34.1,
    /// unless the fix is backported.
    #[test]
    fn primop_evaluates_in_the_evaluator_that_called_it() {
        gc_registering_current_thread(|| {
            let new_state = |path| EvalState::new(Store::open(None, []).unwrap(), [path]).unwrap();
            // The lookup path shows which evaluator was used. There are two at the same time,
            // so that a mix-up in `callback_state` makes the test fail.
            let mut states = [
                ("first", new_state("first=/x")),
                ("second", new_state("second=/x")),
            ];
            for (name, es) in &mut states {
                let primop = primop::PrimOp::new(
                    primop::PrimOpMeta {
                        name: cstr!("testFunction"),
                        args: [cstr!("a")],
                        doc: cstr!("test function"),
                    },
                    Box::new(|es, [_a]| {
                        es.eval_from_string("(builtins.head builtins.nixPath).prefix", "<test>")
                    }),
                )
                .unwrap();
                let f = primop.to_value(es).unwrap();
                let a = es.new_value_int(2).unwrap();
                let v = es.call(f, a).unwrap();
                assert_eq!(es.require_string(&v).unwrap(), *name);
            }
        })
        .unwrap();
    }

    #[test]
    fn eval_state_primop_anon_call_throw() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, []).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let f = {
                let prim = primop::PrimOp::new(
                    primop::PrimOpMeta {
                        name: cstr!("throwingTestFunction"),
                        args: [cstr!("arg")],
                        doc: cstr!("anonymous test function"),
                    },
                    Box::new(move |es, [a]| {
                        let a = es.require_int(a)?;
                        bail!("error with arg [{}]", a);
                    }),
                )
                .unwrap();

                prim.to_value(&mut es)
            }
            .unwrap();
            let a = es.new_value_int(2).unwrap();
            let r = es.call(f, a);
            match r {
                Ok(_) => panic!("expected an error"),
                Err(e) => {
                    if !e.to_string().contains("error with arg [2]") {
                        eprintln!("unexpected error message: {}", e);
                        panic!();
                    }
                }
            }
        })
        .unwrap();
    }

    #[test]
    fn eval_state_primop_anon_call_no_args() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, []).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = es
                .new_value_thunk(
                    "test_thunk",
                    Box::new(move |es: &mut EvalState| es.new_value_int(42)),
                )
                .unwrap();
            es.force(&v).unwrap();
            let t = es.value_type(&v).unwrap();
            eprintln!("{:?}", t);
            assert!(t == ValueType::Int);
            let i = es.require_int(&v).unwrap();
            assert!(i == 42);
        })
        .unwrap();
    }

    #[test]
    fn eval_state_primop_anon_call_no_args_lazy() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, []).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = es
                .new_value_thunk(
                    "test_thunk",
                    Box::new(move |_| {
                        bail!("error message in test case eval_state_primop_anon_call_no_args_lazy")
                    }),
                )
                .unwrap();
            let r = es.force(&v);
            match r {
                Ok(_) => panic!("expected an error"),
                Err(e) => {
                    if !e.to_string().contains(
                        "error message in test case eval_state_primop_anon_call_no_args_lazy",
                    ) {
                        eprintln!("unexpected error message: {}", e);
                        panic!();
                    }
                    if !e.to_string().contains("test_thunk") {
                        eprintln!("unexpected error message: {}", e);
                        panic!();
                    }
                }
            }
        })
        .unwrap();
    }

    #[test]
    pub fn eval_state_primop_custom() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, []).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let primop = primop::PrimOp::new(
                primop::PrimOpMeta {
                    name: cstr!("frobnicate"),
                    doc: cstr!("Frobnicates widgets"),
                    args: [cstr!("x"), cstr!("y")],
                },
                Box::new(|es, args| {
                    let a = es.require_int(&args[0])?;
                    let b = es.require_int(&args[1])?;
                    es.new_value_int(a + b)
                }),
            )
            .unwrap();
            let f = primop.to_value(&mut es).unwrap();
            let a = es.new_value_int(2).unwrap();
            let b = es.new_value_int(3).unwrap();
            let fa = es.call(f, a).unwrap();
            let fb = es.call(fa, b).unwrap();
            es.force(&fb).unwrap();
            let t = es.value_type(&fb).unwrap();
            assert!(t == ValueType::Int);
            let i = es.require_int(&fb).unwrap();
            assert!(i == 5);
        })
        .unwrap();
    }

    #[test]
    pub fn eval_state_primop_custom_throw() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, []).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let primop = primop::PrimOp::new(
                primop::PrimOpMeta {
                    name: cstr!("frobnicate"),
                    doc: cstr!("Frobnicates widgets"),
                    args: [cstr!("x")],
                },
                Box::new(|_es, _args| bail!("The frob unexpectedly fizzled")),
            )
            .unwrap();
            let f = primop.to_value(&mut es).unwrap();
            let a = es.new_value_int(0).unwrap();
            match es.call(f, a) {
                Ok(_) => panic!("expected an error"),
                Err(e) => {
                    if !e.to_string().contains("The frob unexpectedly fizzled") {
                        eprintln!("unexpected error message: {}", e);
                        panic!();
                    }
                    if !e.to_string().contains("frobnicate") {
                        eprintln!("unexpected error message: {}", e);
                        panic!();
                    }
                }
            }
        })
        .unwrap();
    }

    #[test]
    pub fn eval_state_new_value_attrs_from_slice_empty() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, []).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let attrs = es.new_value_attrs([]).unwrap();
            let t = es.value_type(&attrs).unwrap();
            assert!(t == ValueType::AttrSet);
            let names = es.require_attrs_names(&attrs).unwrap();
            assert!(names.is_empty());
        })
        .unwrap();
    }

    #[test]
    pub fn eval_state_new_value_attrs_from_vec() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, []).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let attrs = {
                let a = es.new_value_int(1).unwrap();
                let b = es.new_value_int(2).unwrap();
                es.new_value_attrs(vec![("a".to_string(), a), ("b".to_string(), b)])
                    .unwrap()
            };
            let t = es.value_type(&attrs).unwrap();
            assert!(t == ValueType::AttrSet);
            let names = es.require_attrs_names(&attrs).unwrap();
            assert_eq!(names.len(), 2);
            assert_eq!(names[0], "a");
            assert_eq!(names[1], "b");
            let a = es.require_attrs_select_strict(&attrs, "a").unwrap();
            let b = es.require_attrs_select_strict(&attrs, "b").unwrap();
            let i = es.require_int(&a).unwrap();
            assert_eq!(i, 1);
            let i = es.require_int(&b).unwrap();
            assert_eq!(i, 2);
        })
        .unwrap();
    }

    #[test]
    pub fn eval_state_new_value_attrs_from_hashmap() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, []).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let attrs = {
                let a = es.new_value_int(1).unwrap();
                let b = es.new_value_int(2).unwrap();
                es.new_value_attrs(HashMap::from([("a".to_string(), a), ("b".to_string(), b)]))
                    .unwrap()
            };
            let t = es.value_type(&attrs).unwrap();
            assert!(t == ValueType::AttrSet);
            let names = es.require_attrs_names(&attrs).unwrap();
            assert_eq!(names.len(), 2);
            assert_eq!(names[0], "a");
            assert_eq!(names[1], "b");
            let a = es.require_attrs_select_strict(&attrs, "a").unwrap();
            let b = es.require_attrs_select_strict(&attrs, "b").unwrap();
            let i = es.require_int(&a).unwrap();
            assert_eq!(i, 1);
            let i = es.require_int(&b).unwrap();
            assert_eq!(i, 2);
        })
        .unwrap();
    }

    /// An iterator whose `len()` is the `len` field, independent of the number of items it yields.
    struct LyingLen<I> {
        inner: I,
        len: usize,
    }
    impl<I: Iterator> Iterator for LyingLen<I> {
        type Item = I::Item;
        fn next(&mut self) -> Option<Self::Item> {
            self.inner.next()
        }
        fn size_hint(&self) -> (usize, Option<usize>) {
            (self.len, Some(self.len))
        }
    }
    impl<I: Iterator> ExactSizeIterator for LyingLen<I> {}

    #[test]
    fn eval_state_new_value_attrs_len_too_small() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, []).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let items = vec![
                ("a".to_string(), es.new_value_int(1).unwrap()),
                ("b".to_string(), es.new_value_int(2).unwrap()),
                ("c".to_string(), es.new_value_int(3).unwrap()),
            ];
            let iter = LyingLen {
                inner: items.into_iter(),
                len: 2,
            };
            let err = es.new_value_attrs(iter).err().unwrap();
            assert_eq!(
                err.to_string(),
                "new_value_attrs: iterator yielded more items than its len() of 2"
            );
        })
        .unwrap();
    }

    #[test]
    fn eval_state_new_value_attrs_len_too_large() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, []).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let items = vec![("a".to_string(), es.new_value_int(1).unwrap())];
            let iter = LyingLen {
                inner: items.into_iter(),
                len: 2,
            };
            let err = es.new_value_attrs(iter).err().unwrap();
            assert_eq!(
                err.to_string(),
                "new_value_attrs: iterator yielded only 1 of the 2 items its len() promised"
            );
        })
        .unwrap();
    }

    #[test]
    fn eval_state_new_value_list_empty() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, []).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let list = es.new_value_list([]).unwrap();
            assert_eq!(es.value_type(&list).unwrap(), ValueType::List);
            assert_eq!(es.require_list_size(&list).unwrap(), 0);
        })
        .unwrap();
    }

    #[test]
    fn eval_state_new_value_list_one() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, []).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let a = es.new_value_int(42).unwrap();
            let list = es.new_value_list([a]).unwrap();
            assert_eq!(es.require_list_size(&list).unwrap(), 1);
            let elem = es
                .require_list_select_idx_strict(&list, 0)
                .unwrap()
                .unwrap();
            assert_eq!(es.require_int(&elem).unwrap(), 42);
        })
        .unwrap();
    }

    #[test]
    fn eval_state_new_value_list_many() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, []).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let items = (0..100)
                .map(|i| es.new_value_int(i * 10).unwrap())
                .collect::<Vec<_>>();
            let list = es.new_value_list(items).unwrap();
            assert_eq!(es.require_list_size(&list).unwrap(), 100);
            let ints: Vec<Int> = (0..100)
                .map(|i| {
                    let elem = es
                        .require_list_select_idx_strict(&list, i)
                        .unwrap()
                        .unwrap();
                    es.require_int(&elem).unwrap()
                })
                .collect();
            assert_eq!(ints, (0..100).map(|i| i * 10).collect::<Vec<Int>>());
        })
        .unwrap();
    }

    #[test]
    fn eval_state_new_value_list_every_type() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, []).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let exprs = [
                "{ a = 1; }",
                "true",
                "1.5",
                "x: x + 1",
                "1",
                "[ 2 ]",
                "null",
                "/some/path",
                "\"str\"",
            ];
            let mut items = exprs
                .iter()
                .map(|e| es.eval_from_string(e, "<test>").unwrap())
                .collect::<Vec<_>>();
            items.push(make_thunk(&mut es, "3"));
            let len = u32::try_from(items.len()).unwrap();
            let list = es.new_value_list(items).unwrap();
            let types = (0..len)
                .map(|i| {
                    let elem = es
                        .require_list_select_idx_strict(&list, i)
                        .unwrap()
                        .unwrap();
                    es.value_type(&elem).unwrap()
                })
                .collect::<Vec<_>>();
            assert_eq!(
                types,
                vec![
                    ValueType::AttrSet,
                    ValueType::Bool,
                    ValueType::Float,
                    ValueType::Function,
                    ValueType::Int,
                    ValueType::List,
                    ValueType::Null,
                    ValueType::Path,
                    ValueType::String,
                    ValueType::Int,
                ]
            );
            let check = es
                .eval_from_string(
                    r#"l:
                    assert builtins.elemAt l 0 == { a = 1; };
                    assert builtins.elemAt l 1 == true;
                    assert builtins.elemAt l 2 == 1.5;
                    # `==` is false for any two functions. Apply the function and compare the result.
                    assert builtins.elemAt l 3 1 == 2;
                    assert builtins.elemAt l 4 == 1;
                    assert builtins.elemAt l 5 == [ 2 ];
                    assert builtins.elemAt l 6 == null;
                    assert builtins.elemAt l 7 == /some/path;
                    assert builtins.elemAt l 8 == "str";
                    assert builtins.elemAt l 9 == 3;
                    null"#,
                    "<test>",
                )
                .unwrap();
            let result = es.call(check, list).unwrap();
            assert_eq!(es.value_type(&result).unwrap(), ValueType::Null);
        })
        .unwrap();
    }

    #[test]
    fn eval_state_new_value_list_does_not_force() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, []).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let a = es.new_value_int(1).unwrap();
            let f = es
                .eval_from_string("_: abort \"test element's abort message\"", "<test>")
                .unwrap();
            let null = es.eval_from_string("null", "<test>").unwrap();
            let b = es.new_value_apply(&f, &null).unwrap();
            let list = es.new_value_list([a, b]).unwrap();
            let length = es.eval_from_string("builtins.length", "<test>").unwrap();
            let n = es.call(length, list.clone()).unwrap();
            assert_eq!(es.require_int(&n).unwrap(), 2);
            // Forcing the element raises the abort. Construction and
            // `builtins.length` therefore did not force it.
            let err = es.require_list_select_idx_strict(&list, 1).err().unwrap();
            assert!(err.to_string().contains("test element's abort message"));
        })
        .unwrap();
    }

    #[test]
    fn eval_state_new_value_list_in_expression() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, []).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let items = [
                es.new_value_str("a").unwrap(),
                es.new_value_str("b").unwrap(),
                es.new_value_str("c").unwrap(),
            ];
            let list = es.new_value_list(items).unwrap();
            let f = es
                .eval_from_string(
                    "l: \"${toString (builtins.length l)}${builtins.elemAt l 1}\"",
                    "<test>",
                )
                .unwrap();
            let s = es.call(f, list).unwrap();
            assert_eq!(es.require_string(&s).unwrap(), "3b");
        })
        .unwrap();
    }

    #[test]
    fn eval_state_new_value_list_len_too_large() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, []).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let items = vec![es.new_value_int(1).unwrap(), es.new_value_int(2).unwrap()];
            let iter = LyingLen {
                inner: items.into_iter(),
                len: 3,
            };
            let err = es.new_value_list(iter).err().unwrap();
            assert_eq!(
                err.to_string(),
                "new_value_list: iterator yielded only 2 of the 3 items its len() promised"
            );
        })
        .unwrap();
    }

    #[test]
    fn eval_state_new_value_list_len_too_small() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, []).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let items = vec![
                es.new_value_int(1).unwrap(),
                es.new_value_int(2).unwrap(),
                es.new_value_int(3).unwrap(),
            ];
            let iter = LyingLen {
                inner: items.into_iter(),
                len: 2,
            };
            let err = es.new_value_list(iter).err().unwrap();
            assert_eq!(
                err.to_string(),
                "new_value_list: iterator yielded more items than its len() of 2"
            );
        })
        .unwrap();
    }

    #[test]
    #[cfg(target_pointer_width = "64")]
    fn eval_state_new_value_list_len_above_u32() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, []).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let iter = LyingLen {
                inner: std::iter::empty(),
                len: u32::MAX as usize + 1,
            };
            let err = es.new_value_list(iter).err().unwrap();
            assert_eq!(
                err.to_string(),
                "new_value_list: len() of 4294967296 does not fit the unsigned int index of nix_list_builder_insert"
            );
        })
        .unwrap();
    }

    #[test]
    fn eval_state_require_list_select_idx_strict_basic() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = es.eval_from_string("[ 10 20 30 ]", "<test>").unwrap();

            let elem0 = es.require_list_select_idx_strict(&v, 0).unwrap().unwrap();
            let elem1 = es.require_list_select_idx_strict(&v, 1).unwrap().unwrap();
            let elem2 = es.require_list_select_idx_strict(&v, 2).unwrap().unwrap();

            assert_eq!(es.require_int(&elem0).unwrap(), 10);
            assert_eq!(es.require_int(&elem1).unwrap(), 20);
            assert_eq!(es.require_int(&elem2).unwrap(), 30);
        })
        .unwrap();
    }

    #[test]
    fn eval_state_require_list_select_idx_strict_out_of_bounds() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = es.eval_from_string("[ 1 2 3 ]", "<test>").unwrap();

            let out_of_bounds = es.require_list_select_idx_strict(&v, 3).unwrap();
            assert!(out_of_bounds.is_none());

            // Test boundary case - the last valid index
            let last_elem = es.require_list_select_idx_strict(&v, 2).unwrap().unwrap();
            assert_eq!(es.require_int(&last_elem).unwrap(), 3);
        })
        .unwrap();
    }

    #[test]
    fn eval_state_require_list_select_idx_strict_empty_list() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = es.eval_from_string("[ ]", "<test>").unwrap();

            // Test that the safe version properly handles empty list access
            let elem = es.require_list_select_idx_strict(&v, 0).unwrap();
            assert!(elem.is_none());

            // Verify we can get the size of an empty list
            let size = es.require_list_size(&v).unwrap();
            assert_eq!(size, 0);
        })
        .unwrap();
    }

    #[test]
    fn eval_state_require_list_select_idx_strict_forces_thunk() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = make_thunk(&mut es, "[ 42 ]");
            assert!(es.value_type_unforced(&v).is_none());

            let elem = es.require_list_select_idx_strict(&v, 0).unwrap().unwrap();
            assert_eq!(es.require_int(&elem).unwrap(), 42);
        })
        .unwrap();
    }

    #[test]
    fn eval_state_require_list_select_idx_strict_error_element() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();

            let v = es
                .eval_from_string("[ (1 + 1) (throw \"error\") (3 + 3) ]", "<test>")
                .unwrap();

            let elem0 = es.require_list_select_idx_strict(&v, 0).unwrap().unwrap();
            assert_eq!(es.require_int(&elem0).unwrap(), 2);

            let elem2 = es.require_list_select_idx_strict(&v, 2).unwrap().unwrap();
            assert_eq!(es.require_int(&elem2).unwrap(), 6);

            let elem1_result = es.require_list_select_idx_strict(&v, 1);
            match elem1_result {
                Ok(_) => panic!("expected an error from throw during selection"),
                Err(e) => {
                    assert!(e.to_string().contains("error"));
                }
            }
        })
        .unwrap();
    }

    #[test]
    fn eval_state_require_list_select_idx_strict_wrong_type() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = es.eval_from_string("42", "<test>").unwrap();

            let r = es.require_list_select_idx_strict(&v, 0);
            match r {
                Ok(_) => panic!("expected an error"),
                Err(e) => {
                    let err_msg = e.to_string();
                    assert!(err_msg.contains("expected a list, but got a"));
                }
            }
        })
        .unwrap();
    }

    const LIST_ABORT_INT1: &str = r#"[ (abort "test list element 0 abort message") 1 ]"#;

    #[test]
    #[cfg(nix_at_least = "2.32")]
    fn eval_state_require_list_select_idx_does_not_force_element() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = es.eval_from_string(LIST_ABORT_INT1, "<test>").unwrap();
            let elem0 = es.require_list_select_idx(&v, 0).unwrap().unwrap();
            let e = es.force(&elem0).err().unwrap();
            assert_aborted_with(&e, "test list element 0 abort message");
            let elem1 = es.require_list_select_idx(&v, 1).unwrap().unwrap();
            assert_eq!(es.require_int(&elem1).unwrap(), 1);
        })
        .unwrap();
    }

    #[test]
    fn eval_state_require_list_select_idx_strict_forces_element() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = es.eval_from_string(LIST_ABORT_INT1, "<test>").unwrap();
            let e = es.require_list_select_idx_strict(&v, 0).err().unwrap();
            assert_aborted_with(&e, "test list element 0 abort message");
        })
        .unwrap();
    }

    #[test]
    fn eval_state_require_list_select_idx_strict_forces_element_to_whnf() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = es
                .eval_from_string(r#"[ [ (abort "test nested abort message") ] ]"#, "<test>")
                .unwrap();
            let elem = es.require_list_select_idx_strict(&v, 0).unwrap().unwrap();
            assert_eq!(es.require_list_size(&elem).unwrap(), 1);
        })
        .unwrap();
    }

    #[test]
    fn eval_state_require_list_select_idx_strict_list_thunk_aborts() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = make_abort_thunk(&mut es, "test strict list abort message");
            let e = es.require_list_select_idx_strict(&v, 0).err().unwrap();
            assert_aborted_with(&e, "test strict list abort message");
        })
        .unwrap();
    }

    #[test]
    #[cfg(nix_at_least = "2.32")]
    fn eval_state_require_list_select_idx_out_of_bounds() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = es.eval_from_string(LIST_ABORT_INT1, "<test>").unwrap();
            assert!(es.require_list_select_idx(&v, 2).unwrap().is_none());
            assert!(es.require_list_select_idx_strict(&v, 2).unwrap().is_none());
            assert!(es.require_list_select_idx(&v, u32::MAX).unwrap().is_none());
            assert!(es
                .require_list_select_idx_strict(&v, u32::MAX)
                .unwrap()
                .is_none());
        })
        .unwrap();
    }

    #[test]
    #[cfg(nix_at_least = "2.32")]
    fn eval_state_require_list_select_idx_not_list() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = es.eval_from_string("{ }", "<test>").unwrap();
            let e = es.require_list_select_idx(&v, 0).err().unwrap();
            assert_eq!(format!("{e:#}"), "expected a list, but got a AttrSet");
        })
        .unwrap();
    }

    #[test]
    #[cfg(nix_at_least = "2.32")]
    fn eval_state_require_list_select_idx_list_thunk_aborts() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = make_abort_thunk(&mut es, "test list abort message");
            let e = es.require_list_select_idx(&v, 0).err().unwrap();
            assert_aborted_with(&e, "test list abort message");
        })
        .unwrap();
    }

    #[test]
    fn eval_state_require_list_size_basic() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();

            let empty = es.eval_from_string("[ ]", "<test>").unwrap();
            assert_eq!(es.require_list_size(&empty).unwrap(), 0);

            let three_elem = es.eval_from_string("[ 1 2 3 ]", "<test>").unwrap();
            assert_eq!(es.require_list_size(&three_elem).unwrap(), 3);
        })
        .unwrap();
    }

    #[test]
    fn eval_state_require_list_size_forces_thunk() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = make_thunk(&mut es, "[ 1 2 3 4 5 ]");
            assert!(es.value_type_unforced(&v).is_none());

            let size = es.require_list_size(&v).unwrap();
            assert_eq!(size, 5);
        })
        .unwrap();
    }

    #[test]
    fn eval_state_require_list_size_lazy_elements() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();

            let v = es
                .eval_from_string(
                    "[ (throw \"error1\") (throw \"error2\") (throw \"error3\") ]",
                    "<test>",
                )
                .unwrap();

            let size = es.require_list_size(&v).unwrap();
            assert_eq!(size, 3);
        })
        .unwrap();
    }

    #[test]
    fn eval_state_require_list_size_wrong_type() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            let v = es.eval_from_string("\"not a list\"", "<test>").unwrap();

            let r = es.require_list_size(&v);
            match r {
                Ok(_) => panic!("expected an error"),
                Err(e) => {
                    let err_msg = e.to_string();
                    assert!(err_msg.contains("expected a list, but got a"));
                }
            }
        })
        .unwrap();
    }

    /// Test for path coercion fix (commit 8f6ec2e, <https://github.com/nixops4/nix-bindings-rust/pull/35>).
    ///
    /// This test verifies that path coercion works correctly with EvalStateBuilder.
    /// Path coercion requires readOnlyMode = false, which is loaded from global
    /// settings by calling eval_state_builder_load().
    ///
    /// # Background
    ///
    /// Without the eval_state_builder_load() call, settings from global Nix
    /// configuration are never loaded, leaving readOnlyMode = true (the default).
    /// This prevents Nix from adding paths to the store during evaluation,
    /// which could cause errors like: "error: path '/some/local/path' does not exist"
    ///
    /// # Test Coverage
    ///
    /// This test exercises store file creation:
    /// 1. builtins.toFile successfully creates files in the store
    /// 2. Files are actually written to /nix/store
    /// 3. Content is written correctly
    ///
    /// Note: This test may not reliably fail without the fix in all environments.
    /// Use eval_state_builder_loads_max_call_depth for a deterministic test.
    #[test]
    #[cfg(nix_at_least = "2.26" /* real_path, eval_state_builder_load */)]
    fn eval_state_builder_path_coercion() {
        gc_registering_current_thread(|| {
            let mut store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalStateBuilder::new(store.clone())
                .unwrap()
                .build()
                .unwrap();

            // Use builtins.toFile to create a file in the store.
            // This operation requires readOnlyMode = false to succeed.
            let expr = r#"builtins.toFile "test-file.txt" "test content""#;

            // Evaluate the expression
            let value = es.eval_from_string(expr, "<test>").unwrap();

            // Realise the string to get the path and associated store paths
            let realised = es.realise_string(&value, false).unwrap();

            // Verify we got exactly one store path
            assert_eq!(
                realised.paths.len(),
                1,
                "Expected 1 store path, got {}",
                realised.paths.len()
            );

            // Get the physical filesystem path for the store path
            // In a relocated store, this differs from realised.s
            let physical_path = store.real_path(&realised.paths[0]).unwrap();

            // Verify the store path actually exists on disk
            assert!(
                std::path::Path::new(&physical_path).exists(),
                "Store path should exist: {}",
                physical_path
            );

            // Verify the content was written correctly
            let store_content = std::fs::read_to_string(&physical_path).unwrap();
            assert_eq!(store_content, "test content");
        })
        .unwrap();
    }

    /// Test that eval_state_builder_load() loads settings.
    ///
    /// Uses max-call-depth as the test setting. The test suite sets
    /// max-call-depth = 1000 via NIX_CONFIG in setup() for the purpose of this test case.
    /// This test creates a recursive function that calls itself 1100 times.
    ///
    /// - WITH the fix: Settings are loaded, max-call-depth=1000 is enforced,
    ///   recursion fails at depth 1000
    /// - WITHOUT the fix: Settings aren't loaded, default max-call-depth=10000
    ///   is used, recursion of 1100 succeeds when it should fail
    ///
    /// Complementary to eval_state_builder_ignores_ambient_when_disabled which verifies
    /// that ambient settings are NOT loaded when disabled.
    #[test]
    #[cfg(nix_at_least = "2.26")]
    fn eval_state_builder_loads_max_call_depth() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalStateBuilder::new(store).unwrap().build().unwrap();

            // Create a recursive function that calls itself 1100 times
            // This should fail because max-call-depth is 1000 (set in setup())
            let expr = r#"
                let
                  recurse = n: if n == 0 then "done" else recurse (n - 1);
                in
                  recurse 1100
            "#;

            let result = es.eval_from_string(expr, "<test>");

            match result {
                Err(e) => {
                    let err_str = e.to_string();
                    assert!(
                        err_str.contains("max-call-depth"),
                        "Expected max-call-depth error, got: {}",
                        err_str
                    );
                }
                Ok(_) => {
                    panic!(
                        "Expected recursion to fail with max-call-depth=1000, but it succeeded. \
                         This indicates eval_state_builder_load() was not called."
                    );
                }
            }
        })
        .unwrap();
    }

    /// Test that load_ambient_settings(false) ignores the ambient environment.
    ///
    /// The test suite sets max-call-depth = 1000 via NIX_CONFIG in setup().
    /// When we disable loading ambient settings, this should be ignored and
    /// the default max-call-depth = 10000 should be used instead.
    ///
    /// Complementary to eval_state_builder_loads_max_call_depth which verifies
    /// that ambient settings ARE loaded when enabled.
    #[test]
    #[cfg(nix_at_least = "2.26")]
    fn eval_state_builder_ignores_ambient_when_disabled() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalStateBuilder::new(store)
                .unwrap()
                .load_ambient_settings(false)
                .build()
                .unwrap();

            // Create a recursive function that calls itself 1100 times
            // With ambient settings disabled, default max-call-depth=10000 is used,
            // so this should succeed (unlike eval_state_builder_loads_max_call_depth)
            let expr = r#"
                let
                  recurse = n: if n == 0 then "done" else recurse (n - 1);
                in
                  recurse 1100
            "#;

            let result = es.eval_from_string(expr, "<test>");

            match result {
                Ok(value) => {
                    // Success expected - ambient NIX_CONFIG was ignored
                    let result_str = es.require_string(&value).unwrap();
                    assert_eq!(result_str, "done");
                }
                Err(e) => {
                    panic!(
                        "Expected recursion to succeed with default max-call-depth=10000, \
                         but it failed: {}. This indicates ambient settings were not ignored.",
                        e
                    );
                }
            }
        })
        .unwrap();
    }

    #[test]
    #[cfg(nix_at_least = "2.34.0pre")]
    fn eval_state_primop_recoverable_error() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, []).unwrap();
            let mut es = EvalState::new(store, []).unwrap();

            let call_count = std::cell::Cell::new(0u32);
            let v = es
                .new_value_thunk(
                    "recoverable_test",
                    Box::new(move |es: &mut EvalState| {
                        let count = call_count.get();
                        call_count.set(count + 1);
                        if count == 0 {
                            Err(primop::RecoverableError::new("transient failure").into())
                        } else {
                            es.new_value_int(42)
                        }
                    }),
                )
                .unwrap();

            // First force should fail with the recoverable error
            let r = es.force(&v);
            assert!(r.is_err());
            assert!(
                r.unwrap_err().to_string().contains("transient failure"),
                "Error message should contain 'transient failure'"
            );

            // Second force should succeed because the error was recoverable
            es.force(&v).unwrap();
            let i = es.require_int(&v).unwrap();
            assert_eq!(i, 42);
        })
        .unwrap();
    }

    #[test]
    #[cfg(nix_at_least = "2.34.0pre")]
    fn eval_state_primop_recoverable_error_in_chain() {
        gc_registering_current_thread(|| {
            let store = Store::open(None, []).unwrap();
            let mut es = EvalState::new(store, []).unwrap();

            let call_count = std::cell::Cell::new(0u32);
            let v = es
                .new_value_thunk(
                    "recoverable_chain_test",
                    Box::new(move |es: &mut EvalState| {
                        let count = call_count.get();
                        call_count.set(count + 1);
                        if count == 0 {
                            // Wrap RecoverableError in .context(), pushing it down the chain
                            use anyhow::Context;
                            Err(primop::RecoverableError::new("transient failure"))
                                .context("wrapper context")?
                        } else {
                            es.new_value_int(42)
                        }
                    }),
                )
                .unwrap();

            // First force should fail
            let r = es.force(&v);
            assert!(r.is_err());

            // Second force should succeed if RecoverableError is found in the chain
            es.force(&v).unwrap();
            let i = es.require_int(&v).unwrap();
            assert_eq!(i, 42);
        })
        .unwrap();
    }

    // Note: `nix_register_primop` has process-global effect that persists for
    // the lifetime of the test binary. No collisions expected, but `builtins`
    // won't be pristine, depending on execution order.
    #[test]
    fn eval_state_primop_register_builtin() {
        gc_registering_current_thread(|| {
            let primop = primop::PrimOp::new(
                primop::PrimOpMeta {
                    name: cstr!("__test_answer"),
                    doc: cstr!("Returns the answer to life, the universe, and everything."),
                    args: [cstr!("_ignored")],
                },
                Box::new(|es, _args| es.new_value_int(42)),
            )
            .unwrap();
            primop.register().unwrap();

            // Fresh EvalState created *after* register — this is what
            // registered builtins must be usable from.
            let store = Store::open(None, HashMap::new()).unwrap();
            let mut es = EvalState::new(store, []).unwrap();
            // Top-level: the `__`-prefixed name is exposed in the base env.
            let v = es.eval_from_string("__test_answer null", "<test>").unwrap();
            assert_eq!(es.require_int(&v).unwrap(), 42);
            // `builtins.*`: Nix strips the leading `__` when populating it.
            let v = es
                .eval_from_string("builtins.test_answer null", "<test>")
                .unwrap();
            assert_eq!(es.require_int(&v).unwrap(), 42);
        })
        .unwrap();
    }
}
