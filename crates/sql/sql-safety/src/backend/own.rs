//! The own strict backend for MySQL, MariaDB and SQLite (Task 23): our Strict parser plus the
//! sqlparser second opinion, combined `MostDangerousOfAll { deny_if_any_fails: true }`
//! (R-M5-7), over the own-tree `VisitExhaustive` walk (R-M5-32). Not in `plan_for` before
//! Task 26 (the switch).
//!
//! **Stub (Task 1a):** every request is `Unknown` with `NotImplemented` (fail closed).

use std::collections::HashSet;

use sql_text::TextRange;

use super::prescan::{Acc, range_of};
use crate::classify::{ClassifyCtx, unknown_report};
use crate::destructive::DestructiveReason;
use crate::effects::{CoarseClass, EffectSet, class_of};
use crate::gate_class::gate_class;
use crate::policy::{Group, ReasonRule, reason_rule};
use crate::reason::{Reason, ReasonCode};
use crate::report::{Confidence, SafetyReport, StmtKind, StmtReport};

/// The own backend's reading of `sql`: until Task 23, a pre-decided `Unknown` report.
pub fn classify_own(sql: &str, ctx: &ClassifyCtx) -> SafetyReport {
    unknown_report(sql, ctx, ReasonCode::NotImplemented)
}

// ---------------------------------------------------------------------------------------------
// Moved from `backend/interim.rs` (Task 23): the statement report both orchestrations build.

pub(crate) fn mark_unknown(item: &mut StmtReport, code: ReasonCode) {
    item.effects |= EffectSet::UNKNOWN;
    item.class = CoarseClass::Unknown;
    let reason = Reason {
        code,
        range: Some(item.range),
        arg: None,
    };
    if !item.reasons.contains(&reason) {
        item.reasons.push(reason);
    }
    // ## m4-t06-ddl-effects: `UNKNOWN` may change what the statement names.
    crate::ddl_effects::refresh(item);
}

// ---------------------------------------------------------------------------------------------
// The statement's report

pub(crate) fn finalize(range: TextRange, text: &str, base: Acc, outs: Vec<Acc>) -> StmtReport {
    let shift = range.start();
    let mut views: Vec<Acc> = outs;
    let any = views.iter().any(|v| {
        v.kind.is_some() || v.kind_hint.is_some() || !v.effects.is_empty() || !v.reasons.is_empty()
    });
    // The kind of the most critical reading.
    let mut best: Option<(crate::gate_class::GateClass, StmtKind)> = None;
    for v in &views {
        // A reading with no statement (an inactive comment alone) names no kind.
        if v.kind.is_none() && v.kind_hint.is_none() && v.effects.is_empty() && v.reasons.is_empty()
        {
            continue;
        }
        let kind = v.kind.or(v.kind_hint).unwrap_or(StmtKind::Other);
        let probe = StmtReport {
            range,
            kind,
            effects: v.effects,
            flags: v.flags,
            class: class_of(v.effects),
            touched: Default::default(),
            reasons: v.reasons.clone(),
            destructive: v.destructive.clone(),
            confidence: Confidence::Exact,
            set_targets: Vec::new(),
            // ## m4-t01c-core: a probe for `gate_class`, which never reads `ddl`.
            ddl: Vec::new(),
        };
        let g = gate_class(&probe);
        if best.is_none_or(|(bg, _)| g > bg) {
            best = Some((g, kind));
        }
    }
    let mut acc = base;
    let kind = best.map(|(_, k)| k).unwrap_or(StmtKind::Other);
    for v in views.drain(..) {
        acc.absorb(v);
    }
    let whole = Some(range_of(0, text.len()));
    if !any && !acc.effects.contains(EffectSet::UNKNOWN) {
        acc.doubt(ReasonCode::NoStatement, whole);
    }
    if acc.effects.is_empty() {
        acc.doubt(ReasonCode::EffectsUnknown, whole);
    }
    let doubt = acc.reasons.iter().any(|r| {
        matches!(
            reason_rule(r.code),
            ReasonRule::DenyAlways | ReasonRule::Group(Group::Unknown)
        )
    });
    if doubt {
        acc.effects |= EffectSet::UNKNOWN;
    }
    let mut class = class_of(acc.effects);
    if doubt || acc.effects.contains(EffectSet::UNKNOWN) {
        class = CoarseClass::Unknown;
    }
    let move_range = |r: TextRange| TextRange::new(r.start() + shift, r.end() + shift);
    let mut reasons: Vec<Reason> = Vec::new();
    for mut r in acc.reasons {
        r.range = r.range.map(move_range);
        // One reason per code, argument and range; the pre-scan's call reason (at the name)
        // and the walk's (at the statement) for the same name are one.
        let nested = |a: Option<TextRange>, b: Option<TextRange>| match (a, b) {
            (Some(a), Some(b)) => a.contains_range(b) || b.contains_range(a),
            (a, b) => a == b,
        };
        let dup = reasons.iter().any(|x| {
            x.code == r.code
                && x.arg == r.arg
                && (x.range == r.range || (r.arg.is_some() && nested(x.range, r.range)))
        });
        if !dup {
            reasons.push(r);
        }
    }
    let mut destructive: Vec<DestructiveReason> = Vec::new();
    for mut d in acc.destructive {
        d.range = move_range(d.range);
        if !destructive.contains(&d) {
            destructive.push(d);
        }
    }
    // One target per name range (each reading names the same bytes); readings that disagree on
    // the value leave it unknown (`None`, never more permissive). Each target has exactly one
    // `SessionState` reason at its range, so the two lists match (the T4 contract).
    let mut by_range: Vec<(TextRange, crate::report::SetTarget)> = Vec::new();
    for (t, r) in acc.set_targets {
        match by_range.iter_mut().find(|(x, _)| *x == r) {
            Some((_, seen)) if seen.value != t.value => seen.value = None,
            Some(_) => {}
            None => by_range.push((r, t)),
        }
    }
    let set_targets: Vec<crate::report::SetTarget> = by_range.into_iter().map(|(_, t)| t).collect();
    let mut touched = acc.touched;
    for list in [&mut touched.reads, &mut touched.writes, &mut touched.calls] {
        let mut seen = HashSet::new();
        list.retain(|o| seen.insert(o.clone()));
    }
    let mut report = StmtReport {
        range,
        kind,
        effects: acc.effects,
        flags: acc.flags,
        class,
        touched,
        reasons,
        destructive,
        confidence: if acc.conservative {
            Confidence::Conservative
        } else {
            Confidence::Exact
        },
        set_targets,
        // ## m4-t01c-core / ## m4-t06-ddl-effects: what every reading's parse named, then the
        // opaque rule (`refresh`).
        ddl: acc.ddl,
    };
    crate::ddl_effects::refresh(&mut report);
    report
}
