//! Field-id usage of one operation's expression trees. Iterative: the trees
//! are caller-shaped and not yet depth-checked here.

use crate::filter::{Filter, FilterValue};
use crate::read::{
    AggregateField, FieldId, FieldTarget, IdPath, NavStep, OpSlot, Pagination, ReadQuery,
    SelectExpr, SelectItem,
};
use crate::write::DVal;

enum Node<'a> {
    Filter(&'a Filter),
    Value(&'a FilterValue),
    Data(&'a DVal),
}

/// What the walked trees use: field ids of the operation's own repository,
/// and field ids of the results of other operations (`$query` navigation).
#[derive(Default)]
pub(super) struct FieldUsage<'a> {
    pending: Vec<Node<'a>>,
    own: bool,
    event: bool,
    scoped: bool,
    producers: Vec<OpSlot>,
    reserved: Option<FieldId>,
}

impl<'a> FieldUsage<'a> {
    /// The operation carries field ids regardless of its expressions.
    pub(super) fn own_fields(&mut self) {
        self.own = true;
    }

    pub(super) fn filter(&mut self, filter: &'a Filter) {
        self.pending.push(Node::Filter(filter));
    }

    pub(super) fn value(&mut self, value: &'a FilterValue) {
        self.pending.push(Node::Value(value));
    }

    pub(super) fn data(&mut self, data: &'a DVal) {
        self.pending.push(Node::Data(data));
    }

    pub(super) fn read(&mut self, query: &'a ReadQuery) {
        for item in &query.select.items {
            self.select_item(item);
        }
        if let Some(filter) = &query.r#where {
            self.filter(filter);
        }
        if let Some(group_by) = &query.group_by {
            for path in &group_by.fields {
                self.path(path);
            }
            if let Some(having) = &group_by.having {
                self.filter(having);
            }
        }
        for item in query.order_by.iter().flat_map(|order| &order.items) {
            self.target(&item.field);
        }
        if let Pagination::After { key, .. } = &query.pagination {
            for part in key {
                self.data(part);
            }
        }
    }

    /// Drain the worklist: own-repository usage and the referenced producers.
    pub(super) fn finish(mut self) -> (bool, Vec<OpSlot>) {
        self.drain();
        (self.own, self.producers)
    }

    /// Drain the worklist: whether any value reads the subscription event.
    pub(super) fn reads_event(mut self) -> bool {
        self.drain();
        self.event
    }

    /// Drain the worklist: whether any value exists only inside a running
    /// batch or delivery (`$query`, `$param`, the event).
    pub(super) fn reads_batch(mut self) -> bool {
        self.drain();
        self.event || self.scoped
    }

    /// Drain the worklist: a reserved absent field id, if any is used.
    pub(super) fn reserved_field(mut self) -> Option<FieldId> {
        self.drain();
        self.reserved
    }

    fn drain(&mut self) {
        while let Some(node) = self.pending.pop() {
            match node {
                Node::Filter(filter) => self.visit_filter(filter),
                Node::Value(value) => self.visit_value(value),
                Node::Data(data) => self.visit_data(data),
            }
        }
    }

    fn target(&mut self, target: &FieldTarget) {
        if let FieldTarget::Source(path) = target {
            self.path(path);
        }
    }

    fn path(&mut self, path: &IdPath) {
        for id in path.segments() {
            self.id(*id);
        }
    }

    fn id(&mut self, id: FieldId) {
        self.own = true;
        if id.is_reserved_absent() {
            self.reserved = Some(id);
        }
    }

    fn aggregated(&mut self, field: &AggregateField) {
        if let AggregateField::Field(path) = field {
            self.path(path);
        }
    }

    fn steps(&mut self, steps: &[NavStep]) {
        for step in steps {
            if let NavStep::Field(id) = step {
                self.id(*id);
            }
        }
    }

    fn select_item(&mut self, item: &'a SelectItem) {
        match item {
            SelectItem::All | SelectItem::CountAll { .. } => {}
            SelectItem::Field { path, .. } => self.target(path),
            SelectItem::Aggregate { field, input, .. } => {
                self.aggregated(field);
                if let Some(input) = input {
                    self.value(input);
                }
            }
            SelectItem::AggregateFn {
                field, input, args, ..
            } => {
                self.aggregated(field);
                if let Some(input) = input {
                    self.value(input);
                }
                for arg in args {
                    self.value(arg);
                }
            }
            SelectItem::Function { args, .. } => {
                for arg in args {
                    self.value(arg);
                }
            }
            SelectItem::Expression { expr, .. } => self.select_expr(expr),
        }
    }

    fn select_expr(&mut self, expr: &SelectExpr) {
        let mut pending = vec![expr];
        while let Some(expr) = pending.pop() {
            match expr {
                SelectExpr::Add { left, right }
                | SelectExpr::Sub { left, right }
                | SelectExpr::Mul { left, right }
                | SelectExpr::Div { left, right } => {
                    pending.push(left);
                    pending.push(right);
                }
                SelectExpr::Field { path } => self.target(path),
                SelectExpr::Literal { .. } => {}
            }
        }
    }

    fn visit_filter(&mut self, filter: &'a Filter) {
        match filter {
            Filter::Eq { field, value }
            | Filter::Ne { field, value }
            | Filter::Gt { field, value }
            | Filter::Gte { field, value }
            | Filter::Lt { field, value }
            | Filter::Lte { field, value }
            | Filter::Contains { field, value }
            | Filter::FieldEq { field, value } => {
                self.target(field);
                self.value(value);
            }
            Filter::Like { field, .. }
            | Filter::ILike { field, .. }
            | Filter::Regex { field, .. }
            | Filter::IsNull { field }
            | Filter::IsNotNull { field }
            | Filter::Exists { field }
            | Filter::NotExists { field }
            | Filter::Fts { field, .. }
            | Filter::VectorSimilarity { field, .. } => self.target(field),
            Filter::In { field, values }
            | Filter::NotIn { field, values }
            | Filter::ContainsAny { field, values }
            | Filter::ContainsAll { field, values } => {
                self.target(field);
                for value in values {
                    self.value(value);
                }
            }
            Filter::Between { field, from, to } => {
                self.target(field);
                self.value(from);
                self.value(to);
            }
            Filter::Computed {
                field,
                expr_args,
                value,
                ..
            } => {
                self.target(field);
                self.value(value);
                for arg in expr_args.iter().flatten() {
                    self.value(arg);
                }
            }
            Filter::ValueCompare { left, right, .. } => {
                self.value(left);
                self.value(right);
            }
            Filter::And { filters } | Filter::Or { filters } => {
                for filter in filters {
                    self.filter(filter);
                }
            }
            Filter::Not { filter } => self.filter(filter),
        }
    }

    fn visit_value(&mut self, value: &'a FilterValue) {
        match value {
            FilterValue::Null
            | FilterValue::Bool(_)
            | FilterValue::Int(_)
            | FilterValue::Float(_)
            | FilterValue::Binary(_)
            | FilterValue::String(_) => {}
            FilterValue::Param { .. } => self.scoped = true,
            FilterValue::Reactive { .. } => self.event = true,
            FilterValue::Array(items) => {
                for item in items {
                    self.value(item);
                }
            }
            FilterValue::FieldRef { path } => self.target(path),
            FilterValue::QueryRef { reference } => {
                self.scoped = true;
                // These ids name the producer's fields, not this operation's.
                if has_field_step(&reference.steps) {
                    self.producers.push(reference.op);
                    for step in &reference.steps {
                        if let NavStep::Field(id) = step {
                            if id.is_reserved_absent() {
                                self.reserved = Some(*id);
                            }
                        }
                    }
                }
            }
            FilterValue::FnCall { call } => {
                for arg in call.args() {
                    self.value(arg);
                }
            }
            FilterValue::Expr { expr } => {
                for arg in &expr.args {
                    self.value(arg);
                }
            }
            FilterValue::Cond { cond } => {
                self.filter(&cond.condition);
                self.value(&cond.then);
                self.value(&cond.or_else);
            }
            FilterValue::LiteralKey { key } => self.id(*key),
            FilterValue::Navigation { steps } => self.steps(steps),
            FilterValue::LiteralDocument { value } => self.data(value),
        }
    }

    fn visit_data(&mut self, data: &'a DVal) {
        match data {
            DVal::Null
            | DVal::Bool(_)
            | DVal::Int(_)
            | DVal::Uint(_)
            | DVal::Float(_)
            | DVal::Binary(_)
            | DVal::String(_) => {}
            DVal::Array(items) => {
                for item in items {
                    self.data(item);
                }
            }
            DVal::Map(map) => {
                for (id, item) in map {
                    self.id(*id);
                    self.data(item);
                }
            }
            DVal::Executable(value) => self.value(value),
            DVal::ReflectiveKey { field, .. } => self.id(*field),
        }
    }
}

fn has_field_step(steps: &[NavStep]) -> bool {
    steps.iter().any(|step| matches!(step, NavStep::Field(_)))
}
