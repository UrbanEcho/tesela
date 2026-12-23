//! Three-valued logic for predicates over missing data.
//!
//! `None` is "unknown": the outcome of comparing a missing value. A row is
//! selected only when its predicate is `Some(true)`, so negating a comparison
//! never selects the rows the comparison could not decide. This is the logic
//! every SQL engine applies, which keeps residual and pushed-down filters equal.

/// Whether every operand holds: false dominates, then unknown.
pub fn all(operands: impl IntoIterator<Item = Option<bool>>) -> Option<bool> {
    let mut known = true;
    for operand in operands {
        match operand {
            Some(false) => return Some(false),
            None => known = false,
            Some(true) => {}
        }
    }
    known.then_some(true)
}

/// Whether some operand holds: true dominates, then unknown.
pub fn any(operands: impl IntoIterator<Item = Option<bool>>) -> Option<bool> {
    all(operands
        .into_iter()
        .map(|operand| operand.map(|value| !value)))
    .map(|value| !value)
}
