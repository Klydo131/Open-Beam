//! Checking one list against another: an invoice against agreed prices,
//! what was received against what was ordered, a count against the system.
//!
//! Items are matched by what a person reads as the same value: capitals and
//! spaces around it do not matter, and neither does a number having been
//! typed as text. An item on several rows, such as an order delivered in
//! three parts, is added up first, so no row is counted twice. An empty
//! value matches nothing. The parts of the difference between the totals
//! always add up to it.

use crate::query::QueryError;
use crate::{quote_ident, EdmType, EntitySet, Literal};

/// One of the two lists: the column that names the item and, unless only
/// presence is checked, the amount to compare.
#[derive(Debug, Clone, Copy)]
pub struct Side<'a> {
    pub set: &'a EntitySet,
    pub item: &'a str,
    pub amount: Option<&'a str>,
}

/// How far apart two amounts may be and still agree.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Allowance {
    Amount(f64),
    /// A share of the first list's amount: `0.02` is 2%.
    Share(f64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Different,
    OnlyFirst,
    OnlySecond,
    Agree,
}

impl Outcome {
    pub const ALL: [Outcome; 4] = [
        Outcome::Different,
        Outcome::OnlyFirst,
        Outcome::OnlySecond,
        Outcome::Agree,
    ];

    pub fn code(self) -> &'static str {
        match self {
            Outcome::Different => "different",
            Outcome::OnlyFirst => "first",
            Outcome::OnlySecond => "second",
            Outcome::Agree => "agree",
        }
    }

    pub fn parse(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|o| o.code() == code)
    }
}

/// Figures [`Check::totals`] returns, in order.
pub const TOTALS: usize = 14;
/// Values in a row of [`Check::items`]: item, outcome, rows in each list,
/// amount in each, difference, and what to look the rows up by in each.
pub const ITEM_WIDTH: usize = 9;
/// Values in a row of [`Check::alike`]: an item only in the first list, and
/// one only in the second that differs in signs or leading zeros alone.
pub const ALIKE_WIDTH: usize = 2;

/// SQL that answers one check. Each statement reads both lists again.
#[derive(Debug, Clone, PartialEq)]
pub struct Check {
    matched: String,
    pub params: Vec<Literal>,
}

/// SQL for the text a person reads in the column. A whole number reads the
/// same whether its column holds decimals or not.
fn read(name: &str, edm: EdmType) -> String {
    let c = quote_ident(name);
    match edm {
        EdmType::Double | EdmType::Decimal { .. } => {
            let d = format!("CAST({c} AS DOUBLE)");
            format!(
                "CASE WHEN {d} = trunc({d}) AND abs({d}) < 1e15 THEN CAST(CAST({d} AS BIGINT) AS VARCHAR) \
                 ELSE CAST({d} AS VARCHAR) END"
            )
        }
        _ => format!("CAST({c} AS VARCHAR)"),
    }
}

fn is_number(edm: EdmType) -> bool {
    matches!(
        edm,
        EdmType::Int32 | EdmType::Int64 | EdmType::Double | EdmType::Decimal { .. }
    )
}

fn grouped(side: Side) -> Result<String, QueryError> {
    let find = |name: &str| {
        side.set
            .property(name)
            .ok_or_else(|| QueryError::UnknownProperty(name.to_string()))
    };
    let item = find(side.item)?;
    let amount = match side.amount {
        None => "NULL".to_string(),
        Some(name) => {
            let amount = find(name)?;
            if !is_number(amount.edm) {
                return Err(QueryError::InvalidValue("amount"));
            }
            quote_ident(&amount.name)
        }
    };
    Ok(format!(
        "SELECT k, min(trim(raw)) AS item, CASE WHEN count(DISTINCT raw) = 1 THEN min(raw) END AS raw, \
         count(*) AS n, CAST(sum(amount) AS DOUBLE) AS v \
         FROM (SELECT raw, nullif(upper(trim(raw)), '') AS k, amount \
         FROM (SELECT {} AS raw, {amount} AS amount FROM {})) GROUP BY k",
        read(&item.name, item.edm),
        side.set.from_sql()
    ))
}

pub fn plan_check(first: Side, second: Side, allowance: Allowance) -> Result<Check, QueryError> {
    if first.amount.is_some() != second.amount.is_some() {
        return Err(QueryError::InvalidValue("amount"));
    }
    let (limit, share) = match allowance {
        Allowance::Amount(value) => (value, 0.0),
        Allowance::Share(value) => (0.0, value),
    };
    if !(limit.is_finite() && share.is_finite() && limit >= 0.0 && share >= 0.0) {
        return Err(QueryError::InvalidValue("allowance"));
    }
    // Sums of decimals are off by a hair in floating point; a difference
    // beyond the ninth digit is that, not a discrepancy.
    let matched = format!(
        "WITH a AS ({}), b AS ({}), j AS (SELECT coalesce(a.item, b.item) AS item, coalesce(a.k, b.k) AS k, \
         a.raw AS ra, b.raw AS rb, coalesce(a.n, 0) AS na, coalesce(b.n, 0) AS nb, a.v AS va, b.v AS vb, \
         coalesce(b.v, 0) - coalesce(a.v, 0) AS d, \
         CASE WHEN a.n IS NULL THEN 'second' WHEN b.n IS NULL THEN 'first' \
         WHEN (a.v IS NULL) <> (b.v IS NULL) OR abs(b.v - a.v) > \
         CAST(? AS DOUBLE) + CAST(? AS DOUBLE) * abs(a.v) + 1e-9 * greatest(abs(a.v), abs(b.v)) \
         THEN 'different' ELSE 'agree' END AS outcome \
         FROM a FULL JOIN b ON a.k = b.k)",
        grouped(first)?,
        grouped(second)?
    );
    Ok(Check {
        matched,
        params: vec![Literal::Float(limit), Literal::Float(share)],
    })
}

impl Check {
    /// One row: items that are different, only in the first, only in the
    /// second and agreeing; then the first total, what is only in the first,
    /// only in the second, the differences, the differences allowed, and the
    /// second total; then items on several rows in each list, and rows
    /// without an item in each.
    pub fn totals(&self) -> String {
        let count = |o: Outcome| format!("count(*) FILTER (WHERE outcome = '{}')", o.code());
        let sum = |what: &str, o: Outcome| format!("sum({what}) FILTER (WHERE outcome = '{}')", o.code());
        let figures = [
            count(Outcome::Different),
            count(Outcome::OnlyFirst),
            count(Outcome::OnlySecond),
            count(Outcome::Agree),
            "sum(va)".into(),
            sum("va", Outcome::OnlyFirst),
            sum("vb", Outcome::OnlySecond),
            sum("d", Outcome::Different),
            sum("d", Outcome::Agree),
            "sum(vb)".into(),
            "count(*) FILTER (WHERE na > 1 AND k IS NOT NULL)".into(),
            "count(*) FILTER (WHERE nb > 1 AND k IS NOT NULL)".into(),
            "sum(na) FILTER (WHERE k IS NULL)".into(),
            "sum(nb) FILTER (WHERE k IS NULL)".into(),
        ]
        .map(|f| format!("CAST(coalesce({f}, 0) AS DOUBLE)"));
        format!("{} SELECT {} FROM j", self.matched, figures.join(", "))
    }

    /// The items with one of `outcomes`, largest difference first.
    pub fn items(&self, outcomes: &[Outcome], limit: u64) -> String {
        let codes: Vec<String> = outcomes.iter().map(|o| format!("'{}'", o.code())).collect();
        format!(
            "{} SELECT item, outcome, CAST(na AS DOUBLE), CAST(nb AS DOUBLE), va, vb, round(d, 6), ra, rb FROM j \
             WHERE outcome IN ({}) ORDER BY abs(d) DESC, item NULLS LAST, outcome LIMIT {limit}",
            self.matched,
            codes.join(", ")
        )
    }

    /// Items only in the first list beside ones only in the second that
    /// read the same without punctuation, spaces and leading zeros.
    pub fn alike(&self, limit: u64) -> String {
        format!(
            "{}, s AS (SELECT item, outcome, ltrim(regexp_replace(k, '[^\\p{{L}}\\p{{N}}]', '', 'g'), '0') AS bare \
             FROM j WHERE outcome IN ('first', 'second') AND k IS NOT NULL) \
             SELECT x.item, y.item FROM s x JOIN s y ON x.bare = y.bare \
             WHERE x.outcome = 'first' AND y.outcome = 'second' AND x.bare <> '' ORDER BY 1, 2 LIMIT {limit}",
            self.matched
        )
    }
}
