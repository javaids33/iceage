//! Read-only check for SQL that IceAge sends to a Spark Connect engine on a user's behalf (the
//! SQL preview endpoint, and later the MCP server).
//!
//! A query passes only if all of these pass. Each is a separate layer, so a gap in one (a parser
//! that reads the text differently from the engine) is caught by another:
//!
//! 1. **Lexical rules.** No comment of any kind: `--`, `/*` and `*/` are refused anywhere in the
//!    text, even inside a string, and `#` outside a string literal. Engines disagree on comments
//!    (Sail does not nest `/* */`, sqlparser does), and that disagreement can hide a statement.
//!    Every string literal must be closed, read with Spark's rules (backslash escapes, `"..."` as a
//!    string, `r'...'` raw strings, backtick identifiers). The first token must be `SELECT`,
//!    `WITH`, `VALUES` or `(`.
//! 2. **No statement verb appears anywhere in the text** ([`WRITE_WORDS`], whole words, any case,
//!    even inside a string). This can refuse a harmless query that contains such a word, for
//!    example the `replace()` function or a column named `comment`; that is the price of keeping
//!    the preview read-only.
//! 3. **It parses as exactly one statement, and that statement is a query**, with every
//!    statement nested anywhere in the tree also a query (so `WITH x AS (..) INSERT ..` or an
//!    `INSERT` in a subquery is refused). The parser reads quotes the way Spark does. Text it
//!    cannot read is refused; there is no fallback to a looser dialect.
//!
//! A text check cannot stop an engine function that has side effects (for example Spark's
//! `reflect()` or a user-defined function); that depends on the engine's configuration.

use std::ops::ControlFlow;

use sqlparser::ast::{visit_statements, Statement};
use sqlparser::dialect::Dialect;
use sqlparser::parser::Parser;

use crate::error::{IceAgeError, Result};

/// Words that never appear in a read-only query: every Spark, Delta and Iceberg statement verb
/// that is not `SELECT`, `WITH`, `VALUES`, `SHOW`, `DESCRIBE` or `EXPLAIN`.
pub const WRITE_WORDS: &[&str] = &[
    "INSERT",
    "UPDATE",
    "DELETE",
    "MERGE",
    "UPSERT",
    "REPLACE",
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
    "REPAIR",
    "ANALYZE",
    "OPTIMIZE",
    "VACUUM",
    "RESTORE",
    "CACHE",
    "UNCACHE",
    "CLEAR",
    "REFRESH",
    "COPY",
    "SET",
    "UNSET",
    "RESET",
    "USE",
    "ADD",
    "LIST",
    "LOAD",
    "DECLARE",
    "COMMENT",
    "LOCK",
    "UNLOCK",
    "CONVERT",
    "CLONE",
    "FSCK",
    "GENERATE",
    "REORG",
    "SYNC",
    "UNDROP",
    "EXPORT",
    "IMPORT",
    "INSTALL",
    "ATTACH",
    "DETACH",
    "KILL",
    "SHUTDOWN",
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
    lexical_check(sql)
        .map_err(|why| IceAgeError::InvalidInput(format!("SQL is not read-only: {why}")))?;
    if let Some(word) = write_keyword(sql) {
        return refuse(format!("it contains {word}"));
    }
    parse_check(sql)
        .map_err(|why| IceAgeError::InvalidInput(format!("SQL is not read-only: {why}")))
}

/// Layer 1: no comments, closed string literals (Spark's rules) and a query as the first token.
fn lexical_check(sql: &str) -> std::result::Result<(), String> {
    for marker in ["--", "/*", "*/"] {
        if sql.contains(marker) {
            return Err(format!("comments are not allowed (found {marker:?})"));
        }
    }
    let chars: Vec<char> = sql.chars().collect();
    let is_ident = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match c {
            '\'' | '"' => {
                // `r'..'` / `R".."` is a raw string when the r starts a token: no escapes.
                let raw = i >= 1
                    && matches!(chars[i - 1], 'r' | 'R')
                    && (i < 2 || !is_ident(chars[i - 2]));
                let mut j = i + 1;
                loop {
                    match chars.get(j) {
                        None => return Err("a string literal is not closed".into()),
                        Some('\\') if !raw => j += 2,
                        Some(&q) if q == c => break,
                        Some(_) => j += 1,
                    }
                }
                i = j + 1;
            }
            '`' => {
                let mut j = i + 1;
                loop {
                    match chars.get(j) {
                        None => return Err("a quoted identifier is not closed".into()),
                        Some('`') if chars.get(j + 1) == Some(&'`') => j += 2,
                        Some('`') => break,
                        Some(_) => j += 1,
                    }
                }
                i = j + 1;
            }
            '#' => return Err("comments are not allowed (found \"#\")".into()),
            _ => i += 1,
        }
    }
    let head = sql.trim_start();
    let first: String = head.chars().take_while(|c| is_ident(*c)).collect();
    let starts_ok = head.starts_with('(')
        || ["SELECT", "WITH", "VALUES"].contains(&first.to_ascii_uppercase().as_str());
    if !starts_ok {
        return Err("it must start with SELECT, WITH, VALUES or (".into());
    }
    Ok(())
}

/// Layer 3 on its own: one statement, a query, with no other statement nested in it.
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
        ok("SELECT translate(name, 'a', 'b') AS created_at_label FROM ns.t");
        ok("VALUES (1, 'a'), (2, 'b')");
        ok("(SELECT 1) UNION (SELECT 2)");
        ok("SELECT '#tag', \"a#b\" FROM ns.t");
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

    /// Sail closes `/* /* */` at the first `*/`; sqlparser nests. A payload that sqlparser reads
    /// as one comment ran a REPLACE TABLE on Sail 0.8.0.
    const NESTED_COMMENT_PAYLOAD: &str =
        "/* /* */* */ REPLACE TABLE ns.t USING parquet AS SELECT 1 AS x -- */ SELECT 1";

    #[test]
    fn nested_comment_payload_is_refused_by_every_layer() {
        let err = validate_read_only_query(NESTED_COMMENT_PAYLOAD).unwrap_err();
        assert!(
            err.to_string().contains("comments are not allowed"),
            "{err}"
        );
        assert!(lexical_check(NESTED_COMMENT_PAYLOAD).is_err());
        assert_eq!(
            write_keyword(NESTED_COMMENT_PAYLOAD).as_deref(),
            Some("REPLACE")
        );
    }

    #[test]
    fn every_verb_in_the_comment_trick_is_refused() {
        let statements = [
            "REPLACE TABLE ns.t USING parquet AS SELECT 1 AS x",
            "CREATE OR REPLACE TABLE ns.t AS SELECT 1 AS x",
            "INSERT INTO ns.t SELECT 1",
            "SET spark.sql.ansi.enabled = true",
            "RESET",
            "USE ns",
            "ADD JAR /tmp/x.jar",
            "LIST JAR",
            "LOAD DATA INPATH '/x' INTO TABLE ns.t",
            "MSCK REPAIR TABLE ns.t",
            "REPAIR TABLE ns.t",
            "DECLARE VARIABLE v INT",
            "COMMENT ON TABLE ns.t IS 'x'",
            "REFRESH TABLE ns.t",
            "CACHE TABLE ns.t",
            "UNCACHE TABLE ns.t",
            "CLEAR CACHE",
            "DROP TABLE ns.t",
            "TRUNCATE TABLE ns.t",
            "CALL lake.system.rollback_to_snapshot('ns.t', 1)",
        ];
        for stmt in statements {
            assert!(write_keyword(stmt).is_some(), "no verb found in {stmt:?}");
            for wrapped in [
                format!("/* /* */* */ {stmt} -- */ SELECT 1"),
                format!("SELECT 1 -- \n{stmt}"),
                format!("SELECT 1 # \n{stmt}"),
                format!("SELECT 1 /* */ ; {stmt}"),
                stmt.to_string(),
            ] {
                refused(&wrapped);
            }
        }
    }

    #[test]
    fn lexical_rules() {
        assert!(lexical_check("SELECT 1 -- note").is_err());
        assert!(lexical_check("SELECT 1 /* note */").is_err());
        assert!(lexical_check("SELECT 1 */").is_err());
        assert!(
            lexical_check("SELECT '--' AS x").is_err(),
            "markers are refused even in strings"
        );
        assert!(lexical_check("SELECT 1 # note").is_err());
        assert!(lexical_check("SELECT '#' AS x").is_ok());
        assert!(lexical_check(r"SELECT 'it\'s # not a comment' AS x").is_ok());
        assert!(
            lexical_check(r"SELECT 'a\' # x").is_err(),
            "unterminated: the quote is escaped"
        );
        assert!(
            lexical_check(r"SELECT r'a\' # x").is_err(),
            "raw string ends, then a comment"
        );
        assert!(lexical_check("SELECT `a``#b` FROM t").is_ok());
        assert!(lexical_check("SELECT 'open").is_err());
        assert!(lexical_check("SHOW TABLES").is_err());
        assert!(lexical_check("  with x as (select 1) select * from x").is_ok());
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
