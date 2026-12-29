//! What needs someone today, the most money first.
//!
//! A person opens the app to find out what does not add up, how much it is
//! worth and where to start, not to browse files. So the home page opens
//! with their saved checks, alerting watches and waiting drafts as one list
//! of work, and the datasets come after.
//!
//! The beam is the app's name drawn as a balance: it leans while two lists
//! disagree, and levels as the differences are decided. It is a picture of
//! figures that are always written beside it.

use crate::app::AppState;
use crate::auth::Signed;
use crate::catalog::Entry;
use crate::chart::format_number;
use crate::check::{Saved, Tally};
use crate::web::icon;
use beam_accounts::{Draft, WatchStatus};
use maud::{html, Markup};
use std::cmp::Ordering;
use std::sync::Arc;

/// How far the beam leans when nothing has been decided, in degrees.
const LEAN: f64 = 9.0;

/// The beam, from -1 (the first list is heavier) through 0 (level) to 1.
/// Green says that nothing is left, so without a figure it is level but not
/// green.
pub fn beam(lean: Option<f64>) -> Markup {
    let settled = lean == Some(0.0);
    let lean = lean.unwrap_or(0.0);
    let angle = format!("rotate({:.1} 120 34)", lean.clamp(-1.0, 1.0) * LEAN);
    // A pan hangs straight down however far the beam leans.
    let drop = lean.clamp(-1.0, 1.0) * LEAN.to_radians().sin() * 92.0;
    let pan = |x: f64, y: f64, class: &str| {
        let (left, right, low) = (x - 24.0, x + 24.0, y + 40.0);
        html! {
            path.string d=(format!("M{x:.1} {y:.1}L{left:.1} {low:.1}M{x:.1} {y:.1}L{right:.1} {low:.1}")) {}
            path class=(class) d=(format!("M{:.1} {low:.1}h60a30 18 0 0 1-60 0z", x - 30.0)) {}
        }
    };
    html! {
        svg.beam.settled[settled] viewBox="-6 0 252 124" aria-hidden="true" focusable="false" {
            path.post d="M120 34v72M92 108h56" {}
            (pan(28.0, 34.0 - drop, "pan one"))
            (pan(212.0, 34.0 + drop, "pan two"))
            rect.arm x="22" y="30" width="196" height="8" rx="4" transform=(angle) {}
            circle.pivot cx="120" cy="34" r="9" {}
        }
    }
}

/// How much of a check has been decided, as a bar with its words.
pub fn progress(tally: &Tally) -> Markup {
    let decided = tally.problems - tally.open;
    html! {
        div.progress {
            progress value=(decided) max=(tally.problems) aria-label="Decided" {}
            span { (format_number(decided)) " of " (format_number(tally.problems)) " decided" }
        }
    }
}

fn things(n: f64) -> String {
    if n == 1.0 {
        "1 item".into()
    } else {
        format!("{} items", format_number(n))
    }
}

/// One thing that needs someone.
struct Matter {
    /// A time limit is about to end, which comes before any amount.
    pressing: bool,
    /// What the limits say, if anything.
    due: String,
    /// The money at stake; what has none comes after what has.
    worth: f64,
    tone: &'static str,
    icon: &'static str,
    title: String,
    says: String,
    tally: Option<Tally>,
    href: String,
    act: &'static str,
}

fn matters(state: &AppState, checks: &[Saved], entries: &[Entry], drafts: &[Draft]) -> Vec<Matter> {
    let plain = |tone, icon, title: &str, says: String, href, act| Matter {
        pressing: false,
        due: String::new(),
        worth: 0.0,
        tone,
        icon,
        title: title.to_string(),
        says,
        tally: None,
        href,
        act,
    };
    let mut out = Vec::new();
    for check in checks {
        let href = format!("/check?{}", check.view.settings);
        let name = &check.view.name;
        match &check.tally {
            Ok(Some(tally)) if tally.open == 0.0 => {}
            Ok(Some(tally)) => out.push(Matter {
                pressing: tally.deadlines.as_ref().is_some_and(|d| d.soon > 0.0),
                due: tally.deadlines.as_ref().map_or(String::new(), |d| d.words()),
                worth: tally.open_size,
                tone: "money",
                icon: "check",
                title: name.clone(),
                says: if tally.only_nameless() {
                    format!("Rows that name no item, to correct in the list: {}", check.lists)
                } else {
                    format!("{} to look into, {}", things(tally.open), check.lists)
                },
                tally: Some(tally.clone()),
                href: match &tally.deadlines {
                    Some(d) if d.soon > 0.0 => format!("{href}&show=soon#items"),
                    _ => format!("{href}#result"),
                },
                act: "Look into it",
            }),
            Ok(None) => out.push(plain(
                "",
                "check",
                name,
                format!("Being worked out: {}", check.lists),
                href,
                "Open the check",
            )),
            Err(why) => out.push(plain(
                "alert",
                "check",
                name,
                (*why).into(),
                "/check".into(),
                "Set it up again",
            )),
        }
    }
    out.sort_by(|a, b| {
        (b.pressing, b.worth)
            .partial_cmp(&(a.pressing, a.worth))
            .unwrap_or(Ordering::Equal)
    });
    for watch in state.accounts.watches(None).unwrap_or_default() {
        let Some(entry) = entries.iter().find(|e| e.set.name.eq_ignore_ascii_case(&watch.dataset)) else {
            continue;
        };
        let (tone, otherwise) = match watch.status {
            Some(WatchStatus::Alert) => ("alert", "This watch found something."),
            Some(WatchStatus::Error) => ("", "This watch cannot check its dataset."),
            _ => continue,
        };
        let says = watch.message.unwrap_or_else(|| otherwise.into());
        let href = format!("/datasets/{}/about", entry.set.name);
        out.push(plain(
            tone,
            "watch",
            &watch.name,
            format!("{}: {says}", entry.set.name),
            href,
            "See the watch",
        ));
    }
    for draft in drafts {
        let says = "Added but not saved yet. Only you can see it.".into();
        let href = format!("/data/drafts/{}", draft.id);
        out.push(plain("", "add", &draft.original_name, says, href, "Review"));
    }
    out
}

/// The top of the home page.
pub async fn desk(state: &Arc<AppState>, signed: &Signed, entries: &[Entry], drafts: &[Draft]) -> Markup {
    let checks = crate::check::saved_checks(state, &signed.session.account).await;
    let matters = matters(state, &checks, entries, drafts);
    // Two checks may count in different things, so they are never added up.
    let worth: Vec<f64> = matters.iter().map(|m| m.worth).filter(|w| *w > 0.0).collect();
    // The heaviest check sets how the beam leans.
    let lean = match matters.first() {
        _ if checks.is_empty() => Some(0.7),
        None => Some(0.0),
        Some(first) => first.tally.as_ref().map(Tally::lean),
    };
    let working = checks.iter().any(|c| matches!(c.tally, Ok(None)));
    let settled = checks
        .iter()
        .filter(|c| matches!(&c.tally, Ok(Some(t)) if t.open == 0.0));
    html! {
        section.desk aria-labelledby="desk-title" {
            div.desk-top {
                div {
                    p.eyebrow { "Today" }
                    h1 #desk-title {
                        @match matters.len() {
                            0 if checks.is_empty() => "See what doesn’t add up",
                            0 => "Everything is level",
                            1 => "1 thing needs you",
                            n => { (n) " things need you" }
                        }
                    }
                    p.lede {
                        @if let [first, more @ ..] = &worth[..] { "Differences " @if more.is_empty() { "of " strong { (format_number(*first)) } } @else { "in " (worth.len()) " checks" } " are still to be decided. " @if matters[0].pressing { "Time limits come first." } @else { "The largest come first." } @if working { " Some checks are still being worked out." } }
                        @else if working { "Your checks are still being worked out. Open this page again in a moment." }
                        @else if checks.is_empty() { "Put two lists side by side, such as an invoice and the agreed prices. Open Beam finds what is missing, what differs and what it is worth." }
                        @else if matters.is_empty() { "Every difference in your checks has been decided, and no watch has found anything." }
                        @else { "Nothing with an amount is waiting. These still need a look." }
                    }
                    div.actions {
                        a.button href="/check" { (icon("check")) "Check two lists" }
                        a.button.quiet href="/data/new" { (icon("add")) "Add data" }
                        @if checks.is_empty() { a.button.quiet href="/learn/practice" { (icon("learn")) "Practise with made-up data" } }
                    }
                }
                (beam(lean))
            }
            @if !matters.is_empty() {
                ul.matters { @for matter in &matters { li class=(matter.tone) {
                    span.matter-icon { (icon(matter.icon)) }
                    div.matter-what {
                        strong { (matter.title) }
                        span { (matter.says) }
                        @if !matter.due.is_empty() { p.due { (matter.due) } }
                        @if let Some(tally) = &matter.tally { (progress(tally)) }
                    }
                    @if matter.worth > 0.0 { div.matter-worth { strong { (format_number(matter.worth)) } span { "in differences" } } }
                    a.button.quiet href=(matter.href) aria-label={ (matter.act) ": " (matter.title) } { (matter.act) }
                } } }
            }
            (with_the_other_side(&checks))
            @let settled: Vec<_> = settled.collect();
            @if !settled.is_empty() {
                p.settled-checks { (icon("done")) "Level: "
                    @for (n, check) in settled.iter().enumerate() { @if n > 0 { ", " } a href={ "/check?" (check.view.settings) "#result" } { (check.view.name) } }
                }
            }
        }
    }
}

/// Disputes nobody here can settle, so that none is forgotten.
fn with_the_other_side(checks: &[Saved]) -> Markup {
    let disputed: Vec<_> = checks
        .iter()
        .filter_map(|c| Some((c, c.tally.as_ref().ok()?.as_ref()?.disputes.as_ref()?)))
        .filter(|(_, d)| d.waiting > 0.0 || d.agree > 0.0 || d.corrected > 0.0)
        .collect();
    html! {
        @if !disputed.is_empty() {
            h2.section { "Disputed" }
            ul.matters { @for (check, d) in &disputed { li {
                span.matter-icon { (icon("sent")) }
                div.matter-what {
                    strong { (check.view.name) }
                    span {
                        @if d.waiting > 0.0 {
                            (things(d.waiting)) " waiting for a correction"
                            @if d.waiting_size > 0.0 { ", " (format_number(d.waiting_size)) " in differences" }
                            @if let Some(since) = &d.since { ", the first since " (since) }
                            @if let Some(day) = check.tally.as_ref().ok().and_then(|t| t.as_ref()?.deadlines.as_ref()?.send_by.as_ref()) { ". The next limit ends on " (day) }
                        } @else { "Nothing is waiting for a correction" }
                    }
                }
                @if d.corrected > 0.0 { div.matter-worth { strong { (format_number(d.corrected)) } span { "corrected since" } } }
                a.button.quiet href={ "/check?" (check.view.settings) "&show=disputed#disputes" } aria-label={ "See the disputes: " (check.view.name) } { "See the disputes" }
            } } }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_beam_is_level_only_when_nothing_is_left() {
        let angle = |lean| {
            let drawn = beam(Some(lean)).into_string();
            let at = drawn.split("rotate(").nth(1).unwrap().split(' ').next().unwrap();
            (at.parse::<f64>().unwrap(), drawn.contains("settled"))
        };
        assert_eq!(angle(0.0), (0.0, true));
        assert_eq!(angle(1.0), (LEAN, false));
        assert_eq!(angle(-0.5), (-LEAN / 2.0, false));
        assert_eq!(angle(40.0).0, LEAN, "never tips over");
        assert!(!beam(None).into_string().contains("settled"), "unknown is not done");
    }
}
