mod bound;

#[cfg(test)]
mod tests;

pub(crate) use bound::{check_stack, RECURSION_DEPTH};
