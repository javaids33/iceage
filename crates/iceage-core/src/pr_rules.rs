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
    /// The approver's token was an agent token.
    #[serde(default)]
    pub agent: bool,
    /// The structured impact assessment given with the approval (required from agents).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assessment: Option<Assessment>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssessmentFactor {
    pub name: String,
    pub finding: String,
    #[serde(default)]
    pub evidence: String,
}

/// Impact assessment attached to an approval: what the approver weighed before approving.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Assessment {
    pub risk: String,
    pub summary: String,
    pub factors: Vec<AssessmentFactor>,
    #[serde(default)]
    pub relied_on: Vec<String>,
}

const MAX_ASSESSMENT_TEXT: usize = 2000;
const MAX_ASSESSMENT_FACTORS: usize = 20;
const MAX_ASSESSMENT_RELIED_ON: usize = 20;
pub const ASSESSMENT_SHAPE: &str = r#"{"assessment": {"risk": "low"|"medium"|"high", "summary": string, "factors": [{"name": string, "finding": string, "evidence": string}], "relied_on": [string]}} with at least one factor"#;

fn clip(s: &str) -> String {
    s.trim().chars().take(MAX_ASSESSMENT_TEXT).collect()
}

impl Assessment {
    /// Check the shape and clip long strings. `risk` is lower-cased.
    pub fn validated(mut self) -> Result<Self> {
        self.risk = self.risk.trim().to_ascii_lowercase();
        if !matches!(self.risk.as_str(), "low" | "medium" | "high") {
            return Err(IceAgeError::InvalidInput(format!(
                "assessment.risk must be low, medium or high; expected {ASSESSMENT_SHAPE}"
            )));
        }
        self.summary = clip(&self.summary);
        if self.summary.is_empty() {
            return Err(IceAgeError::InvalidInput(format!(
                "assessment.summary cannot be empty; expected {ASSESSMENT_SHAPE}"
            )));
        }
        if self.factors.is_empty() {
            return Err(IceAgeError::InvalidInput(format!(
                "assessment needs at least one factor; expected {ASSESSMENT_SHAPE}"
            )));
        }
        self.factors.truncate(MAX_ASSESSMENT_FACTORS);
        for f in &mut self.factors {
            f.name = clip(&f.name);
            f.finding = clip(&f.finding);
            f.evidence = clip(&f.evidence);
            if f.name.is_empty() || f.finding.is_empty() {
                return Err(IceAgeError::InvalidInput(format!(
                    "every assessment factor needs a name and a finding; expected {ASSESSMENT_SHAPE}"
                )));
            }
        }
        self.relied_on.truncate(MAX_ASSESSMENT_RELIED_ON);
        self.relied_on = self.relied_on.iter().map(|s| clip(s)).collect();
        Ok(self)
    }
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
                        agent: false,
                        assessment: None,
                    }),
                    other => serde_json::from_value::<Approval>(other.clone()).ok(),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Names of the approvers whose token was an agent token.
pub fn agent_approver_names(v: &serde_json::Value) -> Vec<String> {
    parse_approvals(v)
        .into_iter()
        .filter(|a| a.agent)
        .map(|a| a.approver)
        .collect()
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

#[cfg(test)]
mod assessment_tests {
    use super::*;

    fn good() -> Assessment {
        Assessment {
            risk: " HIGH ".into(),
            summary: "drops a column".into(),
            factors: vec![AssessmentFactor {
                name: "downstream".into(),
                finding: "2 tables read it".into(),
                evidence: "lineage".into(),
            }],
            relied_on: vec!["blast radius".into()],
        }
    }

    #[test]
    fn valid_assessment_is_normalised() {
        assert_eq!(good().validated().unwrap().risk, "high");
    }

    #[test]
    fn bad_shapes_are_refused_with_the_expected_shape() {
        let mut a = good();
        a.risk = "scary".into();
        assert!(a
            .validated()
            .unwrap_err()
            .to_string()
            .contains("low, medium or high"));
        let mut a = good();
        a.factors.clear();
        assert!(a
            .validated()
            .unwrap_err()
            .to_string()
            .contains("at least one factor"));
        let mut a = good();
        a.summary = "  ".into();
        assert!(a.validated().is_err());
    }

    #[test]
    fn long_strings_are_clipped() {
        let mut a = good();
        a.summary = "x".repeat(10_000);
        a.factors[0].evidence = "y".repeat(10_000);
        let a = a.validated().unwrap();
        assert_eq!(a.summary.chars().count(), MAX_ASSESSMENT_TEXT);
        assert_eq!(a.factors[0].evidence.chars().count(), MAX_ASSESSMENT_TEXT);
    }

    #[test]
    fn old_approvals_parse_as_human_without_assessment() {
        let v = serde_json::json!(["bob", {"approver": "carol", "approved_at": "t"},
            {"approver": "bot", "agent": true, "assessment": good()}]);
        let all = parse_approvals(&v);
        assert!(all
            .iter()
            .take(2)
            .all(|a| !a.agent && a.assessment.is_none()));
        assert_eq!(agent_approver_names(&v), vec!["bot"]);
    }
}
