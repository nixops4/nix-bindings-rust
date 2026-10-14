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
}

impl EvalStateUnsortedExt for EvalState {
    fn require_attrs_names_unsorted(&mut self, v: &Value) -> Result<Vec<String>> {
        self.attrs_names_unsorted(v)
    }
}
