//! OData v4 support for Open Beam.
//!
//! This crate is pure logic with no I/O: it parses OData query options,
//! plans them into parameterised SQL (DuckDB dialect), and renders the service
//! document and CSDL metadata. Client-supplied values never reach the SQL
//! text; they are returned as bind parameters, and every identifier is checked
//! against the entity set's schema before it is quoted.

mod check;
mod filter;
mod metadata;
mod query;
mod summary;

pub mod formula;

/// Longest text any query may build by joining text, in characters. A
/// joined value can be fed back in and joined again, doubling each time;
/// the engine's own limit is 4 GB per value, and reaching it inside a join
/// stops the engine for everyone. Every join is cut to this length.
pub const MAX_TEXT: usize = 10_000;
pub use check::{
    plan_check, Allowance, Check, Claim, Decided, Limit, Outcome, Side, Which, ALIKE_WIDTH, CLAIMS, DEADLINES,
    ITEM_WIDTH, SOON, TOTALS,
};
pub use filter::{Expr, FilterError};
pub use metadata::{metadata_xml, service_document};
pub use query::{plan, Plan, QueryError};
pub use summary::{
    plan_cells, plan_groups, plan_key_check, plan_link_check, plan_profile, plan_repeated_values, plan_repeats,
    plan_rule, plan_rule_breakers, plan_summary, plan_total, Aggregate, Bucket, RuleCheck, Summary,
    MAX_PROFILE_COLUMNS, PROFILE_WIDTH,
};

/// The subset of EDM primitive types Open Beam exposes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EdmType {
    Boolean,
    Int32,
    Int64,
    Double,
    Decimal { precision: u8, scale: u8 },
    String,
    Date,
    DateTimeOffset,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Property {
    pub name: String,
    pub edm: EdmType,
}

/// One queryable collection. `name` and every property name must be simple
/// identifiers (`[A-Za-z_][A-Za-z0-9_]*`); the engine guarantees this.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntitySet {
    pub name: String,
    pub key: String,
    pub properties: Vec<Property>,
    /// A `SELECT` that adds calculated columns to the dataset, read in its
    /// place; `None` reads the dataset itself. Built only by [`formula`].
    pub source: Option<String>,
}

impl EntitySet {
    /// What planned SQL reads from: the dataset, or the dataset with its
    /// calculated columns, under the dataset's own name.
    pub fn from_sql(&self) -> String {
        match &self.source {
            None => quote_ident(&self.name),
            Some(select) => format!("({select}) AS {}", quote_ident(&self.name)),
        }
    }

    /// The set with calculated columns `(name, formula)` added after its
    /// own, each usable like any other column. Names must be new simple
    /// identifiers; formulas are compiled by [`formula::compile`], in order,
    /// so a later one may use an earlier one.
    pub fn with_calculated(&self, columns: &[(String, String)]) -> Result<EntitySet, String> {
        let mut set = self.clone();
        let mut select = format!("SELECT * FROM {}", quote_ident(&self.name));
        for (name, text) in columns {
            let simple = name.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
                && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                && name.len() <= 64;
            if !simple {
                return Err(format!(
                    "{name}: a column name uses letters, digits and underscores, and starts with a letter."
                ));
            }
            if set.properties.iter().any(|p| p.name.eq_ignore_ascii_case(name)) {
                return Err(format!("{name}: there is already a column with that name."));
            }
            let (sql, kind) = formula::compile(text, &set).map_err(|e| format!("{name}: {e}"))?;
            select = format!("SELECT *, {sql} AS {} FROM ({select}) AS step", quote_ident(name));
            set.properties.push(Property {
                name: name.clone(),
                edm: kind.edm(),
            });
        }
        set.source = (!columns.is_empty()).then_some(select);
        Ok(set)
    }
    pub fn property(&self, name: &str) -> Option<&Property> {
        self.properties.iter().find(|p| p.name == name)
    }
}

/// A value bound to a `?` placeholder in planned SQL.
#[derive(Debug, Clone, PartialEq)]
pub enum Literal {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Text(String),
}

pub(crate) fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}
