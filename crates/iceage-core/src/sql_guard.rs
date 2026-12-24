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
//! Before any of that, the size is capped: at most [`MAX_SQL_PREVIEW_BYTES`] of text and
//! [`MAX_SQL_TOKENS`] tokens. `sqlparser` builds `a + b + ...` and `.. UNION ALL ..` chains as
//! left-deep trees with no depth limit, and parsing, visiting or dropping a deep enough tree
//! overflows the stack, which aborts the whole server. The token cap bounds that depth, the
//! parser's own recursion limit bounds nesting, and the parse runs on a thread with a known
//! stack ([`PARSE_STACK_BYTES`]) at least twice what the cap needs (a test checks this).
//!
//! A text check cannot stop an engine function that has side effects (for example Spark's
//! `reflect()` or a user-defined function); that depends on the engine's configuration.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::ControlFlow;

use sqlparser::ast::{
    visit_relations, visit_statements, Expr, ObjectName, Query, Select, SelectItem, SetExpr,
    Statement, TableFactor, Visit, Visitor,
};
use sqlparser::dialect::Dialect;
use sqlparser::parser::Parser;
use sqlparser::tokenizer::{Token, Tokenizer};

use crate::error::{IceAgeError, Result};

/// Longest SQL text the preview accepts.
pub const MAX_SQL_PREVIEW_BYTES: usize = 64 * 1024;

/// Most tokens (whitespace not counted) the preview accepts. This bounds how deep a tree
/// `sqlparser` can build from a chain of operators or `UNION`s; a query at the cap parses on a
/// 2 MiB stack in a debug build.
pub const MAX_SQL_TOKENS: usize = 3_000;

/// How deeply the parser may recurse into nested expressions and subqueries.
const PARSER_RECURSION_LIMIT: usize = 50;

/// Stack of the thread the parse runs on.
pub const PARSE_STACK_BYTES: usize = 8 << 20;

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
    if sql.len() > MAX_SQL_PREVIEW_BYTES {
        return refuse(format!(
            "the query is {} bytes, over the preview limit of {MAX_SQL_PREVIEW_BYTES}",
            sql.len()
        ));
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

/// Layer 3: [`parse_check_here`] on a thread with a [`PARSE_STACK_BYTES`] stack, so the depth
/// it can reach does not depend on the caller's stack (a tokio worker has 2 MiB). Fails closed if
/// the thread cannot be started or panics.
fn parse_check(sql: &str) -> std::result::Result<(), String> {
    std::thread::scope(|scope| {
        let worker = std::thread::Builder::new()
            .name("iceage-sql-guard".into())
            .stack_size(PARSE_STACK_BYTES)
            .spawn_scoped(scope, || parse_check_here(sql))
            .map_err(|e| format!("the query could not be checked ({e})"))?;
        worker
            .join()
            .unwrap_or_else(|_| Err("the query could not be checked".into()))
    })
}

/// Layer 3 on the current thread: at most [`MAX_SQL_TOKENS`] tokens, then one statement, a
/// query, with no other statement nested in it.
fn parse_check_here(sql: &str) -> std::result::Result<(), String> {
    let statements = parse_statements_here(sql)?;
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
        Some(kind) => Err(format!("it contains a {kind} statement")),
        None => Ok(()),
    }
}

/// Parses `sql` as exactly one statement with Spark's lexical rules, within the token and nesting
/// caps. Must run on a thread with a [`PARSE_STACK_BYTES`] stack.
fn parse_statements_here(sql: &str) -> std::result::Result<Vec<Statement>, String> {
    let refuse = Err;
    let dialect = SparkSqlDialect;
    let tokens = match Tokenizer::new(&dialect, sql).tokenize_with_location() {
        Ok(t) => t,
        Err(e) => return refuse(format!("it could not be parsed as a single query ({e})")),
    };
    let count = tokens
        .iter()
        .filter(|t| !matches!(t.token, Token::Whitespace(_)))
        .count();
    if count > MAX_SQL_TOKENS {
        return refuse(format!(
            "the query has {count} tokens, over the preview limit of {MAX_SQL_TOKENS}; split it up, for example into CTEs"
        ));
    }
    let statements = match Parser::new(&dialect)
        .with_recursion_limit(PARSER_RECURSION_LIMIT)
        .with_tokens_with_locations(tokens)
        .parse_statements()
    {
        Ok(s) => s,
        Err(e) => return refuse(format!("it could not be parsed as a single query ({e})")),
    };
    if statements.len() != 1 {
        return refuse(format!(
            "expected exactly one statement, found {}",
            statements.len()
        ));
    }
    Ok(statements)
}

/// Functions that reach past the query's own inputs: Java reflection, file readers, the
/// engine's identity and secrets. Refused in SQL that only its inputs may feed.
const OUTSIDE_FUNCTIONS: &[&str] = &[
    "reflect",
    "java_method",
    "try_reflect",
    "read_files",
    "read_parquet",
    "read_csv",
    "read_json",
    "read_text",
    "read_orc",
    "read_avro",
    "input_file_name",
    "input_file_block_start",
    "input_file_block_length",
    "current_user",
    "session_user",
    "user",
    "secret",
    "try_secret",
];

/// `Ok(())` when a SQL bundle template is a single read-only query that reads nothing but its
/// own inputs.
///
/// This is the check for SQL that IceAge did not get from a person, such as a fix a model
/// proposes. On top of every rule of [`validate_read_only_query`]:
/// - every table it reads is one of its `{{alias}}` placeholders, or a CTE defined in the query
///   (no other table, catalog, path or `information_schema`);
/// - no table-valued function or other table factor that names something outside the query;
/// - no qualified function (`catalog.db.fn`) and none of [`OUTSIDE_FUNCTIONS`].
///
/// A function registered in the engine under a plain name cannot be told from a built-in by the
/// text alone; that depends on the engine's configuration.
pub fn validate_input_only_query(template: &str, aliases: &[String]) -> Result<()> {
    let sql = substitute_placeholders(template);
    validate_read_only_query(&sql)?;
    let allowed: BTreeSet<String> = aliases.iter().map(|a| placeholder_name(a)).collect();
    std::thread::scope(|scope| {
        let worker = std::thread::Builder::new()
            .name("iceage-sql-inputs".into())
            .stack_size(PARSE_STACK_BYTES)
            .spawn_scoped(scope, || inputs_only_here(&sql, &allowed))
            .map_err(|e| format!("the query could not be checked ({e})"))?;
        worker
            .join()
            .unwrap_or_else(|_| Err("the query could not be checked".into()))
    })
    .map_err(|why| IceAgeError::InvalidInput(format!("SQL reads more than its inputs: {why}")))
}

fn inputs_only_here(sql: &str, allowed: &BTreeSet<String>) -> std::result::Result<(), String> {
    let statements = parse_statements_here(sql)?;
    let mut check = InputsOnly {
        allowed,
        scopes: Vec::new(),
        cte_bodies: Vec::new(),
        refused: None,
    };
    let _ = statements.visit(&mut check);
    match check.refused {
        Some(why) => Err(why),
        None => Ok(()),
    }
}

/// An identifier as the engine resolves it: unquoted names are case-insensitive.
fn ident_key(i: &sqlparser::ast::Ident) -> String {
    if i.quote_style.is_some() {
        i.value.clone()
    } else {
        i.value.to_ascii_lowercase()
    }
}

/// Refuses every table that is not an input placeholder or a CTE in scope where it is read.
///
/// A CTE name is in scope in the body of the query that defines it, in the bodies of the CTEs
/// defined after it in the same `WITH`, and in its own body only under `WITH RECURSIVE`. Read
/// anywhere else, the same name is a real table: `WITH t AS (SELECT * FROM t)` reads table `t`.
struct InputsOnly<'a> {
    allowed: &'a BTreeSet<String>,
    /// CTE names in scope, one entry per query being visited.
    scopes: Vec<Vec<String>>,
    /// The scope of each CTE body seen so far, by the address of its query in the tree.
    cte_bodies: Vec<(*const Query, Vec<String>)>,
    refused: Option<String>,
}

impl InputsOnly<'_> {
    fn refuse(&mut self, why: String) -> ControlFlow<()> {
        self.refused = Some(why);
        ControlFlow::Break(())
    }
}

impl Visitor for InputsOnly<'_> {
    type Break = ();

    fn pre_visit_query(&mut self, query: &Query) -> ControlFlow<()> {
        let here = query as *const Query;
        let outer = self
            .cte_bodies
            .iter()
            .find(|(p, _)| *p == here)
            .map(|(_, s)| s.clone())
            .or_else(|| self.scopes.last().cloned())
            .unwrap_or_default();
        let mut scope = outer;
        if let Some(with) = &query.with {
            for cte in &with.cte_tables {
                let name = ident_key(&cte.alias.name);
                let mut body = scope.clone();
                if with.recursive {
                    body.push(name.clone());
                }
                self.cte_bodies.push((&*cte.query as *const Query, body));
                scope.push(name);
            }
        }
        self.scopes.push(scope);
        // Allow only the query shapes whose tables are visited as table factors. `TABLE x`
        // (`SetExpr::Table`) names a table as plain text, so it is refused like any other shape.
        if let Some(why) = unsupported_set_expr(&query.body) {
            return self.refuse(why);
        }
        ControlFlow::Continue(())
    }

    fn post_visit_query(&mut self, _query: &Query) -> ControlFlow<()> {
        self.scopes.pop();
        ControlFlow::Continue(())
    }

    fn pre_visit_table_factor(&mut self, factor: &TableFactor) -> ControlFlow<()> {
        match factor {
            TableFactor::Table { name, args, .. } => {
                if args.is_some() {
                    return self.refuse(format!("{name} is called as a table function"));
                }
                let key = (name.0.len() == 1).then(|| ident_key(&name.0[0]));
                let in_scope = |k: &String| {
                    self.scopes.last().is_some_and(|s| s.contains(k))
                        || self.allowed.contains(&k.to_ascii_lowercase())
                };
                match key {
                    Some(k) if in_scope(&k) => ControlFlow::Continue(()),
                    _ => self.refuse(format!(
                        "it reads {name}, which is not one of its {{{{inputs}}}}"
                    )),
                }
            }
            TableFactor::Derived { .. }
            | TableFactor::NestedJoin { .. }
            | TableFactor::Pivot { .. }
            | TableFactor::Unpivot { .. } => ControlFlow::Continue(()),
            other => {
                let kind = other.to_string();
                let kind = kind.split_whitespace().next().unwrap_or("table factor");
                self.refuse(format!(
                    "it reads from {kind}, which is not one of its inputs"
                ))
            }
        }
    }

    fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
        if let Expr::Function(f) = expr {
            if f.name.0.len() != 1 {
                return self.refuse(format!("it calls {}, a qualified function", f.name));
            }
            let name = f.name.0[0].value.to_ascii_lowercase();
            if OUTSIDE_FUNCTIONS.contains(&name.as_str()) {
                return self.refuse(format!(
                    "it calls {name}(), which reaches outside its inputs"
                ));
            }
        }
        ControlFlow::Continue(())
    }
}

/// Why a query body is not a shape the inputs-only check can see into, if it is not.
fn unsupported_set_expr(body: &SetExpr) -> Option<String> {
    match body {
        SetExpr::Select(_) | SetExpr::Query(_) | SetExpr::Values(_) => None,
        SetExpr::SetOperation { left, right, .. } => {
            unsupported_set_expr(left).or_else(|| unsupported_set_expr(right))
        }
        SetExpr::Table(t) => Some(format!(
            "it reads TABLE {}, which is not one of its {{{{inputs}}}}",
            t.table_name.as_deref().unwrap_or("?")
        )),
        other => {
            let kind = other.to_string();
            let kind = kind
                .split_whitespace()
                .next()
                .unwrap_or("statement")
                .to_string();
            Some(format!("it uses {kind}, which is not a plain query"))
        }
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

/// Columns of each input that a SQL bundle template reads, by input alias.
///
/// `template` is the bundle's SQL with `{{alias}}` placeholders for its inputs; `aliases` are the
/// manifest's input aliases. Every alias is a key in the result (an input the query never reads
/// has an empty set). Column names are lower-cased. A `SELECT *` or `alias.*` adds `"*"`. Columns
/// that cannot be attributed to one input (an unqualified column when the query reads several
/// inputs, a qualifier that is not a table in the query) go under the key `"?"`.
///
/// This is a best-effort reading of the query text, not a planner: a CTE or subquery is traced to
/// the one input it reads, and an output alias such as `SUM(x) AS total` is not counted as a
/// column. It does not run the query. Errors if the template does not parse as one query.
pub fn columns_used_by_input(
    template: &str,
    aliases: &[String],
) -> Result<BTreeMap<String, BTreeSet<String>>> {
    let sql = substitute_placeholders(template);
    let aliases = aliases.to_vec();
    std::thread::scope(|scope| {
        let worker = std::thread::Builder::new()
            .name("iceage-sql-columns".into())
            .stack_size(PARSE_STACK_BYTES)
            .spawn_scoped(scope, || columns_used_here(&sql, &aliases))
            .map_err(|e| format!("the query could not be analysed ({e})"))?;
        worker
            .join()
            .unwrap_or_else(|_| Err("the query could not be analysed".into()))
    })
    .map_err(|why| IceAgeError::InvalidInput(format!("cannot read the columns used: {why}")))
}

/// Table-name prefix standing in for a `{{alias}}` placeholder while the query is parsed.
const INPUT_PREFIX: &str = "__iceage_in_";
/// Key for columns that cannot be attributed to one input.
pub const UNRESOLVED_COLUMNS_KEY: &str = "?";

fn placeholder_name(alias: &str) -> String {
    let clean: String = alias
        .trim()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    format!("{INPUT_PREFIX}{clean}").to_ascii_lowercase()
}

/// Replaces each `{{ alias }}` with a plain table name.
fn substitute_placeholders(template: &str) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        let Some(len) = rest[start + 2..].find("}}") else {
            break;
        };
        out.push_str(&rest[..start]);
        out.push_str(&placeholder_name(&rest[start + 2..start + 2 + len]));
        rest = &rest[start + 2 + len + 2..];
    }
    out.push_str(rest);
    out
}

fn columns_used_here(
    sql: &str,
    aliases: &[String],
) -> std::result::Result<BTreeMap<String, BTreeSet<String>>, String> {
    let statements = parse_statements_here(sql)?;
    let Some(Statement::Query(query)) = statements.first() else {
        return Err("it is not a query".into());
    };
    let mut collector = ColumnCollector {
        by_placeholder: aliases
            .iter()
            .map(|a| (placeholder_name(a), a.clone()))
            .collect(),
        ..Default::default()
    };
    let _ = query.visit(&mut collector);
    Ok(collector.finish(aliases))
}

/// One walk over the query that records what the columns are resolved against afterwards.
#[derive(Default)]
struct ColumnCollector {
    /// Placeholder table name -> input alias.
    by_placeholder: BTreeMap<String, String>,
    /// CTE name -> inputs it reads.
    ctes: BTreeMap<String, BTreeSet<String>>,
    /// Qualifier (table alias, table name, CTE or subquery alias) -> inputs behind it.
    sources: BTreeMap<String, BTreeSet<String>>,
    /// Qualifiers that name an input table directly (not through a CTE or subquery).
    direct: BTreeSet<String>,
    /// Names given by `expr AS name` that are not a plain re-export of a column.
    output_aliases: BTreeSet<String>,
    /// `(qualifier, column)` of every column reference.
    refs: Vec<(Option<String>, String)>,
    /// `*` and `qualifier.*` with the inputs read by the select they are in.
    wildcards: Vec<(Option<String>, BTreeSet<String>)>,
}

impl ColumnCollector {
    fn relation_inputs(&self, name: &ObjectName) -> BTreeSet<String> {
        let Some(last) = name.0.last() else {
            return BTreeSet::new();
        };
        let key = last.value.to_ascii_lowercase();
        if let Some(alias) = self.by_placeholder.get(&key) {
            return BTreeSet::from([alias.clone()]);
        }
        self.ctes.get(&key).cloned().unwrap_or_default()
    }

    fn inputs_within<T: Visit>(&self, node: &T) -> BTreeSet<String> {
        let mut found = BTreeSet::new();
        let _ = visit_relations(node, |name| {
            found.extend(self.relation_inputs(name));
            ControlFlow::<()>::Continue(())
        });
        found
    }

    fn is_input_table(&self, name: &ObjectName) -> bool {
        name.0.last().is_some_and(|i| {
            self.by_placeholder
                .contains_key(&i.value.to_ascii_lowercase())
        })
    }

    fn collect_selects<'q>(body: &'q SetExpr, out: &mut Vec<&'q Select>) {
        match body {
            SetExpr::Select(s) => out.push(s),
            SetExpr::SetOperation { left, right, .. } => {
                Self::collect_selects(left, out);
                Self::collect_selects(right, out);
            }
            _ => {}
        }
    }

    fn finish(self, aliases: &[String]) -> BTreeMap<String, BTreeSet<String>> {
        let mut out: BTreeMap<String, BTreeSet<String>> = aliases
            .iter()
            .map(|a| (a.clone(), BTreeSet::new()))
            .collect();
        let mut add = |input: Option<&String>, col: &str| {
            let key = input.map_or(UNRESOLVED_COLUMNS_KEY, String::as_str);
            out.entry(key.to_string()).or_default().insert(col.into());
        };
        let referenced: BTreeSet<&String> = self.sources.values().flatten().collect();
        let only_input = (referenced.len() == 1).then(|| *referenced.iter().next().unwrap());
        for (qualifier, col) in &self.refs {
            match qualifier {
                Some(q) => match self.sources.get(q) {
                    // A name the query defines itself (`SUM(x) AS total`) is not an input column.
                    Some(_) if !self.direct.contains(q) && self.output_aliases.contains(col) => {}
                    Some(ins) if ins.len() == 1 => add(ins.iter().next(), col),
                    Some(ins) if ins.is_empty() => {}
                    _ => add(None, col),
                },
                None if self.output_aliases.contains(col) => {}
                None => add(only_input, col),
            }
        }
        for (qualifier, from) in &self.wildcards {
            let inputs = match qualifier {
                Some(q) => self.sources.get(q).unwrap_or(from),
                None => from,
            };
            if inputs.is_empty() {
                add(None, "*");
            }
            for input in inputs {
                add(Some(input), "*");
            }
        }
        out.retain(|k, cols| k.as_str() != UNRESOLVED_COLUMNS_KEY || !cols.is_empty());
        out
    }
}

impl Visitor for ColumnCollector {
    type Break = ();

    fn pre_visit_query(&mut self, query: &Query) -> ControlFlow<()> {
        if let Some(with) = &query.with {
            for cte in &with.cte_tables {
                let inputs = self.inputs_within(&*cte.query);
                self.ctes
                    .insert(cte.alias.name.value.to_ascii_lowercase(), inputs);
            }
        }
        let mut selects = Vec::new();
        Self::collect_selects(&query.body, &mut selects);
        for select in selects {
            let from = self.inputs_within(&select.from);
            for item in &select.projection {
                match item {
                    SelectItem::Wildcard(_) => self.wildcards.push((None, from.clone())),
                    SelectItem::QualifiedWildcard(name, _) => {
                        let q = name.0.last().map(|i| i.value.to_ascii_lowercase());
                        self.wildcards.push((q, from.clone()));
                    }
                    SelectItem::ExprWithAlias { expr, alias } => {
                        let name = alias.value.to_ascii_lowercase();
                        let reexport = match expr {
                            Expr::Identifier(i) => i.value.eq_ignore_ascii_case(&name),
                            Expr::CompoundIdentifier(p) => p
                                .last()
                                .is_some_and(|i| i.value.eq_ignore_ascii_case(&name)),
                            _ => false,
                        };
                        if !reexport {
                            self.output_aliases.insert(name);
                        }
                    }
                    SelectItem::UnnamedExpr(_) => {}
                }
            }
        }
        ControlFlow::Continue(())
    }

    fn pre_visit_table_factor(&mut self, factor: &TableFactor) -> ControlFlow<()> {
        match factor {
            TableFactor::Table { name, alias, .. } => {
                let qualifier = alias
                    .as_ref()
                    .map(|a| a.name.value.clone())
                    .or_else(|| name.0.last().map(|i| i.value.clone()))
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                let inputs = self.relation_inputs(name);
                if self.is_input_table(name) {
                    self.direct.insert(qualifier.clone());
                }
                self.sources.entry(qualifier).or_default().extend(inputs);
            }
            TableFactor::Derived {
                subquery,
                alias: Some(alias),
                ..
            } => {
                let inputs = self.inputs_within(&**subquery);
                self.sources
                    .entry(alias.name.value.to_ascii_lowercase())
                    .or_default()
                    .extend(inputs);
            }
            _ => {}
        }
        ControlFlow::Continue(())
    }

    fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
        match expr {
            Expr::Identifier(id) => self.refs.push((None, id.value.to_ascii_lowercase())),
            Expr::CompoundIdentifier(parts) if parts.len() >= 2 => {
                let col = parts[parts.len() - 1].value.to_ascii_lowercase();
                let qualifier = parts[parts.len() - 2].value.to_ascii_lowercase();
                self.refs.push((Some(qualifier), col));
            }
            _ => {}
        }
        ControlFlow::Continue(())
    }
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
    fn input_only_queries_read_nothing_but_their_inputs() {
        let al = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let pass = |sql: &str, a: &[&str]| {
            if let Err(e) = validate_input_only_query(sql, &al(a)) {
                panic!("expected {sql:?} to pass: {e}");
            }
        };
        let refuse = |sql: &str, a: &[&str]| {
            assert!(
                validate_input_only_query(sql, &al(a)).is_err(),
                "expected {sql:?} to be refused"
            );
        };
        pass(
            "SELECT day, SUM(amount / 100.0) AS usd FROM {{payments}} GROUP BY day",
            &["payments"],
        );
        pass(
            "WITH c AS (SELECT customer_id, segment FROM (SELECT customer_id, segment, \
             ROW_NUMBER() OVER (PARTITION BY customer_id ORDER BY updated_at DESC) rn \
             FROM {{customers}}) WHERE rn = 1) SELECT p.day, c.segment, SUM(p.amount) \
             FROM {{payments}} p JOIN c ON p.customer_id = c.customer_id GROUP BY p.day, c.segment",
            &["payments", "customers"],
        );
        pass("SELECT * FROM {{ payments }}", &["payments"]);
        // Another table, catalog, schema or path.
        refuse(
            "SELECT amount FROM {{src}} UNION ALL SELECT salary FROM hr.payroll",
            &["src"],
        );
        refuse("SELECT * FROM payroll", &["src"]);
        refuse(
            "SELECT * FROM {{src}} JOIN lake.hr.payroll p ON true",
            &["src"],
        );
        refuse("SELECT * FROM parquet.`s3://bucket/secret/`", &["src"]);
        refuse("SELECT * FROM information_schema.tables", &["src"]);
        refuse("SELECT * FROM {{other}}", &["src"]);
        refuse(
            "SELECT * FROM {{src}} WHERE x IN (SELECT id FROM hr.people)",
            &["src"],
        );
        // Table functions and functions that reach outside.
        refuse("SELECT * FROM range(10)", &["src"]);
        refuse("SELECT * FROM read_files('s3://b/k')", &["src"]);
        refuse(
            "SELECT reflect('java.lang.System', 'getenv', 'HOME') FROM {{src}}",
            &["src"],
        );
        refuse(
            "SELECT java_method('java.lang.System', 'exit', 0) FROM {{src}}",
            &["src"],
        );
        refuse("SELECT cat.db.my_udf(amount) FROM {{src}}", &["src"]);
        refuse("SELECT current_user() FROM {{src}}", &["src"]);
        // Everything validate_read_only_query refuses is still refused.
        refuse("SELECT * FROM {{src}}; DROP TABLE t", &["src"]);
        refuse("SELECT * FROM {{src}} /* x */", &["src"]);
        refuse("SELECT * FROM {{src}} -- x", &["src"]);
        refuse("INSERT INTO t SELECT * FROM {{src}}", &["src"]);
        // A CTE may not hide a table outside the inputs.
        refuse(
            "WITH x AS (SELECT * FROM hr.payroll) SELECT * FROM x",
            &["src"],
        );
        // `TABLE x` names a table as text, not as a table factor: refused anywhere.
        refuse(
            "WITH x AS (TABLE hr.payroll) SELECT salary AS amount FROM x",
            &["src"],
        );
        refuse("SELECT * FROM {{src}} UNION ALL TABLE hr.payroll", &["src"]);
        refuse("TABLE {{src}}", &["src"]);
        refuse(
            "SELECT * FROM (SELECT * FROM {{src}} UNION TABLE hr.payroll) t",
            &["src"],
        );
        // A CTE name read where that CTE is not in scope is a real table of that name.
        refuse(
            "WITH payroll AS (SELECT * FROM payroll) SELECT * FROM payroll",
            &["src"],
        );
        refuse(
            "SELECT * FROM (WITH payroll AS (SELECT * FROM {{src}}) SELECT * FROM payroll) a \
             JOIN payroll b ON true",
            &["src"],
        );
        refuse(
            "WITH a AS (SELECT * FROM b), b AS (SELECT * FROM {{src}}) SELECT * FROM a",
            &["src"],
        );
        refuse(
            "WITH \"P\" AS (SELECT * FROM {{src}}) SELECT * FROM p",
            &["src"],
        );
        // In scope: later CTEs, the body, subqueries of the body, and a recursive CTE itself.
        pass(
            "WITH a AS (SELECT * FROM {{src}}), b AS (SELECT * FROM a) SELECT * FROM b",
            &["src"],
        );
        pass(
            "WITH a AS (SELECT * FROM {{src}}) SELECT * FROM a WHERE id IN (SELECT id FROM a)",
            &["src"],
        );
        pass(
            "WITH RECURSIVE r AS (SELECT id FROM {{src}} UNION ALL SELECT id + 1 FROM r WHERE id < 3) \
             SELECT * FROM r",
            &["src"],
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

    /// `SELECT 1 + 1 + ...`: 2 tokens, then 2 per extra term.
    fn plus_chain(terms: usize) -> String {
        format!("SELECT 1{}", " + 1".repeat(terms))
    }

    /// `SELECT 1 UNION ALL SELECT 1 ...`: 2 tokens, then 4 per extra branch.
    fn union_chain(branches: usize) -> String {
        format!("SELECT 1{}", " UNION ALL SELECT 1".repeat(branches))
    }

    /// Run `f` on a thread with a stack of `bytes`.
    fn on_stack<T: Send + 'static>(bytes: usize, f: impl FnOnce() -> T + Send + 'static) -> T {
        std::thread::Builder::new()
            .stack_size(bytes)
            .spawn(f)
            .expect("spawn")
            .join()
            .expect("no panic")
    }

    /// Run `f` on a thread with a 2 MiB stack, the size of a tokio worker's.
    fn on_small_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
        on_stack(2 << 20, f)
    }

    const OVERFLOW_CHILD_ENV: &str = "ICEAGE_SQL_GUARD_OVERFLOW_CHILD";
    const OVERFLOW_TERMS: usize = 100_000;

    /// The unguarded parse, run in a child process by
    /// `uncapped_deep_chains_overflow_a_small_stack` (a stack overflow aborts the process).
    #[test]
    #[ignore = "run in a child process by uncapped_deep_chains_overflow_a_small_stack"]
    fn overflow_child() {
        let Ok(kind) = std::env::var(OVERFLOW_CHILD_ENV) else {
            return;
        };
        let sql = if kind == "union" {
            union_chain(OVERFLOW_TERMS)
        } else {
            plus_chain(OVERFLOW_TERMS)
        };
        on_small_stack(move || {
            let parsed = Parser::parse_sql(&SparkSqlDialect, &sql);
            if let Ok(statements) = &parsed {
                let _ = visit_statements(statements, |_| ControlFlow::<()>::Continue(()));
            }
            drop(parsed);
        });
    }

    /// Reproduces the crash the caps prevent: without them, one long chain from a Viewer would
    /// abort the server.
    #[test]
    fn uncapped_deep_chains_overflow_a_small_stack() {
        let exe = std::env::current_exe().expect("test binary");
        for kind in ["plus", "union"] {
            let out = std::process::Command::new(&exe)
                .args([
                    "--ignored",
                    "--exact",
                    "sql_guard::tests::overflow_child",
                    "--test-threads=1",
                ])
                .env(OVERFLOW_CHILD_ENV, kind)
                .output()
                .expect("run child");
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(
                !out.status.success() && stderr.contains("overflowed its stack"),
                "{kind}: an uncapped parse of {OVERFLOW_TERMS} terms no longer overflows a 2 MiB \
                 stack; the caps may be loosened, but check before changing them"
            );
        }
    }

    #[test]
    fn chains_at_the_cap_pass_with_room_to_spare_and_longer_ones_are_refused() {
        let cases = [
            (
                plus_chain((MAX_SQL_TOKENS - 2) / 2),
                plus_chain((MAX_SQL_TOKENS - 2) / 2 + 1),
            ),
            (
                union_chain((MAX_SQL_TOKENS - 2) / 4),
                union_chain((MAX_SQL_TOKENS - 2) / 4 + 1),
            ),
        ];
        for (at_cap, over) in cases {
            // The parse itself runs on the guard thread, so a chain at the cap must fit in half
            // of that stack: a 2x margin. (A debug build on Linux needs more than 2 MiB for it,
            // which is why the parse never runs on the caller's tokio worker.)
            let sql = at_cap.clone();
            assert_eq!(
                on_stack(PARSE_STACK_BYTES / 2, move || parse_check_here(&sql)),
                Ok(())
            );
            // Called from a tokio-sized stack, as the server does, the public check passes.
            let sql = at_cap.clone();
            assert!(on_small_stack(move || validate_read_only_query(&sql)).is_ok());
            let sql = over.clone();
            let why = on_small_stack(move || parse_check_here(&sql)).unwrap_err();
            assert!(why.contains("tokens"), "{why}");
            assert!(validate_read_only_query(&over).is_err());
        }
    }

    #[test]
    fn oversized_and_deeply_nested_queries_are_refused_before_they_can_crash() {
        // Longer than the byte cap: refused before tokenizing, even from a small stack.
        let huge = plus_chain(OVERFLOW_TERMS);
        let err = on_small_stack(move || validate_read_only_query(&huge))
            .unwrap_err()
            .to_string();
        assert!(err.contains("bytes"), "{err}");
        let long_string = format!("SELECT '{}' AS s", "a".repeat(MAX_SQL_PREVIEW_BYTES));
        refused(&long_string);
        // Nesting is bounded by the parser's recursion limit.
        let nested = |n: usize| format!("SELECT {}1{}", "(".repeat(n), ")".repeat(n));
        ok(&nested(10));
        let deep = nested(PARSER_RECURSION_LIMIT + 10);
        let why = on_small_stack(move || parse_check_here(&deep)).unwrap_err();
        assert!(why.contains("ecursion"), "{why}");
    }

    fn used(sql: &str, aliases: &[&str]) -> BTreeMap<String, Vec<String>> {
        let aliases: Vec<String> = aliases.iter().map(|a| a.to_string()).collect();
        columns_used_by_input(sql, &aliases)
            .unwrap()
            .into_iter()
            .map(|(k, v)| (k, v.into_iter().collect()))
            .collect()
    }

    fn cols(list: &[&str]) -> Vec<String> {
        list.iter().map(|c| c.to_string()).collect()
    }

    #[test]
    fn columns_used_join_with_table_aliases() {
        let got = used(
            "SELECT p.id, p.amount, c.region FROM {{payments}} p \
             JOIN {{ customers }} AS c ON p.customer_id = c.id WHERE p.status = 'ok'",
            &["payments", "customers"],
        );
        assert_eq!(
            got["payments"],
            cols(&["amount", "customer_id", "id", "status"])
        );
        assert_eq!(got["customers"], cols(&["id", "region"]));
        assert!(!got.contains_key("?"));
    }

    #[test]
    fn columns_used_cte_with_window_function_and_one_input() {
        let got = used(
            "WITH ranked AS (\
               SELECT user_id, amount, \
                 ROW_NUMBER() OVER (PARTITION BY user_id ORDER BY created_at DESC) AS rn \
               FROM {{payments}}) \
             SELECT user_id, amount FROM ranked WHERE rn = 1 ORDER BY amount",
            &["payments"],
        );
        // `rn` is defined by the query, so it is not a column of `payments`.
        assert_eq!(got["payments"], cols(&["amount", "created_at", "user_id"]));
    }

    #[test]
    fn columns_used_select_star_and_qualified_star() {
        let got = used("SELECT * FROM {{payments}}", &["payments"]);
        assert_eq!(got["payments"], cols(&["*"]));
        let got = used(
            "SELECT p.*, c.region FROM {{payments}} p JOIN {{customers}} c ON p.cid = c.id",
            &["payments", "customers"],
        );
        assert_eq!(got["payments"], cols(&["*", "cid"]));
        assert_eq!(got["customers"], cols(&["id", "region"]));
    }

    #[test]
    fn columns_used_unqualified_with_several_inputs_is_unresolved() {
        let got = used(
            "SELECT a.x, y FROM {{one}} a JOIN {{two}} b ON a.k = b.k",
            &["one", "two"],
        );
        assert_eq!(got["one"], cols(&["k", "x"]));
        assert_eq!(got["two"], cols(&["k"]));
        assert_eq!(got["?"], cols(&["y"]));
    }

    #[test]
    fn columns_used_subquery_and_unread_input() {
        let got = used(
            "SELECT s.total FROM (SELECT SUM(amount) AS total FROM {{payments}}) s",
            &["payments", "unused"],
        );
        assert_eq!(got["payments"], cols(&["amount"]));
        assert!(got["unused"].is_empty());
    }

    #[test]
    fn columns_used_rejects_text_that_is_not_one_query() {
        let aliases = vec!["payments".to_string()];
        assert!(columns_used_by_input("SELECT * FROM {{payments}}; SELECT 1", &aliases).is_err());
        assert!(columns_used_by_input("not sql at all (", &aliases).is_err());
    }
}
