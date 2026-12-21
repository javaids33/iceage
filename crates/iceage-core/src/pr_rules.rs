//! Pull request states and the rules around them that do not need storage: which states are open,
//! how a guardrail report maps to a status, approvals, the self-approval refusal and the code diff.
//!
//! `iceage-cicd::pr` re-exports these, and the browser playground uses them directly.

use serde::{Deserialize, Serialize};

use crate::guardrails::{is_review_pending, GuardrailRecord, GuardrailReport};
use crate::{IceAgeError, Result};

/// PR states. `OUT_OF_DATE` means `main` moved after the PR branch was built; the branch must be
/// rebuilt ("Update branch") before it can merge.
pub const PR_AWAITING_REVIEW: &str = "AWAITING_REVIEW";
pub const PR_CHECKS_FAILING: &str = "CHECKS_FAILING";
pub const PR_OUT_OF_DATE: &str = "OUT_OF_DATE";
pub const PR_READY: &str = "READY";
pub const PR_MERGED: &str = "MERGED";
pub const PR_CLOSED: &str = "CLOSED";
pub const PR_REJECTED: &str = "REJECTED";

pub fn is_open_status(status: &str) -> bool {
    !matches!(status, PR_MERGED | PR_CLOSED | PR_REJECTED)
}

/// One approval. Stored as objects; older databases stored plain approver names.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Approval {
    pub approver: String,
    #[serde(default)]
    pub approved_at: Option<String>,
}

pub fn parse_approvals(v: &serde_json::Value) -> Vec<Approval> {
    v.as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|it| match it {
                    serde_json::Value::String(s) => Some(Approval {
                        approver: s.clone(),
                        approved_at: None,
                    }),
                    other => serde_json::from_value::<Approval>(other.clone()).ok(),
                })
                .collect()
        })
        .unwrap_or_default()
}

pub fn approver_names(v: &serde_json::Value) -> Vec<String> {
    parse_approvals(v).into_iter().map(|a| a.approver).collect()
}

/// Status of an open PR from its latest evaluation.
pub fn derive_status(
    report: Option<&GuardrailReport>,
    gate_failures: &[String],
    workflows_passed: bool,
) -> &'static str {
    if !gate_failures.is_empty() || !workflows_passed {
        return PR_CHECKS_FAILING;
    }
    match report {
        Some(r) if !r.violations.is_empty() => {
            if r.violations.iter().all(is_review_pending) {
                PR_AWAITING_REVIEW
            } else {
                PR_CHECKS_FAILING
            }
        }
        _ => PR_READY,
    }
}

/// Refuse an approval from the PR's own author when the policy requires an independent approver.
pub fn check_self_approval(
    policy: &GuardrailRecord,
    pr_number: i64,
    author: &str,
    approver: &str,
) -> Result<()> {
    if policy.require_independent_approver && approver.trim().eq_ignore_ascii_case(author.trim()) {
        return Err(IceAgeError::Forbidden(format!(
            "self-approval forbidden: PR #{pr_number} author '{author}' cannot approve their own PR (require_independent_approver is enabled)"
        )));
    }
    Ok(())
}

/// Produce a clean LCS-backed unified diff between two text strings.
pub fn unified_diff(label_a: &str, text_a: &str, label_b: &str, text_b: &str) -> String {
    let a: Vec<&str> = text_a.lines().collect();
    let b: Vec<&str> = text_b.lines().collect();
    if a == b {
        return String::new();
    }

    let n = a.len();
    let m = b.len();
    let mut dp = vec![vec![0usize; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i][j] = if a[i] == b[j] {
                dp[i + 1][j + 1] + 1
            } else {
                dp[i + 1][j].max(dp[i][j + 1])
            };
        }
    }

    let mut out = format!("--- {label_a}\n+++ {label_b}\n@@ -1,{n} +1,{m} @@\n");
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if a[i] == b[j] {
            out.push_str(&format!(" {}\n", a[i]));
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            out.push_str(&format!("-{}\n", a[i]));
            i += 1;
        } else {
            out.push_str(&format!("+{}\n", b[j]));
            j += 1;
        }
    }
    while i < n {
        out.push_str(&format!("-{}\n", a[i]));
        i += 1;
    }
    while j < m {
        out.push_str(&format!("+{}\n", b[j]));
        j += 1;
    }
    out
}
