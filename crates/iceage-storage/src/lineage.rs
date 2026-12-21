use std::collections::{BTreeMap, BTreeSet, VecDeque};

use serde::{Deserialize, Serialize};

use iceage_core::bundle::Manifest;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind {
    Table,
    View,
    MaterializedView,
    IntegrationSource,
    ExternalBucket,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LineageNode {
    pub id: String,
    pub label: String,
    pub catalog_id: String,
    pub namespace: String,
    pub kind: NodeKind,
    pub held: bool,
    pub schedule: Option<String>,
    pub code_version: Option<String>,
    pub bucket: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineageEdge {
    pub from: String,
    pub to: String,
    pub edge_type: String, // "input" | "multi_output_dep" | "integration" | "compat_view"
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LineageGraph {
    pub nodes: Vec<LineageNode>,
    pub edges: Vec<LineageEdge>,
}

#[derive(Debug, Clone)]
pub struct LineageTableInput {
    pub catalog_id: String,
    pub fqn: String,
    pub location: String,
    pub held: bool,
    pub is_view: bool,
    pub manifest: Option<Manifest>,
}

#[derive(Debug, Clone)]
pub struct LineageIntegrationInput {
    pub name: String,
    pub source_uri: String,
    pub target_catalog_id: String,
    pub target_table: String,
}

#[derive(Debug, Clone)]
pub struct LineageMigrationInput {
    pub catalog_id: String,
    pub v1_table: String,
    pub v2_table: String,
    pub compat_view: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DependentHit {
    pub id: String,
    pub depth: usize,
    pub namespace: String,
    pub catalog_id: String,
    pub kind: NodeKind,
    pub held: bool,
    pub schedule: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BlastRadiusReport {
    pub root_fqn: String,
    pub direct_dependents: Vec<String>,
    pub transitive_dependents: Vec<DependentHit>,
    pub affected_schemas: Vec<String>,
    pub affected_catalogs: Vec<String>,
    pub affected_views: Vec<String>,
    pub held_tables: Vec<String>,
    pub scheduled_pipelines_impacted: Vec<String>,
}

impl LineageGraph {
    pub fn build(
        tables: &[LineageTableInput],
        integrations: &[LineageIntegrationInput],
        migrations: &[LineageMigrationInput],
    ) -> Self {
        Self::build_with_sources(tables, integrations, migrations, &BTreeMap::new())
    }

    pub fn build_with_sources(
        tables: &[LineageTableInput],
        integrations: &[LineageIntegrationInput],
        migrations: &[LineageMigrationInput],
        bundle_files: &BTreeMap<(String, String), BTreeMap<String, Vec<u8>>>,
    ) -> Self {
        let mut nodes_map: BTreeMap<(String, String), LineageNode> = BTreeMap::new();
        let mut edge_set: BTreeSet<(String, String, String, Option<String>)> = BTreeSet::new();

        // First pass: register all concrete catalog tables/views keyed by (catalog_id, fqn)
        for t in tables {
            let ns = t
                .fqn
                .split('.')
                .next()
                .unwrap_or("default")
                .to_string();
            let bucket = extract_bucket(&t.location);
            let kind = if t.is_view {
                NodeKind::View
            } else if t.manifest.is_some() {
                NodeKind::MaterializedView
            } else {
                NodeKind::Table
            };
            nodes_map.insert(
                (t.catalog_id.clone(), t.fqn.clone()),
                LineageNode {
                    id: t.fqn.clone(),
                    label: t.fqn.clone(),
                    catalog_id: t.catalog_id.clone(),
                    namespace: ns,
                    kind,
                    held: t.held,
                    schedule: t.manifest.as_ref().and_then(|m| m.schedule.clone()),
                    code_version: t.manifest.as_ref().map(|m| m.version.clone()),
                    bucket,
                },
            );
        }

        // Second pass: resolve inputs and intra-bundle multi-output dependencies
        for t in tables {
            let Some(m) = &t.manifest else {
                continue;
            };

            let resolve_input_node =
                |input_ref: &str, nodes_map: &mut BTreeMap<(String, String), LineageNode>| -> String {
                    if input_ref.contains("://") {
                        let b = extract_bucket(input_ref);
                        nodes_map
                            .entry((t.catalog_id.clone(), input_ref.to_string()))
                            .or_insert_with(|| LineageNode {
                                id: input_ref.to_string(),
                                label: input_ref.to_string(),
                                catalog_id: t.catalog_id.clone(),
                                namespace: "external".into(),
                                kind: NodeKind::ExternalBucket,
                                held: false,
                                schedule: None,
                                code_version: None,
                                bucket: b,
                            });
                        input_ref.to_string()
                    } else if let Some((cat, fqn)) = input_ref.split_once(':') {
                        let normalized = fqn.to_string();
                        nodes_map
                            .entry((cat.to_string(), normalized.clone()))
                            .or_insert_with(|| LineageNode {
                                id: normalized.clone(),
                                label: normalized.clone(),
                                catalog_id: cat.to_string(),
                                namespace: normalized.split('.').next().unwrap_or("default").into(),
                                kind: NodeKind::Table,
                                held: false,
                                schedule: None,
                                code_version: None,
                                bucket: None,
                            });
                        normalized
                    } else {
                        let normalized = input_ref.to_string();
                        if !nodes_map.keys().any(|(_, f)| f == &normalized) {
                            nodes_map
                                .entry((t.catalog_id.clone(), normalized.clone()))
                                .or_insert_with(|| LineageNode {
                                    id: normalized.clone(),
                                    label: normalized.clone(),
                                    catalog_id: t.catalog_id.clone(),
                                    namespace: normalized
                                        .split('.')
                                        .next()
                                        .unwrap_or("default")
                                        .into(),
                                    kind: NodeKind::Table,
                                    held: false,
                                    schedule: None,
                                    code_version: None,
                                    bucket: None,
                                });
                        }
                        normalized
                    }
                };

            if m.outputs.len() > 1 {
                let output_name_to_target: BTreeMap<String, String> = m
                    .outputs
                    .iter()
                    .map(|o| (o.name.clone(), o.target.clone()))
                    .collect();
                let cur_pos = m.outputs.iter().position(|o| o.target == t.fqn);
                let ep_code = cur_pos.and_then(|idx| {
                    let ep_path = &m.outputs[idx].entrypoint;
                    bundle_files
                        .get(&(t.catalog_id.clone(), t.fqn.clone()))
                        .or_else(|| bundle_files.get(&(String::new(), t.fqn.clone())))
                        .and_then(|files| files.get(ep_path))
                });

                if let Some(ep_bytes) = ep_code.filter(|_| m.kind != "wasm") {
                    let code = String::from_utf8_lossy(ep_bytes);
                    for (alias, input_ref) in &m.inputs {
                        if code_references_alias(&code, &m.kind, alias) {
                            let target_id = resolve_input_node(input_ref, &mut nodes_map);
                            edge_set.insert((
                                target_id,
                                t.fqn.clone(),
                                "input".to_string(),
                                Some(alias.clone()),
                            ));
                        }
                    }
                    for (dep_name, dep_target) in &output_name_to_target {
                        if dep_target != &t.fqn && code_references_alias(&code, &m.kind, dep_name)
                        {
                            edge_set.insert((
                                dep_target.clone(),
                                t.fqn.clone(),
                                "multi_output_dep".to_string(),
                                Some(dep_name.clone()),
                            ));
                        }
                    }
                } else {
                    let mut emitted_multi_dep = false;
                    for (alias, input_ref) in &m.inputs {
                        if let Some(dep_target) = output_name_to_target.get(alias) {
                            if dep_target != &t.fqn {
                                edge_set.insert((
                                    dep_target.clone(),
                                    t.fqn.clone(),
                                    "multi_output_dep".to_string(),
                                    Some(alias.clone()),
                                ));
                                emitted_multi_dep = true;
                            }
                        } else if cur_pos.is_none() || cur_pos == Some(0) {
                            let target_id = resolve_input_node(input_ref, &mut nodes_map);
                            edge_set.insert((
                                target_id,
                                t.fqn.clone(),
                                "input".to_string(),
                                Some(alias.clone()),
                            ));
                        }
                    }
                    if !emitted_multi_dep {
                        if let Some(pos) = cur_pos {
                            if pos > 0 {
                                let first_out = &m.outputs[0];
                                if first_out.target != t.fqn {
                                    edge_set.insert((
                                        first_out.target.clone(),
                                        t.fqn.clone(),
                                        "multi_output_dep".to_string(),
                                        Some(first_out.name.clone()),
                                    ));
                                }
                            }
                        }
                    }
                }
            } else {
                for (alias, input_ref) in &m.inputs {
                    let target_id = resolve_input_node(input_ref, &mut nodes_map);
                    edge_set.insert((
                        target_id,
                        t.fqn.clone(),
                        "input".to_string(),
                        Some(alias.clone()),
                    ));
                }
            }
        }

        for integ in integrations {
            let src_id = format!("integration:{}", integ.name);
            let bucket = extract_bucket(&integ.source_uri);
            nodes_map.insert(
                (integ.target_catalog_id.clone(), src_id.clone()),
                LineageNode {
                    id: src_id.clone(),
                    label: integ.name.clone(),
                    catalog_id: integ.target_catalog_id.clone(),
                    namespace: "integrations".into(),
                    kind: NodeKind::IntegrationSource,
                    held: false,
                    schedule: None,
                    code_version: None,
                    bucket,
                },
            );
            edge_set.insert((
                src_id,
                integ.target_table.clone(),
                "integration".to_string(),
                None,
            ));
        }

        for mig in migrations {
            if let Some(view_fqn) = &mig.compat_view {
                nodes_map
                    .entry((mig.catalog_id.clone(), view_fqn.clone()))
                    .or_insert_with(|| LineageNode {
                        id: view_fqn.clone(),
                        label: view_fqn.clone(),
                        catalog_id: mig.catalog_id.clone(),
                        namespace: view_fqn.split('.').next().unwrap_or("default").into(),
                        kind: NodeKind::View,
                        held: false,
                        schedule: None,
                        code_version: None,
                        bucket: None,
                    });
                edge_set.insert((
                    mig.v2_table.clone(),
                    view_fqn.clone(),
                    "compat_view".to_string(),
                    None,
                ));
            }
        }

        let edges = edge_set
            .into_iter()
            .map(|(from, to, edge_type, alias)| LineageEdge {
                from,
                to,
                edge_type,
                alias,
            })
            .collect();

        Self {
            nodes: nodes_map.into_values().collect(),
            edges,
        }
    }

    pub fn blast_radius(&self, root_fqn: &str) -> BlastRadiusReport {
        let node_map: BTreeMap<&str, &LineageNode> =
            self.nodes.iter().map(|n| (n.id.as_str(), n)).collect();
        let mut adj: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for e in &self.edges {
            adj.entry(e.from.as_str()).or_default().push(e.to.as_str());
        }

        let mut visited = BTreeSet::new();
        visited.insert(root_fqn.to_string());
        let mut queue = VecDeque::new();
        queue.push_back((root_fqn.to_string(), 0usize));

        let mut direct_dependents = Vec::new();
        let mut transitive_dependents = Vec::new();
        let mut affected_schemas = BTreeSet::new();
        let mut affected_catalogs = BTreeSet::new();
        let mut affected_views = Vec::new();
        let mut held_tables = Vec::new();
        let mut scheduled_pipelines_impacted = Vec::new();

        while let Some((cur, depth)) = queue.pop_front() {
            if let Some(children) = adj.get(cur.as_str()) {
                for &child in children {
                    if visited.insert(child.to_string()) {
                        let next_depth = depth + 1;
                        if next_depth == 1 {
                            direct_dependents.push(child.to_string());
                        }
                        let node = node_map.get(child);
                        let ns = node
                            .map(|n| n.namespace.clone())
                            .unwrap_or_else(|| child.split('.').next().unwrap_or("default").into());
                        let cat = node
                            .map(|n| n.catalog_id.clone())
                            .unwrap_or_else(|| "site-a".into());
                        let kind = node.map(|n| n.kind.clone()).unwrap_or(NodeKind::Table);
                        let held = node.map(|n| n.held).unwrap_or(false);
                        let schedule = node.and_then(|n| n.schedule.clone());

                        affected_schemas.insert(ns.clone());
                        affected_catalogs.insert(cat.clone());
                        if kind == NodeKind::View {
                            affected_views.push(child.to_string());
                        }
                        if held {
                            held_tables.push(child.to_string());
                        }
                        if schedule.is_some() {
                            scheduled_pipelines_impacted.push(child.to_string());
                        }

                        transitive_dependents.push(DependentHit {
                            id: child.to_string(),
                            depth: next_depth,
                            namespace: ns,
                            catalog_id: cat,
                            kind,
                            held,
                            schedule,
                        });
                        queue.push_back((child.to_string(), next_depth));
                    }
                }
            }
        }

        BlastRadiusReport {
            root_fqn: root_fqn.to_string(),
            direct_dependents,
            transitive_dependents,
            affected_schemas: affected_schemas.into_iter().collect(),
            affected_catalogs: affected_catalogs.into_iter().collect(),
            affected_views,
            held_tables,
            scheduled_pipelines_impacted,
        }
    }
}

fn code_references_alias(code: &str, kind: &str, alias: &str) -> bool {
    if kind == "sql" {
        let mut rest = code;
        while let Some(start) = rest.find("{{") {
            let after = &rest[start + 2..];
            if let Some(end) = after.find("}}") {
                if after[..end].trim() == alias {
                    return true;
                }
                rest = &after[end + 2..];
            } else {
                break;
            }
        }
        return false;
    }
    let bytes = code.as_bytes();
    let needle = alias.as_bytes();
    if needle.is_empty() {
        return false;
    }
    let is_ident_byte = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'-';
    let mut idx = 0;
    while let Some(found) = code[idx..].find(alias) {
        let abs = idx + found;
        let before_ok = abs == 0 || !is_ident_byte(bytes[abs - 1]);
        let after_idx = abs + needle.len();
        let after_ok = after_idx >= bytes.len() || !is_ident_byte(bytes[after_idx]);
        if before_ok && after_ok {
            return true;
        }
        idx = abs + 1;
    }
    false
}

fn extract_bucket(uri: &str) -> Option<String> {
    let (_, rest) = uri.split_once("://")?;
    let bucket = rest.split('/').next()?;
    if bucket.is_empty() {
        None
    } else {
        Some(bucket.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest_with_inputs(ver: &str, target: &str, inputs: &[(&str, &str)], sched: Option<&str>) -> Manifest {
        let mut inp = BTreeMap::new();
        for (k, v) in inputs {
            inp.insert((*k).to_string(), (*v).to_string());
        }
        Manifest {
            name: target.into(),
            version: ver.into(),
            kind: "sql".into(),
            target: Some(target.into()),
            entrypoint: Some("q.sql".into()),
            inputs: inp,
            outputs: vec![],
            runtime: None,
            protocol: "arrow".into(),
            output_schema: BTreeMap::new(),
            schedule: sched.map(str::to_string),
            gates: vec![],
            after: vec![],
            schema_contract: None,
            git: None,
            triggers: None,
            migration: None,
        }
    }

    #[test]
    fn cross_schema_and_cross_bucket_blast_radius() {
        let tables = vec![
            LineageTableInput {
                catalog_id: "site-a".into(),
                fqn: "raw.orders".into(),
                location: "s3://warehouse/raw/orders".into(),
                held: false,
                is_view: false,
                manifest: None,
            },
            LineageTableInput {
                catalog_id: "site-a".into(),
                fqn: "mart.clean_orders".into(),
                location: "s3://warehouse/mart/clean_orders".into(),
                held: false,
                is_view: false,
                manifest: Some(manifest_with_inputs("1.0", "mart.clean_orders", &[("orders", "raw.orders")], Some("*/15 * * * *"))),
            },
            LineageTableInput {
                catalog_id: "site-b".into(),
                fqn: "analytics.daily_revenue".into(),
                location: "s3://othersite/analytics/daily_revenue".into(),
                held: true,
                is_view: false,
                manifest: Some(manifest_with_inputs("2.0", "analytics.daily_revenue", &[("clean", "mart.clean_orders")], None)),
            },
        ];
        let migrations = vec![LineageMigrationInput {
            catalog_id: "site-b".into(),
            v1_table: "analytics.daily_revenue_v1".into(),
            v2_table: "analytics.daily_revenue".into(),
            compat_view: Some("analytics.daily_revenue_v1_view".into()),
        }];

        let graph = LineageGraph::build(&tables, &[], &migrations);
        let br = graph.blast_radius("raw.orders");
        assert_eq!(br.direct_dependents, vec!["mart.clean_orders"]);
        assert_eq!(br.transitive_dependents.len(), 3);
        assert!(br.affected_schemas.contains(&"mart".to_string()));
        assert!(br.affected_schemas.contains(&"analytics".to_string()));
        assert!(br.affected_catalogs.contains(&"site-b".to_string()));
        assert_eq!(br.affected_views, vec!["analytics.daily_revenue_v1_view"]);
        assert_eq!(br.held_tables, vec!["analytics.daily_revenue"]);
        assert_eq!(br.scheduled_pipelines_impacted, vec!["mart.clean_orders"]);
    }

    #[test]
    fn identical_fqns_across_catalogs_do_not_collide() {
        let tables = vec![
            LineageTableInput {
                catalog_id: "site-a".into(),
                fqn: "iot.anomalies".into(),
                location: "s3://warehouse/iot/anomalies".into(),
                held: true,
                is_view: false,
                manifest: None,
            },
            LineageTableInput {
                catalog_id: "site-b".into(),
                fqn: "iot.anomalies".into(),
                location: "s3://othersite/iot/anomalies".into(),
                held: false,
                is_view: false,
                manifest: None,
            },
        ];

        let graph = LineageGraph::build(&tables, &[], &[]);
        assert_eq!(graph.nodes.len(), 2);
        let site_a = graph.nodes.iter().find(|n| n.catalog_id == "site-a").unwrap();
        let site_b = graph.nodes.iter().find(|n| n.catalog_id == "site-b").unwrap();
        assert_eq!(site_a.id, "iot.anomalies");
        assert!(site_a.held);
        assert_eq!(site_b.id, "iot.anomalies");
        assert!(!site_b.held);
    }

    #[test]
    fn multi_output_shop_mart_emits_multi_output_dep_edges() {
        use iceage_core::bundle::OutputSpec;

        let shop_manifest = Manifest {
            name: "shop_mart".into(),
            version: "1.0.0".into(),
            kind: "sql".into(),
            target: None,
            entrypoint: None,
            inputs: BTreeMap::from([("orders".to_string(), "raw.orders".to_string())]),
            outputs: vec![
                OutputSpec {
                    name: "clean_orders".into(),
                    target: "mart.clean_orders".into(),
                    entrypoint: "clean_orders.sql".into(),
                    gates: vec![],
                },
                OutputSpec {
                    name: "daily_revenue".into(),
                    target: "mart.daily_revenue".into(),
                    entrypoint: "daily_revenue.sql".into(),
                    gates: vec![],
                },
                OutputSpec {
                    name: "order_sizes".into(),
                    target: "mart.order_sizes".into(),
                    entrypoint: "order_sizes.sql".into(),
                    gates: vec![],
                },
            ],
            runtime: None,
            protocol: "arrow".into(),
            output_schema: BTreeMap::new(),
            schedule: None,
            gates: vec![],
            after: vec![],
            schema_contract: None,
            git: None,
            triggers: None,
            migration: None,
        };

        let tables = vec![
            LineageTableInput {
                catalog_id: "site-a".into(),
                fqn: "raw.orders".into(),
                location: "s3://warehouse/raw/orders".into(),
                held: false,
                is_view: false,
                manifest: None,
            },
            LineageTableInput {
                catalog_id: "site-a".into(),
                fqn: "mart.clean_orders".into(),
                location: "s3://warehouse/mart/clean_orders".into(),
                held: false,
                is_view: false,
                manifest: Some(shop_manifest.clone()),
            },
            LineageTableInput {
                catalog_id: "site-a".into(),
                fqn: "mart.daily_revenue".into(),
                location: "s3://warehouse/mart/daily_revenue".into(),
                held: false,
                is_view: false,
                manifest: Some(shop_manifest.clone()),
            },
            LineageTableInput {
                catalog_id: "site-a".into(),
                fqn: "mart.order_sizes".into(),
                location: "s3://warehouse/mart/order_sizes".into(),
                held: false,
                is_view: false,
                manifest: Some(shop_manifest),
            },
        ];

        // 1) With source SQL files inspected
        let sql_files = BTreeMap::from([
            (
                "clean_orders.sql".to_string(),
                b"SELECT order_id, day, amount FROM {{orders}}".to_vec(),
            ),
            (
                "daily_revenue.sql".to_string(),
                b"SELECT day, SUM(amount) FROM {{clean_orders}} GROUP BY day".to_vec(),
            ),
            (
                "order_sizes.sql".to_string(),
                b"SELECT amount FROM {{clean_orders}}".to_vec(),
            ),
        ]);
        let bundle_files = BTreeMap::from([
            (("site-a".into(), "mart.clean_orders".into()), sql_files.clone()),
            (("site-a".into(), "mart.daily_revenue".into()), sql_files.clone()),
            (("site-a".into(), "mart.order_sizes".into()), sql_files),
        ]);
        let graph = LineageGraph::build_with_sources(&tables, &[], &[], &bundle_files);
        assert!(graph.edges.contains(&LineageEdge {
            from: "raw.orders".into(),
            to: "mart.clean_orders".into(),
            edge_type: "input".into(),
            alias: Some("orders".into()),
        }));
        assert!(graph.edges.contains(&LineageEdge {
            from: "mart.clean_orders".into(),
            to: "mart.daily_revenue".into(),
            edge_type: "multi_output_dep".into(),
            alias: Some("clean_orders".into()),
        }));
        assert!(graph.edges.contains(&LineageEdge {
            from: "mart.clean_orders".into(),
            to: "mart.order_sizes".into(),
            edge_type: "multi_output_dep".into(),
            alias: Some("clean_orders".into()),
        }));
        assert!(!graph
            .edges
            .iter()
            .any(|e| e.from == "raw.orders" && e.to == "mart.daily_revenue"));

        let br = graph.blast_radius("raw.orders");
        assert_eq!(br.direct_dependents, vec!["mart.clean_orders"]);
        assert_eq!(br.transitive_dependents.len(), 3);

        // 2) Manifest-only fallback (when source files are not provided)
        let fallback_graph = LineageGraph::build(&tables, &[], &[]);
        assert!(fallback_graph.edges.iter().any(|e| {
            e.from == "mart.clean_orders"
                && e.to == "mart.daily_revenue"
                && e.edge_type == "multi_output_dep"
        }));
    }
}
