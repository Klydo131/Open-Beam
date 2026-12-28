//! A practice job: made-up lists, real pages, and questions whose answers
//! can only be found by doing the work.
//!
//! Built on what the evidence says works:
//! - real tasks from the start, few words, and help with likely mistakes:
//!   learners took 40% less time and finished 2.7 times as many subtasks
//!   (Carroll and others, "The Minimal Manual", 1987);
//! - instructions beside the work, which helped in a complex program, and
//!   nothing locked, since locking showed no benefit (Andersen and others,
//!   "The Impact of Tutorials on Games of Varying Complexity", 2012);
//! - every step shown at first, then fewer as the person succeeds (fading).
//!
//! The lists are the person's own private datasets. The answers are worked
//! out here from the same numbers the lists were made from.

use crate::app::AppState;
use crate::auth::Signed;
use crate::check::number;
use crate::uploads;
use crate::web::{check_csrf, layout, page, redirect, require_signed_in};
use axum::extract::{Form, Query, State};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::Response;
use beam_accounts::{AccountError, Practice};
use maud::{html, Markup};
use serde::Deserialize;
use std::collections::HashMap;
use std::fmt::Write;
use std::sync::Arc;

type App = State<Arc<AppState>>;

const CARRIERS: [&str; 4] = ["Blue Sea", "Fast Wing", "Green Road", "North Star"];
const CITIES: [&str; 5] = ["Lima", "Lisbon", "Nairobi", "Osaka", "Oslo"];
const QUESTIONS: i64 = 4;
/// Longest answer kept.
const MAX_ANSWER_CHARS: usize = 60;
/// Longest address to go back to.
const MAX_BACK_BYTES: usize = 4096;

/// Numbers that look random but are the same every time for one seed.
struct Dice(u64);

impl Dice {
    /// A whole number from `low` to `high`, both included (SplitMix64).
    fn roll(&mut self, low: u64, high: u64) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        low + (z ^ (z >> 31)) % (high - low + 1)
    }

    fn shuffle<T>(&mut self, items: &mut [T]) {
        for i in (1..items.len()).rev() {
            items.swap(i, self.roll(0, i as u64) as usize);
        }
    }
}

/// One shipment, in cents; `None` where a list does not have it.
struct Shipment {
    city: &'static str,
    carrier: &'static str,
    agreed: Option<u64>,
    billed: Option<u64>,
}

/// The two lists, and the answers.
struct Job {
    shipments: Vec<Shipment>,
    /// The city the first question asks about.
    city: &'static str,
    in_city: usize,
    in_city_agreed: usize,
    /// The carrier billed the most, and the one with the most shipments.
    costliest: &'static str,
    busiest: &'static str,
    different: usize,
    only_agreed: usize,
    only_billed: usize,
    /// Where the costliest carrier billed the most, and where all did.
    its_city: &'static str,
    top_city: &'static str,
}

/// The name with the largest figure.
fn largest(names: &[&'static str], of: impl Fn(&str) -> u64) -> &'static str {
    names.iter().copied().max_by_key(|name| of(name)).unwrap_or_default()
}

impl Job {
    /// Lists where the likely mistakes give a different answer from the
    /// right one: the carrier with the most shipments does not cost the
    /// most, and the costliest carrier's top city is not everyone's.
    fn new(seed: i64) -> Job {
        let mut dice = Dice(seed as u64);
        let (mut carriers, mut cities) = (CARRIERS, CITIES);
        dice.shuffle(&mut carriers);
        dice.shuffle(&mut cities);
        let [big, busy, small, other] = carriers;
        let [its_top, everyones, asked, d, e] = cities;
        let mut shipments = Vec::new();
        let mut add = |dice: &mut Dice, city, carrier, times: u64, low: u64, high: u64| {
            for _ in 0..times {
                let cents = dice.roll(low * 100, high * 100);
                shipments.push(Shipment {
                    city,
                    carrier,
                    agreed: Some(cents),
                    billed: Some(cents),
                });
            }
        };
        add(&mut dice, its_top, big, 24, 800, 1000);
        for city in [everyones, asked, d, e] {
            add(&mut dice, city, big, 9, 800, 1000);
        }
        add(&mut dice, everyones, busy, 80, 200, 300);
        add(&mut dice, everyones, small, 40, 200, 300);
        for city in [its_top, asked, d, e] {
            add(&mut dice, city, busy, 4, 200, 300);
            add(&mut dice, city, other, 9, 200, 300);
        }
        let extra = dice.roll(6, 15);
        add(&mut dice, asked, small, extra, 200, 300);
        // Most problems are small overcharges; a few shipments are on one
        // list only, always more missing than added.
        let mut order: Vec<usize> = (0..shipments.len()).collect();
        dice.shuffle(&mut order);
        let different = dice.roll(8, 16) as usize;
        for &i in &order[..different] {
            shipments[i].billed = shipments[i].agreed.map(|cents| cents * 104 / 100);
        }
        let (missing, added) = (dice.roll(5, 7) as usize, dice.roll(2, 4) as usize);
        let one_sided = order[different..]
            .iter()
            .copied()
            .filter(|&i| shipments[i].city == asked && shipments[i].carrier != big);
        for (n, i) in one_sided
            .take(missing + added)
            .collect::<Vec<_>>()
            .into_iter()
            .enumerate()
        {
            if n < missing {
                shipments[i].billed = None;
            } else {
                shipments[i].agreed = None;
            }
        }
        dice.shuffle(&mut shipments);

        let billed = |keep: &dyn Fn(&Shipment) -> bool| -> u64 {
            shipments.iter().filter(|s| keep(s)).filter_map(|s| s.billed).sum()
        };
        let how_many = |keep: &dyn Fn(&Shipment) -> bool| shipments.iter().filter(|s| keep(s)).count();
        let costliest = largest(&CARRIERS, |c| billed(&|s| s.carrier == c));
        Job {
            city: asked,
            in_city: how_many(&|s| s.city == asked && s.billed.is_some()),
            in_city_agreed: how_many(&|s| s.city == asked && s.agreed.is_some()),
            costliest,
            busiest: largest(&CARRIERS, |c| {
                how_many(&|s| s.carrier == c && s.billed.is_some()) as u64
            }),
            different: how_many(&|s| s.agreed.zip(s.billed).is_some_and(|(a, b)| a != b)),
            only_agreed: how_many(&|s| s.billed.is_none()),
            only_billed: how_many(&|s| s.agreed.is_none()),
            its_city: largest(&CITIES, |c| billed(&|s| s.carrier == costliest && s.city == c)),
            top_city: largest(&CITIES, |c| billed(&|s| s.city == c)),
            shipments,
        }
    }

    fn csv(&self, amount: &str, of: impl Fn(&Shipment) -> Option<u64>) -> String {
        let mut text = format!("shipment,city,carrier,{amount}\n");
        for (n, shipment) in self.shipments.iter().enumerate() {
            if let Some(cents) = of(shipment) {
                let (city, carrier) = (shipment.city, shipment.carrier);
                let _ = writeln!(
                    text,
                    "S-{},{city},{carrier},{}.{:02}",
                    1001 + n,
                    cents / 100,
                    cents % 100
                );
            }
        }
        text
    }

    fn invoice_rows(&self) -> usize {
        self.shipments.len() - self.only_agreed
    }
}

struct Question {
    ask: String,
    /// All the steps; how many are shown depends on how the person is doing.
    steps: Vec<String>,
    /// Where the work is done.
    place: String,
    place_name: &'static str,
    answer: String,
    /// Said once it is answered.
    why: String,
    /// Likely wrong answers, and what went wrong.
    slips: Vec<(String, String)>,
}

fn question(job: &Job, practice: &Practice, step: i64) -> Option<Question> {
    let (agreed, invoice) = (&practice.agreed, &practice.invoice);
    let table = format!("/datasets/{invoice}");
    let (costliest, busiest, city) = (job.costliest, job.busiest, job.city);
    let all = job.different + job.only_agreed + job.only_billed;
    Some(match step {
        0 => Question {
            ask: format!("The carriers sent this week's invoice, {invoice}. How many shipments on it went to {city}?"),
            steps: vec![
                format!("Under “Show rows where”, choose city, equals, and type {city}."),
                "Select Apply.".into(),
                "Below the table, “Rows 1–… of …” ends with how many there are.".into(),
            ],
            place: table,
            place_name: "the invoice",
            answer: job.in_city.to_string(),
            why: format!("{} went to {city}. A filter is the quickest way to answer “how many”.", job.in_city),
            slips: vec![
                (
                    job.invoice_rows().to_string(),
                    "That is every row on the invoice, so the filter is not on yet. Fill it in, then select Apply.".into(),
                ),
                (
                    job.in_city_agreed.to_string(),
                    format!("That is the count in {agreed}. The question is about {invoice}."),
                ),
            ],
        },
        1 => Question {
            ask: "Which carrier billed the most money in total?".into(),
            steps: vec![
                "On the invoice, choose the Chart tab.".into(),
                "Show “Sum of” billed, by carrier.".into(),
                "Select Draw, and read which bar is longest.".into(),
            ],
            place: format!("{table}/chart"),
            place_name: "the chart",
            answer: costliest.into(),
            why: format!("{costliest} billed the most. {busiest} has more shipments, but counting and adding up answer different questions."),
            slips: vec![(
                busiest.into(),
                format!("{busiest} has the most shipments, not the most money. Under Show, choose “Sum of” billed instead of “Number of rows”."),
            )],
        },
        2 => Question {
            ask: format!("The prices were agreed beforehand, in {agreed}. How many shipments were billed at a different amount than agreed?"),
            steps: vec![
                format!("Open Check two lists. Choose {agreed} first and {invoice} second, then Continue."),
                "Match shipment with shipment, and compare agreed with billed.".into(),
                "Select Check, and read the number above “different”.".into(),
            ],
            place: "/check".into(),
            place_name: "Check two lists",
            answer: job.different.to_string(),
            why: format!("{} were billed differently. On that page each one can be accepted or disputed, with the reason kept.", job.different),
            slips: vec![
                (
                    job.only_billed.to_string(),
                    "Those were billed but never agreed. The question is about shipments on both lists whose amounts differ.".into(),
                ),
                (
                    job.only_agreed.to_string(),
                    "Those were agreed but not billed. The question is about shipments on both lists whose amounts differ.".into(),
                ),
                (
                    all.to_string(),
                    "That is every problem together. The question is only about shipments on both lists whose amounts differ.".into(),
                ),
            ],
        },
        3 => Question {
            ask: format!("You want to talk to {costliest} about the city where it bills the most money. Which city is that?"),
            steps: vec![
                format!("On the invoice, show only the rows where carrier equals {costliest}, and select Apply."),
                "Choose the Chart tab. It keeps your filter.".into(),
                "Show “Sum of” billed, by city, then select Draw.".into(),
            ],
            place: table,
            place_name: "the invoice",
            answer: job.its_city.into(),
            why: format!("It is {}. For all carriers together it would have been {}, so always say which rows a figure covers.", job.its_city, job.top_city),
            slips: vec![
                (
                    job.top_city.into(),
                    format!("That is the answer for all carriers together. Filter the Table to {costliest} first; the Chart tab keeps the filter."),
                ),
                (costliest.into(), "That is the carrier. The question asks for a city.".into()),
            ],
        },
        _ => return None,
    })
}

/// Whether two answers mean the same: `1,024` and `1024`, `blue  sea` and
/// `Blue Sea`.
fn same(given: &str, wanted: &str) -> bool {
    match (number(given), number(wanted)) {
        (Some(given), Some(wanted)) => given == wanted,
        _ => given
            .split_whitespace()
            .map(str::to_lowercase)
            .eq(wanted.split_whitespace().map(str::to_lowercase)),
    }
}

impl Question {
    fn slip(&self, given: &str) -> Option<&str> {
        let slip = self.slips.iter().find(|(wrong, _)| same(given, wrong));
        slip.map(|(_, why)| why.as_str())
    }
}

/// How many steps the next question starts with: fewer each time when the
/// last one went well, all but the last when it did not.
fn first_steps(of: usize, step: i64, helped: bool) -> i64 {
    let of = of as i64;
    match (step, helped) {
        (0, _) => of,
        (_, true) => of - 1,
        (_, false) => (of - 1 - step).max(0),
    }
}

/// The practice question, on the pages where its work is done: `lists` are
/// the datasets this page is about.
pub fn panel(state: &AppState, signed: &Signed, uri: &Uri, lists: &[&str]) -> Markup {
    let practice = state.accounts.practice(signed.session.account.id).ok().flatten();
    let Some(practice) = practice else { return html! {} };
    let ours = |name: &&str| name.is_empty() || [&practice.agreed, &practice.invoice].iter().any(|n| n == name);
    if !lists.iter().all(ours) {
        return html! {};
    }
    let here = uri.path_and_query().map_or("", |p| p.as_str());
    match question(&Job::new(practice.seed), &practice, practice.step) {
        Some(question) => ask(&practice, &question, &signed.session.csrf, here),
        None => html! {},
    }
}

fn ask(practice: &Practice, question: &Question, csrf: &str, here: &str) -> Markup {
    let shown = (practice.shown.max(0) as usize).min(question.steps.len());
    let more = question.steps.len() - shown;
    let there = here.split('?').next() == Some(question.place.as_str());
    html! {
        section.panel.practice #practice aria-labelledby="practice-question" {
            p.hint { "Practice job, question " (practice.step + 1) " of " (QUESTIONS) }
            h2 #practice-question { (question.ask) }
            @if !practice.tried.is_empty() {
                p.notice.error #practice-said role="alert" {
                    "Not " (practice.tried) ". "
                    @if let Some(why) = question.slip(&practice.tried) { (why) } @else if more == 0 { "Go through the steps once more, or see the answer." } @else { "The next step may help." }
                }
            }
            @if shown > 0 { ol { @for step in &question.steps[..shown] { li { (step) } } } }
            @if more > 0 {
                p.hint {
                    @if shown > 0 { "The rest is up to you." } @else { "You are doing well, so no steps this time. Ask for one if you want it." }
                }
            }
            form method="post" action="/learn/practice" {
                input type="hidden" name="csrf" value=(csrf);
                input type="hidden" name="step" value=(practice.step);
                input type="hidden" name="back" value=(here);
                label for="practice-answer" { "Your answer" }
                input #practice-answer name="answer" value=(practice.tried) required maxlength=(MAX_ANSWER_CHARS) autocomplete="off"
                    aria-invalid=[(!practice.tried.is_empty()).then_some("true")]
                    aria-describedby=[(!practice.tried.is_empty()).then_some("practice-said")];
                div.actions {
                    button type="submit" name="act" value="answer" { "Check my answer" }
                    @if more > 0 {
                        button.quiet type="submit" name="act" value="step" formnovalidate { @if shown > 0 { "Show the next step" } @else { "Show a step" } }
                    } @else {
                        button.quiet type="submit" name="act" value="reveal" formnovalidate { "Show the answer" }
                    }
                    @if !there { a.button.quiet href={ (question.place) "#practice" } { "Open " (question.place_name) } }
                }
            }
        }
    }
}

/// The offer on the Learn page.
pub fn offer(state: &AppState, account: i64) -> Markup {
    let practice = state.accounts.practice(account).ok().flatten();
    html! {
        section.panel.narrow {
            h2 { "Practise on a real job" }
            p { "Four questions about a carrier's invoice, answered on the real pages with made-up numbers. It explains mistakes, and shows fewer steps as you get better." }
            a.button href="/learn/practice" {
                @match practice { None => "Start", Some(p) if p.step >= QUESTIONS => "See how it went", Some(_) => "Continue" }
            }
        }
    }
}

pub async fn show(
    State(state): App,
    Query(query): Query<HashMap<String, String>>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    match require_signed_in(&state, &headers) {
        Ok(signed) => {
            let status = StatusCode::OK;
            render(
                &state,
                &signed,
                &uri,
                query.get("ok").map_or("", String::as_str),
                None,
                status,
            )
        }
        Err(response) => response,
    }
}

fn render(
    state: &AppState,
    signed: &Signed,
    uri: &Uri,
    told: &str,
    problem: Option<&str>,
    status: StatusCode,
) -> Response {
    let csrf = &signed.session.csrf;
    let practice = state.accounts.practice(signed.session.account.id).ok().flatten();
    let act = |act: &str, label: &str, quiet: bool| {
        html! {
            form method="post" action="/learn/practice" {
                input type="hidden" name="csrf" value=(csrf);
                button.quiet[quiet] type="submit" name="act" value=(act) { (label) }
            }
        }
    };
    let body = html! {
        p.crumbs { a href="/learn" { "Learn" } " / Practice" }
        h1 { "Practise on a real job" }
        @if let Some(problem) = problem { p.notice.error role="alert" { (problem) } }
        @if let Some(practice) = &practice {
            @let job = Job::new(practice.seed);
            @if let Some(done) = question(&job, practice, practice.step - 1) {
                @if told == "right" { p.notice.ok role="status" { strong { "Right. " } (done.why) } }
                @if told == "shown" { p.notice role="status" { strong { "The answer: " } (done.why) } }
            }
            @if let Some(question) = question(&job, practice, practice.step) {
                (ask(practice, &question, csrf, uri.path()))
                div.actions { (act("end", "Stop and delete the practice lists", true)) }
            } @else {
                section.panel.narrow {
                    h2 { "That was the whole job" }
                    p { "You filtered, added up, checked an invoice against what was agreed, and combined two of those without being told how. The same steps work on your own lists." }
                    div.actions {
                        a.button href="/data/new" { "Add my own data" }
                        (act("start", "Practise again with new numbers", true))
                        (act("end", "Delete the practice lists", true))
                    }
                    p.hint { "Practising again another day makes it stick better than repeating it now." }
                }
            }
        } @else {
            section.panel.narrow {
                p { "A carrier's invoice has arrived. Find out what is on it, whether it matches the agreed prices, and who to call." }
                ul {
                    li { "You work on the real pages. The question stays with you." }
                    li { "The first question shows every step. After that you see fewer, unless you need them." }
                    li { "There is no score or time limit, and you can stop whenever you like." }
                }
                (act("start", "Start", false))
                p.hint { "This adds two made-up lists to your datasets. Only you and administrators can see them, and you can delete them at the end." }
            }
        }
    };
    page(status, layout("Practice", Some(signed), body))
}

#[derive(Deserialize)]
pub struct Act {
    #[serde(default)]
    csrf: String,
    #[serde(default)]
    act: String,
    #[serde(default)]
    step: i64,
    #[serde(default)]
    answer: String,
    #[serde(default)]
    back: String,
}

/// The page the person was working on, if it is one of ours.
fn back_to(address: &str) -> String {
    let ours = ["/datasets/", "/check"].iter().any(|p| address.starts_with(p));
    let sound = address.len() <= MAX_BACK_BYTES && address.parse::<Uri>().is_ok_and(|u| u.authority().is_none());
    let address = if ours && sound { address } else { "/learn/practice" };
    format!("{address}#practice")
}

pub async fn act(State(state): App, uri: Uri, headers: HeaderMap, Form(form): Form<Act>) -> Response {
    let signed = match require_signed_in(&state, &headers) {
        Ok(signed) => signed,
        Err(response) => return response,
    };
    if let Err(response) = check_csrf(&signed, &form.csrf) {
        return response;
    }
    let account = signed.session.account.id;
    let done = match form.act.as_str() {
        "start" => {
            let worker = state.clone();
            tokio::task::spawn_blocking(move || start(&worker, account).map(|()| "/learn/practice".into()))
                .await
                .unwrap_or(Err("The practice lists could not be made. Please try again."))
        }
        "end" => remove_lists(&state, account).map(|()| "/learn".into()),
        _ => go_on(&state, account, &form),
    };
    match done {
        Ok(to) => redirect(&to),
        Err(why) => render(&state, &signed, &uri, "", Some(why), StatusCode::SERVICE_UNAVAILABLE),
    }
}

/// Records an answer, or a call for help, and says where to go next.
fn go_on(state: &AppState, account: i64, form: &Act) -> Result<String, &'static str> {
    let failed = |_: AccountError| "That could not be recorded. Please try again.";
    let start = || Ok("/learn/practice".to_string());
    let Some(mut practice) = state.accounts.practice(account).map_err(failed)? else {
        return start();
    };
    let job = Job::new(practice.seed);
    let question = match question(&job, &practice, practice.step) {
        // A page left open from an earlier question changes nothing.
        Some(question) if form.step == practice.step => question,
        _ => return start(),
    };
    let all = question.steps.len() as i64;
    let given: String = form.answer.trim().chars().take(MAX_ANSWER_CHARS).collect();
    let right = same(&given, &question.answer);
    let told = match form.act.as_str() {
        "answer" if right => Some("right"),
        "answer" if given.is_empty() => return Ok(back_to(&form.back)),
        "reveal" if practice.shown >= all => Some("shown"),
        "answer" => {
            // Someone whose mistake is explained can try again as they are.
            if question.slip(&given).is_none() {
                practice.shown += 1;
            }
            practice.tried = given;
            None
        }
        "step" => {
            practice.shown += 1;
            practice.tried = String::new();
            None
        }
        _ => return Ok(back_to(&form.back)),
    };
    let to = if let Some(told) = told {
        let helped = practice.helped || told == "shown";
        practice.step += 1;
        // Every question has the same number of steps to start from.
        practice.shown = first_steps(question.steps.len(), practice.step, helped);
        practice.helped = false;
        practice.tried = String::new();
        format!("/learn/practice?ok={told}")
    } else {
        practice.shown = practice.shown.min(all);
        practice.helped = true;
        back_to(&form.back)
    };
    state.accounts.keep_practice(account, &practice).map_err(failed)?;
    Ok(to)
}

/// Makes new lists, in place of the ones before.
fn start(state: &AppState, account: i64) -> Result<(), &'static str> {
    remove_lists(state, account)?;
    let mut bytes = [0u8; 4];
    getrandom::fill(&mut bytes).map_err(|_| "The practice lists could not be made. Please try again.")?;
    let seed = i64::from(u32::from_le_bytes(bytes));
    let job = Job::new(seed);
    let add = |name: &str, csv: String| uploads::add_ready(state, account, name, csv.as_bytes());
    let agreed = add("practice_agreed", job.csv("agreed", |s| s.agreed))?;
    let started = add("practice_invoice", job.csv("billed", |s| s.billed)).and_then(|invoice| {
        let all = first_steps(3, 0, false);
        let kept = state.accounts.start_practice(account, seed, agreed.id, invoice.id, all);
        kept.map_err(|_| {
            let _ = uploads::remove_dataset(state, &invoice);
            "The practice could not be started. Please try again."
        })
    });
    if started.is_err() {
        let _ = uploads::remove_dataset(state, &agreed);
    }
    started
}

/// Deletes the practice lists, except one the person has since put data of
/// their own in.
fn remove_lists(state: &AppState, account: i64) -> Result<(), &'static str> {
    let failed = "The practice lists could not be deleted. Please try again.";
    let Some(practice) = state.accounts.practice(account).map_err(|_| failed)? else {
        return Ok(());
    };
    for name in [&practice.agreed, &practice.invoice] {
        let upload = state.accounts.upload_named(name).map_err(|_| failed)?;
        if let Some(upload) = upload.filter(|u| u.previous.is_none()) {
            uploads::remove_dataset(state, &upload).map_err(|()| failed)?;
        }
    }
    state.accounts.end_practice(account).map_err(|_| failed)
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// The answers for a practice, for tests of the pages.
    pub fn answers(practice: &Practice) -> Vec<String> {
        let job = Job::new(practice.seed);
        (0..QUESTIONS)
            .map(|step| question(&job, practice, step).unwrap().answer)
            .collect()
    }

    pub fn slips(practice: &Practice, step: i64) -> Vec<(String, String)> {
        question(&Job::new(practice.seed), practice, step).unwrap().slips
    }

    #[test]
    fn whatever_the_numbers_every_mistake_differs_from_the_answer() {
        let practice = Practice {
            seed: 0,
            agreed: "a".into(),
            invoice: "b".into(),
            step: 0,
            shown: 3,
            helped: false,
            tried: String::new(),
        };
        let mut seen = std::collections::HashSet::new();
        for seed in 0..3000 {
            let job = Job::new(seed);
            for step in 0..QUESTIONS {
                let q = question(&job, &practice, step).unwrap();
                assert_eq!(q.steps.len(), 3, "first_steps counts on it");
                assert!(
                    q.slip(&q.answer).is_none(),
                    "seed {seed}, question {step}: {}",
                    q.answer
                );
                let mut wrong: Vec<&String> = q.slips.iter().map(|(w, _)| w).collect();
                wrong.sort();
                wrong.dedup();
                assert_eq!(wrong.len(), q.slips.len(), "seed {seed}, question {step}");
            }
            seen.insert((job.in_city, job.costliest, job.different, job.its_city));
        }
        assert!(seen.len() > 1000, "new numbers each time: {}", seen.len());
        assert!(question(&Job::new(1), &practice, QUESTIONS).is_none());
    }

    #[test]
    fn steps_fade_with_success_and_come_back_with_trouble() {
        assert_eq!([0, 1, 2, 3].map(|step| first_steps(3, step, false)), [3, 1, 0, 0]);
        assert_eq!([1, 2, 3].map(|step| first_steps(3, step, true)), [2, 2, 2]);
    }

    #[test]
    fn it_only_goes_back_to_pages_of_ours() {
        for address in ["/datasets/a?column=city&value=O%20s", "/check?first=a", "/check"] {
            assert_eq!(back_to(address), format!("{address}#practice"));
        }
        let long = format!("/check?{}", "a".repeat(MAX_BACK_BYTES));
        for address in [
            "",
            "//evil.example/",
            "https://evil.example/check",
            "/logout",
            "/check\r\nX: y",
            &long,
        ] {
            assert_eq!(back_to(address), "/learn/practice#practice", "{address:?}");
        }
    }

    #[test]
    fn an_answer_is_read_the_way_a_person_means_it() {
        for (given, wanted) in [("1,024", "1024"), (" 12.0 ", "12"), ("blue  SEA", "Blue Sea")] {
            assert!(same(given, wanted), "{given}");
        }
        for (given, wanted) in [("", "12"), ("12a", "12"), ("Blue", "Blue Sea")] {
            assert!(!same(given, wanted), "{given}");
        }
    }
}
