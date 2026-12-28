//! JOIN query execution for multi-table queries.

use std::collections::HashMap;

use crate::errors::MdqlError;
use crate::model::{Row, Value};
use crate::query_ast::*;
use crate::query_engine::evaluate;
use crate::schema::Schema;


/// Fill in the ON clause of every JOIN written without one, from the database's
/// declared foreign keys.
///
/// `foreign_keys` in the database `_mdql.md` described the shape of the data
/// and nothing else: the query engine never read it, so you hand-wrote
/// `ON activities.goal = goals.path` for a join the database already declares.
/// `FROM activities JOIN goals` now means "join them the way the schema says
/// they join".
///
/// A foreign key counts if it connects the joined table to anything already in
/// scope — the FROM table or an earlier join — in either direction. Nothing
/// connects them, or more than one key does, and the query is rejected rather
/// than guessed at.
pub fn resolve_fk_joins(
    query: &mut SelectQuery,
    foreign_keys: &[crate::database::ForeignKey],
) -> crate::errors::Result<()> {
    if query.joins.iter().all(|j| j.condition.is_some()) {
        return Ok(());
    }

    // Query name (alias, else table name) -> real table name, in scope order.
    let mut in_scope: Vec<(String, String)> = vec![(
        query
            .table_alias
            .clone()
            .unwrap_or_else(|| query.table.clone()),
        query.table.clone(),
    )];

    for i in 0..query.joins.len() {
        let right_table = query.joins[i].table.clone();
        let right_name = query.joins[i]
            .alias
            .clone()
            .unwrap_or_else(|| right_table.clone());

        if query.joins[i].condition.is_none() {
            let mut matches: Vec<(String, String)> = Vec::new();
            let mut described: Vec<String> = Vec::new();

            for (left_name, left_table) in &in_scope {
                for fk in foreign_keys {
                    // right references left, or left references right.
                    let pair = if fk.from_table == right_table && fk.to_table == *left_table {
                        Some((
                            format!("{}.{}", right_name, fk.from_column),
                            format!("{}.{}", left_name, fk.to_column),
                        ))
                    } else if fk.from_table == *left_table && fk.to_table == right_table {
                        Some((
                            format!("{}.{}", left_name, fk.from_column),
                            format!("{}.{}", right_name, fk.to_column),
                        ))
                    } else {
                        None
                    };

                    if let Some(pair) = pair {
                        described.push(format!(
                            "{}.{} -> {}.{}",
                            fk.from_table, fk.from_column, fk.to_table, fk.to_column
                        ));
                        matches.push(pair);
                    }
                }
            }

            matches.dedup();
            described.dedup();

            let (left_col, right_col) = match matches.len() {
                1 => matches.pop().unwrap(),
                0 => {
                    let names: Vec<&str> =
                        in_scope.iter().map(|(n, _)| n.as_str()).collect();
                    return Err(MdqlError::QueryExecution(format!(
                        "JOIN {} has no ON clause and no foreign key connects it to {} — \
                         declare one in _mdql.md or write the ON clause",
                        right_name,
                        names.join(", ")
                    )));
                }
                _ => {
                    return Err(MdqlError::QueryExecution(format!(
                        "JOIN {} has no ON clause and {} foreign keys could apply ({}) — \
                         write the ON clause to say which",
                        right_name,
                        described.len(),
                        described.join(", ")
                    )));
                }
            };

            query.joins[i].condition = Some(crate::query_parser::parse_predicate(&format!(
                "`{}` = `{}`",
                left_col, right_col
            ))?);
        }

        in_scope.push((right_name, right_table));
    }

    Ok(())
}

pub fn execute_join_query(
    query: &SelectQuery,
    tables: &HashMap<String, (Schema, Vec<Row>)>,
) -> crate::errors::Result<(Vec<Row>, Vec<String>)> {
    if query.joins.is_empty() {
        return Err(MdqlError::QueryExecution("No JOIN clause in query".into()));
    }

    let left_name = &query.table;
    let left_alias = query.table_alias.as_deref().unwrap_or(left_name);

    let (_left_schema, left_rows) = tables.get(left_name.as_str()).ok_or_else(|| {
        MdqlError::QueryExecution(format!("Unknown table '{}'", left_name))
    })?;

    let mut current_rows: Vec<Row> = left_rows
        .iter()
        .map(|r| {
            let mut prefixed = Row::new();
            for (k, v) in r {
                prefixed.insert(format!("{}.{}", left_alias, k), v.clone());
            }
            prefixed
        })
        .collect();

    for join in &query.joins {
        let right_name = &join.table;
        let right_alias = join.alias.as_deref().unwrap_or(right_name);

        let (_right_schema, right_rows) = tables.get(right_name.as_str()).ok_or_else(|| {
            MdqlError::QueryExecution(format!("Unknown table '{}'", right_name))
        })?;

        let right_columns: Vec<String> = right_rows
            .first()
            .map(|r| r.keys().cloned().collect())
            .unwrap_or_default();

        let mut next_rows: Vec<Row> = Vec::new();
        for lr in &current_rows {
            let mut matched = false;
            for rr in right_rows {
                let mut merged = lr.clone();
                for (k, v) in rr {
                    merged.insert(format!("{}.{}", right_alias, k), v.clone());
                }
                let condition = join.condition.as_ref().ok_or_else(|| {
                    MdqlError::QueryExecution(format!(
                        "JOIN {} has no ON clause and no foreign key was resolved for it",
                        right_name
                    ))
                })?;
                if evaluate(condition, &merged) {
                    next_rows.push(merged);
                    matched = true;
                }
            }
            if !matched && join.join_type == JoinType::Left {
                let mut merged = lr.clone();
                for col in &right_columns {
                    merged.insert(format!("{}.{}", right_alias, col), Value::Null);
                }
                next_rows.push(merged);
            }
        }
        current_rows = next_rows;
    }

    let (mut result, columns) = super::query_engine::execute_inner(query, &current_rows, None)?;

    if !result.is_empty() {
        let mut base_counts: HashMap<String, usize> = HashMap::new();
        for key in &columns {
            if let Some((_prefix, base)) = key.split_once('.') {
                *base_counts.entry(base.to_string()).or_default() += 1;
            }
        }
        let unique_bases: Vec<String> = base_counts
            .into_iter()
            .filter(|(_, count)| *count == 1)
            .map(|(base, _)| base)
            .collect();

        if !unique_bases.is_empty() {
            let unique_set: std::collections::HashSet<&str> =
                unique_bases.iter().map(|s| s.as_str()).collect();
            for row in &mut result {
                let additions: Vec<(String, Value)> = row
                    .iter()
                    .filter_map(|(k, v)| {
                        k.split_once('.').and_then(|(_, base)| {
                            if unique_set.contains(base) {
                                Some((base.to_string(), v.clone()))
                            } else {
                                None
                            }
                        })
                    })
                    .collect();
                for (k, v) in additions {
                    row.insert(k, v);
                }
            }
        }
    }

    Ok((result, columns))
}
