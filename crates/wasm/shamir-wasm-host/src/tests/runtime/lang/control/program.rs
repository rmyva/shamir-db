//! Small nested programs from a fixed seed: the tree, its source text and an
//! interpreter of the tree that shares nothing with the compiler.

/// Modulus of the order-sensitive accumulator.
const MODULUS: i64 = 1_000_003;
/// Statements one function may hold.
const STATEMENT_BUDGET: u32 = 24;
/// Compound statements inside one another.
const MAX_NESTING: u32 = 3;

/// A side of a nullable comparison.
pub(super) enum Opt {
    Null,
    /// A call of a `-> null` function.
    Call,
    /// A plain `i64`, comparable with the optional on the other side.
    Plain(Box<Num>),
    /// `cond ? num : null`.
    Maybe(Box<Cond>, Box<Num>),
}

pub(super) enum Num {
    Lit(i64),
    /// `to_i64` of an `i32` literal, so the literal is typed `i32`.
    Narrow(i32),
    Param,
    /// The counter or item of an enclosing loop.
    Var(usize),
    Pick(Box<Cond>, Box<Num>, Box<Num>),
}

pub(super) enum Cond {
    A,
    B,
    Less(Box<Num>, Box<Num>),
    Not(Box<Cond>),
    And(Box<Cond>, Box<Cond>),
    Or(Box<Cond>, Box<Cond>),
    Choose(Box<Cond>, Box<Cond>, Box<Cond>),
    /// `left == right` (`!=` when `negated`); one side is nullable and
    /// `flipped` puts it on the right.
    Equal {
        maybe: Opt,
        other: Opt,
        negated: bool,
        flipped: bool,
    },
    /// `n != 0 && 6 / n > 1`: traps unless the right side is skipped.
    Guarded,
}

pub(super) enum Stmt {
    /// `acc = (acc * 31 + tag [+ var]) % MODULUS`.
    Mix(i64, Option<usize>),
    /// An `else` holding a single `If` is written as `else if`.
    If(Cond, Vec<Stmt>, Option<Vec<Stmt>>),
    /// The counter `var` is bumped first, so `continue` cannot spin.
    While(usize, Cond, Vec<Stmt>),
    ForRange(usize, Num, Num, Vec<Stmt>),
    ForList(usize, Option<Cond>, Vec<i64>, Vec<i64>, Vec<Stmt>),
    Break,
    Continue,
    Return,
    Throw,
}

pub(super) struct Rng(pub(super) u64);

impl Rng {
    /// SplitMix64.
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, bound: u64) -> u64 {
        self.next() % bound
    }
}

struct Generator<'a> {
    rng: &'a mut Rng,
    budget: u32,
    vars: usize,
    tag: i64,
    /// Variables of the loops around the current point.
    scope: Vec<usize>,
}

/// One function body and the number of loop variables it uses.
pub(super) fn generate(rng: &mut Rng) -> (Vec<Stmt>, usize) {
    let mut generator = Generator {
        rng,
        budget: STATEMENT_BUDGET,
        vars: 0,
        tag: 0,
        scope: Vec::new(),
    };
    let mut body = generator.block(0);
    body.extend(generator.block(0));
    (body, generator.vars)
}

impl Generator<'_> {
    fn block(&mut self, depth: u32) -> Vec<Stmt> {
        let length = 1 + self.rng.below(3);
        (0..length).map(|_| self.statement(depth)).collect()
    }

    fn statement(&mut self, depth: u32) -> Stmt {
        if self.budget == 0 || depth >= MAX_NESTING {
            return self.leaf(depth);
        }
        self.budget -= 1;
        match self.rng.below(10) {
            0..=2 => {
                let cond = self.cond(2);
                let then = self.block(depth + 1);
                let other = match self.rng.below(4) {
                    0 => None,
                    1 => {
                        let cond = self.cond(1);
                        let then = self.block(depth + 1);
                        let other = Some(self.block(depth + 1));
                        Some(vec![Stmt::If(cond, then, other)])
                    }
                    _ => Some(self.block(depth + 1)),
                };
                Stmt::If(cond, then, other)
            }
            3 => {
                let var = self.fresh();
                let cond = self.loop_cond(var);
                Stmt::While(var, cond, self.loop_body(var, depth))
            }
            4 => {
                let var = self.fresh();
                let start = self.bound(0);
                let end = self.bound(2);
                Stmt::ForRange(var, start, end, self.loop_body(var, depth))
            }
            5 => {
                let var = self.fresh();
                let choice = (self.rng.below(2) == 0).then(|| self.cond(1));
                let first = self.items();
                let second = self.items();
                let body = self.loop_body(var, depth);
                Stmt::ForList(var, choice, first, second, body)
            }
            _ => self.leaf(depth),
        }
    }

    fn leaf(&mut self, depth: u32) -> Stmt {
        let in_loop = !self.scope.is_empty();
        match self.rng.below(20) {
            0 | 1 if in_loop && depth > 0 => Stmt::Break,
            2 | 3 if in_loop && depth > 0 => Stmt::Continue,
            4 if depth > 1 => Stmt::Return,
            5 if depth > 1 => Stmt::Throw,
            _ => {
                self.tag += 1;
                let var = (self.rng.below(3) == 0).then(|| self.var()).flatten();
                Stmt::Mix(self.tag, var)
            }
        }
    }

    fn loop_body(&mut self, var: usize, depth: u32) -> Vec<Stmt> {
        self.scope.push(var);
        let body = self.block(depth + 1);
        self.scope.pop();
        body
    }

    fn fresh(&mut self) -> usize {
        self.vars += 1;
        self.vars - 1
    }

    fn var(&mut self) -> Option<usize> {
        if self.scope.is_empty() {
            return None;
        }
        let index = self.rng.below(self.scope.len() as u64) as usize;
        Some(self.scope[index])
    }

    fn items(&mut self) -> Vec<i64> {
        let length = 1 + self.rng.below(3);
        (0..length).map(|_| self.rng.below(5) as i64).collect()
    }

    fn bound(&mut self, low: i64) -> Num {
        let first = Num::Lit(low + self.rng.below(2) as i64);
        match self.rng.below(4) {
            0 => {
                let second = Num::Lit(low + self.rng.below(2) as i64);
                Num::Pick(Box::new(self.cond(1)), Box::new(first), Box::new(second))
            }
            1 if low > 0 => Num::Param,
            _ => first,
        }
    }

    /// Every form is bounded by the counter, which only grows.
    fn loop_cond(&mut self, var: usize) -> Cond {
        let limit = 1 + self.rng.below(2) as i64;
        let below = |limit| Cond::Less(Box::new(Num::Var(var)), Box::new(Num::Lit(limit)));
        match self.rng.below(4) {
            0 => below(limit),
            1 => Cond::And(Box::new(below(limit)), Box::new(self.cond(1))),
            2 => Cond::Or(
                Box::new(below(limit)),
                Box::new(Cond::And(
                    Box::new(self.cond(1)),
                    Box::new(below(limit + 1)),
                )),
            ),
            _ => {
                let choice = self.cond(1);
                Cond::Choose(
                    Box::new(choice),
                    Box::new(below(limit)),
                    Box::new(below(limit + 1)),
                )
            }
        }
    }

    fn num(&mut self, depth: u32) -> Num {
        match self.rng.below(6) {
            0 => Num::Param,
            1 => self
                .var()
                .map_or_else(|| Num::Lit(self.rng.below(3) as i64), Num::Var),
            2 if depth > 0 => Num::Pick(
                Box::new(self.cond(depth - 1)),
                Box::new(self.num(depth - 1)),
                Box::new(self.num(depth - 1)),
            ),
            3 => match self.rng.below(6) {
                0 => Num::Lit(i64::MIN),
                1 => Num::Lit(i64::MAX),
                2 => Num::Narrow(i32::MIN),
                3 => Num::Narrow(i32::MAX),
                _ => Num::Lit(self.rng.below(4) as i64),
            },
            _ => Num::Lit(self.rng.below(4) as i64),
        }
    }

    /// `cond ? num : null`; the condition keeps its type `i64?`.
    fn maybe(&mut self, depth: u32) -> Opt {
        let cond = self.cond(depth);
        Opt::Maybe(Box::new(cond), Box::new(self.num(depth)))
    }

    fn equal(&mut self, depth: u32) -> Cond {
        let maybe = self.maybe(depth);
        let other = match self.rng.below(4) {
            0 => Opt::Null,
            1 => Opt::Call,
            2 => Opt::Plain(Box::new(self.num(depth))),
            _ => self.maybe(depth),
        };
        Cond::Equal {
            maybe,
            other,
            negated: self.rng.below(2) == 0,
            flipped: self.rng.below(2) == 0,
        }
    }

    fn cond(&mut self, depth: u32) -> Cond {
        let choices = if depth == 0 { 4 } else { 9 };
        match self.rng.below(choices) {
            0 => Cond::A,
            1 => Cond::B,
            2 => Cond::Less(Box::new(self.num(depth)), Box::new(self.num(depth))),
            3 => Cond::Guarded,
            4 => Cond::Not(Box::new(self.cond(depth - 1))),
            5 => Cond::And(
                Box::new(self.cond(depth - 1)),
                Box::new(self.cond(depth - 1)),
            ),
            6 => Cond::Or(
                Box::new(self.cond(depth - 1)),
                Box::new(self.cond(depth - 1)),
            ),
            8 => self.equal(depth - 1),
            _ => Cond::Choose(
                Box::new(self.cond(depth - 1)),
                Box::new(self.cond(depth - 1)),
                Box::new(self.cond(depth - 1)),
            ),
        }
    }
}

fn num_text(num: &Num) -> String {
    match num {
        Num::Lit(value) => value.to_string(),
        Num::Narrow(value) => format!("to_i64({value})"),
        Num::Param => "n".to_string(),
        Num::Var(var) => format!("v{var}"),
        Num::Pick(cond, yes, no) => format!(
            "({} ? {} : {})",
            cond_text(cond),
            num_text(yes),
            num_text(no)
        ),
    }
}

fn opt_text(side: &Opt) -> String {
    match side {
        Opt::Null => "null".to_string(),
        Opt::Call => "nothing()".to_string(),
        Opt::Plain(num) => num_text(num),
        Opt::Maybe(cond, num) => {
            format!("({} ? {} : null)", cond_text(cond), num_text(num))
        }
    }
}

fn cond_text(cond: &Cond) -> String {
    match cond {
        Cond::A => "a".to_string(),
        Cond::B => "b".to_string(),
        Cond::Less(left, right) => format!("({} < {})", num_text(left), num_text(right)),
        Cond::Not(inner) => format!("!{}", cond_text(inner)),
        Cond::And(left, right) => format!("({} && {})", cond_text(left), cond_text(right)),
        Cond::Or(left, right) => format!("({} || {})", cond_text(left), cond_text(right)),
        Cond::Choose(cond, yes, no) => format!(
            "({} ? {} : {})",
            cond_text(cond),
            cond_text(yes),
            cond_text(no)
        ),
        Cond::Equal {
            maybe,
            other,
            negated,
            flipped,
        } => {
            let (mut left, mut right) = (opt_text(maybe), opt_text(other));
            if *flipped {
                std::mem::swap(&mut left, &mut right);
            }
            let op = if *negated { "!=" } else { "==" };
            format!("({left} {op} {right})")
        }
        Cond::Guarded => "(n != 0 && 6 / n > 1)".to_string(),
    }
}

fn list_text(items: &[i64]) -> String {
    let parts: Vec<String> = items.iter().map(i64::to_string).collect();
    format!("[{}]", parts.join(", "))
}

fn block_text(body: &[Stmt], function: usize, out: &mut String) {
    out.push_str("{\n");
    for stmt in body {
        stmt_text(stmt, function, out);
    }
    out.push_str("}\n");
}

fn stmt_text(stmt: &Stmt, function: usize, out: &mut String) {
    match stmt {
        Stmt::Mix(tag, var) => {
            let extra = var.map_or_else(String::new, |var| format!(" + v{var}"));
            out.push_str(&format!("acc = (acc * 31 + {tag}{extra}) % {MODULUS};\n"));
        }
        Stmt::If(cond, then, other) => {
            out.push_str(&format!("if ({}) ", cond_text(cond)));
            block_text(then, function, out);
            match other.as_deref() {
                Some([chained @ Stmt::If(..)]) => {
                    out.push_str("else ");
                    stmt_text(chained, function, out);
                }
                Some(other) => {
                    out.push_str("else ");
                    block_text(other, function, out);
                }
                None => {}
            }
        }
        Stmt::While(var, cond, body) => {
            out.push_str(&format!(
                "let v{var}: i64 = 0;\nwhile ({}) {{\nv{var} = v{var} + 1;\n",
                cond_text(cond)
            ));
            for stmt in body {
                stmt_text(stmt, function, out);
            }
            out.push_str("}\n");
        }
        Stmt::ForRange(var, start, end, body) => {
            out.push_str(&format!(
                "for (v{var} in {}..{}) ",
                num_text(start),
                num_text(end)
            ));
            block_text(body, function, out);
        }
        Stmt::ForList(var, choice, first, second, body) => {
            let list = match choice {
                Some(cond) => format!(
                    "({} ? {} : {})",
                    cond_text(cond),
                    list_text(first),
                    list_text(second)
                ),
                None => list_text(first),
            };
            out.push_str(&format!("for (v{var} in {list}) "));
            block_text(body, function, out);
        }
        Stmt::Break => out.push_str("break;\n"),
        Stmt::Continue => out.push_str("continue;\n"),
        Stmt::Return => out.push_str("return acc;\n"),
        Stmt::Throw => out.push_str(&format!("throw \"t{function}\";\n")),
    }
}

/// `fn f<index>(a, b, n) -> i64` with the body.
pub(super) fn function_text(index: usize, body: &[Stmt]) -> String {
    let mut out = format!("fn f{index}(a: bool, b: bool, n: i64) -> i64 {{\nlet acc: i64 = 0;\n");
    for stmt in body {
        stmt_text(stmt, index, &mut out);
    }
    out.push_str("return acc;\n}\n");
    out
}

enum Flow {
    Next,
    Break,
    Continue,
    Return,
    Throw,
}

struct Machine {
    a: bool,
    b: bool,
    n: i64,
    vars: Vec<i64>,
    acc: i64,
}

impl Machine {
    fn num(&self, num: &Num) -> i64 {
        match num {
            Num::Lit(value) => *value,
            Num::Narrow(value) => i64::from(*value),
            Num::Param => self.n,
            Num::Var(var) => self.vars[*var],
            Num::Pick(cond, yes, no) => self.num(if self.cond(cond) { yes } else { no }),
        }
    }

    fn opt(&self, side: &Opt) -> Option<i64> {
        match side {
            Opt::Null | Opt::Call => None,
            Opt::Plain(num) => Some(self.num(num)),
            Opt::Maybe(cond, num) => self.cond(cond).then(|| self.num(num)),
        }
    }

    fn cond(&self, cond: &Cond) -> bool {
        match cond {
            Cond::A => self.a,
            Cond::B => self.b,
            Cond::Less(left, right) => self.num(left) < self.num(right),
            Cond::Not(inner) => !self.cond(inner),
            Cond::And(left, right) => self.cond(left) && self.cond(right),
            Cond::Or(left, right) => self.cond(left) || self.cond(right),
            Cond::Choose(cond, yes, no) => self.cond(if self.cond(cond) { yes } else { no }),
            Cond::Equal {
                maybe,
                other,
                negated,
                ..
            } => (self.opt(maybe) == self.opt(other)) != *negated,
            Cond::Guarded => self.n != 0 && 6 / self.n > 1,
        }
    }

    fn block(&mut self, body: &[Stmt]) -> Flow {
        for stmt in body {
            match self.stmt(stmt) {
                Flow::Next => {}
                other => return other,
            }
        }
        Flow::Next
    }

    /// Runs one iteration; `Some` ends the loop with that flow.
    fn iteration(&mut self, body: &[Stmt]) -> Option<Flow> {
        match self.block(body) {
            Flow::Next | Flow::Continue => None,
            Flow::Break => Some(Flow::Next),
            other => Some(other),
        }
    }

    fn each(&mut self, var: usize, items: impl Iterator<Item = i64>, body: &[Stmt]) -> Flow {
        for item in items {
            self.vars[var] = item;
            if let Some(flow) = self.iteration(body) {
                return flow;
            }
        }
        Flow::Next
    }

    fn stmt(&mut self, stmt: &Stmt) -> Flow {
        match stmt {
            Stmt::Mix(tag, var) => {
                let extra = var.map_or(0, |var| self.vars[var]);
                self.acc = (self.acc * 31 + tag + extra) % MODULUS;
                Flow::Next
            }
            Stmt::If(cond, then, other) => {
                if self.cond(cond) {
                    self.block(then)
                } else {
                    other.as_ref().map_or(Flow::Next, |other| self.block(other))
                }
            }
            Stmt::While(var, cond, body) => {
                self.vars[*var] = 0;
                while self.cond(cond) {
                    self.vars[*var] += 1;
                    if let Some(flow) = self.iteration(body) {
                        return flow;
                    }
                }
                Flow::Next
            }
            Stmt::ForRange(var, start, end, body) => {
                let range = self.num(start)..self.num(end);
                self.each(*var, range, body)
            }
            Stmt::ForList(var, choice, first, second, body) => {
                let take_first = choice.as_ref().is_none_or(|cond| self.cond(cond));
                let items = if take_first { first } else { second };
                self.each(*var, items.iter().copied(), body)
            }
            Stmt::Break => Flow::Break,
            Stmt::Continue => Flow::Continue,
            Stmt::Return => Flow::Return,
            Stmt::Throw => Flow::Throw,
        }
    }
}

/// The accumulator the function returns, or `None` when it throws.
pub(super) fn interpret(body: &[Stmt], vars: usize, a: bool, b: bool, n: i64) -> Option<i64> {
    let mut machine = Machine {
        a,
        b,
        n,
        vars: vec![0; vars],
        acc: 0,
    };
    match machine.block(body) {
        Flow::Throw => None,
        _ => Some(machine.acc),
    }
}
