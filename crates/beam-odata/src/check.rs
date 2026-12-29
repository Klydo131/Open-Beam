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
use serde_json::{json, Value};

/// One of the two lists: the column that names the item, a second one where
/// one is not enough, such as the part on an order, and, unless only presence
/// is checked, the amount to compare.
#[derive(Debug, Clone, Copy)]
pub struct Side<'a> {
    pub set: &'a EntitySet,
    pub item: &'a str,
    pub also: Option<&'a str>,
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

/// A decision already made about an item. It stands for as long as the item
/// does: once its figures change, the item is open again.
#[derive(Debug, Clone, PartialEq)]
pub struct Decided {
    /// As [`Check::items`] gives it.
    pub key: String,
    pub outcome: Outcome,
    pub amounts: [Option<f64>; 2],
    /// Disputed; accepted otherwise.
    pub disputed: bool,
}

/// What was first disputed about an item, to see what came of it.
#[derive(Debug, Clone, PartialEq)]
pub struct Claim {
    /// As [`Check::items`] gives it.
    pub key: String,
    pub amounts: [Option<f64>; 2],
    /// When, as text that sorts by time.
    pub at: String,
}

/// How long an item can be disputed, counted from a date in the second list.
#[derive(Debug, Clone, PartialEq)]
pub struct Limit<'a> {
    pub column: &'a str,
    pub days: u32,
    /// `2026-12-29`.
    pub today: String,
}

/// Days before a limit when it starts to press.
pub const SOON: u32 = 7;

/// Which items to read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Which {
    /// Not agreeing, and without a decision that stands.
    Open,
    /// Open, with a limit that ends within [`SOON`] days.
    Soon,
    Accepted,
    Disputed,
    /// Not agreeing, decided or not.
    Problems,
    With(Outcome),
}

impl Which {
    fn condition(self) -> String {
        match self {
            Which::Open => "outcome <> 'agree' AND stands IS NULL".into(),
            Which::Soon => format!("{} AND soon", Which::Open.condition()),
            Which::Accepted => "outcome <> 'agree' AND stands = 'accept'".into(),
            Which::Disputed => "outcome <> 'agree' AND stands = 'dispute'".into(),
            Which::Problems => "outcome <> 'agree'".into(),
            Which::With(outcome) => format!("outcome = '{}'", outcome.code()),
        }
    }
}

/// Figures [`Check::totals`] returns, in order.
pub const TOTALS: usize = 20;
/// Values in a row of [`Check::items`]: item, outcome, rows in each list,
/// amount in each, difference, what to look the rows up by in each, the
/// key it is matched by, whether a decision about it stands, the last day
/// to dispute it, whether that day has passed, and the second column to look
/// the rows up by in each.
pub const ITEM_WIDTH: usize = 15;
/// Values in a row of [`Check::alike`]: an item only in the first list, and
/// one only in the second that differs in signs or leading zeros alone.
pub const ALIKE_WIDTH: usize = 2;

/// Values in the row of [`Check::claims`].
pub const CLAIMS: usize = 8;

/// Values in the row of [`Check::deadlines`].
pub const DEADLINES: usize = 4;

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

fn grouped(side: Side, date: Option<&str>) -> Result<String, QueryError> {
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
    let date = match date {
        None => "CAST(NULL AS DATE)".to_string(),
        Some(name) => {
            let date = find(name)?;
            if !matches!(date.edm, EdmType::Date | EdmType::DateTimeOffset) {
                return Err(QueryError::InvalidValue("date"));
            }
            format!("CAST({} AS DATE)", quote_ident(&date.name))
        }
    };
    // With a second column both make up the item. Dots in the second
    // are doubled, so the last single one always parts the two.
    let (label, key, also) = match side.also {
        None => ("trim(raw)", "upper(trim(raw))", "NULL".to_string()),
        Some(name) => {
            let also = find(name)?;
            (
                "trim(raw) || ' · ' || coalesce(nullif(trim(also), ''), '–')",
                "upper(nullif(trim(raw), '') || ' · ' || replace(coalesce(trim(also), ''), '·', '··'))",
                read(&also.name, also.edm),
            )
        }
    };
    // Of several rows, the one whose time runs out first.
    Ok(format!(
        "SELECT k, min(label) AS item, min(raw) AS raw, min(also) AS also, \
         count(*) AS n, CAST(sum(amount) AS DOUBLE) AS v, min(day) AS day \
         FROM (SELECT raw, also, {label} AS label, nullif({key}, '') AS k, amount, day \
         FROM (SELECT {} AS raw, {also} AS also, {amount} AS amount, {date} AS day FROM {})) GROUP BY k",
        read(&item.name, item.edm),
        side.set.from_sql()
    ))
}

pub fn plan_check(
    first: Side,
    second: Side,
    allowance: Allowance,
    limit: Option<Limit>,
    decided: &[Decided],
) -> Result<Check, QueryError> {
    if first.amount.is_some() != second.amount.is_some() {
        return Err(QueryError::InvalidValue("amount"));
    }
    let (most, share) = match allowance {
        Allowance::Amount(value) => (value, 0.0),
        Allowance::Share(value) => (0.0, value),
    };
    if !(most.is_finite() && share.is_finite() && most >= 0.0 && share >= 0.0) {
        return Err(QueryError::InvalidValue("allowance"));
    }
    let decided = Value::from_iter(decided.iter().map(|d| {
        json!({
            "k": d.key, "o": d.outcome.code(), "s": if d.disputed { "dispute" } else { "accept" },
            "va": d.amounts[0], "vb": d.amounts[1],
        })
    }))
    .to_string();
    let same = |v: &str| {
        format!(
            "(p.d.{v} IS NULL) = (m.{v} IS NULL) \
             AND coalesce(abs(p.d.{v} - m.{v}) <= 1e-9 * greatest(abs(p.d.{v}), abs(m.{v})), true)"
        )
    };
    // Sums of decimals are off by a hair in floating point; a difference
    // beyond the ninth digit is that, not a discrepancy.
    let matched = format!(
        "WITH n AS (SELECT CAST(? AS DATE) AS today), p AS (SELECT unnest(from_json(?, \
         '[{{\"k\":\"VARCHAR\",\"o\":\"VARCHAR\",\"s\":\"VARCHAR\",\"va\":\"DOUBLE\",\"vb\":\"DOUBLE\"}}]')) AS d), \
         a AS ({}), b AS ({}), m AS (SELECT coalesce(a.item, b.item) AS item, coalesce(a.k, b.k) AS k, \
         a.raw AS ra, b.raw AS rb, a.also AS oa, b.also AS ob, coalesce(a.n, 0) AS na, coalesce(b.n, 0) AS nb, a.v AS va, b.v AS vb, \
         coalesce(b.v, 0) - coalesce(a.v, 0) AS d, b.day + {} AS due, \
         CASE WHEN a.n IS NULL THEN 'second' WHEN b.n IS NULL THEN 'first' \
         WHEN (a.v IS NULL) <> (b.v IS NULL) OR abs(b.v - a.v) > \
         CAST(? AS DOUBLE) + CAST(? AS DOUBLE) * abs(a.v) + 1e-9 * greatest(abs(a.v), abs(b.v)) \
         THEN 'different' ELSE 'agree' END AS outcome \
         FROM a FULL JOIN b ON a.k = b.k), \
         j AS (SELECT m.*, CASE WHEN p.d.o = m.outcome AND {} AND {} THEN p.d.s END AS stands, \
         due BETWEEN today AND today + {SOON} AS soon, due < today AS late \
         FROM m CROSS JOIN n LEFT JOIN p ON p.d.k = m.k)",
        grouped(first, None)?,
        grouped(second, limit.as_ref().map(|l| l.column))?,
        limit.as_ref().map_or(0, |l| l.days),
        same("va"),
        same("vb")
    );
    Ok(Check {
        matched,
        params: vec![
            limit.map_or(Literal::Null, |l| Literal::Text(l.today)),
            Literal::Text(decided),
            Literal::Float(most),
            Literal::Float(share),
        ],
    })
}

impl Check {
    /// One row: items that are different, only in the first, only in the
    /// second and agreeing; then the first total, what is only in the first,
    /// only in the second, the differences, the differences allowed, and the
    /// second total; then items on several rows in each list, and rows
    /// without an item in each; then the differences still open added up,
    /// their sizes added up, and the sizes of every difference; then items
    /// accepted and disputed, and the difference the disputed ones make.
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
            format!("sum(d) FILTER (WHERE {})", Which::Open.condition()),
            format!("sum(abs(d)) FILTER (WHERE {})", Which::Open.condition()),
            format!("sum(abs(d)) FILTER (WHERE {})", Which::Problems.condition()),
            format!("count(*) FILTER (WHERE {})", Which::Accepted.condition()),
            format!("count(*) FILTER (WHERE {})", Which::Disputed.condition()),
            format!("sum(d) FILTER (WHERE {})", Which::Disputed.condition()),
        ]
        .map(|f| format!("CAST(coalesce({f}, 0) AS DOUBLE)"));
        format!("{} SELECT {} FROM j", self.matched, figures.join(", "))
    }

    /// One row: the next day an open item can last be disputed, how many of
    /// them end within [`SOON`] days and how many are past; then the next
    /// such day of an item already disputed.
    pub fn deadlines(&self) -> String {
        let open = Which::Open.condition();
        let disputed = Which::Disputed.condition();
        format!(
            "{} SELECT CAST(min(due) FILTER (WHERE {open} AND NOT late) AS VARCHAR), \
             CAST(count(*) FILTER (WHERE {}) AS DOUBLE), \
             CAST(count(*) FILTER (WHERE {open} AND late) AS DOUBLE), \
             CAST(min(due) FILTER (WHERE {disputed} AND NOT late) AS VARCHAR) FROM j",
            self.matched,
            Which::Soon.condition()
        )
    }

    /// What came of `claims`, and the values to bind. One row: items that
    /// agree now, and by how much differences shrank on every item still in
    /// a list; items still disputed, what they come to, and the first day
    /// one of them was; items open again; items in neither list any more, and what they came to.
    pub fn claims(&self, claims: &[Claim]) -> (String, Vec<Literal>) {
        let claims = claims.iter().map(|c| {
            let was = c.amounts[1].unwrap_or(0.0) - c.amounts[0].unwrap_or(0.0);
            json!({ "k": c.key, "w": was.abs(), "t": c.at })
        });
        let mut params = self.params.clone();
        params.push(Literal::Text(Value::from_iter(claims).to_string()));
        let sql = format!(
            "{}, q AS (SELECT unnest(from_json(?, '[{{\"k\":\"VARCHAR\",\"w\":\"DOUBLE\",\"t\":\"VARCHAR\"}}]')) AS c), \
             s AS (SELECT q.c.w AS was, q.c.t AS since, abs(j.d) AS now, \
             CASE WHEN j.k IS NULL THEN 'gone' WHEN j.outcome = 'agree' THEN 'agree' \
             ELSE coalesce(j.stands, 'again') END AS state FROM q LEFT JOIN j ON j.k = q.c.k) \
             SELECT CAST(count(*) FILTER (WHERE state = 'agree') AS DOUBLE), \
             CAST(coalesce(sum(was - now) FILTER (WHERE state <> 'gone' AND was > now), 0) AS DOUBLE), \
             CAST(count(*) FILTER (WHERE state = 'dispute') AS DOUBLE), \
             CAST(coalesce(sum(now) FILTER (WHERE state = 'dispute'), 0) AS DOUBLE), \
             min(since) FILTER (WHERE state = 'dispute'), \
             CAST(count(*) FILTER (WHERE state = 'again') AS DOUBLE), \
             CAST(count(*) FILTER (WHERE state = 'gone') AS DOUBLE), \
             CAST(coalesce(sum(was) FILTER (WHERE state = 'gone'), 0) AS DOUBLE) FROM s",
            self.matched
        );
        (sql, params)
    }

    /// The items asked for, largest difference first.
    pub fn items(&self, which: Which, limit: u64) -> String {
        self.select_items(&which.condition(), limit)
    }

    /// The items with these keys, and the values to bind.
    pub fn named(&self, keys: &[&str]) -> (String, Vec<Literal>) {
        let mut params = self.params.clone();
        params.push(Literal::Text(json!(keys).to_string()));
        let named = "k IN (SELECT unnest(from_json(?, '[\"VARCHAR\"]')))";
        (self.select_items(named, keys.len() as u64), params)
    }

    fn select_items(&self, condition: &str, limit: u64) -> String {
        format!(
            "{} SELECT item, outcome, CAST(na AS DOUBLE), CAST(nb AS DOUBLE), va, vb, round(d, 6), ra, rb, k, stands, \
             CAST(due AS VARCHAR), late, oa, ob \
             FROM j WHERE {condition} ORDER BY abs(d) DESC, item NULLS LAST, outcome LIMIT {limit}",
            self.matched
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
