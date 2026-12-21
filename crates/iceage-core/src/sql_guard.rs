//! Read-only check for SQL that IceAge sends to a Spark Connect engine on a user's behalf (the
//! SQL preview endpoint, and later the MCP server).
//!
//! A query passes only if both checks pass:
//!
//! 1. **It parses as exactly one statement, and that statement is a query.** The parser uses a
//!    dialect that reads string literals the way Spark does (backslash escapes, double quotes as
//!    strings, backticks for identifiers), so a quote trick cannot hide part of the text from it.
//!    Every statement nested anywhere in the tree (for example `WITH x AS (..) INSERT ..`, or an
//!    `INSERT` inside a subquery) must also be a query. Text the parser cannot read is refused:
//!    there is no fallback to a looser dialect, because one that reads quotes differently from
//!    Spark is exactly what a bypass needs.
//! 2. **No write keyword appears anywhere in the text** (as a whole word, in any case, even inside
//!    a string or comment). This catches a mismatch between this parser and the engine's (for
//!    example Spark raw strings `r'..'`). It can refuse a harmless query that contains such a word
//!    in a literal; that is the price of keeping the preview read-only.

use std::ops::ControlFlow;

use sqlparser::ast::{visit_statements, Statement};
use sqlparser::dialect::Dialect;
use sqlparser::parser::Parser;

use crate::error::{IceAgeError, Result};

/// Words that never appear in a read-only query. Statements that can only stand alone (`SET`,
/// `USE`, `ADD`, `LOAD`, `RESET`, ...) are refused by the parse check instead, so common words
/// such as the `replace()` function stay usable.
const WRITE_WORDS: &[&str] = &[
    "INSERT",
    "UPDATE",
    "DELETE",
    "MERGE",
    "UPSERT",
    "CREATE",
    "DROP",
    "ALTER",
    "TRUNCATE",
    "OVERWRITE",
    "GRANT",
    "REVOKE",
    "CALL",
    "EXECUTE",
    "EXEC",
    "MSCK",
    "ANALYZE",
    "OPTIMIZE",
    "VACUUM",
    "RESTORE",
    "CACHE",
    "UNCACHE",
    "REFRESH",
    "COPY",
];

/// Spark SQL's lexical rules, as far as they matter for finding statement boundaries.
#[derive(Debug, Default)]
struct SparkSqlDialect;

impl Dialect for SparkSqlDialect {
    fn is_delimited_identifier_start(&self, ch: char) -> bool {
        // In Spark, "..." is a string literal; only backticks quote identifiers.
        ch == '`'
    }

    fn is_identifier_start(&self, ch: char) -> bool {
        ch.is_ascii_alphanumeric() || ch == '_' || ch == '$'
    }

    fn is_identifier_part(&self, ch: char) -> bool {
        ch.is_ascii_alphanumeric() || ch == '_' || ch == '$'
    }

    fn supports_string_literal_backslash_escape(&self) -> bool {
        true
    }

    fn supports_filter_during_aggregation(&self) -> bool {
        true
    }

    fn supports_numeric_prefix(&self) -> bool {
        true
    }

    fn require_interval_qualifier(&self) -> bool {
        true
    }
}

/// `Ok(())` when `sql` is a single read-only query; otherwise `IceAgeError::InvalidInput` saying
/// why.
pub fn validate_read_only_query(sql: &str) -> Result<()> {
    let refuse = |why: String| {
        Err(IceAgeError::InvalidInput(format!(
            "SQL is not read-only: {why}"
        )))
    };
    if sql.trim().is_empty() {
        return refuse("the query is empty".into());
    }
    if let Some(word) = write_keyword(sql) {
        return refuse(format!("it contains {word}"));
    }
    parse_check(sql)
        .map_err(|why| IceAgeError::InvalidInput(format!("SQL is not read-only: {why}")))
}

/// Check 1 on its own: one statement, a query, with no other statement nested in it.
fn parse_check(sql: &str) -> std::result::Result<(), String> {
    let refuse = Err;
    let statements = match Parser::parse_sql(&SparkSqlDialect, sql) {
        Ok(s) => s,
        Err(e) => return refuse(format!("it could not be parsed as a single query ({e})")),
    };
    if statements.len() != 1 {
        return refuse(format!(
            "expected exactly one statement, found {}",
            statements.len()
        ));
    }
    let mut offending = None;
    let _ = visit_statements(&statements, |s| {
        if matches!(s, Statement::Query(_)) {
            ControlFlow::Continue(())
        } else {
            offending = Some(statement_kind(s));
            ControlFlow::Break(())
        }
    });
    match offending {
        Some(kind) => refuse(format!("it contains a {kind} statement")),
        None => Ok(()),
    }
}

/// The first write keyword in `sql`, matched as a whole word in any case.
fn write_keyword(sql: &str) -> Option<String> {
    sql.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .map(str::to_ascii_uppercase)
        .find(|w| WRITE_WORDS.contains(&w.as_str()))
}

fn statement_kind(s: &Statement) -> String {
    s.to_string()
        .split_whitespace()
        .next()
        .unwrap_or("non-query")
        .to_ascii_uppercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(sql: &str) {
        if let Err(e) = validate_read_only_query(sql) {
            panic!("expected {sql:?} to pass: {e}");
        }
    }

    fn refused(sql: &str) {
        assert!(
            validate_read_only_query(sql).is_err(),
            "expected {sql:?} to be refused"
        );
    }

    #[test]
    fn plain_queries_pass() {
        ok("SELECT * FROM ns.orders LIMIT 10");
        ok("select category, sum(amount) as total from ns.orders group by category order by 2 desc");
        ok("WITH x AS (SELECT 1 AS a) SELECT a FROM x");
        ok("SELECT a FROM t1 UNION ALL SELECT a FROM t2");
        ok("SELECT * FROM (SELECT id FROM ns.t WHERE id IN (SELECT id FROM ns.u)) s");
        ok("SELECT `weird col`, \"a string\", 'it''s', 'esc\\'aped' FROM ns.t;");
        ok("SELECT replace(name, 'a', 'b') AS created_at_label FROM ns.t");
    }

    #[test]
    fn writes_inside_ctes_and_subqueries_are_refused() {
        refused("WITH x AS (SELECT 1) INSERT INTO a.b SELECT * FROM x");
        refused("with x as (select 1) insert overwrite a.b select * from x");
        refused("WITH x AS (SELECT 1) UPDATE a.b SET c = 1");
        refused("WITH x AS (SELECT 1) MERGE INTO a.b USING x ON true WHEN MATCHED THEN DELETE");
        refused("SELECT * FROM (WITH y AS (SELECT 1) INSERT INTO a.b SELECT * FROM y) s");
    }

    #[test]
    fn quote_tricks_are_refused() {
        // Spark reads '\'' as one string; a dialect without backslash escapes would not.
        refused(r"WITH x AS (SELECT '\'' AS c) INSERT INTO a.b SELECT * FROM x");
        // Spark reads "..." as a string, not an identifier.
        refused(r#"WITH x AS (SELECT "\"" AS c) INSERT INTO a.b SELECT * FROM x --") SELECT 1"#);
        // Spark raw string r'\' ends at the second quote.
        refused(r"WITH x AS (SELECT r'\' AS c) INSERT INTO a.b SELECT * FROM x --') SELECT 1");
        // Comments do not hide anything from the keyword check.
        refused("SELECT 1 /* INSERT INTO a.b */");
        // An unterminated literal fails closed.
        refused(r"SELECT 'abc\'");
    }

    /// The parser alone, without the keyword check, sees through Spark's quoting.
    #[test]
    fn parser_alone_refuses_backslash_and_double_quote_tricks() {
        for sql in [
            r"WITH x AS (SELECT '\'' AS c) INSERT INTO a.b SELECT * FROM x",
            r"WITH x AS (SELECT 'a\\' AS c) INSERT INTO a.b SELECT * FROM x",
            r#"WITH x AS (SELECT "\"" AS c) INSERT INTO a.b SELECT * FROM x --") SELECT 1"#,
            r"WITH x AS (SELECT '\'' AS c) MERGE INTO a.b USING x ON true WHEN MATCHED THEN DELETE",
            "SELECT 1; SELECT 2",
        ] {
            assert!(parse_check(sql).is_err(), "parser accepted {sql:?}");
        }
        assert!(parse_check(r"SELECT 'it\'s' AS c FROM t").is_ok());
    }

    #[test]
    fn non_query_statements_are_refused() {
        for sql in [
            "SELECT 1; SELECT 2",
            "SELECT 1; DROP TABLE a.b",
            "DELETE FROM a.b",
            "CREATE TABLE a.b AS SELECT 1",
            "DROP TABLE a.b",
            "ALTER TABLE a.b DROP BRANCH feat",
            "TRUNCATE TABLE a.b",
            "CACHE TABLE a.b",
            "UNCACHE TABLE a.b",
            "REFRESH TABLE a.b",
            "LOAD DATA INPATH '/x' INTO TABLE a.b",
            "SET spark.sql.ansi.enabled = true",
            "RESET",
            "ADD JAR /tmp/x.jar",
            "USE ns",
            "MSCK REPAIR TABLE a.b",
            "ANALYZE TABLE a.b COMPUTE STATISTICS",
            "OPTIMIZE a.b",
            "VACUUM a.b",
            "RESTORE TABLE a.b TO VERSION AS OF 1",
            "EXECUTE IMMEDIATE 'DROP TABLE a.b'",
            "CALL lake.system.rollback_to_snapshot('a.b', 1)",
            "SHOW TABLES",
            "DESCRIBE a.b",
            "EXPLAIN SELECT 1",
            "",
            "   ",
            "SELEC 1",
        ] {
            refused(sql);
        }
    }
}
