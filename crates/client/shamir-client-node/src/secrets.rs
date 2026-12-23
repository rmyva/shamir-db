use zeroize::{Zeroize, Zeroizing};

/// Owned secret copy kept for synchronous JS reads until `clear` or drop.
pub(crate) struct Snapshot<T: Zeroize> {
    value: Option<Zeroizing<T>>,
}

impl<T: Zeroize> Snapshot<T> {
    pub(crate) fn new(value: T) -> Self {
        Self {
            value: Some(Zeroizing::new(value)),
        }
    }

    pub(crate) fn get(&self) -> Option<&T> {
        self.value.as_deref()
    }

    pub(crate) fn clear(&mut self) {
        self.value = None;
    }
}

pub(crate) fn protect<T: Zeroize>(value: T) -> Zeroizing<T> {
    Zeroizing::new(value)
}

pub(crate) fn protect_before<T: Zeroize, R, E>(
    value: T,
    validate: impl FnOnce() -> Result<R, E>,
) -> Result<(Zeroizing<T>, R), E> {
    let protected = protect(value);
    let validated = validate()?;
    Ok((protected, validated))
}
