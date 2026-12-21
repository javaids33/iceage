//! SQL for the playground, run by GlueSQL over in-memory tables.
//!
//! The native product runs transforms on LakeSail (Spark SQL). GlueSQL speaks a smaller dialect, so
//! before running a query the playground:
//! - binds `{{alias}}` placeholders to the input tables, with the same validation as the native
//!   `render_bound_sql` (known alias, no unquoted `;`);
//! - accepts only a single `SELECT`;
//! - rewrites the few Spark spellings the demo needs: `DOUBLE` becomes `FLOAT` (both 64-bit),
//!   `ROUND(x, n)` becomes `ROUND(x * 10^n) / 10^n`, and backtick identifiers become quoted ones.

use std::collections::BTreeMap;
use std::ops::ControlFlow;

use gluesql_core::prelude::{Glue, Payload, Value};
use gluesql_core::store::StoreMut;
use gluesql_memory_storage::MemoryStorage;
use regex::Regex;
use sqlparser::ast::{
    visit_expressions_mut, visit_relations_mut, DataType, Expr, FunctionArg, FunctionArgExpr,
    FunctionArguments, Ident, ObjectName, Statement, Value as SqlValue,
};
use sqlparser::dialect::PostgreSqlDialect;
use sqlparser::parser::Parser;

use iceage_core::security::{validate_alias, validate_identifier};
use iceage_core::{IceAgeError, Result};

use crate::model::{Cell, Field, Row};

/// A table made available to a query under `name` (an Iceberg-style `ns.table` name).
pub struct InputTable<'a> {
    pub fields: &'a [Field],
    pub rows: &'a [Row],
}

#[derive(Debug, Clone)]
pub struct QueryOutput {
    pub columns: Vec<String>,
    /// Iceberg type per column, from the values (`None` when every value is NULL).
    pub types: Vec<Option<&'static str>>,
    pub rows: Vec<Row>,
}

/// Replace `{{alias}}` with the input table names. Mirrors the native `render_bound_sql`
/// checks; the playground has no `VERSION AS OF`, the caller passes the pinned rows instead.
pub fn bind_placeholders(query: &str, inputs: &BTreeMap<String, String>) -> Result<String> {
    let re = Regex::new(r"\{\{([^}]*)\}\}").expect("valid placeholder regex");
    let mut out = String::with_capacity(query.len() + 32);
    let mut last_end = 0;
    for cap in re.captures_iter(query) {
        let m = cap.get(0).expect("whole match");
        out.push_str(&query[last_end..m.start()]);
        let raw_alias = cap.get(1).expect("group 1").as_str().trim();
        validate_alias(raw_alias)?;
        let table = inputs.get(raw_alias).ok_or_else(|| {
            IceAgeError::InvalidInput(format!("unknown input alias {{{{{raw_alias}}}}}"))
        })?;
        validate_identifier(table, true)?;
        out.push_str(table);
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
    Ok(out)
}

/// Run one `SELECT` over `tables` (keyed by the names the query uses, e.g. `raw.orders`).
pub fn run_select(sql: &str, tables: &BTreeMap<String, InputTable<'_>>) -> Result<QueryOutput> {
    if has_unquoted_semicolon(sql.trim().trim_end_matches(';')) {
        return Err(IceAgeError::Security(
            "unquoted ';' (multi-statement SQL) is not allowed".into(),
        ));
    }
    let dialect = PostgreSqlDialect {};
    let mut statements = Parser::parse_sql(&dialect, &backticks_to_quotes(sql))
        .map_err(|e| IceAgeError::InvalidInput(format!("SQL parse error: {e}")))?;
    if statements.len() != 1 || !matches!(statements[0], Statement::Query(_)) {
        return Err(IceAgeError::InvalidInput(
            "the playground runs one SELECT statement at a time".into(),
        ));
    }

    // Map `ns.table` to an internal single-part name GlueSQL can hold.
    let internal: BTreeMap<String, String> = tables
        .keys()
        .enumerate()
        .map(|(i, name)| {
            (
                name.to_ascii_lowercase(),
                format!("t{i}_{}", sanitize(name)),
            )
        })
        .collect();
    let mut unknown: Option<String> = None;
    let _ = visit_relations_mut(&mut statements, |rel: &mut ObjectName| {
        let full = rel
            .0
            .iter()
            .map(|p| p.value.clone())
            .collect::<Vec<_>>()
            .join(".")
            .to_ascii_lowercase();
        match internal.get(&full) {
            Some(name) => *rel = ObjectName(vec![Ident::new(name.clone())]),
            None => {
                if unknown.is_none() {
                    unknown = Some(full);
                }
            }
        }
        ControlFlow::<()>::Continue(())
    });
    if let Some(name) = unknown {
        return Err(IceAgeError::NotFound(format!(
            "table {name} is not in the playground catalog"
        )));
    }

    let mut rewrite_error: Option<String> = None;
    let _ = visit_expressions_mut(&mut statements, |expr: &mut Expr| {
        if let Err(e) = adapt_expr(expr) {
            rewrite_error.get_or_insert(e);
        }
        ControlFlow::<()>::Continue(())
    });
    if let Some(e) = rewrite_error {
        return Err(IceAgeError::InvalidInput(e));
    }
    let query_sql = statements[0].to_string();

    let mut glue = Glue::new(MemoryStorage::default());
    for (name, t) in tables {
        let internal_name = &internal[&name.to_ascii_lowercase()];
        let cols = t
            .fields
            .iter()
            .map(|f| {
                format!(
                    "\"{}\" {}",
                    f.name.replace('"', ""),
                    glue_type(&f.field_type)
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        run_glue(&mut glue, &format!("CREATE TABLE {internal_name} ({cols})"))?;
        // Rows whose cells already have their column's type go straight into storage, which is
        // what INSERT would store, without printing and re-parsing them as SQL. Anything else
        // takes the INSERT path, so GlueSQL's own casting and errors still apply.
        if let Some(rows) = typed_rows(t) {
            glue.storage
                .append_data(internal_name, rows)
                .map_err(|e| IceAgeError::TransformFailed(format!("SQL error: {e}")))?;
            continue;
        }
        for chunk in t.rows.chunks(200) {
            let values = chunk
                .iter()
                .map(|r| {
                    let cells = r.iter().map(sql_literal).collect::<Vec<_>>().join(", ");
                    format!("({cells})")
                })
                .collect::<Vec<_>>()
                .join(", ");
            run_glue(
                &mut glue,
                &format!("INSERT INTO {internal_name} VALUES {values}"),
            )?;
        }
    }

    let payloads = run_glue(&mut glue, &query_sql)?;
    match payloads.into_iter().next() {
        Some(Payload::Select { labels, rows }) => {
            let rows: Vec<Row> = rows
                .into_iter()
                .map(|r| r.into_iter().map(from_glue).collect())
                .collect();
            let types = (0..labels.len())
                .map(|i| {
                    rows.iter()
                        .filter_map(|r| r.get(i).and_then(Cell::iceberg_type))
                        .next()
                })
                .collect();
            Ok(QueryOutput {
                columns: labels,
                types,
                rows,
            })
        }
        Some(Payload::SelectMap(_)) => Err(IceAgeError::InvalidInput(
            "schemaless SELECT results are not supported".into(),
        )),
        _ => Err(IceAgeError::InvalidInput(
            "the playground runs one SELECT statement at a time".into(),
        )),
    }
}

fn run_glue(glue: &mut Glue<MemoryStorage>, sql: &str) -> Result<Vec<Payload>> {
    glue.execute(sql)
        .map_err(|e| IceAgeError::TransformFailed(format!("SQL error: {e}")))
}

fn sanitize(name: &str) -> String {
    name.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect::<String>()
        .to_ascii_lowercase()
}

fn glue_type(iceberg: &str) -> &'static str {
    match iceberg {
        "long" | "int" => "INT",
        "double" | "float" => "FLOAT",
        "boolean" => "BOOLEAN",
        _ => "TEXT",
    }
}

/// The rows as GlueSQL values, if every cell maps exactly onto its column's type (an integer in a
/// FLOAT column is widened, as INSERT does). `None` sends the table through INSERT instead.
fn typed_rows(t: &InputTable<'_>) -> Option<Vec<Vec<Value>>> {
    let types: Vec<&str> = t.fields.iter().map(|f| glue_type(&f.field_type)).collect();
    t.rows
        .iter()
        .map(|r| {
            if r.len() != types.len() {
                return None;
            }
            r.iter()
                .zip(&types)
                .map(|(c, ty)| match (c, *ty) {
                    (Cell::Null, _) => Some(Value::Null),
                    (Cell::Int(i), "INT") => Some(Value::I64(*i)),
                    (Cell::Int(i), "FLOAT") => Some(Value::F64(*i as f64)),
                    (Cell::Float(f), "FLOAT") if f.is_finite() => Some(Value::F64(*f)),
                    (Cell::Float(f), "FLOAT") if !f.is_finite() => Some(Value::Null),
                    (Cell::Bool(b), "BOOLEAN") => Some(Value::Bool(*b)),
                    (Cell::Str(s), "TEXT") => Some(Value::Str(s.clone())),
                    _ => None,
                })
                .collect()
        })
        .collect()
}

fn sql_literal(c: &Cell) -> String {
    match c {
        Cell::Null => "NULL".into(),
        Cell::Bool(b) => if *b { "TRUE" } else { "FALSE" }.into(),
        Cell::Int(i) => i.to_string(),
        Cell::Float(f) if f.is_finite() => format!("{f:?}"),
        Cell::Float(_) => "NULL".into(),
        Cell::Str(s) => format!("'{}'", s.replace('\'', "''")),
    }
}

fn from_glue(v: Value) -> Cell {
    match v {
        Value::Null => Cell::Null,
        Value::Bool(b) => Cell::Bool(b),
        Value::I8(x) => Cell::Int(x.into()),
        Value::I16(x) => Cell::Int(x.into()),
        Value::I32(x) => Cell::Int(x.into()),
        Value::I64(x) => Cell::Int(x),
        Value::I128(x) => i64::try_from(x)
            .map(Cell::Int)
            .unwrap_or(Cell::Float(x as f64)),
        Value::U8(x) => Cell::Int(x.into()),
        Value::U16(x) => Cell::Int(x.into()),
        Value::U32(x) => Cell::Int(x.into()),
        Value::U64(x) => i64::try_from(x)
            .map(Cell::Int)
            .unwrap_or(Cell::Float(x as f64)),
        Value::U128(x) => i64::try_from(x)
            .map(Cell::Int)
            .unwrap_or(Cell::Float(x as f64)),
        Value::F32(x) => Cell::Float(x.into()),
        Value::F64(x) => Cell::Float(x),
        Value::Decimal(d) => d
            .to_string()
            .parse::<f64>()
            .map(Cell::Float)
            .unwrap_or_else(|_| Cell::Str(d.to_string())),
        Value::Str(s) => Cell::Str(s),
        other => Cell::Str(String::from(&other)),
    }
}

/// Rewrite the Spark spellings GlueSQL lacks.
fn adapt_expr(expr: &mut Expr) -> std::result::Result<(), String> {
    match expr {
        Expr::Cast { data_type, .. } => {
            if matches!(
                data_type,
                DataType::Double | DataType::DoublePrecision | DataType::Float8 | DataType::Real
            ) {
                *data_type = DataType::Float64;
            }
        }
        Expr::Function(f) if f.name.to_string().eq_ignore_ascii_case("round") => {
            if let FunctionArguments::List(list) = &f.args {
                if list.args.len() == 2 {
                    let digits = match &list.args[1] {
                        FunctionArg::Unnamed(FunctionArgExpr::Expr(Expr::Value(
                            SqlValue::Number(n, _),
                        ))) => n
                            .to_string()
                            .parse::<u32>()
                            .map_err(|_| format!("ROUND digits must be 0..9, got {n}"))?,
                        _ => return Err("ROUND(x, n) needs a literal n".into()),
                    };
                    if digits > 9 {
                        return Err(format!("ROUND digits must be 0..9, got {digits}"));
                    }
                    let FunctionArg::Unnamed(FunctionArgExpr::Expr(inner)) = &list.args[0] else {
                        return Err("ROUND(x, n) needs an expression".into());
                    };
                    let scale = format!("{:.1}", 10f64.powi(digits as i32));
                    let rewritten = format!("(ROUND(({inner}) * {scale}) / {scale})");
                    *expr = Parser::new(&PostgreSqlDialect {})
                        .try_with_sql(&rewritten)
                        .and_then(|mut p| p.parse_expr())
                        .map_err(|e| format!("could not adapt ROUND: {e}"))?;
                }
            }
        }
        _ => {}
    }
    Ok(())
}

/// Spark quotes identifiers with backticks; GlueSQL's parser wants double quotes.
fn backticks_to_quotes(sql: &str) -> String {
    let mut out = String::with_capacity(sql.len());
    let mut in_single = false;
    for c in sql.chars() {
        match c {
            '\'' => {
                in_single = !in_single;
                out.push(c);
            }
            '`' if !in_single => out.push('"'),
            _ => out.push(c),
        }
    }
    out
}

/// Same scan as the native `has_unquoted_semicolon`.
pub fn has_unquoted_semicolon(sql: &str) -> bool {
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
            q @ (b'"' | b'`') => {
                i += 1;
                while i < bytes.len() {
                    if bytes[i] == q {
                        if i + 1 < bytes.len() && bytes[i + 1] == q {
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
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if i + 1 < bytes.len() && bytes[i + 1] == b'*' => {
                i += 2;
                while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(bytes.len());
            }
            b';' => return true,
            _ => i += 1,
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn orders() -> (Vec<Field>, Vec<Row>) {
        let f = |id, n: &str, t: &str| Field {
            id,
            name: n.into(),
            field_type: t.into(),
            required: true,
        };
        let fields = vec![
            f(1, "order_id", "long"),
            f(2, "day", "string"),
            f(3, "amount", "double"),
            f(4, "region", "string"),
        ];
        let rows = vec![
            vec![
                Cell::Int(1001),
                Cell::Str("2026-12-18".into()),
                Cell::Float(120.0),
                Cell::Str("us-east".into()),
            ],
            vec![
                Cell::Int(1002),
                Cell::Str("2026-12-18".into()),
                Cell::Float(280.0),
                Cell::Str("eu-west".into()),
            ],
            vec![
                Cell::Int(1003),
                Cell::Str("2026-12-19".into()),
                Cell::Float(450.0),
                Cell::Str("it's".into()),
            ],
        ];
        (fields, rows)
    }

    fn run(sql: &str) -> Result<QueryOutput> {
        let (fields, rows) = orders();
        let mut tables = BTreeMap::new();
        tables.insert(
            "raw.orders".to_string(),
            InputTable {
                fields: &fields,
                rows: &rows,
            },
        );
        let mut inputs = BTreeMap::new();
        inputs.insert("orders".to_string(), "raw.orders".to_string());
        run_select(&bind_placeholders(sql, &inputs)?, &tables)
    }

    #[test]
    fn typed_rows_store_what_insert_stores() {
        let f = |id, n: &str, t: &str| Field {
            id,
            name: n.into(),
            field_type: t.into(),
            required: false,
        };
        let fields = vec![
            f(1, "id", "long"),
            f(2, "amount", "double"),
            f(3, "name", "string"),
            f(4, "ok", "boolean"),
        ];
        let rows = vec![
            vec![
                Cell::Int(1),
                Cell::Float(12.345),
                Cell::Str("it's".into()),
                Cell::Bool(true),
            ],
            vec![Cell::Int(-7), Cell::Int(3), Cell::Null, Cell::Bool(false)],
            vec![
                Cell::Null,
                Cell::Float(f64::NAN),
                Cell::Str(String::new()),
                Cell::Null,
            ],
        ];
        let t = InputTable {
            fields: &fields,
            rows: &rows,
        };
        let cols = "id INT, amount FLOAT, name TEXT, ok BOOLEAN";
        let mut direct = Glue::new(MemoryStorage::default());
        run_glue(&mut direct, &format!("CREATE TABLE t ({cols})")).unwrap();
        direct
            .storage
            .append_data("t", typed_rows(&t).expect("all cells typed"))
            .unwrap();
        let mut insert = Glue::new(MemoryStorage::default());
        run_glue(&mut insert, &format!("CREATE TABLE t ({cols})")).unwrap();
        let values = rows
            .iter()
            .map(|r| {
                format!(
                    "({})",
                    r.iter().map(sql_literal).collect::<Vec<_>>().join(", ")
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        run_glue(&mut insert, &format!("INSERT INTO t VALUES {values}")).unwrap();
        let q = "SELECT id, amount, name, ok, amount * 2 AS twice FROM t ORDER BY id";
        assert_eq!(
            run_glue(&mut direct, q).unwrap(),
            run_glue(&mut insert, q).unwrap()
        );
        // A cell that does not match its column's type goes through INSERT instead.
        let odd = vec![vec![
            Cell::Str("x".into()),
            Cell::Null,
            Cell::Null,
            Cell::Null,
        ]];
        let t = InputTable {
            fields: &fields,
            rows: &odd,
        };
        assert!(typed_rows(&t).is_none());
    }

    #[test]
    fn spark_style_aggregate_with_cast_double_and_round() {
        let out = run("SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue, CAST(ROUND(SUM(amount) / COUNT(*), 2) AS DOUBLE) AS avg_order_value FROM {{orders}} GROUP BY day ORDER BY day").unwrap();
        assert_eq!(
            out.columns,
            vec!["day", "orders", "revenue", "avg_order_value"]
        );
        assert_eq!(
            out.types,
            vec![Some("string"), Some("long"), Some("double"), Some("double")]
        );
        assert_eq!(
            out.rows[0],
            vec![
                Cell::Str("2026-12-18".into()),
                Cell::Int(2),
                Cell::Float(400.0),
                Cell::Float(200.0)
            ]
        );
    }

    #[test]
    fn null_cast_backticks_and_quotes() {
        let out = run("SELECT `day`, CAST(NULL AS DOUBLE) AS revenue FROM {{orders}} WHERE region <> 'it''s' ORDER BY `day`").unwrap();
        assert_eq!(out.rows.len(), 2);
        assert_eq!(out.types[1], None);
        assert!(out.rows.iter().all(|r| r[1].is_null()));
    }

    #[test]
    fn rejects_non_select_multi_statement_and_unknown_alias() {
        assert!(run("DELETE FROM {{orders}}").is_err());
        assert!(run("SELECT * FROM {{orders}}; DROP TABLE x").is_err());
        assert!(run("SELECT * FROM {{missing}}").is_err());
        assert!(run("SELECT * FROM other.table").is_err());
    }
    #[test]
    fn joins_coalesce_substr_and_mixed_arithmetic() {
        let (of, orows) = orders();
        let rf = vec![
            Field {
                id: 1,
                name: "order_id".into(),
                field_type: "long".into(),
                required: true,
            },
            Field {
                id: 2,
                name: "amount".into(),
                field_type: "double".into(),
                required: true,
            },
        ];
        let rrows = vec![vec![Cell::Int(1001), Cell::Float(20.0)]];
        let mut tables = BTreeMap::new();
        tables.insert(
            "raw.orders".to_string(),
            InputTable {
                fields: &of,
                rows: &orows,
            },
        );
        tables.insert(
            "raw.refunds".to_string(),
            InputTable {
                fields: &rf,
                rows: &rrows,
            },
        );
        let good = run_select("SELECT o.day AS day, SUBSTR(o.day, 1, 7) AS month, COUNT(*) AS orders, CAST(SUM(o.amount - COALESCE(r.amount, 0.0)) AS DOUBLE) AS net, CAST(SUM(COALESCE(r.amount, 0.0)) AS DOUBLE) AS refunds, SUM(2 * o.amount) AS twice FROM raw.orders o LEFT JOIN raw.refunds r ON r.order_id = o.order_id GROUP BY o.day ORDER BY day", &tables).unwrap();
        assert_eq!(good.rows.len(), 2, "{:?}", good.rows);
        assert_eq!(good.rows[0][3], Cell::Float(380.0), "{:?}", good.rows);
        assert_eq!(good.rows[0][1], Cell::Str("2026-12".into()));
        let bad = run_select("SELECT o.day AS day, CAST(SUM(o.amount) - SUM(r.amount) AS DOUBLE) AS net FROM raw.orders o LEFT JOIN raw.refunds r ON r.order_id = o.order_id GROUP BY o.day ORDER BY day", &tables).unwrap();
        assert!(bad.rows[1][1].is_null(), "{:?}", bad.rows);
        let inner = run_select("SELECT o.region, COUNT(*) AS n, CAST(ROUND(SUM(o.amount) / COUNT(*), 2) AS DOUBLE) AS avg FROM raw.orders o JOIN raw.refunds r ON r.order_id = o.order_id WHERE o.region <> 'x' GROUP BY o.region", &tables).unwrap();
        assert_eq!(inner.rows.len(), 1, "{:?}", inner.rows);
    }
}
