//! An emulated server with one dictionary: answers ops 60/61 like the real
//! one (it ignores the request's fence) and hands other batches to the test.

use std::sync::{Arc, Mutex};

use shamir_collections::{new_map, TMap};
use shamir_connect::common::envelope::ResponseEnvelope;
use shamir_query_types::admin::{DictionaryDumpReceipt, DictionaryReceipt, DictionaryTouchReceipt};
use shamir_query_types::batch::{BatchOp, BatchRequest, BatchResponse};
use shamir_query_types::read::{OpSlot, QueryRecord, QueryResult, TypedReplyDto};
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::{CursorId, DbRequest, DbResponse, WireFault, WireFaultCode};
use shamir_query_types::write::DVal;
use shamir_transport_tcp::framing::{read_frame, write_frame, MAX_FRAME_SIZE_DEFAULT};
use tokio::io::duplex;

use crate::client::{LifecycleHooks, TestRequestFrame};
use crate::Client;

pub(super) const INC: [u8; 16] = [7; 16];
pub(super) const INC2: [u8; 16] = [8; 16];

type OnBatch = Box<dyn FnMut(&mut Fake, &BatchRequest) -> DbResponse + Send>;

pub(super) struct Fake {
    pub(super) incarnation: [u8; 16],
    /// Id = position + 1.
    pub(super) names: Vec<String>,
    /// Refuse op 61 like a principal without write permission.
    pub(super) read_only: bool,
    /// Refuse dictionary dumps when exercising a failed post-refusal refresh.
    pub(super) refuse_dump: bool,
    pub(super) log: Vec<&'static str>,
    pub(super) batches: Vec<BatchRequest>,
    on_batch: Option<OnBatch>,
}

impl Fake {
    pub(super) fn new(names: &[&str]) -> Self {
        Fake {
            incarnation: INC,
            names: names.iter().map(|name| (*name).to_owned()).collect(),
            read_only: false,
            refuse_dump: false,
            log: Vec::new(),
            batches: Vec::new(),
            on_batch: None,
        }
    }

    pub(super) fn on_batch(
        mut self,
        handler: impl FnMut(&mut Fake, &BatchRequest) -> DbResponse + Send + 'static,
    ) -> Self {
        self.on_batch = Some(Box::new(handler));
        self
    }

    pub(super) fn refuse_dump_after_batch(mut self) -> Self {
        self.refuse_dump = true;
        self
    }

    pub(super) fn id_of(&self, name: &str) -> u64 {
        let position = self.names.iter().position(|known| known == name);
        position.expect("registered name") as u64 + 1
    }

    fn register(&mut self, name: &str) -> u64 {
        if !self.names.iter().any(|known| known == name) {
            self.names.push(name.to_owned());
        }
        self.id_of(name)
    }

    fn answer(&mut self, request: DbRequest) -> DbResponse {
        match request {
            DbRequest::Execute { batch, .. } => {
                let first = batch.queries.iter().next().expect("one op");
                match &first.1.op {
                    BatchOp::InternerDump(op) => {
                        self.log.push("dump");
                        if self.refuse_dump && !self.batches.is_empty() {
                            return refusal(WireFaultCode::AccessDenied);
                        }
                        let since = op.since.unwrap_or(0);
                        let receipt = DictionaryReceipt::Dump(DictionaryDumpReceipt {
                            incarnation: self.incarnation,
                            watermark: self.names.len() as u64,
                            entries: self
                                .names
                                .iter()
                                .enumerate()
                                .map(|(at, name)| (at as u64 + 1, name.clone()))
                                .filter(|(id, _)| *id > since)
                                .collect(),
                        });
                        reply(*first.0, dictionary(receipt))
                    }
                    BatchOp::InternerTouch(op) => {
                        self.log.push("touch");
                        if self.read_only {
                            return refusal(WireFaultCode::AccessDenied);
                        }
                        let ids = op.names.iter().map(|name| self.register(name)).collect();
                        let receipt = DictionaryReceipt::Touch(DictionaryTouchReceipt {
                            incarnation: self.incarnation,
                            observed_high: self.names.len() as u64,
                            ids,
                        });
                        reply(*first.0, dictionary(receipt))
                    }
                    _ => {
                        self.log.push("batch");
                        self.batches.push(batch.clone());
                        match self.on_batch.take() {
                            Some(mut handler) => {
                                let response = handler(self, &batch);
                                self.on_batch = Some(handler);
                                response
                            }
                            None => rows(Vec::new()),
                        }
                    }
                }
            }
            // The real fence check: the incarnation must be the live one.
            DbRequest::CreateCursor { scopes, .. } => {
                self.log.push("cursor");
                if scopes[0].incarnation.as_slice() != self.incarnation {
                    return refusal(WireFaultCode::InvalidRequest);
                }
                DbResponse::CursorPage {
                    cursor_id: CursorId(5),
                    page: Box::new(QueryResult::records_only(vec![self.row("name", "Ann")])),
                    has_more: false,
                }
            }
            other => panic!("unexpected request: {other:?}"),
        }
    }

    /// A full row holding one string field.
    pub(super) fn row(&self, field: &str, value: &str) -> QueryRecord {
        let id = shamir_query_types::read::FieldId::new(self.id_of(field)).expect("nonzero");
        let mut map = TMap::default();
        map.insert(id, DVal::String(value.to_owned()));
        QueryRecord::Full(DVal::Map(map), None)
    }
}

fn dictionary(receipt: DictionaryReceipt) -> QueryRecord {
    QueryRecord::TypedReply(Box::new(TypedReplyDto::DictionaryReceipt(receipt)))
}

fn reply(slot: OpSlot, record: QueryRecord) -> DbResponse {
    rows(vec![(slot.0, vec![record])])
}

pub(super) fn rows(results: Vec<(u64, Vec<QueryRecord>)>) -> DbResponse {
    let mut out = new_map();
    for (slot, records) in results {
        out.insert(OpSlot(slot), QueryResult::records_only(records));
    }
    DbResponse::Batch {
        response: BatchResponse::default()
            .with_id(0)
            .with_results(out)
            .with_execution_plan(Vec::new())
            .with_edge_provenance(new_map())
            .with_execution_time_us(0)
            .with_transaction(None)
            .with_interner_delta(new_map()),
    }
}

pub(super) fn refusal(code: WireFaultCode) -> DbResponse {
    DbResponse::Error {
        fault: Box::new(WireFault::code(code)),
    }
}

fn refusal_with_scope_marker(code: WireFaultCode, slot: u64) -> DbResponse {
    let mut fault = WireFault::code(code);
    fault.repo = Some(slot);
    DbResponse::Error {
        fault: Box::new(fault),
    }
}

/// A client wired to `fake` over in-memory pipes.
pub(super) fn connect(fake: Fake) -> (Client, Arc<Mutex<Fake>>) {
    let (to_server, mut server_reader) = duplex(64 * 1024);
    let (mut server_writer, from_server) = duplex(64 * 1024);
    let client = Client::for_test(from_server, to_server, LifecycleHooks::default());
    let fake = Arc::new(Mutex::new(fake));
    let served = Arc::clone(&fake);
    tokio::spawn(async move {
        while let Ok(frame) = read_frame(&mut server_reader, MAX_FRAME_SIZE_DEFAULT).await {
            let envelope = TestRequestFrame::from_msgpack(&frame).expect("request envelope");
            let request: DbRequest = wire_decode(&envelope.req).expect("decode request");
            let response = served.lock().expect("fake state").answer(request);
            let payload = wire_encode(&response).expect("encode response");
            let bytes = ResponseEnvelope::ok(envelope.request_id, payload)
                .to_msgpack()
                .expect("encode envelope");
            write_frame(&mut server_writer, &bytes)
                .await
                .expect("write reply");
        }
    });
    (client, fake)
}
