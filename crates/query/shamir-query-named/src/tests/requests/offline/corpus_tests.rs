//! Every request row of `named_vectors.json`, which the TypeScript client wrote:
//! named -> numeric -> named, and the same request out of the Rust builders.

use std::collections::BTreeSet;

use shamir_query_builder::{read_audit, read_log, select, server_metrics, Query};
use shamir_query_types::admin::observe::{
    LogLevel, LogSource, ReadAuditReq, ReadLogReq, ServerMetricsReq,
};
use shamir_query_types::hmac::{hmac_policy, supplied_hmac, HmacPolicy};
use shamir_query_types::wire::DbRequest;

use super::rows::{built, more, offline_only, App, CANNOT};
use super::support::{confirmation, is_same, means, raised, rows, says, settled, Fixed, RowNames};
use crate::json::{self, Json};
use crate::tables::{is_confirmed, tables, Ty};
use crate::tests::cases::{self, names_for, Case};
use crate::tests::requests::operation_tests::walk;
use crate::tests::vectors_tests::{corpus, dictionary_of, names_of};
use crate::{
    parse, parse_with_draft, requests_with_hmac, to_named_request, Confirm, OfflineNames,
    OfflineRequest, Wanted,
};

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
        let written = raised(&named, confirmation(&named), &names, &spelling)?;
        says(&named, &written, &names)
    };
    let mut count = 0;
    let wrong = rows(corpus, "request").filter_map(|(name, row)| {
        count += 1;
        let error = check(row).err()?;
        Some(format!("{name}: {error}"))
    });
    assert_none(wrong.collect());
    assert!(count > 300, "only {count} rows were compared");
}

#[test]
fn the_builders_write_every_row() {
    let corpus = &corpus();
    let app = &App::new();
    let is_row = |name: &str| rows(corpus, "request").any(|(known, _)| known == name);
    let mut built = built(corpus, app);
    built.extend(offline_only(app));
    // Those the corpus has by now.
    built.extend(more(app).into_iter().filter(|(name, _)| is_row(name)));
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
        Some(format!("{name}: {error}"))
    });
    assert_none(wrong.collect());

    let names = built.iter().map(|(name, _)| *name);
    let names = names.chain(CANNOT.iter().map(|(name, _)| *name));
    let unknown = names.filter(|name| !is_row(name)).map(str::to_owned);
    assert_none(unknown.collect());
}

/// One function builds a request for a program with a server and for one without:
/// the text of the second becomes the bytes of the first. The rows of
/// `offline_only` are left out.
#[test]
fn both_kinds_of_batch_make_one_request() {
    let corpus = &corpus();
    let names = &names_of(dictionary_of(&Json::Null, corpus));
    let (app, connected) = (&App::new(), &App::connected(corpus));
    let mut by_name = built(corpus, app);
    by_name.extend(more(app));
    let mut by_id = built(corpus, connected);
    by_id.extend(more(connected));
    assert_eq!(by_name.len(), by_id.len());

    let confirm = |name: &str| {
        let row = rows(corpus, "request").find(|(known, _)| *known == name);
        let named = row.and_then(|(_, row)| row.get("named"));
        named.map_or(Confirm::No, confirmation)
    };
    let pairs = by_name.into_iter().zip(by_id);
    let wrong = pairs.filter_map(|((name, request), (same_name, numeric))| {
        assert_eq!(name, same_name);
        let error = is_same(request, numeric, confirm(name), names).err()?;
        Some(format!("{name}: {error}"))
    });
    assert_none(wrong.collect());
}

fn every_case() -> Vec<Case> {
    [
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
    .collect()
}

/// The requests of the other tests have forms the TypeScript client never writes.
#[test]
fn every_case_becomes_the_same_request() {
    // A new record with a field named `$fn`.
    let unstorable = "value of maps that look like tags and expressions";
    let cases = every_case();
    let wrong = cases.iter().filter_map(|case| {
        let named = settled(&json::parse(case.named.as_bytes()).unwrap());
        let written = raised(&named, confirmation(&named), &names_for, &Fixed);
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

/// `Confirm::Yes` confirms what the server asks a tag for, by its own lists, and
/// nothing that has no place for one.
#[test]
fn every_tag_the_server_asks_for_is_written() {
    let mut confirmed = BTreeSet::new();
    for Case { name, named, .. } in every_case() {
        let named = settled(&json::parse(named.as_bytes()).unwrap());
        let Ok(written) = raised(&named, Confirm::Yes, &names_for, &Fixed) else {
            continue; // judged above
        };
        let (request, draft) = parse_with_draft(&written).unwrap();
        let (DbRequest::Execute { batch, .. } | DbRequest::TxExecute { batch, .. }) = &draft else {
            let is_confirmed = json::parse(&written).unwrap().get("hmac").is_some();
            let is_known = requests_with_hmac().unwrap().contains(&request.op());
            assert_eq!(is_confirmed, is_known, "{name}");
            continue;
        };
        let mut operations = Vec::new();
        walk(batch, &[], &mut operations);
        for (_, op) in operations {
            match supplied_hmac(op) {
                Some(word) => {
                    assert_eq!(word, "confirm", "{name}");
                    confirmed.insert(op.activity_name());
                }
                None => assert_eq!(hmac_policy(op), HmacPolicy::NotGated, "{name}"),
            }
        }
    }
    // Every operation of the tables with the member has been here.
    let tables = tables().unwrap();
    let operations = tables.enumeration("BatchOp").unwrap().variants.iter();
    let tagged = operations.filter(|variant| match variant.fields[0].ty {
        Ty::Named(name) => tables.fields(name).is_some_and(is_confirmed),
        _ => false,
    });
    assert_eq!(confirmed.len(), tagged.count(), "{confirmed:?}");
}

/// The log, the audit log and the metrics hold no field names: every text in their
/// filters is a text.
#[test]
fn what_is_asked_of_the_server_itself() {
    let app = App::new();
    let time = 1_700_000_000_000_000_000;
    let log = ReadLogReq {
        source: Some(LogSource::File),
        min_level: Some(LogLevel::Warn),
        substring: Some("$fn".to_owned()),
        from_time_ns: Some(time),
        ..ReadLogReq::default()
    };
    let audit = ReadAuditReq {
        user: Some("alice".to_owned()),
        through_time_ns: Some(u64::MAX),
        limit: Some(20),
        ..ReadAuditReq::default()
    };
    let metrics = ServerMetricsReq {
        name_prefix: Some("shamir_".to_owned()),
        limit: None,
    };
    for (op, expected) in [
        (
            read_log(log),
            concat!(
                r#"{"read_log":true,"source":"file","min_level":"warn","substring":"$fn","#,
                r#""from_time_ns":{"$i64":"1700000000000000000"}}"#
            ),
        ),
        (
            read_audit(audit),
            concat!(
                r#"{"read_audit":true,"through_time_ns":{"$u64":"18446744073709551615"},"#,
                r#""user":"alice","limit":20}"#
            ),
        ),
        (
            server_metrics(metrics),
            r#"{"server_metrics":true,"name_prefix":"shamir_"}"#,
        ),
        (read_log(ReadLogReq::default()), r#"{"read_log":true}"#),
    ] {
        let request = app.with(|batch| {
            batch.op("a", op);
        });
        let text = to_named_request(request, Confirm::Yes).unwrap();
        let expected = format!(r#""queries":{{"a":{expected}}}"#);
        assert!(text.contains(&expected), "{text}");
        assert!(parse(text.as_bytes()).unwrap().wanted().repos.is_empty());
    }
}
