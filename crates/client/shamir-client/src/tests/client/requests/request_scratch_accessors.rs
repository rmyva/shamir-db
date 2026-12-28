//! Test-only accessors for the thread-local request scratch slots and the
//! [`Client`] wrappers over them: a `#[cfg(test)]` child module of
//! `api/request.rs` (its file lives here to keep the `api/` folder within the
//! layout limit), so the private slot machinery stays reachable without
//! widening any visibility.

use super::*;
use crate::client::Client;

#[cfg(test)]
pub(crate) fn request_scratch_len_for_test() -> usize {
    REQ_BUF.with(|cell| cell.borrow().len())
}

#[cfg(test)]
pub(crate) fn fill_request_scratch_capacity_for_test() -> usize {
    REQ_BUF.with(|cell| {
        let mut buf = cell.borrow_mut();
        let len = buf.len();
        let capacity = buf.capacity();
        buf.resize(capacity, 0xA5);
        buf.fill(0xA5);
        buf.truncate(len);
        capacity
    })
}

/// Reads the entire allocation after its bytes have been initialized by the
/// test fill helper.
///
/// # Safety
/// The caller must have initialized every byte up to capacity with
/// `fill_request_scratch_capacity_for_test`, and must ensure no operation has
/// written beyond the original capacity (which could reallocate the buffer).
#[cfg(test)]
pub(crate) unsafe fn request_scratch_capacity_bytes_for_test(expected_capacity: usize) -> Vec<u8> {
    REQ_BUF.with(|cell| {
        let buf = cell.borrow();
        assert_eq!(
            buf.capacity(),
            expected_capacity,
            "scratch capacity changed"
        );
        // SAFETY: upheld by this function's caller: every byte in this allocation
        // was initialized, and no operation wrote beyond its original capacity.
        unsafe { std::slice::from_raw_parts(buf.as_ptr(), buf.capacity()) }.to_vec()
    })
}

#[cfg(test)]
pub(crate) fn request_body_scratch_len_for_test() -> usize {
    REQ_BODY_BUF.with(|cell| cell.borrow().len())
}

#[cfg(test)]
pub(crate) fn request_body_scratch_capacity_for_test() -> usize {
    REQ_BODY_BUF.with(|cell| cell.borrow().capacity())
}

/// Reads the entire BODY-slot allocation (see `REQ_BODY_BUF`) after the
/// [`ScratchReturn`] guard has handed it back: the `zeroize` impl on
/// `Vec` writes every capacity byte (via a full-capacity `set_len`), so the
/// whole allocation is initialized.
///
/// # Safety
/// The caller must have captured the slot's capacity beforehand and must
/// ensure no operation has grown/reallocated the buffer since (the helper
/// asserts the capacity still matches), and that every byte up to capacity
/// is initialized (guaranteed once the slot was written to and returned
/// zeroized by [`ScratchReturn`]).
#[cfg(test)]
pub(crate) unsafe fn request_body_scratch_capacity_bytes_for_test(
    expected_capacity: usize,
) -> Vec<u8> {
    REQ_BODY_BUF.with(|cell| {
        let buf = cell.borrow();
        assert_eq!(
            buf.capacity(),
            expected_capacity,
            "body scratch capacity changed"
        );
        // SAFETY: upheld by this function's caller: every byte in this allocation
        // was initialized, and no operation wrote beyond its original capacity.
        unsafe { std::slice::from_raw_parts(buf.as_ptr(), buf.capacity()) }.to_vec()
    })
}

impl Client {
    #[cfg(test)]
    pub(crate) fn request_scratch_len_for_test(&self) -> usize {
        request_scratch_len_for_test()
    }

    #[cfg(test)]
    pub(crate) fn fill_request_scratch_capacity_for_test(&self) -> usize {
        fill_request_scratch_capacity_for_test()
    }

    /// Reads request scratch allocation bytes after the test fill helper ran.
    ///
    /// # Safety
    /// The caller must have initialized all capacity bytes with
    /// `fill_request_scratch_capacity_for_test` and prevent writes past the
    /// original capacity until this read.
    #[cfg(test)]
    pub(crate) unsafe fn request_scratch_capacity_bytes_for_test(
        &self,
        expected_capacity: usize,
    ) -> Vec<u8> {
        // SAFETY: forwarded caller obligations are the helper's safety contract.
        unsafe { request_scratch_capacity_bytes_for_test(expected_capacity) }
    }

    #[cfg(test)]
    pub(crate) fn request_body_scratch_len_for_test(&self) -> usize {
        request_body_scratch_len_for_test()
    }

    #[cfg(test)]
    pub(crate) fn request_body_scratch_capacity_for_test(&self) -> usize {
        request_body_scratch_capacity_for_test()
    }

    /// Reads the BODY scratch slot's whole allocation (zeroized on the fixed
    /// code path).
    ///
    /// # Safety
    /// Same contract as [`request_body_scratch_capacity_bytes_for_test`]: the
    /// caller captured the capacity beforehand and every capacity byte is
    /// initialized (see the free function's `# Safety` section).
    #[cfg(test)]
    pub(crate) unsafe fn request_body_scratch_capacity_bytes_for_test(
        &self,
        expected_capacity: usize,
    ) -> Vec<u8> {
        // SAFETY: forwarded caller obligations are the helper's safety contract.
        unsafe { request_body_scratch_capacity_bytes_for_test(expected_capacity) }
    }
}
