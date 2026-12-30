//! Rows of kind `reply` in `named_vectors.json`: the bytes of a reply and what
//! the TypeScript client gives its caller for them. The names come from the
//! `request` row with the same name; a reply about the server itself needs none.

use super::cases::request_of;
use super::replies::batch_with_record;
use super::vectors_tests::{dictionary_of, list, names_of, render as json_text, text, unhex};
use crate::json::{self, Json, Members};
use crate::{parse, render, wanted_ids, IdNames, Ids, NamedError, WantedIds};

/// Members only TypeScript has: it keeps them for its own use, or repeats what
/// the request says (section 16 of `NAMED_FORM.md`).
const ONLY_THERE: [&str; 7] = ["variant", "typedReply", "fields", "0", "1", "2", "3"];

/// Members only this crate has: an exception carries them there.
const ONLY_HERE: [&str; 4] = ["message", "details", "fault", "incarnation"];

/// What is wrong with a row.
pub(super) fn judge(row: &Json, corpus: &Json) -> Result<(), String> {
    let refused = |error: NamedError| format!("refused: {error}");
    let is_its_request = |other: &&Json| {
        text(other, "kind") == Some("request") && text(other, "name") == text(row, "name")
    };
    let request = list(corpus, "vectors").iter().find(is_its_request);
    let request = match request.and_then(|row| row.get("named")) {
        Some(named) => json_text(named),
        None => r#"{"op": "ping"}"#.to_owned(),
    };
    let dictionary = dictionary_of(row, corpus);
    let request = parse(request.as_bytes()).map_err(refused)?;
    let plan = request.reply_plan(&names_of(dictionary));
    let reply = unhex(text(row, "hex").unwrap());
    let wanted = wanted_ids(&plan, &reply).map_err(refused)?;
    let given = render(&plan, &reply, &ids_of(dictionary, &wanted), 1 << 24).map_err(refused)?;
    let given = json::parse(&given).unwrap();
    difference(row.get("named").unwrap(), &given, "$").map_or(Ok(()), Err)
}

/// The names that were asked for.
fn ids_of(dictionary: &Json, wanted: &WantedIds) -> Ids {
    let mut ids = Ids::new();
    for (repo, asked) in &wanted.repos {
        let Some(entry) = dictionary.get(repo) else {
            continue;
        };
        let incarnation = unhex(text(entry, "incarnation").unwrap());
        let fields = entry.get("fields").and_then(Json::members).unwrap();
        let names = fields.iter().filter_map(|(id, name)| {
            let id = id.parse().unwrap();
            let name = name.as_str().unwrap().to_owned();
            asked.ids.contains(&id).then_some((id, name))
        });
        ids.insert(
            repo.clone(),
            IdNames::new(incarnation.try_into().unwrap(), names),
        );
    }
    ids
}

/// The first place where `given` is not what TypeScript has.
fn difference(expected: &Json, given: &Json, at: &str) -> Option<String> {
    let (expected, given) = (bare(expected), bare(given));
    if let (Some(expected), Some(given)) = (number(expected), number(given)) {
        return (expected != given).then(|| format!("{at}: {given} is not {expected}"));
    }
    match (expected, given) {
        (Json::Array(there), Json::Array(here)) if there.len() == here.len() => {
            let mut pairs = there.iter().zip(here).enumerate();
            pairs.find_map(|(index, (there, here))| {
                difference(there, here, &format!("{at}[{index}]"))
            })
        }
        (Json::Object(_), Json::Object(_)) => {
            let (there, here) = (expected.members()?, given.members()?);
            // Its fault has ids and slots where this one has names.
            let only_code = at.ends_with(".fault");
            let of_members = there.iter().find_map(|(name, value)| {
                let at = format!("{at}.{name}");
                match here.get(name) {
                    Some(given) => difference(value, given, &at),
                    None if ONLY_THERE.contains(&name) => None,
                    None => Some(format!("{at} is missing")),
                }
                .filter(|_| !only_code || name == "code")
            });
            of_members.or_else(|| {
                let more = here.iter().map(|(name, _)| name).find(|name| {
                    !only_code && there.get(name).is_none() && !ONLY_HERE.contains(name)
                });
                more.map(|name| format!("{at}.{name} is more than TypeScript has"))
            })
        }
        _ => (expected != given)
            .then(|| format!("{at}: {} is not {}", json_text(given), json_text(expected))),
    }
}

/// A map with `$map` is the same map: TypeScript leaves it bare when it has
/// more than one key.
fn bare(json: &Json) -> &Json {
    match json.members().and_then(Members::single) {
        Some(("$map", map)) if map.members().is_some_and(|map| map.single().is_none()) => map,
        _ => json,
    }
}

/// A number by its value: a JavaScript number does not say whether it was a
/// float, and every BigInt there has a tag.
fn number(json: &Json) -> Option<String> {
    let float = |value: f64| {
        if value.fract() == 0.0 {
            format!("{value:.0}")
        } else {
            value.to_string()
        }
    };
    match json {
        Json::Int(value) => Some(value.to_string()),
        Json::Fraction(value) | Json::Whole(value) => Some(float(*value)),
        _ => match json.members().and_then(Members::single)? {
            ("$i64" | "$u64" | "$big", value) => value.as_str().map(str::to_owned),
            ("$f64", value) => value.as_str()?.parse().ok().map(float),
            _ => None,
        },
    }
}

/// The runner itself: a right row, and wrong ones.
#[test]
fn the_runner_judges_a_reply() {
    // {22: {0: h'{1: 5}'}}
    let reply = batch_with_record(&unhex("81168100c40581c4010105"));
    let reply: String = reply.iter().map(|byte| format!("{byte:02x}")).collect();
    let judged = |records: &str| {
        let request = request_of(r#"{"a": {"from": "users"}}"#);
        let text = format!(
            r#"{{
                "dictionaries": {{
                    "full": {{
                        "main": {{
                            "incarnation": "07070707070707070707070707070707",
                            "fields": {{"1": "n", "2": "m"}}
                        }}
                    }}
                }},
                "vectors": [
                    {{"name": "row", "kind": "request", "named": {request}}},
                    {{
                        "name": "row",
                        "kind": "reply",
                        "hex": "{reply}",
                        "named": {{
                            "kind": "batch",
                            "response": {{
                                "id": {{"$i64": "1"}},
                                "results": {{"a": {{"records": {records}}}}},
                                "execution_plan": [["a"]],
                                "execution_time_us": 5
                            }}
                        }}
                    }}
                ]
            }}"#
        );
        let corpus = json::parse(text.as_bytes()).unwrap();
        judge(&list(&corpus, "vectors")[1], &corpus)
    };
    assert_eq!(judged(r#"[{"n": 5}]"#), Ok(()));
    assert_eq!(judged(r#"[{"n": {"$i64": "5"}}]"#), Ok(()));
    for (records, place) in [
        ("[]", "$.response.results.a.records"),
        (r#"[{"n": 6}]"#, "$.response.results.a.records[0].n"),
        (r#"[{"n": 5, "m": 1}]"#, "$.response.results.a.records[0].m"),
        (r#"[{}]"#, "$.response.results.a.records[0].n"),
    ] {
        let error = judged(records).unwrap_err();
        assert!(error.starts_with(place), "{error}");
    }
}
