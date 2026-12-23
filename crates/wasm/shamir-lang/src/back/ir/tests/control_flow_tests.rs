//! Block graphs of lowered control flow, and whole compilation of nestings.

use crate::api::{CompileLimits, Stage};
use crate::back::ir::{verify, BlockId, InstKind, IrFunction, IrModule, Terminator};
use crate::front::{self, CompileBudget};
use crate::sem;
use crate::{compile, CompileOptions};

fn lower_source(source: &str) -> IrModule {
    let limits = CompileLimits::default();
    let module = front::parse(source, &limits).expect("fixture parses");
    let typed = sem::check(&module, &limits, Stage::Mvp).expect("fixture checks");
    let mut budget = CompileBudget::new(&limits).expect("default limits");
    let lowered =
        crate::back::lower::lower(&module, &typed, &limits, &mut budget).expect("fixture lowers");
    verify(&lowered).expect("lowered module verifies");
    lowered
}

fn targets(function: &IrFunction, block: usize) -> String {
    match &function.blocks[block].terminator {
        Terminator::Return(_) => "return".to_string(),
        Terminator::Branch(target) => format!("br {}", target.0),
        Terminator::BranchIf {
            then, else_, join, ..
        } => format!(
            "if {} {} join {:?}",
            then.0,
            else_.0,
            join.map(|join| join.0)
        ),
        Terminator::LoopTest {
            body, exit, latch, ..
        } => format!(
            "test {} {} latch {:?}",
            body.0,
            exit.0,
            latch.map(|latch| latch.0)
        ),
        other => format!("{other:?}"),
    }
}

fn graph(source: &str) -> Vec<String> {
    let ir = lower_source(source);
    let function = &ir.functions[0];
    (0..function.blocks.len())
        .map(|block| targets(function, block))
        .collect()
}

#[test]
fn an_inner_join_leads_to_the_outer_join() {
    let found = graph(
        "@entry scalar probe(a: bool, b: bool) -> i64 {
           let x: i64 = 0;
           if (a) { if (b) { x = 1; } else { x = 2; } x = 3; } else { x = 4; }
           return x;
         }",
    );
    assert_eq!(
        found,
        [
            "if 1 2 join Some(6)",
            "if 3 4 join Some(5)",
            "br 6",
            "br 5",
            "br 5",
            "br 6",
            "return",
        ]
    );
}

#[test]
fn a_logical_loop_condition_is_tested_where_it_ends() {
    let found = graph(
        "@entry scalar probe(a: bool) -> i64 {
           let i: i64 = 0;
           while (a && i < 3) { i = i + 1; }
           return i;
         }",
    );
    assert_eq!(
        found,
        [
            "br 1",
            "if 2 3 join Some(4)",
            "br 4",
            "br 4",
            "test 5 6 latch None",
            "br 1",
            "return",
        ]
    );
}

#[test]
fn a_for_records_its_latch_only_when_the_body_reaches_it() {
    let reached = graph(
        "@entry scalar probe() -> i64 {
           let t: i64 = 0;
           for (i in 0..3) { t = t + i; }
           return t;
         }",
    );
    assert_eq!(
        reached,
        ["br 1", "test 2 4 latch Some(3)", "br 3", "br 1", "return"]
    );
    let left = graph(
        "@entry scalar probe() -> i64 {
           for (i in 0..3) { return i; }
           return 0;
         }",
    );
    assert_eq!(left, ["br 1", "test 2 3 latch None", "return", "return"]);
}

#[test]
fn arms_that_both_leave_have_no_join_and_dead_code_is_dropped() {
    let found = graph(
        "@entry scalar probe(a: bool) -> i64 {
           if (a) { return 1; } else { return 2; }
           return 3;
         }",
    );
    assert_eq!(found, ["if 1 2 join None", "return", "return"]);
}

/// Blocks filled out of index order keep their own operands: the inner split
/// is built before the outer `else` arm that precedes it in the arena.
#[test]
fn operands_follow_their_blocks_into_the_arena() {
    let ir = lower_source(
        "@entry scalar probe(a: bool, b: bool, c: bool) -> i64 {
           let r: i64 = 0;
           if (a) {
             if (b) { r = 1; }
             const keep: bool = b;
             if (c) { r = 3; }
           } else { r = 2; }
           return r;
         }",
    );
    let function = &ir.functions[0];
    let tested: Vec<u32> = function
        .blocks
        .iter()
        .filter_map(|block| match block.terminator {
            Terminator::BranchIf { cond, .. } => match function.insts[cond.index()].kind {
                InstKind::LocalGet(slot) => Some(slot),
                _ => None,
            },
            _ => None,
        })
        .collect();
    assert_eq!(tested, [0, 1, 2]);
    assert!(matches!(
        function.blocks[0].terminator,
        Terminator::BranchIf {
            then: BlockId(1),
            ..
        }
    ));
}

/// Each shape goes through the whole pipeline: verifier, emitter and the
/// admission of the emitted module (which validates its operand stack).
#[test]
fn every_nesting_compiles() {
    let bodies = [
        "if (a) { if (b) { t = 1; } } t = t + 1;",
        "if (a) { t = 1; } else if (b) { t = 2; } else { t = 3; } t = t + 1;",
        "if (a) { a && b; } else { a || b; } t = 1;",
        "if (a) { t = b ? 1 : 2; } else { t = a ? (b ? 3 : 4) : 5; }",
        "if (a) { while (t < 3) { t = t + 1; } } t = t + 1;",
        "if (a) { t = 1; } else { while (t < 3) { t = t + 1; } }",
        "if (a) { while (t < 3) { t = t + 1; } } else { for (i in 0..2) { t = t + i; } }",
        "while (t < 3 && (a || b)) { t = t + 1; }",
        "while (t < (a ? 3 : 1) || (b && t < 4)) { t = t + 1; }",
        "for (i in (a ? 0 : 1)..(b ? 3 : 2)) { t = t + i; }",
        "for (x in (a ? [1] : [2, 3])) { t = t + x; }",
        "for (i in 0..4) { if (i == 1) { continue; } if (b) { t = 1; } else { t = 2; } t = t + 1; }",
        "for (i in 0..4) { if (a) { if (i == 2) { break; } t = 1; } else { t = 2; } t = t + 1; }",
        "for (i in 0..2) { while (t < 9) { t = t + 1; if (a) { continue; } else { break; } } }",
        "for (i in 0..2) { if (a) { return 1; } else { break; } }",
        "while (true) { break; t = 9; }",
        "for (i in 0..2) { continue; t = 9; }",
        "if (a) { if (b) { throw \"x\"; } else { return 1; } }",
        "if (a && (b && t > 0)) { t = 1; }",
    ];
    for body in bodies {
        let source = format!(
            "@entry scalar probe(a: bool, b: bool) -> i64 {{ let t: i64 = 0; {body} return t; }}"
        );
        let first = compile(&source, &CompileOptions::default())
            .unwrap_or_else(|error| panic!("{body}: {error:?}"));
        let second = compile(&source, &CompileOptions::default()).expect("same source");
        assert_eq!(first.wasm, second.wasm, "{body}: deterministic");
    }
}
