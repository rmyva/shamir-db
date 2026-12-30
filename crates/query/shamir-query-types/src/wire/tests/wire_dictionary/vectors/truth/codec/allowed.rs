//! At which places a codec takes which variants.

use super::super::shape::dictionary::{Dictionary, Entry};
use super::super::shape::places::{places, At, Place};
use super::hosts::RESULT_VALUE;
use super::truth::{Refusal, Truth};

/// The variants of a [`FilterValue`](crate::filter::FilterValue) that an
/// operand of a write may be. Which ones may stand inside of it depends on
/// more than the place, so `WIRE_BODY_CODEC.md` has the whole rule in words.
const OPERANDS: [&str; 6] = ["QueryRef", "FnCall", "Expr", "Cond", "Param", "Reactive"];

/// Every variant of every enum at every place of another type: it is
/// accepted, unless its `only_in` leaves the place out.
pub(in super::super) fn wrong_variant_places(dictionary: &Dictionary) -> Vec<String> {
    let truth = match Truth::new(dictionary) {
        Ok(truth) => truth,
        Err(error) => return vec![error],
    };
    let own = |owner| {
        let own = places(dictionary, owner).unwrap_or_default();
        own.into_iter().map(move |place| (owner, place))
    };
    let all: Vec<(&str, Place)> = truth.on_the_wire().flat_map(own).collect();
    // The host of a result reads its value as that of a CALL only.
    let enums = truth.on_the_wire().filter(|name| *name != RESULT_VALUE);
    let mut wrong = Vec::new();
    for name in enums {
        let entry = dictionary.entry(name);
        let elsewhere = all.iter().filter(|(owner, _)| *owner != name);
        let named: Vec<_> = elsewhere
            .filter(|(_, place)| place.ty.mentions(name))
            .collect();
        for variant in variants(entry) {
            let only_in = entry.wire_shape.only_in.get(variant);
            let mut known = 0;
            for (owner, place) in &named {
                let listed = only_in.map(|places| places.contains(&place.name));
                known += usize::from(listed == Some(true));
                let operand = name == "FilterValue" && place.name == "DVal::Executable";
                let allowed = listed != Some(false) && (!operand || OPERANDS.contains(&variant));
                let error = match send(&truth, (name, variant), owner, place) {
                    Ok(()) if !allowed => "the codec takes it".to_owned(),
                    Err(error @ Refusal::Dictionary(_)) => error.to_string(),
                    Err(error) if allowed => error.to_string(),
                    _ => continue,
                };
                wrong.push(format!("{name}::{variant} at {}: {error}", place.name));
            }
            if only_in.is_some_and(|places| places.len() != known) {
                wrong.push(format!(
                    "{name}::{variant}: an unknown place in {only_in:?}"
                ));
            }
        }
    }
    wrong
}

/// The names of all variants, however they are written.
fn variants(entry: &Entry) -> Vec<&str> {
    let shape = &entry.wire_shape;
    let numbered = entry.variants.iter().map(|variant| &variant.name);
    let others = shape.bare.keys().chain(shape.shared.keys());
    numbered.chain(others).map(String::as_str).collect()
}

fn send(
    truth: &Truth<'_>,
    (name, variant): (&str, &str),
    owner: &str,
    place: &Place,
) -> Result<(), Refusal> {
    let value = truth.maker.variant(name, variant)?;
    let value = truth.maker.build(&place.ty, Some((name, &value)))?;
    // The value that a member is skipped for is not written.
    if let At::Member { member, .. } = &place.at {
        if member.may_be_skipped() && member.absent_value().is_ok_and(|empty| empty == value) {
            return Ok(());
        }
    }
    let value = truth.maker.put(owner, place, Some(value))?;
    truth.send(owner, &place.name, value).map(drop)
}
