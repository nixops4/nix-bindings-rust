//! Attribute set access in the evaluator's internal attribute order.
//!
//! Nix stores the attributes of a set in an order that depends on the evaluator's
//! internals, and does not show that order to Nix expressions. Code that depends on it
//! can behave differently between evaluations, which goes against the reproducibility
//! that Nix is for. The methods in [`EvalState`] return attributes sorted by name instead.
//!
//! The methods here skip the sorting, for callers that sort or index the attributes
//! themselves. They are available after importing [`EvalStateUnsortedExt`]:
//!
//! ```rust,no_run
//! use nix_bindings_expr::eval_state::unsorted::EvalStateUnsortedExt as _;
//! ```

use super::EvalState;
use crate::value::Value;
#[cfg(nix_at_least = "2.32")]
use crate::value::ValueType;
#[cfg(nix_at_least = "2.32")]
use anyhow::bail;
use anyhow::Result;

mod private {
    pub trait Sealed {}
    impl Sealed for super::EvalState {}
}

/// [`EvalState`] methods that give attributes in the evaluator's internal order.
///
/// See the [module documentation](self) for why these are not inherent methods.
//
// This trait is sealed, so that new methods are not a breaking change.
pub trait EvalStateUnsortedExt: private::Sealed {
    /// Like [`EvalState::require_attrs_names`], without the sorting.
    #[doc(alias = "keys_unsorted")]
    #[doc(alias = "attributes_unsorted")]
    fn require_attrs_names_unsorted(&mut self, v: &Value) -> Result<Vec<String>>;

    /// Selects an attribute name and value from an [attribute set][`crate::value::ValueType::AttrSet`] Nix value by index, without evaluating the attribute value.
    ///
    /// Forces [evaluation](https://nix.dev/manual/nix/latest/language/evaluation.html) to WHNF and verifies the value is an attribute set.
    /// The returned value may be an unevaluated [thunk](https://nix.dev/manual/nix/latest/language/evaluation.html#laziness).
    ///
    /// Returns [`Err`] if evaluation of the attribute set failed, the value is not an attribute set, the index is out of bounds, or the name is not valid UTF-8.
    /// The valid indices are `0..n`, where `n` is the length of the result of [`Self::require_attrs_names_unsorted`].
    #[cfg(nix_at_least = "2.32" /* get_attr_byidx_lazy */)]
    #[doc(alias = "nix_get_attr_byidx_lazy")]
    #[doc(alias = "get_attr_byidx_lazy")]
    fn require_attrs_select_idx_unsorted(&mut self, v: &Value, idx: u32)
        -> Result<(String, Value)>;
}

impl EvalStateUnsortedExt for EvalState {
    fn require_attrs_names_unsorted(&mut self, v: &Value) -> Result<Vec<String>> {
        self.attrs_names_unsorted(v)
    }

    #[cfg(nix_at_least = "2.32")]
    fn require_attrs_select_idx_unsorted(
        &mut self,
        v: &Value,
        idx: u32,
    ) -> Result<(String, Value)> {
        let t = self.value_type(v)?;
        if t != ValueType::AttrSet {
            bail!("expected an attrset, but got a {:?}", t);
        }
        // SAFETY: `v` is an evaluated attribute set; checked above.
        unsafe { self.get_attr_byidx_lazy(v, idx) }
    }
}
