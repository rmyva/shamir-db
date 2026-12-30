//! A fault from the wire (`wire/scalars/wire_fault.rs`): a port of
//! `readFaultMembers` (`root/response.ts`).

use shamir_query_types::wire::WireFaultCode;

use crate::json::Place;
use crate::reply::bytes::{member, Entries, Reader};
use crate::NamedError;

/// A fault with the numbers of the wire. It is read as a whole, because the
/// members may come in any order.
#[derive(Debug, Default)]
pub(super) struct Fault {
    pub(super) code: u64,
    /// A slot of the scope table.
    pub(super) repo: Option<u64>,
    /// Field ids of that repository.
    pub(super) path: Option<Vec<u64>>,
    /// Slots of operations, from the outer body inwards.
    pub(super) op_trace: Option<Vec<u64>>,
    pub(super) row_index: Option<u64>,
    /// An output slot of the last operation of the trace.
    pub(super) column: Option<u64>,
    pub(super) iteration_index: Option<u64>,
    pub(super) grammar_member: Option<u64>,
    pub(super) numeric_limit: Option<u64>,
    /// The single refusals; none of them has its own.
    pub(super) faults: Vec<Fault>,
}

impl Fault {
    pub(super) fn read(reader: &mut Reader<'_>, at: &Place<'_>) -> Result<Self, NamedError> {
        Self::members(reader, false, at)
    }

    /// A fault of which only the code is known.
    pub(super) fn of_code(code: u64) -> Self {
        Self {
            code,
            ..Self::default()
        }
    }

    fn members(reader: &mut Reader<'_>, leaf: bool, at: &Place<'_>) -> Result<Self, NamedError> {
        let code = member(*reader, 0, at)?;
        let mut code = code.ok_or_else(|| at.refuse("the reply has a fault without its code"))?;
        let mut fault = Self::of_code(code.number(at)?);
        // Of a code this version does not know no member is read: it may have
        // another type and another meaning.
        if fault.known().is_none() {
            reader.skip(at)?;
            return Ok(fault);
        }
        let mut entries = Entries::open(reader, at)?;
        while let Some(number) = entries.next(reader, at)? {
            let member = match number {
                1 => return Err(at.refuse("member 1 of a fault is retired")),
                2 => &mut fault.repo,
                3 | 4 => {
                    let numbers = Some(numbers(reader, at)?);
                    if number == 3 {
                        fault.path = numbers;
                    } else {
                        fault.op_trace = numbers;
                    }
                    continue;
                }
                5 => &mut fault.row_index,
                6 => &mut fault.column,
                7 => &mut fault.iteration_index,
                8 => &mut fault.grammar_member,
                9 => &mut fault.numeric_limit,
                10 if leaf => return Err(at.refuse("a fault inside of a fault has its own faults")),
                10 => {
                    for index in 0..reader.array_len(at)? {
                        let leaf = Self::members(reader, true, &at.index(index)?)?;
                        fault.faults.push(leaf);
                    }
                    continue;
                }
                _ => {
                    reader.skip(at)?;
                    continue;
                }
            };
            *member = Some(reader.number(at)?);
        }
        // Among other refusals one with an unknown code says nothing.
        fault.faults.retain(|leaf| leaf.known().is_some());
        Ok(fault)
    }

    pub(super) fn known(&self) -> Option<WireFaultCode> {
        WireFaultCode::from_number(self.code)
    }

    /// The refusals of single fields: those inside, or the fault itself when it
    /// names a field (`fieldFaults` in `errors.ts`).
    pub(super) fn refusals(&self) -> &[Fault] {
        if self.faults.is_empty() && self.path.is_some() {
            std::slice::from_ref(self)
        } else {
            &self.faults
        }
    }
}

fn numbers(reader: &mut Reader<'_>, at: &Place<'_>) -> Result<Vec<u64>, NamedError> {
    let mut numbers = Vec::new();
    for _ in 0..reader.array_len(at)? {
        numbers.push(reader.number(at)?);
    }
    Ok(numbers)
}
