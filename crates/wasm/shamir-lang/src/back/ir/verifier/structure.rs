//! The structured form of one function's block graph: the single walk shared
//! by the verifier, which refuses a graph it cannot express, and the emitter,
//! which writes its steps out. A walk that succeeds covers every block once
//! and turns every edge into a fall-through or a branch to an open label.

use crate::back::ir::module::IrBlock;
use crate::back::ir::module::IrFunction;
use crate::back::ir::ops::BlockKind;
use crate::back::ir::ops::Terminator;
use crate::back::ir::BlockId;
use crate::back::ir::InstId;

/// One step of the structured program, in emission order. A branch depth
/// counts wasm labels: an `if` and a latched body are one, a loop is two.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    /// The instructions of one block.
    Insts(BlockId),
    Return(Option<InstId>),
    Trap(InstId),
    Unreachable,
    Br(u32),
    If(InstId),
    Else,
    EndIf,
    /// `block` (the exit label) around `loop` (the header label).
    Loop,
    /// Leaves the innermost loop when `cond == on`.
    ExitIf {
        cond: InstId,
        on: bool,
    },
    /// `block` whose end is the loop latch.
    Latched,
    EndLatched,
    EndLoop,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Unstructured {
    pub(crate) block: u32,
    pub(crate) detail: &'static str,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Free,
    /// Placed by an enclosing construct: not to be walked into.
    Reserved,
    Done,
}

/// One open wasm label and the block a branch to it reaches.
#[derive(Clone, Copy)]
enum Label {
    If,
    /// Unknown until the loop's test is met.
    Exit(Option<BlockId>),
    /// `resume` is the fall-through target of the region around the loop.
    Header {
        block: BlockId,
        resume: Option<BlockId>,
        tested: bool,
    },
    Latch(BlockId),
}

impl Label {
    fn target(self) -> Option<BlockId> {
        match self {
            Label::If => None,
            Label::Exit(block) => block,
            Label::Header { block, .. } | Label::Latch(block) => Some(block),
        }
    }
}

enum Task {
    /// Walk blocks from `start`; a branch to `end` falls out of the innermost
    /// open construct.
    Chain {
        start: BlockId,
        end: Option<BlockId>,
    },
    Emit(Step),
    /// Emit the closing step and drop its labels.
    Close {
        step: Step,
        labels: usize,
    },
}

struct Walk<'a> {
    blocks: &'a [IrBlock],
    state: Vec<State>,
    labels: Vec<Label>,
    tasks: Vec<Task>,
    steps: Vec<Step>,
}

/// Walks the graph from block 0 through an explicit worklist (no recursion).
pub(crate) fn structure(function: &IrFunction) -> Result<Vec<Step>, Unstructured> {
    let mut walk = Walk {
        blocks: &function.blocks,
        state: vec![State::Free; function.blocks.len()],
        labels: Vec::new(),
        tasks: vec![Task::Chain {
            start: BlockId(0),
            end: None,
        }],
        steps: Vec::new(),
    };
    while let Some(task) = walk.tasks.pop() {
        match task {
            Task::Chain { start, end } => walk.chain(start, end)?,
            Task::Emit(step) => walk.steps.push(step),
            Task::Close { step, labels } => {
                walk.steps.push(step);
                let open = walk.labels.len().saturating_sub(labels);
                walk.labels.truncate(open);
            }
        }
    }
    // A loop whose condition never met its test is still open.
    if !walk.labels.is_empty() {
        return Err(refuse(BlockId(0), "construct left open"));
    }
    if let Some(missed) = walk.state.iter().position(|state| *state != State::Done) {
        return Err(refuse(
            BlockId(missed as u32),
            "block outside the structure",
        ));
    }
    Ok(walk.steps)
}

fn refuse(block: BlockId, detail: &'static str) -> Unstructured {
    Unstructured {
        block: block.0,
        detail,
    }
}

impl Walk<'_> {
    fn chain(&mut self, start: BlockId, mut end: Option<BlockId>) -> Result<(), Unstructured> {
        if self.state_of(start)? == State::Done {
            return Err(refuse(start, "block reached twice"));
        }
        self.set_state(start, State::Done);
        let blocks = self.blocks;
        let mut current = start;
        loop {
            let block = blocks
                .get(current.index())
                .ok_or(refuse(current, "block out of range"))?;
            if block.kind == BlockKind::Loop {
                self.labels.push(Label::Exit(None));
                self.labels.push(Label::Header {
                    block: current,
                    resume: end,
                    tested: false,
                });
                self.steps.push(Step::Loop);
                // The condition leaves the loop only through its test.
                end = None;
            }
            self.steps.push(Step::Insts(current));
            match block.terminator {
                Terminator::Return(value) => self.steps.push(Step::Return(value)),
                Terminator::TrapCell(message) => self.steps.push(Step::Trap(message)),
                Terminator::Unreachable => self.steps.push(Step::Unreachable),
                Terminator::Branch(target) => {
                    if end != Some(target) {
                        if let Some(depth) = self.depth_of(target) {
                            self.steps.push(Step::Br(depth));
                        } else {
                            self.claim(target, State::Done)?;
                            current = target;
                            continue;
                        }
                    }
                }
                Terminator::BranchIf {
                    cond,
                    then,
                    else_,
                    join,
                } => return self.split(cond, then, else_, join, end),
                Terminator::LoopTest {
                    cond,
                    exit_on,
                    body,
                    exit,
                    latch,
                } => return self.test(current, (cond, exit_on), body, exit, latch),
            }
            break;
        }
        if matches!(
            self.labels.last(),
            Some(Label::Header { tested: false, .. })
        ) {
            return Err(refuse(current, "loop condition leaves without its test"));
        }
        Ok(())
    }

    fn split(
        &mut self,
        cond: InstId,
        then: BlockId,
        else_: BlockId,
        join: Option<BlockId>,
        end: Option<BlockId>,
    ) -> Result<(), Unstructured> {
        let no_else = join == Some(else_);
        if let Some(join) = join {
            self.claim(join, State::Reserved)?;
        }
        self.claim(then, State::Reserved)?;
        if !no_else {
            self.claim(else_, State::Reserved)?;
        }
        self.steps.push(Step::If(cond));
        self.labels.push(Label::If);
        // LIFO: then arm, else arm, `end`, join.
        if let Some(join) = join {
            self.tasks.push(Task::Chain { start: join, end });
        }
        self.tasks.push(Task::Close {
            step: Step::EndIf,
            labels: 1,
        });
        if !no_else {
            self.tasks.push(Task::Chain {
                start: else_,
                end: join,
            });
            self.tasks.push(Task::Emit(Step::Else));
        }
        self.tasks.push(Task::Chain {
            start: then,
            end: join,
        });
        Ok(())
    }

    fn test(
        &mut self,
        at: BlockId,
        (cond, on): (InstId, bool),
        body: BlockId,
        exit: BlockId,
        latch: Option<BlockId>,
    ) -> Result<(), Unstructured> {
        let resume = match self.labels.last_mut() {
            Some(Label::Header { resume, tested, .. }) if !*tested => {
                *tested = true;
                *resume
            }
            _ => return Err(refuse(at, "exit test outside a loop condition")),
        };
        if let Some(label) = self.labels.iter_mut().rev().nth(1) {
            *label = Label::Exit(Some(exit));
        }
        self.claim(exit, State::Reserved)?;
        if let Some(latch) = latch {
            self.claim(latch, State::Reserved)?;
        }
        self.claim(body, State::Reserved)?;
        self.steps.push(Step::ExitIf { cond, on });
        // LIFO: body, latch, loop end, exit.
        self.tasks.push(Task::Chain {
            start: exit,
            end: resume,
        });
        self.tasks.push(Task::Close {
            step: Step::EndLoop,
            labels: 2,
        });
        if let Some(latch) = latch {
            self.tasks.push(Task::Chain {
                start: latch,
                end: None,
            });
            self.tasks.push(Task::Close {
                step: Step::EndLatched,
                labels: 1,
            });
            self.steps.push(Step::Latched);
            self.labels.push(Label::Latch(latch));
        }
        self.tasks.push(Task::Chain {
            start: body,
            end: latch,
        });
        Ok(())
    }

    fn state_of(&self, block: BlockId) -> Result<State, Unstructured> {
        self.state
            .get(block.index())
            .copied()
            .ok_or(refuse(block, "block out of range"))
    }

    fn set_state(&mut self, block: BlockId, state: State) {
        if let Some(slot) = self.state.get_mut(block.index()) {
            *slot = state;
        }
    }

    /// Takes a block no construct has placed yet.
    fn claim(&mut self, block: BlockId, state: State) -> Result<(), Unstructured> {
        if self.state_of(block)? != State::Free {
            return Err(refuse(block, "block placed twice or branched into"));
        }
        self.set_state(block, state);
        Ok(())
    }

    fn depth_of(&self, target: BlockId) -> Option<u32> {
        self.labels
            .iter()
            .rev()
            .position(|label| label.target() == Some(target))
            .and_then(|depth| u32::try_from(depth).ok())
    }
}
