//! One JSON value and the members of an object.

/// A parsed JSON value. Objects keep their order; their keys are unique.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Json {
    Null,
    Bool(bool),
    /// A whole number within +-(2^53-1).
    Int(i64),
    /// A number with a fraction.
    Fraction(f64),
    /// A whole number written as `5.0`, `1e3` or `-0`: JSON readers disagree
    /// whether it is an integer, so only a place of a float type takes it.
    Whole(f64),
    Str(String),
    Array(Vec<Json>),
    Object(Vec<(String, Json)>),
}

impl Json {
    /// What a refusal calls this value.
    pub(crate) fn kind(&self) -> &'static str {
        match self {
            Json::Null => "null",
            Json::Bool(_) => "a boolean",
            Json::Int(_) | Json::Fraction(_) | Json::Whole(_) => "a number",
            Json::Str(_) => "a string",
            Json::Array(_) => "an array",
            Json::Object(_) => "an object",
        }
    }

    pub(crate) fn as_str(&self) -> Option<&str> {
        match self {
            Json::Str(text) => Some(text),
            _ => None,
        }
    }

    pub(crate) fn as_array(&self) -> Option<&[Json]> {
        match self {
            Json::Array(items) => Some(items),
            _ => None,
        }
    }

    pub(crate) fn members(&self) -> Option<Members<'_>> {
        match self {
            Json::Object(entries) => Some(Members {
                entries,
                hidden: &[],
                tags: [""; 3],
            }),
            _ => None,
        }
    }

    /// The member `name` of an object.
    pub(crate) fn get(&self, name: &str) -> Option<&Json> {
        self.members()?.get(name)
    }
}

/// The members of an object that are still to be read: a tag or a flattened
/// part another rule has read is hidden.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Members<'j> {
    entries: &'j [(String, Json)],
    hidden: &'static [&'static str],
    /// Members that were read as tags, the latest first; `""` is none.
    tags: [&'static str; 3],
}

impl<'j> Members<'j> {
    pub(crate) const EMPTY: Members<'static> = Members {
        entries: &[],
        hidden: &[],
        tags: [""; 3],
    };

    pub(crate) fn without_tag(self, tag: &'static str) -> Self {
        Self {
            tags: [tag, self.tags[0], self.tags[1]],
            ..self
        }
    }

    pub(crate) fn without(self, hidden: &'static [&'static str]) -> Self {
        Self { hidden, ..self }
    }

    pub(crate) fn iter(self) -> impl Iterator<Item = (&'j str, &'j Json)> {
        let Members {
            entries,
            hidden,
            tags,
        } = self;
        let read =
            move |name: &str| hidden.contains(&name) || (tags.contains(&name) && !name.is_empty());
        entries
            .iter()
            .map(|(name, value)| (name.as_str(), value))
            .filter(move |(name, _)| !read(name))
    }

    pub(crate) fn get(self, name: &str) -> Option<&'j Json> {
        self.iter()
            .find_map(|(key, value)| (key == name).then_some(value))
    }

    /// The only member, when there is exactly one.
    pub(crate) fn single(self) -> Option<(&'j str, &'j Json)> {
        let mut members = self.iter();
        let first = members.next()?;
        members.next().is_none().then_some(first)
    }
}
