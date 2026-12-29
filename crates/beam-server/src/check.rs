//! Checking two lists against each other in the browser: an invoice against
//! agreed prices, what arrived against what was ordered, a count against the
//! system.
//!
//! The page does what people do by hand with VLOOKUP and a calculator, and
//! shows its working: which items differ, and how those differences add up
//! to the difference between the two totals. Deciding what each one means
//! stays with the person; what they decide, and why, is kept and shown the
//! next time, to everyone who may see both lists. A check is described by its address, so it can be
//! saved and opened again on newer data; every step reads the datasets the
//! person may see at that moment.

use crate::app::AppState;
use crate::auth::Signed;
use crate::catalog;
use crate::chart::format_number;
use crate::export::{self, About, Kind, EXPORT_LIMIT};
use crate::feed::{self, QueryFailure};
use crate::jobs::{self, Job, JOBS};
use crate::web::{check_csrf, layout, message_page, notice, page, redirect, require_signed_in};
use axum::extract::{Form, Path, Query, State};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::Response;
use beam_accounts::{Account, AccountError, Checked, Decision, SavedView, Standing, Verdict};
use beam_accounts::{MAX_REASON_CHARS, MAX_VIEW_NAME_CHARS};
use beam_odata::{
    plan_check, Allowance, Check, Claim, Decided, EdmType, EntitySet, Limit, Outcome, Property, Side, Which,
};
use beam_odata::{ALIKE_WIDTH, CLAIMS, DEADLINES, ITEM_WIDTH, SOON, TOTALS};
use maud::{html, Markup};
use serde::Deserialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

type App = State<Arc<AppState>>;
type Choices = HashMap<String, String>;

/// Items listed on the page; a download holds them all.
const LISTED: u64 = 100;
/// Pairs of items listed as probably the same.
const PAIRS: u64 = 12;
/// Saved checks are kept with saved views, under this in place of a
/// dataset's name. No dataset can have it.
const SAVED_UNDER: &str = "";

/// Earlier decisions shown for one item, and reasons offered again.
const EARLIER: usize = 5;
const REASONS: usize = 10;
/// Longest time limit, in days.
const MAX_DAYS: u32 = 999;
/// Longest item a decision can be kept about, in bytes.
const MAX_KEY: usize = 500;

/// What `show` in the address asks for.
fn which(code: &str) -> Option<Which> {
    match code {
        "soon" => Some(Which::Soon),
        "accepted" => Some(Which::Accepted),
        "disputed" => Some(Which::Disputed),
        code => Outcome::parse(code).map(Which::With),
    }
}

fn code(which: Which) -> &'static str {
    match which {
        Which::Soon => "soon",
        Which::Accepted => "accepted",
        Which::Disputed => "disputed",
        Which::With(outcome) => outcome.code(),
        Which::Open | Which::Problems => "",
    }
}

fn past(verdict: Verdict) -> &'static str {
    match verdict {
        Verdict::Accept => "Accepted",
        Verdict::Dispute => "Disputed",
        Verdict::Ask => "Asked",
    }
}

/// A check fully chosen, with names as the datasets spell them.
struct Chosen {
    first: EntitySet,
    second: EntitySet,
    items: (String, String),
    /// A second column that names the item together with the first.
    also: Option<(String, String)>,
    amounts: Option<(String, String)>,
    /// As typed: `5` or `2%`.
    allow: String,
    allowance: Allowance,
    /// The date in the second list that a time limit counts from, and days.
    limit: Option<(String, u32)>,
}

/// How far the choices have come.
enum Step {
    Start,
    Lists(EntitySet, EntitySet),
    Ready(Box<Chosen>),
}

fn chosen<'a>(choices: &'a Choices, key: &str) -> &'a str {
    choices.get(key).map_or("", |v| v.trim())
}

pub(crate) fn number(text: &str) -> Option<f64> {
    let value: f64 = text.trim().replace(',', "").parse().ok()?;
    value.is_finite().then_some(value)
}

/// `5` or `2%`; empty is none.
fn allowance(text: &str) -> Option<Allowance> {
    let size = |text: &str| number(text).filter(|value| *value >= 0.0);
    match text.strip_suffix('%') {
        _ if text.is_empty() => Some(Allowance::Amount(0.0)),
        Some(share) => Some(Allowance::Share(size(share)? / 100.0)),
        None => Some(Allowance::Amount(size(text)?)),
    }
}

pub(crate) fn is_number(edm: EdmType) -> bool {
    matches!(
        edm,
        EdmType::Int32 | EdmType::Int64 | EdmType::Double | EdmType::Decimal { .. }
    )
}

fn is_date(edm: EdmType) -> bool {
    matches!(edm, EdmType::Date | EdmType::DateTimeOffset)
}

/// Today in UTC, like every other date shown.
fn today() -> String {
    export::made_at().chars().take(10).collect()
}

/// How far the choices get, and what is wrong with them if they stop short.
fn read(state: &AppState, account: &Account, choices: &Choices) -> (Step, Option<&'static str>) {
    let (first, second) = (chosen(choices, "first"), chosen(choices, "second"));
    if first.is_empty() && second.is_empty() {
        return (Step::Start, None);
    }
    let find = |name: &str| catalog::find(state, account, name).map(|entry| entry.set);
    let (Some(first), Some(second)) = (find(first), find(second)) else {
        return (Step::Start, Some("Choose two datasets from the lists."));
    };
    if first.name == second.name {
        return (Step::Start, Some("Choose two different datasets."));
    }
    let names = ["first_item", "second_item", "first_amount", "second_amount"].map(|key| chosen(choices, key));
    if names.iter().all(|name| name.is_empty()) {
        return (Step::Lists(first, second), None);
    }
    let column = |set: &EntitySet, name: &str| set.property(name).map(|p| (p.name.clone(), p.edm));
    let (Some(first_item), Some(second_item)) = (column(&first, names[0]), column(&second, names[1])) else {
        let why = "Choose the column that names the item in each list.";
        return (Step::Lists(first, second), Some(why));
    };
    let amounts = match (names[2], names[3]) {
        ("", "") => None,
        (a, b) => match (column(&first, a), column(&second, b)) {
            (Some(a), Some(b)) if is_number(a.1) && is_number(b.1) => Some((a.0, b.0)),
            _ => {
                let why = "Choose the amount to compare in both lists, or in neither.";
                return (Step::Lists(first, second), Some(why));
            }
        },
    };
    let allow = chosen(choices, "allow").to_string();
    let Some(allowance) = allowance(&allow) else {
        let why = "The difference to allow is a number such as 5, or a share such as 2%.";
        return (Step::Lists(first, second), Some(why));
    };
    let limit = match (chosen(choices, "dated"), chosen(choices, "within")) {
        ("", "") => None,
        (dated, within) => {
            let days = within.parse().ok().filter(|days| (1..=MAX_DAYS).contains(days));
            match (column(&second, dated).filter(|c| is_date(c.1)), days) {
                (Some(dated), Some(days)) => Some((dated.0, days)),
                _ => {
                    let why = "For a time limit, choose the date it counts from and how many days, up to 999. Or leave both out.";
                    return (Step::Lists(first, second), Some(why));
                }
            }
        }
    };
    let also = match (chosen(choices, "first_also"), chosen(choices, "second_also")) {
        ("", "") => None,
        (a, b) => match (column(&first, a), column(&second, b)) {
            (Some(a), Some(b)) if a.0 != first_item.0 && b.0 != second_item.0 => Some((a.0, b.0)),
            _ => {
                let why = "To match a second column too, choose another one in both lists. Or leave both out.";
                return (Step::Lists(first, second), Some(why));
            }
        },
    };
    let check = Chosen {
        limit,
        also,
        first,
        second,
        items: (first_item.0, second_item.0),
        amounts,
        allow,
        allowance,
    };
    (Step::Ready(Box::new(check)), None)
}

impl Chosen {
    fn plan(&self, history: &History) -> Option<Check> {
        let side = |set, item, also, amount| Side {
            set,
            item,
            also,
            amount,
        };
        let both = |pair: &'_ Option<(String, String)>| pair.clone().unzip();
        let ((a, b), (also_a, also_b)) = (both(&self.amounts), both(&self.also));
        plan_check(
            side(&self.first, &self.items.0, also_a.as_deref(), a.as_deref()),
            side(&self.second, &self.items.1, also_b.as_deref(), b.as_deref()),
            self.allowance,
            self.limit.as_ref().map(|(column, days)| Limit {
                column,
                days: *days,
                today: today(),
            }),
            &history.standing(),
        )
        .ok()
    }

    /// The columns compared: what a decision is about, besides the item.
    fn basis(&self) -> String {
        let (a, b) = self.amounts.clone().unwrap_or_default();
        form_urlencoded::Serializer::new(String::new())
            .extend_pairs([&self.items.0, &self.items.1, &a, &b].map(|name| ("c", name)))
            .extend_pairs(self.also.iter().flat_map(|(a, b)| [("c", a), ("c", b)]))
            .finish()
    }

    fn checked<'a>(&'a self, basis: &'a str) -> Checked<'a> {
        Checked {
            first: &self.first.name,
            second: &self.second.name,
            basis,
        }
    }

    /// How an item stood, in words: `70 in agreed, 82.5 in billed`.
    fn stood(&self, on: &Standing) -> String {
        let (a, b) = (&self.first.name, &self.second.name);
        match on.amounts {
            [Some(x), Some(y)] => format!("{} in {a}, {} in {b}", format_number(x), format_number(y)),
            [Some(x), None] => format!("{} in {a}, none in {b}", format_number(x)),
            [None, Some(y)] => format!("none in {a}, {} in {b}", format_number(y)),
            [None, None] => Outcome::parse(&on.outcome).map_or(String::new(), |o| self.words(o).to_lowercase()),
        }
    }

    /// The check as an address, always written the same way.
    fn settings(&self) -> String {
        let (a, b) = self.amounts.clone().unwrap_or_default();
        let (dated, within) = match &self.limit {
            Some((dated, days)) => (dated.clone(), days.to_string()),
            None => Default::default(),
        };
        let (also_a, also_b) = self.also.clone().unwrap_or_default();
        let mut out = form_urlencoded::Serializer::new(String::new());
        for (key, value) in [
            ("first", &self.first.name),
            ("second", &self.second.name),
            ("first_item", &self.items.0),
            ("second_item", &self.items.1),
            ("first_also", &also_a),
            ("second_also", &also_b),
            ("first_amount", &a),
            ("second_amount", &b),
            ("allow", &self.allow),
            ("dated", &dated),
            ("within", &within),
        ] {
            if !value.is_empty() {
                out.append_pair(key, value);
            }
        }
        out.finish()
    }

    fn words(&self, outcome: Outcome) -> String {
        match outcome {
            Outcome::Different => "Different".into(),
            Outcome::OnlyFirst => format!("Only in {}", self.first.name),
            Outcome::OnlySecond => format!("Only in {}", self.second.name),
            Outcome::Agree => "Agree".into(),
        }
    }

    /// `order with po_no and part with part`.
    fn matching(&self) -> String {
        let mut text = format!("{} with {}", self.items.0, self.items.1);
        if let Some((a, b)) = &self.also {
            text.push_str(&format!(" and {a} with {b}"));
        }
        text
    }

    /// What was compared, for whoever reads a copy of the result.
    fn described(&self) -> String {
        let (a, b) = (&self.first.name, &self.second.name);
        let mut text = format!("{a} checked against {b}, matching {}", self.matching());
        if let Some((x, y)) = &self.amounts {
            text.push_str(&format!(" and comparing {x} with {y}"));
            if !self.allow.is_empty() {
                text.push_str(&format!(", allowing a difference of {}", self.allow));
            }
        }
        text
    }
}

/// Every decision on a check, the newest first.
struct History(Vec<Decision>);

impl History {
    fn of(state: &AppState, check: &Chosen) -> Result<Self, AccountError> {
        Ok(Self(state.accounts.decisions(check.checked(&check.basis()))?))
    }

    /// The last word on each item, where it was a decision and not a question.
    fn standing(&self) -> Vec<Decided> {
        let mut seen = HashSet::new();
        self.0
            .iter()
            .filter(|d| seen.insert(&d.on.item) && d.verdict != Verdict::Ask)
            .filter_map(|d| {
                Some(Decided {
                    key: d.on.item.clone(),
                    outcome: Outcome::parse(&d.on.outcome)?,
                    amounts: d.on.amounts,
                    disputed: d.verdict == Verdict::Dispute,
                })
            })
            .collect()
    }

    /// The first time each item was disputed: how it stood before anyone
    /// corrected anything, and since when.
    fn claims(&self) -> Vec<Claim> {
        let mut seen = HashSet::new();
        self.0
            .iter()
            .rev()
            .filter(|d| d.verdict == Verdict::Dispute && seen.insert(&d.on.item))
            .map(|d| Claim {
                key: d.on.item.clone(),
                amounts: d.on.amounts,
                at: d.at.clone(),
            })
            .collect()
    }

    /// By item, the newest first.
    fn by_item(&self) -> HashMap<&str, Vec<&Decision>> {
        let mut out: HashMap<&str, Vec<&Decision>> = HashMap::new();
        for decision in &self.0 {
            out.entry(&decision.on.item).or_default().push(decision);
        }
        out
    }

    /// Reasons given lately, to give again in the same words.
    fn reasons(&self) -> Vec<&str> {
        let mut seen = HashSet::new();
        let reasons = self.0.iter().map(|d| d.reason.as_str());
        reasons.filter(|reason| seen.insert(*reason)).take(REASONS).collect()
    }
}

struct Item {
    name: Option<String>,
    outcome: Outcome,
    rows: [f64; 2],
    amounts: [Option<f64>; 2],
    difference: f64,
    /// How each list writes it, or one of the ways when it uses several, and
    /// the same for the second column.
    raw: [Option<String>; 2],
    also: [Option<String>; 2],
    /// What it is matched by; none for rows without an item.
    key: Option<String>,
    /// A decision about it was made on these same figures.
    stands: bool,
    /// The last day to dispute it, and whether that has passed.
    due: Option<String>,
    late: bool,
}

impl Item {
    /// The item and the figures shown, sent back with a decision so that it
    /// is never recorded against figures the person did not see.
    fn token(&self) -> Option<String> {
        let key = self.key.as_ref().filter(|key| key.len() <= MAX_KEY)?;
        let [a, b] = self.amounts.map(|v| v.map_or(String::new(), |v| format!("{v:.9e}")));
        Some(format!("{} {a} {b} {key}", self.outcome.code()))
    }
}

fn item(row: Vec<Value>) -> Option<Item> {
    let text = |i: usize| row[i].as_str().map(str::to_string);
    let number = |i: usize| row[i].as_f64();
    Some(Item {
        name: text(0),
        outcome: Outcome::parse(row[1].as_str()?)?,
        rows: [number(2)?, number(3)?],
        amounts: [number(4), number(5)],
        difference: number(6)?,
        raw: [text(7), text(8)],
        also: [text(13), text(14)],
        key: text(9),
        stands: row[10].is_string(),
        due: text(11),
        late: row[12].as_bool().unwrap_or(false),
    })
}

struct Found {
    deadlines: Option<Deadlines>,
    totals: [f64; TOTALS],
    disputes: Option<Disputes>,
    items: Vec<Item>,
    alike: Vec<(String, String)>,
}

fn failed(failure: QueryFailure) -> &'static str {
    match failure {
        QueryFailure::TimedOut => feed::TOO_LONG,
        _ => "The lists could not be compared just now. Try again in a moment.",
    }
}

async fn items(state: &Arc<AppState>, plan: &Check, which: Which, limit: u64) -> Result<Vec<Item>, QueryFailure> {
    let rows = feed::run(state, plan.items(which, limit), &plan.params, ITEM_WIDTH).await?;
    Ok(rows.into_iter().filter_map(item).collect())
}

/// What someone expects of a check before seeing its result. It is only in
/// the address, and never kept.
struct Guess {
    /// Items that will not agree.
    problems: f64,
    second_total: Option<f64>,
    /// What most of those items will be.
    most: Outcome,
}

/// `None` when the person did not ask to guess first; an error, empty before
/// the first try, when there is no full guess yet.
fn guess(check: &Chosen, choices: &Choices) -> Option<Result<Guess, &'static str>> {
    if chosen(choices, "practice").is_empty() {
        return None;
    }
    let [problems, total, most] = ["expect_items", "expect_total", "expect_most"].map(|key| chosen(choices, key));
    if [problems, total, most].iter().all(|text| text.is_empty()) {
        return Some(Err(""));
    }
    let amounts = check.amounts.is_some();
    let Some(problems) = number(problems).filter(|n| *n >= 0.0 && n.fract() == 0.0) else {
        return Some(Err("Say how many items will not agree, as a whole number."));
    };
    let second_total = number(total);
    if amounts && second_total.is_none() {
        return Some(Err("Say what the second total will be, as a number."));
    }
    let possible = |o: &Outcome| *o != Outcome::Agree && (amounts || *o != Outcome::Different);
    let Some(most) = Outcome::parse(most).filter(possible) else {
        return Some(Err("Choose what most of them will be."));
    };
    Some(Ok(Guess {
        problems,
        second_total: second_total.filter(|_| amounts),
        most,
    }))
}

async fn totals(state: &Arc<AppState>, plan: &Check) -> Result<[f64; TOTALS], QueryFailure> {
    let rows = feed::run(state, plan.totals(), &plan.params, TOTALS).await?;
    let mut totals = [0.0; TOTALS];
    for (slot, value) in totals.iter_mut().zip(rows.first().ok_or(QueryFailure::Internal)?) {
        *slot = value.as_f64().ok_or(QueryFailure::Rejected)?;
    }
    Ok(totals)
}

/// The time limits of a check that has them.
#[derive(Debug, Clone, PartialEq)]
pub struct Deadlines {
    /// The next day an open item can last be disputed.
    pub next: Option<String>,
    /// Open items whose limit ends within a week, and ones past it.
    pub soon: f64,
    pub late: f64,
    /// The next such day of an item already disputed.
    pub send_by: Option<String>,
}

impl Deadlines {
    /// What presses, in words; empty when nothing does.
    pub fn words(&self) -> String {
        let count = |n: f64| {
            if n == 1.0 {
                "1 item".into()
            } else {
                format!("{} items", format_number(n))
            }
        };
        let mut parts = Vec::new();
        if let Some(next) = self.next.as_ref().filter(|_| self.soon > 0.0) {
            parts.push(if self.soon == 1.0 {
                format!("1 item can only be disputed until {next}.")
            } else {
                format!(
                    "{} can only be disputed for a few more days, the first until {next}.",
                    count(self.soon)
                )
            });
        }
        if self.late > 0.0 {
            let is = if self.late == 1.0 { "is" } else { "are" };
            parts.push(format!("{} {is} past the limit.", count(self.late)));
        }
        parts.join(" ")
    }
}

async fn deadlines(state: &Arc<AppState>, check: &Chosen, plan: &Check) -> Result<Option<Deadlines>, QueryFailure> {
    if check.limit.is_none() {
        return Ok(None);
    }
    let rows = feed::run(state, plan.deadlines(), &plan.params, DEADLINES).await?;
    let row = rows.first().ok_or(QueryFailure::Internal)?;
    let number = |i: usize| row[i].as_f64().ok_or(QueryFailure::Rejected);
    let day = |i: usize| row[i].as_str().map(str::to_string);
    Ok(Some(Deadlines {
        next: day(0),
        soon: number(1)?,
        late: number(2)?,
        send_by: day(3),
    }))
}

/// What came of everything ever disputed on a check.
#[derive(Debug, Clone, PartialEq)]
pub struct Disputes {
    pub agree: f64,
    /// How much smaller the differences are than when first disputed.
    pub corrected: f64,
    pub waiting: f64,
    pub waiting_size: f64,
    /// The day the longest waiting was disputed.
    pub since: Option<String>,
    /// Open again: on other figures than were disputed, or asked about.
    again: f64,
    /// In neither list any more: settled or not, the lists cannot say.
    gone: f64,
    gone_size: f64,
}

/// `None` when nothing was ever disputed.
async fn disputes(state: &Arc<AppState>, plan: &Check, history: &History) -> Result<Option<Disputes>, QueryFailure> {
    let claims = history.claims();
    if claims.is_empty() {
        return Ok(None);
    }
    let (sql, params) = plan.claims(&claims);
    let rows = feed::run(state, sql, &params, CLAIMS).await?;
    let row = rows.first().ok_or(QueryFailure::Internal)?;
    let number = |i: usize| row[i].as_f64().ok_or(QueryFailure::Rejected);
    Ok(Some(Disputes {
        agree: number(0)?,
        corrected: number(1)?,
        waiting: number(2)?,
        waiting_size: number(3)?,
        since: row[4].as_str().map(|at| at.get(..10).unwrap_or(at).to_string()),
        again: number(5)?,
        gone: number(6)?,
        gone_size: number(7)?,
    }))
}

/// Where a check stands, in a few figures.
#[derive(Debug, Clone, PartialEq)]
pub struct Tally {
    /// Items that do not agree, and those of them not decided yet.
    pub problems: f64,
    pub open: f64,
    /// The sizes of the open differences added up, whichever way they go.
    pub open_size: f64,
    /// The same for all of them.
    all_size: f64,
    /// Above zero when the second list is the heavier one.
    side: f64,
    /// Open items that are only rows naming no item. Nobody can decide on
    /// those; the list has to be corrected.
    nameless: f64,
    pub disputes: Option<Disputes>,
    pub deadlines: Option<Deadlines>,
}

impl Tally {
    fn new(totals: &[f64; TOTALS], disputes: Option<Disputes>) -> Self {
        let [different, only_first, only_second, .., open_sum, open_size, all_size, accepted, disputed, _] = *totals;
        let problems = different + only_first + only_second;
        Self {
            problems,
            open: problems - accepted - disputed,
            open_size,
            all_size,
            side: if all_size > 0.0 {
                open_sum
            } else {
                only_second - only_first
            },
            nameless: f64::from(totals[12] > 0.0) + f64::from(totals[13] > 0.0),
            disputes,
            deadlines: None,
        }
    }

    /// Whether what is left can only be put right in the lists themselves.
    pub fn only_nameless(&self) -> bool {
        self.open > 0.0 && self.open == self.nameless
    }

    /// From -1 to 1: how much is undecided, towards the heavier list.
    pub fn lean(&self) -> f64 {
        if self.open <= 0.0 {
            return 0.0;
        }
        let share = if self.all_size > 0.0 {
            self.open_size / self.all_size
        } else {
            self.open / self.problems
        };
        // Never quite level while something is open.
        share.clamp(0.15, 1.0) * if self.side < 0.0 { -1.0 } else { 1.0 }
    }
}

/// A saved check and where it stands: `Ok(None)` when that is not worked
/// out yet, an error when the check no longer works.
pub struct Saved {
    pub view: SavedView,
    /// `billed against agreed`.
    pub lists: String,
    pub tally: Result<Option<Tally>, &'static str>,
}

/// How long the home page waits for checks to be worked out. They carry on
/// after that, and are there the next time.
const HOME_WAITS: std::time::Duration = std::time::Duration::from_millis(1500);

/// The account's saved checks. Figures are kept until a dataset changes or
/// another decision is made, and worked out one check at a time.
pub async fn saved_checks(state: &Arc<AppState>, account: &Account) -> Vec<Saved> {
    let views = state.accounts.views(account.id, SAVED_UNDER).unwrap_or_default();
    let mut checks = Vec::new();
    for view in views {
        let choices: Choices = form_urlencoded::parse(view.settings.as_bytes()).into_owned().collect();
        let check = match read(state, account, &choices) {
            (Step::Ready(check), _) => Some(check),
            _ => None,
        };
        // Decisions are only ever added, or deleted with their dataset, which
        // changes the engine generation: their number names one state of them.
        let ready = check.and_then(|check| {
            let made = state.accounts.decisions_made(check.checked(&check.basis())).ok()?;
            // A limit comes nearer by the day.
            let day = check.limit.as_ref().map_or(String::new(), |_| today());
            Some((format!("{made} {day} {}", check.settings()), Arc::new(check)))
        });
        checks.push((view, ready));
    }
    let missing: Vec<_> = checks
        .iter()
        .filter_map(|(_, ready)| ready.clone())
        .filter(|(key, _)| state.remembered_tally(key).is_none())
        .collect();
    if !missing.is_empty() {
        if let Some(turn) = state.count_for(account.id) {
            let worker = state.clone();
            let work = tokio::spawn(async move {
                for (key, check) in missing {
                    let generation = worker.engine.generation();
                    let Ok(history) = History::of(&worker, &check) else {
                        continue;
                    };
                    let Some(plan) = check.plan(&history) else {
                        continue;
                    };
                    let Ok(totals) = totals(&worker, &plan).await else {
                        continue;
                    };
                    let Ok(disputes) = disputes(&worker, &plan, &history).await else {
                        continue;
                    };
                    if let Ok(deadlines) = deadlines(&worker, &check, &plan).await {
                        let tally = Tally::new(&totals, disputes);
                        worker.remember_tally(key, generation, Tally { deadlines, ..tally });
                    }
                }
                drop(turn);
            });
            let _ = tokio::time::timeout(HOME_WAITS, work).await;
        }
    }
    checks
        .into_iter()
        .map(|(view, ready)| match ready {
            Some((key, check)) => Saved {
                view,
                lists: format!("{} against {}", check.second.name, check.first.name),
                tally: Ok(state.remembered_tally(&key)),
            },
            None => Saved {
                view,
                lists: String::new(),
                tally: Err("This check no longer works. A list or a column may be gone."),
            },
        })
        .collect()
}

async fn answer(
    state: &Arc<AppState>,
    check: &Chosen,
    plan: &Check,
    history: &History,
    which: Which,
) -> Result<Found, QueryFailure> {
    let totals = totals(state, plan).await?;
    let alike = if totals[1] > 0.0 && totals[2] > 0.0 {
        feed::run(state, plan.alike(PAIRS), &plan.params, ALIKE_WIDTH)
            .await?
            .iter()
            .filter_map(|row| Some((row[0].as_str()?.to_string(), row[1].as_str()?.to_string())))
            .collect()
    } else {
        Vec::new()
    };
    Ok(Found {
        totals,
        disputes: disputes(state, plan, history).await?,
        deadlines: deadlines(state, check, plan).await?,
        items: items(state, plan, which, LISTED).await?,
        alike,
    })
}

/// A difference with its sign, or a dash for none.
pub fn signed_number(value: f64) -> String {
    match format_number(value) {
        zero if zero == "0" => "–".into(),
        text if text.starts_with('-') => text.replacen('-', "−", 1),
        text => format!("+{text}"),
    }
}

/// The rows of an item in one list, when they can be asked for exactly.
fn rows_of(set: &EntitySet, item: &Item, side: usize, columns: [&str; 2]) -> Option<String> {
    let mut link = form_urlencoded::Serializer::new(String::new());
    let mut only = |keys: [&str; 3], column: &str, value: Option<&str>| {
        // A time is written another way in an address than in a list.
        set.property(column).filter(|p| p.edm != EdmType::DateTimeOffset)?;
        let op = if value.is_some() { "same" } else { "empty" };
        let value = value.unwrap_or("");
        // Nothing typed is no condition at all, and would show every row.
        (op == "empty" || !value.trim().is_empty()).then(|| {
            link.append_pair(keys[0], column)
                .append_pair(keys[1], op)
                .append_pair(keys[2], value);
        })
    };
    only(["column", "op", "value"], columns[0], Some(item.raw[side].as_deref()?))?;
    if !columns[1].is_empty() {
        only(
            ["and_column", "and_op", "and_value"],
            columns[1],
            item.also[side].as_deref(),
        )?;
    }
    Some(format!("/datasets/{}?{}", set.name, link.finish()))
}

fn result(check: &Chosen, found: &Found) -> Markup {
    let [different, only_first, only_second, agree, total_first, gone, added, moved, allowed, total_second, many_first, many_second, blank_first, blank_second, ..] =
        found.totals;
    let (first, second) = (&check.first.name, &check.second.name);
    let problems = different + only_first + only_second;
    let amounts = check.amounts.is_some();
    html! {
        section #result {
            h2.section { "Result" }
            @let tally = Tally::new(&found.totals, None);
            @if problems > 0.0 {
                div.balance {
                    (crate::today::beam(Some(tally.lean())))
                    div {
                        @if tally.open > 0.0 {
                            p.big { strong { (format_number(tally.open)) } " to look into" }
                            @if tally.open_size > 0.0 { p { "Differences of " strong { (format_number(tally.open_size)) } " are still to be decided." } }
                        } @else {
                            p.big { "Level: every difference is decided" }
                        }
                        (crate::today::progress(&tally))
                        @if let Some(limits) = found.deadlines.as_ref().filter(|d| !d.words().is_empty()) {
                            p.due { (limits.words()) @if limits.soon > 0.0 { " " a href={ "/check?" (check.settings()) "&show=soon#items" } { "Show what is urgent" } } }
                        }
                        @if tally.only_nameless() { p.hint { "What is left are rows that name no item. Correct them in the list, then update its data." } }
                        @else if tally.open > 0.0 { p.hint { "The beam levels as you decide what to accept and what to dispute. " a href="#items" { "Start with the largest" } } }
                    }
                }
            }
            div.stats {
                div.good[agree > 0.0] { strong { (format_number(agree)) } span { "agree" } }
                @if amounts { div.warn[different > 0.0] { strong { (format_number(different)) } span { "different" } } }
                div.warn[only_first > 0.0] { strong { (format_number(only_first)) } span { "only in " (first) } }
                div.warn[only_second > 0.0] { strong { (format_number(only_second)) } span { "only in " (second) } }
            }
            @if problems == 0.0 {
                p.notice.ok role="status" { "The two lists agree on every item." }
            } @else if agree + different == 0.0 {
                div.finding { p { "No item is in both lists. Check that " strong { (check.items.0) } " and " strong { (check.items.1) } " name the same thing." } }
            }
            @if !found.alike.is_empty() {
                div.finding {
                    p { strong { "Probably the same, written differently." } " They count as missing until the spelling is corrected in one of the lists:" }
                    ul.plain { @for (a, b) in &found.alike { li { (a) " in " (first) ", " (b) " in " (second) } } }
                }
            }
            @if amounts && many_first > 0.0 && many_second > 0.0 && check.also.is_none() {
                p.notice { "Some items are on several rows, and their amounts were added up. If those rows are different things, such as the parts on one order, a missing one can hide behind an extra one. Match a second column too, under Change this check." }
            }
            @for (name, many, blank, column) in [(first, many_first, blank_first, &check.items.0), (second, many_second, blank_second, &check.items.1)] {
                @if many > 0.0 && amounts { p.hint { (format_number(many)) @if many == 1.0 { " item is" } @else { " items are" } " on several rows of " (name) "; the amounts were added up." } }
                @if blank > 0.0 { p.hint { (format_number(blank)) @if blank == 1.0 { " row" } @else { " rows" } " of " (name) @if blank == 1.0 { " has" } @else { " have" } " nothing in " (column) " and cannot be matched." } }
            }
        }
        @if amounts && problems > 0.0 {
            @let steps = [
                (format!("Only in {first}"), -gone, gone != 0.0),
                (format!("Only in {second}"), added, added != 0.0),
                ("Different amounts".into(), moved, different > 0.0),
                ("Small differences you allow".into(), allowed, format_number(allowed) != "0"),
            ];
            @let largest = steps.iter().map(|(_, by, _)| by.abs()).fold(0.0, f64::max);
            section {
                h2.section { "Why the totals differ" }
                div.tablewrap tabindex="0" role="region" aria-label="Why the totals differ" {
                    table.bridge {
                        tbody {
                            tr { th scope="row" { "Total of " (first) } td {} td.num { (format_number(total_first)) } }
                            @for (what, by, shown) in &steps { @if *shown {
                                tr { th scope="row" { (what) } td { (step_bar(*by, largest)) } td.num { (signed_number(*by)) } }
                            } }
                            tr { th scope="row" { "Total of " (second) } td {} td.num { strong { (format_number(total_second)) } } }
                        }
                    }
                }
            }
        }
    }
}

/// One step between the totals, to the left when it lowers the second.
/// Only the steps share a scale: beside whole totals they would vanish.
fn step_bar(by: f64, largest: f64) -> Markup {
    let width = if largest > 0.0 {
        (by.abs() / largest * 100.0).max(1.0)
    } else {
        0.0
    };
    let x = if by < 0.0 { 100.0 - width } else { 100.0 };
    html! {
        svg.step.down[by < 0.0] viewBox="0 0 200 14" preserveAspectRatio="none" aria-hidden="true" focusable="false" {
            rect x=(format!("{x:.1}")) y="1" width=(format!("{width:.1}")) height="12" {}
            path d="M100 0v14" {}
        }
    }
}

/// What an item that does not agree is, where nothing around it says so.
fn kind(check: &Chosen, outcome: Outcome) -> String {
    match outcome {
        Outcome::Different => "Different amounts".into(),
        other => check.words(other),
    }
}

/// Asks what the person expects, showing only the first list.
fn guess_form(check: &Chosen, totals: &[f64; TOTALS], choices: &Choices) -> Markup {
    let [different, only_first, _, agree, total_first, ..] = *totals;
    let (first, second) = (&check.first.name, &check.second.name);
    let settings = check.settings();
    let amounts = check.amounts.is_some();
    let most = chosen(choices, "expect_most");
    html! {
        form.panel.narrow method="get" action="/check#expected" {
            h2 { "What do you expect?" }
            p { strong { (first) } " has " (format_number(different + only_first + agree)) " items" @if amounts { ", " (format_number(total_first)) " in total" } ". Before you see how " strong { (second) } " compares, say what you think." }
            @for (key, value) in form_urlencoded::parse(settings.as_bytes()) { input type="hidden" name=(key) value=(value); }
            input type="hidden" name="practice" value="guess";
            label for="expect_items" { "How many items will not agree?" }
            input #expect_items name="expect_items" value=(chosen(choices, "expect_items")) required inputmode="numeric" maxlength="20" autocomplete="off";
            @if amounts {
                label for="expect_total" { "What will the total of " (second) " be?" }
                input #expect_total name="expect_total" value=(chosen(choices, "expect_total")) required inputmode="text" maxlength="30" autocomplete="off";
            }
            fieldset {
                legend { "What will most of them be?" }
                @for outcome in [Outcome::Different, Outcome::OnlyFirst, Outcome::OnlySecond] {
                    @if amounts || outcome != Outcome::Different {
                        label.choice { input type="radio" name="expect_most" value=(outcome.code()) required checked[most == outcome.code()]; span { (kind(check, outcome)) } }
                    }
                }
            }
            div.actions {
                button type="submit" { "Show the result" }
                a.button.quiet href={ "/check?" (settings) "#result" } { "Skip" }
            }
            p.hint { "A rough guess is enough. Only you see it, and it is not kept." }
        }
    }
}

/// The guess beside what the lists say.
fn compared(check: &Chosen, totals: &[f64; TOTALS], guess: &Guess) -> Markup {
    let [different, only_first, only_second, ..] = *totals;
    let total_second = totals[9];
    let kinds = [
        (Outcome::Different, different),
        (Outcome::OnlyFirst, only_first),
        (Outcome::OnlySecond, only_second),
    ];
    let largest = different.max(only_first).max(only_second);
    let most: Vec<String> = kinds
        .into_iter()
        .filter(|(_, n)| largest > 0.0 && *n == largest)
        .map(|(outcome, _)| kind(check, outcome))
        .collect();
    let most = if most.is_empty() {
        "None: all agree".into()
    } else {
        most.join(", ")
    };
    html! {
        section #expected {
            h2.section { "What you expected" }
            div.tablewrap tabindex="0" role="region" aria-label="What you expected" {
                table {
                    thead { tr { td {} th.num scope="col" { "You expected" } th.num scope="col" { "The lists say" } } }
                    tbody {
                        tr { th scope="row" { "Items that do not agree" } td.num { (format_number(guess.problems)) } td.num { strong { (format_number(different + only_first + only_second)) } } }
                        @if let Some(total) = guess.second_total { tr { th scope="row" { "Total of " (check.second.name) } td.num { (format_number(total)) } td.num { strong { (format_number(total_second)) } } } }
                        tr { th scope="row" { "Most of them" } td.num { (kind(check, guess.most)) } td.num { strong { (most) } } }
                    }
                }
            }
            p.hint { "Where the two are furthest apart, there is something to learn: about these lists, or about what you took for granted." }
        }
    }
}

/// What the person sent with a decision that could not be recorded, to be
/// put right without typing it again.
struct Entered {
    tokens: Vec<String>,
    verdict: String,
    reason: String,
    problem: String,
}

/// The items, what was decided about them, and the form to decide.
fn list(check: &Chosen, found: &Found, history: &History, view: &View, csrf: &str) -> Markup {
    let [different, only_first, only_second, agree, .., accepted, disputed, disputed_sum] = found.totals;
    let problems = different + only_first + only_second;
    let open = problems - accepted - disputed;
    let count = |which: Which| match which {
        Which::Open => open,
        Which::Soon => found.deadlines.as_ref().map_or(0.0, |d| d.soon),
        Which::Accepted => accepted,
        Which::Disputed => disputed,
        Which::Problems => problems,
        Which::With(Outcome::Different) => different,
        Which::With(Outcome::OnlyFirst) => only_first,
        Which::With(Outcome::OnlySecond) => only_second,
        Which::With(Outcome::Agree) => agree,
    };
    let words = |which: Which| match which {
        Which::Open => "To look into".to_string(),
        Which::Soon => format!("Limit within {SOON} days"),
        Which::Accepted => "Accepted".into(),
        Which::Disputed => "Disputed".into(),
        Which::Problems => "All that do not agree".into(),
        Which::With(outcome) => check.words(outcome),
    };
    let amounts = check.amounts.is_some();
    let settings = check.settings();
    let shown = view.shown;
    let here = format!("{settings}&show={}", code(shown));
    let earlier = history.by_item();
    let entered = view.entered;
    let ticked: HashSet<&str> = entered.map_or(HashSet::new(), |e| e.tokens.iter().map(|t| key_of(t)).collect());
    let can_decide = shown != Which::With(Outcome::Agree) && found.items.iter().any(|i| i.token().is_some());
    let table = html! {
        div.tablewrap.rows tabindex="0" role="region" aria-label="Items" {
            table.items {
                thead { tr {
                    th scope="col" { "Item" } th scope="col" { "Result" }
                    @if amounts {
                        th.num scope="col" { (check.first.name) } th.num scope="col" { (check.second.name) } th.num scope="col" { "Difference" }
                    } @else {
                        th.num scope="col" { "Rows in " (check.first.name) } th.num scope="col" { "Rows in " (check.second.name) }
                    }
                    @if check.limit.is_some() { th scope="col" { "Dispute by" } }
                    th scope="col" { "Decision" }
                } }
                tbody { @for item in &found.items { tr {
                    th scope="row" {
                        @let name = html! { @match &item.name { Some(name) => (crate::chart::shorten(name, 60)), None => span.muted { "empty" } } };
                        @match item.token().filter(|_| can_decide) {
                            Some(token) => label.choice {
                                input type="checkbox" name="item" value=(token) checked[view.all || ticked.contains(key_of(&token))];
                                span { (name) }
                            },
                            None => (name),
                        }
                    }
                    td data-label="Result" { (check.words(item.outcome)) }
                    @let (also_a, also_b) = check.also.as_ref().map_or(("", ""), |(a, b)| (a, b));
                    @for (i, (set, columns)) in [(&check.first, [check.items.0.as_str(), also_a]), (&check.second, [check.items.1.as_str(), also_b])].into_iter().enumerate() {
                        td.num data-label=(if amounts { set.name.clone() } else { format!("Rows in {}", set.name) }) { (cell(item, i, amounts, set, columns)) }
                    }
                    @if amounts { td.num data-label="Difference" { strong { (signed_number(item.difference)) } } }
                    @if check.limit.is_some() { td data-label="Dispute by" { @match &item.due {
                        _ if item.outcome == Outcome::Agree => {},
                        Some(due) => { (due) @if item.late { br; span.muted { "past the limit" } } },
                        None => span.muted { "no date" },
                    } } }
                    @if let Some(all) = item.key.as_deref().and_then(|key| earlier.get(key)) { td.decision data-label="Decision" { (decided(check, item, all)) } } @else { td.decision {} }
                } } }
            }
        }
    };
    html! {
        section #items {
            h2.section { "Items" }
            @if view.recorded { p.notice.ok role="status" { "Recorded. " @if open == 0.0 { "Every difference has a decision." } @else { (format_number(open)) " left to look into." } } }
            nav.saved-views aria-label="Which items to show" {
                @for which in [Which::Open, Which::Soon, Which::Accepted, Which::Disputed].into_iter().chain(Outcome::ALL.map(Which::With)) {
                    @if which == Which::Open || which == shown || count(which) > 0.0 {
                        a.quiet href={ "/check?" (settings) @if which != Which::Open { "&show=" (code(which)) } "#items" } aria-current=[(shown == which).then_some("true")] { (words(which)) " (" (format_number(count(which))) ")" }
                    }
                }
            }
            @if shown == Which::Disputed && amounts && disputed > 0.0 { p.hint { "The disputed differences come to " strong { (signed_number(disputed_sum)) } "." } }
            @if found.items.is_empty() {
                p.hint { "None." }
            } @else {
                @if count(shown) > LISTED as f64 {
                    p.hint { "The first " (LISTED) @if amounts { ", largest difference first" } ". The download has them all." }
                }
                @if can_decide {
                    form method="post" action="/check/decide" {
                        input type="hidden" name="csrf" value=(csrf);
                        input type="hidden" name="settings" value=(settings);
                        input type="hidden" name="show" value=(code(shown));
                        p.hint {
                            "Tick the items one decision covers, then " a href="#decide" { "decide below" } ". "
                            @if view.all { a href={ "/check?" (here) "#items" } { "Untick all" } }
                            @else { a href={ "/check?" (here) "&tick=all#items" } { "Tick all shown" } }
                        }
                        (table)
                        (decide_form(history, entered))
                    }
                } @else {
                    (table)
                }
            }
            div.actions.after {
                a.button.quiet href={ "/check/excel?" (here) } { "Download Excel" }
                a.button.quiet href={ "/check/csv?" (here) } { "Download CSV" }
            }
            p.hint {
                @if shown == Which::Open { "Downloads hold every item that does not agree" } @else { "Downloads hold the items under “" (words(shown)) "”" }
                ", with decisions, reasons and names. They are for your own side."
                @if amounts { " A difference is " (check.second.name) " less " (check.first.name) "." }
            }
            @if let Some(disputes) = &found.disputes { (came_of(check, disputes, found.deadlines.as_ref().and_then(|d| d.send_by.as_deref()))) }
        }
    }
}

/// What came of the disputes, and the file to send the other side.
fn came_of(check: &Chosen, disputes: &Disputes, send_by: Option<&str>) -> Markup {
    let amounts = check.amounts.is_some();
    let count = |n: f64| {
        if n == 1.0 {
            "1 item".into()
        } else {
            format!("{} items", format_number(n))
        }
    };
    html! {
        section.panel #disputes {
            h2 { "What came of the disputes" }
            dl.outcomes {
                @if disputes.waiting > 0.0 {
                    div { dt { "Waiting for a correction" } dd {
                        strong { (if amounts { format_number(disputes.waiting_size) } else { count(disputes.waiting) }) }
                        span { @if amounts { (count(disputes.waiting)) ". " } @if let Some(since) = &disputes.since { "The first since " (since) "." } }
                    } }
                }
                @if disputes.agree > 0.0 || disputes.corrected > 0.0 {
                    div.good { dt { "Corrected since" } dd {
                        strong { (if amounts { format_number(disputes.corrected) } else { count(disputes.agree) }) }
                        @if amounts { span { (count(disputes.agree)) " now agree" @if disputes.agree == 1.0 { "s" } "." } }
                    } }
                }
                @if disputes.again > 0.0 {
                    div { dt { "To look into again" } dd { strong { (count(disputes.again)) } span { "The figures changed, or someone asked about them." } } }
                }
                @if disputes.gone > 0.0 {
                    div { dt { "In neither list any more" } dd {
                        strong { (if amounts { format_number(disputes.gone_size) } else { count(disputes.gone) }) }
                        span { @if amounts { (count(disputes.gone)) ". " } "The lists cannot say whether it was settled." }
                    } }
                }
            }
            @if disputes.waiting > 0.0 {
                div.actions {
                    a.button.quiet href={ "/check/excel?" (check.settings()) "&show=disputed&send=yes" } { "Download for the other side" }
                }
                p.hint { "Only the disputed items, both amounts and your reasons. No names of people, and nothing else you decided. "
                    @if let Some(day) = send_by { "The other side has to have it by " strong { (day) } ", when the next limit ends." }
                    @else if check.limit.is_none() { "Many contracts limit how long you can dispute a bill. Set yours under Change this check." }
                }
            }
        }
    }
}

fn decide_form(history: &History, entered: Option<&Entered>) -> Markup {
    let verdict = entered.map_or("", |e| e.verdict.as_str());
    html! {
        div.decide #decide {
            @if let Some(entered) = entered { p.notice.error #decide-problem role="alert" { (entered.problem) } }
            fieldset {
                legend { "Decision" }
                @for (value, means) in [
                    (Verdict::Accept, "Accept: the difference is fine"),
                    (Verdict::Dispute, "Dispute: the other side has to correct it"),
                    (Verdict::Ask, "Ask: someone has to find out"),
                ] {
                    label.choice { input type="radio" name="verdict" value=(value.as_str()) required checked[verdict == value.as_str()]; span { (means) } }
                }
            }
            label for="reason" { "Why" }
            input #reason name="reason" list="reasons" required maxlength=(MAX_REASON_CHARS) autocomplete="off"
                value=(entered.map_or("", |e| e.reason.as_str())) autofocus[entered.is_some()]
                aria-describedby={ @if entered.is_some() { "decide-problem " } "reason-hint" };
            datalist #reasons { @for reason in history.reasons() { option value=(reason) {} } }
            p.hint #reason-hint { "Everyone who may see both lists sees the decision, the reason and your name, now and the next time the item comes up." }
            div.actions { button type="submit" { "Record decision" } }
        }
    }
}

/// What was decided about an item, the latest first.
fn decided(check: &Chosen, item: &Item, all: &[&Decision]) -> Markup {
    let who = |d: &Decision| {
        let day = d.at.get(..10).unwrap_or(&d.at);
        html! { span.muted.who { @if let Some(by) = &d.by { (by) ", " } (day) } }
    };
    let Some((latest, before)) = all.split_first() else {
        return html! {};
    };
    let stale = !item.stands && latest.verdict != Verdict::Ask;
    html! {
        strong { (past(latest.verdict)) @if stale { " before" } } ": " (latest.reason) " " (who(latest))
        @if stale { br; span.muted { "It was " (check.stood(&latest.on)) "." } }
        @if !before.is_empty() {
            details {
                summary { "Earlier (" (before.len()) ")" }
                ul.plain { @for d in before.iter().take(EARLIER) { li { (past(d.verdict)) ": " (d.reason) " " (who(d)) br; span.muted { (check.stood(&d.on)) } } } }
            }
        }
    }
}

/// The item a form's token is about.
fn key_of(token: &str) -> &str {
    token.splitn(4, ' ').nth(3).unwrap_or("")
}

/// One list's side of an item: the amount, or how many rows, leading to
/// those rows.
fn cell(item: &Item, side: usize, amounts: bool, set: &EntitySet, columns: [&str; 2]) -> Markup {
    let rows = item.rows[side];
    let text = match item.amounts[side] {
        _ if rows == 0.0 => return html! { span.muted { "–" } },
        Some(amount) => format_number(amount),
        None if amounts => "empty".into(),
        None => format_number(rows),
    };
    html! {
        @match rows_of(set, item, side, columns) {
            Some(rows) => a href=(rows) { (text) },
            None => (text),
        }
        @if amounts && rows > 1.0 { br; span.muted { "in " (format_number(rows)) " rows" } }
    }
}

fn select(id: &str, label: &str, options: &[&str], picked: &str, empty: &str, required: bool) -> Markup {
    html! {
        label for=(id) { (label) }
        select id=(id) name=(id) required[required] {
            option value="" { (empty) }
            @for option in options { option value=(option) selected[*option == picked] { (option) } }
        }
    }
}

/// The first column fit for the purpose with the same name in both lists,
/// other than `not`.
fn alike<'a>(
    first: &'a EntitySet,
    second: &'a EntitySet,
    fits: fn(&&Property) -> bool,
    not: &str,
) -> Option<(&'a str, &'a str)> {
    first.properties.iter().filter(fits).find_map(|p| {
        let other = second
            .properties
            .iter()
            .filter(fits)
            .find(|o| o.name.eq_ignore_ascii_case(&p.name))?;
        (p.name != not && p.name != beam_engine::ROW_KEY).then_some((p.name.as_str(), other.name.as_str()))
    })
}

/// What people check most, each a start with the columns suggested.
fn job_cards() -> Markup {
    html! {
        section aria-labelledby="jobs" {
            h2 #jobs { "What are you checking?" }
            ul.cards { @for job in &JOBS { li {
                a.card href={ "/check?kind=" (job.code) } { strong { (job.title) } span { (job.finds) } }
            } } }
        }
    }
}

fn job_files(job: &Job) -> Markup {
    html! {
        section.panel.narrow aria-labelledby="job" {
            h2 #job { (job.title) }
            p { "You need two files, one row or more for each item:" }
            ol { @for file in job.files { li { (file) } } }
            p.hint { (job.advice) }
            p { a href="/data/new" { "Add a file" } " · " a href="/check" { "Check something else" } }
        }
    }
}

fn columns_form(first: &EntitySet, second: &EntitySet, choices: &Choices, again: bool) -> Markup {
    let all = |set: &EntitySet, numbers: bool| -> Vec<String> {
        set.properties
            .iter()
            .filter(|p| p.name != beam_engine::ROW_KEY && (!numbers || is_number(p.edm)))
            .map(|p| p.name.clone())
            .collect()
    };
    let picked = |key: &str, otherwise: &str| match choices.get(key) {
        Some(value) => value.clone(),
        None => otherwise.to_string(),
    };
    let job = jobs::job(chosen(choices, "kind"));
    let item = match job {
        Some(job) => job.items(first, second),
        None => alike(first, second, |p| matches!(p.edm, EdmType::String), "")
            .or_else(|| alike(first, second, |p| !matches!(p.edm, EdmType::Boolean), "")),
    }
    .unwrap_or_default();
    let item = (picked("first_item", item.0), picked("second_item", item.1));
    // Named alike, or the only number either list has.
    let only = |set: &EntitySet, item: &str| {
        let mut names = all(set, true);
        names.retain(|name| name != item);
        (names.len() == 1).then(|| names.remove(0))
    };
    let amount = match job {
        Some(job) => job.amounts(first, second).map(|(a, b)| (a.to_string(), b.to_string())),
        None => alike(first, second, |p| is_number(p.edm), &item.0)
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .or_else(|| only(first, &item.0).zip(only(second, &item.1))),
    }
    .unwrap_or_default();
    let suggested = match (item.0.is_empty(), amount.0.is_empty()) {
        (false, false) => "The columns are suggested from their names. Look at them before you go on: a wrong column gives a wrong answer.",
        (false, true) => "The names do not say which amounts to compare. Choose them too, or only missing items are found.",
        (true, false) => "The names do not say which column names the item, so choose it in both lists. The amounts are suggested from their names.",
        (true, true) => "The names do not say which columns to use, so choose them.",
    };
    let also = job.and_then(|job| job.also(first, second, &item)).unwrap_or_default();
    let field = |id: &str, set: &EntitySet, numbers: bool, value: &str| {
        let names = all(set, numbers);
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let empty = if numbers {
            "Nothing, only which items are there"
        } else {
            "Choose…"
        };
        select(id, &format!("In {}", set.name), &names, value, empty, !numbers)
    };
    html! {
        form.panel.narrow method="get" action="/check#result" {
            input type="hidden" name="first" value=(first.name);
            input type="hidden" name="second" value=(second.name);
            h2 { "2. Match" }
            @if let Some(job) = job {
                input type="hidden" name="kind" value=(job.code);
                @if !choices.contains_key("first_item") { p.notice { (suggested) } }
            }
            fieldset {
                legend { (job.map_or("What names the item, such as an order or part number?", |job| job.item)) }
                (field("first_item", first, false, &item.0))
                (field("second_item", second, false, &item.1))
                @if let Some(job) = job { p.hint { (job.advice) } }
            }
            fieldset {
                legend { (job.map_or("Is a second column needed, such as the part on an order? (optional)", |job| job.second)) }
                @for (id, set, value) in [("first_also", first, also.0), ("second_also", second, also.1)] {
                    @let names = all(set, false);
                    @let names: Vec<&str> = names.iter().map(String::as_str).collect();
                    (select(id, &format!("In {}", set.name), &names, &picked(id, value), "No, one is enough", false))
                }
            }
            fieldset {
                legend { (job.map_or("What should be equal, such as a quantity or an amount?", |job| job.amount)) }
                (field("first_amount", first, true, &picked("first_amount", &amount.0)))
                (field("second_amount", second, true, &picked("second_amount", &amount.1)))
            }
            label for="allow" { "Difference to allow (optional)" }
            input #allow name="allow" value=(picked("allow", "")) inputmode="text" maxlength="20" autocomplete="off" aria-describedby="allow-hint";
            p.hint #allow-hint { "An amount such as 5, or a share such as 2%." }
            @let dates: Vec<&str> = second.properties.iter().filter(|p| is_date(p.edm)).map(|p| p.name.as_str()).collect();
            @if !dates.is_empty() {
                fieldset {
                    legend { "Is there a time limit for disputing? (optional)" }
                    (select("dated", &format!("Counted from this date in {}", second.name), &dates, &picked("dated", ""), "No limit", false))
                    label for="within" { "Days" }
                    input #within name="within" value=(picked("within", "")) inputmode="numeric" maxlength="3" autocomplete="off" aria-describedby="within-hint";
                    p.hint #within-hint { "Your contract says how many, and from which date. You are told on the home page when one is about to end." }
                }
            }
            div.actions {
                button.quiet[again] type="submit" { "Check" }
                button.quiet type="submit" name="practice" value="ask" { "Guess first" }
            }
            p.hint { "Guess first asks what you expect before showing the result. Good practice when you are learning, or when you know these lists well." }
        }
    }
}

fn saved_list(saved: &[SavedView], here: &str) -> Markup {
    html! {
        @if !saved.is_empty() {
            nav.saved-views aria-label="Your saved checks" {
                span { "Your checks" }
                @for view in saved {
                    a.quiet href={ "/check?" (view.settings) } aria-current=[(view.settings == here).then_some("true")] { (view.name) }
                }
            }
        }
    }
}

fn save_or_remove(saved: &[SavedView], here: &str, csrf: &str) -> Markup {
    html! {
        @if let Some(view) = saved.iter().find(|view| view.settings == here) {
            form.filter method="post" action={ "/check/" (view.id) "/remove" } {
                input type="hidden" name="csrf" value=(csrf);
                span { "This is your saved check " strong { (view.name) } "." }
                button.quiet type="submit" { "Remove this check" }
            }
        } @else {
            form.filter method="post" action="/check/save" {
                input type="hidden" name="csrf" value=(csrf);
                input type="hidden" name="settings" value=(here);
                label for="check-name" { "Save this check as" }
                input #check-name name="name" required maxlength=(MAX_VIEW_NAME_CHARS) autocomplete="off" aria-describedby="check-hint";
                button.quiet type="submit" { "Save check" }
                span.hint #check-hint { "Only you see it. Opening it checks the lists as they are then." }
            }
        }
    }
}

pub async fn show(State(state): App, Query(choices): Query<Choices>, uri: Uri, headers: HeaderMap) -> Response {
    match require_signed_in(&state, &headers) {
        Ok(signed) => render(&state, &signed, &choices, None, &uri).await,
        Err(response) => response,
    }
}

/// How the items are shown.
struct View<'a> {
    shown: Which,
    /// Tick every item listed.
    all: bool,
    /// A decision was just recorded.
    recorded: bool,
    entered: Option<&'a Entered>,
}

async fn render(
    state: &Arc<AppState>,
    signed: &Signed,
    choices: &Choices,
    entered: Option<&Entered>,
    uri: &Uri,
) -> Response {
    let account = &signed.session.account;
    let (step, mut problem) = read(state, account, choices);
    let mut status = if problem.is_some() || entered.is_some() {
        StatusCode::BAD_REQUEST
    } else {
        StatusCode::OK
    };
    let shown = which(chosen(choices, "show")).unwrap_or(Which::Open);
    let mut found = None;
    let mut asking = None;
    let mut guessed = None;
    if let Step::Ready(check) = &step {
        let failure = match guess(check, choices) {
            // Only the figures the question needs, until the guess is made.
            Some(Err(why)) => {
                if !why.is_empty() {
                    problem = Some(why);
                    status = StatusCode::BAD_REQUEST;
                }
                let read = match check.plan(&History(Vec::new())) {
                    Some(plan) => totals(state, &plan).await,
                    None => Err(QueryFailure::Rejected),
                };
                read.map(|totals| asking = Some(totals)).err()
            }
            made => {
                guessed = made.and_then(Result::ok);
                let answered = match History::of(state, check) {
                    Ok(history) => match check.plan(&history) {
                        Some(plan) => answer(state, check, &plan, &history, shown)
                            .await
                            .map(|found| (found, history)),
                        None => Err(QueryFailure::Rejected),
                    },
                    // Never a list that looks undecided because it could not look.
                    Err(_) => Err(QueryFailure::Internal),
                };
                answered.map(|answered| found = Some(answered)).err()
            }
        };
        if let Some(failure) = failure {
            problem = Some(failed(failure));
            status = StatusCode::SERVICE_UNAVAILABLE;
        }
    }
    let saved = state.accounts.views(account.id, SAVED_UNDER).unwrap_or_default();
    let names: Vec<String> = catalog::visible(state, account)
        .into_iter()
        .map(|e| e.set.name)
        .collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let (lists, here) = match &step {
        Step::Start => (None, String::new()),
        Step::Lists(first, second) => (Some((first, second)), String::new()),
        Step::Ready(check) => (Some((&check.first, &check.second)), check.settings()),
    };
    let job = jobs::job(chosen(choices, "kind"));
    let labels = job.map_or(
        [
            "First, such as what was agreed or ordered",
            "Second, such as what was billed or received",
        ],
        |job| job.files,
    );
    let steps = html! {
        form.panel.narrow method="get" action="/check" {
            h2 { @if job.is_none() && lists.is_none() { "Or choose any two lists" } @else { "1. Choose the two lists" } }
            @if let Some(job) = job { input type="hidden" name="kind" value=(job.code); }
            (select("first", labels[0], &names, chosen(choices, "first"), "Choose…", true))
            (select("second", labels[1], &names, chosen(choices, "second"), "Choose…", true))
            div.actions { button.quiet[lists.is_some()] type="submit" { "Continue" } }
        }
        @if let Some((first, second)) = lists { (columns_form(first, second, choices, found.is_some())) }
    };
    let view = View {
        shown,
        all: chosen(choices, "tick") == "all",
        recorded: chosen(choices, "ok") == "decided" && entered.is_none(),
        entered,
    };
    let body = html! {
        p.crumbs { a href="/" { "Home" } " / Check two lists" }
        h1 { "Check two lists" }
        p.lead { "Find what is missing or different between two lists, such as an invoice and the agreed prices, a delivery and its order, or a stock count and the system." }
        (crate::practice::panel(state, signed, uri, &[chosen(choices, "first"), chosen(choices, "second")]))
        (notice(choices))
        @if let Some(problem) = &problem { p.notice.error role="alert" { (problem) } }
        (saved_list(&saved, &here))
        @if matches!(step, Step::Start) && !saved.is_empty() {
            nav.saved-views aria-label="Guess before you see the result" {
                span { "Guess first" }
                @for view in &saved { a.quiet href={ "/check?" (view.settings) "&practice=ask" } { (view.name) } }
            }
        }
        (crate::learn::spot("check", "choose the two lists, then Continue."))
        @if matches!(step, Step::Start) {
            @match job { Some(job) => (job_files(job)), None => (job_cards()) }
        }
        @if names.len() < 2 {
            section.panel.narrow {
                p { "You need two datasets to check, one for each list." }
                a.button href="/data/new" { "Add data" }
            }
        } @else if let (Step::Ready(check), Some(totals)) = (&step, &asking) {
            (guess_form(check, totals, choices))
            details.panel { summary { "Change this check" } (steps) }
        } @else if let (Step::Ready(check), Some((found, history))) = (&step, &found) {
            p { strong { (check.first.name) } " against " strong { (check.second.name) } ", matching " (check.matching())
                @if let Some((a, b)) = &check.amounts { ", comparing " (a) " with " (b) @if !check.allow.is_empty() { ", allowing " (check.allow) } }
                @if let Some((dated, days)) = &check.limit { ", to dispute within " (days) " days of " (dated) } "." }
            @if let Some(guess) = &guessed { (compared(check, &found.totals, guess)) }
            (result(check, found))
            (list(check, found, history, &view, &signed.session.csrf))
            (save_or_remove(&saved, &here, &signed.session.csrf))
            details.panel { summary { "Change this check" } (steps) }
        } @else {
            (steps)
        }
    };
    page(status, layout("Check two lists", Some(signed), body))
}

pub async fn excel(state: App, choices: Query<Choices>, headers: HeaderMap) -> Response {
    download(state, choices, headers, Kind::Excel).await
}

pub async fn csv(state: App, choices: Query<Choices>, headers: HeaderMap) -> Response {
    download(state, choices, headers, Kind::Csv).await
}

async fn download(State(state): App, Query(choices): Query<Choices>, headers: HeaderMap, kind: Kind) -> Response {
    let signed = match require_signed_in(&state, &headers) {
        Ok(signed) => signed,
        Err(response) => return response,
    };
    let refuse = |status, why: &str| message_page(status, "Nothing to download", why);
    let (Step::Ready(check), _) = read(&state, &signed.session.account, &choices) else {
        return refuse(StatusCode::BAD_REQUEST, "Choose the lists and columns to check first.");
    };
    let Ok(history) = History::of(&state, &check) else {
        return refuse(StatusCode::SERVICE_UNAVAILABLE, failed(QueryFailure::Internal));
    };
    let Some(plan) = check.plan(&history) else {
        return refuse(StatusCode::BAD_REQUEST, "These columns cannot be checked.");
    };
    // Leaves the building: what the other side needs, and no more.
    let send = !chosen(&choices, "send").is_empty();
    let shown = if send {
        Which::Disputed
    } else {
        which(chosen(&choices, "show")).unwrap_or(Which::Problems)
    };
    let found = match items(&state, &plan, shown, EXPORT_LIMIT + 1).await {
        Ok(found) => found,
        Err(failure) => return refuse(StatusCode::SERVICE_UNAVAILABLE, failed(failure)),
    };
    if found.len() as u64 > EXPORT_LIMIT {
        return refuse(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Downloads hold up to 100,000 rows, and there are more items than that. Check that the two columns name the same thing.",
        );
    }
    let column = |name: String, edm| Property { name, edm };
    let (first, second) = (&check.first.name, &check.second.name);
    let mut columns = vec![
        column("Item".into(), EdmType::String),
        column("Result".into(), EdmType::String),
    ];
    if check.amounts.is_some() {
        columns.extend([
            column(format!("{first} amount"), EdmType::Double),
            column(format!("{second} amount"), EdmType::Double),
            column("Difference".into(), EdmType::Double),
        ]);
    }
    if send {
        columns.push(column("Reason".into(), EdmType::String));
    } else {
        columns.extend([
            column(format!("{first} rows"), EdmType::Double),
            column(format!("{second} rows"), EdmType::Double),
        ]);
        if check.limit.is_some() {
            columns.push(column("Dispute by".into(), EdmType::String));
        }
        let decision = ["Decision", "Reason", "Decided by", "Decided on"];
        columns.extend(decision.map(|name| column(name.into(), EdmType::String)));
    }
    let total: f64 = found.iter().map(|item| item.difference).sum();
    let earlier = history.by_item();
    let rows: Vec<Vec<Value>> = found
        .into_iter()
        .map(|item| {
            let mut row = vec![item.name.into(), check.words(item.outcome).into()];
            if check.amounts.is_some() {
                row.extend([item.amounts[0].into(), item.amounts[1].into(), item.difference.into()]);
            }
            let all = item.key.as_deref().and_then(|key| earlier.get(key));
            if send {
                row.push(all.and_then(|all| all.first()).map(|d| d.reason.clone()).into());
                return row;
            }
            row.extend(item.rows.map(|n| Value::from(n as u64)));
            if check.limit.is_some() {
                row.push(item.due.clone().into());
            }
            let latest = all.and_then(|all| all.first());
            row.extend(match latest {
                Some(d) => {
                    let before = if item.stands || d.verdict == Verdict::Ask {
                        ""
                    } else {
                        " before, on other figures"
                    };
                    let decision = format!("{}{before}", past(d.verdict));
                    [
                        decision.into(),
                        d.reason.clone().into(),
                        d.by.clone().into(),
                        d.at.clone().into(),
                    ]
                }
                None => [const { Value::Null }; 4],
            });
            row
        })
        .collect();
    if kind == Kind::Excel {
        if let Some(problem) = export::excel_limit(&columns, &rows) {
            return refuse(StatusCode::BAD_REQUEST, problem);
        }
    }
    let ages: Vec<String> = [first, second]
        .into_iter()
        .filter_map(|name| {
            Some(format!(
                "{name}: {}",
                crate::fresh::readable(&crate::fresh::as_of(&state, name)?)
            ))
        })
        .collect();
    let about = About {
        dataset: format!("{first} and {second}"),
        description: Some(check.described()),
        filter: Some(match shown {
            Which::Problems | Which::Open => "items that do not agree".into(),
            Which::Soon => format!("items whose time limit ends within {SOON} days"),
            Which::Accepted => "items accepted".into(),
            Which::Disputed => "items disputed".into(),
            Which::With(outcome) => check.words(outcome).to_lowercase(),
        }),
        sort: None,
        made_at: export::made_at(),
        as_of: (!ages.is_empty()).then(|| ages.join("; ")),
        meanings: if check.amounts.is_some() {
            let total = format!("{second} less {first}. All of them: {}", signed_number(total));
            vec![("Difference".into(), total)]
        } else {
            Vec::new()
        },
    };
    export::download(kind, if send { "disputed" } else { "check" }, columns, rows, about).await
}

/// Records one decision about the items ticked. The figures are read again
/// here, never taken from the form.
pub async fn decide(State(state): App, headers: HeaderMap, Form(fields): Form<Vec<(String, String)>>) -> Response {
    let signed = match require_signed_in(&state, &headers) {
        Ok(signed) => signed,
        Err(response) => return response,
    };
    let field = |name: &str| {
        fields
            .iter()
            .find(|(key, _)| key == name)
            .map_or("", |(_, v)| v.as_str())
    };
    if let Err(response) = check_csrf(&signed, field("csrf")) {
        return response;
    }
    let account = &signed.session.account;
    let mut choices: Choices = form_urlencoded::parse(field("settings").as_bytes())
        .into_owned()
        .collect();
    let (Step::Ready(check), _) = read(&state, account, &choices) else {
        return redirect("/check?error=check-gone");
    };
    let shown = which(field("show")).unwrap_or(Which::Open);
    choices.insert("show".into(), code(shown).into());
    let mut entered = Entered {
        tokens: fields
            .iter()
            .filter(|(key, _)| key == "item")
            .map(|(_, v)| v.clone())
            .collect(),
        verdict: field("verdict").into(),
        reason: field("reason").into(),
        problem: String::new(),
    };
    match record(&state, &check, &entered, account).await {
        Ok(()) => redirect(&format!(
            "/check?{}&show={}&ok=decided#items",
            check.settings(),
            code(shown)
        )),
        Err(problem) => {
            entered.problem = problem;
            render(&state, &signed, &choices, Some(&entered), &Uri::from_static("/check")).await
        }
    }
}

async fn record(state: &Arc<AppState>, check: &Chosen, entered: &Entered, by: &Account) -> Result<(), String> {
    let keys: HashSet<&str> = entered.tokens.iter().map(|token| key_of(token)).collect();
    if keys.is_empty() {
        return Err("Tick at least one item. Nothing was recorded.".into());
    }
    if keys.len() as u64 > LISTED {
        return Err(format!(
            "Decide on up to {LISTED} items at a time. Nothing was recorded."
        ));
    }
    let verdict = Verdict::parse(&entered.verdict).ok_or("Choose accept, dispute or ask. Nothing was recorded.")?;
    let busy = |_| "The lists could not be read just now, so nothing was recorded. Try again in a moment.".to_string();
    let plan = check
        .plan(&History(Vec::new()))
        .ok_or("These columns cannot be checked.")?;
    let (sql, params) = plan.named(&keys.iter().copied().collect::<Vec<_>>());
    let rows = feed::run(state, sql, &params, ITEM_WIDTH).await.map_err(busy)?;
    let now: Vec<Item> = rows.into_iter().filter_map(item).collect();
    let seen: HashSet<&str> = entered.tokens.iter().map(String::as_str).collect();
    let same = |item: &Item| item.outcome != Outcome::Agree && item.token().is_some_and(|t| seen.contains(t.as_str()));
    if now.len() != keys.len() || !now.iter().all(same) {
        return Err("The figures changed while you were deciding, so nothing was recorded. They are up to date here: look again, then record.".into());
    }
    let items: Vec<Standing> = now
        .into_iter()
        .filter_map(|item| {
            Some(Standing {
                item: item.key?,
                outcome: item.outcome.code().into(),
                amounts: item.amounts,
            })
        })
        .collect();
    let recorded = state
        .accounts
        .decide(check.checked(&check.basis()), &items, verdict, &entered.reason, by.id);
    recorded.map_err(|e| match e {
        AccountError::InvalidText => format!("Say why, in up to {MAX_REASON_CHARS} characters. Nothing was recorded."),
        AccountError::TooMany(_) => {
            "This check already holds the most decisions it can, so nothing was recorded.".into()
        }
        _ => "The decision could not be saved. Nothing was recorded.".into(),
    })
}

#[derive(Deserialize)]
pub struct SaveForm {
    csrf: String,
    name: String,
    settings: String,
}

pub async fn save(State(state): App, headers: HeaderMap, Form(form): Form<SaveForm>) -> Response {
    let signed = match require_signed_in(&state, &headers) {
        Ok(signed) => signed,
        Err(response) => return response,
    };
    if let Err(response) = check_csrf(&signed, &form.csrf) {
        return response;
    }
    let account = &signed.session.account;
    // Written again by our own code, so only a check that works is kept.
    let choices: Choices = form_urlencoded::parse(form.settings.as_bytes()).into_owned().collect();
    let (Step::Ready(check), _) = read(&state, account, &choices) else {
        return redirect("/check?error=check");
    };
    let settings = check.settings();
    let outcome = match state.accounts.save_view(account.id, SAVED_UNDER, &form.name, &settings) {
        Ok(()) => "ok=check-saved",
        Err(AccountError::InvalidText) => "error=check",
        Err(AccountError::TooMany(_)) => "error=checks-full",
        Err(_) => "error=failed",
    };
    redirect(&format!("/check?{settings}&{outcome}"))
}

#[derive(Deserialize)]
pub struct RemoveForm {
    csrf: String,
}

pub async fn remove(
    State(state): App,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Form(form): Form<RemoveForm>,
) -> Response {
    let signed = match require_signed_in(&state, &headers) {
        Ok(signed) => signed,
        Err(response) => return response,
    };
    if let Err(response) = check_csrf(&signed, &form.csrf) {
        return response;
    }
    redirect(
        match state.accounts.remove_view(signed.session.account.id, SAVED_UNDER, id) {
            Ok(()) => "/check?ok=check-removed",
            Err(_) => "/check?error=failed",
        },
    )
}
