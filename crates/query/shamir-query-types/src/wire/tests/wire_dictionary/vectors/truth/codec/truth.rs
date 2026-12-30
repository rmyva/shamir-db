//! Sending a value of any type of the dictionary through a codec.

use std::collections::{BTreeMap, VecDeque};

use rmpv::Value;

use super::super::shape::dictionary::Dictionary;
use super::super::shape::maker::{encode, Maker};
use super::super::shape::places::{places, Place};
use super::hosts::Hosts;

pub(in super::super) struct Truth<'d> {
    pub(in super::super) dictionary: &'d Dictionary,
    pub(in super::super) maker: Maker<'d>,
    hosts: Hosts,
    /// The place of another type in which a type without a codec of its own stands.
    parents: BTreeMap<&'d str, (&'d str, Place)>,
}

impl<'d> Truth<'d> {
    pub(in super::super) fn new(dictionary: &'d Dictionary) -> Result<Self, String> {
        let mut truth = Self {
            dictionary,
            maker: Maker { dictionary },
            hosts: Hosts::new(),
            parents: BTreeMap::new(),
        };
        // A type written as another one reads it leniently: the last resort.
        truth.find_parents(false)?;
        truth.find_parents(true)?;
        Ok(truth)
    }

    fn is_reached(&self, name: &str) -> bool {
        self.hosts.has(name) || self.parents.contains_key(name)
    }

    fn find_parents(&mut self, aliases: bool) -> Result<(), String> {
        let dictionary = self.dictionary;
        let names = || dictionary.types.keys().map(String::as_str);
        let mut queue: VecDeque<&'d str> = names().filter(|name| self.is_reached(name)).collect();
        while let Some(owner) = queue.pop_front() {
            if !aliases && dictionary.entry(owner).wire_shape.written_as.is_some() {
                continue;
            }
            for place in places(dictionary, owner)? {
                for name in names().filter(|name| place.ty.mentions(name)) {
                    if !self.is_reached(name) {
                        self.parents.insert(name, (owner, place.clone()));
                        queue.push_back(name);
                    }
                }
            }
        }
        Ok(())
    }

    /// The value of the type `name`, made for `place`, inside whatever type
    /// has a codec, with the names of that type and place.
    fn lift<'v>(
        &'v self,
        name: &'v str,
        place: &'v str,
        value: Value,
    ) -> Result<(&'v str, &'v str, Value), Refusal> {
        let (mut name, mut place, mut value) = (name, place, value);
        while !self.hosts.has(name) {
            let parent = self.parents.get(name);
            let (owner, stands) = parent
                .ok_or_else(|| Refusal::Dictionary(format!("no codec reaches the type {name}")))?;
            let inner = self.maker.build(&stands.ty, Some((name, &value)))?;
            value = self.maker.put(owner, stands, Some(inner))?;
            (name, place) = (owner, &stands.name);
        }
        Ok((name, place, value))
    }

    /// Send a value of the type `name`, made for `place`, and require the same
    /// bytes back. The answer is the `Debug` text of what the codec read.
    pub(in super::super) fn send(
        &self,
        name: &str,
        place: &str,
        value: Value,
    ) -> Result<String, Refusal> {
        self.becomes(name, place, value.clone(), value)
    }

    /// Send `sent` and require that the codec writes it as `back`.
    pub(in super::super) fn becomes(
        &self,
        name: &str,
        place: &str,
        sent: Value,
        back: Value,
    ) -> Result<String, Refusal> {
        let (host, at, sent) = self.lift(name, place, sent)?;
        let (_, _, back) = self.lift(name, place, back)?;
        let written = self.hosts.send(host, at, &encode(&sent));
        let written = written.map_err(|error| Refusal::Codec {
            sent: format!("{host} {sent}"),
            error,
        })?;
        if written.bytes == encode(&back) {
            return Ok(written.debug);
        }
        let bytes = written.bytes;
        Err(Refusal::Other(format!(
            "sent {sent} as {host}, wanted {back}, got back {bytes:02x?}"
        )))
    }

    pub(in super::super) fn on_the_wire(&self) -> impl Iterator<Item = &'d str> {
        let dictionary = self.dictionary;
        let names = dictionary.types.keys().map(String::as_str);
        names.filter(|name| !dictionary.is_never(name))
    }
}

#[derive(Debug)]
pub(in super::super) enum Refusal {
    /// The dictionary contradicts itself.
    Dictionary(String),
    /// The codec refuses the value.
    Codec { sent: String, error: String },
    /// The codec reads the value and writes other bytes.
    Other(String),
}

impl From<String> for Refusal {
    fn from(error: String) -> Self {
        Self::Dictionary(error)
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Dictionary(error) | Self::Other(error) => f.write_str(error),
            Self::Codec { sent, error } => write!(f, "refused {sent}: {error}"),
        }
    }
}
