//! Reading a file as it comes: statements and printed reports put a heading
//! above the column names and totals below the rows.
//!
//! Read as it stands, such a file has the sender's name for a column, every
//! amount as text, and a total that counts as one more item. People correct
//! that by hand before every check. Here the row of column names is found, and
//! the lines that are not items are left out, each with the reason. They are
//! kept, so putting them back gives the file byte for byte.
//!
//! One rule matters more than the rest: **below the column names, a row with an
//! amount is never left out unless it is a total.** A total is checked against
//! the rows it covers, as anyone checking a bill by hand would: a file whose own
//! total does not fit its rows is worth knowing about.
//!
//! Nothing here is certain, so nothing is hidden: the review page shows every
//! line left out before anything is saved, and takes another answer.

use serde::{Deserialize, Serialize};
use std::ops::Range;

/// Rows searched for the column names.
const HEAD: usize = 100;
/// Most lines left out. A file that would lose more is read as it stands.
const MAX_LINES: usize = 5_000;
/// Most text left out, in bytes; it is kept with the dataset.
const MAX_BYTES: usize = 512 * 1024;
/// Columns looked at in each row.
const WIDTH: usize = 1_000;
/// Groups a total may cover, counted back from it.
const GROUPS: usize = 200;
/// Totals that do not fit, listed at most.
const MISFITS: usize = 20;

/// Why a line was left out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Why {
    /// Above the column names, or printed again above them on a later page.
    Heading,
    /// The column names printed again, as on each page of a report.
    Names,
    Total,
    /// Below the rows, with no amount.
    Note,
}

/// One line of the file, as it was.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Line {
    /// Its row in the file, as a spreadsheet numbers them.
    pub row: u64,
    pub why: Why,
    pub raw: String,
}

/// A total that is not what the rows add up to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Misfit {
    pub row: u64,
    pub column: String,
    pub says: f64,
    pub adds_up_to: f64,
}

/// What was left out of a file, and what its totals say.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LeftOut {
    /// The row that holds the column names.
    pub names: u64,
    /// The row the file starts at: 1, or the first one filled in a workbook.
    pub start: u64,
    pub separator: char,
    pub lines: Vec<Line>,
    /// Totals that fit the rows they cover.
    pub fits: u64,
    pub misfits: Vec<Misfit>,
}

/// How to read a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ask {
    /// Find the column names, and leave out what is not a row.
    Find,
    /// The names are in this row. With `tidy`, totals, repeated names and
    /// notes are left out too.
    Names { row: u64, tidy: bool },
    /// Every line, with the names in the first.
    AsItStands,
}

/// The file is not text in columns, has no such row, or would lose too much.
#[derive(Debug, PartialEq, Eq)]
pub struct CannotRead;

/// The fields of one record, unquoted and trimmed, in `out`.
fn fields<'a>(record: &'a str, separator: u8, out: &mut Vec<std::borrow::Cow<'a, str>>) {
    out.clear();
    let bytes = record.as_bytes();
    let end = record.trim_end_matches(['\r', '\n']).len();
    let mut at = 0;
    while out.len() < WIDTH {
        if at < end && bytes[at] == b'"' {
            let from = at + 1;
            at = from;
            let mut doubled = false;
            while at < end {
                if bytes[at] == b'"' {
                    if at + 1 < end && bytes[at + 1] == b'"' {
                        doubled = true;
                        at += 1;
                    } else {
                        break;
                    }
                }
                at += 1;
            }
            let text = record[from..at.min(end)].trim();
            out.push(if doubled {
                text.replace("\"\"", "\"").into()
            } else {
                text.into()
            });
            while at < end && bytes[at] != separator {
                at += 1;
            }
        } else {
            let from = at;
            while at < end && bytes[at] != separator {
                at += 1;
            }
            out.push(record[from..at].trim().into());
        }
        if at >= end {
            return;
        }
        at += 1;
    }
}

/// Where each record starts and ends, its line break included. `None` when
/// the quotes do not pair up, which means the file is written another way.
fn records(text: &str, separator: u8) -> Option<Vec<Range<usize>>> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    // A byte order mark stands before the first cell, not in it.
    let mark = text.len() - text.trim_start_matches('\u{feff}').len();
    let (mut start, mut at, mut fresh) = (0, mark, true);
    while at < bytes.len() {
        match bytes[at] {
            b'"' if fresh => {
                loop {
                    at += 1;
                    match (bytes.get(at)?, bytes.get(at + 1)) {
                        (b'"', Some(b'"')) => at += 1,
                        (b'"', _) => break,
                        _ => {}
                    }
                }
                fresh = false;
            }
            b'\n' => {
                out.push(start..at + 1);
                start = at + 1;
                fresh = true;
            }
            byte => fresh = byte == separator,
        }
        at += 1;
    }
    if start < bytes.len() {
        out.push(start..bytes.len());
    }
    Some(out)
}

/// The separator most rows agree on, and the records it gives.
fn split(text: &str) -> Option<(u8, Vec<Range<usize>>)> {
    let sample = text
        .char_indices()
        .nth(256 * 1024)
        .and_then(|(at, _)| text[..at].rfind('\n'))
        .map_or(text, |end| &text[..=end]);
    let mut best = None;
    let mut cells = Vec::new();
    for separator in *b",;\t|" {
        let Some(found) = records(sample, separator) else {
            continue;
        };
        let mut widths = std::collections::HashMap::new();
        for record in found.iter().take(1_000) {
            fields(&sample[record.clone()], separator, &mut cells);
            if cells.len() > 1 {
                *widths.entry(cells.len()).or_insert(0u32) += 1;
            }
        }
        if let Some(score) = widths.into_iter().map(|(width, rows)| (rows, width)).max() {
            if best.is_none_or(|(kept, _)| score > kept) {
                best = Some((score, separator));
            }
        }
    }
    let separator = best?.1;
    records(text, separator).map(|found| (separator, found))
}

/// Digits and marks of a number: thousands in groups of three, or none.
fn plain(text: &str, group: char, point: char) -> Option<f64> {
    let (whole, part) = text.split_once(point).unwrap_or((text, ""));
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    let mut groups = whole.split(group);
    let first = groups.next()?;
    let rest: Vec<&str> = groups.collect();
    let grouped = rest.is_empty() || (first.len() <= 3 && rest.iter().all(|g| g.len() == 3 && digits(g)));
    if first.is_empty() || !digits(first) || !grouped || !digits(part) {
        return None;
    }
    format!("{first}{}.{part}0", rest.concat()).parse().ok()
}

/// A number as people write amounts: `1,234.50`, `(20.00)`, `₱1,500`, `35-`.
/// With `comma`, a comma is the decimal mark.
fn number(text: &str, comma: bool) -> Option<f64> {
    let currency = |c: char| matches!(c, '$' | '€' | '£' | '¥' | '₱' | '₹') || c.is_whitespace();
    let mut text = text.trim_matches(currency);
    let mut negative = false;
    if let Some(inside) = text.strip_prefix('(').and_then(|t| t.strip_suffix(')')) {
        (text, negative) = (inside, true);
    } else if let Some(rest) = text.strip_prefix(['-', '−']).or_else(|| text.strip_suffix('-')) {
        (text, negative) = (rest, true);
    } else if let Some(rest) = text.strip_prefix('+') {
        text = rest;
    }
    let text = text.trim_matches(currency);
    if !text.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    let value = if comma {
        plain(text, '.', ',')
    } else {
        plain(text, ',', '.')
    }?;
    Some(if negative { -value } else { value })
}

/// Whether a cell is money by its look alone, whatever its column holds.
fn is_money(text: &str) -> bool {
    text.contains(['.', ',', '$', '€', '£', '¥', '₱', '₹'])
        && (number(text, false).is_some() || number(text, true).is_some())
}

/// Whether a cell reads as a date, or a date and time.
fn is_date(text: &str) -> bool {
    const MONTHS: [&str; 12] = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    let day = text.split(['T', ',']).next().unwrap_or_default();
    let first = day.split_whitespace().next().unwrap_or_default();
    let parts: Vec<&str> = first.split(['-', '/', '.']).collect();
    let [a, b, c] = parts[..] else { return false };
    let small = |s: &str| (1..=2).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit());
    let year = |s: &str| matches!(s.len(), 2 | 4) && s.bytes().all(|b| b.is_ascii_digit());
    let month = |s: &str| {
        s.get(..3)
            .is_some_and(|m| MONTHS.contains(&m.to_ascii_lowercase().as_str()))
    };
    (small(b) || month(b)) && ((small(a) && year(c)) || (year(a) && small(c)))
}

/// Whether a cell holds a number or a date.
fn is_value(text: &str) -> bool {
    is_date(text) || number(text, false).is_some() || number(text, true).is_some()
}

/// Whether a cell says "total" and nothing else that names a thing: `TOTAL`,
/// `Grand total:`, `Total amount due`.
fn says_total(text: &str) -> bool {
    const TOTAL: [&str; 4] = ["total", "totals", "subtotal", "subtotals"];
    const BESIDE: [&str; 24] = [
        "grand",
        "sub",
        "net",
        "gross",
        "overall",
        "page",
        "sheet",
        "report",
        "invoice",
        "statement",
        "amount",
        "due",
        "payable",
        "charges",
        "freight",
        "billed",
        "qty",
        "quantity",
        "weight",
        "this",
        "for",
        "of",
        "all",
        "the",
    ];
    let mut found = false;
    text.len() <= 60
        && text
            .to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|word| !word.is_empty())
            .all(|word| {
                let total = TOTAL.contains(&word);
                found |= total;
                total || BESIDE.contains(&word)
            })
        && found
}

/// Which end of a cell says "total": `Total Cebu` or `Cebu Total`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum End {
    First,
    Last,
}

fn mentions_total(text: &str) -> Option<End> {
    let text = text.to_lowercase();
    let words: Vec<&str> = text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    let total = |word: Option<&&str>| word.is_some_and(|w| matches!(*w, "total" | "totals" | "subtotal"));
    if total(words.first()) {
        Some(End::First)
    } else {
        total(words.last()).then_some(End::Last)
    }
}

/// A line with every number alike, so that "Page 1 of 9" is "Page 2 of 9".
fn shape(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    for c in line.trim_end().chars() {
        let c = if c.is_ascii_digit() { '#' } else { c };
        if c != '#' || !out.ends_with('#') {
            out.push(c);
        }
    }
    out
}

/// Whether a row holds a page number and nothing else.
fn is_page(cells: &[std::borrow::Cow<'_, str>]) -> bool {
    let mut words = cells.iter().flat_map(|c| c.split(|c: char| !c.is_alphanumeric()));
    let mut words = words.by_ref().filter(|w| !w.is_empty()).map(str::to_lowercase);
    let number = |w: &String| w.bytes().all(|b| b.is_ascii_digit());
    words.next().as_deref() == Some("page")
        && match (words.next(), words.next(), words.next(), words.next()) {
            (Some(a), None, ..) => number(&a),
            (Some(a), Some(b), None, _) => number(&a) && number(&b),
            (Some(a), Some(of), Some(b), None) => number(&a) && of == "of" && number(&b),
            _ => false,
        }
}

/// Whether two amounts are the same but for rounding.
fn same(a: f64, b: f64) -> bool {
    (a - b).abs() < 0.01 + a.abs().max(b.abs()) * 1e-9
}

/// What each column holds, judged from the rows.
#[derive(Clone, Copy, Default)]
struct Column {
    filled: u32,
    values: u32,
    dates: u32,
    /// Cells that only fit a decimal comma, and only a decimal point.
    comma: u32,
    point: u32,
}

impl Column {
    /// Mostly numbers or dates.
    fn typed(&self) -> bool {
        self.values * 2 >= self.filled && self.values > 0
    }

    /// Mostly numbers, written one way.
    fn adds_up(&self) -> bool {
        self.typed() && self.dates * 2 < self.values && (self.comma == 0 || self.point == 0)
    }

    fn amount(&self, text: &str) -> Option<f64> {
        if text.is_empty() || !self.adds_up() {
            return None;
        }
        number(text, self.comma > 0)
    }
}

/// How full an ordinary row is: the value three quarters of the way up, among
/// rows at least half as full as the fullest. A heading may have more lines
/// than the table below it.
fn usual(mut counts: Vec<usize>) -> usize {
    let most = counts.iter().copied().max().unwrap_or(0);
    counts.retain(|n| *n > 0 && *n * 2 >= most);
    counts.sort_unstable();
    counts.get(counts.len() * 3 / 4).copied().unwrap_or(0)
}

/// Sums of the rows since each total, one group after another.
struct Sums {
    groups: std::collections::VecDeque<(Vec<f64>, u64)>,
    all: Vec<f64>,
    rows: u64,
}

impl Sums {
    fn new(width: usize) -> Self {
        Sums {
            groups: [(vec![0.0; width], 0)].into(),
            all: vec![0.0; width],
            rows: 0,
        }
    }

    fn add(&mut self, column: usize, value: f64) {
        self.all[column] += value;
        if let Some((sums, _)) = self.groups.back_mut() {
            sums[column] += value;
        }
    }

    fn row(&mut self) {
        self.rows += 1;
        if let Some((_, rows)) = self.groups.back_mut() {
            *rows += 1;
        }
    }

    fn next_group(&mut self) {
        // A total over no rows of its own, such as a grand total, starts none.
        if self.groups.back().is_some_and(|(_, rows)| *rows == 0) {
            return;
        }
        if self.groups.len() == GROUPS {
            self.groups.pop_front();
        }
        self.groups.push_back((vec![0.0; self.all.len()], 0));
    }

    /// The sum nearest to what a total says, over the last groups or all rows.
    fn nearest(&self, column: usize, says: f64) -> f64 {
        let mut nearest = self.all[column];
        let mut sum = 0.0;
        for (group, rows) in self.groups.iter().rev() {
            sum += group[column];
            if *rows > 0 && (sum - says).abs() < (nearest - says).abs() {
                nearest = sum;
            }
        }
        nearest
    }
}

/// The record that holds the column names.
fn find_names(rows: &[Vec<String>], columns: &[Column], usual: usize) -> Option<usize> {
    let filled = |row: &[String]| row.iter().filter(|cell| !cell.is_empty()).count();
    let valued = |row: &[String]| row.iter().filter(|cell| is_value(cell)).count();
    let typed = columns.iter().filter(|c| c.typed()).count();
    let wide = |row: &[String]| filled(row) * 2 >= usual;
    if typed == 0 {
        // Only words. The names are the first full row, if all above it is
        // plainly not part of the table.
        let at = rows.iter().position(|row| filled(row) >= usual)?;
        let sparse = usual >= 3 && rows[..at].iter().all(|row| filled(row) * 2 <= usual);
        return Some(if sparse { at } else { 0 });
    }
    // Whether a row looks like most rows of the table.
    let is_item = |row: &[String]| {
        let hits = row
            .iter()
            .zip(columns)
            .filter(|(cell, column)| column.typed() && is_value(cell))
            .count();
        wide(row) && hits * 2 > typed
    };
    let is_words = |row: &[String]| {
        let full = filled(row);
        full > 0 && valued(row) * 2 < full && !row.iter().any(|cell| cell.ends_with(':'))
    };
    let first = rows.iter().position(|row| is_item(row))?;
    // Above it, the fullest row of words. Names come before their rows, so the
    // first one counts, unless a gap parts it from the next as full.
    let mut best: Option<(usize, usize)> = None;
    let mut gap = false;
    for (at, row) in rows[..first].iter().enumerate() {
        let full = filled(row);
        gap |= full == 0;
        if is_words(row) && best.is_none_or(|(_, most)| full > most || (full == most && gap)) {
            best = Some((at, full));
            gap = false;
        }
    }
    let (mut at, mut full) = best?;
    // A statement can start with a small table of its own, such as the balance
    // before. The names are those of the longer table after it.
    for next in at + 1..rows.len().saturating_sub(1) {
        let row = &rows[next];
        let apart = filled(&rows[next - 1]) == 0;
        let items = |range: &[Vec<String>]| range.iter().filter(|row| is_item(row)).count();
        if apart
            && is_words(row)
            && !is_item(row)
            && filled(row) >= full
            && *row != rows[at]
            && is_item(&rows[next + 1])
            && items(&rows[at..next]) < items(&rows[next..])
        {
            (at, full) = (next, filled(row));
        }
    }
    Some(at)
}

/// Reads a file the way `ask` says. `start` is the row its first line has in
/// a spreadsheet. Returns what is left, and what was left out.
pub fn read(contents: &[u8], start: u64, ask: Ask) -> Result<(Vec<u8>, LeftOut), CannotRead> {
    let text = std::str::from_utf8(contents).map_err(|_| CannotRead)?;
    let (separator, found) = split(text).ok_or(CannotRead)?;
    let as_it_stands = || {
        let nothing = LeftOut {
            names: start,
            start,
            separator: separator as char,
            lines: Vec::new(),
            fits: 0,
            misfits: Vec::new(),
        };
        Ok((contents.to_vec(), nothing))
    };
    let tidy = match ask {
        Ask::AsItStands => return as_it_stands(),
        Ask::Find => true,
        Ask::Names { tidy, .. } => tidy,
    };
    let body = |at: usize| {
        let raw = &text[found[at].clone()];
        raw.strip_prefix('\u{feff}').unwrap_or(raw)
    };

    // How full the rows are, over the whole file.
    let mut cells = Vec::new();
    let mut full = Vec::with_capacity(found.len());
    let mut width = 0;
    let mut head: Vec<Vec<String>> = Vec::new();
    for at in 0..found.len() {
        fields(body(at), separator, &mut cells);
        width = width.max(cells.len());
        full.push(cells.iter().filter(|c| !c.is_empty()).count());
        if at < HEAD {
            head.push(cells.iter().map(|c| c.to_string()).collect());
        }
    }
    // What the columns hold, judged from rows that are not nearly empty, so
    // that a long heading above a short table has no say in it.
    let mut columns = vec![Column::default(); width];
    let ordinary = usual(full.clone());
    for at in (0..found.len()).filter(|at| full[*at] * 2 >= ordinary) {
        fields(body(at), separator, &mut cells);
        for (cell, column) in cells.iter().zip(&mut columns) {
            if cell.is_empty() {
                continue;
            }
            column.filled += 1;
            let (point, comma) = (number(cell, false).is_some(), number(cell, true).is_some());
            let date = !point && !comma && is_date(cell);
            column.values += u32::from(point || comma || date);
            column.dates += u32::from(date);
            column.comma += u32::from(comma && !point);
            column.point += u32::from(point && !comma);
        }
    }

    let names = match ask {
        Ask::Names { row, .. } => row
            .checked_sub(start)
            .and_then(|at| usize::try_from(at).ok())
            .filter(|at| full.get(*at).is_some_and(|cells| *cells > 0))
            .ok_or(CannotRead)?,
        _ => match find_names(&head, &columns, ordinary) {
            Some(at) => at,
            None => return as_it_stands(),
        },
    };
    let mut names_cells = Vec::new();
    fields(body(names), separator, &mut names_cells);
    let named = |column: usize| match names_cells.get(column).map(|c| c.as_ref()) {
        Some(name) if !name.is_empty() => name.to_string(),
        _ => format!("column {}", column + 1),
    };
    let ordinary = usual(full[names + 1..].to_vec());
    let headings: Vec<String> = (0..names)
        .filter(|at| full[*at] > 0)
        .map(|at| shape(body(at)))
        .collect();

    let closing = (names + 1..found.len()).rev().find(|at| full[*at] > 0);

    let mut why: Vec<Option<Why>> = vec![None; found.len()];
    why[..names].fill(Some(Why::Heading));
    // Names printed again start a new page. What stands right above them and
    // above the first names too, but for a page number, is its heading.
    for at in (names + 1..found.len()).filter(|_| tidy) {
        if full[at] != full[names] {
            continue;
        }
        fields(body(at), separator, &mut cells);
        if cells != names_cells {
            continue;
        }
        why[at] = Some(Why::Names);
        let above = (names + 1..at).rev();
        for line in above.take_while(|line| full[*line] == 0 || headings.contains(&shape(body(*line)))) {
            if full[line] > 0 {
                why[line] = Some(Why::Heading);
            }
        }
    }
    let mut sums = Sums::new(columns.len());
    let (mut fits, mut misfits) = (0, Vec::new());
    // The last row that is an item, and rows with an amount or without.
    let mut last = names;
    let mut worded: Option<End> = None;
    let mut amounts: Vec<(usize, f64)> = Vec::new();
    for at in names + 1..found.len() {
        if !tidy || full[at] == 0 || why[at].is_some() {
            continue;
        }
        fields(body(at), separator, &mut cells);
        amounts.clear();
        amounts.extend(
            cells
                .iter()
                .enumerate()
                .filter_map(|(column, cell)| columns[column].amount(cell).map(|value| (column, value))),
        );
        // Judged more widely than what is added up, so that no charge is taken
        // for a note because its column is written in two ways.
        let charged = cells.iter().zip(&columns).any(|(cell, column)| {
            is_money(cell) || (column.typed() && column.dates * 2 < column.values && is_value(cell) && !is_date(cell))
        });
        if !charged && is_page(&cells) {
            why[at] = Some(Why::Note);
            continue;
        }
        let sparse = full[at] < ordinary;
        let nearest: Vec<(usize, f64, f64)> = amounts
            .iter()
            .map(|(column, says)| (*column, *says, sums.nearest(*column, *says)))
            .collect();
        let fitting = nearest.iter().any(|(_, says, sum)| *says != 0.0 && same(*says, *sum));
        let mut filled = cells.iter().filter(|c| !c.is_empty());
        let first = filled.clone().next().map_or("", |c| c.as_ref());
        let strict = says_total(first);
        // In a list of two columns a total is as full as any row: there it has
        // to fit, or to close the file.
        let mentions = mentions_total(first).filter(|_| sparse && !strict);
        let is_total = (strict && (sparse || fitting || Some(at) == closing))
            // The total of a group is known by its amount. Once one has fitted,
            // the next one worded alike is a total too, even a wrong one.
            || (mentions.is_some() && (fitting || (mentions == worded && !amounts.is_empty())))
            || (fitting && sparse && filled.clone().any(|c| says_total(c)))
            // Numbers alone under the rows, with no word beside them.
            || (fitting && sparse && sums.rows > 1 && filled.all(|c| number(c, false).or(number(c, true)).is_some()));
        if is_total {
            why[at] = Some(Why::Total);
            worded = mentions.or(worded);
            // Beside other figures, only one near the sum was meant as a
            // total: an average or a price is not a wrong one.
            let alone = nearest.len() == 1;
            let wrong = nearest
                .iter()
                .filter(|(_, says, sum)| !same(*says, *sum) && (alone || (says - sum).abs() <= sum.abs() / 2.0));
            let before = misfits.len();
            misfits.extend(wrong.map(|(column, says, sum)| Misfit {
                row: start + at as u64,
                column: named(*column),
                says: *says,
                adds_up_to: *sum,
            }));
            fits += u64::from(fitting && misfits.len() == before);
            sums.next_group();
            continue;
        }
        for (column, value) in &amounts {
            sums.add(*column, *value);
        }
        sums.row();
        let slight = full[at] <= (ordinary / 2).max(1)
            || cells
                .iter()
                .any(|c| c.ends_with(':') && !c.starts_with(|c: char| c.is_ascii_digit()));
        if charged || !slight {
            last = at;
        }
    }
    // Below the last item, words after a gap or a total are notes. Right under
    // the rows, with nothing between, they may still be an item.
    if tidy && last > names {
        let below = last + 1..found.len();
        if let Some(gap) = below.clone().find(|at| full[*at] == 0 || why[*at] == Some(Why::Total)) {
            for at in gap..below.end {
                if full[at] > 0 && why[at].is_none() {
                    why[at] = Some(Why::Note);
                }
            }
        }
    }

    let mut kept = Vec::with_capacity(contents.len());
    let mut lines = Vec::new();
    let mut size = 0;
    for (at, why) in why.into_iter().enumerate() {
        let raw = &text[found[at].clone()];
        let Some(why) = why else {
            kept.extend_from_slice(raw.as_bytes());
            continue;
        };
        size += raw.len();
        if size > MAX_BYTES || lines.len() == MAX_LINES {
            return match ask {
                Ask::Find => as_it_stands(),
                _ => Err(CannotRead),
            };
        }
        lines.push(Line {
            row: start + at as u64,
            why,
            raw: raw.to_string(),
        });
    }
    misfits.truncate(MISFITS);
    let left_out = LeftOut {
        names: start + names as u64,
        start,
        separator: separator as char,
        lines,
        fits,
        misfits,
    };
    Ok((kept, left_out))
}

/// The file as it was, from what is left and what was left out.
pub fn restore(kept: &[u8], left_out: &LeftOut) -> Option<Vec<u8>> {
    let text = std::str::from_utf8(kept).ok()?;
    let mut rest = records(text, left_out.separator as u8)?.into_iter();
    let mut out = String::with_capacity(kept.len() + 1024);
    let mut row = left_out.start;
    for line in &left_out.lines {
        while row < line.row {
            out.push_str(&text[rest.next()?]);
            row += 1;
        }
        out.push_str(&line.raw);
        row += 1;
    }
    rest.for_each(|record| out.push_str(&text[record]));
    Some(out.into_bytes())
}

impl LeftOut {
    /// To keep with the file; `None` when there is nothing to know.
    pub fn to_text(&self) -> Option<String> {
        if self.lines.is_empty() && self.start == 1 {
            return None;
        }
        serde_json::to_string(self).ok()
    }

    pub fn from_text(text: &str) -> Option<Self> {
        serde_json::from_str(text).ok()
    }

    /// What was left out of a file on record, if anything was.
    pub fn kept(text: &Option<String>) -> Option<Self> {
        Self::from_text(text.as_deref()?).filter(|left_out| !left_out.lines.is_empty())
    }

    /// The cells of a line that hold something, for showing it.
    pub fn cells(&self, line: &Line) -> Vec<String> {
        let mut cells = Vec::new();
        fields(
            line.raw.strip_prefix('\u{feff}').unwrap_or(&line.raw),
            self.separator as u8,
            &mut cells,
        );
        cells
            .into_iter()
            .filter(|c| !c.is_empty())
            .map(|c| c.into_owned())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NAMES: &str = "Shipment No,Date,Branch,Pieces,Amount\n";
    const ITEMS: &str = "S1,2026-12-01,Cebu,2,100.50\nS2,2026-12-02,Cebu,3,200.00\nS3,2026-12-03,Davao,4,50.25\n";

    /// Reads `text` and returns what is left and `row why` for the rest,
    /// having checked that the two make the file again.
    fn found(text: &str, ask: Ask) -> (String, Vec<String>, LeftOut) {
        let (kept, left_out) = read(text.as_bytes(), 1, ask).unwrap();
        assert_eq!(restore(&kept, &left_out).unwrap(), text.as_bytes(), "{text}");
        let again = LeftOut::from_text(&serde_json::to_string(&left_out).unwrap()).unwrap();
        assert_eq!(again, left_out);
        let lines = left_out
            .lines
            .iter()
            .map(|l| format!("{} {:?}", l.row, l.why))
            .collect();
        (String::from_utf8(kept).unwrap(), lines, left_out)
    }

    #[test]
    fn a_statement_is_read_from_its_column_names_to_its_last_item() {
        let text = format!(
            "\u{feff}\"Mabilis \"\"Fast\"\" Freight,\nSilang, Cavite\",,,,\nPeriod:,1-20 December 2026,,SOA No.,SOA-1182\n,,,,\n\
             {NAMES}{ITEMS},,,,\nTOTAL,,,,\"₱350.75\"\nPlease settle within 30 days.,,,,"
        );
        let (kept, lines, left_out) = found(&text, Ask::Find);
        assert_eq!(kept, format!("{NAMES}{ITEMS},,,,\n"));
        assert_eq!(lines, ["1 Heading", "2 Heading", "3 Heading", "9 Total", "10 Note"]);
        assert_eq!((left_out.names, left_out.fits, left_out.misfits.len()), (4, 1, 0));
    }

    #[test]
    fn a_total_that_does_not_fit_its_rows_is_told() {
        let (_, _, left_out) = found(&format!("{NAMES}{ITEMS}Total,,,9,450.75\n"), Ask::Find);
        let misfit = Misfit {
            row: 5,
            column: "Amount".into(),
            says: 450.75,
            adds_up_to: 350.75,
        };
        assert_eq!((left_out.fits, left_out.misfits), (0, vec![misfit]));
        // An average under its column is not a wrong total.
        let (_, _, left_out) = found(&format!("{NAMES}{ITEMS}Total,,,9,116.92\n"), Ask::Find);
        assert_eq!((left_out.fits, left_out.misfits.len()), (1, 0));
    }

    #[test]
    fn totals_of_groups_of_groups_and_of_everything_are_told_apart() {
        let text = format!(
            "{NAMES}A1,2026-12-01,Cebu,1,10\nA2,2026-12-01,Cebu,1,20\nCebu Total,,,,30\n\
             B1,2026-12-01,Bohol,1,5\nB2,2026-12-01,Bohol,1,6\nBohol Total,,,,11\nVisayas Total,,,,41\n\
             C1,2026-12-01,Davao,1,7\nC2,2026-12-01,Davao,1,8\nDavao Total,,,,15\nGrand Total,,,,56\n"
        );
        let (kept, lines, left_out) = found(&text, Ask::Find);
        assert_eq!(kept.lines().count(), 7);
        assert_eq!(lines.len(), 5);
        assert_eq!((left_out.fits, left_out.misfits.len()), (5, 0));
    }

    #[test]
    fn a_wrong_total_of_a_group_is_told_once_one_like_it_has_fitted() {
        let groups = |cebu: u32, davao: u32| {
            format!("{NAMES}A1,2026-12-01,Cebu,1,10\nCebu Total,,,,{cebu}\nB1,2026-12-01,Davao,1,7\nDavao Total,,,,{davao}\n")
        };
        let (kept, _, left_out) = found(&groups(10, 9), Ask::Find);
        assert!(!kept.contains("Total"));
        assert_eq!((left_out.misfits[0].row, left_out.misfits[0].adds_up_to), (5, 7.0));
        // Before that, it could be anyone's name.
        assert!(found(&groups(12, 7), Ask::Find).0.contains("Cebu Total,,,,12"));
    }

    #[test]
    fn a_row_with_an_amount_that_is_no_total_always_stays() {
        for charge in [
            "Fuel surcharge,,,,1500",
            "VAT 12%,,,,42.09",
            "Less discount:,,,,(20.00)",
            "Total Petroleum,,,,75",
            "S9,,TotalEnergies,,75",
            "S9,2026-12-04,Total,1,75",
            "S9,,,,",
        ] {
            for before in ["", ",,,,\n", "Subtotal,,,,350.75\n"] {
                let last = charge == "S9,,,,";
                if last && !before.is_empty() {
                    continue; // Words alone below a gap are a note.
                }
                let (kept, ..) = found(&format!("{NAMES}{ITEMS}{before}{charge}\n"), Ask::Find);
                assert!(kept.contains(charge), "{charge} after {before:?}: {kept}");
            }
        }
        // Charges between two totals count towards the second.
        let bill = format!("{NAMES}{ITEMS}Subtotal,,,,350.75\nVAT,,,,42.09\nTotal amount due,,,,392.84\n");
        let (kept, lines, left_out) = found(&bill, Ask::Find);
        assert_eq!(kept, format!("{NAMES}{ITEMS}VAT,,,,42.09\n"));
        assert_eq!((lines.len(), left_out.fits), (2, 2));
        // In a list of two columns "Total" can be a customer. It is a total
        // when it fits, or when it closes the list.
        let (kept, ..) = found("Customer,Amount\nAcme,500\nTotal,75\nBolt,20\n", Ask::Find);
        assert!(kept.contains("Total,75"));
        let (kept, ..) = found("Customer,Amount\nAcme,500\nBolt,20\nTotal,520\n", Ask::Find);
        assert!(!kept.contains("Total"));
    }

    #[test]
    fn a_heading_and_names_printed_on_every_page_are_left_out() {
        let page = |n: u32| format!("Open bills,,,Page {n} of 2,\nPrinted,2026-12-20,,,\n,,,,\n{NAMES}");
        let text = format!(
            "{}{ITEMS}Page 1 of 2,,,,\n{}S4,2026-12-04,Cebu,1,9\nTotal,,,,359.75\n",
            page(1),
            page(2)
        );
        let (kept, lines, left_out) = found(&text, Ask::Find);
        assert_eq!(kept, format!("{NAMES}{ITEMS},,,,\nS4,2026-12-04,Cebu,1,9\n"));
        assert_eq!(
            lines[3..],
            ["8 Note", "9 Heading", "10 Heading", "12 Names", "14 Total"]
        );
        assert_eq!(left_out.fits, 1);
    }

    #[test]
    fn a_small_table_above_the_items_is_part_of_the_heading() {
        let above = "Balance before,Paid,Billed,Due,\n1000,500,350.75,850.75,\n,,,,\n";
        let (kept, lines, left_out) = found(&format!("{above}{NAMES}{ITEMS}Total,,,,350.75\n"), Ask::Find);
        assert_eq!(kept, format!("{NAMES}{ITEMS}"));
        assert_eq!((lines.len(), left_out.names, left_out.fits), (4, 4, 1));
    }

    #[test]
    fn a_heading_may_be_longer_than_the_table() {
        let heading: String = (1..=20).map(|i| format!("Line {i},2026-12-{i:02},,,\n")).collect();
        let (kept, lines, left_out) = found(&format!("{heading}{NAMES}S1,2026-12-01,Cebu,2,100.50\n"), Ask::Find);
        assert_eq!((left_out.names, lines.len()), (21, 20));
        assert!(kept.starts_with(NAMES));
    }

    #[test]
    fn a_plain_file_stays_as_it_is() {
        for text in [
            &format!("{NAMES}{ITEMS}"),
            "id,note,amount\n1,,\n2,,5\n3,x,6\n4,,7\n",
            "a,b\n1,2\n",
            "Name,City\nAna,Cebu\nBen,Davao\n",
            // No names at all: which row to call the names is not for us.
            "S1,2026-12-01,5\nS2,2026-12-02,6\n",
        ] {
            let (kept, lines, _) = found(text, Ask::Find);
            assert_eq!((kept.as_str(), lines.len()), (text, 0));
        }
    }

    #[test]
    fn someone_can_say_which_row_holds_the_names() {
        let text = format!("From,Mabilis,To,Acme,PHP\n{NAMES}{ITEMS}Total,,,,350.75\n");
        assert!(
            found(&text, Ask::Find).0.starts_with("From"),
            "the case that needs a person"
        );
        let (kept, lines, _) = found(&text, Ask::Names { row: 2, tidy: true });
        assert_eq!(kept, format!("{NAMES}{ITEMS}"));
        assert_eq!(lines, ["1 Heading", "6 Total"]);
        let (kept, ..) = found(&text, Ask::Names { row: 2, tidy: false });
        assert!(kept.ends_with("Total,,,,350.75\n"));
        assert_eq!(found(&text, Ask::AsItStands).0, text);
        for row in [0, 7, u64::MAX] {
            assert_eq!(
                read(text.as_bytes(), 1, Ask::Names { row, tidy: true }),
                Err(CannotRead)
            );
        }
        // In a workbook that starts at row 3, its rows are counted from there.
        let (_, left_out) = read(text.as_bytes(), 3, Ask::Names { row: 4, tidy: true }).unwrap();
        assert_eq!((left_out.names, left_out.lines[1].row), (4, 8));
    }

    #[test]
    fn amounts_are_read_as_people_write_them() {
        for (text, point, comma) in [
            ("1,234.50", Some(1234.5), None),
            ("1.234,50", None, Some(1234.5)),
            ("(20.00)", Some(-20.0), None),
            ("₱ 1,500", Some(1500.0), Some(1.5)),
            ("-$7", Some(-7.0), Some(-7.0)),
            ("35-", Some(-35.0), Some(-35.0)),
            ("12", Some(12.0), Some(12.0)),
            ("1,23", None, Some(1.23)),
            ("SOA-1182", None, None),
            ("1e5", None, None),
            ("", None, None),
            ("-", None, None),
            ("2026-12-01", None, None),
        ] {
            assert_eq!((number(text, false), number(text, true)), (point, comma), "{text}");
        }
        for date in [
            "2026-12-01",
            "1/12/2026",
            "01.12.26",
            "01-Dec-2026",
            "2026-12-01 08:30",
            "2026-12-01T08:30:00",
        ] {
            assert!(is_date(date), "{date}");
        }
        for other in ["SOA-1182", "1-2", "12-345-678", "a/b/c", "1.234.567"] {
            assert!(!is_date(other), "{other}");
        }
        let (_, _, left_out) = found(
            "Nr;Ort;Betrag\nA1;Ulm;1.234,50\nA2;Bonn;12,50\nTotal;;1.247,00\n",
            Ask::Find,
        );
        assert_eq!((left_out.separator, left_out.fits), (';', 1));
    }

    #[test]
    fn damaged_and_odd_input_is_refused_or_kept_whole() {
        for text in ["", "\n\n", "one\ntwo\n", "a,\"b\n1,2\n"] {
            if let Ok((kept, left_out)) = read(text.as_bytes(), 1, Ask::Find) {
                assert_eq!((kept, left_out.lines.len()), (text.as_bytes().to_vec(), 0), "{text:?}");
            }
        }
        assert_eq!(read(&[0xff, 0xfe, b',', b'\n'], 1, Ask::Find), Err(CannotRead));
        // More totals than are kept: better whole than half.
        let many: String = (0..MAX_LINES + 1)
            .map(|i| format!("S{i},Cebu,x,2\nSubtotal,,,2\n"))
            .collect();
        let (kept, lines, _) = found(&format!("No,City,Note,Amount\n{many}"), Ask::Find);
        assert!(lines.is_empty() && kept.contains("Subtotal"));
    }

    /// Files put together at random: what is kept and left out always makes
    /// the file again, and no amount is lost that is not a total's.
    #[test]
    fn nothing_is_ever_lost() {
        let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        const CELLS: [&str; 16] = [
            "",
            "",
            "",
            "S1",
            "Total",
            "Grand total:",
            "Cebu",
            "5",
            "12.50",
            "(3)",
            "2026-12-01",
            "\"a,b\"",
            "\"two\nlines\"",
            "\"say \"\"hi\"\"\"",
            "note:",
            "₱1,000",
        ];
        for _ in 0..3_000 {
            let mut text = String::new();
            for _ in 0..next(14) {
                let cells: Vec<&str> = (0..1 + next(5)).map(|_| CELLS[next(16) as usize]).collect();
                text += &cells.join(",");
                text += ["\n", "\r\n"][next(2) as usize];
            }
            let Ok((kept, left_out)) = read(text.as_bytes(), 1, Ask::Find) else {
                continue;
            };
            assert_eq!(restore(&kept, &left_out).unwrap(), text.as_bytes(), "{text:?}");
            for line in left_out.lines.iter().filter(|l| l.why == Why::Note) {
                let cells = left_out.cells(line);
                assert!(!cells.iter().any(|c| is_money(c)), "{text:?}: {cells:?}");
            }
        }
    }
}
