//! Where in the request a value stands, and how deep.

use shamir_query_types::wire::preflight::raw_cursor::MAX_RAW_WIRE_DEPTH;

use crate::{NamedError, NamedErrorKind};

/// Longest part of a name or a text shown in a refusal, in characters.
const MAX_SHOWN: usize = 64;

#[derive(Debug, Clone, Copy)]
enum Step<'a> {
    Root,
    Key(&'a str),
    Index(usize),
}

/// A place: the path to it, rendered only for a refusal, and its depth. Every
/// recursive walk takes one, and a step too deep is refused.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Place<'a> {
    parent: Option<&'a Place<'a>>,
    step: Step<'a>,
    depth: usize,
}

impl<'a> Place<'a> {
    pub(crate) const ROOT: Place<'static> = Place {
        parent: None,
        step: Step::Root,
        depth: 0,
    };

    pub(crate) fn key(&'a self, name: &'a str) -> Result<Place<'a>, NamedError> {
        self.step(Step::Key(name))
    }

    pub(crate) fn index(&'a self, index: usize) -> Result<Place<'a>, NamedError> {
        self.step(Step::Index(index))
    }

    fn step(&'a self, step: Step<'a>) -> Result<Place<'a>, NamedError> {
        let place = Place {
            parent: Some(self),
            step,
            depth: self.depth + 1,
        };
        if place.depth > MAX_RAW_WIRE_DEPTH {
            return Err(place.fail(
                NamedErrorKind::Limit,
                format!("nested deeper than {MAX_RAW_WIRE_DEPTH} levels"),
            ));
        }
        Ok(place)
    }

    /// A refusal of the form of the value in this place.
    pub(crate) fn refuse(&self, message: impl Into<String>) -> NamedError {
        self.fail(NamedErrorKind::Shape, message)
    }

    pub(crate) fn fail(&self, kind: NamedErrorKind, message: impl Into<String>) -> NamedError {
        NamedError::new(kind, self.render(), message)
    }

    fn render(&self) -> String {
        let mut steps = Vec::with_capacity(self.depth);
        let mut current = Some(self);
        while let Some(place) = current {
            steps.push(place.step);
            current = place.parent;
        }
        let mut path = String::new();
        for step in steps.iter().rev() {
            match step {
                Step::Root => path.push('$'),
                Step::Key(name) => push_key(&mut path, name),
                Step::Index(index) => push_index(&mut path, *index),
            }
        }
        path
    }
}

/// The path of the member that `keys` lead to.
pub(crate) fn path_of<'k>(keys: impl IntoIterator<Item = &'k str>) -> String {
    let mut path = String::from("$");
    for key in keys {
        push_key(&mut path, key);
    }
    path
}

/// Append `.name`, or `["name"]` when the name is not a plain word.
pub(super) fn push_key(path: &mut String, name: &str) {
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '$' | '@' | '-');
    if !name.is_empty() && name.chars().all(plain) {
        path.push('.');
        path.push_str(&clip(name));
    } else {
        path.push_str(&format!("[{:?}]", clip(name)));
    }
}

pub(super) fn push_index(path: &mut String, index: usize) {
    path.push_str(&format!("[{index}]"));
}

/// `text`, cut to what a message may show of the caller's data.
pub(crate) fn clip(text: &str) -> String {
    match text.char_indices().nth(MAX_SHOWN) {
        Some((end, _)) => format!("{}...", &text[..end]),
        None => text.to_owned(),
    }
}
