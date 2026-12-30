//! The `when`/`after` refusal of the online-export dispatch form, driven
//! through the QUERY BUILDER (never raw JSON): a batch entry carrying a
//! `when` guard or an `after` ordering edge must be refused atomically
//! with the Validation wire-fault classification, because the direct
//! export dispatch bypasses the planner that would otherwise honour them.

use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::conn_services::ConnectionServices;
use shamir_connect::server::dispatch::RequestHandler;
use shamir_connect::server::session::{Session, SessionPermissions};
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_builder::wire::admin::read_log;
use shamir_query_types::admin::ReadLogReq;
use shamir_query_types::batch::BatchOp;
use shamir_query_types::filter::{Filter, FilterValue};
use shamir_query_types::read::{FieldId, FieldTarget, IdPath, OpSlot};
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::{DbRequest, DbResponse, WireFaultCode};

use crate::db_handler::export_gate::{export_dispatch, ExportDispatch};

/// A SCRAM superuser session for direct server-boundary requests.
fn superuser_session() -> Session {
    Session::new(
        [83; 16],
        "owner".into(),
        SessionPermissions::new(true, false, vec![]),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [0; 32],
        0,
    )
}

/// The builder-built `StartExport` op for the request envelope `appdb`
/// (`ddl::start_export(..).build()` already produces the `BatchOp`).
fn export_op() -> BatchOp {
    ddl::start_export("appdb").repo("main").build()
}

/// The fixed atomic form refusal, matched field by field.
fn assert_form_refusal(refusal: Box<DbResponse>) {
    match *refusal {
        DbResponse::Error { fault } => {
            let (code, message) = crate::db_handler::db_fault_parts(&fault);
            assert_eq!(
                code, "validation",
                "the refusal must stay classified as the Validation wire fault: {message}"
            );
        }
        other => panic!("the form refusal must be a DbResponse::Error: {other:?}"),
    }
}

/// ReadLog/ReadAudit/ServerMetrics are server refusals in this build.
#[tokio::test]
async fn observation_execute_refuses_after_superuser_and_form_checks_on_wire() {
    let mut built = Batch::new();
    built.op(
        "log",
        read_log(ReadLogReq {
            source: None,
            min_level: None,
            target_prefix: None,
            substring: None,
            from_ns: None,
            to_ns: None,
            limit: None,
            continuation: None,
        }),
    );
    let request = DbRequest::Execute {
        query_version: crate::version::CURRENT_QUERY_LANG_VERSION,
        db: "app".into(),
        batch: built.try_build().unwrap(),
    };
    let server = crate::db_handler::ShamirDbHandler::new(std::sync::Arc::new(
        shamir_db::ShamirDb::init_memory().await.unwrap(),
    ));
    let owner = superuser_session();
    let wire = server
        .handle(
            &owner,
            &wire_encode(&request).unwrap(),
            &ConnectionServices::without_push(0),
        )
        .await
        .unwrap();
    let DbResponse::Error { fault } = wire_decode::<DbResponse>(&wire).unwrap() else {
        panic!("expected standalone observation refusal");
    };
    assert_eq!(fault.code, WireFaultCode::UnsupportedOperation);

    let mut ordinary = superuser_session();
    ordinary.permissions.is_superuser = false;
    let denied = server
        .handle(
            &ordinary,
            &wire_encode(&request).unwrap(),
            &ConnectionServices::without_push(0),
        )
        .await
        .unwrap();
    let DbResponse::Error { fault } = wire_decode::<DbResponse>(&denied).unwrap() else {
        panic!("expected rights refusal");
    };
    assert_eq!(fault.code, WireFaultCode::PermissionDenied);

    let mut inner = Batch::new();
    inner.op(
        "log",
        read_log(ReadLogReq {
            source: None,
            min_level: None,
            target_prefix: None,
            substring: None,
            from_ns: None,
            to_ns: None,
            limit: None,
            continuation: None,
        }),
    );
    let mut outer = Batch::new();
    outer.sub_batch_no_bind("child", inner.build());
    let tx_request = DbRequest::TxExecute {
        query_version: crate::version::CURRENT_QUERY_LANG_VERSION,
        db: "app".into(),
        tx_handle: 1,
        batch: outer,
    };
    let denied = server
        .handle(
            &owner,
            &wire_encode(&tx_request).unwrap(),
            &ConnectionServices::without_push(0),
        )
        .await
        .unwrap();
    let DbResponse::Error { fault } = wire_decode::<DbResponse>(&denied).unwrap() else {
        panic!("expected nested interactive transaction refusal");
    };
    assert_eq!(fault.code, WireFaultCode::InvalidRequest);
}

/// Control: the builder's plain standalone export entry is a valid dispatch.
///
/// Mutant killed by the pair: a validator that refuses EVERY export batch
/// (or accepts everything) fails this control or the two refusal tests.
#[test]
fn a_plain_builder_export_entry_is_a_valid_dispatch() {
    let mut batch = Batch::new();
    batch.op("export", export_op());
    let request = batch.try_build().expect("the plain batch must build");
    let session = superuser_session();
    let dispatch = export_dispatch(&session, &request, "appdb")
        .expect("a plain standalone export entry must dispatch");
    assert!(
        matches!(dispatch, Some(ExportDispatch::Start(_))),
        "the plain entry must dispatch as an export start: {dispatch:?}"
    );
}

/// A `when` guard on the export entry is refused: the direct dispatch
/// bypasses the planner, so the condition would be ignored, not honoured.
///
/// Mutant: removing the `visit.entry.when.is_some()` arm of
/// `export_dispatch_form` (`repo_admin/support/export_gate.rs`) admits the
/// guarded entry and the refusal assertion fails.
#[test]
fn a_when_guard_on_the_export_entry_is_refused() {
    let mut batch = Batch::new();
    let export = batch.op("export", export_op());
    batch.when(
        &export,
        Filter::Eq {
            field: FieldTarget::Source(
                IdPath::new(vec![FieldId::new(1).expect("nonzero field id")])
                    .expect("nonempty path"),
            ),
            value: FilterValue::Bool(true),
        },
    );
    let request = batch.try_build().expect("the guarded batch must build");
    let session = superuser_session();
    let refusal = export_dispatch(&session, &request, "appdb")
        .expect_err("a `when` guard must be refused on the export form");
    assert_form_refusal(refusal);
}

/// An `after` ordering edge onto the export entry is refused for the same
/// reason. The fixture is a SINGLE entry carrying the edge: a second
/// entry would hit the mixed-batch rejection with the identical response,
/// so removing only the `after` check would leave the test green. The
/// builder refuses a self-referencing `after` edge at validation time
/// (`BuildError::SelfReference`), so the single-entry batch is built
/// normally and the edge is set on the BUILT request — the only validator
/// this test exercises beyond the builder is the export form gate.
///
/// Mutant: removing the `!visit.entry.after.is_empty()` arm of
/// `export_dispatch_form` (`repo_admin/support/export_gate.rs`) admits the
/// edged entry and the refusal assertion fails.
#[test]
fn an_after_edge_onto_the_export_entry_is_refused() {
    let mut batch = Batch::new();
    batch.op("export", export_op());
    let mut request = batch.try_build().expect("the plain batch must build");
    request
        .queries
        .get_mut(&OpSlot(0))
        .expect("the single export entry is present")
        .after = vec![OpSlot(0)];
    let session = superuser_session();
    let refusal = export_dispatch(&session, &request, "appdb")
        .expect_err("an `after` edge must be refused on the export form");
    assert_form_refusal(refusal);
}
