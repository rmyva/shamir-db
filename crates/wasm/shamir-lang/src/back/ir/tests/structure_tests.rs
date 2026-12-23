//! Block graphs the emitter cannot express are refused by the verifier: each
//! one passes the id, kind, direction and reachability rules on its own.

use crate::api::{CompileLimits, Span};
use crate::back::ir::verifier::VerifierError;
use crate::back::ir::{
    verify, BlockId, BlockKind, InstId, InstKind, IrBuilder, IrError, IrLimits, IrModule, ValueKind,
};
use crate::front::CompileBudget;

/// Builds one void function; `shape` receives the builder with block 0 open
/// and an I32 local to test conditions with.
fn graph(shape: impl FnOnce(&mut IrBuilder) -> Result<(), IrError>) -> IrModule {
    let limits = IrLimits {
        max_ir_nodes: usize::MAX,
        max_ir_nodes_per_function: usize::MAX,
        max_single_literal_bytes: usize::MAX,
        max_total_literal_bytes: usize::MAX,
        max_static_bytes: usize::MAX,
    };
    let mut budget = CompileBudget::new(&CompileLimits::default()).expect("default limits");
    let mut builder = IrBuilder::new(limits, &mut budget);
    builder
        .begin_function(vec![ValueKind::I32], None, Vec::new())
        .expect("begin");
    builder.open_block(None).expect("entry");
    shape(&mut builder).expect("shape builds");
    builder.finish_function().expect("finish");
    builder.finish().expect("module")
}

fn cond(builder: &mut IrBuilder) -> Result<InstId, IrError> {
    builder.append(InstKind::LocalGet(0), Span::source_start())
}

/// Opens `count` blocks and makes `back` current again.
fn open(builder: &mut IrBuilder, count: u32, back: u32) -> Result<(), IrError> {
    for _ in 0..count {
        builder.open_block(None)?;
    }
    builder.set_current(BlockId(back))
}

fn refused(module: &IrModule, label: &str) {
    let error = verify(module).expect_err(label);
    assert!(
        matches!(error, VerifierError::Unstructured { .. }),
        "{label}: {error:?}"
    );
}

#[test]
fn accepts_an_if_with_its_recorded_join() {
    let module = graph(|b| {
        let c = cond(b)?;
        open(b, 3, 0)?;
        b.terminate_branch_if(c, BlockId(1), BlockId(2), Some(BlockId(3)))?;
        for arm in [1, 2] {
            b.set_current(BlockId(arm))?;
            b.terminate_branch(BlockId(3))?;
        }
        b.set_current(BlockId(3))?;
        b.terminate_return(None)
    });
    verify(&module).expect("a diamond is structured");
}

#[test]
fn refuses_an_arm_that_runs_past_its_join() {
    let module = graph(|b| {
        let c = cond(b)?;
        open(b, 4, 0)?;
        b.terminate_branch_if(c, BlockId(1), BlockId(2), Some(BlockId(3)))?;
        b.set_current(BlockId(1))?;
        b.terminate_branch(BlockId(3))?;
        b.set_current(BlockId(2))?;
        b.terminate_branch(BlockId(4))?;
        b.set_current(BlockId(3))?;
        b.terminate_branch(BlockId(4))?;
        b.set_current(BlockId(4))?;
        b.terminate_return(None)
    });
    refused(&module, "arm past its join");
}

#[test]
fn refuses_an_inner_arm_that_jumps_to_the_outer_join() {
    let module = graph(|b| {
        let c = cond(b)?;
        open(b, 6, 0)?;
        b.terminate_branch_if(c, BlockId(1), BlockId(2), Some(BlockId(6)))?;
        b.set_current(BlockId(1))?;
        let c = cond(b)?;
        b.terminate_branch_if(c, BlockId(3), BlockId(4), Some(BlockId(5)))?;
        for (block, target) in [(2, 6), (3, 6), (4, 5), (5, 6)] {
            b.set_current(BlockId(block))?;
            b.terminate_branch(BlockId(target))?;
        }
        b.set_current(BlockId(6))?;
        b.terminate_return(None)
    });
    refused(&module, "inner arm to the outer join");
}

#[test]
fn refuses_a_branch_into_the_sibling_arm() {
    let module = graph(|b| {
        let c = cond(b)?;
        open(b, 2, 0)?;
        b.terminate_branch_if(c, BlockId(1), BlockId(2), None)?;
        b.set_current(BlockId(1))?;
        b.terminate_branch(BlockId(2))?;
        b.set_current(BlockId(2))?;
        b.terminate_return(None)
    });
    refused(&module, "branch into the sibling arm");
}

#[test]
fn refuses_a_loop_without_a_test() {
    let module = graph(|b| {
        b.open_loop(0)?;
        b.set_current(BlockId(0))?;
        b.terminate_branch(BlockId(1))?;
        b.set_current(BlockId(1))?;
        b.terminate_return(None)
    });
    assert_eq!(module.functions[0].blocks[1].kind, BlockKind::Loop);
    refused(&module, "loop without a test");
}

#[test]
fn refuses_a_loop_condition_whose_arms_both_leave() {
    let module = graph(|b| {
        b.open_loop(0)?;
        b.set_current(BlockId(0))?;
        b.terminate_branch(BlockId(1))?;
        b.set_current(BlockId(1))?;
        let c = cond(b)?;
        for _ in 0..2 {
            b.open_block(Some(0))?;
            b.terminate_return(None)?;
        }
        b.set_current(BlockId(1))?;
        b.terminate_branch_if(c, BlockId(2), BlockId(3), None)
    });
    refused(&module, "condition without a way to its test");
}

#[test]
fn refuses_a_loop_test_outside_a_loop() {
    let module = graph(|b| {
        let c = cond(b)?;
        open(b, 2, 0)?;
        b.terminate_loop_test(c, false, BlockId(1), BlockId(2), None)?;
        for block in [1, 2] {
            b.set_current(BlockId(block))?;
            b.terminate_return(None)?;
        }
        Ok(())
    });
    refused(&module, "test outside a loop");
}
