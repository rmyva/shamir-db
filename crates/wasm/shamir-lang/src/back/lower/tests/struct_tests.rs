use std::collections::BTreeMap;

use crate::api::{CompileLimits, CompileOptions, Stage};
use crate::back::ir::{
    cell_tag, verify, ArithOp, CmpOp, EqShape, InstId, InstKind, IrModule, Terminator, ValueKind,
};
use crate::front::{self, CompileBudget};
use crate::sem;

/// Mirrors the runtime F64 cell tag (5); the IR `cell_tag` module omits it.
const F64_TAG: u32 = 5;
/// Absolute base address of the static image in linear memory.
const STATIC_BASE: usize = 1_088;

fn lower_source(source: &str) -> IrModule {
    let limits = CompileLimits::default();
    let module = front::parse(source, &limits).expect("fixture source parses");
    let typed = sem::check(&module, &limits, Stage::Mvp).expect("fixture checks");
    let mut budget = CompileBudget::new(&limits).expect("default budget");
    let lowered =
        crate::back::lower::lower(&module, &typed, &limits, &mut budget).expect("fixture lowers");
    verify(&lowered).expect("lowered module verifies");
    lowered
}

#[test]
fn default_fills_omitted_field_and_explicit_value_overrides_default() {
    let ir = lower_source(
        "struct A { x: i64 = 10; y: i64 = 20; };\n\
         @entry scalar probe() -> i64 {\n\
           let r: A = A { x: 3 };\n\
           return r.x + r.y;\n\
         }\n",
    );
    let function = &ir.functions[ir.entry as usize];
    let record_cells = function
        .insts
        .iter()
        .filter(|inst| matches!(inst.kind, InstKind::RecordCell { field_count: 2, .. }))
        .count();
    assert_eq!(record_cells, 1);
    // Explicit x=3 wins over default 10; omitted y uses default 20.
    let constants: Vec<i64> = function
        .insts
        .iter()
        .filter_map(|inst| match &inst.kind {
            InstKind::ConstI64(value) => Some(*value),
            _ => None,
        })
        .collect();
    assert!(constants.contains(&3));
    assert!(constants.contains(&20));
    assert!(!constants.contains(&10));
}

#[test]
fn struct_alias_equality_lowers_to_structural_eq() {
    let ir = lower_source(
        "struct Point { x: i64; y: i64; };\n\
         struct Twin { y: i64; x: i64; };\n\
         type Pair = Point;\n\
         @entry scalar probe() -> bool {\n\
           let a: Point = Point { x: 1, y: 2 };\n\
           let b: Twin = Twin { y: 2, x: 1 };\n\
           let c: Pair = a;\n\
           return c == b;\n\
         }\n",
    );
    assert_eq!(ir.functions.len(), 1);
    let function = &ir.functions[ir.entry as usize];
    let shape = function
        .insts
        .iter()
        .find_map(|inst| match &inst.kind {
            InstKind::StructEq { shape, .. } => Some(*shape),
            _ => None,
        })
        .expect("record equality lowers to StructEq");
    assert!((shape as usize) < ir.eq_shapes.len());
    assert!(matches!(
        &ir.eq_shapes[shape as usize],
        EqShape::Record(children) if children.len() == 2
    ));
    assert!(ir
        .eq_shapes
        .iter()
        .any(|shape| matches!(shape, EqShape::Record(children) if children.len() == 2)));
}

#[test]
fn struct_and_alias_source_compiles_through_public_compile_api() {
    let source = "struct A { x: i64 = 10; y: i64 = 20; };\n\
                  type Alias = A;\n\
                  @entry scalar probe() -> i64 {\n\
                    let r: Alias = A { x: 3 };\n\
                    return r.x + r.y;\n\
                  }\n";
    let compiled = crate::compile(source, &CompileOptions::default())
        .expect("struct and alias source compiles");
    assert_eq!(compiled.report.byte_size, compiled.wasm.len());
    assert!(!compiled.wasm.is_empty());
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Value {
    I32(i32),
    I64(i64),
    F64(u64),
}

struct Machine {
    memory: Vec<u8>,
    bump: u32,
    records: BTreeMap<u32, (u32, u32)>,
}

impl Machine {
    fn new(ir: &IrModule) -> Self {
        let mut memory = vec![0u8; STATIC_BASE];
        memory.extend_from_slice(&ir.static_bytes);
        let aligned = (memory.len() + 15) & !15;
        memory.resize(aligned, 0);
        let bump = u32::try_from(aligned).expect("static image fits in memory");
        Self {
            memory,
            bump,
            records: BTreeMap::new(),
        }
    }

    fn alloc_cells(&mut self, count: u32) -> u32 {
        let bytes = count.checked_mul(16).expect("cell allocation size");
        let start = self.bump;
        let end = start.checked_add(bytes).expect("cell allocation end");
        if end as usize > self.memory.len() {
            self.memory.resize(end as usize, 0);
        }
        self.bump = end;
        start
    }

    fn write_cell(&mut self, addr: u32, tag: u32, aux: u32, payload: u64) {
        self.write_tag(addr, tag);
        self.write_aux(addr, aux);
        self.write_payload(addr, payload);
    }

    fn write_tag(&mut self, addr: u32, tag: u32) {
        let start = addr as usize;
        self.memory[start..start + 4].copy_from_slice(&tag.to_le_bytes());
    }

    fn write_aux(&mut self, addr: u32, aux: u32) {
        let start = addr as usize + 4;
        self.memory[start..start + 4].copy_from_slice(&aux.to_le_bytes());
    }

    fn write_payload(&mut self, addr: u32, payload: u64) {
        let start = addr as usize + 8;
        self.memory[start..start + 8].copy_from_slice(&payload.to_le_bytes());
    }

    fn read_tag(&self, addr: u32) -> u32 {
        let start = addr as usize;
        let bytes = self
            .memory
            .get(start..start + 4)
            .expect("cell tag in bounds");
        u32::from_le_bytes(bytes.try_into().expect("four tag bytes"))
    }

    fn read_payload(&self, addr: u32) -> u64 {
        let start = addr as usize + 8;
        let bytes = self
            .memory
            .get(start..start + 8)
            .expect("cell payload in bounds");
        u64::from_le_bytes(bytes.try_into().expect("eight payload bytes"))
    }

    fn copy_cell(&mut self, dest: u32, source: u32) {
        let source_start = source as usize;
        let dest_start = dest as usize;
        let mut bytes = [0u8; 16];
        bytes.copy_from_slice(
            self.memory
                .get(source_start..source_start + 16)
                .expect("source cell in bounds"),
        );
        self.memory
            .get_mut(dest_start..dest_start + 16)
            .expect("dest cell in bounds")
            .copy_from_slice(&bytes);
        if let Some(entry) = self.records.get(&source).copied() {
            self.records.insert(dest, entry);
        }
    }

    fn region_of(&self, cell: u32) -> (u32, u32) {
        *self
            .records
            .get(&cell)
            .expect("record cell has a region entry")
    }
}

fn operand(values: &[Option<Value>], id: InstId) -> Value {
    values[id.0 as usize].expect("operand value defined")
}

fn as_i32(value: Value) -> i32 {
    match value {
        Value::I32(value) => value,
        other => panic!("expected i32, got {:?}", other),
    }
}

fn as_i64(value: Value) -> i64 {
    match value {
        Value::I64(value) => value,
        other => panic!("expected i64, got {:?}", other),
    }
}

fn as_f64(value: Value) -> f64 {
    match value {
        Value::F64(bits) => f64::from_bits(bits),
        other => panic!("expected f64, got {:?}", other),
    }
}

fn compare_ord<T: PartialOrd>(op: CmpOp, left: T, right: T) -> bool {
    match op {
        CmpOp::Eq => left == right,
        CmpOp::Ne => left != right,
        CmpOp::Lt => left < right,
        CmpOp::Le => left <= right,
        CmpOp::Gt => left > right,
        CmpOp::Ge => left >= right,
    }
}

fn execute_inst(
    ir: &IrModule,
    machine: &mut Machine,
    locals: &mut [Option<Value>],
    values: &[Option<Value>],
    inst_index: usize,
    kind: &InstKind,
) -> Option<Value> {
    match kind {
        InstKind::ConstI32(value) => Some(Value::I32(*value)),
        InstKind::ConstI64(value) => Some(Value::I64(*value)),
        InstKind::ConstF64(bits) => Some(Value::F64(*bits)),
        InstKind::LocalGet(slot) => Some(
            locals
                .get(*slot as usize)
                .copied()
                .flatten()
                .expect("local initialized"),
        ),
        InstKind::LocalSet(slot) => {
            let value = inst_index
                .checked_sub(1)
                .and_then(|previous| values[previous])
                .expect("implicit operand");
            let target = locals.get_mut(*slot as usize).expect("local slot in range");
            *target = Some(value);
            None
        }
        InstKind::CellAllocI64(value) => {
            let payload = as_i64(operand(values, *value));
            let cell = machine.alloc_cells(1);
            machine.write_cell(cell, cell_tag::I64, 0, payload as u64);
            Some(Value::I32(cell as i32))
        }
        InstKind::CellAllocBool(value) => {
            let flag = as_i32(operand(values, *value));
            let cell = machine.alloc_cells(1);
            machine.write_cell(cell, cell_tag::BOOL, 0, u64::from(flag as u32));
            Some(Value::I32(cell as i32))
        }
        InstKind::CellAllocF64(value) => {
            let bits = match operand(values, *value) {
                Value::F64(bits) => bits,
                other => panic!("CellAllocF64 operand is not f64: {:?}", other),
            };
            let cell = machine.alloc_cells(1);
            machine.write_cell(cell, F64_TAG, 0, bits);
            Some(Value::I32(cell as i32))
        }
        InstKind::CellAlloc { tag } => {
            let cell = machine.alloc_cells(1);
            machine.write_cell(cell, *tag, 0, 0);
            Some(Value::I32(cell as i32))
        }
        InstKind::CellsAlloc(count) => {
            let count = u32::try_from(as_i32(operand(values, *count))).expect("cell count");
            let region = machine.alloc_cells(count);
            Some(Value::I32(region as i32))
        }
        InstKind::CellSlot { base, index } => {
            let base = as_i32(operand(values, *base)) as u32;
            let index = as_i32(operand(values, *index)) as u32;
            let offset = index.checked_mul(16).expect("slot offset");
            let address = base.checked_add(offset).expect("slot address");
            Some(Value::I32(address as i32))
        }
        InstKind::CellElemPtr { base, index } => {
            let base = as_i32(operand(values, *base)) as u32;
            let index = as_i32(operand(values, *index)) as u32;
            assert_eq!(
                machine.read_tag(base),
                cell_tag::RECORD,
                "CellElemPtr base is not a record cell"
            );
            let region = machine.region_of(base).0;
            let offset = index.checked_mul(16).expect("field offset");
            let address = region.checked_add(offset).expect("field address");
            Some(Value::I32(address as i32))
        }
        InstKind::CellCopyTo { dest, source } => {
            let dest = as_i32(operand(values, *dest)) as u32;
            let source = as_i32(operand(values, *source)) as u32;
            machine.copy_cell(dest, source);
            None
        }
        InstKind::RecordCell {
            region,
            descriptor,
            field_count,
        } => {
            let region = as_i32(operand(values, *region)) as u32;
            let cell = machine.alloc_cells(1);
            let payload = ((*descriptor as u64) << 32) | u64::from(region);
            machine.write_cell(cell, cell_tag::RECORD, *field_count, payload);
            machine.records.insert(cell, (region, *field_count));
            Some(Value::I32(cell as i32))
        }
        InstKind::CellLoadPayload(value) => {
            let address = as_i32(operand(values, *value)) as u32;
            Some(Value::I64(machine.read_payload(address) as i64))
        }
        InstKind::SExtend64(value) => Some(Value::I64(i64::from(as_i32(operand(values, *value))))),
        InstKind::I32WrapI64(value) => Some(Value::I32(as_i64(operand(values, *value)) as i32)),
        InstKind::CellPass(value) => Some(operand(values, *value)),
        InstKind::CheckedArith {
            op,
            width,
            left,
            right,
        } => {
            let result = match *width {
                ValueKind::I32 => {
                    let left = as_i32(operand(values, *left));
                    let right = as_i32(operand(values, *right));
                    let value = match *op {
                        ArithOp::Add => left.checked_add(right),
                        ArithOp::Sub => left.checked_sub(right),
                        ArithOp::Mul => left.checked_mul(right),
                        ArithOp::Div => left.checked_div(right),
                        ArithOp::Rem => left.checked_rem(right),
                    };
                    Value::I32(value.expect("checked i32 arithmetic"))
                }
                ValueKind::I64 => {
                    let left = as_i64(operand(values, *left));
                    let right = as_i64(operand(values, *right));
                    let value = match *op {
                        ArithOp::Add => left.checked_add(right),
                        ArithOp::Sub => left.checked_sub(right),
                        ArithOp::Mul => left.checked_mul(right),
                        ArithOp::Div => left.checked_div(right),
                        ArithOp::Rem => left.checked_rem(right),
                    };
                    Value::I64(value.expect("checked i64 arithmetic"))
                }
                ValueKind::F64 => panic!("CheckedArith with f64 width is unsupported"),
            };
            Some(result)
        }
        InstKind::Compare {
            op,
            width,
            left,
            right,
        } => {
            let equal = match *width {
                ValueKind::I32 => compare_ord(
                    *op,
                    as_i32(operand(values, *left)),
                    as_i32(operand(values, *right)),
                ),
                ValueKind::I64 => compare_ord(
                    *op,
                    as_i64(operand(values, *left)),
                    as_i64(operand(values, *right)),
                ),
                ValueKind::F64 => compare_ord(
                    *op,
                    as_f64(operand(values, *left)),
                    as_f64(operand(values, *right)),
                ),
            };
            Some(Value::I32(if equal { 1 } else { 0 }))
        }
        InstKind::StructEq { shape, left, right } => {
            let left = as_i32(operand(values, *left)) as u32;
            let right = as_i32(operand(values, *right)) as u32;
            let equal = eq_cells(&ir.eq_shapes, *shape, machine, left, right);
            Some(Value::I32(if equal { 1 } else { 0 }))
        }
        InstKind::Drop(value) => {
            let _ = operand(values, *value);
            None
        }
        _ => panic!("unsupported instruction: {:?}", kind),
    }
}

fn eq_cells(
    shapes: &[EqShape],
    shape_index: u32,
    machine: &Machine,
    left: u32,
    right: u32,
) -> bool {
    let shape = shapes
        .get(shape_index as usize)
        .expect("equality shape index in range");
    match shape {
        EqShape::I32 | EqShape::I64 | EqShape::Bool | EqShape::F64 | EqShape::Null => {
            machine.read_payload(left) == machine.read_payload(right)
        }
        EqShape::Record(children) => {
            let (left_region, left_count) = machine.region_of(left);
            let (right_region, right_count) = machine.region_of(right);
            assert_eq!(
                left_count as usize,
                children.len(),
                "record arity matches shape"
            );
            assert_eq!(
                right_count as usize,
                children.len(),
                "record arity matches shape"
            );
            for (index, child) in children.iter().enumerate() {
                let offset = u32::try_from(index).expect("field index fits") * 16;
                if !eq_cells(
                    shapes,
                    *child,
                    machine,
                    left_region + offset,
                    right_region + offset,
                ) {
                    return false;
                }
            }
            true
        }
        EqShape::Optional(_) | EqShape::List(_) | EqShape::String | EqShape::Bytes => {
            panic!("unsupported equality shape: {:?}", shape)
        }
    }
}

fn execute(ir: &IrModule) -> Value {
    let function = ir
        .functions
        .get(ir.entry as usize)
        .expect("entry function exists");
    let mut machine = Machine::new(ir);
    let mut locals: Vec<Option<Value>> = vec![None; function.params.len() + function.locals.len()];
    let mut values: Vec<Option<Value>> = vec![None; function.insts.len()];
    let mut block_index = 0usize;
    loop {
        let (start, count) = {
            let block = function.blocks.get(block_index).expect("block exists");
            (block.start.0 as usize, block.inst_count as usize)
        };
        for offset in 0..count {
            let inst_index = start + offset;
            let kind = &function.insts[inst_index].kind;
            let result = execute_inst(ir, &mut machine, &mut locals, &values, inst_index, kind);
            values[inst_index] = result;
        }
        let terminator = function.blocks[block_index].terminator.clone();
        match terminator {
            Terminator::Return(Some(id)) => {
                return values[id.0 as usize].expect("return value defined");
            }
            Terminator::Return(None) => panic!("entry returns no value"),
            Terminator::Branch(target) => block_index = target.0 as usize,
            Terminator::BranchIf {
                cond, then, else_, ..
            } => {
                let condition = match values[cond.0 as usize].expect("branch condition defined") {
                    Value::I32(value) => value,
                    other => panic!("branch condition is not i32: {:?}", other),
                };
                block_index = if condition == 0 {
                    else_.0 as usize
                } else {
                    then.0 as usize
                };
            }
            Terminator::LoopTest { .. } => panic!("unexpected loop"),
            Terminator::TrapCell(_) => panic!("unexpected trap terminator"),
            Terminator::Unreachable => panic!("unreachable terminator executed"),
        }
    }
}

#[test]
fn struct_defaults_and_alias_execute() {
    let source = "struct Point { x: i64; y: i64 = 7; };\n\
                  struct Twin { x: i64; y: i64; };\n\
                  type Pair = Point;\n\
                  @entry scalar sum_probe() -> i64 {\n\
                    let a: Pair = Point { x: 10 };\n\
                    let b: Twin = a;\n\
                    return a.x + b.y;\n\
                  }\n";
    let ir = lower_source(source);
    assert_eq!(execute(&ir), Value::I64(17));
}

#[test]
fn structural_equality_executes_true_for_identical_layouts() {
    let source = "struct Point { x: i64; y: i64; };\n\
                  struct Twin { y: i64; x: i64; };\n\
                  type Alias = Point;\n\
                  @entry scalar equal_probe() -> bool {\n\
                    let a: Point = Point { x: 3, y: 4 };\n\
                    let b: Twin = Twin { y: 4, x: 3 };\n\
                    let c: Alias = a;\n\
                    return c == b;\n\
                  }\n";
    let ir = lower_source(source);
    assert_eq!(execute(&ir), Value::I32(1));
}

#[test]
fn structural_equality_executes_false_for_different_values() {
    let source = "struct Point { x: i64; y: i64; };\n\
                  struct Twin { y: i64; x: i64; };\n\
                  @entry scalar equal_probe() -> bool {\n\
                    let a: Point = Point { x: 1, y: 2 };\n\
                    let b: Twin = Twin { y: 3, x: 1 };\n\
                    return a == b;\n\
                  }\n";
    let ir = lower_source(source);
    assert_eq!(execute(&ir), Value::I32(0));
}

#[test]
fn explicit_field_value_overrides_default_at_runtime() {
    let source = "struct A { x: i64 = 5; };\n\
                  @entry scalar override_probe() -> i64 {\n\
                    let r: A = A { x: 9 };\n\
                    return r.x;\n\
                  }\n";
    let ir = lower_source(source);
    assert_eq!(execute(&ir), Value::I64(9));
}
