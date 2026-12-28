//! Format query/inspect results for output.

use std::collections::HashMap;

use crate::model::{Row, Value};
use crate::schema::Schema;

/// Name of the column that holds the original column names after a transpose.
pub const TRANSPOSE_FIELD_COLUMN: &str = "field";

/// Label used for the single data column when transposing a one-row result.
pub const TRANSPOSE_VALUE_COLUMN: &str = "value";

/// Resolve the column list for a result set, and its order.
///
/// `Row` is a `HashMap`, so its key order is whatever the map's seed makes it.
/// Deriving columns by walking the keys therefore gave a different order on
/// every run — the bug `SELECT *` had until 0.5.41, which `inspect` kept
/// because its path had no schema to order by.
///
/// With a schema, declared order wins: primary key, frontmatter, sections,
/// keeping only the ones the rows carry. Whatever is left is sorted, so a
/// result set with no schema at all still comes out the same way twice.
///
/// This is the single answer to the question; `SELECT *` and `inspect` both
/// ask it here.
pub fn resolve_columns(
    rows: &[Row],
    columns: Option<&[String]>,
    schema: Option<&Schema>,
) -> Vec<String> {
    if let Some(c) = columns {
        return c.to_vec();
    }

    let mut out: Vec<String> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();

    if let Some(schema) = schema {
        for name in schema.declared_columns() {
            if !seen.contains(name) && rows.iter().any(|r| r.contains_key(name)) {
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

/// Transpose a result set — columns become rows, rows become columns, the way
/// `DataFrame.T` does in pandas.
///
/// The first output column is `field` and carries the original column names.
/// One column follows per input row, labelled `value` when there is a single
/// row and by the row's ordinal (`0`, `1`, …) otherwise, which mirrors pandas'
/// default RangeIndex. Values keep their types, so `--format json` and
/// `--format csv` transpose as faithfully as the table renderer does.
pub fn transpose_results(rows: &[Row], columns: &[String]) -> (Vec<Row>, Vec<String>) {
    if rows.is_empty() || columns.is_empty() {
        return (Vec::new(), Vec::new());
    }

    let labels: Vec<String> = if rows.len() == 1 {
        vec![TRANSPOSE_VALUE_COLUMN.to_string()]
    } else {
        (0..rows.len()).map(|i| i.to_string()).collect()
    };

    let mut out_cols = Vec::with_capacity(labels.len() + 1);
    out_cols.push(TRANSPOSE_FIELD_COLUMN.to_string());
    out_cols.extend(labels.iter().cloned());

    let out_rows: Vec<Row> = columns
        .iter()
        .map(|col| {
            let mut out: Row = HashMap::with_capacity(labels.len() + 1);
            out.insert(
                TRANSPOSE_FIELD_COLUMN.to_string(),
                Value::String(col.clone()),
            );
            for (i, label) in labels.iter().enumerate() {
                let v = rows[i].get(col).cloned().unwrap_or(Value::Null);
                out.insert(label.clone(), v);
            }
            out
        })
        .collect();

    (out_rows, out_cols)
}

/// `format_results`, optionally transposing the result set first.
pub fn format_results_with(
    rows: &[Row],
    columns: Option<&[String]>,
    output_format: &str,
    truncate: usize,
    transpose: bool,
) -> String {
    if !transpose {
        return format_results(rows, columns, output_format, truncate);
    }
    let cols = resolve_columns(rows, columns, None);
    let (t_rows, t_cols) = transpose_results(rows, &cols);
    format_results(&t_rows, Some(&t_cols), output_format, truncate)
}

pub fn format_results(
    rows: &[Row],
    columns: Option<&[String]>,
    output_format: &str,
    truncate: usize,
) -> String {
    let cols = resolve_columns(rows, columns, None);

    // An empty result still has to be valid output in its own format: `[]` for
    // json and a bare header for csv. Returning the prose "No results." for
    // every format broke any pipe into jq with a parse error naming nothing.
    if rows.is_empty() {
        return match output_format {
            "json" => "[]".to_string(),
            "csv" => cols.join(","),
            _ => "No results.".to_string(),
        };
    }

    match output_format {
        "json" => format_json(rows, &cols),
        "csv" => format_csv(rows, &cols),
        _ => format_table(rows, &cols, truncate),
    }
}

fn format_json(rows: &[Row], columns: &[String]) -> String {
    let projected: Vec<serde_json::Value> = rows
        .iter()
        .map(|r| {
            let mut obj = serde_json::Map::new();
            for c in columns {
                let val = r.get(c).unwrap_or(&Value::Null);
                obj.insert(c.clone(), value_to_json(val));
            }
            serde_json::Value::Object(obj)
        })
        .collect();

    serde_json::to_string_pretty(&projected).unwrap_or_default()
}

fn value_to_json(val: &Value) -> serde_json::Value {
    match val {
        Value::Null => serde_json::Value::Null,
        Value::String(s) => serde_json::Value::String(s.clone()),
        Value::Int(n) => serde_json::json!(*n),
        Value::Float(f) => serde_json::json!(*f),
        Value::Bool(b) => serde_json::Value::Bool(*b),
        Value::Date(d) => serde_json::Value::String(d.format("%Y-%m-%d").to_string()),
        Value::DateTime(dt) => serde_json::Value::String(dt.format("%Y-%m-%dT%H:%M:%S").to_string()),
        Value::List(items) => {
            serde_json::Value::Array(items.iter().map(|s| serde_json::Value::String(s.clone())).collect())
        }
        Value::Dict(map) => {
            let obj: serde_json::Map<String, serde_json::Value> = map.iter()
                .map(|(k, v)| (k.clone(), value_to_json(v)))
                .collect();
            serde_json::Value::Object(obj)
        }
    }
}

/// No trailing newline, like every other format here: the caller's `println!`
/// supplies the last one. Ending the string with one as well put a blank line
/// after every CSV result.
fn format_csv(rows: &[Row], columns: &[String]) -> String {
    let mut lines: Vec<String> = Vec::with_capacity(rows.len() + 1);
    lines.push(columns.join(","));
    for r in rows {
        lines.push(
            columns
                .iter()
                .map(|c| csv_value(r.get(c).unwrap_or(&Value::Null)))
                .collect::<Vec<String>>()
                .join(","),
        );
    }
    lines.join("\n")
}

fn csv_value(val: &Value) -> String {
    match val {
        Value::Null => String::new(),
        Value::List(items) => items.join(";"),
        Value::Date(d) => d.format("%Y-%m-%d").to_string(),
        Value::DateTime(dt) => dt.format("%Y-%m-%dT%H:%M:%S").to_string(),
        Value::Dict(map) => {
            let obj: serde_json::Map<String, serde_json::Value> = map.iter()
                .map(|(k, v)| (k.clone(), value_to_json(v)))
                .collect();
            serde_json::to_string(&serde_json::Value::Object(obj)).unwrap_or_default()
        }
        other => other.to_display_string(),
    }
}

fn format_table(rows: &[Row], columns: &[String], truncate: usize) -> String {
    let ncols = columns.len();
    if ncols == 0 {
        return "No results.".to_string();
    }

    // First pass: collect raw (newline-flattened, trimmed) cell strings and natural widths
    let mut natural_widths: Vec<usize> = columns.iter().map(|c| c.chars().count()).collect();

    let raw_cells: Vec<Vec<String>> = rows
        .iter()
        .map(|r| {
            columns
                .iter()
                .enumerate()
                .map(|(i, c)| {
                    let val = r.get(c).unwrap_or(&Value::Null);
                    let s = val.to_display_string().replace('\n', " ");
                    let s = s.trim().to_string();
                    let char_len = s.chars().count();
                    if char_len > natural_widths[i] {
                        natural_widths[i] = char_len;
                    }
                    s
                })
                .collect()
        })
        .collect();

    // Determine effective max width per column
    let gap = 2; // spaces between columns
    let total_gap = gap * (ncols.saturating_sub(1));

    let effective_widths = if truncate > 0 {
        // Explicit truncate: cap each column at truncate
        natural_widths.iter().map(|&w| w.min(truncate)).collect::<Vec<_>>()
    } else {
        // Auto-fit to terminal width
        let term_width = terminal_width().unwrap_or(120);
        fit_columns_to_width(&natural_widths, term_width.saturating_sub(total_gap))
    };

    // Second pass: truncate cells AND headers to effective widths
    let cell_data: Vec<Vec<String>> = raw_cells
        .iter()
        .map(|row_cells| {
            row_cells
                .iter()
                .enumerate()
                .map(|(i, s)| truncate_str(s, effective_widths[i]))
                .collect()
        })
        .collect();

    let truncated_headers: Vec<String> = columns
        .iter()
        .enumerate()
        .map(|(i, c)| truncate_str(c, effective_widths[i]))
        .collect();

    // Display widths = max of (truncated header, truncated cells) — guaranteed <= effective_widths
    let mut display_widths: Vec<usize> = truncated_headers.iter().map(|h| h.chars().count()).collect();
    for row_cells in &cell_data {
        for (i, s) in row_cells.iter().enumerate() {
            let w = s.chars().count();
            if w > display_widths[i] {
                display_widths[i] = w;
            }
        }
    }

    let mut out = String::new();

    // Header
    let header: Vec<String> = truncated_headers
        .iter()
        .enumerate()
        .map(|(i, h)| format!("{:<width$}", h, width = display_widths[i]))
        .collect();
    out.push_str(&header.join("  "));
    out.push('\n');

    // Separator
    let sep: Vec<String> = display_widths.iter().map(|w| "-".repeat(*w)).collect();
    out.push_str(&sep.join("  "));
    out.push('\n');

    // Data rows
    for cells in &cell_data {
        let line: Vec<String> = cells
            .iter()
            .enumerate()
            .map(|(i, c)| {
                // Right-align numbers
                if rows
                    .first()
                    .and_then(|r| r.get(&columns[i]))
                    .map_or(false, |v| matches!(v, Value::Int(_) | Value::Float(_)))
                {
                    format!("{:>width$}", c, width = display_widths[i])
                } else {
                    format!("{:<width$}", c, width = display_widths[i])
                }
            })
            .collect();
        out.push_str(&line.join("  "));
        out.push('\n');
    }

    // Remove trailing newline to match Python tabulate behavior
    out.trim_end_matches('\n').to_string()
}

/// Get terminal width, if available.
fn terminal_width() -> Option<usize> {
    // Try COLUMNS env var first (set by many shells)
    if let Ok(cols) = std::env::var("COLUMNS") {
        if let Ok(w) = cols.parse::<usize>() {
            if w > 0 {
                return Some(w);
            }
        }
    }

    // Try ioctl on stderr (fd 2), then stdout (fd 1), then stdin (fd 0)
    // stderr is often still connected to the terminal even when stdout is piped
    #[cfg(unix)]
    {
        use std::mem::zeroed;
        for fd in [2, 1, 0] {
            unsafe {
                let mut ws: libc::winsize = zeroed();
                if libc::ioctl(fd, libc::TIOCGWINSZ, &mut ws) == 0 && ws.ws_col > 0 {
                    return Some(ws.ws_col as usize);
                }
            }
        }
    }

    None
}

/// Distribute available width across columns to fit within budget.
fn fit_columns_to_width(natural: &[usize], available: usize) -> Vec<usize> {
    let total_natural: usize = natural.iter().sum();
    if total_natural <= available {
        return natural.to_vec();
    }

    // Simple proportional: each column gets (natural / total_natural) * available
    // Floor at 4 chars minimum
    let min_col = 4;
    let mut widths: Vec<usize> = natural
        .iter()
        .map(|&w| {
            let share = ((w as f64 / total_natural as f64) * available as f64) as usize;
            share.max(min_col)
        })
        .collect();

    // If rounding pushed us over, trim from the widest
    let mut total: usize = widths.iter().sum();
    while total > available {
        if let Some(i) = widths.iter().enumerate()
            .filter(|(_, &w)| w > min_col)
            .max_by_key(|(_, &w)| w)
            .map(|(i, _)| i)
        {
            widths[i] -= 1;
            total -= 1;
        } else {
            break;
        }
    }

    widths
}

fn truncate_str(s: &str, max_len: usize) -> String {
    let s = s.replace('\n', " ");
    let s = s.trim();
    if s.chars().count() > max_len {
        // `--truncate 1` would underflow `max_len - 3`; below the width of the
        // ellipsis there is nothing to show but the ellipsis.
        if max_len <= 3 {
            return ".".repeat(max_len);
        }
        let truncated: String = s.chars().take(max_len - 3).collect();
        format!("{}...", truncated)
    } else {
        s.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(pairs: &[(&str, Value)]) -> Row {
        pairs.iter().map(|(k, v)| (k.to_string(), v.clone())).collect()
    }

    #[test]
    fn transpose_single_row_uses_value_column() {
        let rows = vec![row(&[
            ("title", Value::String("alpha".into())),
            ("score", Value::Int(7)),
        ])];
        let cols = vec!["title".to_string(), "score".to_string()];
        let (t_rows, t_cols) = transpose_results(&rows, &cols);

        assert_eq!(t_cols, vec!["field".to_string(), "value".to_string()]);
        assert_eq!(t_rows.len(), 2);
        assert_eq!(t_rows[0]["field"], Value::String("title".into()));
        assert_eq!(t_rows[0]["value"], Value::String("alpha".into()));
        assert_eq!(t_rows[1]["field"], Value::String("score".into()));
        assert_eq!(t_rows[1]["value"], Value::Int(7));
    }

    #[test]
    fn transpose_many_rows_uses_ordinal_columns() {
        let rows = vec![
            row(&[("a", Value::Int(1)), ("b", Value::Int(2))]),
            row(&[("a", Value::Int(3)), ("b", Value::Int(4))]),
        ];
        let cols = vec!["a".to_string(), "b".to_string()];
        let (t_rows, t_cols) = transpose_results(&rows, &cols);

        assert_eq!(t_cols, vec!["field".to_string(), "0".to_string(), "1".to_string()]);
        assert_eq!(t_rows[0]["0"], Value::Int(1));
        assert_eq!(t_rows[0]["1"], Value::Int(3));
        assert_eq!(t_rows[1]["0"], Value::Int(2));
        assert_eq!(t_rows[1]["1"], Value::Int(4));
    }

    #[test]
    fn double_transpose_puts_the_pairs_back_in_rows() {
        let rows = vec![row(&[
            ("title", Value::String("alpha".into())),
            ("score", Value::Int(7)),
        ])];
        let cols = vec!["title".to_string(), "score".to_string()];
        let (once, once_cols) = transpose_results(&rows, &cols);
        let (twice, twice_cols) = transpose_results(&once, &once_cols);

        assert_eq!(
            twice_cols,
            vec!["field".to_string(), "0".to_string(), "1".to_string()]
        );
        assert_eq!(twice[0]["field"], Value::String("field".into()));
        assert_eq!(twice[0]["0"], Value::String("title".into()));
        assert_eq!(twice[0]["1"], Value::String("score".into()));
        assert_eq!(twice[1]["field"], Value::String("value".into()));
        assert_eq!(twice[1]["0"], Value::String("alpha".into()));
        assert_eq!(twice[1]["1"], Value::Int(7));
    }

    #[test]
    fn transpose_fills_missing_keys_with_null() {
        let rows = vec![
            row(&[("a", Value::Int(1))]),
            row(&[("b", Value::Int(2))]),
        ];
        let cols = vec!["a".to_string(), "b".to_string()];
        let (t_rows, _) = transpose_results(&rows, &cols);
        assert_eq!(t_rows[0]["1"], Value::Null);
        assert_eq!(t_rows[1]["0"], Value::Null);
    }

    #[test]
    fn transpose_of_empty_is_empty() {
        let (r, c) = transpose_results(&[], &["a".to_string()]);
        assert!(r.is_empty());
        assert!(c.is_empty());
    }

    #[test]
    fn format_results_with_transposes_csv() {
        let rows = vec![row(&[
            ("title", Value::String("alpha".into())),
            ("score", Value::Int(7)),
        ])];
        let cols = vec!["title".to_string(), "score".to_string()];
        let out = format_results_with(&rows, Some(&cols), "csv", 0, true);
        assert_eq!(out, "field,value\ntitle,alpha\nscore,7");
    }
}
