//! Every request row of `named_vectors.json`, which the TypeScript client wrote:
//! named -> numeric -> named, and the same request out of the Rust builders.

use shamir_query_builder::{select, Query};

use super::rows::{built, App, CANNOT};
use super::support::{confirmation, means, raised, rows, says, settled, Fixed, RowNames};
use crate::json::{self, Json};
use crate::tests::cases::{self, names_for, Case};
use crate::tests::vectors_tests::{corpus, dictionary_of, names_of};
use crate::{to_named_request, Confirm, OfflineNames, OfflineRequest, Wanted};

/// A record the server refuses: a field of it is named `$ref`. The writer refuses
/// it before a name is asked for.
const UNSTORABLE: &str = "insert maps that look like tags";

fn is_unstorable(name: &str, error: &str) -> bool {
    name == UNSTORABLE && error.contains("no new record can have a field named \"$ref\"")
}

fn assert_none(wrong: Vec<String>) {
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn every_row_comes_back() {
    let corpus = &corpus();
    let check = |row: &Json| -> Result<(), String> {
        let named = settled(row.get("named").ok_or("the row has no named form")?);
        let dictionary = dictionary_of(row, corpus);
        let names = |_: &Wanted| names_of(dictionary);
        let spelling = RowNames::new(dictionary, &named).map_err(|error| error.to_string())?;
        says(&named, &raised(&named, &names, &spelling)?, &names)
    };
    let mut count = 0;
    let wrong = rows(corpus, "request").filter_map(|(name, row)| {
        count += 1;
        let error = check(row).err()?;
        (!is_unstorable(name, &error)).then(|| format!("{name}: {error}"))
    });
    assert_none(wrong.collect());
    assert!(count > 300, "only {count} rows were compared");
}

#[test]
fn the_builders_write_every_row() {
    let corpus = &corpus();
    let built = built(corpus);
    let check = |name: &str, row: &Json| -> Result<(), String> {
        let mut requests = built.iter().filter(|(known, _)| *known == name);
        let (request, more) = (requests.next(), requests.next());
        let reason = CANNOT.iter().find(|(known, _)| *known == name);
        let (_, request) = match (request, more, reason) {
            (Some(request), None, None) => request,
            (None, _, Some(_)) => return Ok(()),
            (None, _, None) => return Err("neither built nor listed with a reason".to_owned()),
            _ => return Err("built twice, or built and listed as impossible".to_owned()),
        };
        let named = settled(row.get("named").ok_or("the row has no named form")?);
        let text = to_named_request(request.clone(), confirmation(&named));
        let text = text.map_err(|error| error.to_string())?;
        let names = |_: &Wanted| names_of(dictionary_of(row, corpus));
        says(&named, text.as_bytes(), &names)
    };
    let wrong = rows(corpus, "request").filter_map(|(name, row)| {
        let error = check(name, row).err()?;
        (!is_unstorable(name, &error)).then(|| format!("{name}: {error}"))
    });
    assert_none(wrong.collect());

    let is_row = |name: &str| rows(corpus, "request").any(|(known, _)| known == name);
    let names = built.iter().map(|(name, _)| *name);
    let names = names.chain(CANNOT.iter().map(|(name, _)| *name));
    let unknown = names.filter(|name| !is_row(name)).map(str::to_owned);
    assert_none(unknown.collect());
}

/// The requests of the other tests have forms the TypeScript client never writes.
#[test]
fn every_case_becomes_the_same_request() {
    let cases: Vec<Case> = [
        cases::admin(),
        cases::batches(),
        cases::ddl(),
        cases::filters(),
        cases::migrations(),
        cases::reads(),
        cases::roots(),
        cases::streams(),
        cases::writes(),
    ]
    .into_iter()
    .flatten()
    .collect();
    // A new record with a field named `$fn`.
    let unstorable = "value of maps that look like tags and expressions";
    let wrong = cases.iter().filter_map(|case| {
        let named = settled(&json::parse(case.named.as_bytes()).unwrap());
        let written = raised(&named, &names_for, &Fixed);
        let result = written.and_then(|written| means(&named, &written, &names_for));
        let refused = result.as_ref().is_err_and(|error| {
            error.contains("$.batch.queries.a.values[0].body[1].$fn")
                && error.contains("no new record can have a field named \"$fn\"")
        });
        match result {
            _ if case.name == unstorable => (!refused).then(|| case.name.to_owned()),
            Ok(()) => None,
            Err(error) => Some(format!("{}: {error}", case.name)),
        }
    });
    assert_none(wrong.collect());
}

/// The example of `NAMED_FORM.md`, to the letter.
#[test]
fn the_text_of_a_request() {
    let names = OfflineNames::new();
    let users = Query::from("users").with_scope(names.repo("main"));
    let mut batch = names.batch();
    batch
        .try_query("adults", users.where_gte("age", 18))
        .unwrap();
    let request = OfflineRequest::execute("app", batch).unwrap();
    assert_eq!(
        to_named_request(request, Confirm::No).unwrap(),
        concat!(
            r#"{"op":"execute","query_version":5,"db":"app","batch":{"id":0,"queries":"#,
            r#"{"adults":{"from":"users","where":{"op":"gte","field":["age"],"value":18}}},"#,
            r#""return_all":true}}"#
        )
    );
}

/// No row has a cursor with columns.
#[test]
fn a_cursor_keeps_its_labels() {
    let app = App::new();
    let query = app.users().select([select::named("years", "age")]);
    let request = OfflineRequest::create_cursor("app", &app.names, query, 25).unwrap();
    let text = to_named_request(request, Confirm::No).unwrap();
    let column = r#"{"type":"field","path":["age"],"alias":"years"}"#;
    assert!(text.contains(column), "{text}");
}
