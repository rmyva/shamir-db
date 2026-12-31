//! What became of a transaction (`ops/batch/req/transaction_info.rs`).

use shamir_query_types::batch::refusal::Effects;
use shamir_query_types::wire::WireFaultCode;

use super::read::Fault;
use super::Refusal;
use crate::json::Place;
use crate::reply::bytes::{member, Reader};
use crate::reply::walk::dictionary::Scope;
use crate::reply::walk::root::Walk;
use crate::reply::Outcome;
use crate::NamedError;

/// Members of `TransactionInfo`.
const STATUS: u64 = 1;
const REASON: u64 = 2;
const ABORT_CODE: u64 = 3;
const ERROR: u64 = 4;

/// Numbers of `TransactionStatus`.
const COMMITTED: u64 = 0;
const ABORTED: u64 = 1;

/// The refusal in the transaction at the reader; `None` when it was committed.
pub(super) fn not_committed(
    transaction: Reader<'_>,
    effects: &Effects,
    at: &Place<'_>,
) -> Result<Option<Refusal>, NamedError> {
    let number = |of: u64| -> Result<Option<u64>, NamedError> {
        let value = member(transaction, of, at)?;
        value.map(|mut value| value.number(at)).transpose()
    };
    let status = number(STATUS)?;
    if status == Some(COMMITTED) {
        return Ok(None);
    }
    let told = fault_of(transaction, at)?;
    let told = told.map(|mut fault| Fault::read(&mut fault, at));
    let told = told.transpose()?;
    if status != Some(ABORTED) {
        let lost = || Fault::of_code(WireFaultCode::WalOutcomeUnknown as u64);
        let fault = told.unwrap_or_else(lost);
        return Ok(Some(Refusal::with_outcome(
            fault,
            Outcome::Unknown,
            effects,
        )));
    }
    let fault = match (told, number(ABORT_CODE)?) {
        (Some(fault), _) => fault,
        (None, Some(code)) => Fault::of_code(code),
        (None, None) => Fault::of_code(WireFaultCode::TransactionAborted as u64),
    };
    let outcome = effects.aborted(fault.known());
    Ok(Some(Refusal::with_outcome(fault, outcome, effects)))
}

/// Why it was rolled back, or what went wrong with it otherwise.
fn fault_of<'b>(transaction: Reader<'b>, at: &Place<'_>) -> Result<Option<Reader<'b>>, NamedError> {
    match member(transaction, REASON, at)? {
        Some(reason) => Ok(Some(reason)),
        None => member(transaction, ERROR, at),
    }
}

impl<'w> Walk<'w> {
    /// A transaction in a reply that succeeded. Beside the code in `reason` or
    /// `error` stands the whole fault: a limit or a field would be lost.
    pub(in crate::reply::walk) fn transaction(
        &mut self,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'w>,
    ) -> Result<(), NamedError> {
        let fault = fault_of(*reader, at)?;
        self.out.open_object(at)?;
        self.struct_members("TransactionInfo", reader, at, scope)?;
        if let Some(mut fault) = fault {
            let here = &at.key("fault")?;
            self.out.key("fault", here)?;
            self.fault(&mut fault, here)?;
        }
        self.out.close_object(at)
    }
}
