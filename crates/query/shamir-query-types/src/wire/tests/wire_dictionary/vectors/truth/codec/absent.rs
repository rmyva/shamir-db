//! What a member that is not there means: whether the decoder can miss it,
//! what it reads instead, and for which value the encoder leaves it out.

use rmpv::Value;

use super::super::shape::dictionary::{Dictionary, Member};
use super::super::shape::places::{places, At, Place};
use super::hosts::DECODE_ONLY;
use super::truth::{Refusal, Truth};

pub(in super::super) fn wrong_absent_members(dictionary: &Dictionary) -> Vec<String> {
    let truth = match Truth::new(dictionary) {
        Ok(truth) => truth,
        Err(error) => return vec![error],
    };
    let mut wrong = Vec::new();
    for name in truth.on_the_wire() {
        for place in places(dictionary, name).unwrap_or_default() {
            let At::Member {
                variant, member, ..
            } = &place.at
            else {
                continue;
            };
            let container = match variant {
                None => dictionary.entry(name).serde.as_slice(),
                Some(_) => &[],
            };
            let sent = Sent {
                truth: &truth,
                name,
                place: &place,
            };
            let checked = if member.may_be_skipped() {
                sent.skipped(member)
            } else {
                sent.written(member, member.may_be_missing(container))
            };
            if let Err(error) = checked.and_then(|()| sent.nil(member)) {
                wrong.push(format!("{}: {error}", place.name));
            }
        }
    }
    wrong
}

struct Sent<'v> {
    truth: &'v Truth<'v>,
    name: &'v str,
    place: &'v Place,
}

impl Sent<'_> {
    /// Send the type with `sent` as the member; it has to come back with `back`.
    fn becomes(&self, sent: Option<Value>, back: Option<Value>) -> Result<(), Refusal> {
        let (name, place) = (self.name, self.place);
        let (sent, back) = self.truth.maker.put_both(name, place, sent, back)?;
        self.truth.becomes(name, &place.name, sent, back).map(drop)
    }

    /// A member that may be skipped is absent from every other value of the
    /// type. Its empty value is never written: it is read as absent, or refused.
    fn skipped(&self, member: &Member) -> Result<(), Refusal> {
        if member.has_nil()? {
            return Ok(());
        }
        match self.becomes(Some(member.absent_value()?), None) {
            Err(Refusal::Codec { .. }) => Ok(()),
            other => other,
        }
    }

    /// A member that is always written: without it the decoder refuses the
    /// value, or reads its default, which the encoder then writes.
    fn written(&self, member: &Member, may_be_missing: bool) -> Result<(), Refusal> {
        if self.name == DECODE_ONLY {
            return Ok(());
        }
        if may_be_missing {
            return self.becomes(None, Some(member.absent_value()?));
        }
        match self.becomes(None, None) {
            Err(Refusal::Codec { .. }) => Ok(()),
            Err(error @ Refusal::Dictionary(_)) => Err(error),
            Ok(()) | Err(Refusal::Other(_)) => Err(Refusal::Other(
                "the decoder accepts the value without it".to_owned(),
            )),
        }
    }

    /// Nil comes back as nil where the dictionary has it as a value of its own.
    fn nil(&self, member: &Member) -> Result<(), Refusal> {
        if !member.has_nil()? || self.name == DECODE_ONLY {
            return Ok(());
        }
        self.becomes(Some(Value::Nil), Some(Value::Nil))
    }
}
