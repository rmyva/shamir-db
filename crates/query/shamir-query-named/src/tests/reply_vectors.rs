//! Rows of kind `reply` in `named_vectors.json` (`named-vectors/replies.ts`): the
//! bytes of a reply and what the TypeScript client gives its caller for them.
//! The member `request` is the name of the `request` row it answers. What the
//! client throws has the members of the error: `kind`, `code`, `message`, and
//! the refused fields as `faults`.

use shamir_query_types::wire::WireFaultCode;

use super::cases::request_of;
use super::replies::batch_with_record;
use super::vectors_tests::{dictionary_of, list, names_of, render as json_text, text, unhex};
use crate::json::{self, Json, Members};
use crate::{parse, render, wanted_ids, IdNames, Ids, NamedError, WantedIds};

/// Members only TypeScript has: it keeps them for its own use, or repeats what
/// the request says (section 16 of `NAMED_FORM.md`).
const ONLY_THERE: [&str; 6] = ["variant", "typedReply", "0", "1", "2", "3"];

/// A member only this crate has, in the place of one of those.
const ONLY_HERE: &str = "incarnation";

/// What is wrong with a row.
pub(super) fn judge(row: &Json, corpus: &Json) -> Result<(), String> {
    let given = json::parse(&text_of(row, corpus)?).unwrap();
    let expected = row.get("named").ok_or("the row has no named form")?;
    let difference = match text(expected, "kind") {
        Some("error" | "as_of_visibility_timeout") => of_refusals(expected, &given),
        _ => difference(expected, &given, "$"),
    };
    difference.map_or(Ok(()), Err)
}

/// The text this crate gives for the bytes of a row.
pub(super) fn text_of(row: &Json, corpus: &Json) -> Result<Vec<u8>, String> {
    let refused = |error: NamedError| format!("refused: {error}");
    let answered = text(row, "request").ok_or("the row names no request")?;
    let is_answered = |other: &&Json| {
        text(other, "kind") == Some("request") && text(other, "name") == Some(answered)
    };
    let request = list(corpus, "vectors").iter().find(is_answered);
    let request = request
        .and_then(|request| request.get("named"))
        .ok_or_else(|| format!("there is no request {answered:?}"))?;
    let dictionary = dictionary_of(row, corpus);
    let request = parse(json_text(request).as_bytes()).map_err(refused)?;
    let plan = request.reply_plan(&names_of(dictionary));
    let reply = unhex(text(row, "hex").ok_or("the row has no bytes")?);
    let wanted = wanted_ids(&plan, &reply).map_err(refused)?;
    let ids = ids_of(dictionary, &wanted);
    render(&plan, &reply, &ids, 1 << 24).text.map_err(refused)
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

/// Where a refusal is told otherwise than the client throws it.
fn of_refusals(expected: &Json, given: &Json) -> Option<String> {
    for name in ["outcome", "retryable", "fault"] {
        if given.get(name).is_none() {
            return Some(format!("$.{name} is missing"));
        }
    }
    let members = expected.members()?;
    members.iter().find_map(|(name, value)| match name {
        // The refused fields follow the words there.
        "message" => {
            let (there, here) = (value.as_str()?, text(given, name).unwrap_or("no message"));
            (!there.starts_with(here)).then(|| format!("$.{name}: {here:?} is not {there:?}"))
        }
        "faults" => of_fields(value, given.get("details").unwrap_or(&Json::Null)),
        _ => match given.get(name) {
            Some(given) => difference(value, given, &format!("$.{name}")),
            None => Some(format!("$.{name} is missing")),
        },
    })
}

/// `faults` of TypeScript have ids in `path` and the names in `fields`.
fn of_fields(faults: &Json, details: &Json) -> Option<String> {
    let (faults, details) = (faults.as_array()?, details.as_array().unwrap_or_default());
    if faults.len() != details.len() {
        return Some(format!("$.details has {} fields", details.len()));
    }
    faults.iter().zip(details).find_map(|(there, here)| {
        let nothing = &Json::Null;
        let of = |json: &'_ Json, name: &str| json_text(json.get(name).unwrap_or(nothing));
        let (there, here) = (
            (of(there, "code"), of(there, "fields")),
            (of(here, "code"), of(here, "path")),
        );
        (there != here).then(|| format!("$.details: {here:?} is not {there:?}"))
    })
}

/// The first place where `given` is not what TypeScript has.
fn difference(expected: &Json, given: &Json, at: &str) -> Option<String> {
    // The client gives an expression there as its codec read it.
    if at.ends_with("].default") && at.contains(".schema[") {
        return None;
    }
    if let (Some(expected), Some(given)) = (number(expected), number(given)) {
        return (expected != given).then(|| format!("{at}: {given} is not {expected}"));
    }
    let is_same = match (expected, given) {
        (Json::Array(there), Json::Array(here)) if there.len() == here.len() => {
            let mut pairs = there.iter().zip(here).enumerate();
            return pairs.find_map(|(index, (there, here))| {
                difference(there, here, &format!("{at}[{index}]"))
            });
        }
        (Json::Object(_), Json::Object(_)) => {
            let (there, here) = (expected.members()?, given.members()?);
            let of_members = there.iter().find_map(|(name, value)| {
                let at = format!("{at}.{name}");
                match here.get(name) {
                    Some(given) => difference(value, given, &at),
                    None if ONLY_THERE.contains(&name) => None,
                    None => Some(format!("{at} is missing")),
                }
            });
            return of_members.or_else(|| {
                let more = here.iter().map(|(name, _)| name);
                let mut more = more.filter(|name| there.get(name).is_none() && *name != ONLY_HERE);
                let more = more.next();
                more.map(|name| format!("{at}.{name} is more than TypeScript has"))
            });
        }
        // Inside of a reply the client leaves the code of a fault a number.
        (Json::Int(code), Json::Str(label)) if at.ends_with(".code") => {
            let code = u64::try_from(*code).ok();
            let code = code.and_then(WireFaultCode::from_number);
            code.is_some_and(|code| code.label() == label)
        }
        _ => expected == given,
    };
    (!is_same).then(|| format!("{at}: {} is not {}", json_text(given), json_text(expected)))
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

/// Rows with their request, in a corpus of one repository.
fn judged(hex: &str, expected: &str) -> Result<(), String> {
    let request = request_of(r#"{"a": {"from": "users"}, "b": {"from": "users"}}"#);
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
                {{"name": "two reads", "kind": "request", "named": {request}}},
                {{
                    "name": "the reply",
                    "kind": "reply",
                    "request": "two reads",
                    "hex": "{hex}",
                    "named": {expected}
                }}
            ]
        }}"#
    );
    let corpus = json::parse(text.as_bytes()).unwrap();
    judge(&list(&corpus, "vectors")[1], &corpus)
}

/// The runner itself: a right row, and wrong ones.
#[test]
fn the_runner_judges_a_reply() {
    // {22: {0: h'{1: 5}'}}
    let reply = batch_with_record(&unhex("81168100c40581c4010105"));
    let reply: String = reply.iter().map(|byte| format!("{byte:02x}")).collect();
    let judged = |records: &str| {
        let expected = format!(
            r#"{{
                "kind": "batch",
                "response": {{
                    "id": {{"$i64": "1"}},
                    "results": {{"a": {{"records": {records}}}}},
                    "execution_plan": [["a"]],
                    "execution_time_us": 5
                }}
            }}"#
        );
        judged(&reply, &expected)
    };
    assert_eq!(judged(r#"[{"n": 5}]"#), Ok(()));
    assert_eq!(judged(r#"[{"n": {"$i64": "5"}}]"#), Ok(()));
    for (records, place) in [
        ("[]", "$.response.results.a.records"),
        (r#"[{"n": 6}]"#, "$.response.results.a.records[0].n"),
        (r#"[{"n": 5, "m": 1}]"#, "$.response.results.a.records[0].m"),
        ("[{}]", "$.response.results.a.records[0].n"),
    ] {
        let error = judged(records).unwrap_err();
        assert!(error.starts_with(place), "{error}");
    }
}

#[test]
fn the_runner_judges_a_refusal() {
    // {14: {0: 6, 10: [{0: 87, 2: 0, 3: [2]}]}}
    let reply = "810e8200060a918300570200039102";
    let row = |message: &str, fields: &str| {
        let expected = format!(
            r#"{{
                "kind": "error",
                "code": "validation",
                "message": "{message}",
                "faults": [
                    {{"code": "type_mismatch", "repo": 0, "path": [2], "fields": {fields}}}
                ]
            }}"#
        );
        judged(reply, &expected)
    };
    let words = "Validation failed: type_mismatch path=[2]";
    assert_eq!(row(words, r#"["m"]"#), Ok(()));
    assert!(row(words, r#"["n"]"#).is_err());
    assert!(row("Invalid request", r#"["m"]"#).is_err());
}

/// A reply without its request cannot be named, and is not let through.
#[test]
fn the_runner_refuses_a_row_without_its_request() {
    let corpus = json::parse(
        br#"{
            "dictionaries": {"full": {}},
            "vectors": [
                {"name": "a", "kind": "reply", "request": "b", "hex": "00", "named": {"kind": "pong"}},
                {"name": "b", "kind": "reply", "hex": "00", "named": {"kind": "pong"}}
            ]
        }"#,
    )
    .unwrap();
    for row in list(&corpus, "vectors") {
        assert!(judge(row, &corpus).is_err(), "{row:?}");
    }
}
