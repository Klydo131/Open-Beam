//! Calculated columns: a small formula language in the style of Excel and
//! Google Sheets, compiled to SQL.
//!
//! Real spreadsheets use few functions: 76% of the Enron workbooks use the
//! same 15, plain operators make up most formulas, and IF is by far the
//! most common function (Hermans & Murphy-Hill 2015; Jansen 2015). This
//! covers that core and nothing else. The text a person types is never
//! passed to the engine: it is parsed into a tree here, every name is
//! checked against the dataset's columns and quoted, every text literal is
//! quoted, and types are checked before any SQL exists, so a formula can
//! only ever read the columns of the row it is on.
//!
//! One difference from spreadsheets, on purpose: an empty value stays
//! empty. Excel counts an empty cell as 0 in `=A1+1`, which quietly turns
//! missing data into zeros in sums and averages; here `amount + 1` is empty
//! when `amount` is, and `IF(ISBLANK(amount), 0, amount)` says otherwise
//! out loud. Dividing by zero gives an empty value rather than an error.

use crate::{quote_ident, EdmType, EntitySet};

/// Most SQL one formula may compile to, in bytes.
const MAX_SQL: usize = 16_384;

/// Most days a date may be moved by: about 8,000 years either way.
const MAX_DAYS: u32 = 3_000_000;

/// Longest formula accepted, and deepest nesting.
pub const MAX_LENGTH: usize = 500;
const MAX_DEPTH: usize = 32;

/// What kind of value a formula gives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Number,
    Text,
    Logical,
    Date,
}

impl Kind {
    pub fn edm(self) -> EdmType {
        match self {
            Kind::Number => EdmType::Double,
            Kind::Text => EdmType::String,
            Kind::Logical => EdmType::Boolean,
            Kind::Date => EdmType::Date,
        }
    }

    fn of(edm: EdmType) -> Kind {
        match edm {
            EdmType::Boolean => Kind::Logical,
            EdmType::Int32 | EdmType::Int64 | EdmType::Double | EdmType::Decimal { .. } => Kind::Number,
            EdmType::String => Kind::Text,
            EdmType::Date | EdmType::DateTimeOffset => Kind::Date,
        }
    }

    fn word(self) -> &'static str {
        match self {
            Kind::Number => "a number",
            Kind::Text => "text",
            Kind::Logical => "TRUE or FALSE",
            Kind::Date => "a date",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Number(f64),
    Text(String),
    Name(String),
    Op(&'static str),
    Open,
    Close,
    Comma,
}

fn tokens(text: &str) -> Result<Vec<Token>, String> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match c {
            ' ' | '\t' => i += 1,
            '(' => {
                out.push(Token::Open);
                i += 1
            }
            ')' => {
                out.push(Token::Close);
                i += 1
            }
            ',' | ';' => {
                out.push(Token::Comma);
                i += 1
            }
            '+' | '-' | '*' | '/' | '&' | '=' => {
                out.push(Token::Op(match c {
                    '+' => "+",
                    '-' => "-",
                    '*' => "*",
                    '/' => "/",
                    '&' => "&",
                    _ => "=",
                }));
                i += 1
            }
            '<' | '>' => {
                let next = chars.get(i + 1).copied();
                let op = match (c, next) {
                    ('<', Some('=')) => "<=",
                    ('>', Some('=')) => ">=",
                    ('<', Some('>')) => "<>",
                    ('<', _) => "<",
                    _ => ">",
                };
                i += op.len();
                out.push(Token::Op(op));
            }
            '"' => {
                // Text, with "" for a quote inside, as in Excel.
                let mut text = String::new();
                i += 1;
                loop {
                    match chars.get(i) {
                        None => return Err("A text in quotes is not closed: add the closing \".".into()),
                        Some('"') if chars.get(i + 1) == Some(&'"') => {
                            text.push('"');
                            i += 2
                        }
                        Some('"') => {
                            i += 1;
                            break;
                        }
                        Some(&other) => {
                            text.push(other);
                            i += 1
                        }
                    }
                }
                out.push(Token::Text(text));
            }
            '[' => {
                // [column name], as in Excel tables and Power BI.
                let end = chars[i..]
                    .iter()
                    .position(|&c| c == ']')
                    .ok_or("A [column] is not closed: add ].")?;
                out.push(Token::Name(
                    chars[i + 1..i + end].iter().collect::<String>().trim().to_string(),
                ));
                i += end + 1;
            }
            c if c.is_ascii_digit() || c == '.' => {
                let start = i;
                while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '.') {
                    i += 1;
                }
                let text: String = chars[start..i].iter().collect();
                let n: f64 = text.parse().map_err(|_| format!("{text} is not a number."))?;
                // Written into SQL as digits: infinity would print as `inf`,
                // which the engine would read as a column's name.
                if !n.is_finite() {
                    return Err(format!(
                        "{} is too large a number.",
                        text.chars().take(20).collect::<String>()
                    ));
                }
                out.push(Token::Number(n));
            }
            c if c.is_alphabetic() || c == '_' => {
                let start = i;
                while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
                    i += 1;
                }
                out.push(Token::Name(chars[start..i].iter().collect()));
            }
            other => return Err(format!("{other} cannot be used in a formula.")),
        }
    }
    Ok(out)
}

/// A checked piece of formula: its SQL and its kind.
struct Part {
    sql: String,
    kind: Kind,
}

struct Parser<'a> {
    tokens: Vec<Token>,
    at: usize,
    set: &'a EntitySet,
    depth: usize,
}

fn number(sql: String) -> Part {
    Part {
        sql,
        kind: Kind::Number,
    }
}

impl Parser<'_> {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.at)
    }

    fn next(&mut self) -> Option<Token> {
        let token = self.tokens.get(self.at).cloned();
        self.at += 1;
        token
    }

    fn expect(&mut self, kind: Kind, part: &Part, what: &str) -> Result<(), String> {
        if part.kind == kind {
            Ok(())
        } else {
            Err(format!("{what} needs {}, but got {}.", kind.word(), part.kind.word()))
        }
    }

    fn expression(&mut self) -> Result<Part, String> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err("The formula is nested too deeply.".into());
        }
        let left = self.concat()?;
        let op = match self.peek() {
            Some(Token::Op(op @ ("=" | "<>" | "<" | ">" | "<=" | ">="))) => *op,
            _ => {
                self.depth -= 1;
                return Ok(left);
            }
        };
        self.next();
        let right = self.concat()?;
        if left.kind != right.kind {
            return Err(format!(
                "{op} compares {} with {}; compare like with like.",
                left.kind.word(),
                right.kind.word()
            ));
        }
        self.depth -= 1;
        let op = if op == "<>" { "<>" } else { op };
        Ok(Part {
            sql: format!("({} {op} {})", left.sql, right.sql),
            kind: Kind::Logical,
        })
    }

    fn concat(&mut self) -> Result<Part, String> {
        let mut left = self.additive()?;
        while self.peek() == Some(&Token::Op("&")) {
            self.next();
            let right = self.additive()?;
            // As in a spreadsheet, a whole number joins without a ".0".
            // Each part is written once, so nesting cannot multiply the SQL.
            let text = |p: &Part| match p.kind {
                Kind::Number => format!("coalesce(regexp_replace(CAST({} AS VARCHAR), '\\.0$', ''), '')", p.sql),
                _ => format!("coalesce(CAST({} AS VARCHAR), '')", p.sql),
            };
            left = Part {
                sql: format!("left(({} || {}), {})", text(&left), text(&right), crate::MAX_TEXT),
                kind: Kind::Text,
            };
        }
        Ok(left)
    }

    fn additive(&mut self) -> Result<Part, String> {
        let mut left = self.term()?;
        while let Some(Token::Op(op @ ("+" | "-"))) = self.peek() {
            let op = *op;
            self.next();
            let right = self.term()?;
            // A date plus or minus days stays a date; two dates give days.
            left = match (left.kind, op, right.kind) {
                (Kind::Number, _, Kind::Number) => number(format!("({} {op} {})", left.sql, right.sql)),
                // Out-of-range day counts give an empty value, as dividing by
                // zero does, rather than failing the whole view.
                (Kind::Date, _, Kind::Number) => Part {
                    sql: format!(
                        "(CASE WHEN abs({r}) <= {MAX_DAYS} THEN CAST({} {op} TRY_CAST({r} AS INTEGER) AS DATE) END)",
                        left.sql,
                        r = right.sql
                    ),
                    kind: Kind::Date,
                },
                (Kind::Date, "-", Kind::Date) => {
                    number(format!("CAST(date_diff('day', {}, {}) AS DOUBLE)", right.sql, left.sql))
                }
                _ => {
                    return Err(format!(
                        "{op} needs numbers (or a date and a number of days), but got {} and {}.",
                        left.kind.word(),
                        right.kind.word()
                    ))
                }
            };
        }
        Ok(left)
    }

    fn term(&mut self) -> Result<Part, String> {
        let mut left = self.unary()?;
        while let Some(Token::Op(op @ ("*" | "/"))) = self.peek() {
            let op = *op;
            self.next();
            let right = self.unary()?;
            self.expect(Kind::Number, &left, op)?;
            self.expect(Kind::Number, &right, op)?;
            left = if op == "/" {
                // Dividing by zero gives an empty value, not an error.
                number(format!(
                    "(CAST({} AS DOUBLE) / NULLIF(CAST({} AS DOUBLE), 0))",
                    left.sql, right.sql
                ))
            } else {
                number(format!("({} * {})", left.sql, right.sql))
            };
        }
        Ok(left)
    }

    fn unary(&mut self) -> Result<Part, String> {
        if self.peek() == Some(&Token::Op("-")) {
            self.next();
            let inner = self.unary()?;
            self.expect(Kind::Number, &inner, "-")?;
            return Ok(number(format!("(-{})", inner.sql)));
        }
        self.primary()
    }

    fn arguments(&mut self) -> Result<Vec<Part>, String> {
        let mut out = Vec::new();
        if self.peek() == Some(&Token::Close) {
            self.next();
            return Ok(out);
        }
        loop {
            out.push(self.expression()?);
            match self.next() {
                Some(Token::Comma) => continue,
                Some(Token::Close) => return Ok(out),
                _ => return Err("A function's values must be separated by commas and end with ).".into()),
            }
        }
    }

    fn primary(&mut self) -> Result<Part, String> {
        match self.next() {
            Some(Token::Number(n)) if n.is_finite() => Ok(number(format!("CAST({n:?} AS DOUBLE)"))),
            Some(Token::Number(_)) => Err("A number is too large.".into()),
            Some(Token::Text(t)) => Ok(Part {
                sql: format!("'{}'", t.replace('\'', "''")),
                kind: Kind::Text,
            }),
            Some(Token::Open) => {
                let inner = self.expression()?;
                match self.next() {
                    Some(Token::Close) => Ok(Part {
                        sql: format!("({})", inner.sql),
                        kind: inner.kind,
                    }),
                    _ => Err("A ( is not closed: add ).".into()),
                }
            }
            Some(Token::Name(name)) if self.peek() == Some(&Token::Open) => {
                self.next();
                let arguments = self.arguments()?;
                self.function(&name, arguments)
            }
            Some(Token::Name(name)) => {
                let upper = name.to_ascii_uppercase();
                if upper == "TRUE" || upper == "FALSE" {
                    return Ok(Part {
                        sql: upper,
                        kind: Kind::Logical,
                    });
                }
                let property = self
                    .set
                    .properties
                    .iter()
                    .find(|p| p.name == name)
                    .or_else(|| self.set.properties.iter().find(|p| p.name.eq_ignore_ascii_case(&name)))
                    .ok_or_else(|| format!("There is no column named {name}."))?;
                let sql = quote_ident(&property.name);
                // Times of day are compared and shown as dates here.
                let sql = if property.edm == EdmType::DateTimeOffset {
                    format!("CAST({sql} AS DATE)")
                } else {
                    sql
                };
                Ok(Part {
                    sql,
                    kind: Kind::of(property.edm),
                })
            }
            Some(Token::Op(op)) => Err(format!("The formula has {op} where a value should be.")),
            Some(Token::Comma) => Err("The formula has a comma where a value should be.".into()),
            Some(Token::Close) => Err("The formula has a ) with no ( before it.".into()),
            None => Err("The formula ends where a value should be.".into()),
        }
    }

    fn function(&mut self, name: &str, args: Vec<Part>) -> Result<Part, String> {
        let upper = name.to_ascii_uppercase();
        let count = |n: std::ops::RangeInclusive<usize>| -> Result<(), String> {
            if n.contains(&args.len()) {
                Ok(())
            } else if n.start() == n.end() {
                Err(format!("{upper} takes {} values.", n.start()))
            } else {
                Err(format!("{upper} takes {} to {} values.", n.start(), n.end()))
            }
        };
        let needs = |kind: Kind, index: usize| -> Result<(), String> {
            let part = &args[index];
            if part.kind == kind {
                Ok(())
            } else {
                Err(format!(
                    "{upper} needs {} as value {}, but got {}.",
                    kind.word(),
                    index + 1,
                    part.kind.word()
                ))
            }
        };
        let a = |i: usize| args[i].sql.clone();
        Ok(match upper.as_str() {
            "IF" => {
                count(2..=3)?;
                needs(Kind::Logical, 0)?;
                let otherwise = if args.len() == 3 {
                    if args[2].kind != args[1].kind {
                        return Err(format!(
                            "IF gives {} when true but {} when false; both must be the same kind.",
                            args[1].kind.word(),
                            args[2].kind.word()
                        ));
                    }
                    a(2)
                } else {
                    "NULL".into()
                };
                Part { sql: format!("(CASE WHEN {} THEN {} ELSE {otherwise} END)", a(0), a(1)), kind: args[1].kind }
            }
            "AND" | "OR" => {
                if args.is_empty() || args.len() > 30 {
                    return Err(format!("{upper} takes 1 to 30 values."));
                }
                for i in 0..args.len() {
                    needs(Kind::Logical, i)?;
                }
                let joined = args.iter().map(|p| p.sql.clone()).collect::<Vec<_>>().join(&format!(" {upper} "));
                Part { sql: format!("({joined})"), kind: Kind::Logical }
            }
            "NOT" => {
                count(1..=1)?;
                needs(Kind::Logical, 0)?;
                Part { sql: format!("(NOT {})", a(0)), kind: Kind::Logical }
            }
            "ISBLANK" => {
                count(1..=1)?;
                // Each argument is written once: writing it twice doubles the
                // SQL at every level of nesting, and a short formula could
                // then take the engine minutes to plan.
                let blank = if args[0].kind == Kind::Text {
                    format!("(coalesce({}, '') = '')", a(0))
                } else {
                    format!("({} IS NULL)", a(0))
                };
                Part { sql: blank, kind: Kind::Logical }
            }
            "ROUND" => {
                count(1..=2)?;
                needs(Kind::Number, 0)?;
                let places = if args.len() == 2 {
                    needs(Kind::Number, 1)?;
                    format!("TRY_CAST({} AS INTEGER)", a(1))
                } else {
                    "0".into()
                };
                number(format!("round({}, {places})", a(0)))
            }
            "ABS" => {
                count(1..=1)?;
                needs(Kind::Number, 0)?;
                number(format!("abs({})", a(0)))
            }
            "MIN" | "MAX" => {
                if args.len() < 2 || args.len() > 30 {
                    return Err(format!("{upper} compares 2 to 30 values in one row; for a column's {} use the Chart or Pivot view.", if upper == "MIN" { "smallest" } else { "largest" }));
                }
                for i in 0..args.len() {
                    needs(Kind::Number, i)?;
                }
                let joined = args.iter().map(|p| p.sql.clone()).collect::<Vec<_>>().join(", ");
                number(format!("{}({joined})", if upper == "MIN" { "least" } else { "greatest" }))
            }
            "YEAR" | "MONTH" | "DAY" => {
                count(1..=1)?;
                needs(Kind::Date, 0)?;
                number(format!("CAST({}({}) AS DOUBLE)", upper.to_lowercase(), a(0)))
            }
            "UPPER" | "LOWER" | "TRIM" => {
                count(1..=1)?;
                needs(Kind::Text, 0)?;
                Part { sql: format!("{}({})", upper.to_lowercase(), a(0)), kind: Kind::Text }
            }
            "LEN" => {
                count(1..=1)?;
                needs(Kind::Text, 0)?;
                number(format!("CAST(length({}) AS DOUBLE)", a(0)))
            }
            "LEFT" | "RIGHT" => {
                count(1..=2)?;
                needs(Kind::Text, 0)?;
                let n = if args.len() == 2 {
                    needs(Kind::Number, 1)?;
                    format!("greatest(TRY_CAST({} AS INTEGER), 0)", a(1))
                } else {
                    "1".into()
                };
                Part { sql: format!("{}({}, {n})", upper.to_lowercase(), a(0)), kind: Kind::Text }
            }
            _ => {
                return Err(format!(
                    "{name} is not a function here. Use IF, AND, OR, NOT, ISBLANK, ROUND, ABS, MIN, MAX, YEAR, MONTH, DAY, UPPER, LOWER, TRIM, LEN, LEFT or RIGHT."
                ))
            }
        })
    }
}

/// Compiles `text` against `set`'s columns into SQL for one row, and the
/// kind of value it gives. A leading `=`, as typed in a spreadsheet, is
/// allowed.
pub fn compile(text: &str, set: &EntitySet) -> Result<(String, Kind), String> {
    let text = text.trim();
    let text = text.strip_prefix('=').unwrap_or(text).trim();
    if text.is_empty() {
        return Err("Write a formula, for example amount * 1.12.".into());
    }
    if text.chars().count() > MAX_LENGTH {
        return Err(format!("A formula may be at most {MAX_LENGTH} characters."));
    }
    let mut parser = Parser {
        tokens: tokens(text)?,
        at: 0,
        set,
        depth: 0,
    };
    let part = parser.expression()?;
    if parser.at < parser.tokens.len() {
        return Err("Something follows the end of the formula; check the brackets and operators.".into());
    }
    // A backstop: whatever the formula, the SQL the engine must plan stays
    // small, so planning time stays bounded (the query time limit only
    // starts once planning is done).
    if part.sql.len() > MAX_SQL {
        return Err("The formula is too complex; split it into simpler columns.".into());
    }
    Ok((part.sql, part.kind))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Property;

    fn set() -> EntitySet {
        let p = |name: &str, edm| Property { name: name.into(), edm };
        EntitySet {
            name: "sales".into(),
            key: "order_id".into(),
            properties: vec![
                p("order_id", EdmType::Int64),
                p("region", EdmType::String),
                p("amount", EdmType::Double),
                p("sold_on", EdmType::Date),
            ],
            source: None,
        }
    }

    #[test]
    fn spreadsheet_formulas_compile_to_checked_sql() {
        let (sql, kind) = compile("=amount * 1.12", &set()).unwrap();
        assert_eq!(
            (sql.as_str(), kind),
            ("(\"amount\" * CAST(1.12 AS DOUBLE))", Kind::Number)
        );
        let (_, kind) = compile(r#"IF(region = "EU", amount, 0)"#, &set()).unwrap();
        assert_eq!(kind, Kind::Number);
        let (sql, kind) = compile(r#"UPPER(region) & " " & YEAR(sold_on)"#, &set()).unwrap();
        assert_eq!(kind, Kind::Text);
        assert!(sql.contains("year(\"sold_on\")"), "{sql}");
        assert_eq!(
            compile("[Amount] / 0", &set()).unwrap().1,
            Kind::Number,
            "names ignore case"
        );
        assert!(compile("amount / 0", &set()).unwrap().0.contains("NULLIF"));
        assert_eq!(compile("sold_on + 30", &set()).unwrap().1, Kind::Date);
        assert_eq!(
            compile("AND(amount > 10, NOT(ISBLANK(region)))", &set()).unwrap().1,
            Kind::Logical
        );
    }

    #[test]
    fn text_is_quoted_and_nothing_else_reaches_the_engine() {
        let (sql, _) = compile(r#""it's"" a ""test"";DROP TABLE x" & region"#, &set()).unwrap();
        assert!(
            sql.starts_with("left((coalesce(CAST('it''s\" a \"test\";DROP TABLE x' AS VARCHAR)"),
            "{sql}"
        );
        for bad in [
            "amount; DROP TABLE sales",
            "secret_column",
            "read_csv('/etc/passwd')",
            "amount -- comment",
            "region + 1",
            r#"IF(amount, 1, 2)"#,
            r#"IF(amount > 1, 1, "x")"#,
            "amount = region",
            "ROUND()",
            "(amount",
            "amount)",
            "\"open",
            "",
            "1 2",
        ] {
            assert!(compile(bad, &set()).is_err(), "{bad} should be refused");
        }
        // A number too large for a double would be written as `inf`, which
        // the engine reads as a column's name.
        let huge = "9".repeat(400);
        assert!(compile(&huge, &set()).unwrap_err().contains("too large"));
        for formula in [
            "amount * 2",
            "LEFT(region, 3)",
            "ROUND(amount, 2)",
            "sold_on + 5",
            "123456789.5",
        ] {
            let (sql, _) = compile(formula, &set()).unwrap();
            assert!(!sql.contains("inf") && !sql.contains("NaN"), "{sql}");
        }
        // Nesting that would double the SQL at each level stays small, and
        // anything that still grows is refused before it reaches the engine.
        let mut nested = "region".to_string();
        for _ in 0..15 {
            nested = format!("IF(ISBLANK({nested}), \"\", \"\")");
        }
        let (sql, _) = compile(&nested, &set()).unwrap();
        assert!(sql.len() < 4_000, "{} bytes", sql.len());
        let mut dated = "1".to_string();
        for _ in 0..14 {
            dated = format!("YEAR(sold_on + {dated})");
        }
        if let Ok((sql, _)) = compile(&dated, &set()) {
            assert!(sql.len() <= MAX_SQL);
        }
        let deep = "(".repeat(40) + "1" + &")".repeat(40);
        assert!(compile(&deep, &set()).is_err());
        assert!(compile(&"1+".repeat(300), &set()).is_err(), "too long");
    }
}
