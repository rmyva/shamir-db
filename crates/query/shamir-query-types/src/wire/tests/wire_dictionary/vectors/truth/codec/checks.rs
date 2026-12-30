//! What can be wrong about the dictionary, each finding with the name of its place.

use rmpv::Value;

use super::super::shape::dictionary::{numbers, Dictionary, Entry};
use super::super::shape::fit::Reader;
use super::super::shape::maker::{second_word, unit};
use super::super::shape::places::{places, At, Place};
use super::hosts::Hosts;
use super::names::{has_word, names_at_difference, variations};
use super::truth::{Refusal, Truth};
use crate::wire::tests::wire_dictionary::vectors::vector_tests::accept_vectors;

/// Members whose name no second value can prove: they have one value only,
/// or their `Debug` text hides it. The source scan compares their order.
pub(in super::super) const UNPROVEN_NAMES: [&str; 13] = [
    "AuthKeyView.algorithm",
    "ChangePasswordSecrets.client_proof_old",
    "ChangePasswordSecrets.new_salt",
    "ChangePasswordSecrets.new_server_key",
    "ChangePasswordSecrets.new_stored_key",
    "CreateUserOp.password",
    "DbRequest::BeginAuthKeyEnrollment.algorithm",
    "DbRequest::CreateScramUser.password",
    "InsertConflict.action",
    "ListIndexesReceipt.target",
    "SubscribeGrant.subscription_grant",
    "UnsubscribeGrant.unsubscribe_grant",
    "WriteResult.records",
];

/// Forms that have no variant of their own when they are read.
const READ_AS: [(&str, &str); 3] = [
    ("QueryValue::Big as text<BigInt>", "Str"),
    ("QueryValue::Dec", "Str"),
    ("QueryValue::Set", "List"),
];

/// Every variant and every member of every type, sent through a codec: it
/// must read them, write the same bytes, and know them by the same names.
pub(in super::super) fn wrong_places(dictionary: &Dictionary) -> Vec<String> {
    let truth = match Truth::new(dictionary) {
        Ok(truth) => truth,
        Err(error) => return vec![error],
    };
    let mut wrong = Vec::new();
    for name in truth.on_the_wire() {
        let entry = dictionary.entry(name);
        wrong.extend(wrong_split(dictionary, name, entry));
        let units = numbers(entry).filter(|(_, variant)| variant.shape == "unit");
        for (id, variant) in units {
            let place = format!("{name}::{}", variant.name);
            match truth.send(name, &place, unit(entry, id)) {
                Ok(text) if has_word(&text, &variant.name) => {}
                Ok(text) => wrong.push(format!("{place}: the codec reads {text}")),
                Err(error) => wrong.push(format!("{place}: {error}")),
            }
        }
        match places(dictionary, name) {
            Ok(own) => wrong.extend(own.iter().filter_map(|place| {
                let error = wrong_place(&truth, name, place).err()?;
                Some(format!("{}: {error}", place.name))
            })),
            Err(error) => wrong.push(error),
        }
    }
    wrong
}

/// A variant that is written under several numbers has those of the
/// operations it answers.
fn wrong_split(dictionary: &Dictionary, name: &str, entry: &Entry) -> Vec<String> {
    let of = |entry: &Entry, wanted: &str| {
        let mut numbers = numbers(entry);
        numbers.find_map(|(id, variant)| (variant.name == wanted).then_some(id))
    };
    let operations = dictionary.entry("BatchOp");
    let parts = entry.wire_shape.split.values().flatten();
    let wrong = parts.filter(|part| of(entry, part) != of(operations, part));
    let wrong = wrong.map(|part| {
        let operation = of(operations, part);
        format!("{name}::{part}: the number of the operation is {operation:?}")
    });
    wrong.collect()
}

fn wrong_place(truth: &Truth<'_>, name: &str, place: &Place) -> Result<(), Refusal> {
    let sample = truth.maker.sample(place)?;
    let send = |value| {
        let value = truth.maker.put(name, place, value)?;
        truth.send(name, &place.name, value)
    };
    let text = send(Some(sample.clone()))?;
    match &place.at {
        // The rows are tuples: their members have no names, only the variant has.
        At::Member { member, .. } if name != "QueryRecord" => {
            if UNPROVEN_NAMES.contains(&place.name.as_str()) {
                return Ok(());
            }
            let near = variations(&sample)
                .into_iter()
                .chain(second_word(&place.name));
            let far = std::iter::once_with(|| truth.maker.others(&place.ty)).flatten();
            // A flag that is written only when it is set has no other value
            // than its absence.
            let absent = (sample == Value::from(true)).then_some(None);
            let others = near.chain(far).map(Some).chain(absent);
            let mut read = others.filter_map(|other| send(other).ok());
            let other = read.find(|other| *other != text);
            let other = other.ok_or_else(|| {
                Refusal::Other("no second value of it can be told from the first".to_owned())
            })?;
            let names = names_at_difference(&text, &other);
            if names.contains(&member.name) {
                return Ok(());
            }
            Err(Refusal::Other(format!(
                "the codec has it as {}",
                names.join(".")
            )))
        }
        _ => {
            let variant = read_as(truth.dictionary, name, &place.name);
            if variant.is_none_or(|variant| has_word(&text, variant)) {
                return Ok(());
            }
            Err(Refusal::Other(format!("the codec reads {text}")))
        }
    }
}

/// The Rust variant that a value made for `place` is read as.
fn read_as<'p>(dictionary: &'p Dictionary, name: &str, place: &'p str) -> Option<&'p str> {
    if let Some((_, variant)) = READ_AS.iter().find(|(own, _)| *own == place) {
        return Some(variant);
    }
    let variant = place.strip_prefix(name)?.strip_prefix("::")?;
    let variant = variant.split([' ', '.']).next()?;
    let mut split = dictionary.entry(name).wire_shape.split.iter();
    let whole = split.find(|(_, parts)| parts.iter().any(|part| part == variant));
    Some(whole.map_or(variant, |(whole, _)| whole))
}

/// Retired numbers a codec still takes. It has to refuse the number itself:
/// a refusal that depends on what stands behind it is that of a live number.
pub(in super::super) fn retired_numbers_in_use(dictionary: &Dictionary) -> Vec<String> {
    let truth = match Truth::new(dictionary) {
        Ok(truth) => truth,
        Err(error) => return vec![error],
    };
    let mut wrong = Vec::new();
    for name in truth.on_the_wire() {
        for id in &dictionary.entry(name).reserved {
            let values = match truth.maker.retired(name, *id) {
                Ok(values) => values,
                Err(error) => return vec![error],
            };
            let mut refusals = Vec::new();
            for value in values {
                match truth.send(name, name, value) {
                    Err(Refusal::Codec { error, .. }) => refusals.push(error),
                    taken => wrong.push(format!("{name}, number {id}: {taken:?}")),
                }
            }
            refusals.dedup();
            if refusals.len() > 1 {
                wrong.push(format!("{name}, number {id} is alive: {refusals:?}"));
            }
        }
    }
    wrong
}

/// Vectors whose bytes, as the codec writes them, are not what the dictionary says.
pub(in super::super) fn unfit_vectors(dictionary: &Dictionary) -> Vec<String> {
    let reader = Reader { dictionary };
    let hosts = Hosts::new();
    let mut wrong = Vec::new();
    for (name, ty, bytes) in accept_vectors() {
        if !dictionary.types.contains_key(&ty) {
            continue;
        }
        let written = hosts.send(&ty, &ty, &bytes);
        if let Err(error) = written.and_then(|written| reader.read(&ty, &written.bytes)) {
            wrong.push(format!("{name}: {error}"));
        }
    }
    wrong
}
