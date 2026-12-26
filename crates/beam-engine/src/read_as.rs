//! Reading a text column as the numbers or dates its values spell.
//!
//! Excel and Google Sheets turn "1,234.50", "12%" and "03/04/2024" into
//! numbers and dates as a file opens, guessing the day/month order from the
//! computer's settings and turning codes such as "00123" into 123. The
//! engine's own reader keeps anything it is not sure of as text, which is
//! safe but leaves totals that cannot be added up. Here each such column is
//! offered a reading: only when nearly every value fits it exactly, never
//! for codes with leading zeros, and with both day/month orders offered when
//! the values cannot tell them apart. The file is never changed; the reading
//! is applied whenever the dataset is read, and values that do not fit
//! become empty, counted before anyone agrees to it.

use crate::{quote_ident, EngineError};
use duckdb::Connection;

/// A way to read a text column.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReadAs {
    /// "1,234.50", "$1,234", "(12.00)": comma groups, point decimals.
    NumberPoint,
    /// "1.234,50", "12,50 €": point groups, comma decimals.
    NumberComma,
    /// "12.5%" read as 0.125.
    PercentPoint,
    /// "12,5 %" read as 0.125.
    PercentComma,
    /// "03/04/2024" as 3 April 2024.
    DateDayFirst,
    /// "03/04/2024" as 4 March 2024.
    DateMonthFirst,
    /// Kept as text although this file's values look like something else.
    /// Never suggested; it keeps a column's kind when a new version comes.
    Text,
}

/// The readings that can be suggested.
pub const ALL: [ReadAs; 6] = [
    ReadAs::NumberPoint,
    ReadAs::NumberComma,
    ReadAs::PercentPoint,
    ReadAs::PercentComma,
    ReadAs::DateDayFirst,
    ReadAs::DateMonthFirst,
];

/// Optional currency sign, before or after.
const CURRENCY: &str = r"[$€£¥₱₹]?";

impl ReadAs {
    /// The stable code kept with an upload.
    pub fn code(self) -> &'static str {
        match self {
            ReadAs::NumberPoint => "number_point",
            ReadAs::NumberComma => "number_comma",
            ReadAs::PercentPoint => "percent_point",
            ReadAs::PercentComma => "percent_comma",
            ReadAs::DateDayFirst => "date_day_first",
            ReadAs::DateMonthFirst => "date_month_first",
            ReadAs::Text => "text",
        }
    }

    pub fn parse(code: &str) -> Option<Self> {
        ALL.into_iter().chain([ReadAs::Text]).find(|r| r.code() == code)
    }

    /// In words, for the person choosing.
    pub fn label(self) -> &'static str {
        match self {
            ReadAs::NumberPoint => "Numbers, with commas between thousands (1,234.50)",
            ReadAs::NumberComma => "Numbers, with points between thousands (1.234,50)",
            ReadAs::PercentPoint => "Percentages (12.5% is 0.125)",
            ReadAs::PercentComma => "Percentages, with comma decimals (12,5 % is 0.125)",
            ReadAs::DateDayFirst => "Dates, day first (03/04/2024 is 3 April 2024)",
            ReadAs::DateMonthFirst => "Dates, month first (03/04/2024 is 4 March 2024)",
            ReadAs::Text => "Text",
        }
    }

    /// The whole value must look like this, after trimming.
    fn pattern(self) -> String {
        let c = CURRENCY;
        match self {
            ReadAs::NumberPoint => {
                format!(r"[-+(]?\s*{c}\s*-?(\d{{1,3}}(,\d{{3}})+|\d+)(\.\d+)?\s*{c}\s*\)?")
            }
            ReadAs::NumberComma => {
                format!(r"[-+(]?\s*{c}\s*-?(\d{{1,3}}(\.\d{{3}})+|\d+)(,\d+)?\s*{c}\s*\)?")
            }
            ReadAs::PercentPoint => r"[-+]?\d+(\.\d+)?\s*%".to_string(),
            ReadAs::PercentComma => r"[-+]?\d+(,\d+)?\s*%".to_string(),
            ReadAs::DateDayFirst | ReadAs::DateMonthFirst => r"\d{1,2}[/.\-]\d{1,2}[/.\-]\d{4}".to_string(),
            ReadAs::Text => ".*".to_string(),
        }
    }

    /// SQL reading the text column `column` this way; empty when a value
    /// does not fit exactly.
    pub fn expression(self, column: &str) -> String {
        let c = quote_ident(column);
        let t = format!("trim({c})");
        let fits = format!("regexp_full_match({t}, '{}')", self.pattern());
        let negative = format!("({t} LIKE '(%' OR {t} LIKE '%-%')");
        let value = match self {
            ReadAs::Text => return c,
            ReadAs::NumberPoint | ReadAs::NumberComma => {
                let digits = if self == ReadAs::NumberPoint {
                    format!("regexp_replace({t}, '[^0-9.]', '', 'g')")
                } else {
                    format!("replace(regexp_replace({t}, '[^0-9,]', '', 'g'), ',', '.')")
                };
                format!("CASE WHEN {negative} THEN -1 ELSE 1 END * TRY_CAST({digits} AS DOUBLE)")
            }
            ReadAs::PercentPoint | ReadAs::PercentComma => {
                let digits = if self == ReadAs::PercentPoint {
                    format!("regexp_replace({t}, '[^0-9.]', '', 'g')")
                } else {
                    format!("replace(regexp_replace({t}, '[^0-9,]', '', 'g'), ',', '.')")
                };
                format!("CASE WHEN {t} LIKE '-%' THEN -1 ELSE 1 END * TRY_CAST({digits} AS DOUBLE) / 100")
            }
            ReadAs::DateDayFirst | ReadAs::DateMonthFirst => {
                let order = if self == ReadAs::DateDayFirst {
                    "%d/%m/%Y"
                } else {
                    "%m/%d/%Y"
                };
                format!("CAST(TRY_STRPTIME(regexp_replace({t}, '[.\\-]', '/', 'g'), '{order}') AS DATE)")
            }
        };
        format!("CASE WHEN {fits} THEN {value} END")
    }

    fn is_number(self) -> bool {
        matches!(self, ReadAs::NumberPoint | ReadAs::NumberComma)
    }

    /// Readings of the same family compete: of two date orders, or two
    /// number styles, only the one that reads more values is offered, and
    /// both only when they read exactly as many and the person must say.
    fn family(self) -> u8 {
        match self {
            ReadAs::NumberPoint | ReadAs::NumberComma => 0,
            ReadAs::PercentPoint | ReadAs::PercentComma => 1,
            ReadAs::DateDayFirst | ReadAs::DateMonthFirst => 2,
            ReadAs::Text => 3,
        }
    }
}

/// A reading worth offering for one column.
#[derive(Debug, Clone, PartialEq)]
pub struct Suggestion {
    pub column: String,
    pub read_as: ReadAs,
    /// Values that would be read this way.
    pub converted: u64,
    /// Values that do not fit and would be left empty.
    pub left_empty: u64,
    /// One value before and after.
    pub example: Option<(String, String)>,
    /// One value that would be left empty.
    pub misfit: Option<String>,
}

/// Share of filled values that must fit before a reading is offered.
const MOST: f64 = 0.9;

/// Readings worth offering for the text columns of `source`, a `FROM`
/// expression over the whole file.
pub fn suggest(conn: &Connection, source: &str, columns: &[(String, bool)]) -> Result<Vec<Suggestion>, EngineError> {
    let mut out = Vec::new();
    for (column, is_text) in columns {
        if !is_text {
            continue;
        }
        let c = quote_ident(column);
        let t = format!("trim({c})");
        let mut select = vec![
            format!("count({c}) FILTER (WHERE {t} <> '')"),
            // A code: a leading zero before another digit, as in postal
            // codes, phone numbers and account numbers. Never a number.
            format!("count(*) FILTER (WHERE regexp_matches({t}, '^[-+(]?0[0-9]'))"),
            // Something the engine could not read as a plain number itself.
            format!("count(*) FILTER (WHERE regexp_matches({t}, '[,$€£¥₱₹()]'))"),
        ];
        for read_as in ALL {
            select.push(format!("count({})", read_as.expression(column)));
        }
        let mut statement = conn.prepare(&format!("SELECT {} FROM {source}", select.join(", ")))?;
        let counts: Vec<u64> = statement.query_row([], |row| {
            (0..select.len())
                .map(|i| row.get::<_, i64>(i).map(|n| n.max(0) as u64))
                .collect::<Result<Vec<_>, _>>()
        })?;
        let (filled, codes, marked) = (counts[0], counts[1], counts[2]);
        if filled == 0 {
            continue;
        }
        for (index, read_as) in ALL.into_iter().enumerate() {
            let converted = counts[3 + index];
            if converted == 0 || (converted as f64) < MOST * filled as f64 {
                continue;
            }
            if read_as.is_number() && (codes > 0 || marked == 0) {
                continue;
            }
            let expression = read_as.expression(column);
            let first = |filter: &str, both: bool| -> Result<Option<(String, String)>, EngineError> {
                let second = if both {
                    format!("CAST({expression} AS VARCHAR)")
                } else {
                    "''".into()
                };
                let mut statement =
                    conn.prepare(&format!("SELECT {c}, {second} FROM {source} WHERE {filter} LIMIT 1"))?;
                let mut rows = statement.query([])?;
                Ok(match rows.next()? {
                    Some(row) => Some((row.get(0)?, row.get(1)?)),
                    None => None,
                })
            };
            let example = first(&format!("({expression}) IS NOT NULL"), true)?;
            let misfit = first(&format!("{t} <> '' AND ({expression}) IS NULL"), false)?.map(|(v, _)| v);
            out.push(Suggestion {
                column: column.clone(),
                read_as,
                converted,
                left_empty: filled - converted,
                example,
                misfit,
            });
        }
    }
    // Keep only the best of each family per column.
    let best = |s: &Suggestion, all: &[Suggestion]| {
        all.iter()
            .filter(|o| o.column == s.column && o.read_as.family() == s.read_as.family())
            .map(|o| o.converted)
            .max()
            .unwrap_or(0)
    };
    let mut kept: Vec<Suggestion> = out.iter().filter(|s| s.converted == best(s, &out)).cloned().collect();
    // Two readings that give the same value for every row are one choice:
    // "12%" is 0.12 whichever decimal mark the file uses.
    let mut index = 0;
    while index < kept.len() {
        let twin = (index + 1..kept.len()).find(|&j| {
            kept[j].column == kept[index].column && kept[j].read_as.family() == kept[index].read_as.family()
        });
        if let Some(j) = twin {
            let (a, b) = (
                kept[index].read_as.expression(&kept[index].column),
                kept[j].read_as.expression(&kept[j].column),
            );
            let mut statement = conn.prepare(&format!(
                "SELECT count(*) FILTER (WHERE ({a}) IS DISTINCT FROM ({b})) FROM {source}"
            ))?;
            let differ: i64 = statement.query_row([], |row| row.get(0))?;
            if differ == 0 {
                kept.remove(j);
                continue;
            }
        }
        index += 1;
    }
    Ok(kept)
}
