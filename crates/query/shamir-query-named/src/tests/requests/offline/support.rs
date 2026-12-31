//! A named text made comparable with what the walk back writes of it.

use std::rc::Rc;

use shamir_query_builder::batch::offline::{BodyNames, EntryNames};
use shamir_query_types::read::ScopeTable;
use shamir_query_types::wire::codec::wire_encode;
use shamir_query_types::wire::preflight::decode_db_request;
use shamir_query_types::wire::DbRequest;

use crate::json::{self, Json};
use crate::request::{Raising, Spelling};
use crate::tables::tables;
use crate::tests::cases::{hex, Dictionary};
use crate::tests::vectors_tests::{list, render, text};
use crate::{parse, to_named_request, Confirm, NamedError, Names, OfflineRequest, Wanted};

fn string(text: impl Into<String>) -> Json {
    Json::Str(text.into())
}

/// A `@` before an alias or a binding is no part of it.
fn base(name: &str) -> &str {
    name.strip_prefix('@').unwrap_or(name)
}

/// The bindings of a body and the names the Rust builders give them: they number
/// them.
type Bindings<'j> = Vec<(&'j str, String)>;

fn numbered(bindings: &Bindings<'_>, name: &str) -> String {
    let found = bindings.iter().find(|(known, _)| base(known) == base(name));
    found.map_or_else(|| name.to_owned(), |(_, number)| number.clone())
}

/// `named` as the Rust builders say it: a tag is the word `confirm`, a text as
/// the id of a batch is 0 on the wire, and bindings are `p0`, `p1`.
pub(super) fn settled(named: &Json) -> Json {
    settle(named, &Bindings::new())
}

fn settle(json: &Json, params: &Bindings<'_>) -> Json {
    let entries = match json {
        Json::Array(items) => {
            return Json::Array(items.iter().map(|item| settle(item, params)).collect());
        }
        Json::Object(entries) => entries,
        other => return other.clone(),
    };
    // What the body beside `bind` or `bind_row` can read.
    let bound: Bindings<'_> = match (json.get("bind"), json.get("bind_row")) {
        (Some(Json::Object(bind)), _) => bind
            .iter()
            .enumerate()
            .map(|(slot, (name, _))| (name.as_str(), format!("p{slot}")))
            .collect(),
        (_, Some(Json::Str(row))) => vec![(row.as_str(), "p0".to_owned())],
        _ => Bindings::new(),
    };
    let is_batch = json.get("queries").is_some();
    let settled = entries.iter().map(|(name, value)| {
        let value = match (name.as_str(), value) {
            ("hmac", Json::Str(_)) => string("confirm"),
            ("id", Json::Str(_)) if is_batch => Json::Int(0),
            ("$param", Json::Str(param)) => string(numbered(params, param)),
            ("bind_row", Json::Str(row)) => string(numbered(&bound, row)),
            ("bind", Json::Object(bind)) => {
                let bind = bind.iter();
                let bind =
                    bind.map(|(name, value)| (numbered(&bound, name), settle(value, params)));
                Json::Object(bind.collect())
            }
            ("batch" | "for_each", body) => settle(body, &bound),
            (_, value) => settle(value, params),
        };
        (name.clone(), value)
    });
    Json::Object(settled.collect())
}

/// Whether an operation of the text has a tag.
pub(super) fn confirmation(named: &Json) -> Confirm {
    if render(named).contains(r#""hmac":""#) {
        Confirm::Yes
    } else {
        Confirm::No
    }
}

/// What a builder of this request would have kept.
fn names_in(named: &Json) -> EntryNames {
    EntryNames {
        alias: String::new(),
        labels: named.get("query").map(labels),
        body: named.get("batch").map(body),
    }
}

fn body(batch: &Json) -> BodyNames {
    let queries = batch.get("queries").and_then(Json::members);
    let queries = queries.into_iter().flat_map(|queries| queries.iter());
    BodyNames {
        name: text(batch, "name").map(str::to_owned),
        entries: queries
            .map(|(alias, entry)| operation(alias, entry))
            .collect(),
    }
}

fn operation(alias: &str, entry: &Json) -> EntryNames {
    let delivered = entry
        .get("deliver")
        .and_then(|deliver| deliver.get("batch"));
    let nested = entry
        .get("batch")
        .or_else(|| entry.get("for_each"))
        .or_else(|| delivered?.get("batch"));
    EntryNames {
        alias: alias.to_owned(),
        labels: entry.get("from").map(|_| labels(entry)),
        body: nested.map(body),
    }
}

fn labels(read: &Json) -> Vec<Option<String>> {
    let items = read.get("select").and_then(|select| select.get("items"));
    let items = items.and_then(Json::as_array).unwrap_or_default();
    let label = |item: &Json| text(item, "alias").map(str::to_owned);
    items.iter().map(label).collect()
}

/// The dictionaries for the names a request asks for.
pub(super) type NamesFor<'n> = &'n dyn Fn(&Wanted) -> Names;

/// Named -> numeric -> named: what the way back writes for the settled `named`.
pub(super) fn raised(
    named: &Json,
    confirm: Confirm,
    names: NamesFor<'_>,
    spelling: &dyn Spelling,
) -> Result<Vec<u8>, String> {
    let bytes = encoded(render(named).as_bytes(), names)?;
    let raising = Raising::new(tables().unwrap(), spelling, confirm);
    let written = raising.request(&bytes, &names_in(named));
    written.map_err(|error| format!("the way back: {error}"))
}

fn encoded(text: &[u8], names: NamesFor<'_>) -> Result<Vec<u8>, String> {
    let request = parse(text);
    let bytes = request.and_then(|request| request.encode(&names(request.wanted())));
    bytes.map_err(|error| format!("{error}\n{}", String::from_utf8_lossy(text)))
}

/// Whether `written` says what the settled `named` does, member by member, and
/// is the same request for the server.
pub(super) fn says(named: &Json, written: &[u8], names: NamesFor<'_>) -> Result<(), String> {
    let json = json::parse(written).map_err(|error| error.to_string())?;
    if let Some(difference) = difference(&with_main(named, &json), &json, "$") {
        return Err(format!(
            "{difference}\n{}",
            String::from_utf8_lossy(written)
        ));
    }
    means(named, written, names)
}

/// Whether `written` becomes the same bytes as the settled `named`.
pub(super) fn means(named: &Json, written: &[u8], names: NamesFor<'_>) -> Result<(), String> {
    let json = json::parse(written).map_err(|error| error.to_string())?;
    let named = render(&with_main(named, &json));
    if encoded(named.as_bytes(), names)? == encoded(written, names)? {
        return Ok(());
    }
    let written = String::from_utf8_lossy(written);
    Err(format!("other bytes for {written}"))
}

/// Whether the text of `request` becomes the bytes of `numeric`, which has the ids
/// of `names`. The text declares the repository of every operation, a numeric
/// batch those of its scopes only.
pub(super) fn is_same(
    request: OfflineRequest,
    mut numeric: DbRequest,
    confirm: Confirm,
    names: &Names,
) -> Result<(), String> {
    let text = to_named_request(request, confirm).map_err(|error| error.to_string())?;
    let bytes = encoded(text.as_bytes(), &|_| names.clone())?;
    let mut sent = decode_db_request(&bytes).map_err(|error| format!("{error}\n{text}"))?;
    let declared = std::mem::take(scopes_of(&mut sent));
    let own = std::mem::replace(scopes_of(&mut numeric), declared.clone());
    if let Some(table) = own.iter().find(|table| !declared.contains(table)) {
        return Err(format!("{table:?} is not declared by {text}"));
    }
    let expected = hex(&wire_encode(&numeric).map_err(|error| error.to_string())?);
    let bytes = hex(&bytes);
    (bytes == expected)
        .then_some(())
        .ok_or_else(|| format!("{bytes} is not {expected}, from {text}"))
}

fn scopes_of(request: &mut DbRequest) -> &mut Vec<ScopeTable> {
    match request {
        DbRequest::Execute { batch, .. } | DbRequest::TxExecute { batch, .. } => &mut batch.scopes,
        DbRequest::CreateCursor { scopes, .. } => scopes,
        other => panic!("{other:?} declares nothing"),
    }
}

/// `there` with the repository it leaves out: a Rust builder writes `main`.
fn with_main(there: &Json, here: &Json) -> Json {
    match (there, here) {
        (Json::Object(theirs), Json::Object(_)) => {
            let members = theirs.iter().map(|(name, value)| {
                let value = match here.get(name) {
                    Some(here) => with_main(value, here),
                    None => value.clone(),
                };
                (name.clone(), value)
            });
            let mut members: Vec<(String, Json)> = members.collect();
            let main = here.get("repo").filter(|repo| **repo == string("main"));
            if let (Some(main), None) = (main, there.get("repo")) {
                members.push(("repo".to_owned(), main.clone()));
            }
            Json::Object(members)
        }
        (Json::Array(theirs), Json::Array(ours)) if theirs.len() == ours.len() => {
            let items = theirs.iter().zip(ours);
            Json::Array(items.map(|(there, here)| with_main(there, here)).collect())
        }
        _ => there.clone(),
    }
}

/// The first place where `here` says something else than `there`. A member may be
/// missing when it is no name: whether it says something is told by the bytes,
/// which have no names.
pub(super) fn difference(there: &Json, here: &Json, at: &str) -> Option<String> {
    let is_same = match (there, here) {
        (Json::Object(theirs), Json::Object(ours)) if tag(there).is_none() => {
            let holds_names = at.ends_with(".queries") || at.ends_with(".bind");
            let mut theirs = theirs.iter().map(|(name, _)| name.as_str());
            let lost = theirs.find(|name| {
                (holds_names || matches!(*name, "alias" | "name")) && here.get(name).is_none()
            });
            if let Some(name) = lost {
                return Some(format!("{at}.{name} is lost"));
            }
            return ours.iter().find_map(|(name, value)| {
                let at = format!("{at}.{name}");
                match there.get(name) {
                    Some(there) => difference(there, value, &at),
                    None => Some(format!("{at} is more than the row has")),
                }
            });
        }
        (Json::Array(theirs), Json::Array(ours)) if theirs.len() == ours.len() => {
            let mut pairs = theirs.iter().zip(ours).enumerate();
            return pairs.find_map(|(index, (there, here))| {
                difference(there, here, &format!("{at}[{index}]"))
            });
        }
        // One name stands for a path, `age` for `["age"]`.
        (Json::Str(_), Json::Array(path)) => path.as_slice() == [there.clone()],
        // A table of `main` needs no repository.
        (Json::Array(table), Json::Str(_)) => table.as_slice() == [string("main"), here.clone()],
        // `records` is no part of a path either.
        (Json::Str(there), Json::Str(here)) => {
            let without = ["@", "records.", "records"];
            let mut without = without.iter().map(|start| there.strip_prefix(start));
            there == here || without.any(|there| there == Some(here.as_str()))
        }
        _ => match (number(there), number(here)) {
            (Some(there), Some(here)) => there == here,
            // The wire has the text of an integer it has no literal for.
            _ => there == here || tag(there).is_some_and(|text| Some(text) == here.as_str()),
        },
    };
    (!is_same).then(|| format!("{at}: {} is not {}", render(here), render(there)))
}

/// The text in a tag.
fn tag(json: &Json) -> Option<&str> {
    let (name, value) = json.members()?.single()?;
    let is_tag = matches!(name, "$i64" | "$u64" | "$big" | "$dec" | "$f64" | "$bin");
    value.as_str().filter(|_| is_tag)
}

/// A number by its value, whether it is in a tag or not. `-0` is another one than
/// 0.
fn number(json: &Json) -> Option<String> {
    let float = |value: f64| format!("{value:?}");
    match json {
        Json::Int(value) => Some(float(*value as f64)),
        Json::Fraction(value) | Json::Whole(value) => Some(float(*value)),
        _ => match json.members()?.single()? {
            ("$f64", value) => value.as_str()?.parse().ok().map(float),
            ("$i64" | "$u64" | "$big", _) => tag(json).map(|text| match text.parse::<i64>() {
                // The same as a plain number, where JSON can hold it.
                Ok(value) if value.unsigned_abs() < 1 << 53 => float(value as f64),
                _ => text.to_owned(),
            }),
            _ => None,
        },
    }
}

/// The names of a dictionary of the corpus. An unknown name of a read has an id
/// that counts down, in the order of the names (`Lookup`).
pub(super) struct RowNames<'j> {
    dictionary: &'j Json,
    absent: Vec<(String, Vec<String>)>,
}

impl<'j> RowNames<'j> {
    pub(super) fn new(dictionary: &'j Json, named: &Json) -> Result<Self, NamedError> {
        let request = parse(render(named).as_bytes())?;
        let absent = request.wanted().repos.iter().map(|(repo, names)| {
            let fields = dictionary.get(repo).and_then(|entry| entry.get("fields"));
            let known = fields.and_then(Json::members).into_iter();
            let known: Vec<&str> = known
                .flat_map(|fields| fields.iter())
                .filter_map(|(_, name)| name.as_str())
                .collect();
            let names = names.keys().filter(|name| !known.contains(&name.as_str()));
            let mut absent: Vec<String> = names.cloned().collect();
            absent.sort_unstable();
            (repo.clone(), absent)
        });
        let absent = absent.collect();
        Ok(Self { dictionary, absent })
    }
}

impl Spelling for RowNames<'_> {
    fn name(&self, repo: &str, id: u64) -> Result<Rc<str>, String> {
        let fields = self
            .dictionary
            .get(repo)
            .and_then(|entry| entry.get("fields"));
        let known = fields.and_then(|fields| fields.get(&id.to_string()));
        let absent = self.absent.iter().find(|(known, _)| known == repo);
        let absent = absent.and_then(|(_, names)| names.get((u64::MAX - id) as usize));
        let name = known.and_then(Json::as_str).or(absent.map(String::as_str));
        name.map(Rc::from)
            .ok_or_else(|| format!("no name for {id} of {repo}"))
    }
}

/// The fixed dictionaries of the other tests.
pub(super) struct Fixed;

impl Spelling for Fixed {
    fn name(&self, repo: &str, id: u64) -> Result<Rc<str>, String> {
        let name = Dictionary::of(repo).and_then(|dictionary| dictionary.name(id));
        name.map(Rc::from)
            .ok_or_else(|| format!("no name for {id} of {repo}"))
    }
}

/// The rows of one kind and their names.
pub(super) fn rows<'j>(
    corpus: &'j Json,
    kind: &'j str,
) -> impl Iterator<Item = (&'j str, &'j Json)> {
    let rows = list(corpus, "vectors").iter();
    let rows = rows.filter(move |row| text(row, "kind") == Some(kind));
    rows.map(|row| (text(row, "name").unwrap(), row))
}
