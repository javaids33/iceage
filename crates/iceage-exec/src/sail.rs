use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::Cursor;
use std::time::Duration;

use arrow::array::{
    Array, BinaryArray, BooleanArray, Date32Array, Date64Array, Decimal128Array, Float32Array,
    Float64Array, Int16Array, Int32Array, Int64Array, Int8Array, LargeBinaryArray,
    LargeStringArray, StringArray, TimestampMicrosecondArray, TimestampMillisecondArray,
    TimestampNanosecondArray, TimestampSecondArray, UInt16Array, UInt32Array, UInt64Array,
    UInt8Array,
};
use arrow::datatypes::{DataType, SchemaRef};
use arrow::record_batch::RecordBatch;
use arrow_ipc::reader::StreamReader;
use arrow_ipc::writer::StreamWriter;
use chrono::{DateTime, NaiveDate};
use regex::Regex;
use serde::{Deserialize, Serialize};
use tonic::transport::{Channel, Endpoint};
use url::Url;
use uuid::Uuid;

use iceage_core::security::{validate_alias, validate_identifier};
use iceage_core::{IceAgeError, Result};
use iceage_storage::iceberg::{
    count_live_rows, live_record_count, scan_table, snapshot_has_delete_files,
    summary_has_no_delete_files, write_arrow_snapshot, IcebergRestClient, Snapshot, TableMetadata,
};
use iceage_storage::routes::StorageRouter;

/// Minimal vendored Spark Connect 4.1.4 / LakeSail 0.8.0 protobuf definitions.
/// Field numbers match `spark/connect/{base,relations,commands,expressions}.proto`
/// without requiring `protoc` on the build host.
pub mod proto {
    use std::collections::BTreeMap;

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct UserContext {
        #[prost(string, tag = "1")]
        pub user_id: String,
        #[prost(string, tag = "2")]
        pub user_name: String,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct Plan {
        #[prost(oneof = "plan::OpType", tags = "1, 2")]
        pub op_type: Option<plan::OpType>,
    }

    pub mod plan {
        #[derive(Clone, PartialEq, prost::Oneof)]
        pub enum OpType {
            #[prost(message, tag = "1")]
            Root(super::Relation),
            #[prost(message, tag = "2")]
            Command(super::Command),
        }
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct Relation {
        #[prost(oneof = "relation::RelType", tags = "10, 11")]
        pub rel_type: Option<relation::RelType>,
    }

    pub mod relation {
        #[derive(Clone, PartialEq, prost::Oneof)]
        pub enum RelType {
            #[prost(message, tag = "10")]
            Sql(super::Sql),
            #[prost(message, tag = "11")]
            LocalRelation(super::LocalRelation),
        }
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct Sql {
        #[prost(string, tag = "1")]
        pub query: String,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct LocalRelation {
        #[prost(bytes = "vec", optional, tag = "1")]
        pub data: Option<Vec<u8>>,
        #[prost(string, optional, tag = "2")]
        pub schema: Option<String>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct Command {
        #[prost(oneof = "command::CommandType", tags = "4, 5")]
        pub command_type: Option<command::CommandType>,
    }

    pub mod command {
        #[derive(Clone, PartialEq, prost::Oneof)]
        pub enum CommandType {
            #[prost(message, tag = "4")]
            WriteOperationV2(super::WriteOperationV2),
            #[prost(message, tag = "5")]
            SqlCommand(super::SqlCommand),
        }
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct SqlCommand {
        #[prost(string, tag = "1")]
        pub sql: String,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct WriteOperationV2 {
        #[prost(message, optional, tag = "1")]
        pub input: Option<Relation>,
        #[prost(string, tag = "2")]
        pub table_name: String,
        #[prost(string, optional, tag = "3")]
        pub provider: Option<String>,
        #[prost(btree_map = "string, string", tag = "5")]
        pub options: BTreeMap<String, String>,
        #[prost(btree_map = "string, string", tag = "6")]
        pub table_properties: BTreeMap<String, String>,
        #[prost(enumeration = "WriteMode", tag = "7")]
        pub mode: i32,
        #[prost(message, optional, tag = "8")]
        pub overwrite_condition: Option<Expression>,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, prost::Enumeration)]
    #[repr(i32)]
    pub enum WriteMode {
        Unspecified = 0,
        Create = 1,
        Overwrite = 2,
        OverwritePartitions = 3,
        Append = 4,
        Replace = 5,
        CreateOrReplace = 6,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct Expression {
        #[prost(oneof = "expression::ExprType", tags = "1")]
        pub expr_type: Option<expression::ExprType>,
    }

    pub mod expression {
        #[derive(Clone, PartialEq, prost::Oneof)]
        pub enum ExprType {
            #[prost(message, tag = "1")]
            Literal(super::Literal),
        }
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct Literal {
        #[prost(oneof = "literal::LiteralType", tags = "3")]
        pub literal_type: Option<literal::LiteralType>,
    }

    pub mod literal {
        #[derive(Clone, PartialEq, prost::Oneof)]
        pub enum LiteralType {
            #[prost(bool, tag = "3")]
            Boolean(bool),
        }
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct ExecutePlanRequest {
        #[prost(string, tag = "1")]
        pub session_id: String,
        #[prost(message, optional, tag = "2")]
        pub user_context: Option<UserContext>,
        #[prost(message, optional, tag = "3")]
        pub plan: Option<Plan>,
        #[prost(string, optional, tag = "4")]
        pub client_type: Option<String>,
        #[prost(string, optional, tag = "6")]
        pub operation_id: Option<String>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct ArrowBatch {
        #[prost(int64, tag = "1")]
        pub row_count: i64,
        #[prost(bytes = "vec", tag = "2")]
        pub data: Vec<u8>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct SqlCommandResult {
        #[prost(message, optional, tag = "1")]
        pub relation: Option<Relation>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct ResultComplete {}

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct ExecutePlanResponse {
        #[prost(string, tag = "1")]
        pub session_id: String,
        #[prost(message, optional, tag = "2")]
        pub arrow_batch: Option<ArrowBatch>,
        #[prost(message, optional, tag = "5")]
        pub sql_command_result: Option<SqlCommandResult>,
        #[prost(string, tag = "12")]
        pub operation_id: String,
        #[prost(string, tag = "13")]
        pub response_id: String,
        #[prost(message, optional, tag = "14")]
        pub result_complete: Option<ResultComplete>,
        #[prost(string, tag = "15")]
        pub server_side_session_id: String,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct ReleaseSessionRequest {
        #[prost(string, tag = "1")]
        pub session_id: String,
        #[prost(message, optional, tag = "2")]
        pub user_context: Option<UserContext>,
        #[prost(string, optional, tag = "3")]
        pub client_type: Option<String>,
        #[prost(bool, tag = "4")]
        pub allow_reconnect: bool,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct ReleaseSessionResponse {
        #[prost(string, tag = "1")]
        pub session_id: String,
        #[prost(string, tag = "2")]
        pub server_side_session_id: String,
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DiffPreview {
    pub symmetric_diff_count: i64,
    pub left_only_count: i64,
    pub right_only_count: i64,
    pub added_sample: Vec<serde_json::Map<String, serde_json::Value>>,
    pub removed_sample: Vec<serde_json::Map<String, serde_json::Value>>,
}

#[derive(Debug, Clone)]
pub struct SailClient {
    remote_uri: String,
    endpoint_uri: String,
    channel: Channel,
    session_id: String,
    user_id: String,
}

impl SailClient {
    pub async fn connect(remote_uri: &str) -> Result<Self> {
        let endpoint_uri = spark_connect_uri_to_http(remote_uri)?;
        let ep = Endpoint::from_shared(endpoint_uri.clone())
            .map_err(|e| {
                IceAgeError::Execution(format!("invalid Sail endpoint {endpoint_uri:?}: {e}"))
            })?
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(120));
        let channel = ep.connect().await.map_err(|e| {
            IceAgeError::Execution(format!(
                "failed to connect to LakeSail at {remote_uri}: {e}"
            ))
        })?;
        Ok(Self {
            remote_uri: remote_uri.to_string(),
            endpoint_uri,
            channel,
            session_id: Uuid::new_v4().to_string(),
            user_id: "iceage".to_string(),
        })
    }

    pub fn connect_lazy(remote_uri: &str) -> Result<Self> {
        let endpoint_uri = spark_connect_uri_to_http(remote_uri)?;
        let ep = Endpoint::from_shared(endpoint_uri.clone())
            .map_err(|e| {
                IceAgeError::Execution(format!("invalid Sail endpoint {endpoint_uri:?}: {e}"))
            })?
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(120));
        let channel = ep.connect_lazy();
        Ok(Self {
            remote_uri: remote_uri.to_string(),
            endpoint_uri,
            channel,
            session_id: Uuid::new_v4().to_string(),
            user_id: "iceage".to_string(),
        })
    }

    pub fn remote_uri(&self) -> &str {
        &self.remote_uri
    }

    pub fn endpoint_uri(&self) -> &str {
        &self.endpoint_uri
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    async fn execute_plan(
        &self,
        plan: proto::Plan,
    ) -> Result<(Vec<RecordBatch>, Option<proto::Relation>)> {
        let mut grpc = tonic::client::Grpc::new(self.channel.clone());
        grpc.ready().await.map_err(|e| {
            IceAgeError::Execution(format!(
                "LakeSail gRPC channel not ready ({}): {e}",
                self.remote_uri
            ))
        })?;

        let req = proto::ExecutePlanRequest {
            session_id: self.session_id.clone(),
            user_context: Some(proto::UserContext {
                user_id: self.user_id.clone(),
                user_name: self.user_id.clone(),
            }),
            plan: Some(plan),
            client_type: Some("iceage-rust".to_string()),
            operation_id: Some(Uuid::new_v4().to_string()),
        };

        let path = tonic::codegen::http::uri::PathAndQuery::from_static(
            "/spark.connect.SparkConnectService/ExecutePlan",
        );
        let codec = tonic::codec::ProstCodec::<
            proto::ExecutePlanRequest,
            proto::ExecutePlanResponse,
        >::default();

        let resp = grpc
            .server_streaming(tonic::Request::new(req), path, codec)
            .await
            .map_err(|status| {
                IceAgeError::Execution(format!(
                    "LakeSail ExecutePlan failed ({}): {}",
                    status.code(),
                    status.message()
                ))
            })?;

        let mut stream = resp.into_inner();
        let mut batches = Vec::new();
        let mut cmd_relation = None;

        while let Some(msg) = stream.message().await.map_err(|status| {
            IceAgeError::Execution(format!(
                "LakeSail ExecutePlan stream error ({}): {}",
                status.code(),
                status.message()
            ))
        })? {
            if let Some(ab) = msg.arrow_batch {
                if !ab.data.is_empty() {
                    let reader =
                        StreamReader::try_new(Cursor::new(ab.data), None).map_err(|e| {
                            IceAgeError::Execution(format!("LakeSail Arrow IPC decode error: {e}"))
                        })?;
                    for batch_res in reader {
                        let batch = batch_res.map_err(|e| {
                            IceAgeError::Execution(format!("LakeSail Arrow batch error: {e}"))
                        })?;
                        batches.push(batch);
                    }
                }
            }
            if let Some(sql_res) = msg.sql_command_result {
                if sql_res.relation.is_some() {
                    cmd_relation = sql_res.relation;
                }
            }
        }

        Ok((batches, cmd_relation))
    }

    pub async fn release_session(&self) -> Result<()> {
        let mut grpc = tonic::client::Grpc::new(self.channel.clone());
        grpc.ready()
            .await
            .map_err(|e| IceAgeError::Execution(format!("LakeSail gRPC channel not ready: {e}")))?;

        let req = proto::ReleaseSessionRequest {
            session_id: self.session_id.clone(),
            user_context: Some(proto::UserContext {
                user_id: self.user_id.clone(),
                user_name: self.user_id.clone(),
            }),
            client_type: Some("iceage-rust".to_string()),
            allow_reconnect: false,
        };
        let path = tonic::codegen::http::uri::PathAndQuery::from_static(
            "/spark.connect.SparkConnectService/ReleaseSession",
        );
        let codec = tonic::codec::ProstCodec::<
            proto::ReleaseSessionRequest,
            proto::ReleaseSessionResponse,
        >::default();

        grpc.unary(tonic::Request::new(req), path, codec)
            .await
            .map_err(|status| {
                IceAgeError::Execution(format!(
                    "LakeSail ReleaseSession failed ({}): {}",
                    status.code(),
                    status.message()
                ))
            })?;
        Ok(())
    }

    pub async fn sql_query(&self, sql: &str) -> Result<Vec<RecordBatch>> {
        let plan = proto::Plan {
            op_type: Some(proto::plan::OpType::Root(proto::Relation {
                rel_type: Some(proto::relation::RelType::Sql(proto::Sql {
                    query: sql.to_string(),
                })),
            })),
        };
        let (batches, _) = self.execute_plan(plan).await?;
        Ok(batches)
    }

    pub async fn sql_exec(&self, sql: &str) -> Result<Vec<RecordBatch>> {
        let plan = proto::Plan {
            op_type: Some(proto::plan::OpType::Command(proto::Command {
                command_type: Some(proto::command::CommandType::SqlCommand(proto::SqlCommand {
                    sql: sql.to_string(),
                })),
            })),
        };
        let (mut batches, rel_opt) = self.execute_plan(plan).await?;
        if let Some(rel) = rel_opt {
            let follow_plan = proto::Plan {
                op_type: Some(proto::plan::OpType::Root(rel)),
            };
            let (follow_batches, _) = self.execute_plan(follow_plan).await?;
            batches.extend(follow_batches);
        }
        Ok(batches)
    }

    pub async fn sail_jobs_count(&self) -> Result<i64> {
        let batches = self
            .sql_query("SELECT COUNT(*) AS n FROM system.execution.jobs")
            .await?;
        extract_scalar_i64(&batches)
    }

    pub async fn ensure_table_from_schema(
        &self,
        rest: &IcebergRestClient,
        target: &str,
        schema: &arrow::datatypes::Schema,
    ) -> Result<()> {
        validate_identifier(target, true)?;
        match rest.load_table_fqn(target).await {
            Ok(_) => Ok(()),
            Err(IceAgeError::NotFound(_)) => {
                rest.create_table_from_arrow(target, schema, BTreeMap::new())
                    .await?;
                Ok(())
            }
            Err(e) => Err(e),
        }
    }

    pub async fn write_arrow_to_branch(
        &self,
        target: &str,
        branch: Option<&str>,
        batches: &[RecordBatch],
        snapshot_props: BTreeMap<String, String>,
        append: bool,
    ) -> Result<()> {
        validate_identifier(target, true)?;
        let table_name = if let Some(b) = branch {
            validate_identifier(b, false)?;
            format!("{target}.branch_{b}")
        } else {
            target.to_string()
        };

        let ipc_bytes = encode_arrow_ipc_stream(batches)?;
        let mut options = BTreeMap::new();
        for (k, v) in snapshot_props {
            options.insert(format!("snapshot-property.{k}"), v);
        }

        let (mode, overwrite_condition) = if append {
            (proto::WriteMode::Append as i32, None)
        } else {
            (
                proto::WriteMode::Overwrite as i32,
                Some(proto::Expression {
                    expr_type: Some(proto::expression::ExprType::Literal(proto::Literal {
                        literal_type: Some(proto::literal::LiteralType::Boolean(true)),
                    })),
                }),
            )
        };

        let plan = proto::Plan {
            op_type: Some(proto::plan::OpType::Command(proto::Command {
                command_type: Some(proto::command::CommandType::WriteOperationV2(
                    proto::WriteOperationV2 {
                        input: Some(proto::Relation {
                            rel_type: Some(proto::relation::RelType::LocalRelation(
                                proto::LocalRelation {
                                    data: Some(ipc_bytes),
                                    schema: None,
                                },
                            )),
                        }),
                        table_name,
                        provider: Some("iceberg".to_string()),
                        options,
                        table_properties: BTreeMap::new(),
                        mode,
                        overwrite_condition,
                    },
                )),
            })),
        };
        let _ = self.execute_plan(plan).await?;
        Ok(())
    }

    pub async fn create_branch(&self, target: &str, branch: &str) -> Result<()> {
        validate_identifier(target, true)?;
        validate_identifier(branch, false)?;
        self.sql_exec(&format!("ALTER TABLE {target} CREATE BRANCH {branch}"))
            .await?;
        Ok(())
    }

    pub async fn fast_forward_branch(&self, target: &str, branch: &str) -> Result<()> {
        validate_identifier(target, true)?;
        validate_identifier(branch, false)?;
        self.sql_exec(&format!(
            "CALL lake.system.fast_forward('{target}', 'main', '{branch}')"
        ))
        .await?;
        Ok(())
    }

    pub async fn drop_branch(&self, target: &str, branch: &str) -> Result<()> {
        validate_identifier(target, true)?;
        iceage_storage::iceberg::refuse_protected_ref_name(branch)?;
        self.sql_exec(&format!("ALTER TABLE {target} DROP BRANCH {branch}"))
            .await?;
        Ok(())
    }

    pub async fn rollback_to_snapshot(&self, target: &str, snapshot_id: i64) -> Result<()> {
        validate_identifier(target, true)?;
        self.sql_exec(&format!(
            "CALL lake.system.rollback_to_snapshot('{target}', {snapshot_id})"
        ))
        .await?;
        Ok(())
    }

    pub async fn except_all_diff_count(&self, left_sql: &str, right_sql: &str) -> Result<i64> {
        let query = format!(
            "SELECT COUNT(*) AS n FROM ((({left_sql}) EXCEPT ALL ({right_sql})) UNION ALL (({right_sql}) EXCEPT ALL ({left_sql})))"
        );
        let batches = self.sql_query(&query).await?;
        extract_scalar_i64(&batches)
    }

    pub async fn sample_diff_rows(
        &self,
        left_sql: &str,
        right_sql: &str,
        limit: usize,
    ) -> Result<DiffPreview> {
        let left_only_batches = self
            .sql_query(&format!(
                "SELECT COUNT(*) AS n FROM (({left_sql}) EXCEPT ALL ({right_sql}))"
            ))
            .await?;
        let right_only_batches = self
            .sql_query(&format!(
                "SELECT COUNT(*) AS n FROM (({right_sql}) EXCEPT ALL ({left_sql}))"
            ))
            .await?;
        let left_only_count = extract_scalar_i64(&left_only_batches)?;
        let right_only_count = extract_scalar_i64(&right_only_batches)?;

        let added_batches = if left_only_count > 0 && limit > 0 {
            self.sql_query(&format!(
                "SELECT * FROM (({left_sql}) EXCEPT ALL ({right_sql})) LIMIT {limit}"
            ))
            .await?
        } else {
            Vec::new()
        };
        let removed_batches = if right_only_count > 0 && limit > 0 {
            self.sql_query(&format!(
                "SELECT * FROM (({right_sql}) EXCEPT ALL ({left_sql})) LIMIT {limit}"
            ))
            .await?
        } else {
            Vec::new()
        };

        Ok(DiffPreview {
            symmetric_diff_count: left_only_count + right_only_count,
            left_only_count,
            right_only_count,
            added_sample: batches_to_json_rows(&added_batches, limit),
            removed_sample: batches_to_json_rows(&removed_batches, limit),
        })
    }

    pub async fn check_gates(
        &self,
        table_or_branch_ref: &str,
        gates: &[serde_json::Value],
    ) -> Result<Vec<String>> {
        validate_table_or_branch_ref(table_or_branch_ref)?;
        let mut failures = Vec::new();
        for gate in gates {
            let check = gate
                .get("check")
                .and_then(|v| v.as_str())
                .ok_or_else(|| IceAgeError::InvalidInput("gate missing 'check' field".into()))?;
            let col = gate.get("column").and_then(|v| v.as_str());
            match check {
                "min_rows" => {
                    let val = gate.get("value").and_then(|v| v.as_i64()).ok_or_else(|| {
                        IceAgeError::InvalidInput("min_rows gate missing integer 'value'".into())
                    })?;
                    let sql = format!("SELECT COUNT(*) >= {val} AS ok FROM {table_or_branch_ref}");
                    let batches = self.sql_query(&sql).await?;
                    if !extract_scalar_bool(&batches)? {
                        failures.push(format!("min_rows({val})"));
                    }
                }
                "unique" => {
                    let c = col.ok_or_else(|| {
                        IceAgeError::InvalidInput("unique gate missing 'column'".into())
                    })?;
                    validate_identifier(c, false)?;
                    let sql = format!(
                        "SELECT COUNT(DISTINCT `{c}`) = COUNT(`{c}`) AS ok FROM {table_or_branch_ref}"
                    );
                    let batches = self.sql_query(&sql).await?;
                    if !extract_scalar_bool(&batches)? {
                        failures.push(format!("unique({c})"));
                    }
                }
                "not_null" => {
                    let c = col.ok_or_else(|| {
                        IceAgeError::InvalidInput("not_null gate missing 'column'".into())
                    })?;
                    validate_identifier(c, false)?;
                    let sql =
                        format!("SELECT COUNT(`{c}`) = COUNT(*) AS ok FROM {table_or_branch_ref}");
                    let batches = self.sql_query(&sql).await?;
                    if !extract_scalar_bool(&batches)? {
                        failures.push(format!("not_null({c})"));
                    }
                }
                "max_null_percent" => {
                    let c = col.ok_or_else(|| {
                        IceAgeError::InvalidInput("max_null_percent gate missing 'column'".into())
                    })?;
                    validate_identifier(c, false)?;
                    let max_pct = gate
                        .get("max_percent")
                        .or_else(|| gate.get("value"))
                        .and_then(|v| v.as_f64())
                        .ok_or_else(|| {
                            IceAgeError::InvalidInput(
                                "max_null_percent gate missing 'max_percent'".into(),
                            )
                        })?;
                    let sql = format!(
                        "SELECT CASE WHEN COUNT(*) = 0 THEN true ELSE ((COUNT(*) - COUNT(`{c}`)) * 100.0 / COUNT(*)) <= {max_pct} END AS ok FROM {table_or_branch_ref}"
                    );
                    let batches = self.sql_query(&sql).await?;
                    if !extract_scalar_bool(&batches)? {
                        failures.push(format!("max_null_percent({c}<={max_pct}%)"));
                    }
                }
                "sql_assert" => {
                    let raw_sql = gate.get("sql").and_then(|v| v.as_str()).ok_or_else(|| {
                        IceAgeError::InvalidInput("sql_assert gate missing 'sql'".into())
                    })?;
                    let rendered = raw_sql.replace("{{table}}", table_or_branch_ref);
                    if has_unquoted_semicolon(&rendered) {
                        return Err(IceAgeError::Security(
                            "unquoted ';' (multi-statement SQL) is not allowed in sql_assert gates"
                                .into(),
                        ));
                    }
                    let trimmed = rendered.trim();
                    let query = if trimmed.to_ascii_uppercase().starts_with("SELECT ") {
                        format!("SELECT * FROM ({trimmed}) AS gate_q")
                    } else {
                        format!("SELECT ({trimmed}) AS ok FROM {table_or_branch_ref}")
                    };
                    let batches = self.sql_query(&query).await?;
                    if !extract_scalar_bool(&batches)? {
                        failures.push(format!("sql_assert({raw_sql})"));
                    }
                }
                "plugin" => {
                    // Plugin gates are handled by CI/CD or caller with PluginExecutor.
                    return Err(IceAgeError::Plugin(
                        "plugin gate requires PluginExecutor".into(),
                    ));
                }
                other => {
                    return Err(IceAgeError::InvalidInput(format!("unknown gate {other:?}")));
                }
            }
        }
        Ok(failures)
    }
}

/// Convert `sc://host:port` (or `sc+tls://`) to `http://host:port` (or `https://`).
pub fn spark_connect_uri_to_http(uri: &str) -> Result<String> {
    let trimmed = uri.trim();
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        let parsed = Url::parse(trimmed)
            .map_err(|e| IceAgeError::InvalidInput(format!("invalid Sail URL {uri:?}: {e}")))?;
        return Ok(parsed.to_string().trim_end_matches('/').to_string());
    }
    let replaced = if let Some(rest) = trimmed.strip_prefix("sc+tls://") {
        format!("https://{rest}")
    } else if let Some(rest) = trimmed.strip_prefix("sc://") {
        format!("http://{rest}")
    } else {
        return Err(IceAgeError::InvalidInput(format!(
            "unsupported Sail URI scheme (expected sc://): {uri:?}"
        )));
    };
    let parsed = Url::parse(&replaced)
        .map_err(|e| IceAgeError::InvalidInput(format!("invalid Sail URL {uri:?}: {e}")))?;
    let host = parsed
        .host_str()
        .ok_or_else(|| IceAgeError::InvalidInput(format!("Sail URL missing host: {uri:?}")))?;
    let port = parsed.port().unwrap_or(15002);
    Ok(format!("{}://{}:{}", parsed.scheme(), host, port))
}

/// Validate `ns.table` or `ns.table.branch_<name>` Spark Connect Iceberg table reference.
pub fn validate_table_or_branch_ref(ref_str: &str) -> Result<&str> {
    if let Some((base, snap)) = ref_str.split_once(" VERSION AS OF ") {
        validate_identifier(base, true)?;
        if snap.is_empty() || !snap.chars().all(|c| c.is_ascii_digit()) {
            return Err(IceAgeError::InvalidInput(format!(
                "invalid snapshot reference {ref_str:?}"
            )));
        }
        return Ok(ref_str);
    }
    if let Some((base, branch_part)) = ref_str.rsplit_once(".branch_") {
        validate_identifier(base, true)?;
        validate_identifier(branch_part, false)?;
        Ok(ref_str)
    } else {
        validate_identifier(ref_str, true)
    }
}

/// Render a SQL transform template replacing `{{alias}}` with `<validated_table> VERSION AS OF <i64>`
/// and wrapping in `SELECT * FROM (...) AS transform` so only a SELECT parses.
pub fn render_bound_sql(
    query: &str,
    inputs: &BTreeMap<String, String>,
    pins: &BTreeMap<String, i64>,
) -> Result<String> {
    let re = Regex::new(r"\{\{([^}]*)\}\}").expect("valid placeholder regex");
    let mut out = String::with_capacity(query.len() + 64);
    let mut last_end = 0;

    for cap in re.captures_iter(query) {
        let m = cap.get(0).unwrap();
        out.push_str(&query[last_end..m.start()]);
        let raw_alias = cap.get(1).unwrap().as_str().trim();
        validate_alias(raw_alias)?;
        let table = inputs.get(raw_alias).ok_or_else(|| {
            IceAgeError::InvalidInput(format!("unknown input alias {{{{{raw_alias}}}}}",))
        })?;
        validate_identifier(table, true)?;
        let pin = pins.get(raw_alias).ok_or_else(|| {
            IceAgeError::InvalidInput(format!("missing snapshot pin for alias {raw_alias:?}"))
        })?;
        out.push_str(&format!("{table} VERSION AS OF {pin}"));
        last_end = m.end();
    }
    out.push_str(&query[last_end..]);

    if out.contains("{{") || out.contains("}}") {
        return Err(IceAgeError::Security(
            "malformed template placeholder in SQL query".into(),
        ));
    }

    if has_unquoted_semicolon(&out) {
        return Err(IceAgeError::Security(
            "unquoted ';' (multi-statement SQL) is not allowed in SQL transforms".into(),
        ));
    }

    Ok(format!("SELECT * FROM (\n{out}\n) AS transform"))
}

fn has_unquoted_semicolon(sql: &str) -> bool {
    let bytes = sql.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\'' => {
                i += 1;
                while i < bytes.len() {
                    if bytes[i] == b'\\' && i + 1 < bytes.len() {
                        i += 2;
                    } else if bytes[i] == b'\'' {
                        if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                            i += 2;
                        } else {
                            i += 1;
                            break;
                        }
                    } else {
                        i += 1;
                    }
                }
            }
            b'"' => {
                i += 1;
                while i < bytes.len() {
                    if bytes[i] == b'\\' && i + 1 < bytes.len() {
                        i += 2;
                    } else if bytes[i] == b'"' {
                        if i + 1 < bytes.len() && bytes[i + 1] == b'"' {
                            i += 2;
                        } else {
                            i += 1;
                            break;
                        }
                    } else {
                        i += 1;
                    }
                }
            }
            b'`' => {
                i += 1;
                while i < bytes.len() {
                    if bytes[i] == b'`' {
                        if i + 1 < bytes.len() && bytes[i + 1] == b'`' {
                            i += 2;
                        } else {
                            i += 1;
                            break;
                        }
                    } else {
                        i += 1;
                    }
                }
            }
            b'-' if i + 1 < bytes.len() && bytes[i + 1] == b'-' => {
                i += 2;
                // Spark's SIMPLE_COMMENT stops at `\r` as well as `\n`.
                while i < bytes.len() && bytes[i] != b'\n' && bytes[i] != b'\r' {
                    i += 1;
                }
            }
            b'/' if i + 1 < bytes.len() && bytes[i + 1] == b'*' => {
                // Spark bracketed comments nest.
                i += 2;
                let mut depth = 1usize;
                while i < bytes.len() && depth > 0 {
                    if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
                        depth += 1;
                        i += 2;
                    } else if i + 1 < bytes.len() && bytes[i] == b'*' && bytes[i + 1] == b'/' {
                        depth -= 1;
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
            }
            b';' => return true,
            _ => {
                i += 1;
            }
        }
    }
    false
}

/// Evaluate quality gates directly on in-memory Arrow `RecordBatch`es (non-Sail fallback).
/// Returns `SailNotConfigured` for `sql_assert` when Sail is absent.
pub fn check_gates_arrow(
    batches: &[RecordBatch],
    gates: &[serde_json::Value],
    catalog_id: &str,
) -> Result<Vec<String>> {
    let total_rows: usize = batches.iter().map(|b| b.num_rows()).sum();
    let mut failures = Vec::new();

    for gate in gates {
        let check = gate
            .get("check")
            .and_then(|v| v.as_str())
            .ok_or_else(|| IceAgeError::InvalidInput("gate missing 'check'".into()))?;
        let col_name = gate.get("column").and_then(|v| v.as_str());

        match check {
            "min_rows" => {
                let min_val = gate.get("value").and_then(|v| v.as_u64()).ok_or_else(|| {
                    IceAgeError::InvalidInput("min_rows missing integer 'value'".into())
                })?;
                if (total_rows as u64) < min_val {
                    failures.push(format!("min_rows({min_val})"));
                }
            }
            "not_null" => {
                let c = col_name
                    .ok_or_else(|| IceAgeError::InvalidInput("not_null missing 'column'".into()))?;
                validate_identifier(c, false)?;
                let mut found_col = false;
                let mut null_count = 0usize;
                for b in batches {
                    if let Ok(idx) = b.schema().index_of(c) {
                        found_col = true;
                        null_count += b.column(idx).null_count();
                    }
                }
                if !found_col && total_rows > 0 {
                    return Err(IceAgeError::InvalidInput(format!(
                        "column {c:?} not found in output"
                    )));
                }
                if null_count > 0 {
                    failures.push(format!("not_null({c})"));
                }
            }
            "unique" => {
                let c = col_name
                    .ok_or_else(|| IceAgeError::InvalidInput("unique missing 'column'".into()))?;
                validate_identifier(c, false)?;
                let mut seen: HashSet<CanonicalCell> = HashSet::new();
                let mut duplicate = false;
                let mut found_col = false;
                for b in batches {
                    if let Ok(idx) = b.schema().index_of(c) {
                        found_col = true;
                        let arr = b.column(idx).as_ref();
                        for row in 0..b.num_rows() {
                            if arr.is_null(row) {
                                continue;
                            }
                            let cell = cell_value(arr, row);
                            if !seen.insert(cell) {
                                duplicate = true;
                                break;
                            }
                        }
                    }
                    if duplicate {
                        break;
                    }
                }
                if !found_col && total_rows > 0 {
                    return Err(IceAgeError::InvalidInput(format!(
                        "column {c:?} not found in output"
                    )));
                }
                if duplicate {
                    failures.push(format!("unique({c})"));
                }
            }
            "max_null_percent" => {
                let c = col_name.ok_or_else(|| {
                    IceAgeError::InvalidInput("max_null_percent missing 'column'".into())
                })?;
                validate_identifier(c, false)?;
                let max_pct = gate
                    .get("max_percent")
                    .or_else(|| gate.get("value"))
                    .and_then(|v| v.as_f64())
                    .ok_or_else(|| {
                        IceAgeError::InvalidInput("max_null_percent missing 'max_percent'".into())
                    })?;
                let mut found_col = false;
                let mut nulls = 0usize;
                for b in batches {
                    if let Ok(idx) = b.schema().index_of(c) {
                        found_col = true;
                        nulls += b.column(idx).null_count();
                    }
                }
                if !found_col && total_rows > 0 {
                    return Err(IceAgeError::InvalidInput(format!(
                        "column {c:?} not found in output"
                    )));
                }
                let pct = if total_rows == 0 {
                    0.0
                } else {
                    (nulls as f64 / total_rows as f64) * 100.0
                };
                if pct > max_pct {
                    failures.push(format!("max_null_percent({c}<={max_pct}%)"));
                }
            }
            "sql_assert" => {
                return Err(IceAgeError::SailNotConfigured(catalog_id.to_string()));
            }
            "plugin" => {
                return Err(IceAgeError::Plugin(
                    "plugin gate requires PluginExecutor".into(),
                ));
            }
            other => {
                return Err(IceAgeError::InvalidInput(format!("unknown gate {other:?}")));
            }
        }
    }
    Ok(failures)
}

/// Arrow-native multiset (`EXCEPT ALL`) row diff between `left` and `right` batches.
/// Aligns across the union of column names (treating missing columns as NULL), matching SQL `EXCEPT ALL`.
pub fn arrow_diff_rows(
    left: &[RecordBatch],
    right: &[RecordBatch],
    limit: usize,
) -> Result<DiffPreview> {
    let left_cols: BTreeSet<String> = left
        .iter()
        .flat_map(|b| {
            b.schema()
                .fields()
                .iter()
                .map(|f| f.name().clone())
                .collect::<Vec<_>>()
        })
        .collect();
    let right_cols: BTreeSet<String> = right
        .iter()
        .flat_map(|b| {
            b.schema()
                .fields()
                .iter()
                .map(|f| f.name().clone())
                .collect::<Vec<_>>()
        })
        .collect();

    let union_cols: Vec<String> = left_cols.union(&right_cols).cloned().collect();

    let mut left_counts: HashMap<
        Vec<(String, CanonicalCell)>,
        (i64, serde_json::Map<String, serde_json::Value>),
    > = HashMap::new();
    let mut right_counts: HashMap<
        Vec<(String, CanonicalCell)>,
        (i64, serde_json::Map<String, serde_json::Value>),
    > = HashMap::new();

    for b in left {
        for r in 0..b.num_rows() {
            let key = named_row_key(b, r, &union_cols);
            let entry = left_counts
                .entry(key)
                .or_insert_with(|| (0, row_to_json(b, r)));
            entry.0 += 1;
        }
    }
    for b in right {
        for r in 0..b.num_rows() {
            let key = named_row_key(b, r, &union_cols);
            let entry = right_counts
                .entry(key)
                .or_insert_with(|| (0, row_to_json(b, r)));
            entry.0 += 1;
        }
    }

    let mut left_only_count = 0i64;
    let mut right_only_count = 0i64;
    let mut added_sample = Vec::new();
    let mut removed_sample = Vec::new();

    for (k, (l_cnt, json_row)) in &left_counts {
        let r_cnt = right_counts.get(k).map(|(c, _)| *c).unwrap_or(0);
        if *l_cnt > r_cnt {
            let diff = l_cnt - r_cnt;
            left_only_count += diff;
            for _ in 0..diff {
                if added_sample.len() < limit {
                    added_sample.push(json_row.clone());
                } else {
                    break;
                }
            }
        }
    }

    for (k, (r_cnt, json_row)) in &right_counts {
        let l_cnt = left_counts.get(k).map(|(c, _)| *c).unwrap_or(0);
        if *r_cnt > l_cnt {
            let diff = r_cnt - l_cnt;
            right_only_count += diff;
            for _ in 0..diff {
                if removed_sample.len() < limit {
                    removed_sample.push(json_row.clone());
                } else {
                    break;
                }
            }
        }
    }

    Ok(DiffPreview {
        symmetric_diff_count: left_only_count + right_only_count,
        left_only_count,
        right_only_count,
        added_sample,
        removed_sample,
    })
}

/// Catalog-aware execution bridge supporting both LakeSail-connected catalogs (e.g. `site-a`)
/// and non-Sail catalogs (e.g. `site-b`) via Iceberg REST + `StorageRouter` + Arrow.
/// What a [`CatalogBridge::write_arrow_to_branch_traced`] call did to the branch, known even when
/// the write failed.
#[derive(Debug, Default, Clone, Copy)]
pub struct BranchWriteTrace {
    /// The call created the branch through LakeSail, pointing at this snapshot.
    pub created_from: Option<i64>,
}

pub struct CatalogBridge<'a> {
    pub catalog_id: &'a str,
    pub rest: &'a IcebergRestClient,
    pub router: &'a StorageRouter,
    pub sail: Option<&'a SailClient>,
}

impl<'a> CatalogBridge<'a> {
    pub async fn create_branch(&self, fqn: &str, branch: &str) -> Result<()> {
        if let Some(sail) = self.sail {
            sail.create_branch(fqn, branch).await
        } else {
            self.rest.create_branch(fqn, branch, None).await?;
            Ok(())
        }
    }

    pub async fn fast_forward_branch(
        &self,
        fqn: &str,
        branch: &str,
        expected_main_snapshot: Option<i64>,
    ) -> Result<()> {
        // Always merge through the catalog, even when Sail is configured: one commit carries the
        // `assert-ref-snapshot-id` requirement, the `set-snapshot-ref` and the schema update, so a
        // concurrent commit to `main` makes the catalog reject the merge instead of being
        // overwritten. (Checking `main` first and then calling Sail's fast_forward procedure left
        // a window between the check and the move.)
        self.rest
            .fast_forward_branch(fqn, branch, expected_main_snapshot)
            .await?;
        Ok(())
    }

    /// See [`IcebergRestClient::fast_forward_reviewed`]: merge `branch` only if it is still at
    /// `reviewed_head` and `main` is still at `expected_main`.
    pub async fn fast_forward_reviewed(
        &self,
        fqn: &str,
        branch: &str,
        expected_main: Option<i64>,
        reviewed_head: i64,
    ) -> Result<()> {
        self.rest
            .fast_forward_reviewed(fqn, branch, expected_main, reviewed_head)
            .await?;
        Ok(())
    }

    /// Drops a branch. Refuses `main` and tags on both paths: the ref type is read from the
    /// catalog before Spark Connect's `DROP BRANCH` runs.
    pub async fn drop_branch(&self, fqn: &str, branch: &str) -> Result<()> {
        if let Some(sail) = self.sail {
            self.rest.check_branch_droppable(fqn, branch).await?;
            sail.drop_branch(fqn, branch).await
        } else {
            self.rest.drop_branch(fqn, branch).await?;
            Ok(())
        }
    }

    /// Point `main` back at `snapshot_id`. With `expected_main` set, the move is one REST commit
    /// that asserts `main` is still that snapshot (also when Sail is configured, for the same
    /// reason as [`Self::fast_forward_branch`]), so a write that landed after the caller looked is
    /// never discarded; the catalog refuses and the error is a `Conflict`.
    pub async fn rollback_to_snapshot(
        &self,
        fqn: &str,
        snapshot_id: i64,
        expected_main: Option<i64>,
    ) -> Result<()> {
        if expected_main.is_some() {
            self.rest
                .rollback_to_snapshot(fqn, snapshot_id, expected_main)
                .await?;
            return Ok(());
        }
        if let Some(sail) = self.sail {
            sail.rollback_to_snapshot(fqn, snapshot_id).await?;
            self.rest.sync_current_schema_to_main(fqn).await
        } else {
            self.rest
                .rollback_to_snapshot(fqn, snapshot_id, None)
                .await?;
            Ok(())
        }
    }

    pub async fn write_arrow_to_branch(
        &self,
        fqn: &str,
        branch: Option<&str>,
        batches: &[RecordBatch],
        snapshot_props: BTreeMap<String, String>,
    ) -> Result<i64> {
        let mut trace = BranchWriteTrace::default();
        self.write_arrow_to_branch_traced(fqn, branch, batches, snapshot_props, &mut trace)
            .await
    }

    /// [`Self::write_arrow_to_branch`], also recording in `trace` whether this call created the
    /// branch through LakeSail and from which snapshot, which stays true when the write fails
    /// afterwards. (A native write creates the branch in the same commit as its snapshot, so a
    /// failed native write leaves no branch.)
    pub async fn write_arrow_to_branch_traced(
        &self,
        fqn: &str,
        branch: Option<&str>,
        batches: &[RecordBatch],
        snapshot_props: BTreeMap<String, String>,
        trace: &mut BranchWriteTrace,
    ) -> Result<i64> {
        // Decide the write path from the table as it is now, before anything is changed. The
        // native writer runs its own checks (format version, partition spec) before it aligns
        // the schema, so a refused write leaves the table metadata untouched.
        let Some(sail) = self.sail else {
            return write_arrow_snapshot(
                self.rest,
                self.router,
                fqn,
                branch,
                batches,
                snapshot_props,
            )
            .await;
        };
        let existing = match self.rest.load_table_fqn(fqn).await {
            Ok(l) => Some(l),
            Err(IceAgeError::NotFound(_)) => None,
            Err(e) => return Err(e),
        };
        // Brand-new tables (0 snapshots) cannot execute ALTER TABLE ... CREATE BRANCH on Sail;
        // only fall back to REST + Parquet/Avro when writing onto a named branch of a 0-snapshot table.
        // LakeSail 0.8 also refuses to overwrite a snapshot with live delete files
        // (merge-on-read). The native writer replaces every row of the branch, so the rows
        // written are exactly the input and no deleted row comes back.
        let native = match &existing {
            None => branch.is_some(),
            Some(l) => {
                let base_has_deletes = self.base_has_delete_files(&l.metadata, branch).await;
                if base_has_deletes {
                    tracing::info!(
                        "{fqn}: the snapshot this write replaces has delete files; writing natively instead of through LakeSail"
                    );
                }
                base_has_deletes || (l.metadata.snapshots.is_empty() && branch.is_some())
            }
        };
        if native {
            return write_arrow_snapshot(
                self.rest,
                self.router,
                fqn,
                branch,
                batches,
                snapshot_props,
            )
            .await;
        }
        if let Some(l) = &existing {
            // Sail writes with the table's own partition spec; the format version is still ours
            // to check before the schema is aligned.
            iceage_storage::iceberg::check_native_format_version(&l.metadata, "writer")?;
        }
        // Align schema & create table if missing via Iceberg REST, then write through Sail. LakeSail
        // writes with the table's current schema, so the alignment makes the written shape current;
        // a write to a branch other than `main`, or a failed write, sets it back afterwards. The
        // per-table lock keeps two IceAge builds in this process from interleaving those steps.
        let lock = iceage_storage::iceberg::table_write_lock(fqn);
        let _guard = lock.lock().await;
        let a = self.rest.align_arrow_to_schema(fqn, batches, true).await?;
        let written = async {
            if let Some(b) = branch {
                if !a.loaded.metadata.refs.contains_key(b) {
                    sail.create_branch(fqn, b).await?;
                    // Record where the new branch points, as the catalog has it now (main may
                    // have moved since the alignment read it).
                    match self.rest.load_table_fqn(fqn).await {
                        Ok(l) => trace.created_from = l.metadata.refs.get(b).map(|r| r.snapshot_id),
                        Err(e) => tracing::warn!(
                            "{fqn}: could not read branch {b} after creating it; if this write fails it is not dropped: {e}"
                        ),
                    }
                }
            }
            sail.write_arrow_to_branch(fqn, branch, &a.aligned, snapshot_props, false)
                .await
        }
        .await;
        if written.is_err() || branch.is_some_and(|b| b != "main") {
            // Only undoes a change this alignment made, and only if nothing changed it since;
            // never turns a successful write into an error.
            self.rest.undo_current_schema_change(fqn, &a).await;
        }
        written?;
        let refreshed = self.rest.load_table_fqn(fqn).await?;
        let snap_id = if let Some(b) = branch {
            refreshed
                .metadata
                .refs
                .get(b)
                .map(|r| r.snapshot_id)
                .ok_or_else(|| {
                    IceAgeError::Iceberg(format!("branch {b} missing after Sail write"))
                })?
        } else {
            refreshed
                .metadata
                .current_snapshot()
                .map(|s| s.snapshot_id)
                .ok_or_else(|| {
                    IceAgeError::Iceberg("main snapshot missing after Sail write".into())
                })?
        };
        Ok(snap_id)
    }

    /// Whether the snapshot a write to `branch` replaces (the branch's head, or `main`'s when the
    /// branch does not exist yet) has live delete files. Uses the snapshot summary when it proves
    /// the answer, else reads the delete manifests; a read error counts as no.
    async fn base_has_delete_files(&self, metadata: &TableMetadata, branch: Option<&str>) -> bool {
        let snap = match branch.and_then(|b| metadata.refs.get(b)) {
            Some(r) => metadata.snapshot_by_id(r.snapshot_id),
            None => metadata.current_snapshot(),
        };
        let Some(snap) = snap else {
            return false;
        };
        if let Some(none) = summary_has_no_delete_files(&snap.summary.additional_properties) {
            return !none;
        }
        let snap_id = snap.snapshot_id.to_string();
        match snapshot_has_delete_files(self.router, metadata, Some(&snap_id)).await {
            Ok(has) => has,
            Err(e) => {
                tracing::debug!("could not list delete files of snapshot {snap_id}: {e}");
                false
            }
        }
    }

    pub async fn check_gates(
        &self,
        fqn: &str,
        branch: Option<&str>,
        batches: Option<&[RecordBatch]>,
        gates: &[serde_json::Value],
    ) -> Result<Vec<String>> {
        if let Some(sail) = self.sail {
            // Read a branch by snapshot id: Iceberg reads a branch name through the table's
            // current schema (main's), which would hide columns the branch added.
            let target_ref = match branch {
                Some(b) => {
                    let loaded = self.rest.load_table_fqn(fqn).await?;
                    match loaded.metadata.refs.get(b) {
                        Some(r) => format!("{fqn} VERSION AS OF {}", r.snapshot_id),
                        None => format!("{fqn}.branch_{b}"),
                    }
                }
                None => fqn.to_string(),
            };
            sail.check_gates(&target_ref, gates).await
        } else if let Some(b) = batches {
            check_gates_arrow(b, gates, self.catalog_id)
        } else {
            let loaded = self.rest.load_table_fqn(fqn).await?;
            let scanned = scan_table(self.router, &loaded.metadata, branch, None).await?;
            check_gates_arrow(&scanned, gates, self.catalog_id)
        }
    }

    pub async fn diff_branch(&self, fqn: &str, branch: &str, limit: usize) -> Result<DiffPreview> {
        validate_identifier(fqn, true)?;
        validate_identifier(branch, false)?;
        let loaded = self.rest.load_table_fqn(fqn).await?;
        let left = loaded
            .metadata
            .refs
            .get(branch)
            .map(|r| r.snapshot_id)
            .ok_or_else(|| IceAgeError::NotFound(format!("branch {branch:?} on {fqn}")))?;
        let right = loaded.metadata.current_snapshot().map(|s| s.snapshot_id);
        self.diff_snapshots(fqn, left, right, limit).await
    }

    /// Multiset (`EXCEPT ALL`) row diff between two snapshots of one table. `left` rows missing
    /// from `right` are "added", the reverse "removed". Each side is read by snapshot id with the
    /// schema it was written with; columns only one side has are compared against NULL.
    pub async fn diff_snapshots(
        &self,
        fqn: &str,
        left: i64,
        right: Option<i64>,
        limit: usize,
    ) -> Result<DiffPreview> {
        validate_identifier(fqn, true)?;
        let loaded = self.rest.load_table_fqn(fqn).await?;

        if let Some(sail) = self.sail {
            let Some(right) = right else {
                let count_batches = sail
                    .sql_query(&format!(
                        "SELECT COUNT(*) AS n FROM {fqn} VERSION AS OF {left}"
                    ))
                    .await?;
                let left_only_count = extract_scalar_i64(&count_batches)?;
                let added_batches = if left_only_count > 0 && limit > 0 {
                    sail.sql_query(&format!(
                        "SELECT * FROM {fqn} VERSION AS OF {left} LIMIT {limit}"
                    ))
                    .await?
                } else {
                    Vec::new()
                };
                return Ok(DiffPreview {
                    symmetric_diff_count: left_only_count,
                    left_only_count,
                    right_only_count: 0,
                    added_sample: batches_to_json_rows(&added_batches, limit),
                    removed_sample: Vec::new(),
                });
            };

            let left_schema = loaded.metadata.snapshot_schema(left);
            let right_schema = loaded.metadata.snapshot_schema(right);
            let (left_proj, right_proj) = match (left_schema, right_schema) {
                (Some(bs), Some(ms))
                    if bs.fields.len() != ms.fields.len()
                        || bs
                            .fields
                            .iter()
                            .zip(&ms.fields)
                            .any(|(a, b)| a.name != b.name || a.field_type != b.field_type) =>
                {
                    build_diff_projections(bs, ms)?
                }
                _ => ("*".to_string(), "*".to_string()),
            };

            let left_sql = format!("SELECT {left_proj} FROM {fqn} VERSION AS OF {left}");
            let right_sql = format!("SELECT {right_proj} FROM {fqn} VERSION AS OF {right}");
            sail.sample_diff_rows(&left_sql, &right_sql, limit).await
        } else {
            let left_b =
                scan_table(self.router, &loaded.metadata, Some(&left.to_string()), None).await?;
            let right_b = match right {
                Some(r) => {
                    scan_table(self.router, &loaded.metadata, Some(&r.to_string()), None).await?
                }
                None => Vec::new(),
            };
            arrow_diff_rows(&left_b, &right_b, limit)
        }
    }
}

fn iceberg_type_to_spark_sql(val: &serde_json::Value) -> Option<String> {
    let s = val.as_str()?.trim().to_ascii_lowercase();
    match s.as_str() {
        "boolean" => Some("BOOLEAN".to_string()),
        "int" => Some("INT".to_string()),
        "long" => Some("BIGINT".to_string()),
        "float" => Some("FLOAT".to_string()),
        "double" => Some("DOUBLE".to_string()),
        "string" => Some("STRING".to_string()),
        "date" => Some("DATE".to_string()),
        "timestamp" | "timestamptz" => Some("TIMESTAMP".to_string()),
        "binary" => Some("BINARY".to_string()),
        _ if s.starts_with("decimal(") && s.ends_with(')') => {
            let inner = &s[8..s.len() - 1];
            let (p_s, sc_s) = inner.split_once(',')?;
            let p: u8 = p_s.trim().parse().ok()?;
            let sc: i8 = sc_s.trim().parse().ok()?;
            Some(format!("DECIMAL({p}, {sc})"))
        }
        _ => None,
    }
}

/// Build aligned `(left_projection, right_projection)` SQL select lists over the ordered union
/// of `bs` (branch) and `ms` (main) schemas so `EXCEPT ALL` detects additive/removed/widened columns.
pub fn build_diff_projections(
    bs: &iceage_storage::iceberg::IcebergSchema,
    ms: &iceage_storage::iceberg::IcebergSchema,
) -> Result<(String, String)> {
    let bs_map: HashMap<&str, &iceage_storage::iceberg::IcebergField> =
        bs.fields.iter().map(|f| (f.name.as_str(), f)).collect();
    let ms_map: HashMap<&str, &iceage_storage::iceberg::IcebergField> =
        ms.fields.iter().map(|f| (f.name.as_str(), f)).collect();

    let mut ordered_names: Vec<&str> = Vec::with_capacity(bs.fields.len() + ms.fields.len());
    let mut seen: HashSet<&str> = HashSet::new();
    for f in &bs.fields {
        if seen.insert(f.name.as_str()) {
            ordered_names.push(f.name.as_str());
        }
    }
    for f in &ms.fields {
        if seen.insert(f.name.as_str()) {
            ordered_names.push(f.name.as_str());
        }
    }

    let mut left_cols = Vec::with_capacity(ordered_names.len());
    let mut right_cols = Vec::with_capacity(ordered_names.len());
    for name in ordered_names {
        validate_identifier(name, false)?;
        match (bs_map.get(name), ms_map.get(name)) {
            (Some(bf), Some(mf)) => {
                if bf.field_type == mf.field_type {
                    left_cols.push(format!("`{name}`"));
                    right_cols.push(format!("`{name}`"));
                } else {
                    left_cols.push(format!("CAST(`{name}` AS STRING) AS `{name}`"));
                    right_cols.push(format!("CAST(`{name}` AS STRING) AS `{name}`"));
                }
            }
            (Some(bf), None) => match iceberg_type_to_spark_sql(&bf.field_type) {
                Some(ty) => {
                    left_cols.push(format!("`{name}`"));
                    right_cols.push(format!("CAST(NULL AS {ty}) AS `{name}`"));
                }
                None => {
                    left_cols.push(format!("CAST(`{name}` AS STRING) AS `{name}`"));
                    right_cols.push(format!("CAST(NULL AS STRING) AS `{name}`"));
                }
            },
            (None, Some(mf)) => match iceberg_type_to_spark_sql(&mf.field_type) {
                Some(ty) => {
                    left_cols.push(format!("CAST(NULL AS {ty}) AS `{name}`"));
                    right_cols.push(format!("`{name}`"));
                }
                None => {
                    left_cols.push(format!("CAST(NULL AS STRING) AS `{name}`"));
                    right_cols.push(format!("CAST(`{name}` AS STRING) AS `{name}`"));
                }
            },
            (None, None) => unreachable!(),
        }
    }

    Ok((left_cols.join(", "), right_cols.join(", ")))
}

pub fn encode_arrow_ipc_stream(batches: &[RecordBatch]) -> Result<Vec<u8>> {
    let schema: SchemaRef = batches.first().map(|b| b.schema()).ok_or_else(|| {
        IceAgeError::Execution("cannot encode empty batch list without schema".into())
    })?;
    let mut buf = Vec::new();
    {
        let mut writer = StreamWriter::try_new(&mut buf, &schema).map_err(|e| {
            IceAgeError::Execution(format!("Arrow IPC stream writer init failed: {e}"))
        })?;
        for b in batches {
            writer.write(b).map_err(|e| {
                IceAgeError::Execution(format!("Arrow IPC stream write failed: {e}"))
            })?;
        }
        writer
            .finish()
            .map_err(|e| IceAgeError::Execution(format!("Arrow IPC stream finish failed: {e}")))?;
    }
    Ok(buf)
}

pub fn decode_arrow_ipc_stream(bytes: &[u8]) -> Result<Vec<RecordBatch>> {
    if bytes.is_empty() {
        return Err(IceAgeError::TransformFailed(
            "empty Arrow IPC output".into(),
        ));
    }
    let reader = StreamReader::try_new(Cursor::new(bytes), None)
        .map_err(|e| IceAgeError::TransformFailed(format!("invalid Arrow IPC stream: {e}")))?;
    let mut out = Vec::new();
    for batch_res in reader {
        let batch = batch_res.map_err(|e| {
            IceAgeError::TransformFailed(format!("Arrow IPC batch decode error: {e}"))
        })?;
        out.push(batch);
    }
    Ok(out)
}

/// Exact live rows of `snap` of `fqn`, for the row-delta guardrail: the snapshot summary when it
/// records no delete files, else counted from the manifests and position delete files, else
/// (equality deletes, deletion vectors) counted by LakeSail. Errors when none of these can count
/// the rows, so callers refuse instead of evaluating a guardrail against an unknown base.
pub async fn exact_live_rows(
    router: &StorageRouter,
    sail: Option<&SailClient>,
    fqn: &str,
    metadata: &TableMetadata,
    snap: &Snapshot,
) -> Result<i64> {
    if let Some(n) = live_record_count(&snap.summary.additional_properties) {
        return Ok(n);
    }
    match count_live_rows(router, metadata, snap).await {
        Ok(n) => Ok(n),
        Err(IceAgeError::UnsupportedTable(why)) => {
            let Some(sail) = sail else {
                return Err(IceAgeError::UnsupportedTable(format!(
                    "{why}. IceAge needs the row count of {fqn} on main for the row-delta guardrail; configure LakeSail for this catalog to count it"
                )));
            };
            validate_identifier(fqn, true)?;
            let batches = sail
                .sql_query(&format!(
                    "SELECT COUNT(*) AS n FROM {fqn} VERSION AS OF {}",
                    snap.snapshot_id
                ))
                .await?;
            extract_scalar_i64(&batches)
        }
        Err(e) => Err(e),
    }
}

pub fn extract_scalar_i64(batches: &[RecordBatch]) -> Result<i64> {
    for b in batches {
        if b.num_rows() > 0 && b.num_columns() > 0 {
            let col = b.column(0);
            if col.is_null(0) {
                return Err(IceAgeError::Execution(
                    "expected integer result, got NULL".into(),
                ));
            }
            if let Some(a) = col.as_any().downcast_ref::<Int64Array>() {
                return Ok(a.value(0));
            }
            if let Some(a) = col.as_any().downcast_ref::<Int32Array>() {
                return Ok(a.value(0) as i64);
            }
            if let Some(a) = col.as_any().downcast_ref::<UInt64Array>() {
                return Ok(a.value(0) as i64);
            }
            if let Some(a) = col.as_any().downcast_ref::<UInt32Array>() {
                return Ok(a.value(0) as i64);
            }
            return Err(IceAgeError::Execution(format!(
                "unexpected scalar integer type {:?}",
                col.data_type()
            )));
        }
    }
    Err(IceAgeError::Execution("query returned no rows".into()))
}

fn extract_scalar_bool(batches: &[RecordBatch]) -> Result<bool> {
    for b in batches {
        if b.num_rows() > 0 && b.num_columns() > 0 {
            let col = b.column(0);
            if col.is_null(0) {
                return Ok(false);
            }
            if let Some(a) = col.as_any().downcast_ref::<BooleanArray>() {
                return Ok(a.value(0));
            }
            if let Some(a) = col.as_any().downcast_ref::<Int64Array>() {
                return Ok(a.value(0) != 0);
            }
            if let Some(a) = col.as_any().downcast_ref::<Int32Array>() {
                return Ok(a.value(0) != 0);
            }
            return Err(IceAgeError::Execution(format!(
                "unexpected scalar boolean type {:?}",
                col.data_type()
            )));
        }
    }
    Ok(false)
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum CanonicalCell {
    Null,
    Bool(bool),
    Int(i128),
    FloatBits(u64),
    Str(String),
    Bytes(Vec<u8>),
}

fn cell_value(arr: &dyn Array, row: usize) -> CanonicalCell {
    if arr.is_null(row) {
        return CanonicalCell::Null;
    }
    match arr.data_type() {
        DataType::Boolean => CanonicalCell::Bool(
            arr.as_any()
                .downcast_ref::<BooleanArray>()
                .unwrap()
                .value(row),
        ),
        DataType::Int8 => {
            CanonicalCell::Int(arr.as_any().downcast_ref::<Int8Array>().unwrap().value(row) as i128)
        }
        DataType::Int16 => CanonicalCell::Int(
            arr.as_any()
                .downcast_ref::<Int16Array>()
                .unwrap()
                .value(row) as i128,
        ),
        DataType::Int32 => CanonicalCell::Int(
            arr.as_any()
                .downcast_ref::<Int32Array>()
                .unwrap()
                .value(row) as i128,
        ),
        DataType::Int64 => CanonicalCell::Int(
            arr.as_any()
                .downcast_ref::<Int64Array>()
                .unwrap()
                .value(row) as i128,
        ),
        DataType::UInt8 => CanonicalCell::Int(
            arr.as_any()
                .downcast_ref::<UInt8Array>()
                .unwrap()
                .value(row) as i128,
        ),
        DataType::UInt16 => CanonicalCell::Int(
            arr.as_any()
                .downcast_ref::<UInt16Array>()
                .unwrap()
                .value(row) as i128,
        ),
        DataType::UInt32 => CanonicalCell::Int(
            arr.as_any()
                .downcast_ref::<UInt32Array>()
                .unwrap()
                .value(row) as i128,
        ),
        DataType::UInt64 => CanonicalCell::Int(
            arr.as_any()
                .downcast_ref::<UInt64Array>()
                .unwrap()
                .value(row) as i128,
        ),
        DataType::Float32 => {
            let v = arr
                .as_any()
                .downcast_ref::<Float32Array>()
                .unwrap()
                .value(row) as f64;
            let norm = if v == 0.0 { 0.0 } else { v };
            CanonicalCell::FloatBits(norm.to_bits())
        }
        DataType::Float64 => {
            let v = arr
                .as_any()
                .downcast_ref::<Float64Array>()
                .unwrap()
                .value(row);
            let norm = if v == 0.0 { 0.0 } else { v };
            CanonicalCell::FloatBits(norm.to_bits())
        }
        DataType::Decimal128(_, _) => CanonicalCell::Int(
            arr.as_any()
                .downcast_ref::<Decimal128Array>()
                .unwrap()
                .value(row),
        ),
        DataType::Utf8 => CanonicalCell::Str(
            arr.as_any()
                .downcast_ref::<StringArray>()
                .unwrap()
                .value(row)
                .to_string(),
        ),
        DataType::LargeUtf8 => CanonicalCell::Str(
            arr.as_any()
                .downcast_ref::<LargeStringArray>()
                .unwrap()
                .value(row)
                .to_string(),
        ),
        DataType::Date32 => CanonicalCell::Int(
            arr.as_any()
                .downcast_ref::<Date32Array>()
                .unwrap()
                .value(row) as i128,
        ),
        DataType::Date64 => CanonicalCell::Int(
            arr.as_any()
                .downcast_ref::<Date64Array>()
                .unwrap()
                .value(row) as i128,
        ),
        DataType::Timestamp(u, _) => match u {
            arrow::datatypes::TimeUnit::Second => CanonicalCell::Int(
                arr.as_any()
                    .downcast_ref::<TimestampSecondArray>()
                    .unwrap()
                    .value(row) as i128,
            ),
            arrow::datatypes::TimeUnit::Millisecond => CanonicalCell::Int(
                arr.as_any()
                    .downcast_ref::<TimestampMillisecondArray>()
                    .unwrap()
                    .value(row) as i128,
            ),
            arrow::datatypes::TimeUnit::Microsecond => CanonicalCell::Int(
                arr.as_any()
                    .downcast_ref::<TimestampMicrosecondArray>()
                    .unwrap()
                    .value(row) as i128,
            ),
            arrow::datatypes::TimeUnit::Nanosecond => CanonicalCell::Int(
                arr.as_any()
                    .downcast_ref::<TimestampNanosecondArray>()
                    .unwrap()
                    .value(row) as i128,
            ),
        },
        DataType::Binary => CanonicalCell::Bytes(
            arr.as_any()
                .downcast_ref::<BinaryArray>()
                .unwrap()
                .value(row)
                .to_vec(),
        ),
        DataType::LargeBinary => CanonicalCell::Bytes(
            arr.as_any()
                .downcast_ref::<LargeBinaryArray>()
                .unwrap()
                .value(row)
                .to_vec(),
        ),
        _ => CanonicalCell::Str(format!("{:?}", cell_json(arr, row))),
    }
}

fn named_row_key(batch: &RecordBatch, row: usize, cols: &[String]) -> Vec<(String, CanonicalCell)> {
    cols.iter()
        .map(|name| {
            let cell = match batch.schema().index_of(name) {
                Ok(idx) => cell_value(batch.column(idx).as_ref(), row),
                Err(_) => CanonicalCell::Null,
            };
            (name.clone(), cell)
        })
        .collect()
}

pub fn cell_json(arr: &dyn Array, row: usize) -> serde_json::Value {
    if arr.is_null(row) {
        return serde_json::Value::Null;
    }
    match arr.data_type() {
        DataType::Boolean => serde_json::json!(arr
            .as_any()
            .downcast_ref::<BooleanArray>()
            .unwrap()
            .value(row)),
        DataType::Int8 => {
            serde_json::json!(arr.as_any().downcast_ref::<Int8Array>().unwrap().value(row))
        }
        DataType::Int16 => serde_json::json!(arr
            .as_any()
            .downcast_ref::<Int16Array>()
            .unwrap()
            .value(row)),
        DataType::Int32 => serde_json::json!(arr
            .as_any()
            .downcast_ref::<Int32Array>()
            .unwrap()
            .value(row)),
        DataType::Int64 => serde_json::json!(arr
            .as_any()
            .downcast_ref::<Int64Array>()
            .unwrap()
            .value(row)),
        DataType::UInt8 => serde_json::json!(arr
            .as_any()
            .downcast_ref::<UInt8Array>()
            .unwrap()
            .value(row)),
        DataType::UInt16 => serde_json::json!(arr
            .as_any()
            .downcast_ref::<UInt16Array>()
            .unwrap()
            .value(row)),
        DataType::UInt32 => serde_json::json!(arr
            .as_any()
            .downcast_ref::<UInt32Array>()
            .unwrap()
            .value(row)),
        DataType::UInt64 => serde_json::json!(arr
            .as_any()
            .downcast_ref::<UInt64Array>()
            .unwrap()
            .value(row)),
        DataType::Float32 => serde_json::json!(arr
            .as_any()
            .downcast_ref::<Float32Array>()
            .unwrap()
            .value(row)),
        DataType::Float64 => serde_json::json!(arr
            .as_any()
            .downcast_ref::<Float64Array>()
            .unwrap()
            .value(row)),
        DataType::Utf8 => serde_json::json!(arr
            .as_any()
            .downcast_ref::<StringArray>()
            .unwrap()
            .value(row)),
        DataType::LargeUtf8 => serde_json::json!(arr
            .as_any()
            .downcast_ref::<LargeStringArray>()
            .unwrap()
            .value(row)),
        DataType::Date32 => {
            let days = arr
                .as_any()
                .downcast_ref::<Date32Array>()
                .unwrap()
                .value(row);
            let epoch = NaiveDate::from_ymd_opt(1970, 1, 1).unwrap();
            let d = epoch + chrono::Duration::days(days as i64);
            serde_json::json!(d.to_string())
        }
        DataType::Date64 => {
            let ms = arr
                .as_any()
                .downcast_ref::<Date64Array>()
                .unwrap()
                .value(row);
            let dt = DateTime::from_timestamp_millis(ms).unwrap_or_default();
            serde_json::json!(dt.date_naive().to_string())
        }
        DataType::Timestamp(u, _) => {
            let raw = match u {
                arrow::datatypes::TimeUnit::Second => {
                    arr.as_any()
                        .downcast_ref::<TimestampSecondArray>()
                        .unwrap()
                        .value(row)
                        * 1_000_000
                }
                arrow::datatypes::TimeUnit::Millisecond => {
                    arr.as_any()
                        .downcast_ref::<TimestampMillisecondArray>()
                        .unwrap()
                        .value(row)
                        * 1_000
                }
                arrow::datatypes::TimeUnit::Microsecond => arr
                    .as_any()
                    .downcast_ref::<TimestampMicrosecondArray>()
                    .unwrap()
                    .value(row),
                arrow::datatypes::TimeUnit::Nanosecond => {
                    arr.as_any()
                        .downcast_ref::<TimestampNanosecondArray>()
                        .unwrap()
                        .value(row)
                        / 1_000
                }
            };
            let dt = DateTime::from_timestamp_micros(raw).unwrap_or_default();
            serde_json::json!(dt.to_rfc3339())
        }
        DataType::Decimal128(_, sc) => {
            let raw = arr
                .as_any()
                .downcast_ref::<Decimal128Array>()
                .unwrap()
                .value(row);
            let scale = (*sc).max(0) as u32;
            let div = 10f64.powi(scale as i32);
            serde_json::json!((raw as f64) / div)
        }
        DataType::Binary => serde_json::json!(hex::encode(
            arr.as_any()
                .downcast_ref::<BinaryArray>()
                .unwrap()
                .value(row)
        )),
        DataType::LargeBinary => serde_json::json!(hex::encode(
            arr.as_any()
                .downcast_ref::<LargeBinaryArray>()
                .unwrap()
                .value(row)
        )),
        _ => serde_json::json!(format!("{:?}", arr.data_type())),
    }
}

pub fn row_to_json(batch: &RecordBatch, row: usize) -> serde_json::Map<String, serde_json::Value> {
    let mut map = serde_json::Map::new();
    for (idx, field) in batch.schema().fields().iter().enumerate() {
        map.insert(
            field.name().clone(),
            cell_json(batch.column(idx).as_ref(), row),
        );
    }
    map
}

pub fn batches_to_json_rows(
    batches: &[RecordBatch],
    limit: usize,
) -> Vec<serde_json::Map<String, serde_json::Value>> {
    let mut out = Vec::new();
    for b in batches {
        for r in 0..b.num_rows() {
            if out.len() >= limit {
                return out;
            }
            out.push(row_to_json(b, r));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use arrow::datatypes::Field;
    use std::sync::Arc;

    #[test]
    fn render_bound_sql_validates_and_pins() {
        let mut inputs = BTreeMap::new();
        inputs.insert("orders".into(), "raw.orders".into());
        let mut pins = BTreeMap::new();
        pins.insert("orders".into(), 987654321i64);

        let sql = render_bound_sql("SELECT id, amount FROM {{ orders }}", &inputs, &pins).unwrap();
        assert_eq!(
            sql,
            "SELECT * FROM (\nSELECT id, amount FROM raw.orders VERSION AS OF 987654321\n) AS transform"
        );
    }

    #[test]
    fn render_bound_sql_rejects_injection_and_unknown_alias() {
        let mut inputs = BTreeMap::new();
        inputs.insert("orders".into(), "raw.orders; DROP TABLE x".into());
        let mut pins = BTreeMap::new();
        pins.insert("orders".into(), 1);
        assert!(render_bound_sql("SELECT * FROM {{orders}}", &inputs, &pins).is_err());

        let mut safe_inputs = BTreeMap::new();
        safe_inputs.insert("orders".into(), "raw.orders".into());
        assert!(render_bound_sql("SELECT * FROM {{bad; DROP}}", &safe_inputs, &pins).is_err());
        assert!(render_bound_sql("SELECT * FROM {{missing}}", &safe_inputs, &pins).is_err());
        assert!(render_bound_sql("SELECT * FROM {{orders", &safe_inputs, &pins).is_err());
        // Unquoted semicolon (multi-statement SQL) must be rejected
        assert!(render_bound_sql(
            "SELECT * FROM {{orders}}; DROP TABLE raw.orders",
            &safe_inputs,
            &pins
        )
        .is_err());
        assert!(render_bound_sql("SELECT * FROM {{orders}};", &safe_inputs, &pins).is_err());
        // Quoted/comment semicolons must still be allowed
        assert!(render_bound_sql(
            "SELECT * FROM {{orders}} WHERE note = 'a;b' -- ok;comment",
            &safe_inputs,
            &pins
        )
        .is_ok());
    }

    /// Spark's lexer ends a `--` comment at `\r` as well as `\n`
    /// (`SIMPLE_COMMENT: '--' ('\\\n' | ~[\r\n])* '\r'? '\n'?`); the guard only stops at `\n`,
    /// so a `;` after `\r` is "inside a comment" to the guard but live SQL to the engine.
    #[test]
    fn bug_semicolon_guard_misses_cr_terminated_line_comment() {
        let inputs = BTreeMap::from([("orders".to_string(), "raw.orders".to_string())]);
        let pins = BTreeMap::from([("orders".to_string(), 7_i64)]);
        let res = render_bound_sql(
            "SELECT * FROM {{orders}} -- note\r; DROP TABLE raw.orders",
            &inputs,
            &pins,
        );
        assert!(res.is_err(), "rendered: {:?}", res.unwrap());
    }

    #[test]
    fn fixes_guard_nested_block_comments() {
        // Nested comment: the `;` after the inner close is still inside the outer comment.
        assert!(!has_unquoted_semicolon("SELECT 1 /* a /* b */ ; c */"));
        // Comment closes only after both levels: this `;` is live.
        assert!(has_unquoted_semicolon("SELECT 1 /* a /* b */ c */ ; DROP"));
        // Backslash-escaped double quote keeps the string open (Spark lexer).
        assert!(!has_unquoted_semicolon(r#"SELECT "a\";b""#));
        assert!(has_unquoted_semicolon(r#"SELECT "a\""; DROP"#));
        // Backtick identifiers and '' escapes hide `;`.
        assert!(!has_unquoted_semicolon("SELECT `a;b`, 'it''s;'"));
        assert!(!has_unquoted_semicolon(r"SELECT 'it\'s;'"));
    }

    #[tokio::test]
    async fn fixes_sql_assert_refuses_multi_statement() {
        let sail = SailClient::connect_lazy("sc://127.0.0.1:1").unwrap();
        let gates = [serde_json::json!({"check": "sql_assert", "sql": "true; DROP TABLE t"})];
        let err = sail
            .check_gates("db.t", &gates)
            .await
            .expect_err("multi-statement must be refused");
        assert!(matches!(err, IceAgeError::Security(_)), "{err:?}");
    }

    #[test]
    fn render_bound_sql_fuzz_cases_never_leak_raw_placeholders_or_identifiers() {
        let inputs = BTreeMap::from([
            ("orders".to_string(), "raw.orders".to_string()),
            ("bad".to_string(), "raw.orders; DROP".to_string()),
            ("tick".to_string(), "raw.`x`".to_string()),
        ]);
        let pins = BTreeMap::from([
            ("orders".to_string(), 7_i64),
            ("bad".to_string(), 1),
            ("tick".to_string(), 1),
        ]);
        for q in [
            "SELECT * FROM {{bad}}",
            "SELECT * FROM {{tick}}",
            "SELECT * FROM {{{orders}}}",
            "SELECT * FROM {{ord ers}}",
            "SELECT * FROM {{../orders}}",
            "SELECT * FROM {{}}",
            "SELECT '{{orders}' FROM {{orders}}",
            "SELECT 1 /* ; */ ; SELECT 2",
            "SELECT 'it''s' ; DROP TABLE x",
            "SELECT `a;b` FROM {{orders}};",
        ] {
            assert!(
                render_bound_sql(q, &inputs, &pins).is_err(),
                "accepted: {q:?}"
            );
        }
        for q in [
            "SELECT 1 /* ; */ FROM {{orders}}",
            "SELECT 'a;b', \"c;d\", `e;f` FROM {{orders}}",
            "SELECT 'it\\'s;' FROM {{ orders }}",
        ] {
            let out = render_bound_sql(q, &inputs, &pins).unwrap();
            assert!(out.contains("raw.orders VERSION AS OF 7"), "{out}");
            assert!(out.starts_with("SELECT * FROM (\n") && out.ends_with("\n) AS transform"));
        }
    }

    #[test]
    fn arrow_native_gates_and_sail_not_configured_for_sql_assert() {
        let schema = Arc::new(arrow::datatypes::Schema::new(vec![
            Field::new("id", DataType::Int64, true),
            Field::new("val", DataType::Float64, true),
        ]));
        let batch = RecordBatch::try_new(
            schema,
            vec![
                Arc::new(Int64Array::from(vec![Some(1), Some(2), Some(2)])),
                Arc::new(Float64Array::from(vec![Some(1.0), None, Some(3.0)])),
            ],
        )
        .unwrap();

        let pass = check_gates_arrow(
            &[batch.clone()],
            &[
                serde_json::json!({"check": "min_rows", "value": 3}),
                serde_json::json!({"check": "not_null", "column": "id"}),
                serde_json::json!({"check": "max_null_percent", "column": "val", "max_percent": 34.0}),
            ],
            "site-b",
        )
        .unwrap();
        assert!(pass.is_empty());

        let fail = check_gates_arrow(
            &[batch.clone()],
            &[
                serde_json::json!({"check": "min_rows", "value": 10}),
                serde_json::json!({"check": "unique", "column": "id"}),
                serde_json::json!({"check": "not_null", "column": "val"}),
                serde_json::json!({"check": "max_null_percent", "column": "val", "max_percent": 10.0}),
            ],
            "site-b",
        )
        .unwrap();
        assert_eq!(fail.len(), 4);

        let err = check_gates_arrow(
            &[batch],
            &[serde_json::json!({"check": "sql_assert", "sql": "COUNT(*) > 0"})],
            "site-b",
        )
        .unwrap_err();
        assert!(matches!(err, IceAgeError::SailNotConfigured(ref c) if c == "site-b"));
    }

    #[test]
    fn arrow_diff_rows_computes_multiset_except_all() {
        let schema = Arc::new(arrow::datatypes::Schema::new(vec![
            Field::new("id", DataType::Int64, false),
            Field::new("name", DataType::Utf8, false),
        ]));
        let left = RecordBatch::try_new(
            schema.clone(),
            vec![
                Arc::new(Int64Array::from(vec![1, 1, 2, 3])),
                Arc::new(StringArray::from(vec!["a", "a", "b", "c"])),
            ],
        )
        .unwrap();
        let right = RecordBatch::try_new(
            schema,
            vec![
                Arc::new(Int64Array::from(vec![1, 2, 4])),
                Arc::new(StringArray::from(vec!["a", "b", "d"])),
            ],
        )
        .unwrap();

        let diff = arrow_diff_rows(&[left], &[right], 10).unwrap();
        // Left has extra (1, "a") and (3, "c") -> 2
        // Right has extra (4, "d") -> 1
        assert_eq!(diff.left_only_count, 2);
        assert_eq!(diff.right_only_count, 1);
        assert_eq!(diff.symmetric_diff_count, 3);
        assert_eq!(diff.added_sample.len(), 2);
        assert_eq!(diff.removed_sample.len(), 1);
    }

    #[test]
    fn arrow_diff_rows_aligns_reordered_and_divergent_columns_by_name() {
        let left_schema = Arc::new(arrow::datatypes::Schema::new(vec![
            Field::new("id", DataType::Int64, false),
            Field::new("name", DataType::Utf8, false),
        ]));
        let right_schema_reordered = Arc::new(arrow::datatypes::Schema::new(vec![
            Field::new("name", DataType::Utf8, false),
            Field::new("id", DataType::Int64, false),
        ]));
        let left = RecordBatch::try_new(
            left_schema,
            vec![
                Arc::new(Int64Array::from(vec![1, 2])),
                Arc::new(StringArray::from(vec!["a", "b"])),
            ],
        )
        .unwrap();
        let right = RecordBatch::try_new(
            right_schema_reordered,
            vec![
                Arc::new(StringArray::from(vec!["b", "a"])),
                Arc::new(Int64Array::from(vec![2, 1])),
            ],
        )
        .unwrap();

        let diff = arrow_diff_rows(&[left.clone()], &[right], 10).unwrap();
        assert_eq!(diff.symmetric_diff_count, 0);

        // Divergent schema: additive column with non-null values is detected via column union
        let evolved_schema = Arc::new(arrow::datatypes::Schema::new(vec![
            Field::new("name", DataType::Utf8, false),
            Field::new("extra", DataType::Int64, true),
            Field::new("id", DataType::Int64, false),
        ]));
        let evolved = RecordBatch::try_new(
            evolved_schema.clone(),
            vec![
                Arc::new(StringArray::from(vec!["a", "b"])),
                Arc::new(Int64Array::from(vec![Some(10), Some(20)])),
                Arc::new(Int64Array::from(vec![1, 2])),
            ],
        )
        .unwrap();
        let diff_evolved = arrow_diff_rows(&[evolved], &[left.clone()], 10).unwrap();
        assert_eq!(diff_evolved.left_only_count, 2);
        assert_eq!(diff_evolved.right_only_count, 2);
        assert_eq!(diff_evolved.symmetric_diff_count, 4);

        // Additive nullable column with all NULL values matches missing column in EXCEPT ALL semantics
        let evolved_nulls = RecordBatch::try_new(
            evolved_schema,
            vec![
                Arc::new(StringArray::from(vec!["a", "b"])),
                Arc::new(Int64Array::from(vec![None, None])),
                Arc::new(Int64Array::from(vec![1, 2])),
            ],
        )
        .unwrap();
        let diff_nulls = arrow_diff_rows(&[evolved_nulls], &[left], 10).unwrap();
        assert_eq!(diff_nulls.symmetric_diff_count, 0);
    }

    #[test]
    fn build_diff_projections_handles_additive_removed_and_widened_columns() {
        use iceage_storage::iceberg::{IcebergField, IcebergSchema};

        let ms = IcebergSchema {
            schema_type: "struct".into(),
            schema_id: 0,
            fields: vec![
                IcebergField {
                    id: 1,
                    name: "id".into(),
                    required: true,
                    field_type: serde_json::json!("int"),
                    doc: None,
                },
                IcebergField {
                    id: 2,
                    name: "amount".into(),
                    required: false,
                    field_type: serde_json::json!("double"),
                    doc: None,
                },
                IcebergField {
                    id: 3,
                    name: "legacy".into(),
                    required: false,
                    field_type: serde_json::json!("long"),
                    doc: None,
                },
            ],
        };
        let bs = IcebergSchema {
            schema_type: "struct".into(),
            schema_id: 1,
            fields: vec![
                IcebergField {
                    id: 1,
                    name: "id".into(),
                    required: true,
                    field_type: serde_json::json!("long"),
                    doc: None,
                },
                IcebergField {
                    id: 2,
                    name: "amount".into(),
                    required: false,
                    field_type: serde_json::json!("double"),
                    doc: None,
                },
                IcebergField {
                    id: 4,
                    name: "tag".into(),
                    required: false,
                    field_type: serde_json::json!("string"),
                    doc: None,
                },
            ],
        };

        let (left_proj, right_proj) = build_diff_projections(&bs, &ms).unwrap();
        assert_eq!(
            left_proj,
            "CAST(`id` AS STRING) AS `id`, `amount`, `tag`, CAST(NULL AS BIGINT) AS `legacy`"
        );
        assert_eq!(
            right_proj,
            "CAST(`id` AS STRING) AS `id`, `amount`, CAST(NULL AS STRING) AS `tag`, `legacy`"
        );
    }

    #[test]
    fn spark_connect_uri_conversion() {
        assert_eq!(
            spark_connect_uri_to_http("sc://127.0.0.1:15051").unwrap(),
            "http://127.0.0.1:15051"
        );
        assert_eq!(
            spark_connect_uri_to_http("sc+tls://sail.internal:15002").unwrap(),
            "https://sail.internal:15002"
        );
        assert!(spark_connect_uri_to_http("ftp://bad:123").is_err());
    }

    #[tokio::test]
    #[ignore = "requires live LakeSail at sc://127.0.0.1:15051"]
    async fn live_sail_jobs_count_smoke() {
        let client = SailClient::connect("sc://127.0.0.1:15051").await.unwrap();
        let n = client.sail_jobs_count().await.unwrap();
        assert!(n >= 0);
        let batches = client.sql_query("SELECT 1 AS ok").await.unwrap();
        assert_eq!(extract_scalar_i64(&batches).unwrap(), 1);
        client.release_session().await.unwrap();
    }
}

/// Dropping refs through `CatalogBridge`, with and without a Spark Connect engine, against an
/// in-process REST catalog whose table has a branch and a tag.
#[cfg(test)]
mod drop_ref_tests {
    use super::*;
    use axum::extract::{OriginalUri, State};
    use axum::http::Method;
    use axum::Router;
    use std::sync::{Arc, Mutex};

    type Commits = Arc<Mutex<Vec<serde_json::Value>>>;

    async fn handler(
        State(commits): State<Commits>,
        method: Method,
        OriginalUri(uri): OriginalUri,
        body: axum::body::Bytes,
    ) -> axum::Json<serde_json::Value> {
        if uri.path().ends_with("/v1/config") {
            return axum::Json(serde_json::json!({"defaults": {}, "overrides": {}}));
        }
        if method == Method::POST {
            commits
                .lock()
                .unwrap()
                .push(serde_json::from_slice(&body).unwrap_or_default());
        }
        axum::Json(serde_json::json!({
            "metadata-location": "s3://bucket/ns/t/metadata/2.metadata.json",
            "metadata": {
                "refs": {
                    "main": {"snapshot-id": 1, "type": "branch"},
                    "feat": {"snapshot-id": 2, "type": "branch"},
                    "v1": {"snapshot-id": 1, "type": "tag"}
                }
            }
        }))
    }

    async fn mock_catalog() -> (IcebergRestClient, Commits) {
        let commits: Commits = Arc::new(Mutex::new(Vec::new()));
        let app = Router::new().fallback(handler).with_state(commits.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let rest = IcebergRestClient::new(format!("http://{addr}"), "none", serde_json::json!({}));
        (rest, commits)
    }

    #[tokio::test]
    async fn tags_and_main_are_refused_with_and_without_spark_connect() {
        let (rest, commits) = mock_catalog().await;
        let router = StorageRouter::new(vec![]);
        // Nothing listens on port 1: a call that reached the engine would fail with an
        // execution error, not the refusals checked below.
        let sail = SailClient::connect_lazy("sc://127.0.0.1:1").unwrap();
        for sail in [None, Some(&sail)] {
            let bridge = CatalogBridge {
                catalog_id: "test",
                rest: &rest,
                router: &router,
                sail,
            };
            let err = bridge.drop_branch("ns.t", "v1").await.unwrap_err();
            assert!(
                matches!(err, IceAgeError::Conflict(ref m) if m.contains("is a tag")),
                "sail={}: {err}",
                sail.is_some()
            );
            let err = bridge.drop_branch("ns.t", "main").await.unwrap_err();
            assert!(
                matches!(err, IceAgeError::InvalidInput(_)),
                "sail={}: {err}",
                sail.is_some()
            );
        }
        assert!(
            commits.lock().unwrap().is_empty(),
            "a refused drop reached the catalog"
        );

        // A real branch is dropped, guarded by its current snapshot.
        let bridge = CatalogBridge {
            catalog_id: "test",
            rest: &rest,
            router: &router,
            sail: None,
        };
        bridge.drop_branch("ns.t", "feat").await.unwrap();
        let commits = commits.lock().unwrap().clone();
        assert_eq!(commits.len(), 1);
        assert_eq!(commits[0]["updates"][0]["action"], "remove-snapshot-ref");
        assert_eq!(commits[0]["updates"][0]["ref-name"], "feat");
        assert_eq!(
            commits[0]["requirements"][0]["type"],
            "assert-ref-snapshot-id"
        );
        assert_eq!(commits[0]["requirements"][0]["snapshot-id"], 2);
    }
}
