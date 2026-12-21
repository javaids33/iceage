//! Guided challenges for the Acme Corp scenario.
//!
//! Each challenge is a checklist evaluated from the visitor's own state (PR statuses, the audit
//! log, table contents and what the visitor has opened), plus a "Show me" that performs the steps
//! through [`Playground::handle`], exactly as the UI would, so every rule still applies.

use serde_json::{json, Value};

use iceage_core::pr_rules::{PR_CLOSED, PR_MERGED, PR_REJECTED};
use iceage_core::{IceAgeError, Result};

use crate::engine::Playground;
use crate::model::*;
use crate::scenarios::ACME;

pub const CHALLENGE_IDS: [&str; 5] = ["ltv", "nulls", "self-approve", "rollback", "blast"];

/// One step a "Show me" performs.
#[derive(Debug, Clone)]
pub struct Step {
    pub actor: &'static str,
    pub method: &'static str,
    pub path: String,
    pub body: Value,
    pub note: String,
}

struct Item {
    id: &'static str,
    label: String,
    done: bool,
}

impl Playground {
    fn pr_by_branch(&self, branch: &str) -> Option<&PullRequest> {
        self.state.prs.iter().find(|p| p.branch_name == branch)
    }

    fn pr_number_by_branch(&self, branch: &str) -> i64 {
        self.pr_by_branch(branch).map(|p| p.number).unwrap_or(0)
    }

    fn columns_of(&self, fqn: &str) -> Vec<String> {
        self.relation_data(fqn)
            .map(|(f, _)| f.into_iter().map(|f| f.name).collect())
            .unwrap_or_default()
    }

    fn denied(
        &self,
        action: &str,
        resource_id: Option<&str>,
        pred: impl Fn(&Value) -> bool,
    ) -> bool {
        self.state.audit.iter().any(|e| {
            e.outcome == "DENIED"
                && e.action == action
                && resource_id.is_none_or(|r| e.resource_id.as_deref() == Some(r))
                && pred(&e.details_json)
        })
    }

    fn column_has_null(&self, fqn: &str, column: &str) -> bool {
        match self.relation_data(fqn) {
            Ok((fields, rows)) => match fields.iter().position(|f| f.name == column) {
                Some(i) => rows.iter().any(|r| r.get(i).is_none_or(Cell::is_null)),
                None => true,
            },
            Err(_) => true,
        }
    }

    fn margins_reconcile(&self) -> bool {
        let Ok((fields, rows)) = self.relation_data("marts.product_margin") else {
            return false;
        };
        let idx = |n: &str| fields.iter().position(|f| f.name == n);
        let (Some(rv), Some(c), Some(m)) = (idx("revenue"), idx("cost"), idx("margin")) else {
            return false;
        };
        let num = |cell: &Cell| match cell {
            Cell::Float(x) => Some(*x),
            Cell::Int(x) => Some(*x as f64),
            _ => None,
        };
        !rows.is_empty()
            && rows
                .iter()
                .all(|r| match (num(&r[rv]), num(&r[c]), num(&r[m])) {
                    (Some(rv), Some(c), Some(m)) => (rv - c - m).abs() < 0.005,
                    _ => false,
                })
    }

    fn items_for(&self, id: &str) -> Vec<Item> {
        let p = &self.state.progress;
        match id {
            "ltv" => {
                let n = self.pr_number_by_branch("feat_ltv_v2");
                vec![
                    Item {
                        id: "merge_ltv",
                        label: format!("Merge PR #{n} (customer_ltv v2) as someone allowed to merge"),
                        done: self.pr_by_branch("feat_ltv_v2").is_some_and(|p| p.status == PR_MERGED),
                    },
                    Item {
                        id: "ltv_has_aov",
                        label: "marts.customer_ltv on main has the new avg_order_value column".into(),
                        done: self.columns_of("marts.customer_ltv").iter().any(|c| c == "avg_order_value"),
                    },
                    Item {
                        id: "finance_lts_intact",
                        label: "carol's view finance.monthly_revenue_v1_lts still returns exactly month, region, orders, revenue".into(),
                        done: self.columns_of("finance.monthly_revenue_v1_lts") == ["month", "region", "orders", "revenue"],
                    },
                ]
            }
            "nulls" => {
                let pr = self.pr_by_branch("fix_refunds_by_day");
                let n = pr.map(|p| p.number).unwrap_or(0);
                let pr_id = pr.map(|p| p.id.clone());
                vec![
                    Item {
                        id: "open_pr",
                        label: format!("Open PR #{n} and read its failing not_null(net_revenue) check"),
                        done: p.contains(&format!("pr:{n}")),
                    },
                    Item {
                        id: "merge_blocked",
                        label: format!("Try to merge PR #{n}: the guardrails refuse it (GUARDRAIL_BLOCKED)"),
                        done: self.denied("pr.merge", pr_id.as_deref(), |d| d["code"] == "GUARDRAIL_BLOCKED"),
                    },
                    Item {
                        id: "closed",
                        label: format!("Reject or close PR #{n} so it never ships"),
                        done: pr.is_some_and(|p| p.status == PR_CLOSED || p.status == PR_REJECTED),
                    },
                    Item {
                        id: "main_clean",
                        label: "marts.orders_revenue on main has no NULL net_revenue".into(),
                        done: !self.column_has_null("marts.orders_revenue", "net_revenue"),
                    },
                ]
            }
            "self-approve" => {
                let pr = self.pr_by_branch("chore_roas_gate");
                let n = pr.map(|p| p.number).unwrap_or(0);
                // Only a refusal on this PR counts: the seeded history has one on another PR.
                let pr_id = pr.map(|p| p.id.clone());
                vec![
                    Item {
                        id: "see_weakening",
                        label: format!("Open PR #{n} and spot the check_weakening flag (a gate was removed)"),
                        done: p.contains(&format!("pr:{n}")),
                    },
                    Item {
                        id: "self_approve_refused",
                        label: format!("As bob, approve your own PR #{n}: IceAge refuses (self-approval forbidden)"),
                        done: self.denied("pr.approve", pr_id.as_deref(), |d| {
                            d["reason"].as_str().is_some_and(|r| r.contains("self-approval forbidden"))
                        }),
                    },
                    Item {
                        id: "independent_approval",
                        label: format!("Get an independent approval on PR #{n} from someone who is not its author"),
                        done: pr.is_some_and(|p| p.approvals.iter().any(|a| a.approver != p.author)),
                    },
                ]
            }
            "rollback" => vec![
                Item {
                    id: "inspect",
                    label: "Open marts.product_margin and find yesterday's merged change (fix_margin_join, v1.1.0)".into(),
                    done: p.contains("table:marts.product_margin"),
                },
                Item {
                    id: "revert",
                    label: "Revert marts.product_margin with a reason (one commit: rows and code together)".into(),
                    done: self.state.audit.iter().any(|e| {
                        e.outcome == "SUCCESS"
                            && e.action == "table.revert"
                            && e.resource_id.as_deref() == Some("marts.product_margin")
                            && e.details_json["reason"].as_str().is_some_and(|r| !r.trim().is_empty())
                    }),
                },
                Item {
                    id: "code_back",
                    label: "The code on main is back to v1.0.0".into(),
                    done: self
                        .main_manifest("marts.product_margin")
                        .is_some_and(|m| m.version == "1.0.0"),
                },
                Item {
                    id: "rows_back",
                    label: "Every product's margin equals revenue minus cost again".into(),
                    done: self.margins_reconcile(),
                },
            ],
            "blast" => vec![
                Item {
                    id: "blast_radius",
                    label: "Open the blast radius of raw.refunds".into(),
                    done: p.contains("blast_radius:raw.refunds"),
                },
                Item {
                    id: "lineage",
                    label: "Open the lineage graph and follow raw.refunds to exec.kpi_daily".into(),
                    done: p.contains("lineage"),
                },
                Item {
                    id: "lts_view",
                    label: "Open the LTS view carol's CFO dashboard reads (finance.monthly_revenue_v1_lts)".into(),
                    done: p.contains("table:finance.monthly_revenue_v1_lts"),
                },
            ],
            _ => Vec::new(),
        }
    }

    /// The steps "Show me" performs for challenge `id`.
    pub fn show_me_steps(&self, id: &str) -> Vec<Step> {
        let cat = self.state.catalog.id.clone();
        let step = |actor, method, path: String, body: Value, note: &str| Step {
            actor,
            method,
            path,
            body,
            note: note.to_string(),
        };
        match id {
            "ltv" => {
                let n = self.pr_number_by_branch("feat_ltv_v2");
                vec![
                    step("bob", "GET", format!("/api/prs/{n}"), Value::Null, "bob reads the PR: additive schema change, gates pass, already approved by bob (not the author)."),
                    step("bob", "POST", format!("/api/prs/{n}/merge"), Value::Null, "bob merges. main fast-forwards to the PR's branch, which is then dropped."),
                    step("carol", "GET", format!("/api/catalogs/{cat}/tables/marts.customer_ltv"), Value::Null, "customer_ltv now has avg_order_value."),
                    step("carol", "GET", format!("/api/catalogs/{cat}/tables/finance.monthly_revenue_v1_lts"), Value::Null, "carol's LTS view still has the v1 columns: finance was never touched."),
                ]
            }
            "nulls" => {
                let n = self.pr_number_by_branch("fix_refunds_by_day");
                vec![
                    step("bob", "GET", format!("/api/prs/{n}"), Value::Null, "The PR's build fails not_null(net_revenue): SUM(o.amount) - SUM(r.amount) is NULL on days with no refunds."),
                    step("bob", "POST", format!("/api/prs/{n}/merge"), Value::Null, "Merging is refused with GUARDRAIL_BLOCKED, and the refusal is written to the audit log."),
                    step("bob", "POST", format!("/api/prs/{n}/close"), json!({"reject": true, "reason": "net_revenue is NULL on days without refunds; keep the per-order COALESCE"}), "bob rejects the PR. main was never touched."),
                ]
            }
            "self-approve" => {
                let n = self.pr_number_by_branch("chore_roas_gate");
                vec![
                    step("bob", "GET", format!("/api/prs/{n}"), Value::Null, "bob's own PR removes the not_null(roas) gate, so check_weakening holds it for review."),
                    step("bob", "POST", format!("/api/prs/{n}/approve"), json!({}), "bob tries to approve his own PR: 403, self-approval forbidden. The refusal is audited."),
                    step("dave", "POST", format!("/api/prs/{n}/approve"), json!({}), "dave, who is not the author, approves instead."),
                ]
            }
            "rollback" => vec![
                step("bob", "GET", format!("/api/catalogs/{cat}/tables/marts.product_margin"), Value::Null, "main runs v1.1.0, merged yesterday: margin subtracts unit_cost once per product instead of qty * unit_cost per order."),
                step("bob", "POST", format!("/api/catalogs/{cat}/tables/marts.product_margin/revert"), json!({"reason": "v1.1.0 under-counts cost (SUM(p.unit_cost) instead of SUM(o.qty * p.unit_cost)); back to v1.0.0"}), "One revert commit points main back at the last v1.0.0 snapshot: its rows and its signed code together."),
                step("bob", "GET", format!("/api/catalogs/{cat}/tables/marts.product_margin"), Value::Null, "main shows v1.0.0 again, and margin = revenue - cost on every row."),
            ],
            "blast" => vec![
                step("carol", "GET", format!("/api/catalogs/{cat}/lineage/blast-radius/raw.refunds"), Value::Null, "Everything downstream of raw.refunds, with depth."),
                step("carol", "GET", format!("/api/catalogs/{cat}/lineage"), Value::Null, "The full lineage graph."),
                step("carol", "GET", format!("/api/catalogs/{cat}/tables/finance.monthly_revenue_v1_lts"), Value::Null, "The compat view carol's CFO dashboard reads."),
            ],
            _ => Vec::new(),
        }
    }

    fn challenge_meta(id: &str) -> (&'static str, &'static str, &'static str) {
        match id {
            "ltv" => (
                "Ship the LTV v2 without breaking finance",
                "Customer LTV v2 adds a column. Get it to main, and check that carol's CFO dashboard, which reads finance through the finance-v1 LTS line, sees no change.",
                "Switch to bob (Approver) and open the PR on branch feat_ltv_v2. It is READY. Merge it, then open finance.monthly_revenue_v1_lts.",
            ),
            "nulls" => (
                "Find out why revenue has nulls and stop it shipping",
                "A fix to net revenue produces NULLs. Find the PR, see which gate caught it, and make sure it never reaches main.",
                "Open the PR on branch fix_refunds_by_day and read the gate failure. Try to merge it as bob, then reject it.",
            ),
            "self-approve" => (
                "Try to approve your own PR",
                "bob opened a PR that removes a gate. The rules say the author never counts as their own reviewer.",
                "Switch to bob and approve the PR on branch chore_roas_gate. Then switch to dave and approve it.",
            ),
            "rollback" => (
                "Roll back a bad change, data and code together",
                "Yesterday's margin change (v1.1.0) passed its gates but computes cost wrong. Undo it in one step.",
                "As bob or dave, revert marts.product_margin with a reason. Leave the snapshot empty to go back to the previous code.",
            ),
            "blast" => (
                "See everything downstream of raw.refunds",
                "Refunds feed revenue, finance, marketing and the exec KPIs. Find out who would be hit by a bad refunds load.",
                "Open the lineage view, then the blast radius of raw.refunds, then the LTS view carol reads.",
            ),
            _ => ("", "", ""),
        }
    }

    /// `GET /api/playground/challenges`.
    pub fn challenges_dto(&self) -> Value {
        if self.state.scenario != ACME {
            return json!({
                "scenario": self.state.scenario,
                "challenges": [],
                "note": "Guided challenges are in the Acme Corp scenario. Switch scenario to try them.",
            });
        }
        let list: Vec<Value> = CHALLENGE_IDS
            .iter()
            .map(|id| {
                let (title, summary, hint) = Self::challenge_meta(id);
                let items = self.items_for(id);
                let done = items.iter().all(|i| i.done);
                json!({
                    "id": id,
                    "title": title,
                    "summary": summary,
                    "hint": hint,
                    "done": done,
                    "checklist": items.iter().map(|i| json!({"id": i.id, "label": i.label, "done": i.done})).collect::<Vec<_>>(),
                    "show_me": self.show_me_steps(id).iter().map(|s| json!({
                        "actor": s.actor, "method": s.method, "path": s.path, "body": s.body, "note": s.note,
                    })).collect::<Vec<_>>(),
                })
            })
            .collect();
        let completed = list.iter().filter(|c| c["done"] == true).count();
        json!({
            "scenario": self.state.scenario,
            "completed": completed,
            "total": list.len(),
            "challenges": list,
            "note": "Checklists are evaluated from the state in this browser tab. Show me runs the same API calls the UI makes, so every rule applies.",
        })
    }

    /// `POST /api/playground/challenges/{id}/show-me`: run the steps through `handle()`.
    pub fn show_me(&mut self, id: &str) -> Result<Value> {
        if self.state.scenario != ACME {
            return Err(IceAgeError::InvalidInput(
                "guided challenges need the Acme Corp scenario; reset to it first".into(),
            ));
        }
        if !CHALLENGE_IDS.contains(&id) {
            return Err(IceAgeError::NotFound(format!("challenge {id:?} not found")));
        }
        let mut results = Vec::new();
        for s in self.show_me_steps(id) {
            let body = if s.body.is_null() {
                String::new()
            } else {
                s.body.to_string()
            };
            let actor = json!({ "subject": s.actor }).to_string();
            let res = self.handle(s.method, &s.path, &body, &actor);
            let summary = if res.status >= 400 {
                json!({"error": res.body["error"], "code": res.body["code"]})
            } else {
                json!({"status": res.body.get("status").cloned().unwrap_or(Value::Null)})
            };
            results.push(json!({
                "actor": s.actor,
                "method": s.method,
                "path": s.path,
                "note": s.note,
                "status": res.status,
                "result": summary,
            }));
        }
        let state = self.challenges_dto();
        let challenge = state["challenges"]
            .as_array()
            .and_then(|a| a.iter().find(|c| c["id"] == id).cloned())
            .unwrap_or(Value::Null);
        Ok(json!({ "challenge": challenge, "steps": results }))
    }
}
