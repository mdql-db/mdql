//! Execute parsed queries over in-memory rows.

use std::cmp::Ordering;
use std::collections::HashMap;

use regex::Regex;

use crate::errors::MdqlError;
use crate::model::{Row, Value};
use crate::query_parser::*;
use crate::schema::Schema;

pub fn execute_query(
    query: &SelectQuery,
    rows: &[Row],
    schema: &Schema,
) -> crate::errors::Result<(Vec<Row>, Vec<String>)> {
    if let Some(ref sub) = query.subquery {
        let (sub_rows, _sub_cols) = execute_inner_with_schema(sub, rows, None, Some(schema))?;
        return execute_inner_with_schema(query, &sub_rows, None, Some(schema));
    }
    execute_inner_with_schema(query, rows, None, Some(schema))
}

/// Execute a SELECT against a loaded database, resolving the subqueries in its
/// WHERE clause and projection first.
///
/// Every path that runs a SELECT over a whole database goes through here: the
/// executor for a direct query, `loader::materialize_view` for a view, and the
/// CTE and subquery materializers below, so a subquery resolves the same way
/// wherever it is written. Views and CTEs used to dispatch straight to
/// `execute_query`, which sees one table and cannot resolve a subquery against
/// the others — the subquery collapsed to NULL and the view returned no rows,
/// with no error.
pub fn execute_select(
    query: &SelectQuery,
    tables: &Tables,
    foreign_keys: &[crate::database::ForeignKey],
) -> crate::errors::Result<(Vec<Row>, Vec<String>)> {
    let mut query = if query_has_subqueries(query) {
        let mut q = query.clone();
        materialize_subqueries(&mut q, tables)?;
        std::borrow::Cow::Owned(q)
    } else {
        std::borrow::Cow::Borrowed(query)
    };
    let query = query.to_mut();

    if !query.joins.is_empty() {
        crate::query_join::resolve_fk_joins(query, foreign_keys)?;
        return execute_join_query(query, tables);
    }

    // `execute_query` resolves a FROM-subquery itself, against the rows of the
    // table the subquery reads.
    let source = query.subquery.as_ref().map_or(&query.table, |sub| &sub.table);
    let (schema, rows) = tables.get(source).ok_or_else(|| {
        MdqlError::QueryExecution(format!("table '{}' not found in database", source))
    })?;
    execute_query(query, rows, schema)
}

/// Deprecated alias for [`execute_select`], without foreign keys.
pub fn materialize_cte(
    query: &SelectQuery,
    tables: &Tables,
) -> crate::errors::Result<(Vec<Row>, Vec<String>)> {
    execute_select(query, tables, &[])
}

pub type Tables = std::collections::HashMap<String, (Schema, Vec<Row>)>;

pub fn query_has_subqueries(q: &SelectQuery) -> bool {
    if let Some(ref wc) = q.where_clause {
        if where_has_subquery(wc) { return true; }
    }
    if let ColumnList::Named(ref exprs) = q.columns {
        for se in exprs {
            match se {
                SelectExpr::Expr { expr, .. } => {
                    if expr_has_subquery(expr) { return true; }
                }
                SelectExpr::Aggregate { arg_expr: Some(e), .. } => {
                    if expr_has_subquery(e) { return true; }
                }
                _ => {}
            }
        }
    }
    false
}

fn where_has_subquery(wc: &WhereClause) -> bool {
    match wc {
        WhereClause::BoolOp(bop) => where_has_subquery(&bop.left) || where_has_subquery(&bop.right),
        WhereClause::Comparison(cmp) => {
            cmp.left_expr.as_ref().map_or(false, |e| expr_has_subquery(e))
                || cmp.right_expr.as_ref().map_or(false, |e| expr_has_subquery(e))
        }
    }
}

fn expr_has_subquery(expr: &Expr) -> bool {
    match expr {
        Expr::Subquery(_) => true,
        Expr::BinaryOp { left, right, .. } => expr_has_subquery(left) || expr_has_subquery(right),
        Expr::UnaryMinus(inner) => expr_has_subquery(inner),
        Expr::Case { whens, else_expr } => {
            whens.iter().any(|(c, e)| where_has_subquery(c) || expr_has_subquery(e))
                || else_expr.as_ref().map_or(false, |e| expr_has_subquery(e))
        }
        _ => false,
    }
}

pub fn materialize_subqueries(
    query: &mut SelectQuery,
    tables: &Tables,
) -> crate::errors::Result<()> {
    if let Some(ref mut wc) = query.where_clause {
        materialize_in_where(wc, tables)?;
    }
    if let ColumnList::Named(ref mut exprs) = query.columns {
        for se in exprs.iter_mut() {
            match se {
                SelectExpr::Expr { ref mut expr, .. } => {
                    materialize_in_expr(expr, tables)?;
                }
                SelectExpr::Aggregate { ref mut arg_expr, .. } => {
                    if let Some(ref mut e) = arg_expr {
                        materialize_in_expr(e, tables)?;
                    }
                }
                _ => {}
            }
        }
    }
    Ok(())
}

fn materialize_in_where(wc: &mut WhereClause, tables: &Tables) -> crate::errors::Result<()> {
    match wc {
        WhereClause::BoolOp(ref mut bop) => {
            materialize_in_where(&mut bop.left, tables)?;
            materialize_in_where(&mut bop.right, tables)?;
        }
        WhereClause::Comparison(ref mut cmp) => {
            if let Some(ref mut expr) = cmp.left_expr {
                materialize_in_expr(expr, tables)?;
            }
            if let Some(ref mut expr) = cmp.right_expr {
                if let Expr::Subquery(ref sq) = expr {
                    let (rows, _cols) = execute_select(sq, tables, &[])?;
                    if cmp.op == CmpOp::In {
                        let values: Vec<SqlValue> = rows.iter()
                            .filter_map(|r| r.values().next())
                            .map(|v| value_to_sql_value(v))
                            .collect();
                        cmp.value = Some(SqlValue::List(values.clone()));
                        cmp.right_expr = None;
                    } else {
                        let val = rows.first()
                            .and_then(|r| r.values().next())
                            .map(|v| value_to_sql_value(v))
                            .unwrap_or(SqlValue::Null);
                        *expr = Expr::Literal(val);
                    }
                } else {
                    materialize_in_expr(expr, tables)?;
                }
            }
        }
    }
    Ok(())
}

fn materialize_in_expr(expr: &mut Expr, tables: &Tables) -> crate::errors::Result<()> {
    match expr {
        Expr::Subquery(ref sq) => {
            let (rows, _cols) = execute_select(sq, tables, &[])?;
            let val = rows.first()
                .and_then(|r| r.values().next())
                .map(|v| value_to_sql_value(v))
                .unwrap_or(SqlValue::Null);
            *expr = Expr::Literal(val);
        }
        Expr::BinaryOp { ref mut left, ref mut right, .. } => {
            materialize_in_expr(left, tables)?;
            materialize_in_expr(right, tables)?;
        }
        Expr::UnaryMinus(ref mut inner) => {
            materialize_in_expr(inner, tables)?;
        }
        Expr::Case { ref mut whens, ref mut else_expr } => {
            for (ref mut cond, ref mut result) in whens.iter_mut() {
                materialize_in_where(cond, tables)?;
                materialize_in_expr(result, tables)?;
            }
            if let Some(ref mut e) = else_expr {
                materialize_in_expr(e, tables)?;
            }
        }
        _ => {}
    }
    Ok(())
}

pub(crate) fn value_to_sql_value(v: &Value) -> SqlValue {
    use Value;
    match v {
        Value::String(s) => SqlValue::String(s.clone()),
        Value::Int(n) => SqlValue::Int(*n),
        Value::Float(f) => SqlValue::Float(*f),
        Value::Bool(b) => SqlValue::Int(if *b { 1 } else { 0 }),
        // Dates/datetimes round-trip through their canonical ISO string, which
        // the comparison engine coerces back to a date when matched against a
        // date column. Without this a subquery over a date column (e.g.
        // `WHERE modified IN (SELECT MAX(modified) ...)`) collapsed to NULL.
        Value::Date(_) | Value::DateTime(_) => SqlValue::String(v.to_display_string()),
        Value::Null | Value::List(_) | Value::Dict(_) => SqlValue::Null,
    }
}

#[allow(dead_code)]
pub(crate) fn execute_query_indexed(
    query: &SelectQuery,
    rows: &[Row],
    schema: &Schema,
    index: Option<&crate::index::TableIndex>,
    searcher: Option<&crate::search::TableSearcher>,
) -> crate::errors::Result<(Vec<Row>, Vec<String>)> {
    // Pre-compute FTS results for any LIKE clauses on section columns
    let fts_results = if let (Some(ref wc), Some(searcher)) = (&query.where_clause, searcher) {
        collect_fts_results(wc, schema, searcher)
    } else {
        HashMap::new()
    };

    execute_with_fts(query, rows, index, &fts_results, Some(schema))
}

#[allow(dead_code)]
fn collect_fts_results(
    clause: &WhereClause,
    schema: &Schema,
    searcher: &crate::search::TableSearcher,
) -> HashMap<(String, String), std::collections::HashSet<String>> {
    let mut results = HashMap::new();
    collect_fts_results_inner(clause, schema, searcher, &mut results);
    results
}

#[allow(dead_code)]
fn collect_fts_results_inner(
    clause: &WhereClause,
    schema: &Schema,
    searcher: &crate::search::TableSearcher,
    results: &mut HashMap<(String, String), std::collections::HashSet<String>>,
) {
    match clause {
        WhereClause::Comparison(cmp) => {
            if (cmp.op == CmpOp::Like || cmp.op == CmpOp::NotLike) && schema.sections.contains_key(&cmp.column) {
                if let Some(SqlValue::String(pattern)) = &cmp.value {
                    // Strip SQL wildcards for Tantivy query
                    let search_term = pattern.replace('%', " ").replace('_', " ").trim().to_string();
                    if !search_term.is_empty() {
                        if let Ok(paths) = searcher.search(&search_term, Some(&cmp.column)) {
                            let key = (cmp.column.clone(), pattern.clone());
                            results.insert(key, paths.into_iter().collect());
                        }
                    }
                }
            }
        }
        WhereClause::BoolOp(bop) => {
            collect_fts_results_inner(&bop.left, schema, searcher, results);
            collect_fts_results_inner(&bop.right, schema, searcher, results);
        }
    }
}

type FtsResults = HashMap<(String, String), std::collections::HashSet<String>>;

/// Column order for `SELECT *`.
///
/// A `Row` is a `HashMap`, whose iteration order is seeded per map, so reading
/// the columns off the rows gave a different order on every run — visible in
/// `--format csv`, where a consumer reading by position got different columns
/// each time. Order by the schema instead: the primary key, the frontmatter
/// and sections as the schema declares them, then whatever else the rows carry
/// (unknown frontmatter, `h1`, `_modified_externally`) sorted, so the answer
/// is the same twice running even with no schema to hand.
fn star_columns(rows: &[Row], schema: Option<&Schema>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();

    if let Some(schema) = schema {
        let declared = std::iter::once(schema.primary_key.as_str())
            .chain(schema.frontmatter.keys().map(String::as_str))
            .chain(schema.sections.keys().map(String::as_str));
        for name in declared {
            if seen.contains(name) {
                continue;
            }
            if rows.iter().any(|r| r.contains_key(name)) {
                seen.insert(name.to_string());
                out.push(name.to_string());
            }
        }
    }

    let mut rest: Vec<String> = rows
        .iter()
        .flat_map(|r| r.keys())
        .filter(|k| !seen.contains(*k))
        .cloned()
        .collect();
    rest.sort();
    rest.dedup();
    out.extend(rest);
    out
}

fn execute_with_fts(
    query: &SelectQuery,
    rows: &[Row],
    index: Option<&crate::index::TableIndex>,
    fts: &FtsResults,
    schema: Option<&Schema>,
) -> crate::errors::Result<(Vec<Row>, Vec<String>)> {
    let all_columns = star_columns(rows, schema);

    // Check if query has aggregates
    let has_aggregates = match &query.columns {
        ColumnList::Named(exprs) => exprs.iter().any(|e| e.is_aggregate()),
        _ => false,
    };

    // Output column names
    let columns: Vec<String> = match &query.columns {
        ColumnList::All => all_columns,
        ColumnList::Named(exprs) => exprs.iter().map(|e| e.output_name()).collect(),
    };

    // Reject duplicate output names. A result row is a key->value map, so two
    // columns with the same output name cannot both be represented — the dict
    // would collapse them and the header/row lengths would silently disagree.
    // Require the caller to disambiguate with AS.
    if let ColumnList::Named(_) = &query.columns {
        let mut seen = std::collections::HashSet::new();
        for c in &columns {
            if !seen.insert(c.as_str()) {
                return Err(MdqlError::QueryExecution(format!(
                    "duplicate output column '{}' — give each projection a unique name with AS",
                    c
                )));
            }
        }
    }

    // Filter — try index first, fall back to full scan
    let filtered: Vec<Row> = if let Some(ref wc) = query.where_clause {
        let candidate_paths = index.and_then(|idx| try_index_filter(wc, idx));
        if let Some(paths) = candidate_paths {
            rows.iter()
                .filter(|r| {
                    r.get("path")
                        .and_then(|v| v.as_str())
                        .map_or(false, |p| paths.contains(p))
                })
                .filter(|r| evaluate_with_fts(wc, r, fts))
                .cloned()
                .collect()
        } else {
            rows.iter()
                .filter(|r| evaluate_with_fts(wc, r, fts))
                .cloned()
                .collect()
        }
    } else {
        rows.to_vec()
    };

    let group_keys = resolve_group_aliases(
        query.group_by.as_deref().unwrap_or(&[]),
        &query.columns,
    );
    check_query_columns(query, rows, schema, &group_keys)?;

    // Aggregate if needed
    let mut result = if has_aggregates || query.group_by.is_some() {
        let exprs = match &query.columns {
            ColumnList::Named(exprs) => exprs.clone(),
            _ => return Err(MdqlError::QueryExecution(
                "SELECT * with GROUP BY is not supported".into(),
            )),
        };
        aggregate_rows(&filtered, &exprs, &group_keys)?
    } else {
        filtered
    };

    // HAVING filter — apply after aggregation
    if let Some(ref having) = query.having {
        result.retain(|row| evaluate(having, row));
    }

    // Window functions — compute after aggregation/HAVING, before ORDER BY
    let has_windows = match &query.columns {
        ColumnList::Named(exprs) => exprs.iter().any(|e| match e {
            SelectExpr::Expr { expr, .. } => expr.contains_window(),
            _ => false,
        }),
        _ => false,
    };
    if has_windows {
        if let ColumnList::Named(ref exprs) = query.columns {
            compute_windows(&mut result, exprs)?;
        }
    }

    // DISTINCT — dedupe on the projected output values, keeping the first
    // occurrence. Runs before ORDER BY and LIMIT per SQL semantics.
    if query.distinct {
        let mut seen = std::collections::HashSet::new();
        result.retain(|row| seen.insert(distinct_key(row, &query.columns, &columns)));
    }

    // Sort — resolve ORDER BY aliases against SELECT list
    if let Some(ref order_by) = query.order_by {
        let resolved = resolve_order_aliases(order_by, &query.columns);
        sort_rows(&mut result, &resolved);
    }

    // Limit
    if let Some(limit) = query.limit {
        result.truncate(limit as usize);
    }

    // Project — evaluate expressions and strip to requested columns
    if !matches!(query.columns, ColumnList::All) {
        let named_exprs = match &query.columns {
            ColumnList::Named(exprs) => exprs,
            _ => unreachable!(),
        };

        // Compute expression columns first, then retain only requested columns.
        // Skip if aggregation already computed them (re-evaluating would lose
        // columns that only existed in pre-aggregation rows, e.g. dict fields).
        let has_expr_cols = named_exprs.iter().any(|e| matches!(e, SelectExpr::Expr { .. }));
        let already_aggregated = has_aggregates || query.group_by.is_some();
        if has_expr_cols && !already_aggregated {
            for row in &mut result {
                for expr in named_exprs {
                    if let SelectExpr::Expr { expr: e, alias } = expr {
                        if e.contains_window() { continue; }
                        let name = alias.clone().unwrap_or_else(|| e.display_name());
                        let val = evaluate_expr(e, row);
                        row.insert(name, val);
                    }
                }
            }
        }

        // Materialize dotted dict references (e.g. `params.key`, `b.params.key`)
        // as top-level keys so they survive the retain/null-fill below. WHERE
        // resolves these via evaluate_expr; projection must match (see
        // resolve_column). Aggregated rows are handled in aggregate_rows.
        if !already_aggregated {
            for row in &mut result {
                for expr in named_exprs {
                    if let SelectExpr::Column(name) = expr {
                        if name.contains('.') && !row.contains_key(name) {
                            if let Some(v) = resolve_column(row, name) {
                                row.insert(name.clone(), v);
                            }
                        }
                    }
                }
            }
        }

        let col_set: std::collections::HashSet<&str> =
            columns.iter().map(|s| s.as_str()).collect();
        for row in &mut result {
            row.retain(|k, _| col_set.contains(k.as_str()));
        }
    }

    // Null-fill so every result row carries every header column as a key.
    // A requested column may be absent from a row because it does not exist
    // on the table at all, or because it is an optional field/section missing
    // on that row (and SELECT * unions keys across rows). Inserting Null keeps
    // the column header aligned with each row dict, so consumers that zip
    // `columns` with row values stay in sync.
    for row in &mut result {
        for col in &columns {
            if !row.contains_key(col) {
                row.insert(col.clone(), Value::Null);
            }
        }
    }

    Ok((result, columns))
}

/// Build a dedup key for SELECT DISTINCT from a row's projected output values.
///
/// Mirrors how projection resolves each output column: plain columns and
/// already-computed aggregate/window outputs read from the row; other
/// expressions are evaluated. Values are serialized via Debug, which
/// distinguishes variants (Null vs empty string, Int(1) vs Bool(true)).
fn distinct_key(row: &Row, column_spec: &ColumnList, header: &[String]) -> String {
    let mut parts: Vec<String> = Vec::new();
    match column_spec {
        ColumnList::All => {
            for col in header {
                parts.push(format!("{:?}", row.get(col).unwrap_or(&Value::Null)));
            }
        }
        ColumnList::Named(exprs) => {
            for se in exprs {
                let val = match se {
                    SelectExpr::Column(name) => {
                        resolve_column(row, name).unwrap_or(Value::Null)
                    }
                    SelectExpr::Aggregate { .. } => {
                        row.get(&se.output_name()).cloned().unwrap_or(Value::Null)
                    }
                    SelectExpr::Expr { expr, .. } => {
                        if expr.contains_window() {
                            row.get(&se.output_name()).cloned().unwrap_or(Value::Null)
                        } else {
                            evaluate_expr(expr, row)
                        }
                    }
                };
                parts.push(format!("{:?}", val));
            }
        }
    }
    parts.join("\u{1f}")
}

fn aggregate_rows(
    rows: &[Row],
    exprs: &[SelectExpr],
    group_keys: &[GroupKey],
) -> crate::errors::Result<Vec<Row>> {
    // Group rows by group_keys
    let mut groups: Vec<(Vec<Value>, Vec<&Row>)> = Vec::new();
    let mut key_index: HashMap<Vec<String>, usize> = HashMap::new();

    if group_keys.is_empty() {
        // No GROUP BY — all rows are one group
        let all_refs: Vec<&Row> = rows.iter().collect();
        groups.push((vec![], all_refs));
    } else {
        for row in rows {
            let key_vals: Vec<Value> = group_keys
                .iter()
                .map(|k| match k.expr {
                    Some(ref e) => evaluate_expr(e, row),
                    None => resolve_column(row, &k.name).unwrap_or(Value::Null),
                })
                .collect();
            // Debug, not display: Null and the empty string are different
            // groups, as are Int(1) and Bool(true).
            let key: Vec<String> = key_vals.iter().map(|v| format!("{:?}", v)).collect();
            if let Some(&idx) = key_index.get(&key) {
                groups[idx].1.push(row);
            } else {
                let idx = groups.len();
                key_index.insert(key, idx);
                groups.push((key_vals, vec![row]));
            }
        }
    }

    // Compute aggregates per group
    let mut result = Vec::new();
    for (key_vals, group_rows) in &groups {
        let mut out = Row::new();

        // Fill in group key values
        for (i, k) in group_keys.iter().enumerate() {
            out.insert(k.name.clone(), key_vals[i].clone());
        }

        // Compute each expression
        for expr in exprs {
            match expr {
                SelectExpr::Column(name) => {
                    // Already filled if it's a group key; otherwise take first row's
                    // value, resolving dotted dict references (e.g. `params.key`).
                    if !out.contains_key(name) {
                        if let Some(first) = group_rows.first() {
                            out.insert(
                                name.clone(),
                                resolve_column(first, name).unwrap_or(Value::Null),
                            );
                        }
                    }
                }
                SelectExpr::Aggregate { func, arg, arg_expr, alias } => {
                    let out_name = alias
                        .clone()
                        .unwrap_or_else(|| expr.output_name());
                    let val = compute_aggregate(func, arg, arg_expr.as_ref(), group_rows);
                    out.insert(out_name, val);
                }
                SelectExpr::Expr { expr: e, alias } => {
                    let out_name = alias.clone().unwrap_or_else(|| e.display_name());
                    if e.contains_aggregate() {
                        let val = evaluate_agg_expr(e, group_rows);
                        out.insert(out_name, val);
                    } else if let Some(first) = group_rows.first() {
                        let val = evaluate_expr(e, first);
                        out.insert(out_name, val);
                    }
                }
            }
        }

        result.push(out);
    }

    Ok(result)
}

/// Resolve a per-row value for an aggregate argument.
/// If `arg_expr` is set, evaluate it; otherwise look up `arg` as a column name.
fn resolve_agg_value<'a>(arg: &str, arg_expr: Option<&Expr>, row: &'a Row) -> Value {
    if let Some(expr) = arg_expr {
        evaluate_expr(expr, row)
    } else {
        row.get(arg).cloned().unwrap_or(Value::Null)
    }
}

fn compute_aggregate(func: &AggFunc, arg: &str, arg_expr: Option<&Expr>, rows: &[&Row]) -> Value {
    match func {
        AggFunc::GroupConcat { separator } => {
            // One row per group with its members listed. Nulls are skipped, as
            // in every other aggregate; a list column contributes its items.
            let parts: Vec<String> = rows
                .iter()
                .map(|r| resolve_agg_value(arg, arg_expr, r))
                .filter(|v| !v.is_null())
                .map(|v| v.to_display_string())
                .collect();
            if parts.is_empty() {
                Value::Null
            } else {
                Value::String(parts.join(separator))
            }
        }
        AggFunc::Count => {
            if arg == "*" && arg_expr.is_none() {
                Value::Int(rows.len() as i64)
            } else {
                let count = rows
                    .iter()
                    .filter(|r| {
                        let v = resolve_agg_value(arg, arg_expr, r);
                        !v.is_null()
                    })
                    .count();
                Value::Int(count as i64)
            }
        }
        AggFunc::Sum => {
            let mut total = 0.0f64;
            let mut has_any = false;
            for r in rows {
                let v = resolve_agg_value(arg, arg_expr, r);
                match v {
                    Value::Int(n) => { total += n as f64; has_any = true; }
                    Value::Float(f) => { total += f; has_any = true; }
                    _ => {}
                }
            }
            if has_any { Value::Float(total) } else { Value::Null }
        }
        AggFunc::Avg => {
            let mut total = 0.0f64;
            let mut count = 0usize;
            for r in rows {
                let v = resolve_agg_value(arg, arg_expr, r);
                match v {
                    Value::Int(n) => { total += n as f64; count += 1; }
                    Value::Float(f) => { total += f; count += 1; }
                    _ => {}
                }
            }
            if count > 0 { Value::Float(total / count as f64) } else { Value::Null }
        }
        AggFunc::Min => {
            let mut min_val: Option<Value> = None;
            for r in rows {
                let v = resolve_agg_value(arg, arg_expr, r);
                if v.is_null() { continue; }
                min_val = Some(match min_val {
                    None => v,
                    Some(ref current) => {
                        if v.partial_cmp(current) == Some(std::cmp::Ordering::Less) {
                            v
                        } else {
                            current.clone()
                        }
                    }
                });
            }
            min_val.unwrap_or(Value::Null)
        }
        AggFunc::Max => {
            let mut max_val: Option<Value> = None;
            for r in rows {
                let v = resolve_agg_value(arg, arg_expr, r);
                if v.is_null() { continue; }
                max_val = Some(match max_val {
                    None => v,
                    Some(ref current) => {
                        if v.partial_cmp(current) == Some(std::cmp::Ordering::Greater) {
                            v
                        } else {
                            current.clone()
                        }
                    }
                });
            }
            max_val.unwrap_or(Value::Null)
        }
    }
}

fn compute_windows(rows: &mut Vec<Row>, select_exprs: &[SelectExpr]) -> crate::errors::Result<()> {
    for se in select_exprs {
        if let SelectExpr::Expr { expr, alias } = se {
            if let Expr::Window { func, args, over } = expr {
                let col_name = alias.clone().unwrap_or_else(|| expr.display_name());
                compute_single_window(rows, func, args, over, &col_name)?;
            }
        }
    }
    Ok(())
}

fn compute_single_window(
    rows: &mut Vec<Row>,
    func: &WindowFunc,
    args: &[Expr],
    over: &WindowSpec,
    col_name: &str,
) -> crate::errors::Result<()> {
    let mut partitions: Vec<Vec<usize>> = Vec::new();
    let mut partition_map: HashMap<Vec<String>, usize> = HashMap::new();

    for (i, row) in rows.iter().enumerate() {
        let key: Vec<String> = over.partition_by.iter()
            .map(|col| row.get(col).map(|v| v.to_display_string()).unwrap_or_default())
            .collect();
        if let Some(&idx) = partition_map.get(&key) {
            partitions[idx].push(i);
        } else {
            let idx = partitions.len();
            partition_map.insert(key, idx);
            partitions.push(vec![i]);
        }
    }

    for partition in &mut partitions {
        if !over.order_by.is_empty() {
            partition.sort_by(|&a, &b| {
                for spec in &over.order_by {
                    let (va, vb) = if let Some(ref expr) = spec.expr {
                        (evaluate_expr(expr, &rows[a]), evaluate_expr(expr, &rows[b]))
                    } else {
                        (
                            rows[a].get(&spec.column).cloned().unwrap_or(Value::Null),
                            rows[b].get(&spec.column).cloned().unwrap_or(Value::Null),
                        )
                    };
                    let ordering = match (&va, &vb) {
                        (Value::Null, Value::Null) => Ordering::Equal,
                        (Value::Null, _) => Ordering::Greater,
                        (_, Value::Null) => Ordering::Less,
                        (a_val, b_val) => compare_model_values(a_val, b_val).unwrap_or(Ordering::Equal),
                    };
                    let ordering = if spec.descending { ordering.reverse() } else { ordering };
                    if ordering != Ordering::Equal {
                        return ordering;
                    }
                }
                Ordering::Equal
            });
        }
    }

    let mut values: Vec<(usize, Value)> = Vec::new();

    for partition in &partitions {
        match func {
            WindowFunc::RowNumber => {
                for (i, &row_idx) in partition.iter().enumerate() {
                    values.push((row_idx, Value::Int((i + 1) as i64)));
                }
            }
            WindowFunc::Rank => {
                let mut rank = 1usize;
                for (i, &row_idx) in partition.iter().enumerate() {
                    if i > 0 {
                        let prev_idx = partition[i - 1];
                        let same = over.order_by.iter().all(|spec| {
                            let va = if let Some(ref expr) = spec.expr {
                                evaluate_expr(expr, &rows[prev_idx])
                            } else {
                                rows[prev_idx].get(&spec.column).cloned().unwrap_or(Value::Null)
                            };
                            let vb = if let Some(ref expr) = spec.expr {
                                evaluate_expr(expr, &rows[row_idx])
                            } else {
                                rows[row_idx].get(&spec.column).cloned().unwrap_or(Value::Null)
                            };
                            va == vb
                        });
                        if !same {
                            rank = i + 1;
                        }
                    }
                    values.push((row_idx, Value::Int(rank as i64)));
                }
            }
            WindowFunc::DenseRank => {
                let mut rank = 1usize;
                for (i, &row_idx) in partition.iter().enumerate() {
                    if i > 0 {
                        let prev_idx = partition[i - 1];
                        let same = over.order_by.iter().all(|spec| {
                            let va = if let Some(ref expr) = spec.expr {
                                evaluate_expr(expr, &rows[prev_idx])
                            } else {
                                rows[prev_idx].get(&spec.column).cloned().unwrap_or(Value::Null)
                            };
                            let vb = if let Some(ref expr) = spec.expr {
                                evaluate_expr(expr, &rows[row_idx])
                            } else {
                                rows[row_idx].get(&spec.column).cloned().unwrap_or(Value::Null)
                            };
                            va == vb
                        });
                        if !same {
                            rank += 1;
                        }
                    }
                    values.push((row_idx, Value::Int(rank as i64)));
                }
            }
            WindowFunc::Lag => {
                let offset = if args.len() > 1 {
                    if let Expr::Literal(SqlValue::Int(n)) = &args[1] { *n as usize } else { 1 }
                } else {
                    1
                };
                for (i, &row_idx) in partition.iter().enumerate() {
                    let val = if i >= offset && !args.is_empty() {
                        evaluate_expr(&args[0], &rows[partition[i - offset]])
                    } else {
                        Value::Null
                    };
                    values.push((row_idx, val));
                }
            }
            WindowFunc::Lead => {
                let offset = if args.len() > 1 {
                    if let Expr::Literal(SqlValue::Int(n)) = &args[1] { *n as usize } else { 1 }
                } else {
                    1
                };
                for (i, &row_idx) in partition.iter().enumerate() {
                    let val = if i + offset < partition.len() && !args.is_empty() {
                        evaluate_expr(&args[0], &rows[partition[i + offset]])
                    } else {
                        Value::Null
                    };
                    values.push((row_idx, val));
                }
            }
            WindowFunc::Agg(agg_func) => {
                let partition_rows: Vec<&Row> = partition.iter().map(|&i| &rows[i]).collect();
                let (arg_name, arg_expr_opt) = if args.is_empty() {
                    ("*".to_string(), None)
                } else {
                    (args[0].display_name(), Some(&args[0]))
                };
                let agg_val = compute_aggregate(agg_func, &arg_name, arg_expr_opt, &partition_rows);
                for &row_idx in partition {
                    values.push((row_idx, agg_val.clone()));
                }
            }
        }
    }

    for (row_idx, val) in values {
        rows[row_idx].insert(col_name.to_string(), val);
    }

    Ok(())
}

fn evaluate_with_fts(clause: &WhereClause, row: &Row, fts: &FtsResults) -> bool {
    match clause {
        WhereClause::BoolOp(bop) => {
            let left = evaluate_with_fts(&bop.left, row, fts);
            match bop.op {
                BoolOpKind::And => left && evaluate_with_fts(&bop.right, row, fts),
                BoolOpKind::Or => left || evaluate_with_fts(&bop.right, row, fts),
            }
        }
        WhereClause::Comparison(cmp) => {
            // Check if we have FTS results for this comparison
            if cmp.op == CmpOp::Like || cmp.op == CmpOp::NotLike {
                if let Some(SqlValue::String(pattern)) = &cmp.value {
                    let key = (cmp.column.clone(), pattern.clone());
                    if let Some(matching_paths) = fts.get(&key) {
                        let row_path = row.get("path").and_then(|v| v.as_str()).unwrap_or("");
                        let matched = matching_paths.contains(row_path);
                        return if cmp.op == CmpOp::Like { matched } else { !matched };
                    }
                }
            }
            evaluate_comparison(cmp, row)
        }
    }
}

pub use crate::query_join::execute_join_query;

pub(crate) fn execute_inner(
    query: &SelectQuery,
    rows: &[Row],
    index: Option<&crate::index::TableIndex>,
) -> crate::errors::Result<(Vec<Row>, Vec<String>)> {
    execute_inner_with_schema(query, rows, index, None)
}

pub(crate) fn execute_inner_with_schema(
    query: &SelectQuery,
    rows: &[Row],
    index: Option<&crate::index::TableIndex>,
    schema: Option<&Schema>,
) -> crate::errors::Result<(Vec<Row>, Vec<String>)> {
    let empty_fts = HashMap::new();
    execute_with_fts(query, rows, index, &empty_fts, schema)
}

pub fn evaluate(clause: &WhereClause, row: &Row) -> bool {
    match clause {
        WhereClause::BoolOp(bop) => {
            let left = evaluate(&bop.left, row);
            match bop.op {
                BoolOpKind::And => left && evaluate(&bop.right, row),
                BoolOpKind::Or => left || evaluate(&bop.right, row),
            }
        }
        WhereClause::Comparison(cmp) => evaluate_comparison(cmp, row),
    }
}

/// Resolve a (possibly dotted) column reference against a row, descending into
/// `Value::Dict` for paths like `params.key` or `b.params.key`. Returns `None`
/// when neither a flat key nor any dict path matches, so callers can null-fill.
///
/// Single source of truth for column resolution: projection, DISTINCT, GROUP BY,
/// and `evaluate_expr` all route through it so `SELECT a.dict.key` and
/// `WHERE a.dict.key = ...` resolve identically.
pub(crate) fn resolve_column(row: &Row, name: &str) -> Option<Value> {
    if let Some(val) = row.get(name) {
        return Some(val.clone());
    }
    // Try each dot split left-to-right (e.g. "b.params.key" → dict "b.params").
    for (i, _) in name.match_indices('.') {
        if let Some(Value::Dict(map)) = row.get(&name[..i]) {
            return map.get(&name[i + 1..]).cloned();
        }
    }
    None
}

/// Evaluate an Expr against a row, returning a Value.
pub(crate) fn evaluate_expr(expr: &Expr, row: &Row) -> Value {
    match expr {
        Expr::Literal(SqlValue::Int(n)) => Value::Int(*n),
        Expr::Literal(SqlValue::Float(f)) => Value::Float(*f),
        Expr::Literal(SqlValue::String(s)) => Value::String(s.clone()),
        Expr::Literal(SqlValue::Bool(b)) => Value::Bool(*b),
        Expr::Literal(SqlValue::Null) => Value::Null,
        Expr::Literal(SqlValue::List(_)) => Value::Null,
        Expr::Column(name) => resolve_column(row, name).unwrap_or(Value::Null),
        Expr::UnaryMinus(inner) => {
            match evaluate_expr(inner, row) {
                Value::Int(n) => Value::Int(-n),
                Value::Float(f) => Value::Float(-f),
                Value::Null => Value::Null,
                _ => Value::Null, // non-numeric → NULL
            }
        }
        Expr::BinaryOp { left, op, right } => {
            let lv = evaluate_expr(left, row);
            let rv = evaluate_expr(right, row);

            // NULL propagation: any NULL operand → NULL
            if lv.is_null() || rv.is_null() {
                return Value::Null;
            }

            // Extract numeric values with int→float coercion
            match (&lv, &rv) {
                (Value::Int(a), Value::Int(b)) => {
                    match op {
                        ArithOp::Add => Value::Int(a.wrapping_add(*b)),
                        ArithOp::Sub => Value::Int(a.wrapping_sub(*b)),
                        ArithOp::Mul => Value::Int(a.wrapping_mul(*b)),
                        ArithOp::Div => {
                            if *b == 0 { Value::Null } else { Value::Int(a / b) }
                        }
                        ArithOp::Mod => {
                            if *b == 0 { Value::Null } else { Value::Int(a % b) }
                        }
                    }
                }
                _ => {
                    // Coerce to float
                    let a = match &lv {
                        Value::Int(n) => *n as f64,
                        Value::Float(f) => *f,
                        _ => return Value::Null,
                    };
                    let b = match &rv {
                        Value::Int(n) => *n as f64,
                        Value::Float(f) => *f,
                        _ => return Value::Null,
                    };
                    match op {
                        ArithOp::Add => Value::Float(a + b),
                        ArithOp::Sub => Value::Float(a - b),
                        ArithOp::Mul => Value::Float(a * b),
                        ArithOp::Div => {
                            if b == 0.0 { Value::Null } else { Value::Float(a / b) }
                        }
                        ArithOp::Mod => {
                            if b == 0.0 { Value::Null } else { Value::Float(a % b) }
                        }
                    }
                }
            }
        }
        Expr::Case { whens, else_expr } => {
            for (condition, result) in whens {
                if evaluate(condition, row) {
                    return evaluate_expr(result, row);
                }
            }
            match else_expr {
                Some(e) => evaluate_expr(e, row),
                None => Value::Null,
            }
        }
        Expr::CurrentDate => {
            Value::Date(chrono::Local::now().naive_local().date())
        }
        Expr::CurrentTimestamp => {
            Value::DateTime(chrono::Local::now().naive_local())
        }
        Expr::DateAdd { date, days } => {
            let date_val = evaluate_expr(date, row);
            let days_val = evaluate_expr(days, row);
            let n = match &days_val {
                Value::Int(n) => *n,
                Value::Float(f) => *f as i64,
                _ => return Value::Null,
            };
            let duration = chrono::Duration::days(n);
            match date_val {
                Value::Date(d) => {
                    match d.checked_add_signed(duration) {
                        Some(result) => Value::Date(result),
                        None => Value::Null,
                    }
                }
                Value::DateTime(dt) => {
                    match dt.checked_add_signed(duration) {
                        Some(result) => Value::DateTime(result),
                        None => Value::Null,
                    }
                }
                _ => Value::Null,
            }
        }
        Expr::DateDiff { left, right } => {
            let lv = evaluate_expr(left, row);
            let rv = evaluate_expr(right, row);
            let left_date = match &lv {
                Value::Date(d) => d.and_hms_opt(0, 0, 0).unwrap(),
                Value::DateTime(dt) => *dt,
                _ => return Value::Null,
            };
            let right_date = match &rv {
                Value::Date(d) => d.and_hms_opt(0, 0, 0).unwrap(),
                Value::DateTime(dt) => *dt,
                _ => return Value::Null,
            };
            Value::Int((left_date - right_date).num_days())
        }
        Expr::Aggregate { func, arg, .. } => {
            // Post-aggregation: look up the pre-computed column name
            let func_name = match func {
                AggFunc::Count => "COUNT",
                AggFunc::Sum => "SUM",
                AggFunc::Avg => "AVG",
                AggFunc::Min => "MIN",
                AggFunc::Max => "MAX",
                AggFunc::GroupConcat { .. } => "GROUP_CONCAT",
            };
            let col = format!("{}({})", func_name, arg);
            row.get(&col).cloned().unwrap_or(Value::Null)
        }
        Expr::Subquery(_) => Value::Null,
        Expr::Window { .. } => {
            let display = expr.display_name();
            row.get(&display).cloned().unwrap_or(Value::Null)
        }
    }
}

fn evaluate_agg_expr(expr: &Expr, group_rows: &[&Row]) -> Value {
    match expr {
        Expr::Aggregate { func, arg, arg_expr } => {
            compute_aggregate(func, arg, arg_expr.as_deref(), group_rows)
        }
        Expr::BinaryOp { left, op, right } => {
            let lv = evaluate_agg_expr(left, group_rows);
            let rv = evaluate_agg_expr(right, group_rows);
            apply_arith_op(op, &lv, &rv)
        }
        Expr::UnaryMinus(inner) => {
            match evaluate_agg_expr(inner, group_rows) {
                Value::Int(n) => Value::Int(-n),
                Value::Float(f) => Value::Float(-f),
                _ => Value::Null,
            }
        }
        other => {
            if let Some(first) = group_rows.first() {
                evaluate_expr(other, first)
            } else {
                Value::Null
            }
        }
    }
}

fn apply_arith_op(op: &ArithOp, lv: &Value, rv: &Value) -> Value {
    if lv.is_null() || rv.is_null() {
        return Value::Null;
    }
    match (lv, rv) {
        (Value::Int(a), Value::Int(b)) => match op {
            ArithOp::Add => Value::Int(a.wrapping_add(*b)),
            ArithOp::Sub => Value::Int(a.wrapping_sub(*b)),
            ArithOp::Mul => Value::Int(a.wrapping_mul(*b)),
            ArithOp::Div => if *b == 0 { Value::Null } else { Value::Int(a / b) },
            ArithOp::Mod => if *b == 0 { Value::Null } else { Value::Int(a % b) },
        },
        _ => {
            let a = match lv {
                Value::Int(n) => *n as f64,
                Value::Float(f) => *f,
                _ => return Value::Null,
            };
            let b = match rv {
                Value::Int(n) => *n as f64,
                Value::Float(f) => *f,
                _ => return Value::Null,
            };
            match op {
                ArithOp::Add => Value::Float(a + b),
                ArithOp::Sub => Value::Float(a - b),
                ArithOp::Mul => Value::Float(a * b),
                ArithOp::Div => if b == 0.0 { Value::Null } else { Value::Float(a / b) },
                ArithOp::Mod => if b == 0.0 { Value::Null } else { Value::Float(a % b) },
            }
        }
    }
}

fn evaluate_comparison(cmp: &Comparison, row: &Row) -> bool {
    // If we have expression-based comparison (new path), use it for standard ops
    if let (Some(left_expr), Some(right_expr)) = (&cmp.left_expr, &cmp.right_expr) {
        if matches!(cmp.op, CmpOp::Eq | CmpOp::Ne | CmpOp::Lt | CmpOp::Gt | CmpOp::Le | CmpOp::Ge) {
            let left_val = evaluate_expr(left_expr, row);
            let right_val = evaluate_expr(right_expr, row);

            // NULL comparison: always false (except IS NULL handled below)
            if left_val.is_null() || right_val.is_null() {
                return false;
            }

            // Coerce for comparison: if types differ, try int→float
            let ord = compare_model_values(&left_val, &right_val);

            return match cmp.op {
                CmpOp::Eq => ord == Some(Ordering::Equal),
                CmpOp::Ne => ord != Some(Ordering::Equal),
                CmpOp::Lt => ord == Some(Ordering::Less),
                CmpOp::Gt => ord == Some(Ordering::Greater),
                CmpOp::Le => matches!(ord, Some(Ordering::Less | Ordering::Equal)),
                CmpOp::Ge => matches!(ord, Some(Ordering::Greater | Ordering::Equal)),
                _ => false,
            };
        }
    }

    // Fall back to legacy column-based comparison for IS NULL, IN, LIKE, etc.
    // Resolve through resolve_column so dotted dict refs (e.g. `params.key`)
    // work here too, matching the expression path above.
    let actual_owned = resolve_column(row, &cmp.column);
    let actual = actual_owned.as_ref();

    if cmp.op == CmpOp::IsNull {
        return actual.map_or(true, |v| v.is_null());
    }
    if cmp.op == CmpOp::IsNotNull {
        return actual.map_or(false, |v| !v.is_null());
    }

    let actual = match actual {
        Some(v) if !v.is_null() => v,
        _ => return false,
    };

    let expected = match &cmp.value {
        Some(v) => v,
        None => return false,
    };

    match cmp.op {
        CmpOp::Eq => eq_match(actual, expected),
        CmpOp::Ne => !eq_match(actual, expected),
        CmpOp::Lt => compare_values(actual, expected) == Some(Ordering::Less),
        CmpOp::Gt => compare_values(actual, expected) == Some(Ordering::Greater),
        CmpOp::Le => matches!(compare_values(actual, expected), Some(Ordering::Less | Ordering::Equal)),
        CmpOp::Ge => matches!(compare_values(actual, expected), Some(Ordering::Greater | Ordering::Equal)),
        CmpOp::Like => like_match(actual, expected),
        CmpOp::NotLike => !like_match(actual, expected),
        CmpOp::In => {
            if let SqlValue::List(items) = expected {
                items.iter().any(|v| eq_match(actual, v))
            } else {
                eq_match(actual, expected)
            }
        }
        CmpOp::IsNull | CmpOp::IsNotNull => unreachable!(),
    }
}

/// Compare two model::Value instances, with int↔float coercion.
fn compare_model_values(a: &Value, b: &Value) -> Option<Ordering> {
    match (a, b) {
        (Value::Int(x), Value::Float(y)) => (*x as f64).partial_cmp(y),
        (Value::Float(x), Value::Int(y)) => x.partial_cmp(&(*y as f64)),
        _ => a.partial_cmp(b),
    }
}

fn coerce_sql_to_value(sql_val: &SqlValue, target: &Value) -> Value {
    match sql_val {
        SqlValue::Null => Value::Null,
        SqlValue::String(s) => {
            match target {
                Value::Int(_) => s.parse::<i64>().map(Value::Int).unwrap_or(Value::String(s.clone())),
                Value::Float(_) => s.parse::<f64>().map(Value::Float).unwrap_or(Value::String(s.clone())),
                Value::Date(_) => {
                    chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d")
                        .map(Value::Date)
                        .unwrap_or(Value::String(s.clone()))
                }
                Value::DateTime(_) => {
                    chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S")
                        .or_else(|_| chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S%.f"))
                        .map(Value::DateTime)
                        .unwrap_or(Value::String(s.clone()))
                }
                _ => Value::String(s.clone()),
            }
        }
        SqlValue::Int(n) => {
            match target {
                Value::Float(_) => Value::Float(*n as f64),
                _ => Value::Int(*n),
            }
        }
        SqlValue::Float(f) => Value::Float(*f),
        SqlValue::Bool(b) => Value::Bool(*b),
        SqlValue::List(_) => Value::Null, // Lists handled separately
    }
}

fn eq_match(actual: &Value, expected: &SqlValue) -> bool {
    // Special handling for lists (e.g., categories)
    if let Value::List(items) = actual {
        if let SqlValue::String(s) = expected {
            return items.contains(s);
        }
    }

    let coerced = coerce_sql_to_value(expected, actual);
    actual == &coerced
}

fn like_match(actual: &Value, pattern: &SqlValue) -> bool {
    let pattern_str = match pattern {
        SqlValue::String(s) => s,
        _ => return false,
    };

    // Convert SQL LIKE to regex
    let mut regex_str = String::from("(?is)^");
    for ch in pattern_str.chars() {
        match ch {
            '%' => regex_str.push_str(".*"),
            '_' => regex_str.push('.'),
            c => {
                if regex::escape(&c.to_string()) != c.to_string() {
                    regex_str.push_str(&regex::escape(&c.to_string()));
                } else {
                    regex_str.push(c);
                }
            }
        }
    }
    regex_str.push('$');

    let re = match Regex::new(&regex_str) {
        Ok(r) => r,
        Err(_) => return false,
    };

    match actual {
        Value::List(items) => items.iter().any(|item| re.is_match(item)),
        _ => re.is_match(&actual.to_display_string()),
    }
}

fn compare_values(actual: &Value, expected: &SqlValue) -> Option<Ordering> {
    let coerced = coerce_sql_to_value(expected, actual);
    actual.partial_cmp(&coerced)
}

/// Convert a SqlValue to a Value for index lookups (without a target type for coercion).
fn sql_value_to_index_value(sv: &SqlValue) -> Value {
    match sv {
        SqlValue::String(s) => {
            // Try datetime first (more specific)
            if let Ok(dt) = chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S") {
                return Value::DateTime(dt);
            }
            if let Ok(dt) = chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S%.f") {
                return Value::DateTime(dt);
            }
            // Try date
            if let Ok(d) = chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d") {
                return Value::Date(d);
            }
            Value::String(s.clone())
        }
        SqlValue::Int(n) => Value::Int(*n),
        SqlValue::Float(f) => Value::Float(*f),
        SqlValue::Bool(b) => Value::Bool(*b),
        SqlValue::Null => Value::Null,
        SqlValue::List(_) => Value::Null,
    }
}

/// Try to use B-tree indexes to narrow the candidate row set.
/// Returns Some(paths) if the entire WHERE clause could be resolved via index,
/// or None if a full scan is needed.
fn try_index_filter(
    clause: &WhereClause,
    index: &crate::index::TableIndex,
) -> Option<std::collections::HashSet<String>> {
    match clause {
        WhereClause::Comparison(cmp) => {
            if !index.has_index(&cmp.column) {
                return None;
            }
            match cmp.op {
                CmpOp::Eq => {
                    let val = sql_value_to_index_value(cmp.value.as_ref()?);
                    let paths = index.lookup_eq(&cmp.column, &val);
                    Some(paths.into_iter().map(|s| s.to_string()).collect())
                }
                CmpOp::Lt => {
                    let val = sql_value_to_index_value(cmp.value.as_ref()?);
                    // exclusive upper bound: use range with max < val
                    // lookup_range is inclusive, so we get all <= val then remove exact matches
                    let range_paths = index.lookup_range(&cmp.column, None, Some(&val));
                    let eq_paths: std::collections::HashSet<&str> = index.lookup_eq(&cmp.column, &val).into_iter().collect();
                    Some(range_paths.into_iter().filter(|p| !eq_paths.contains(p)).map(|s| s.to_string()).collect())
                }
                CmpOp::Gt => {
                    let val = sql_value_to_index_value(cmp.value.as_ref()?);
                    let range_paths = index.lookup_range(&cmp.column, Some(&val), None);
                    let eq_paths: std::collections::HashSet<&str> = index.lookup_eq(&cmp.column, &val).into_iter().collect();
                    Some(range_paths.into_iter().filter(|p| !eq_paths.contains(p)).map(|s| s.to_string()).collect())
                }
                CmpOp::Le => {
                    let val = sql_value_to_index_value(cmp.value.as_ref()?);
                    let paths = index.lookup_range(&cmp.column, None, Some(&val));
                    Some(paths.into_iter().map(|s| s.to_string()).collect())
                }
                CmpOp::Ge => {
                    let val = sql_value_to_index_value(cmp.value.as_ref()?);
                    let paths = index.lookup_range(&cmp.column, Some(&val), None);
                    Some(paths.into_iter().map(|s| s.to_string()).collect())
                }
                CmpOp::In => {
                    if let Some(SqlValue::List(items)) = &cmp.value {
                        let vals: Vec<Value> = items.iter().map(sql_value_to_index_value).collect();
                        let paths = index.lookup_in(&cmp.column, &vals);
                        Some(paths.into_iter().map(|s| s.to_string()).collect())
                    } else {
                        None
                    }
                }
                _ => None, // LIKE, IS NULL, etc. can't use index
            }
        }
        WhereClause::BoolOp(bop) => {
            let left = try_index_filter(&bop.left, index);
            let right = try_index_filter(&bop.right, index);
            match bop.op {
                BoolOpKind::And => {
                    match (left, right) {
                        (Some(l), Some(r)) => Some(l.intersection(&r).cloned().collect()),
                        (Some(l), None) => Some(l), // narrow with left, scan-verify right
                        (None, Some(r)) => Some(r),
                        (None, None) => None,
                    }
                }
                BoolOpKind::Or => {
                    match (left, right) {
                        (Some(l), Some(r)) => Some(l.union(&r).cloned().collect()),
                        _ => None, // Can't use index if either side needs full scan
                    }
                }
            }
        }
    }
}

/// If an ORDER BY column matches a SELECT alias, replace its expr with the
/// aliased expression so sorting uses the computed value.

// -- Unknown-column rejection (I #67) -------------------------------------

/// Every column name a query over these rows may legitimately mention.
///
/// Built from the rows rather than the schema alone, because a table whose
/// schema allows unknown frontmatter carries columns the schema never names;
/// and from the schema as well as the rows, because an optional field no file
/// has set is still a real column to filter on.
fn known_columns(rows: &[Row], schema: Option<&Schema>) -> std::collections::HashSet<String> {
    let mut known: std::collections::HashSet<String> =
        rows.iter().flat_map(|r| r.keys().cloned()).collect();

    if let Some(schema) = schema {
        known.insert(schema.primary_key.clone());
        known.extend(schema.frontmatter.keys().cloned());
        known.extend(schema.sections.keys().cloned());
    }

    if !known.is_empty() {
        // Always present on a row, or added by the loader.
        known.insert("path".to_string());
        known.insert("h1".to_string());
        known.insert("_modified_externally".to_string());
        known.extend(crate::stamp::TIMESTAMP_FIELDS.iter().map(|s| s.to_string()));
    }

    known
}

/// Is `name` a column these rows could hold?
///
/// Accepts a dotted path whose prefix is known, which covers both a field
/// inside a dict column and a table-qualified name a join has not flattened.
fn column_exists(name: &str, known: &std::collections::HashSet<String>) -> bool {
    if name == "*" || known.contains(name) {
        return true;
    }
    name.match_indices('.').any(|(i, _)| known.contains(&name[..i]))
}

fn unknown_column(name: &str, clause: &str) -> MdqlError {
    MdqlError::QueryExecution(format!("unknown column '{}' in {}", name, clause))
}

fn check_expr_columns(
    expr: &Expr,
    known: &std::collections::HashSet<String>,
    clause: &str,
) -> crate::errors::Result<()> {
    match expr {
        Expr::Column(name) => {
            if !column_exists(name, known) {
                return Err(unknown_column(name, clause));
            }
        }
        Expr::BinaryOp { left, right, .. }
        | Expr::DateAdd { date: left, days: right }
        | Expr::DateDiff { left, right } => {
            check_expr_columns(left, known, clause)?;
            check_expr_columns(right, known, clause)?;
        }
        Expr::UnaryMinus(inner) => check_expr_columns(inner, known, clause)?,
        Expr::Case { whens, else_expr } => {
            for (cond, result) in whens {
                check_where_columns(cond, known, clause)?;
                check_expr_columns(result, known, clause)?;
            }
            if let Some(e) = else_expr {
                check_expr_columns(e, known, clause)?;
            }
        }
        Expr::Aggregate { arg, arg_expr, .. } => match arg_expr {
            Some(e) => check_expr_columns(e, known, clause)?,
            None => {
                if !column_exists(arg, known) {
                    return Err(unknown_column(arg, clause));
                }
            }
        },
        Expr::Window { args, over, .. } => {
            for a in args {
                check_expr_columns(a, known, clause)?;
            }
            for name in &over.partition_by {
                if !column_exists(name, known) {
                    return Err(unknown_column(name, clause));
                }
            }
            for spec in &over.order_by {
                if !column_exists(&spec.column, known) {
                    return Err(unknown_column(&spec.column, clause));
                }
            }
        }
        // A subquery is resolved to a literal before it reaches here, and is
        // checked against its own table when it runs.
        Expr::Literal(_) | Expr::CurrentDate | Expr::CurrentTimestamp | Expr::Subquery(_) => {}
    }
    Ok(())
}

fn check_where_columns(
    clause_tree: &WhereClause,
    known: &std::collections::HashSet<String>,
    clause: &str,
) -> crate::errors::Result<()> {
    match clause_tree {
        WhereClause::BoolOp(bop) => {
            check_where_columns(&bop.left, known, clause)?;
            check_where_columns(&bop.right, known, clause)
        }
        WhereClause::Comparison(cmp) => {
            if cmp.left_expr.is_none() && !cmp.column.is_empty() && !column_exists(&cmp.column, known) {
                return Err(unknown_column(&cmp.column, clause));
            }
            if let Some(e) = &cmp.left_expr {
                check_expr_columns(e, known, clause)?;
            }
            if let Some(e) = &cmp.right_expr {
                check_expr_columns(e, known, clause)?;
            }
            Ok(())
        }
    }
}

/// Reject a column name no row could carry, in any clause that names one.
///
/// Referencing a column that does not exist used to be accepted everywhere and
/// answer a different question instead of erroring: a WHERE predicate matched
/// nothing, a SELECT column came back null, and a GROUP BY term put every row
/// in one group -- each indistinguishable from a legitimate result (I #67).
///
/// GROUP BY, HAVING and ORDER BY may also name a SELECT output, so aliases and
/// aggregate output names count as known there.
fn check_query_columns(
    query: &SelectQuery,
    rows: &[Row],
    schema: Option<&Schema>,
    group_keys: &[GroupKey],
) -> crate::errors::Result<()> {
    let known = known_columns(rows, schema);
    if known.is_empty() {
        // Nothing to check against: an empty result with no schema to hand.
        return Ok(());
    }

    if let ColumnList::Named(exprs) = &query.columns {
        for se in exprs {
            match se {
                SelectExpr::Column(name) => {
                    if !column_exists(name, &known) {
                        return Err(unknown_column(name, "SELECT"));
                    }
                }
                SelectExpr::Aggregate { arg, arg_expr, .. } => match arg_expr {
                    Some(e) => check_expr_columns(e, &known, "SELECT")?,
                    None => {
                        if !column_exists(arg, &known) {
                            return Err(unknown_column(arg, "SELECT"));
                        }
                    }
                },
                SelectExpr::Expr { expr, .. } => check_expr_columns(expr, &known, "SELECT")?,
            }
        }
    }

    if let Some(wc) = &query.where_clause {
        check_where_columns(wc, &known, "WHERE")?;
    }

    // From here a SELECT output name is a column too.
    let mut known = known;
    if let ColumnList::Named(exprs) = &query.columns {
        known.extend(exprs.iter().map(|se| se.output_name()));
    }

    for key in group_keys {
        match &key.expr {
            Some(e) => check_expr_columns(e, &known, "GROUP BY")?,
            None => {
                if !column_exists(&key.name, &known) {
                    return Err(unknown_column(&key.name, "GROUP BY"));
                }
            }
        }
    }

    if let Some(having) = &query.having {
        check_where_columns(having, &known, "HAVING")?;
    }

    if let Some(order_by) = &query.order_by {
        for spec in order_by {
            match &spec.expr {
                Some(e) => check_expr_columns(e, &known, "ORDER BY")?,
                None => {
                    if !column_exists(&spec.column, &known) {
                        return Err(unknown_column(&spec.column, "ORDER BY"));
                    }
                }
            }
        }
    }

    Ok(())
}

/// One GROUP BY term, with the expression to group on when the term named a
/// SELECT alias rather than a column.
#[derive(Debug, Clone)]
pub(crate) struct GroupKey {
    pub name: String,
    pub expr: Option<Expr>,
}

/// Resolve GROUP BY terms against the SELECT list, as ORDER BY already was.
///
/// `SELECT status AS st, COUNT(*) FROM goals GROUP BY st` used to group on a
/// column named `st`, which no row has: every row keyed on the empty string,
/// so the query returned one group holding every row, labelled with the first
/// row's value. A plausible-looking wrong answer, not an error.
fn resolve_group_aliases(keys: &[String], columns: &ColumnList) -> Vec<GroupKey> {
    let named = match columns {
        ColumnList::Named(exprs) => exprs,
        _ => {
            return keys
                .iter()
                .map(|k| GroupKey { name: k.clone(), expr: None })
                .collect()
        }
    };

    let alias_map: HashMap<&str, &Expr> = named
        .iter()
        .filter_map(|se| match se {
            SelectExpr::Expr { expr, alias: Some(a) } if !expr.contains_window() => {
                Some((a.as_str(), expr))
            }
            _ => None,
        })
        .collect();

    keys
        .iter()
        .map(|k| match alias_map.get(k.as_str()) {
            // A plain column alias resolves to the column itself, so grouping
            // and the key value both read straight from the row.
            Some(Expr::Column(name)) => GroupKey { name: name.clone(), expr: None },
            Some(expr) => GroupKey { name: k.clone(), expr: Some((*expr).clone()) },
            None => GroupKey { name: k.clone(), expr: None },
        })
        .collect()
}

fn resolve_order_aliases(specs: &[OrderSpec], columns: &ColumnList) -> Vec<OrderSpec> {
    let named = match columns {
        ColumnList::Named(exprs) => exprs,
        _ => return specs.to_vec(),
    };

    // Build alias → expr map (skip window exprs — their values are already in rows)
    let alias_map: HashMap<String, &Expr> = named
        .iter()
        .filter_map(|se| match se {
            SelectExpr::Expr { expr, alias: Some(a) } if !expr.contains_window() => {
                Some((a.clone(), expr))
            }
            _ => None,
        })
        .collect();

    specs
        .iter()
        .map(|spec| {
            // If the ORDER BY column name matches a SELECT alias, use that expression
            if let Some(expr) = alias_map.get(&spec.column) {
                OrderSpec {
                    column: spec.column.clone(),
                    expr: Some((*expr).clone()),
                    descending: spec.descending,
                }
            } else {
                spec.clone()
            }
        })
        .collect()
}

fn sort_rows(rows: &mut Vec<Row>, specs: &[OrderSpec]) {
    rows.sort_by(|a, b| {
        for spec in specs {
            let (va, vb) = if let Some(ref expr) = spec.expr {
                (evaluate_expr(expr, a), evaluate_expr(expr, b))
            } else {
                (
                    a.get(&spec.column).cloned().unwrap_or(Value::Null),
                    b.get(&spec.column).cloned().unwrap_or(Value::Null),
                )
            };

            // NULLs sort last
            let ordering = match (&va, &vb) {
                (Value::Null, Value::Null) => Ordering::Equal,
                (Value::Null, _) => Ordering::Greater,
                (_, Value::Null) => Ordering::Less,
                (a_val, b_val) => {
                    compare_model_values(a_val, b_val).unwrap_or(Ordering::Equal)
                }
            };

            let ordering = if spec.descending {
                ordering.reverse()
            } else {
                ordering
            };

            if ordering != Ordering::Equal {
                return ordering;
            }
        }
        Ordering::Equal
    });
}

/// Convert a SqlValue to our model Value (for use in insert/update).
pub(crate) fn sql_value_to_value(sql_val: &SqlValue) -> Value {
    match sql_val {
        SqlValue::Null => Value::Null,
        SqlValue::String(s) => Value::String(s.clone()),
        SqlValue::Int(n) => Value::Int(*n),
        SqlValue::Float(f) => Value::Float(*f),
        SqlValue::Bool(b) => Value::Bool(*b),
        SqlValue::List(items) => {
            let strings: Vec<String> = items
                .iter()
                .filter_map(|v| match v {
                    SqlValue::String(s) => Some(s.clone()),
                    _ => None,
                })
                .collect();
            Value::List(strings)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_rows() -> Vec<Row> {
        vec![
            Row::from([
                ("path".into(), Value::String("a.md".into())),
                ("title".into(), Value::String("Alpha".into())),
                ("count".into(), Value::Int(10)),
            ]),
            Row::from([
                ("path".into(), Value::String("b.md".into())),
                ("title".into(), Value::String("Beta".into())),
                ("count".into(), Value::Int(5)),
            ]),
            Row::from([
                ("path".into(), Value::String("c.md".into())),
                ("title".into(), Value::String("Gamma".into())),
                ("count".into(), Value::Int(20)),
            ]),
        ]
    }

    #[test]
    fn test_select_all() {
        let q = SelectQuery {
            distinct: false,
            columns: ColumnList::All,
            table: "test".into(),
            table_alias: None,
            subquery: None,
            joins: vec![],
            where_clause: None,
            group_by: None,
            having: None,
            order_by: None,
            limit: None,
            ctes: vec![],
        };
        let (rows, _cols) = execute_inner(&q, &make_rows(), None).unwrap();
        assert_eq!(rows.len(), 3);
    }

    #[test]
    fn test_select_nonexistent_column_errors() {
        // Used to null-fill the unknown column so the header and the rows at
        // least agreed. I #67 asked for the error instead: a column that does
        // not exist is a different answer from a column that is empty.
        let q = parse_query("SELECT title, missing_col, count FROM test").unwrap();
        let q = match q {
            Statement::Select(s) => s,
            _ => panic!("expected SELECT"),
        };
        let err = execute_inner(&q, &make_rows(), None).unwrap_err().to_string();
        assert!(err.contains("unknown column 'missing_col' in SELECT"), "got: {err}");
    }

    fn make_dict_rows() -> Vec<Row> {
        use indexmap::IndexMap;
        // Two rows whose `params` is a Dict — mirrors strategies.params etc.
        let mk = |path: &str, ev: &str, sl: i64| {
            Row::from([
                ("path".into(), Value::String(path.into())),
                ("params".into(), Value::Dict(IndexMap::from([
                    ("event_type".to_string(), Value::String(ev.into())),
                    ("sl_pct".to_string(), Value::Int(sl)),
                ]))),
            ])
        };
        vec![mk("a.md", "buyback", 5), mk("b.md", "unlock", 8), mk("c.md", "buyback", 3)]
    }

    #[test]
    fn test_select_dotted_dict_key_projects_value() {
        // Regression: SELECT of a dict sub-key must resolve, not null out.
        // Previously WHERE resolved `params.x` but projection returned Null.
        let q = parse_query("SELECT path, params.event_type FROM test").unwrap();
        let q = match q { Statement::Select(s) => s, _ => panic!("expected SELECT") };
        let (rows, cols) = execute_inner(&q, &make_dict_rows(), None).unwrap();
        assert_eq!(cols, vec!["path", "params.event_type"]);
        assert_eq!(rows[0].get("params.event_type"), Some(&Value::String("buyback".into())));
        assert_eq!(rows[1].get("params.event_type"), Some(&Value::String("unlock".into())));
    }

    #[test]
    fn test_dotted_dict_key_select_and_where_agree() {
        let q = parse_query(
            "SELECT path FROM test WHERE params.event_type = 'buyback'").unwrap();
        let q = match q { Statement::Select(s) => s, _ => panic!("expected SELECT") };
        let (rows, _) = execute_inner(&q, &make_dict_rows(), None).unwrap();
        let paths: Vec<_> = rows.iter().map(|r| r.get("path").cloned().unwrap()).collect();
        assert_eq!(paths, vec![Value::String("a.md".into()), Value::String("c.md".into())]);
    }

    #[test]
    fn test_missing_dotted_dict_key_null_filled() {
        let q = parse_query("SELECT path, params.nope FROM test").unwrap();
        let q = match q { Statement::Select(s) => s, _ => panic!("expected SELECT") };
        let (rows, cols) = execute_inner(&q, &make_dict_rows(), None).unwrap();
        assert_eq!(cols, vec!["path", "params.nope"]);
        for row in &rows {
            assert_eq!(row.get("params.nope"), Some(&Value::Null));
        }
    }

    #[test]
    fn test_dotted_dict_key_is_not_null() {
        let q = parse_query(
            "SELECT path FROM test WHERE params.event_type IS NOT NULL").unwrap();
        let q = match q { Statement::Select(s) => s, _ => panic!("expected SELECT") };
        let (rows, _) = execute_inner(&q, &make_dict_rows(), None).unwrap();
        assert_eq!(rows.len(), 3); // all three rows have params.event_type
    }

    #[test]
    fn test_dotted_dict_key_in_and_like() {
        for (sql, expect) in [
            ("SELECT path FROM test WHERE params.event_type IN ('buyback','x')", 2),
            ("SELECT path FROM test WHERE params.event_type LIKE 'buy%'", 2),
            ("SELECT path FROM test WHERE params.event_type IS NULL", 0),
        ] {
            let q = parse_query(sql).unwrap();
            let q = match q { Statement::Select(s) => s, _ => panic!("expected SELECT") };
            let (rows, _) = execute_inner(&q, &make_dict_rows(), None).unwrap();
            assert_eq!(rows.len(), expect, "query: {sql}");
        }
    }

    #[test]
    fn test_group_by_dotted_dict_key() {
        let q = parse_query(
            "SELECT params.event_type, COUNT(*) FROM test GROUP BY params.event_type").unwrap();
        let q = match q { Statement::Select(s) => s, _ => panic!("expected SELECT") };
        let (rows, _) = execute_inner(&q, &make_dict_rows(), None).unwrap();
        // buyback (2 rows) and unlock (1 row)
        assert_eq!(rows.len(), 2);
        let buyback = rows.iter().find(|r|
            r.get("params.event_type") == Some(&Value::String("buyback".into()))).unwrap();
        assert_eq!(buyback.get("COUNT(*)"), Some(&Value::Int(2)));
    }

    #[test]
    fn test_select_duplicate_output_column_errors() {
        // A result row is keyed by output name; two columns with the same name
        // cannot both be represented, so the query must be rejected.
        let q = parse_query("SELECT title, title FROM test").unwrap();
        let q = match q {
            Statement::Select(s) => s,
            _ => panic!("expected SELECT"),
        };
        let err = execute_inner(&q, &make_rows(), None);
        assert!(err.is_err());
        let msg = err.unwrap_err().to_string();
        assert!(msg.contains("duplicate output column"), "got: {msg}");
    }

    #[test]
    fn test_select_all_sparse_rows_aligned() {
        // SELECT * unions keys across rows; a row missing an optional field
        // must still carry every header column (as Null) so header/rows align.
        let rows = vec![
            Row::from([
                ("path".into(), Value::String("a.md".into())),
                ("title".into(), Value::String("Alpha".into())),
                ("kill_reason".into(), Value::String("no edge".into())),
            ]),
            Row::from([
                ("path".into(), Value::String("b.md".into())),
                ("title".into(), Value::String("Beta".into())),
            ]),
        ];
        let q = parse_query("SELECT * FROM test").unwrap();
        let q = match q {
            Statement::Select(s) => s,
            _ => panic!("expected SELECT"),
        };
        let (result, cols) = execute_inner(&q, &rows, None).unwrap();
        assert!(cols.contains(&"kill_reason".to_string()));
        for row in &result {
            assert_eq!(row.len(), cols.len(), "row keys must match header length");
            for c in &cols {
                assert!(row.contains_key(c), "row missing header column {c}");
            }
        }
        // The row that lacked kill_reason now carries it as Null.
        let beta = result.iter().find(|r| r.get("path") == Some(&Value::String("b.md".into()))).unwrap();
        assert_eq!(beta.get("kill_reason"), Some(&Value::Null));
    }

    #[test]
    fn test_where_gt() {
        let q = SelectQuery {
            distinct: false,
            columns: ColumnList::All,
            table: "test".into(),
            table_alias: None,
            subquery: None,
            joins: vec![],
            where_clause: Some(WhereClause::Comparison(Comparison {
                column: "count".into(),
                op: CmpOp::Gt,
                value: Some(SqlValue::Int(5)),
                left_expr: Some(Expr::Column("count".into())),
                right_expr: Some(Expr::Literal(SqlValue::Int(5))),
            })),
            group_by: None,
            having: None,
            order_by: None,
            limit: None,
            ctes: vec![],
        };
        let (rows, _) = execute_inner(&q, &make_rows(), None).unwrap();
        assert_eq!(rows.len(), 2);
    }

    #[test]
    fn test_order_by_desc() {
        let q = SelectQuery {
            distinct: false,
            columns: ColumnList::All,
            table: "test".into(),
            table_alias: None,
            subquery: None,
            joins: vec![],
            where_clause: None,
            group_by: None,
            having: None,
            order_by: Some(vec![OrderSpec {
                column: "count".into(),
                expr: Some(Expr::Column("count".into())),
                descending: true,
            }]),
            limit: None,
            ctes: vec![],
        };
        let (rows, _) = execute_inner(&q, &make_rows(), None).unwrap();
        assert_eq!(rows[0]["count"], Value::Int(20));
        assert_eq!(rows[2]["count"], Value::Int(5));
    }

    #[test]
    fn test_limit() {
        let q = SelectQuery {
            distinct: false,
            columns: ColumnList::All,
            table: "test".into(),
            table_alias: None,
            subquery: None,
            joins: vec![],
            where_clause: None,
            group_by: None,
            having: None,
            order_by: None,
            limit: Some(2),
            ctes: vec![],
        };
        let (rows, _) = execute_inner(&q, &make_rows(), None).unwrap();
        assert_eq!(rows.len(), 2);
    }

    #[test]
    fn test_like() {
        let q = SelectQuery {
            distinct: false,
            columns: ColumnList::All,
            table: "test".into(),
            table_alias: None,
            subquery: None,
            joins: vec![],
            where_clause: Some(WhereClause::Comparison(Comparison {
                column: "title".into(),
                op: CmpOp::Like,
                value: Some(SqlValue::String("%lph%".into())),
                left_expr: Some(Expr::Column("title".into())),
                right_expr: None,
            })),
            group_by: None,
            having: None,
            order_by: None,
            limit: None,
            ctes: vec![],
        };
        let (rows, _) = execute_inner(&q, &make_rows(), None).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["title"], Value::String("Alpha".into()));
    }

    #[test]
    fn test_is_null() {
        let mut rows = make_rows();
        rows[1].insert("optional".into(), Value::Null);

        let q = SelectQuery {
            distinct: false,
            columns: ColumnList::All,
            table: "test".into(),
            table_alias: None,
            subquery: None,
            joins: vec![],
            where_clause: Some(WhereClause::Comparison(Comparison {
                column: "optional".into(),
                op: CmpOp::IsNull,
                value: None,
                left_expr: Some(Expr::Column("optional".into())),
                right_expr: None,
            })),
            group_by: None,
            having: None,
            order_by: None,
            limit: None,
            ctes: vec![],
        };
        let (result, _) = execute_inner(&q, &rows, None).unwrap();
        // All rows where optional is NULL or missing
        assert_eq!(result.len(), 3);
    }

    #[test]
    fn test_select_distinct_dedupes_and_projects() {
        // #61: DISTINCT returned every row with the column nulled.
        let rows = vec![
            Row::from([("path".into(), Value::String("1.md".into())), ("strategy".into(), Value::String("a".into()))]),
            Row::from([("path".into(), Value::String("2.md".into())), ("strategy".into(), Value::String("b".into()))]),
            Row::from([("path".into(), Value::String("3.md".into())), ("strategy".into(), Value::String("a".into()))]),
        ];
        let q = match parse_query("SELECT DISTINCT strategy FROM backtests").unwrap() {
            Statement::Select(s) => s,
            _ => panic!("expected SELECT"),
        };
        let (result, cols) = execute_inner(&q, &rows, None).unwrap();
        assert_eq!(cols, vec!["strategy"]);
        assert_eq!(result.len(), 2);
        let values: Vec<_> = result.iter().map(|r| r.get("strategy").unwrap().clone()).collect();
        assert_eq!(values, vec![Value::String("a".into()), Value::String("b".into())]);
    }

    #[test]
    fn test_select_distinct_applies_before_limit() {
        // SQL semantics: dedupe first, then LIMIT.
        let rows = vec![
            Row::from([("path".into(), Value::String("1.md".into())), ("s".into(), Value::String("a".into()))]),
            Row::from([("path".into(), Value::String("2.md".into())), ("s".into(), Value::String("a".into()))]),
            Row::from([("path".into(), Value::String("3.md".into())), ("s".into(), Value::String("b".into()))]),
            Row::from([("path".into(), Value::String("4.md".into())), ("s".into(), Value::String("c".into()))]),
        ];
        let q = match parse_query("SELECT DISTINCT s FROM t ORDER BY s LIMIT 2").unwrap() {
            Statement::Select(s) => s,
            _ => panic!("expected SELECT"),
        };
        let (result, _) = execute_inner(&q, &rows, None).unwrap();
        // Naive limit-then-dedupe would give ["a"] only.
        assert_eq!(result.len(), 2);
        assert_eq!(result[0].get("s"), Some(&Value::String("a".into())));
        assert_eq!(result[1].get("s"), Some(&Value::String("b".into())));
    }

    #[test]
    fn test_select_distinct_star() {
        let rows = vec![
            Row::from([("path".into(), Value::String("1.md".into())), ("s".into(), Value::String("a".into()))]),
            Row::from([("path".into(), Value::String("1.md".into())), ("s".into(), Value::String("a".into()))]),
            Row::from([("path".into(), Value::String("2.md".into())), ("s".into(), Value::String("b".into()))]),
        ];
        let q = match parse_query("SELECT DISTINCT * FROM t").unwrap() {
            Statement::Select(s) => s,
            _ => panic!("expected SELECT"),
        };
        let (result, _) = execute_inner(&q, &rows, None).unwrap();
        assert_eq!(result.len(), 2);
    }

    #[test]
    fn test_where_boolean_literal_filters_rows() {
        // #60 end-to-end: `flag = true` must match Bool rows, not evaluate
        // against a nonexistent column named "true" and return nothing.
        let mut rows = make_rows();
        rows[0].insert("flag".into(), Value::Bool(true));
        rows[1].insert("flag".into(), Value::Bool(false));
        rows[2].insert("flag".into(), Value::Bool(true));

        for (sql, expected) in [
            ("SELECT path FROM test WHERE flag = true", 2),
            ("SELECT path FROM test WHERE flag = FALSE", 1),
            ("SELECT path FROM test WHERE flag != true", 1),
        ] {
            let q = match parse_query(sql).unwrap() {
                Statement::Select(s) => s,
                _ => panic!("expected SELECT"),
            };
            let (result, _) = execute_inner(&q, &rows, None).unwrap();
            assert_eq!(result.len(), expected, "query: {sql}");
        }
    }

    // ── Expression evaluation tests ─────────────────────────��─────

    #[test]
    fn test_evaluate_expr_literal() {
        let row = Row::new();
        assert_eq!(evaluate_expr(&Expr::Literal(SqlValue::Int(42)), &row), Value::Int(42));
        assert_eq!(evaluate_expr(&Expr::Literal(SqlValue::Float(3.14)), &row), Value::Float(3.14));
        assert_eq!(evaluate_expr(&Expr::Literal(SqlValue::Null), &row), Value::Null);
    }

    #[test]
    fn test_evaluate_expr_column() {
        let row = Row::from([("x".into(), Value::Int(10))]);
        assert_eq!(evaluate_expr(&Expr::Column("x".into()), &row), Value::Int(10));
        assert_eq!(evaluate_expr(&Expr::Column("missing".into()), &row), Value::Null);
    }

    #[test]
    fn test_evaluate_expr_int_arithmetic() {
        let row = Row::from([("a".into(), Value::Int(10)), ("b".into(), Value::Int(3))]);
        let add = Expr::BinaryOp {
            left: Box::new(Expr::Column("a".into())),
            op: ArithOp::Add,
            right: Box::new(Expr::Column("b".into())),
        };
        assert_eq!(evaluate_expr(&add, &row), Value::Int(13));

        let sub = Expr::BinaryOp {
            left: Box::new(Expr::Column("a".into())),
            op: ArithOp::Sub,
            right: Box::new(Expr::Column("b".into())),
        };
        assert_eq!(evaluate_expr(&sub, &row), Value::Int(7));

        let mul = Expr::BinaryOp {
            left: Box::new(Expr::Column("a".into())),
            op: ArithOp::Mul,
            right: Box::new(Expr::Column("b".into())),
        };
        assert_eq!(evaluate_expr(&mul, &row), Value::Int(30));

        let div = Expr::BinaryOp {
            left: Box::new(Expr::Column("a".into())),
            op: ArithOp::Div,
            right: Box::new(Expr::Column("b".into())),
        };
        assert_eq!(evaluate_expr(&div, &row), Value::Int(3)); // integer division

        let modulo = Expr::BinaryOp {
            left: Box::new(Expr::Column("a".into())),
            op: ArithOp::Mod,
            right: Box::new(Expr::Column("b".into())),
        };
        assert_eq!(evaluate_expr(&modulo, &row), Value::Int(1));
    }

    #[test]
    fn test_evaluate_expr_float_coercion() {
        let row = Row::from([("a".into(), Value::Int(10)), ("b".into(), Value::Float(3.0))]);
        let add = Expr::BinaryOp {
            left: Box::new(Expr::Column("a".into())),
            op: ArithOp::Add,
            right: Box::new(Expr::Column("b".into())),
        };
        assert_eq!(evaluate_expr(&add, &row), Value::Float(13.0));
    }

    #[test]
    fn test_evaluate_expr_null_propagation() {
        let row = Row::from([("a".into(), Value::Int(10))]);
        let add = Expr::BinaryOp {
            left: Box::new(Expr::Column("a".into())),
            op: ArithOp::Add,
            right: Box::new(Expr::Column("missing".into())),
        };
        assert_eq!(evaluate_expr(&add, &row), Value::Null);
    }

    #[test]
    fn test_evaluate_expr_div_by_zero() {
        let row = Row::from([("a".into(), Value::Int(10)), ("b".into(), Value::Int(0))]);
        let div = Expr::BinaryOp {
            left: Box::new(Expr::Column("a".into())),
            op: ArithOp::Div,
            right: Box::new(Expr::Column("b".into())),
        };
        assert_eq!(evaluate_expr(&div, &row), Value::Null);
    }

    #[test]
    fn test_evaluate_expr_unary_minus() {
        let row = Row::from([("x".into(), Value::Int(5))]);
        let neg = Expr::UnaryMinus(Box::new(Expr::Column("x".into())));
        assert_eq!(evaluate_expr(&neg, &row), Value::Int(-5));
    }

    #[test]
    fn test_select_with_expression() {
        // Integration test: SELECT count * 2 AS doubled FROM test
        let stmt = crate::query_parser::parse_query(
            "SELECT count * 2 AS doubled FROM test"
        ).unwrap();
        if let crate::query_parser::Statement::Select(q) = stmt {
            let (rows, cols) = execute_inner(&q, &make_rows(), None).unwrap();
            assert_eq!(cols, vec!["doubled"]);
            assert_eq!(rows.len(), 3);
            // Rows are: count=10, count=5, count=20
            let values: Vec<Value> = rows.iter().map(|r| r["doubled"].clone()).collect();
            assert!(values.contains(&Value::Int(20)));
            assert!(values.contains(&Value::Int(10)));
            assert!(values.contains(&Value::Int(40)));
        } else {
            panic!("Expected Select");
        }
    }

    #[test]
    fn test_where_with_expression() {
        // SELECT * FROM test WHERE count * 2 > 15
        let stmt = crate::query_parser::parse_query(
            "SELECT * FROM test WHERE count * 2 > 15"
        ).unwrap();
        if let crate::query_parser::Statement::Select(q) = stmt {
            let (rows, _) = execute_inner(&q, &make_rows(), None).unwrap();
            // count=10 → 20 > 15 ✓, count=5 → 10 > 15 ✗, count=20 → 40 > 15 ✓
            assert_eq!(rows.len(), 2);
        } else {
            panic!("Expected Select");
        }
    }

    #[test]
    fn test_order_by_expression() {
        // SELECT * FROM test ORDER BY count * -1 ASC (effectively DESC by count)
        let stmt = crate::query_parser::parse_query(
            "SELECT title, count FROM test ORDER BY count * -1 ASC"
        ).unwrap();
        if let crate::query_parser::Statement::Select(q) = stmt {
            let (rows, _) = execute_inner(&q, &make_rows(), None).unwrap();
            // count: 20 → -20, 10 → -10, 5 → -5, ASC means -20, -10, -5
            assert_eq!(rows[0]["count"], Value::Int(20));
            assert_eq!(rows[1]["count"], Value::Int(10));
            assert_eq!(rows[2]["count"], Value::Int(5));
        } else {
            panic!("Expected Select");
        }
    }

    // ── CASE WHEN evaluation tests ────────────────────────────────

    #[test]
    fn test_case_when_eval_basic() {
        let row = Row::from([("status".into(), Value::String("ACTIVE".into()))]);
        let expr = Expr::Case {
            whens: vec![(
                WhereClause::Comparison(Comparison {
                    column: "status".into(),
                    op: CmpOp::Eq,
                    value: Some(SqlValue::String("ACTIVE".into())),
                    left_expr: Some(Expr::Column("status".into())),
                    right_expr: Some(Expr::Literal(SqlValue::String("ACTIVE".into()))),
                }),
                Box::new(Expr::Literal(SqlValue::Int(1))),
            )],
            else_expr: Some(Box::new(Expr::Literal(SqlValue::Int(0)))),
        };
        assert_eq!(evaluate_expr(&expr, &row), Value::Int(1));
    }

    #[test]
    fn test_case_when_eval_else() {
        let row = Row::from([("status".into(), Value::String("KILLED".into()))]);
        let expr = Expr::Case {
            whens: vec![(
                WhereClause::Comparison(Comparison {
                    column: "status".into(),
                    op: CmpOp::Eq,
                    value: Some(SqlValue::String("ACTIVE".into())),
                    left_expr: Some(Expr::Column("status".into())),
                    right_expr: Some(Expr::Literal(SqlValue::String("ACTIVE".into()))),
                }),
                Box::new(Expr::Literal(SqlValue::Int(1))),
            )],
            else_expr: Some(Box::new(Expr::Literal(SqlValue::Int(0)))),
        };
        assert_eq!(evaluate_expr(&expr, &row), Value::Int(0));
    }

    #[test]
    fn test_case_when_eval_no_else_null() {
        let row = Row::from([("x".into(), Value::Int(99))]);
        let expr = Expr::Case {
            whens: vec![(
                WhereClause::Comparison(Comparison {
                    column: "x".into(),
                    op: CmpOp::Eq,
                    value: Some(SqlValue::Int(1)),
                    left_expr: Some(Expr::Column("x".into())),
                    right_expr: Some(Expr::Literal(SqlValue::Int(1))),
                }),
                Box::new(Expr::Literal(SqlValue::String("one".into()))),
            )],
            else_expr: None,
        };
        assert_eq!(evaluate_expr(&expr, &row), Value::Null);
    }

    #[test]
    fn test_case_when_in_aggregate_query() {
        // SUM(CASE WHEN count > 5 THEN count ELSE 0 END)
        // Rows: count=10, count=5, count=20 → should sum 10 + 0 + 20 = 30
        let stmt = crate::query_parser::parse_query(
            "SELECT SUM(CASE WHEN count > 5 THEN count ELSE 0 END) AS total FROM test"
        ).unwrap();
        if let crate::query_parser::Statement::Select(q) = stmt {
            let (rows, cols) = execute_inner(&q, &make_rows(), None).unwrap();
            assert_eq!(cols, vec!["total"]);
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0]["total"], Value::Float(30.0));
        } else {
            panic!("Expected Select");
        }
    }

    #[test]
    fn test_case_when_with_unary_minus_in_aggregate() {
        // SUM(CASE WHEN title = 'Alpha' THEN count ELSE -count END)
        // Alpha: 10, Beta: -5, Gamma: -20 → 10 - 5 - 20 = -15
        let stmt = crate::query_parser::parse_query(
            "SELECT SUM(CASE WHEN title = 'Alpha' THEN count ELSE -count END) AS net FROM test"
        ).unwrap();
        if let crate::query_parser::Statement::Select(q) = stmt {
            let (rows, _) = execute_inner(&q, &make_rows(), None).unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0]["net"], Value::Float(-15.0));
        } else {
            panic!("Expected Select");
        }
    }

    #[test]
    fn test_dateadd_with_dict_in_group_by() {
        // Simulate a joined row with a dict field, then GROUP BY + DateAdd expr
        use indexmap::IndexMap;
        let mut params = IndexMap::new();
        params.insert("exit_days".to_string(), Value::Int(21));

        let rows = vec![
            Row::from([
                ("o.token".into(), Value::String("BTC".into())),
                ("o.event_date".into(), Value::Date(
                    chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap()
                )),
                ("o.size".into(), Value::Int(100)),
                ("s.params".into(), Value::Dict(params.clone())),
            ]),
            Row::from([
                ("o.token".into(), Value::String("BTC".into())),
                ("o.event_date".into(), Value::Date(
                    chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap()
                )),
                ("o.size".into(), Value::Int(50)),
                ("s.params".into(), Value::Dict(params.clone())),
            ]),
        ];

        let q = SelectQuery {
            distinct: false,
            columns: ColumnList::Named(vec![
                SelectExpr::Column("o.token".into()),
                SelectExpr::Column("o.event_date".into()),
                SelectExpr::Expr {
                    expr: Expr::DateAdd {
                        date: Box::new(Expr::Column("o.event_date".into())),
                        days: Box::new(Expr::Column("s.params.exit_days".into())),
                    },
                    alias: Some("exit_date".into()),
                },
                SelectExpr::Aggregate {
                    func: AggFunc::Sum,
                    arg: "o.size".into(),
                    arg_expr: Some(Expr::Column("o.size".into())),
                    alias: Some("total".into()),
                },
            ]),
            table: "orders".into(),
            table_alias: None,
            subquery: None,
            joins: vec![],
            where_clause: None,
            group_by: Some(vec!["o.token".into(), "o.event_date".into()]),
            having: None,
            order_by: None,
            limit: None,
            ctes: vec![],
        };

        let (rows, cols) = execute_inner(&q, &rows, None).unwrap();
        assert_eq!(rows.len(), 1);
        assert!(cols.contains(&"exit_date".to_string()));
        assert_eq!(rows[0]["total"], Value::Float(150.0));
        // The key test: exit_date should be 2026-01-22, not Null
        assert_eq!(
            rows[0]["exit_date"],
            Value::Date(chrono::NaiveDate::from_ymd_opt(2026, 1, 22).unwrap())
        );
    }

    #[test]
    fn test_aggregate_arithmetic() {
        // SUM(count) for all rows = 10 + 5 + 20 = 35
        // COUNT(*) = 3
        // SUM produces Float, COUNT produces Int → mixed → Float division
        let stmt = crate::query_parser::parse_query(
            "SELECT SUM(count) / COUNT(*) AS avg_count FROM test"
        ).unwrap();
        if let crate::query_parser::Statement::Select(q) = stmt {
            let (rows, cols) = execute_inner(&q, &make_rows(), None).unwrap();
            assert_eq!(cols, vec!["avg_count"]);
            assert_eq!(rows.len(), 1);
            match &rows[0]["avg_count"] {
                Value::Float(f) => assert!((f - 11.666666666666666).abs() < 0.001),
                other => panic!("Expected Float, got {:?}", other),
            }
        } else {
            panic!("Expected Select");
        }
    }

    #[test]
    fn test_aggregate_subtraction_with_group_by() {
        let rows = vec![
            {
                let mut r = Row::new();
                r.insert("token".into(), Value::String("BTC".into()));
                r.insert("side".into(), Value::String("BUY".into()));
                r.insert("size".into(), Value::Float(100.0));
                r
            },
            {
                let mut r = Row::new();
                r.insert("token".into(), Value::String("BTC".into()));
                r.insert("side".into(), Value::String("SELL".into()));
                r.insert("size".into(), Value::Float(60.0));
                r
            },
        ];
        let stmt = crate::query_parser::parse_query(
            "SELECT token, SUM(CASE WHEN side = 'BUY' THEN size ELSE 0 END) - SUM(CASE WHEN side = 'SELL' THEN size ELSE 0 END) AS net FROM test GROUP BY token"
        ).unwrap();
        if let crate::query_parser::Statement::Select(q) = stmt {
            let (result, _) = execute_inner(&q, &rows, None).unwrap();
            assert_eq!(result.len(), 1);
            assert_eq!(result[0]["net"], Value::Float(40.0));
        } else {
            panic!("Expected Select");
        }
    }

    // ── Issue #42: Aggregate subtraction without GROUP BY ──

    #[test]
    fn test_aggregate_subtraction_no_group() {
        // SUM(count) = 10 + 5 + 20 = 35, COUNT(*) = 3, diff = 35 - 3 = 32
        let stmt = crate::query_parser::parse_query(
            "SELECT SUM(count) - COUNT(*) as diff FROM test"
        ).unwrap();
        if let crate::query_parser::Statement::Select(q) = stmt {
            let (rows, cols) = execute_inner(&q, &make_rows(), None).unwrap();
            assert_eq!(cols, vec!["diff"]);
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0]["diff"], Value::Float(32.0));
        } else {
            panic!("Expected Select");
        }
    }

    // ── Issue #42: Aggregate division with GROUP BY ──

    #[test]
    fn test_aggregate_division_with_group_by() {
        let rows = vec![
            {
                let mut r = Row::new();
                r.insert("category".into(), Value::String("A".into()));
                r.insert("count".into(), Value::Int(10));
                r
            },
            {
                let mut r = Row::new();
                r.insert("category".into(), Value::String("A".into()));
                r.insert("count".into(), Value::Int(20));
                r
            },
            {
                let mut r = Row::new();
                r.insert("category".into(), Value::String("B".into()));
                r.insert("count".into(), Value::Int(6));
                r
            },
        ];
        // Group A: SUM(count)=30, COUNT(*)=2, ratio=15.0
        // Group B: SUM(count)=6, COUNT(*)=1, ratio=6.0
        let stmt = crate::query_parser::parse_query(
            "SELECT category, SUM(count) / COUNT(*) as ratio FROM test GROUP BY category"
        ).unwrap();
        if let crate::query_parser::Statement::Select(q) = stmt {
            let (result, cols) = execute_inner(&q, &rows, None).unwrap();
            assert!(cols.contains(&"ratio".to_string()));
            assert_eq!(result.len(), 2);
            // Find group A and B by category value
            let group_a = result.iter().find(|r| r["category"] == Value::String("A".into())).unwrap();
            let group_b = result.iter().find(|r| r["category"] == Value::String("B".into())).unwrap();
            match &group_a["ratio"] {
                Value::Float(f) => assert!((f - 15.0).abs() < 0.001),
                other => panic!("Expected Float for group A ratio, got {:?}", other),
            }
            match &group_b["ratio"] {
                Value::Float(f) => assert!((f - 6.0).abs() < 0.001),
                other => panic!("Expected Float for group B ratio, got {:?}", other),
            }
        } else {
            panic!("Expected Select");
        }
    }

    // ── Window function tests ────────────────────────────────────

    #[test]
    fn test_window_row_number() {
        let stmt = crate::query_parser::parse_query(
            "SELECT title, ROW_NUMBER() OVER (ORDER BY count DESC) AS rn FROM test"
        ).unwrap();
        if let crate::query_parser::Statement::Select(q) = stmt {
            let (rows, cols) = execute_inner(&q, &make_rows(), None).unwrap();
            assert_eq!(cols, vec!["title", "rn"]);
            assert_eq!(rows.len(), 3);
            let by_title: HashMap<String, i64> = rows.iter()
                .map(|r| (r["title"].to_display_string(), match &r["rn"] { Value::Int(n) => *n, _ => panic!("Expected Int") }))
                .collect();
            assert_eq!(by_title["Gamma"], 1); // count=20
            assert_eq!(by_title["Alpha"], 2); // count=10
            assert_eq!(by_title["Beta"], 3);  // count=5
        } else {
            panic!("Expected Select");
        }
    }

    #[test]
    fn test_window_rank_with_ties() {
        let mut rows = make_rows();
        rows[0].insert("count".into(), Value::Int(10));
        rows[1].insert("count".into(), Value::Int(10));
        rows[2].insert("count".into(), Value::Int(5));

        let stmt = crate::query_parser::parse_query(
            "SELECT title, RANK() OVER (ORDER BY count DESC) AS rnk FROM test"
        ).unwrap();
        if let crate::query_parser::Statement::Select(q) = stmt {
            let (result, _) = execute_inner(&q, &rows, None).unwrap();
            let ranks: Vec<i64> = result.iter()
                .map(|r| match &r["rnk"] { Value::Int(n) => *n, _ => panic!("Expected Int") })
                .collect();
            assert!(ranks.contains(&1)); // two tied at rank 1
            assert!(ranks.iter().filter(|&&r| r == 1).count() == 2);
            assert!(ranks.contains(&3)); // rank 3 (gap after tie)
        } else {
            panic!("Expected Select");
        }
    }

    #[test]
    fn test_window_dense_rank() {
        let mut rows = make_rows();
        rows[0].insert("count".into(), Value::Int(10));
        rows[1].insert("count".into(), Value::Int(10));
        rows[2].insert("count".into(), Value::Int(5));

        let stmt = crate::query_parser::parse_query(
            "SELECT title, DENSE_RANK() OVER (ORDER BY count DESC) AS dr FROM test"
        ).unwrap();
        if let crate::query_parser::Statement::Select(q) = stmt {
            let (result, _) = execute_inner(&q, &rows, None).unwrap();
            let ranks: Vec<i64> = result.iter()
                .map(|r| match &r["dr"] { Value::Int(n) => *n, _ => panic!("Expected Int") })
                .collect();
            assert!(ranks.iter().filter(|&&r| r == 1).count() == 2);
            assert!(ranks.contains(&2)); // dense rank: no gap
            assert!(!ranks.contains(&3));
        } else {
            panic!("Expected Select");
        }
    }

    #[test]
    fn test_window_lag() {
        let stmt = crate::query_parser::parse_query(
            "SELECT title, LAG(count, 1) OVER (ORDER BY count ASC) AS prev FROM test"
        ).unwrap();
        if let crate::query_parser::Statement::Select(q) = stmt {
            let (rows, _) = execute_inner(&q, &make_rows(), None).unwrap();
            // Sorted ASC: Beta(5), Alpha(10), Gamma(20)
            // LAG: NULL, 5, 10
            let first = rows.iter().find(|r| r["title"] == Value::String("Beta".into())).unwrap();
            assert_eq!(first["prev"], Value::Null);
            let second = rows.iter().find(|r| r["title"] == Value::String("Alpha".into())).unwrap();
            assert_eq!(second["prev"], Value::Int(5));
            let third = rows.iter().find(|r| r["title"] == Value::String("Gamma".into())).unwrap();
            assert_eq!(third["prev"], Value::Int(10));
        } else {
            panic!("Expected Select");
        }
    }

    #[test]
    fn test_window_lead() {
        let stmt = crate::query_parser::parse_query(
            "SELECT title, LEAD(count, 1) OVER (ORDER BY count ASC) AS next FROM test"
        ).unwrap();
        if let crate::query_parser::Statement::Select(q) = stmt {
            let (rows, _) = execute_inner(&q, &make_rows(), None).unwrap();
            let first = rows.iter().find(|r| r["title"] == Value::String("Beta".into())).unwrap();
            assert_eq!(first["next"], Value::Int(10));
            let last = rows.iter().find(|r| r["title"] == Value::String("Gamma".into())).unwrap();
            assert_eq!(last["next"], Value::Null);
        } else {
            panic!("Expected Select");
        }
    }

    #[test]
    fn test_window_sum_partition() {
        let rows = vec![
            Row::from([
                ("cat".into(), Value::String("A".into())),
                ("val".into(), Value::Int(10)),
            ]),
            Row::from([
                ("cat".into(), Value::String("A".into())),
                ("val".into(), Value::Int(20)),
            ]),
            Row::from([
                ("cat".into(), Value::String("B".into())),
                ("val".into(), Value::Int(5)),
            ]),
        ];
        let stmt = crate::query_parser::parse_query(
            "SELECT cat, val, SUM(val) OVER (PARTITION BY cat) AS cat_total FROM test"
        ).unwrap();
        if let crate::query_parser::Statement::Select(q) = stmt {
            let (result, cols) = execute_inner(&q, &rows, None).unwrap();
            assert_eq!(cols, vec!["cat", "val", "cat_total"]);
            assert_eq!(result.len(), 3);
            let a_rows: Vec<_> = result.iter().filter(|r| r["cat"] == Value::String("A".into())).collect();
            assert_eq!(a_rows.len(), 2);
            for r in &a_rows {
                assert_eq!(r["cat_total"], Value::Float(30.0));
            }
            let b_row = result.iter().find(|r| r["cat"] == Value::String("B".into())).unwrap();
            assert_eq!(b_row["cat_total"], Value::Float(5.0));
        } else {
            panic!("Expected Select");
        }
    }

    #[test]
    fn test_window_with_where_order_limit() {
        let stmt = crate::query_parser::parse_query(
            "SELECT title, ROW_NUMBER() OVER (ORDER BY count DESC) AS rn FROM test WHERE count > 4 ORDER BY rn LIMIT 2"
        ).unwrap();
        if let crate::query_parser::Statement::Select(q) = stmt {
            let (result, _) = execute_inner(&q, &make_rows(), None).unwrap();
            assert_eq!(result.len(), 2);
            assert_eq!(result[0]["rn"], Value::Int(1));
            assert_eq!(result[1]["rn"], Value::Int(2));
        } else {
            panic!("Expected Select");
        }
    }
}
