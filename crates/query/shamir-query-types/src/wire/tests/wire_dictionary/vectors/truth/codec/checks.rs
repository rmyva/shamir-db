//! What can be wrong about the dictionary, each finding with the name of its place.

use super::super::shape::dictionary::{numbers, Dictionary, Ty};
use super::super::shape::fit::Reader;
use super::super::shape::maker::unit;
use super::super::shape::places::{places, At, Place};
use super::hosts::Hosts;
use super::names::{has_word, names_at_difference, variations};
use super::truth::{Refusal, Truth};
use crate::wire::tests::wire_dictionary::vectors::vector_tests::accept_vectors;

/// Rows are tuple variants, without names for their members, and a
/// `QueryValue` reads a decimal as its text.
const WITHOUT_NAMES: [&str; 2] = ["QueryRecord", "QueryValue"];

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

fn wrong_place(truth: &Truth<'_>, name: &str, place: &Place) -> Result<(), Refusal> {
    let sample = truth.maker.sample(place)?;
    let send = |value| {
        let value = truth.maker.put(name, place, Some(value))?;
        truth.send(name, &place.name, value)
    };
    let text = send(sample.clone())?;
    if WITHOUT_NAMES.contains(&name) {
        return Ok(());
    }
    if let At::Member { member, .. } = &place.at {
        // A member with one possible value, or a secret, shows no difference.
        let mut others = variations(&sample).into_iter().map(send);
        let Some(other) = others.find_map(Result::ok).filter(|other| *other != text) else {
            return Ok(());
        };
        let names = names_at_difference(&text, &other);
        if names.contains(&member.name) {
            return Ok(());
        }
        return Err(Refusal::Other(format!(
            "the codec has it as {}",
            names.join(".")
        )));
    }
    let Some((_, variant)) = place.name.split_once("::").filter(|(own, _)| *own == name) else {
        return Ok(());
    };
    let split = &truth.dictionary.entry(name).wire_shape.split;
    let whole = split
        .iter()
        .find(|(_, parts)| parts.iter().any(|part| part == variant));
    if has_word(&text, whole.map_or(variant, |(whole, _)| whole)) {
        return Ok(());
    }
    Err(Refusal::Other(format!("the codec reads {text}")))
}

/// Members the decoder can miss against the dictionary, or cannot.
pub(in super::super) fn wrong_optional_members(dictionary: &Dictionary) -> Vec<String> {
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
            if member.may_be_skipped() {
                continue; // absent from every other value of the type
            }
            let container = match variant {
                None => dictionary.entry(name).serde.as_slice(),
                Some(_) => &[],
            };
            let value = truth.maker.put(name, &place, None).map_err(Refusal::from);
            // A default comes back written: only a refusal counts.
            let accepted = match value.and_then(|value| truth.send(name, &place.name, value)) {
                Ok(_) | Err(Refusal::Other(_)) => true,
                Err(Refusal::Codec(_)) => false,
                Err(error @ Refusal::Dictionary(_)) => {
                    wrong.push(format!("{}: {error}", place.name));
                    continue;
                }
            };
            if accepted != member.may_be_missing(container) {
                wrong.push(format!(
                    "{}: the decoder {} the value without it",
                    place.name,
                    if accepted { "accepts" } else { "refuses" }
                ));
            }
        }
    }
    wrong
}

/// Places where the codec takes an extension of `DVal` and the dictionary
/// does not say so, or the other way round.
pub(in super::super) fn wrong_extension_places(dictionary: &Dictionary) -> Vec<String> {
    let truth = match Truth::new(dictionary) {
        Ok(truth) => truth,
        Err(error) => return vec![error],
    };
    let shape = &dictionary.entry("DVal").wire_shape;
    let mut wrong = Vec::new();
    for (variant, allowed) in &shape.only_in {
        let extension = Ty::parse(&shape.bare[variant]);
        let extension = match extension.and_then(|ty| truth.maker.build(&ty, None)) {
            Ok(extension) => extension,
            Err(error) => return vec![error],
        };
        let mut known = 0;
        for name in truth.on_the_wire().filter(|name| *name != "DVal") {
            let own = places(dictionary, name).unwrap_or_default();
            for place in own.iter().filter(|place| place.ty.mentions("DVal")) {
                let value = truth.maker.build(&place.ty, Some(("DVal", &extension)));
                let value = value.and_then(|value| truth.maker.put(name, place, Some(value)));
                let value = value.map_err(Refusal::from);
                let taken = value.and_then(|value| truth.send(name, &place.name, value));
                let listed = allowed.contains(&place.name);
                known += usize::from(listed);
                if taken.is_ok() != listed {
                    wrong.push(format!("{}, DVal::{variant}: {taken:?}", place.name));
                }
            }
        }
        if known != allowed.len() {
            wrong.push(format!("DVal::{variant}: an unknown place in {allowed:?}"));
        }
    }
    wrong
}

/// Retired numbers a codec still takes.
pub(in super::super) fn retired_numbers_in_use(dictionary: &Dictionary) -> Vec<String> {
    let truth = match Truth::new(dictionary) {
        Ok(truth) => truth,
        Err(error) => return vec![error],
    };
    let mut wrong = Vec::new();
    for name in truth.on_the_wire() {
        for id in &dictionary.entry(name).reserved {
            let value = truth.maker.retired(name, *id).map_err(Refusal::from);
            match value.and_then(|value| truth.send(name, name, value)) {
                Err(Refusal::Codec(_)) => {}
                taken => wrong.push(format!("{name}, number {id}: {taken:?}")),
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
