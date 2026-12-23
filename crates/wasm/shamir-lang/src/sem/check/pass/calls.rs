use std::collections::VecDeque;

use crate::front::{EntryKind, ExprId, FunctionId};
use crate::sem::effects::{BuiltinCategory, EffectSet};

use super::entry::{capability_of, expr_span, report, report_related, Checker};

/// Builds a deterministic topological call order with callees before callers,
/// reporting recursion unless the recursion gate is enabled.
pub(in crate::sem::check) fn build_call_order(c: &mut Checker) -> Vec<FunctionId> {
    if c.allow_recursion {
        return build_recursive_call_order(c);
    }
    let count = c.module.functions.len();
    let cyclic = find_cyclic(c);
    let adjacency = remaining_adjacency(c, &cyclic);
    // Out-degree Kahn over the acyclic remainder: callees are emitted first.
    let mut reverse: Vec<Vec<usize>> = vec![Vec::new(); count];
    for (caller, edges) in adjacency.iter().enumerate() {
        for &(callee, _) in edges.iter() {
            if let Some(slot) = reverse.get_mut(callee.0 as usize) {
                slot.push(caller);
            }
        }
    }
    let mut outdegree = vec![0usize; count];
    for (index, edges) in adjacency.iter().enumerate() {
        if let Some(slot) = outdegree.get_mut(index) {
            *slot = edges.len();
        }
    }
    let mut emitted = vec![false; count];
    let mut order: Vec<FunctionId> = Vec::new();
    loop {
        let mut picked = None;
        for index in 0..count {
            let ready = !emitted.get(index).copied().unwrap_or(true)
                && outdegree.get(index).copied().unwrap_or(1) == 0;
            if ready {
                picked = Some(index);
                break;
            }
        }
        let Some(index) = picked else {
            break;
        };
        set_flag(&mut emitted, index, true);
        order.push(FunctionId(index as u32));
        if let Some(callers) = reverse.get(index) {
            for &caller in callers.iter() {
                if let Some(slot) = outdegree.get_mut(caller) {
                    *slot = slot.saturating_sub(1);
                }
            }
        }
    }
    // Cyclic functions are rejected anyway; append in declaration order.
    for index in 0..count {
        if emitted.get(index).copied() != Some(true) {
            order.push(FunctionId(index as u32));
        }
    }
    // Longest chain (edge count) DP in topological order: call_order is
    // callees-first, so callees are final when their callers are processed.
    let mut chain = vec![0u32; count];
    for fid in &order {
        let Some(edges) = adjacency.get(fid.0 as usize) else {
            continue;
        };
        for &(callee, _) in edges.iter() {
            let child = chain.get(callee.0 as usize).copied().unwrap_or(0);
            let candidate = child.saturating_add(1);
            if let Some(slot) = chain.get_mut(fid.0 as usize) {
                if candidate > *slot {
                    *slot = candidate;
                }
            }
        }
    }
    let longest = chain.iter().copied().max().unwrap_or(0);
    if longest > c.limits.max_call_chain as u32 {
        let span = c.module.span;
        report(
            c,
            "B001",
            format!(
                "call chain exceeds the limit ({longest} > {})",
                c.limits.max_call_chain
            ),
            span,
        );
    }
    order
}

/// Full call adjacency with call sites; per caller, sorted by callee and site
/// with later duplicates removed (earliest site per pair is kept).
fn full_adjacency(c: &Checker) -> Vec<Vec<(FunctionId, ExprId)>> {
    let count = c.module.functions.len();
    let mut adjacency: Vec<Vec<(FunctionId, ExprId)>> = vec![Vec::new(); count];
    for edge in &c.edges {
        let caller = edge.caller.0 as usize;
        if let Some(edges) = adjacency.get_mut(caller) {
            edges.push((edge.callee, edge.site));
        }
    }
    for edges in adjacency.iter_mut() {
        edges.sort_by_key(|(callee, site)| (callee.0, site.0));
        edges.dedup_by_key(|(callee, _)| callee.0);
    }
    adjacency
}

/// Recursive-mode call order: iterative Kosaraju SCC condensation, callees'
/// components first, intra-component members in declaration order.
fn build_recursive_call_order(c: &mut Checker) -> Vec<FunctionId> {
    let count = c.module.functions.len();
    let adjacency = full_adjacency(c);
    let ids: Vec<Vec<usize>> = adjacency
        .iter()
        .map(|edges| edges.iter().map(|&(callee, _)| callee.0 as usize).collect())
        .collect();
    let work = u64::try_from(c.edges.len())
        .unwrap_or(u64::MAX)
        .saturating_mul(4)
        .saturating_add(count as u64);
    if c.budget.charge(work, c.module.span).is_err() {
        report(
            c,
            "B001",
            "call graph analysis exceeds compile budget".to_string(),
            c.module.span,
        );
    }
    // First pass: iterative DFS finish order over the call graph.
    let mut colors = vec![0u8; count];
    let mut finish: Vec<usize> = Vec::with_capacity(count);
    for root in 0..count {
        if colors.get(root).copied().unwrap_or(2) != 0 {
            continue;
        }
        if let Some(slot) = colors.get_mut(root) {
            *slot = 1;
        }
        let mut stack: Vec<(usize, usize)> = vec![(root, 0)];
        while let Some((node, cursor)) = stack.pop() {
            let neighbors = ids.get(node).cloned().unwrap_or_default();
            let mut next = cursor;
            let mut descended = false;
            while let Some(&callee) = neighbors.get(next) {
                next += 1;
                if colors.get(callee).copied().unwrap_or(2) == 0 {
                    if let Some(slot) = colors.get_mut(callee) {
                        *slot = 1;
                    }
                    stack.push((node, next));
                    stack.push((callee, 0));
                    descended = true;
                    break;
                }
            }
            if descended {
                continue;
            }
            if let Some(slot) = colors.get_mut(node) {
                *slot = 2;
            }
            finish.push(node);
        }
    }
    // Reverse adjacency: caller indices per callee, callers ascending.
    let mut reverse: Vec<Vec<usize>> = vec![Vec::new(); count];
    for caller in 0..count {
        let callers_ids = ids.get(caller).cloned().unwrap_or_default();
        for callee in callers_ids {
            if let Some(slot) = reverse.get_mut(callee) {
                slot.push(caller);
            }
        }
    }
    // Second pass over the reverse graph in reversed finish order.
    let mut comp = vec![usize::MAX; count];
    let mut components: Vec<Vec<usize>> = Vec::new();
    for start in finish.iter().rev().copied() {
        if comp.get(start).copied().unwrap_or(usize::MAX) != usize::MAX {
            continue;
        }
        let cid = components.len();
        let mut members: Vec<usize> = Vec::new();
        comp[start] = cid;
        members.push(start);
        let mut queue: VecDeque<usize> = VecDeque::new();
        queue.push_back(start);
        while let Some(node) = queue.pop_front() {
            for &caller in reverse.get(node).into_iter().flatten() {
                if comp.get(caller).copied().unwrap_or(usize::MAX) == usize::MAX {
                    comp[caller] = cid;
                    members.push(caller);
                    queue.push_back(caller);
                }
            }
        }
        members.sort_unstable();
        components.push(members);
    }
    // Mark recursive components: size > 1 or a self-edge.
    for members in components.iter() {
        let mut recursive = members.len() > 1;
        if !recursive {
            recursive = members.iter().any(|&member| {
                ids.get(member)
                    .map(|callees| callees.contains(&member))
                    .unwrap_or(false)
            });
        }
        if recursive {
            for &member in members.iter() {
                if let Some(flag) = c.recursive.get_mut(member) {
                    *flag = true;
                }
            }
        }
    }
    // Condensation edges, sorted ascending, without self-loops.
    let mut successors: Vec<Vec<usize>> = vec![Vec::new(); components.len()];
    for (caller, callees) in ids.iter().enumerate() {
        let Some(&cid) = comp.get(caller) else {
            continue;
        };
        if cid == usize::MAX {
            continue;
        }
        for callee in callees {
            let Some(&target) = comp.get(*callee) else {
                continue;
            };
            if target == usize::MAX || target == cid {
                continue;
            }
            if let Some(slot) = successors.get_mut(cid) {
                if !slot.contains(&target) {
                    slot.push(target);
                }
            }
        }
    }
    for slot in successors.iter_mut() {
        slot.sort_unstable();
    }
    let mut reverse_comp: Vec<Vec<usize>> = vec![Vec::new(); components.len()];
    for (cid, succ) in successors.iter().enumerate() {
        for &target in succ.iter() {
            if let Some(slot) = reverse_comp.get_mut(target) {
                slot.push(cid);
            }
        }
    }
    let mut outdegree: Vec<usize> = successors.iter().map(|succ| succ.len()).collect();
    let mut emitted = vec![false; components.len()];
    let mut chain = vec![0u32; components.len()];
    let mut order: Vec<FunctionId> = Vec::with_capacity(count);
    for _ in 0..components.len() {
        let picked = (0..components.len()).find(|&cid| {
            !emitted.get(cid).copied().unwrap_or(true)
                && outdegree.get(cid).copied().unwrap_or(1) == 0
        });
        let Some(cid) = picked else {
            break;
        };
        if let Some(slot) = emitted.get_mut(cid) {
            *slot = true;
        }
        let mut depth = 0u32;
        for &succ in successors.get(cid).into_iter().flatten() {
            let succ_chain = chain.get(succ).copied().unwrap_or(0);
            depth = depth.max(succ_chain.saturating_add(1));
        }
        if let Some(slot) = chain.get_mut(cid) {
            *slot = depth;
        }
        if let Some(members) = components.get(cid) {
            for &member in members.iter() {
                order.push(FunctionId(member as u32));
            }
        }
        if let Some(callers) = reverse_comp.get(cid) {
            for &caller in callers.iter() {
                if let Some(slot) = outdegree.get_mut(caller) {
                    *slot = slot.saturating_sub(1);
                }
            }
        }
    }
    // Defensive: the condensation is a DAG, so this should never trigger.
    for (cid, members) in components.iter().enumerate() {
        if !emitted.get(cid).copied().unwrap_or(true) {
            for &member in members {
                order.push(FunctionId(member as u32));
            }
        }
    }
    let longest = chain.iter().copied().max().unwrap_or(0);
    if longest > c.limits.max_call_chain as u32 {
        let span = c.module.span;
        report(
            c,
            "B001",
            format!(
                "call chain exceeds the limit ({longest} > {})",
                c.limits.max_call_chain
            ),
            span,
        );
    }
    order
}

/// Colors the call graph and marks every node on any detected cycle.
fn find_cyclic(c: &mut Checker) -> Vec<bool> {
    let count = c.module.functions.len();
    let mut adjacency: Vec<Vec<(FunctionId, ExprId)>> = vec![Vec::new(); count];
    for edge in &c.edges {
        let caller = edge.caller.0 as usize;
        if let Some(edges) = adjacency.get_mut(caller) {
            edges.push((edge.callee, edge.site));
        }
    }
    let mut colors = vec![0u8; count];
    let mut cyclic = vec![false; count];
    for root in 0..count {
        if colors.get(root).copied().unwrap_or(2) != 0 {
            continue;
        }
        set_color(&mut colors, root, 1);
        let mut stack: Vec<(usize, usize)> = vec![(root, 0)];
        while let Some(top) = stack.pop() {
            let (node, mut cursor) = top;
            let mut descended = false;
            while let Some(&(callee, site)) =
                adjacency.get(node).and_then(|edges| edges.get(cursor))
            {
                cursor += 1;
                let state = colors.get(callee.0 as usize).copied().unwrap_or(2);
                if state == 0 {
                    set_color(&mut colors, callee.0 as usize, 1);
                    stack.push((node, cursor));
                    stack.push((callee.0 as usize, 0));
                    descended = true;
                    break;
                }
                if state == 1 {
                    report_cycle(c, site, callee);
                    for &(gray, _) in stack.iter() {
                        set_color(&mut colors, gray, 2);
                        mark_cyclic(&mut cyclic, gray);
                    }
                    set_color(&mut colors, node, 2);
                    mark_cyclic(&mut cyclic, node);
                    set_color(&mut colors, callee.0 as usize, 2);
                    mark_cyclic(&mut cyclic, callee.0 as usize);
                }
            }
            if descended {
                continue;
            }
            set_color(&mut colors, node, 2);
        }
    }
    cyclic
}

fn set_color(colors: &mut [u8], index: usize, color: u8) {
    if let Some(slot) = colors.get_mut(index) {
        *slot = color;
    }
}

fn mark_cyclic(cyclic: &mut [bool], index: usize) {
    if let Some(slot) = cyclic.get_mut(index) {
        *slot = true;
    }
}

fn set_flag(flags: &mut [bool], index: usize, value: bool) {
    if let Some(slot) = flags.get_mut(index) {
        *slot = value;
    }
}

/// Reports one recursion cycle at the back-edge call site.
fn report_cycle(c: &mut Checker, site: ExprId, start: FunctionId) {
    let primary = expr_span(c, site);
    let related = c
        .module
        .function(start)
        .map(|func| func.span)
        .unwrap_or(primary);
    report_related(
        c,
        "T008",
        "recursive call cycle detected".to_string(),
        primary,
        related,
        "first function of the recursion cycle",
    );
}

/// Adjacency restricted to edges whose endpoints are acyclic.
fn remaining_adjacency(c: &Checker, cyclic: &[bool]) -> Vec<Vec<(FunctionId, ExprId)>> {
    let count = c.module.functions.len();
    let mut adjacency: Vec<Vec<(FunctionId, ExprId)>> = vec![Vec::new(); count];
    for edge in &c.edges {
        let caller = edge.caller.0 as usize;
        let callee = edge.callee.0 as usize;
        let touches_cycle = cyclic.get(caller).copied().unwrap_or(true)
            || cyclic.get(callee).copied().unwrap_or(true);
        if touches_cycle {
            continue;
        }
        if let Some(edges) = adjacency.get_mut(caller) {
            edges.push((edge.callee, edge.site));
        }
    }
    adjacency
}

/// Computes transitive effects and checks every entry's capability ceiling.
pub(in crate::sem::check) fn check_entry_capabilities(
    c: &mut Checker,
    call_order: &[FunctionId],
) -> Vec<EffectSet> {
    if c.allow_recursion {
        return check_recursive_entry_capabilities(c);
    }
    let count = c.module.functions.len();
    let cyclic = find_cyclic(c);
    let adjacency = remaining_adjacency(c, &cyclic);
    let mut merged: Vec<EffectSet> = (0..count)
        .map(|index| c.own_effects.get(index).copied().unwrap_or_default())
        .collect();
    for fid in call_order {
        let caller = fid.0 as usize;
        let Some(edges) = adjacency.get(caller) else {
            continue;
        };
        for &(callee, _) in edges.iter() {
            let borrowed = merged.get(callee.0 as usize).copied();
            if let (Some(slot), Some(effect)) = (merged.get_mut(caller), borrowed) {
                slot.union(effect);
            }
        }
    }
    for index in 0..count {
        let Some(kind) = c.entry_kinds.get(index).copied().flatten() else {
            continue;
        };
        check_entry(c, &adjacency, &merged, FunctionId(index as u32), kind);
    }
    merged
}

/// Recursive-mode effect propagation: fixed-point union over the full
/// adjacency, then per-entry capability checks.
fn check_recursive_entry_capabilities(c: &mut Checker) -> Vec<EffectSet> {
    let count = c.module.functions.len();
    let adjacency = full_adjacency(c);
    let mut merged: Vec<EffectSet> = (0..count)
        .map(|index| c.own_effects.get(index).copied().unwrap_or_default())
        .collect();
    let max_rounds = count * 2 + 1;
    for _ in 0..max_rounds {
        let work = u64::try_from(c.edges.len()).unwrap_or(u64::MAX).max(1);
        if c.budget.charge(work, c.module.span).is_err() {
            report(
                c,
                "B001",
                "call effect analysis exceeds compile budget".to_string(),
                c.module.span,
            );
            break;
        }
        let mut changed = false;
        for caller in 0..count {
            let mut effect = merged.get(caller).copied().unwrap_or_default();
            for &(callee, _) in adjacency.get(caller).into_iter().flatten() {
                let incoming = merged.get(callee.0 as usize).copied().unwrap_or_default();
                effect.union(incoming);
            }
            if merged.get(caller).copied() != Some(effect) {
                if let Some(slot) = merged.get_mut(caller) {
                    *slot = effect;
                }
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    for index in 0..count {
        let Some(kind) = c.entry_kinds.get(index).copied().flatten() else {
            continue;
        };
        check_entry(c, &adjacency, &merged, FunctionId(index as u32), kind);
    }
    merged
}

/// Breadth-first capability walk from one entry over remaining edges.
fn check_entry(
    c: &mut Checker,
    adjacency: &[Vec<(FunctionId, ExprId)>],
    merged: &[EffectSet],
    entry: FunctionId,
    kind: EntryKind,
) {
    let ceiling = capability_of(Some(kind));
    let count = c.module.functions.len();
    let mut visited = vec![false; count];
    let mut queue: VecDeque<usize> = VecDeque::new();
    if let Some(flag) = visited.get_mut(entry.0 as usize) {
        *flag = true;
    }
    queue.push_back(entry.0 as usize);
    let mut reported_ctor = false;
    let mut reported_stage2 = false;
    while let Some(node) = queue.pop_front() {
        let Some(edges) = adjacency.get(node) else {
            continue;
        };
        for &(callee, site) in edges.iter() {
            let introduced = merged.get(callee.0 as usize).copied().unwrap_or_default();
            if introduced.validator_ctors()
                && !ceiling.permits(BuiltinCategory::ValidatorCtor)
                && !reported_ctor
            {
                let related = c
                    .module
                    .function(callee)
                    .map(|func| func.span)
                    .unwrap_or_else(|| expr_span(c, site));
                reported_ctor = true;
                report_related(
                    c,
                    "T007",
                    "helper effects exceed the entry capability".to_string(),
                    expr_span(c, site),
                    related,
                    "function with validator-constructor effects",
                );
            }
            if introduced.stage2() && !ceiling.permits(BuiltinCategory::Stage2) && !reported_stage2
            {
                let related = c
                    .module
                    .function(callee)
                    .map(|func| func.span)
                    .unwrap_or_else(|| expr_span(c, site));
                reported_stage2 = true;
                report_related(
                    c,
                    "T007",
                    "helper effects exceed the entry capability".to_string(),
                    expr_span(c, site),
                    related,
                    "function with database effects",
                );
            }
            let seen = visited.get(callee.0 as usize).copied().unwrap_or(true);
            if !seen {
                if let Some(flag) = visited.get_mut(callee.0 as usize) {
                    *flag = true;
                }
                queue.push_back(callee.0 as usize);
            }
        }
    }
}
