//! AST types for the MDQL SQL subset.

// ── AST nodes ──────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq)]
pub enum ArithOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    Literal(SqlValue),
    Column(String),
    BinaryOp { left: Box<Expr>, op: ArithOp, right: Box<Expr> },
    UnaryMinus(Box<Expr>),
    Case { whens: Vec<(WhereClause, Box<Expr>)>, else_expr: Option<Box<Expr>> },
    DateAdd { date: Box<Expr>, days: Box<Expr> },
    DateDiff { left: Box<Expr>, right: Box<Expr> },
    CurrentDate,
    CurrentTimestamp,
    Aggregate { func: AggFunc, arg: String, arg_expr: Option<Box<Expr>> },
    Subquery(Box<SelectQuery>),
    Window { func: WindowFunc, args: Vec<Expr>, over: WindowSpec },
}

impl Expr {
    pub fn as_column(&self) -> Option<&str> {
        if let Expr::Column(name) = self { Some(name) } else { None }
    }

    pub fn display_name(&self) -> String {
        match self {
            Expr::Literal(SqlValue::Int(n)) => n.to_string(),
            Expr::Literal(SqlValue::Float(f)) => f.to_string(),
            Expr::Literal(SqlValue::String(s)) => format!("'{}'", s),
            Expr::Literal(SqlValue::Bool(b)) => b.to_string(),
            Expr::Literal(SqlValue::Null) => "NULL".to_string(),
            Expr::Literal(SqlValue::List(_)) => "list".to_string(),
            Expr::Column(name) => name.clone(),
            Expr::BinaryOp { left, op, right } => {
                let op_str = match op {
                    ArithOp::Add => "+",
                    ArithOp::Sub => "-",
                    ArithOp::Mul => "*",
                    ArithOp::Div => "/",
                    ArithOp::Mod => "%",
                };
                format!("{} {} {}", left.display_name(), op_str, right.display_name())
            }
            Expr::UnaryMinus(inner) => format!("-{}", inner.display_name()),
            Expr::Case { .. } => "CASE".to_string(),
            Expr::DateAdd { date, days } => format!("DATE_ADD({}, {})", date.display_name(), days.display_name()),
            Expr::DateDiff { left, right } => format!("DATEDIFF({}, {})", left.display_name(), right.display_name()),
            Expr::CurrentDate => "CURRENT_DATE".to_string(),
            Expr::CurrentTimestamp => "CURRENT_TIMESTAMP".to_string(),
            Expr::Aggregate { func, arg, .. } => func.output_name(arg),
            Expr::Subquery(_) => "(subquery)".to_string(),
            Expr::Window { func, args, .. } => {
                let func_name = func.sql_name();
                if args.is_empty() {
                    format!("{}()", func_name)
                } else {
                    let arg_strs: Vec<String> = args.iter().map(|a| a.display_name()).collect();
                    format!("{}({})", func_name, arg_strs.join(", "))
                }
            }
        }
    }

    pub fn contains_aggregate(&self) -> bool {
        match self {
            Expr::Aggregate { .. } => true,
            Expr::BinaryOp { left, right, .. } => {
                left.contains_aggregate() || right.contains_aggregate()
            }
            Expr::UnaryMinus(inner) => inner.contains_aggregate(),
            Expr::Case { whens, else_expr } => {
                whens.iter().any(|(_, e)| e.contains_aggregate())
                    || else_expr.as_ref().map_or(false, |e| e.contains_aggregate())
            }
            Expr::Subquery(_) => false,
            Expr::Window { .. } => false,
            _ => false,
        }
    }

    pub fn contains_window(&self) -> bool {
        match self {
            Expr::Window { .. } => true,
            Expr::BinaryOp { left, right, .. } => {
                left.contains_window() || right.contains_window()
            }
            Expr::UnaryMinus(inner) => inner.contains_window(),
            _ => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct OrderSpec {
    pub column: String,
    pub expr: Option<Expr>,
    pub descending: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum CmpOp {
    Eq,
    Ne,
    Lt,
    Gt,
    Le,
    Ge,
    Like,
    NotLike,
    In,
    IsNull,
    IsNotNull,
}

#[derive(Debug, Clone, PartialEq)]
pub enum BoolOpKind {
    And,
    Or,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Comparison {
    pub column: String,
    pub op: CmpOp,
    pub value: Option<SqlValue>,
    pub left_expr: Option<Expr>,
    pub right_expr: Option<Expr>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BoolOp {
    pub op: BoolOpKind,
    pub left: Box<WhereClause>,
    pub right: Box<WhereClause>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum WhereClause {
    Comparison(Comparison),
    BoolOp(BoolOp),
}

#[derive(Debug, Clone, PartialEq)]
pub enum SqlValue {
    String(String),
    Int(i64),
    Float(f64),
    Bool(bool),
    Null,
    List(Vec<SqlValue>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum JoinType {
    Inner,
    Left,
}

#[derive(Debug, Clone, PartialEq)]
pub struct JoinClause {
    pub join_type: JoinType,
    pub table: String,
    pub alias: Option<String>,
    /// `None` when the query wrote no ON clause, which asks the database's
    /// declared foreign keys for the condition. Filled in before execution.
    pub condition: Option<WhereClause>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum AggFunc {
    Count,
    Sum,
    Avg,
    Min,
    Max,
    /// Join a group's values into one string. The separator comes from an
    /// optional second argument: `GROUP_CONCAT(title, ' | ')`.
    GroupConcat { separator: String },
}

/// Separator `GROUP_CONCAT` uses when the query does not give one.
pub const GROUP_CONCAT_DEFAULT_SEPARATOR: &str = ", ";

#[derive(Debug, Clone, PartialEq)]
pub enum WindowFunc {
    RowNumber,
    Rank,
    DenseRank,
    Lag,
    Lead,
    Agg(AggFunc),
}

impl AggFunc {
    /// The function's SQL name.
    ///
    /// Written out at four sites before this existed, three of them next to
    /// their own `format!("{}({})", name, arg)`. Adding GROUP_CONCAT meant
    /// finding all four, and a site that drifted would have built an output
    /// column name no later lookup could find.
    pub fn sql_name(&self) -> &'static str {
        match self {
            AggFunc::Count => "COUNT",
            AggFunc::Sum => "SUM",
            AggFunc::Avg => "AVG",
            AggFunc::Min => "MIN",
            AggFunc::Max => "MAX",
            AggFunc::GroupConcat { .. } => "GROUP_CONCAT",
        }
    }

    /// The column name an unaliased aggregate produces, e.g. `COUNT(*)`.
    ///
    /// Projection writes this name and `evaluate_expr` looks it up, so both
    /// take it from here.
    pub fn output_name(&self, arg: &str) -> String {
        format!("{}({})", self.sql_name(), arg)
    }
}

impl WindowFunc {
    /// The function's SQL name.
    pub fn sql_name(&self) -> &'static str {
        match self {
            WindowFunc::RowNumber => "ROW_NUMBER",
            WindowFunc::Rank => "RANK",
            WindowFunc::DenseRank => "DENSE_RANK",
            WindowFunc::Lag => "LAG",
            WindowFunc::Lead => "LEAD",
            WindowFunc::Agg(af) => af.sql_name(),
        }
    }
}

/// Every aggregate's SQL name, for the parser to recognise a call.
pub const AGG_FUNC_NAMES: &[&str] = &["COUNT", "SUM", "AVG", "MIN", "MAX", "GROUP_CONCAT"];

/// Every window function's SQL name, for the parser to recognise a call.
pub const WINDOW_FUNC_NAMES: &[&str] = &["ROW_NUMBER", "RANK", "DENSE_RANK", "LAG", "LEAD"];

#[derive(Debug, Clone, PartialEq)]
pub struct WindowSpec {
    pub partition_by: Vec<String>,
    pub order_by: Vec<OrderSpec>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum SelectExpr {
    Column(String),
    Aggregate { func: AggFunc, arg: String, arg_expr: Option<Expr>, alias: Option<String> },
    Expr { expr: Expr, alias: Option<String> },
}

impl SelectExpr {
    pub fn output_name(&self) -> String {
        match self {
            SelectExpr::Column(name) => name.clone(),
            SelectExpr::Aggregate { func, arg, alias, .. } => {
                if let Some(a) = alias {
                    a.clone()
                } else {
                    func.output_name(arg)
                }
            }
            SelectExpr::Expr { expr, alias } => {
                alias.clone().unwrap_or_else(|| expr.display_name())
            }
        }
    }

    pub fn is_aggregate(&self) -> bool {
        match self {
            SelectExpr::Aggregate { .. } => true,
            SelectExpr::Expr { expr, .. } => expr.contains_aggregate(),
            _ => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CteClause {
    pub name: String,
    pub query: Box<SelectQuery>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SelectQuery {
    pub distinct: bool,
    pub columns: ColumnList,
    pub table: String,
    pub table_alias: Option<String>,
    pub subquery: Option<Box<SelectQuery>>,
    pub joins: Vec<JoinClause>,
    pub where_clause: Option<WhereClause>,
    pub group_by: Option<Vec<String>>,
    pub having: Option<WhereClause>,
    pub order_by: Option<Vec<OrderSpec>>,
    pub limit: Option<i64>,
    pub ctes: Vec<CteClause>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ColumnList {
    All,
    Named(Vec<SelectExpr>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct InsertQuery {
    pub table: String,
    pub columns: Vec<String>,
    pub values: Vec<SqlValue>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct UpdateQuery {
    pub table: String,
    pub assignments: Vec<(String, SqlValue)>,
    pub where_clause: Option<WhereClause>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum DeleteMode {
    Default,
    Cascade,
    Restrict,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DeleteQuery {
    pub table: String,
    pub where_clause: Option<WhereClause>,
    pub mode: DeleteMode,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AlterRenameFieldQuery {
    pub table: String,
    pub old_name: String,
    pub new_name: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AlterDropFieldQuery {
    pub table: String,
    pub field_name: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AlterMergeFieldsQuery {
    pub table: String,
    pub sources: Vec<String>,
    pub into: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CreateViewQuery {
    pub view_name: String,
    pub columns: Option<Vec<String>>,
    pub query: Box<SelectQuery>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DropViewQuery {
    pub view_name: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Statement {
    Select(SelectQuery),
    Insert(InsertQuery),
    Update(UpdateQuery),
    Delete(DeleteQuery),
    AlterRename(AlterRenameFieldQuery),
    AlterDrop(AlterDropFieldQuery),
    AlterMerge(AlterMergeFieldsQuery),
    CreateView(CreateViewQuery),
    DropView(DropViewQuery),
}

impl Statement {
    pub fn table_name(&self) -> &str {
        match self {
            Statement::Select(q) => &q.table,
            Statement::Insert(q) => &q.table,
            Statement::Update(q) => &q.table,
            Statement::Delete(q) => &q.table,
            Statement::AlterRename(q) => &q.table,
            Statement::AlterDrop(q) => &q.table,
            Statement::AlterMerge(q) => &q.table,
            Statement::CreateView(q) => &q.view_name,
            Statement::DropView(q) => &q.view_name,
        }
    }
}

impl CmpOp {
    /// The operator's SQL spelling.
    pub fn sql_name(&self) -> &'static str {
        match self {
            CmpOp::Eq => "=",
            CmpOp::Ne => "!=",
            CmpOp::Lt => "<",
            CmpOp::Gt => ">",
            CmpOp::Le => "<=",
            CmpOp::Ge => ">=",
            CmpOp::Like => "LIKE",
            CmpOp::NotLike => "NOT LIKE",
            CmpOp::In => "IN",
            CmpOp::IsNull => "IS NULL",
            CmpOp::IsNotNull => "IS NOT NULL",
        }
    }
}

impl BoolOpKind {
    /// The operator's SQL spelling.
    pub fn sql_name(&self) -> &'static str {
        match self {
            BoolOpKind::And => "AND",
            BoolOpKind::Or => "OR",
        }
    }
}

pub fn where_clause_to_sql(clause: &WhereClause) -> String {
    match clause {
        WhereClause::BoolOp(bop) => {
            let left = where_clause_to_sql(&bop.left);
            let right = where_clause_to_sql(&bop.right);
            format!("{} {} {}", left, bop.op.sql_name(), right)
        }
        WhereClause::Comparison(cmp) => {
            let op_str = cmp.op.sql_name();
            if matches!(cmp.op, CmpOp::IsNull | CmpOp::IsNotNull) {
                if let Some(ref expr) = cmp.left_expr {
                    return format!("{} {}", expr.display_name(), op_str);
                }
                return format!("{} {}", cmp.column, op_str);
            }
            if let (Some(ref left), Some(ref right)) = (&cmp.left_expr, &cmp.right_expr) {
                return format!("{} {} {}", left.display_name(), op_str, right.display_name());
            }
            match &cmp.value {
                Some(SqlValue::String(s)) => format!("{} {} '{}'", cmp.column, op_str, s),
                Some(SqlValue::Int(n)) => format!("{} {} {}", cmp.column, op_str, n),
                Some(SqlValue::Float(f)) => format!("{} {} {}", cmp.column, op_str, f),
                Some(SqlValue::Bool(b)) => format!("{} {} {}", cmp.column, op_str, b),
                Some(SqlValue::Null) => format!("{} {} NULL", cmp.column, op_str),
                Some(SqlValue::List(items)) => {
                    let vals: Vec<String> = items.iter().map(|v| match v {
                        SqlValue::String(s) => format!("'{}'", s),
                        SqlValue::Int(n) => n.to_string(),
                        SqlValue::Float(f) => f.to_string(),
                        _ => "NULL".to_string(),
                    }).collect();
                    format!("{} {} ({})", cmp.column, op_str, vals.join(", "))
                }
                None => format!("{} {}", cmp.column, op_str),
            }
        }
    }
}
