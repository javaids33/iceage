//! Checking downstream tables before an upstream PR merges, with no model involved.
//!
//! For each table that reads one of the PR's targets, IceAge builds that table's own signed code on
//! the PR's snapshot and on a control (a canary), and rates the difference. The rating decides
//! whether the table is warned, and whether its notice holds it once the upstream change lands.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use iceage_cicd::canary::CanaryOutcome;

/// How an upstream change affects a downstream table, from least to most.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Impact {
    None,
    Unclear,
    ChangesValues,
    Breaks,
}

/// What the canary shows: a failed build or gate breaks the table, a schema or row difference
/// changes its values, a control or diff that could not run is unclear.
pub fn impact_of(c: &CanaryOutcome) -> Impact {
    if c.build_error.is_some() || c.gate_results.iter().any(|g| !g.failures.is_empty()) {
        return Impact::Breaks;
    }
    if c.control_error.is_some() {
        return Impact::Unclear;
    }
    let schema_changed = c.schema_diff.as_ref().is_some_and(|d| {
        serde_json::to_value(d)
            .ok()
            .and_then(|v| {
                v.as_object().map(|m| {
                    m.values().any(|x| match x {
                        Value::Array(a) => !a.is_empty(),
                        Value::Object(o) => !o.is_empty(),
                        Value::Bool(b) => *b,
                        _ => false,
                    })
                })
            })
            .unwrap_or(false)
    });
    let rows_changed = c
        .row_diff
        .as_ref()
        .is_some_and(|r| r.diff.symmetric_diff_count > 0 || r.base_rows != r.head_rows);
    if schema_changed || rows_changed {
        return Impact::ChangesValues;
    }
    if c.row_diff.is_none() && c.row_diff_error.is_some() {
        return Impact::Unclear;
    }
    Impact::None
}

fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max).collect();
        out.push('…');
        out
    }
}

/// What the canary showed, in one sentence, for the notice and the report.
pub fn canary_reason(canary: Option<&CanaryOutcome>, canary_error: Option<&str>) -> String {
    if let Some(e) = canary_error {
        return format!("No canary could be run: {}", clip(e, 300));
    }
    let Some(c) = canary else {
        return "No canary could be run.".into();
    };
    if let Some(e) = &c.build_error {
        return format!(
            "Built on the upstream PR's snapshot, the table's code fails: {}",
            clip(e, 300)
        );
    }
    let failed: Vec<String> = c
        .gate_results
        .iter()
        .flat_map(|g| g.failures.iter().cloned())
        .collect();
    if !failed.is_empty() {
        return format!(
            "Built on the upstream PR's snapshot, the table's gates fail: {}",
            clip(&failed.join("; "), 300)
        );
    }
    if let Some(e) = &c.control_error {
        return format!(
            "The control build failed, so nothing was compared: {}",
            clip(e, 300)
        );
    }
    if let (None, Some(e)) = (&c.row_diff, &c.row_diff_error) {
        return format!("The rows could not be compared: {}", clip(e, 300));
    }
    match &c.row_diff {
        Some(r) if r.diff.symmetric_diff_count > 0 || r.base_rows != r.head_rows => format!(
            "Built on the upstream PR's snapshot, {} rows differ from the same code on the \
             control ({} rows before, {} after).",
            r.diff.symmetric_diff_count, r.base_rows, r.head_rows
        ),
        _ if impact_of(c) == Impact::ChangesValues => {
            "Built on the upstream PR's snapshot, the table's schema changes.".into()
        }
        _ => "The canary shows no difference.".into(),
    }
}

/// Aliases in `inputs` (alias -> table) that read `upstream_fqn`.
pub fn aliases_reading(inputs: &BTreeMap<String, String>, upstream_fqn: &str) -> Vec<String> {
    inputs
        .iter()
        .filter(|(_, t)| t.as_str() == upstream_fqn)
        .map(|(a, _)| a.clone())
        .collect()
}

/// Distinct direct dependents named in a PR's blast radius, as (target it reads, dependent),
/// skipping the PR's own targets. Every dependent is returned: a caller that checks fewer must
/// report the rest as not checked.
pub fn direct_dependents(blast_radius: &Value, targets: &[String]) -> Vec<(String, String)> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    if let Some(m) = blast_radius.as_object() {
        for (target, report) in m {
            for d in report
                .get("direct_dependents")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                if targets.iter().any(|t| t == d) || !seen.insert(d.to_string()) {
                    continue;
                }
                out.push((target.clone(), d.to_string()));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use iceage_cicd::canary::{CanaryGate, CanaryRowDiff};
    use iceage_exec::sail::DiffPreview;
    use serde_json::json;

    fn canary(build_error: Option<&str>, diff: i64) -> CanaryOutcome {
        CanaryOutcome {
            baseline: "control",
            pins_used: BTreeMap::new(),
            control_pins_used: BTreeMap::new(),
            control_error: None,
            build_error: build_error.map(str::to_string),
            gate_results: vec![CanaryGate {
                target: "t".into(),
                failures: vec![],
            }],
            schema_diff: None,
            row_diff: Some(CanaryRowDiff {
                base_rows: 10,
                head_rows: 10,
                diff: DiffPreview {
                    symmetric_diff_count: diff,
                    left_only_count: diff / 2,
                    right_only_count: diff / 2,
                    added_sample: vec![],
                    removed_sample: vec![],
                },
            }),
            row_diff_error: None,
            columns_used: BTreeMap::new(),
            columns_used_error: None,
        }
    }

    #[test]
    fn the_canary_rates_breaks_changes_and_no_difference() {
        let broken = canary(Some("no column amount"), 0);
        assert_eq!(impact_of(&broken), Impact::Breaks);
        assert!(canary_reason(Some(&broken), None).contains("no column amount"));

        let cents = canary(None, 4);
        assert_eq!(impact_of(&cents), Impact::ChangesValues);
        assert!(canary_reason(Some(&cents), None).contains("4 rows differ"));

        assert_eq!(impact_of(&canary(None, 0)), Impact::None);

        let mut gate = canary(None, 0);
        gate.gate_results[0]
            .failures
            .push("unique(payment_id)".into());
        assert_eq!(impact_of(&gate), Impact::Breaks);

        let mut more_rows = canary(None, 0);
        more_rows.row_diff.as_mut().unwrap().head_rows = 20;
        assert_eq!(impact_of(&more_rows), Impact::ChangesValues);

        let mut no_control = canary(None, 0);
        no_control.control_error = Some("control failed".into());
        assert_eq!(impact_of(&no_control), Impact::Unclear);

        let mut no_diff = canary(None, 0);
        no_diff.row_diff = None;
        no_diff.row_diff_error = Some("diff failed".into());
        assert_eq!(impact_of(&no_diff), Impact::Unclear);
        assert!(canary_reason(Some(&no_diff), None).contains("could not be compared"));

        assert!(canary_reason(None, Some("cannot load")).contains("cannot load"));
        assert!(Impact::Breaks > Impact::ChangesValues && Impact::Unclear > Impact::None);
    }

    #[test]
    fn every_dependent_comes_from_the_blast_radius_once() {
        let br = json!({
            "stage.payments": {"direct_dependents": ["mart.a", "mart.b", "stage.refunds"]},
            "stage.refunds": {"direct_dependents": ["mart.a"]}
        });
        let deps = direct_dependents(
            &br,
            &["stage.payments".to_string(), "stage.refunds".to_string()],
        );
        assert_eq!(
            deps,
            vec![
                ("stage.payments".to_string(), "mart.a".to_string()),
                ("stage.payments".to_string(), "mart.b".to_string()),
            ]
        );
        // No cap: a large fan-out is returned whole, so nothing is skipped without a word.
        let many: Vec<String> = (0..40).map(|i| format!("mart.t{i}")).collect();
        let br = json!({"stage.payments": {"direct_dependents": many}});
        assert_eq!(
            direct_dependents(&br, &["stage.payments".to_string()]).len(),
            40
        );

        let mut inputs = BTreeMap::new();
        inputs.insert("p".to_string(), "stage.payments".to_string());
        inputs.insert("c".to_string(), "raw.crm".to_string());
        assert_eq!(aliases_reading(&inputs, "stage.payments"), vec!["p"]);
    }
}
