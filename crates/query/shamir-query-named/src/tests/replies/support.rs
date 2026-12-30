//! A reply of the server, the request it answers and what the caller gets.

use serde_json::Value;
use shamir_query_types::batch::BatchResponse;
use shamir_query_types::read::{OpSlot, QueryRecord, QueryResult, TypedReplyDto};
use shamir_query_types::wire::preflight::encode_reply;
use shamir_query_types::wire::DbResponse;

use crate::tests::cases::{names_for, request_of, vector_hex, Dictionary};
use crate::{json, parse, render, wanted_ids, IdNames, Ids, NamedError, ReplyPlan, WantedIds};

/// More than any reply of the tests takes.
const LIMIT: usize = 1 << 20;

/// A reply in the numeric form and what it has to become.
pub(in crate::tests) struct Answer {
    pub(in crate::tests) name: &'static str,
    pub(in crate::tests) request: String,
    pub(in crate::tests) reply: Vec<u8>,
    pub(in crate::tests) expected: Value,
}

impl Answer {
    pub(in crate::tests) fn check(&self) {
        let named = named(&self.request, &self.reply)
            .unwrap_or_else(|error| panic!("{}: {error}", self.name));
        assert_eq!(named, self.expected, "{}: {named:#}", self.name);
    }
}

/// What the caller does between the two passes: a name for every id that was
/// asked for, by the fixed dictionaries.
pub(in crate::tests) fn ids_for(wanted: &WantedIds) -> Ids {
    let mut ids = Ids::new();
    for (repo, asked) in &wanted.repos {
        let Some(dictionary) = Dictionary::of(repo) else {
            continue;
        };
        let names = asked.ids.iter();
        let names = names.filter_map(|id| Some((*id, dictionary.name(*id)?.to_owned())));
        let names = IdNames::new(dictionary.incarnation(), names);
        ids.insert(repo.clone(), names);
    }
    ids
}

pub(in crate::tests) fn plan_of(request: &str) -> ReplyPlan {
    let request = parse(request.as_bytes()).unwrap_or_else(|error| panic!("{error}\n{request}"));
    request.reply_plan(&names_for(request.wanted()))
}

/// The text of `reply` by the plan of its request.
pub(in crate::tests) fn by_plan(plan: &ReplyPlan, reply: &[u8]) -> Result<String, NamedError> {
    let wanted = wanted_ids(plan, reply)?;
    let text = render(plan, reply, &ids_for(&wanted), LIMIT).text?;
    Ok(String::from_utf8(text).unwrap())
}

/// The text of `reply` to `request`.
pub(in crate::tests) fn rendered(request: &str, reply: &[u8]) -> Result<String, NamedError> {
    by_plan(&plan_of(request), reply)
}

/// The named reply. The strict reader of the requests takes it, so it is JSON,
/// no member comes twice and no number is beyond what JSON readers keep.
pub(in crate::tests) fn named(request: &str, reply: &[u8]) -> Result<Value, NamedError> {
    let text = rendered(request, reply)?;
    json::parse(text.as_bytes()).unwrap_or_else(|error| panic!("{error}\n{text}"));
    Ok(serde_json::from_str(&text).unwrap())
}

pub(in crate::tests) fn object(text: &str) -> Value {
    serde_json::from_str(text).unwrap_or_else(|error| panic!("{error}\n{text}"))
}

pub(in crate::tests) fn unhex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&text[at..at + 2], 16).unwrap())
        .collect()
}

/// The bytes of a vector the Rust codec, TypeScript and Node share.
pub(in crate::tests) fn vector(name: &str) -> Vec<u8> {
    unhex(vector_hex(name))
}

pub(in crate::tests) fn encoded(reply: &DbResponse) -> Vec<u8> {
    encode_reply(reply).unwrap()
}

/// The reply to a batch with the one operation `a`, whose result is this.
pub(in crate::tests) fn batch_with(result: QueryResult) -> Vec<u8> {
    let response = BatchResponse::default()
        .with_id(1)
        .with_result(OpSlot(0), result)
        .with_execution_plan(vec![vec![OpSlot(0)]])
        .with_execution_time_us(5);
    encoded(&DbResponse::Batch { response })
}

pub(in crate::tests) fn typed_record(reply: TypedReplyDto) -> Vec<u8> {
    let record = QueryRecord::TypedReply(Box::new(reply));
    batch_with(QueryResult::records_only(vec![record]))
}

/// The same for a record in its bytes.
pub(in crate::tests) fn batch_with_record(record: &[u8]) -> Vec<u8> {
    // {3: {0: {0: 1, 1: {0: {1: [record]}}, 2: [[0]], 4: 5}}}
    let mut reply = unhex("8103810084000101810081");
    reply.extend(unhex("0191"));
    reply.extend(record);
    reply.extend(unhex("0291910004"));
    reply.push(5);
    reply
}

/// The one record of the operation `entry`.
pub(in crate::tests) fn named_record(entry: &str, reply: &[u8]) -> Result<Value, NamedError> {
    let mut named = named(&request_of(&format!("{{\"a\": {entry}}}")), reply)?;
    Ok(named["response"]["results"]["a"]["records"][0].take())
}
