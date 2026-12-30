//! The web interface: server-rendered pages with no client-side script.
//!
//! Every page is plain HTML produced by `maud`, which escapes all
//! interpolated values. State changes are form posts that carry the session's
//! anti-forgery token.

// Handlers return the page to show as the `Err` side of small helpers.
#![allow(clippy::result_large_err)]

use crate::app::AppState;
use crate::auth::{self, Signed};
use crate::catalog;
use crate::feed;
use crate::stacks;
use axum::extract::{Form, Path, Query, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE, LOCATION, SET_COOKIE};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use beam_accounts::{Account, AccountError, Mode, Role};
use maud::{html, Markup, DOCTYPE};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock};
use subtle::ConstantTimeEq;

type App = State<Arc<AppState>>;

// ---------------------------------------------------------------- responses

pub fn page(status: StatusCode, markup: Markup) -> Response {
    (
        status,
        [(CONTENT_TYPE, "text/html; charset=utf-8")],
        markup.into_string(),
    )
        .into_response()
}

pub fn redirect(to: &str) -> Response {
    (StatusCode::SEE_OTHER, [(LOCATION, to.to_string())]).into_response()
}

/// The app's own small line drawings, by name.
pub fn icon(name: &str) -> Markup {
    let path = match name {
        "home" => "M4 11l8-7 8 7M6 9.5V20h12V9.5M10 20v-6h4v6",
        "check" => "M12 4v16M8 20h8M5 7h14M5 7l-3 7h6zM19 7l-3 7h6z",
        "add" => "M12 5v14M5 12h14",
        "watch" => "M2 12s3.6-6.5 10-6.5S22 12 22 12s-3.6 6.5-10 6.5S2 12 2 12zM12 9a3 3 0 100 6 3 3 0 000-6",
        "model" => "M9 4h6v5H9zM3 15h6v5H3zM15 15h6v5h-6zM12 9v3M6 15v-3h12v3",
        "learn" => "M2 9l10-5 10 5-10 5zM6 11.5V16c3.5 3 8.500 3 12 0v-4.500M22 9v6",
        "people" => "M9 11a3.500 3.500 0 100-7 3.500 3.500 0 000 7M2.500 20c0-4 2.500-6 6.500-6s6.500 2 6.500 6M16 4.500a3.500 3.500 0 010 6.300M18 14.500c2.300.8 3.500 2.600 3.500 5.500",
        "accounts" => "M12 3l8 3v5c0 5-3.400 8.500-8 10-4.600-1.500-8-5-8-10V6zM9 12l2.200 2.200L15.500 10",
        "system" => "M3 12h4l3-7 4 14 3-7h4",
        "developers" => "M8 7l-5 5 5 5M16 7l5 5-5 5M13.500 5l-3 14",
        "settings" => "M4 7h9M17 7h3M15 5v4M4 17h3M11 17h9M9 15v4M4 12h16",
        "done" => "M5 12.500l4.500 4.500L19 7.500",
        "sent" => "M21 3L10 14M21 3l-7 18-4-7-7-4z",
        "menu" => "M4 7h16M4 12h16M4 17h16",
        _ => "",
    };
    html! {
        svg.icon viewBox="0 0 24 24" width="20" height="20" aria-hidden="true" focusable="false" { path d=(path) {} }
    }
}

fn head(title: &str) -> Markup {
    html! {
        head {
            meta charset="utf-8";
            meta name="viewport" content="width=device-width, initial-scale=1";
            title { (title) " · Open Beam" }
            link rel="stylesheet" href=(stylesheet_href());
            link rel="icon" href="/static/logo.svg" type="image/svg+xml";
        }
    }
}

fn brand() -> Markup {
    html! {
        a.brand href="/" {
            img src="/static/logo.svg" alt="" width="32" height="32";
            span { "Open Beam" }
        }
    }
}

/// The menu: what people do, then what helps them do it, then upkeep.
fn menu(title: &str, admin: bool) -> Markup {
    let link = |href: &str, name: &str, label: &str| {
        html! { a href=(href) aria-current=[(title == label).then_some("page")] { (icon(name)) (label) } }
    };
    html! {
        (link("/", "home", "Home"))
        (link("/check", "check", "Check two lists"))
        (link("/data/new", "add", "Add data"))
        (link("/watches", "watch", "Watches"))
        hr;
        (link("/model", "model", "Model"))
        (link("/people", "people", "People"))
        (link("/learn", "learn", "Learn"))
        hr;
        @if admin {
            (link("/admin/accounts", "accounts", "Accounts"))
            (link("/admin/system", "system", "System"))
        }
        (link("/account", "settings", "Settings"))
        (link("/developers", "developers", "Developers"))
    }
}

pub fn layout(title: &str, signed: Option<&Signed>, body: Markup) -> Markup {
    html! {
        (DOCTYPE)
        html lang="en" {
            (head(title))
            body.app[signed.is_some()] {
                @if signed.is_some() { a.skip href="#main" { "Skip to the content" } }
                header.side {
                    (brand())
                    @if let Some(signed) = signed {
                        @let me = &signed.session.account;
                        // A popover on a narrow screen; always open beside
                        // the page on a wide one.
                        button.quiet.menu-button type="button" popovertarget="menu" { (icon("menu")) "Menu" }
                        div.menu #menu popover {
                            nav aria-label="Main" { (menu(title, me.role == Role::Admin)) }
                            form.signout method="post" action="/logout" {
                                input type="hidden" name="csrf" value=(signed.session.csrf);
                                span.who { strong { (me.name()) } span { (role_label(me.role)) } }
                                button.quiet type="submit" { "Sign out" }
                            }
                        }
                    }
                }
                main #main tabindex="-1" { (body) }
            }
        }
    }
}

/// Signing in and setting up: what the app is for, beside the form.
fn front(title: &str, form: Markup) -> Markup {
    html! {
        (DOCTYPE)
        html lang="en" {
            (head(title))
            body.front {
                section.pitch aria-label="About Open Beam" {
                    (brand())
                    (crate::today::beam(Some(0.7)))
                    p.tagline { "See what doesn’t add up." }
                    p { "Put two lists side by side. Find what is missing, what differs and what it is worth, then decide each one and keep the reason." }
                    p.quietly { "Your data stays on your own server." }
                }
                main #main { (form) }
            }
        }
    }
}

/// A small standalone page for errors and refusals.
pub fn message_page(status: StatusCode, heading: &str, detail: &str) -> Response {
    page(
        status,
        layout(
            heading,
            None,
            html! {
                section.panel.narrow {
                    h1 { (heading) }
                    p { (detail) }
                    p { a href="/" { "Back to Open Beam" } }
                }
            },
        ),
    )
}

/// Whether an address belongs to programs, which read JSON, not pages.
fn for_programs(path: &str) -> bool {
    ["/api", "/odata"].iter().any(|root| {
        path.strip_prefix(root)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    })
}

pub async fn not_found(uri: Uri) -> Response {
    if for_programs(uri.path()) {
        return feed::error(StatusCode::NOT_FOUND, "There is nothing at this address.");
    }
    message_page(
        StatusCode::NOT_FOUND,
        "Page not found",
        "There is nothing at this address.",
    )
}

/// An address that exists, asked for in a way it does not answer: usually a
/// form's address opened or reloaded as a page.
pub async fn method_not_allowed(uri: Uri) -> Response {
    if for_programs(uri.path()) {
        return feed::error(
            StatusCode::METHOD_NOT_ALLOWED,
            "This address does not accept that method.",
        );
    }
    message_page(
        StatusCode::METHOD_NOT_ALLOWED,
        "This page cannot be opened directly",
        "It only receives a form. Go back and send the form again.",
    )
}

const STYLESHEET: &str = include_str!("../static/app.css");

/// The stylesheet's address, which changes with its content: browsers keep
/// each version for good, and an upgraded server is never shown in the old
/// one's styles.
pub fn stylesheet_href() -> &'static str {
    static HREF: LazyLock<String> = LazyLock::new(|| {
        let digest = Sha256::digest(STYLESHEET);
        let version: String = digest.iter().take(8).map(|byte| format!("{byte:02x}")).collect();
        format!("/static/app.css?v={version}")
    });
    &HREF
}

pub async fn stylesheet() -> Response {
    (
        [
            (CONTENT_TYPE, "text/css; charset=utf-8"),
            (CACHE_CONTROL, "public, max-age=31536000, immutable"),
        ],
        STYLESHEET,
    )
        .into_response()
}

pub async fn logo() -> Response {
    (
        [(CONTENT_TYPE, "image/svg+xml"), (CACHE_CONTROL, "public, max-age=3600")],
        include_str!("../../../assets/logo.svg"),
    )
        .into_response()
}

pub fn role_label(role: Role) -> &'static str {
    match role {
        Role::Admin => "Administrator",
        Role::User => "User",
    }
}

// ------------------------------------------------------------------- access

/// The signed-in visitor, or the redirect that sends them to sign in (or to
/// first-time set-up when no account exists yet).
pub fn require_signed_in(state: &AppState, headers: &HeaderMap) -> Result<Signed, Response> {
    if let Some(signed) = auth::signed_in(state, headers) {
        return Ok(signed);
    }
    let fresh = state.accounts.count().is_ok_and(|count| count == 0);
    Err(redirect(if fresh { "/setup" } else { "/login" }))
}

fn require_admin(state: &AppState, headers: &HeaderMap) -> Result<Signed, Response> {
    let signed = require_signed_in(state, headers)?;
    if signed.session.account.role == Role::Admin {
        Ok(signed)
    } else {
        crate::audit::record(
            "access_denied",
            "refused",
            Some(&signed.session.account),
            None,
            serde_json::json!({ "needs": "administrator" }),
        );
        Err(message_page(
            StatusCode::FORBIDDEN,
            "Administrators only",
            "Your account does not have permission to manage accounts.",
        ))
    }
}

pub fn check_csrf(signed: &Signed, submitted: &str) -> Result<(), Response> {
    if bool::from(submitted.as_bytes().ct_eq(signed.session.csrf.as_bytes())) {
        Ok(())
    } else {
        crate::audit::record(
            "form_token_refused",
            "refused",
            Some(&signed.session.account),
            None,
            serde_json::json!({}),
        );
        Err(message_page(
            StatusCode::FORBIDDEN,
            "Request refused",
            "This form has expired. Go back, reload the page and try again.",
        ))
    }
}

fn account_error_code(error: &AccountError) -> &'static str {
    match error {
        AccountError::InvalidUsername => "username",
        AccountError::InvalidPassword => "password",
        AccountError::WeakPassword => "weak",
        AccountError::UsernameTaken => "taken",
        AccountError::LastAdministrator => "last-admin",
        AccountError::NotFound => "not-found",
        AccountError::InvalidProfile => "profile",
        _ => "failed",
    }
}

pub fn notice(query: &HashMap<String, String>) -> Markup {
    let ok = match query.get("ok").map(String::as_str) {
        Some("created") => Some("Account created."),
        Some("role") => Some("Role updated."),
        Some("enabled") => Some("Account enabled."),
        Some("disabled") => Some("Account disabled. It has been signed out everywhere."),
        Some("reset") => Some("Password reset. That account has been signed out everywhere."),
        Some("password") => Some("Your password has been changed. Other devices have been signed out."),
        Some("profile") => Some("Profile saved."),
        Some("mode") => Some("Interface updated."),
        Some("shared") => Some("Shared."),
        Some("unshared") => Some("No longer shared with that person."),
        Some("deleted") => Some("Dataset deleted."),
        Some("contact-added") => Some("Added to your contacts."),
        Some("contact-removed") => Some("Removed from your contacts."),
        Some("updated") => Some("Updated. The version before is kept under Sharing, in case you need to go back."),
        Some("swapped") => Some("The other version is in use now."),
        Some("discarded") => Some("Draft discarded."),
        Some("check-saved") => Some("Check saved. Open it here whenever the lists have been updated."),
        Some("check-removed") => Some("Check removed. The lists are unchanged."),
        Some("view-saved") => Some("View saved. Find it at the top of this page."),
        Some("view-removed") => Some("View removed. The data is unchanged."),
        Some("token-revoked") => Some("Token revoked. Anything using it can no longer connect."),
        _ => None,
    };
    let error = match query.get("error").map(String::as_str) {
        Some("username") => Some(AccountError::InvalidUsername.to_string()),
        Some("password") => Some(AccountError::InvalidPassword.to_string()),
        Some("weak") => Some(AccountError::WeakPassword.to_string()),
        Some("taken") => Some(AccountError::UsernameTaken.to_string()),
        Some("last-admin") => Some(AccountError::LastAdministrator.to_string()),
        Some("not-found") => Some(AccountError::NotFound.to_string()),
        Some("mismatch") => Some("The two passwords do not match.".to_string()),
        Some("current") => Some("Your current password is not correct.".to_string()),
        Some("role") => Some("Choose a role.".to_string()),
        Some("profile") => Some(AccountError::InvalidProfile.to_string()),
        Some("confirm") => Some("Tick the box to confirm.".to_string()),
        Some("tokens") => Some(AccountError::TooManyTokens.to_string()),
        Some("lines") => Some(
            "The file could not be read that way, so nothing was changed. Is that the row with the column names?"
                .to_string(),
        ),
        Some("name-taken") => Some("That dataset name is already in use. Choose another.".to_string()),
        Some("view") => Some(format!(
            "That view was not saved. Give it a name of up to {} characters; if it has one, choose fewer columns.",
            beam_accounts::MAX_VIEW_NAME_CHARS
        )),
        Some("check") => Some(format!(
            "That check was not saved. Give it a name of up to {} characters.",
            beam_accounts::MAX_VIEW_NAME_CHARS
        )),
        Some("check-gone") => {
            Some("That check no longer works, so nothing was recorded. A list or a column may be gone.".into())
        }
        Some("checks-full") => Some(AccountError::TooMany("saved checks").to_string()),
        Some("views-full") => Some(AccountError::TooMany("saved views").to_string()),
        Some(_) => Some("That did not work. Please try again.".to_string()),
        None => None,
    };
    html! {
        @if let Some(text) = ok { p.notice.ok role="status" { (text) } }
        @if let Some(text) = error { p.notice.error role="alert" { (text) } }
    }
}

/// Runs an account-store call that hashes a password on a blocking thread.
async fn blocking<T: Send + 'static>(
    state: &Arc<AppState>,
    work: impl FnOnce(&AppState) -> Result<T, AccountError> + Send + 'static,
) -> Result<T, AccountError> {
    let state = state.clone();
    tokio::task::spawn_blocking(move || work(&state))
        .await
        .unwrap_or(Err(AccountError::Hashing))
}

fn start_session(state: &AppState, account: &Account, to: &str) -> Response {
    match state.accounts.start_session(account.id) {
        Ok(session) => {
            let mut response = redirect(to);
            response
                .headers_mut()
                .insert(SET_COOKIE, auth::session_cookie(state, &session.token));
            response
        }
        Err(_) => message_page(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Something went wrong",
            "Could not sign you in.",
        ),
    }
}

// ----------------------------------------------------------- set-up, sign-in

#[derive(Deserialize)]
pub struct SetupForm {
    username: String,
    password: String,
    confirm: String,
}

fn setup_page(status: StatusCode, username: &str, error: Option<&str>) -> Response {
    page(
        status,
        front(
            "Set up",
            html! {
                section.panel.narrow {
                    h1 { "Welcome to Open Beam" }
                    p { "Create the administrator account. The administrator adds accounts for everyone else." }
                    @if let Some(error) = error { p.notice.error role="alert" { (error) } }
                    form method="post" action="/setup" {
                        label for="username" { "Username" }
                        input #username name="username" value=(username) required autofocus autocomplete="username"
                            minlength="3" maxlength="32";
                        label for="password" { "Password" }
                        input #password name="password" type="password" required autocomplete="new-password"
                            minlength=(beam_accounts::MIN_PASSWORD_CHARS);
                        p.hint { "At least " (beam_accounts::MIN_PASSWORD_CHARS) " characters. A few unrelated words work well." }
                        label for="confirm" { "Repeat password" }
                        input #confirm name="confirm" type="password" required autocomplete="new-password";
                        button type="submit" { "Create administrator" }
                    }
                }
            },
        ),
    )
}

pub async fn setup_form(State(state): App) -> Response {
    match state.accounts.count() {
        Ok(0) => setup_page(StatusCode::OK, "", None),
        _ => redirect("/login"),
    }
}

pub async fn setup(State(state): App, Form(form): Form<SetupForm>) -> Response {
    if form.password != form.confirm {
        return setup_page(
            StatusCode::BAD_REQUEST,
            &form.username,
            Some("The two passwords do not match."),
        );
    }
    let (username, password) = (form.username.clone(), form.password);
    match blocking(&state, move |s| s.accounts.create_first_admin(&username, &password)).await {
        Ok(account) => start_session(&state, &account, "/"),
        Err(AccountError::AlreadySetUp) => redirect("/login"),
        Err(e) => setup_page(StatusCode::BAD_REQUEST, &form.username, Some(&e.to_string())),
    }
}

#[derive(Deserialize)]
pub struct LoginForm {
    username: String,
    password: String,
}

fn login_page(status: StatusCode, username: &str, error: Option<&str>) -> Response {
    page(
        status,
        front(
            "Sign in",
            html! {
                section.panel.narrow {
                    h1 { "Sign in" }
                    @if let Some(error) = error { p.notice.error role="alert" { (error) } }
                    form method="post" action="/login" {
                        label for="username" { "Username" }
                        input #username name="username" value=(username) required autofocus autocomplete="username";
                        label for="password" { "Password" }
                        input #password name="password" type="password" required autocomplete="current-password";
                        button type="submit" { "Sign in" }
                    }
                    p.hint { "No account? Ask your Open Beam administrator to create one." }
                }
            },
        ),
    )
}

pub async fn login_form(State(state): App, headers: HeaderMap) -> Response {
    if auth::signed_in(&state, &headers).is_some() {
        return redirect("/");
    }
    match state.accounts.count() {
        Ok(0) => redirect("/setup"),
        _ => login_page(StatusCode::OK, "", None),
    }
}

pub async fn login(
    State(state): App,
    peer: Option<axum::extract::Extension<crate::net::Peer>>,
    Form(form): Form<LoginForm>,
) -> Response {
    let from = peer.map(|p| p.0 .0);
    match auth::check_password(&state, &form.username, &form.password, from, "web").await {
        Ok(Some(account)) => start_session(&state, &account, "/"),
        // One message for every failure, so the page does not reveal which usernames exist.
        Ok(None) => login_page(
            StatusCode::UNAUTHORIZED,
            &form.username,
            Some("Incorrect username or password."),
        ),
        Err(refused) => login_page(StatusCode::TOO_MANY_REQUESTS, &form.username, Some(refused.message())),
    }
}

#[derive(Deserialize)]
pub struct CsrfOnly {
    csrf: String,
}

pub async fn logout(State(state): App, headers: HeaderMap, Form(form): Form<CsrfOnly>) -> Response {
    if let Some(signed) = auth::signed_in(&state, &headers) {
        if let Err(response) = check_csrf(&signed, &form.csrf) {
            return response;
        }
        let _ = state.accounts.end_session(&signed.token);
        crate::audit::record(
            "sign_out",
            "success",
            Some(&signed.session.account),
            None,
            serde_json::json!({}),
        );
    }
    let mut response = redirect("/login");
    response.headers_mut().insert(SET_COOKIE, auth::expired_cookie());
    response
}

// ----------------------------------------------------------------- datasets

pub async fn home(State(state): App, Query(query): Query<HashMap<String, String>>, headers: HeaderMap) -> Response {
    let signed = match require_signed_in(&state, &headers) {
        Ok(signed) => signed,
        Err(response) => return response,
    };
    let me = &signed.session.account;
    let entries = catalog::visible(&state, me);
    let drafts = state.accounts.drafts_of(me.id).unwrap_or_default();
    let people = state.accounts.list().unwrap_or_default();
    let owner_name = |id: i64| {
        people
            .iter()
            .find(|a| a.id == id)
            .map_or("someone".to_string(), |a| a.name().to_string())
    };
    let mine: Vec<&catalog::Entry> = entries
        .iter()
        .filter(|e| e.upload.as_ref().is_some_and(|u| u.owner_id == me.id))
        .collect();
    let others: Vec<&catalog::Entry> = entries
        .iter()
        .filter(|e| e.upload.as_ref().is_some_and(|u| u.owner_id != me.id))
        .collect();
    let built_in: Vec<&catalog::Entry> = entries.iter().filter(|e| e.upload.is_none()).collect();
    let feed_url = format!("{}/odata/", feed::base_url(&state, &headers));
    let others_heading = if me.role == Role::Admin {
        "Added by others"
    } else {
        "Shared with you"
    };
    let added = |e: &catalog::Entry| {
        format!(
            "added {}",
            e.upload.as_ref().map_or("", |u| u.created_at.get(..10).unwrap_or(""))
        )
    };
    let from = |e: &catalog::Entry| {
        format!(
            "from {}",
            e.upload
                .as_ref()
                .map_or("someone".to_string(), |u| owner_name(u.owner_id))
        )
    };
    let lanes = [
        stacks::Lane {
            number: "01",
            title: "Yours",
            tone: "lane-mine",
            entries: mine.iter().map(|e| (*e, added(e))).collect(),
        },
        stacks::Lane {
            number: "02",
            title: others_heading,
            tone: "lane-shared",
            entries: others.iter().map(|e| (*e, from(e))).collect(),
        },
        stacks::Lane {
            number: "03",
            title: "Shared with everyone",
            tone: "lane-everyone",
            entries: built_in
                .iter()
                .map(|e| (*e, "Configured by an administrator".to_string()))
                .collect(),
        },
    ];
    let facts = stacks::Facts::read(&state, &entries);
    // Only a dataset this account can see can be picked.
    let picked = query
        .get("pick")
        .and_then(|name| entries.iter().find(|e| e.set.name.eq_ignore_ascii_case(name)));

    let body = html! {
        (notice(&query))
        (crate::today::desk(&state, &signed, &entries, &drafts).await)
        div.section-label.datasets-label {
            h2 { "Datasets" }
            span.count { (entries.len()) }
        }
        @if entries.is_empty() {
            section.panel.empty-state {
                h3 { "Start with your own data" }
                p { "Add a CSV, Excel or Parquet file. You can explore it here, chart it, share it with colleagues, and open it in Excel or Power BI." }
                a.button href="/data/new" { "Add data" }
            }
        }
        div class={ "stacks" @if picked.is_some() { " with-inspector" } } {
            div.lanes { (stacks::lanes(&lanes, &facts, picked.map(|e| e.set.name.as_str()))) }
            @if let Some(entry) = picked { (stacks::inspector(&state, signed.session.account.id, entry, &facts)) }
        }
        details.panel {
            summary { "Use this data in Excel or Power BI" }
            ol {
                li { "In Excel, choose Data > Get Data > From Other Sources > From OData Feed. In Power BI Desktop, choose Get Data > OData feed." }
                li { "Enter this address: " code { (feed_url) } }
                li { "When asked how to sign in, choose " strong { "Basic" } " and enter your Open Beam username. For the password, an API token from Settings is safer than your own password: it can be limited to some datasets, expire, and be revoked." }
            }
            p.hint { "You will see the same datasets there as here. To download one view instead, use " strong { "Download Excel" } " on its page." }
        }
    };
    page(StatusCode::OK, layout("Home", Some(&signed), body))
}

// --------------------------------------------------------------- my account

pub async fn account(State(state): App, Query(query): Query<HashMap<String, String>>, headers: HeaderMap) -> Response {
    let signed = match require_signed_in(&state, &headers) {
        Ok(signed) => signed,
        Err(response) => return response,
    };
    let me = &signed.session.account;
    let csrf = &signed.session.csrf;
    let advanced = me.mode == Mode::Advanced;
    let body = html! {
        h1 { "Settings" }
        (notice(&query))
        section.panel.narrow #interface {
            h2 { "Interface" }
            form method="post" action="/account/mode" {
                input type="hidden" name="csrf" value=(csrf);
                label.choice {
                    input type="radio" name="mode" value="basic" checked[!advanced];
                    span { strong { "Basic." } " Browse, filter, chart, share and download." }
                }
                label.choice {
                    input type="radio" name="mode" value="advanced" checked[advanced];
                    span { strong { "Advanced." } " Adds column choice, more filter conditions, and a live Excel or Power BI connection for the exact view on screen." }
                }
                button type="submit" { "Save" }
            }
            p.hint { "This only changes what you see. It never changes what you are allowed to do." }
        }
        section.panel.narrow {
            h2 { "Profile" }
            p.hint { "How colleagues see you on the People page and when you share data." }
            form method="post" action="/account/profile" {
                input type="hidden" name="csrf" value=(csrf);
                label for="display_name" { "Name" }
                input #display_name name="display_name" value=(me.display_name.as_deref().unwrap_or("")) maxlength=(beam_accounts::MAX_PROFILE_CHARS) autocomplete="name";
                label for="team" { "Team or role" }
                input #team name="team" value=(me.team.as_deref().unwrap_or("")) maxlength=(beam_accounts::MAX_PROFILE_CHARS) autocomplete="organization-title";
                button type="submit" { "Save profile" }
            }
        }
        (tokens_section(&state, &signed, None))
        section.panel.narrow {
            h2 { "Change password" }
            form method="post" action="/account/password" {
                input type="hidden" name="csrf" value=(csrf);
                label for="current" { "Current password" }
                input #current name="current" type="password" required autocomplete="current-password";
                label for="password" { "New password" }
                input #password name="password" type="password" required autocomplete="new-password"
                    minlength=(beam_accounts::MIN_PASSWORD_CHARS);
                label for="confirm" { "Repeat new password" }
                input #confirm name="confirm" type="password" required autocomplete="new-password";
                button type="submit" { "Change password" }
            }
        }
        section.panel.narrow {
            h2 { "Account" }
            dl {
                dt { "Username" } dd { (me.username) }
                dt { "Role" } dd { (role_label(me.role)) }
                dt { "Created" } dd { (me.created_at) " UTC" }
            }
        }
    };
    page(StatusCode::OK, layout("Settings", Some(&signed), body))
}

/// The API tokens part of Settings. `new_secret` is shown only on the page
/// that created it.
fn tokens_section(state: &AppState, signed: &Signed, new_secret: Option<&str>) -> Markup {
    let tokens = state.accounts.tokens(signed.session.account.id).unwrap_or_default();
    let csrf = &signed.session.csrf;
    html! {
        section.panel.narrow #tokens {
            h2 { "API tokens" }
            p.hint { "For tools that connect on your behalf: the API, AI assistants, scripts. A token can read what you can read, nothing more, and can be limited to some datasets and to a time. Send it as " code { "Authorization: Bearer <token>" } ". The " a href="/developers" { "Developers" } " page has code to copy." }
            @if let Some(secret) = new_secret {
                div.notice.ok role="status" {
                    p { strong { "Copy your new token now." } " It will not be shown again." }
                    input.copy readonly value=(secret) aria-label="Your new API token";
                }
            }
            @if !tokens.is_empty() {
                ul.people {
                    @for token in &tokens {
                        li {
                            span {
                                strong { (token.name) }
                                span.muted { " · created " (token.created_at.get(..10).unwrap_or("")) " · " (token.last_used.as_deref().map_or("never used".to_string(), |t| format!("last used {}", t.get(..16).unwrap_or(t))))
                                    " · " (token.expires_at.as_deref().map_or("never expires".to_string(), |t| format!("expires {}", t.get(..10).unwrap_or(t)))) }
                                span.hint { (token.datasets.as_ref().map_or("Reads every dataset you can read.".to_string(), |d| format!("Reads only {}.", d.join(", ")))) }
                            }
                            form.row method="post" action={ "/account/tokens/" (token.id) "/revoke" } {
                                input type="hidden" name="csrf" value=(csrf);
                                button.quiet type="submit" { "Revoke" }
                            }
                        }
                    }
                }
            }
            form method="post" action="/account/tokens" {
                input type="hidden" name="csrf" value=(csrf);
                label for="token_name" { "New token name" }
                input #token_name name="name" required maxlength=(beam_accounts::MAX_PROFILE_CHARS) placeholder="for example: Claude on my laptop";
                label for="token_days" { "Expires" }
                select #token_days name="days" {
                    @for (value, label) in TOKEN_LIFETIMES {
                        option value=(value) selected[*value == "90"] { (label) }
                    }
                }
                @let readable = crate::catalog::visible(state, &signed.session.account);
                @if !readable.is_empty() {
                    details {
                        summary { "Limit to some datasets" }
                        p.hint { "Tick the datasets this token may read. Leave all unticked for every dataset you can read." }
                        @for entry in &readable {
                            label.check { input type="checkbox" name="dataset" value=(entry.set.name); (entry.set.name) }
                        }
                    }
                }
                button type="submit" { "Create token" }
            }
        }
    }
}

/// How long a new token may last: form value, label. A limit is the
/// default, so a token forgotten in a script stops working by itself.
const TOKEN_LIFETIMES: &[(&str, &str)] = &[
    ("30", "in 30 days"),
    ("90", "in 90 days"),
    ("365", "in a year"),
    ("never", "never"),
];

/// Creates a token and shows its secret once, on this response only.
pub async fn create_token(State(state): App, headers: HeaderMap, Form(pairs): Form<Vec<(String, String)>>) -> Response {
    let signed = match require_signed_in(&state, &headers) {
        Ok(signed) => signed,
        Err(response) => return response,
    };
    let field = |key: &str| pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str());
    if let Err(response) = check_csrf(&signed, field("csrf").unwrap_or("")) {
        return response;
    }
    let name = field("name").unwrap_or("");
    let days = match field("days") {
        Some("never") => None,
        Some(text) if TOKEN_LIFETIMES.iter().any(|(v, _)| *v == text) => text.parse().ok(),
        // An old form, or a tool posting it, keeps the safer default.
        _ => Some(90),
    };
    // Only datasets this account can read now may be named.
    let readable = crate::catalog::visible(&state, &signed.session.account);
    let ticked: Vec<String> = pairs
        .iter()
        .filter(|(k, _)| k == "dataset")
        .map(|(_, v)| v.clone())
        .collect();
    if ticked.iter().any(|n| !readable.iter().any(|e| e.set.name == *n)) {
        return redirect("/account?error=not-found#tokens");
    }
    let datasets = (!ticked.is_empty()).then_some(ticked);
    let created = state
        .accounts
        .create_scoped_token(signed.session.account.id, name, days, datasets.as_deref());
    crate::audit::record(
        "token_created",
        if created.is_ok() { "success" } else { "failure" },
        Some(&signed.session.account),
        None,
        serde_json::json!({
            "token_id": created.as_ref().ok().map(|(token, _)| token.id),
            "name": name,
            "expires_in_days": days,
            "datasets": datasets,
        }),
    );
    match created {
        Ok((_, secret)) => {
            let body = html! {
                h1 { "Settings" }
                (tokens_section(&state, &signed, Some(&secret)))
                p { a href="/account" { "Back to all settings" } }
            };
            page(StatusCode::OK, layout("API token created", Some(&signed), body))
        }
        Err(AccountError::TooManyTokens) => redirect("/account?error=tokens#tokens"),
        Err(e) => redirect(&format!("/account?error={}#tokens", account_error_code(&e))),
    }
}

pub async fn revoke_token(
    State(state): App,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Form(form): Form<CsrfOnly>,
) -> Response {
    let signed = match require_signed_in(&state, &headers) {
        Ok(signed) => signed,
        Err(response) => return response,
    };
    if let Err(response) = check_csrf(&signed, &form.csrf) {
        return response;
    }
    let revoked = state.accounts.revoke_token(signed.session.account.id, id);
    crate::audit::record(
        "token_revoked",
        if revoked.is_ok() { "success" } else { "failure" },
        Some(&signed.session.account),
        None,
        serde_json::json!({ "token_id": id }),
    );
    match revoked {
        Ok(()) => redirect("/account?ok=token-revoked#tokens"),
        Err(_) => redirect("/account?error=not-found#tokens"),
    }
}

#[derive(Deserialize)]
pub struct ModeForm {
    csrf: String,
    mode: String,
}

pub async fn set_mode(State(state): App, headers: HeaderMap, Form(form): Form<ModeForm>) -> Response {
    let signed = match require_signed_in(&state, &headers) {
        Ok(signed) => signed,
        Err(response) => return response,
    };
    if let Err(response) = check_csrf(&signed, &form.csrf) {
        return response;
    }
    let Some(mode) = Mode::parse(&form.mode) else {
        return redirect("/account?error=failed");
    };
    match state.accounts.set_mode(signed.session.account.id, mode) {
        Ok(()) => redirect("/account?ok=mode"),
        Err(e) => redirect(&format!("/account?error={}", account_error_code(&e))),
    }
}

#[derive(Deserialize)]
pub struct ProfileForm {
    csrf: String,
    display_name: String,
    team: String,
}

pub async fn set_profile(State(state): App, headers: HeaderMap, Form(form): Form<ProfileForm>) -> Response {
    let signed = match require_signed_in(&state, &headers) {
        Ok(signed) => signed,
        Err(response) => return response,
    };
    if let Err(response) = check_csrf(&signed, &form.csrf) {
        return response;
    }
    match state
        .accounts
        .set_profile(signed.session.account.id, &form.display_name, &form.team)
    {
        Ok(()) => redirect("/account?ok=profile"),
        Err(e) => redirect(&format!("/account?error={}", account_error_code(&e))),
    }
}

#[derive(Deserialize)]
pub struct ChangePasswordForm {
    csrf: String,
    current: String,
    password: String,
    confirm: String,
}

pub async fn change_password(State(state): App, headers: HeaderMap, Form(form): Form<ChangePasswordForm>) -> Response {
    let signed = match require_signed_in(&state, &headers) {
        Ok(signed) => signed,
        Err(response) => return response,
    };
    if let Err(response) = check_csrf(&signed, &form.csrf) {
        return response;
    }
    if form.password != form.confirm {
        return redirect("/account?error=mismatch");
    }
    let me = signed.session.account.clone();
    match auth::check_password(&state, &me.username, &form.current, None, "reauthenticate").await {
        Ok(Some(_)) => {}
        _ => return redirect("/account?error=current"),
    }
    let (id, password) = (me.id, form.password);
    let result = blocking(&state, move |s| s.accounts.set_password(id, &password)).await;
    changed(
        &signed,
        "change_own_password",
        serde_json::json!({ "account_id": id }),
        &result,
    );
    match result {
        Ok(()) => {
            state.guard.forget_verified();
            // Changing the password ended every session, including this one.
            start_session(&state, &me, "/account?ok=password")
        }
        Err(e) => redirect(&format!("/account?error={}", account_error_code(&e))),
    }
}

// ------------------------------------------------------- account management

pub async fn accounts(State(state): App, Query(query): Query<HashMap<String, String>>, headers: HeaderMap) -> Response {
    let signed = match require_admin(&state, &headers) {
        Ok(signed) => signed,
        Err(response) => return response,
    };
    let list = state.accounts.list().unwrap_or_default();
    let csrf = &signed.session.csrf;
    let body = html! {
        h1 { "Accounts" }
        (notice(&query))
        section.panel {
            h2 { "Add an account" }
            (crate::learn::spot("accounts", "enter a username and a first password, choose the role, then Add account."))
            form.inline method="post" action="/admin/accounts" {
                input type="hidden" name="csrf" value=(csrf);
                div { label for="new-username" { "Username" }
                    input #new-username name="username" required minlength="3" maxlength="32" autocomplete="off"; }
                div { label for="new-password" { "Temporary password" }
                    input #new-password name="password" type="password" required autocomplete="new-password"
                        minlength=(beam_accounts::MIN_PASSWORD_CHARS); }
                div { label for="new-role" { "Role" }
                    select #new-role name="role" {
                        option value="user" { "User: reads datasets" }
                        option value="admin" { "Administrator: also manages accounts" }
                    } }
                button type="submit" { "Add account" }
            }
            p.hint { "Give the person their username and temporary password privately, and ask them to change it in Settings." }
        }
        div.tablewrap tabindex="0" role="region" aria-label="Accounts" {
            table.accounts {
                thead { tr { th { "Username" } th { "Role" } th { "Status" } th { "Last sign-in (UTC)" } th { "Reset password" } } }
                tbody {
                    @for account in &list {
                        tr {
                            td { (account.username) @if account.id == signed.session.account.id { " " span.badge { "you" } } }
                            td {
                                form.row method="post" action={ "/admin/accounts/" (account.id) "/role" } {
                                    input type="hidden" name="csrf" value=(csrf);
                                    select name="role" aria-label={ "Role for " (account.username) } {
                                        option value="user" selected[account.role == Role::User] { "User" }
                                        option value="admin" selected[account.role == Role::Admin] { "Administrator" }
                                    }
                                    button.quiet type="submit" { "Save" }
                                }
                            }
                            td {
                                form.row method="post" action={ "/admin/accounts/" (account.id) "/active" } {
                                    input type="hidden" name="csrf" value=(csrf);
                                    input type="hidden" name="active" value=(if account.active { "false" } else { "true" });
                                    span class=(if account.active { "status on" } else { "status off" }) { (if account.active { "Active" } else { "Disabled" }) }
                                    button.quiet type="submit" { (if account.active { "Disable" } else { "Enable" }) }
                                }
                            }
                            td { (account.last_sign_in.as_deref().unwrap_or("Never")) }
                            td {
                                form.row method="post" action={ "/admin/accounts/" (account.id) "/password" } {
                                    input type="hidden" name="csrf" value=(csrf);
                                    input name="password" type="password" required autocomplete="new-password"
                                        minlength=(beam_accounts::MIN_PASSWORD_CHARS)
                                        aria-label={ "New password for " (account.username) } placeholder="new password";
                                    button.quiet type="submit" { "Reset" }
                                }
                            }
                        }
                    }
                }
            }
        }
    };
    page(StatusCode::OK, layout("Accounts", Some(&signed), body))
}

/// Shared tail of every account-management action.
/// Records an account change made by `by` to `target`.
fn changed(by: &Signed, action: &str, target: serde_json::Value, result: &Result<(), AccountError>) {
    let outcome = if result.is_ok() { "success" } else { "failure" };
    crate::audit::record(
        "account_change",
        outcome,
        Some(&by.session.account),
        None,
        serde_json::json!({ "action": action, "target": target }),
    );
}

fn after_change(state: &AppState, result: Result<(), AccountError>, ok: &str) -> Response {
    state.guard.forget_verified();
    match result {
        Ok(()) => redirect(&format!("/admin/accounts?ok={ok}")),
        Err(e) => redirect(&format!("/admin/accounts?error={}", account_error_code(&e))),
    }
}

fn admin_post(state: &AppState, headers: &HeaderMap, csrf: &str) -> Result<Signed, Response> {
    let signed = require_admin(state, headers)?;
    check_csrf(&signed, csrf)?;
    Ok(signed)
}

#[derive(Deserialize)]
pub struct CreateAccountForm {
    csrf: String,
    username: String,
    password: String,
    role: String,
}

pub async fn create_account(State(state): App, headers: HeaderMap, Form(form): Form<CreateAccountForm>) -> Response {
    let signed = match admin_post(&state, &headers, &form.csrf) {
        Ok(signed) => signed,
        Err(response) => return response,
    };
    let Some(role) = Role::parse(&form.role) else {
        return redirect("/admin/accounts?error=role");
    };
    let username = form.username.clone();
    let result = blocking(&state, move |s| {
        s.accounts.create(&form.username, &form.password, role).map(|_| ())
    })
    .await;
    changed(
        &signed,
        "create",
        serde_json::json!({ "username": username, "role": role.as_str() }),
        &result,
    );
    after_change(&state, result, "created")
}

#[derive(Deserialize)]
pub struct RoleForm {
    csrf: String,
    role: String,
}

pub async fn set_role(
    State(state): App,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Form(form): Form<RoleForm>,
) -> Response {
    let signed = match admin_post(&state, &headers, &form.csrf) {
        Ok(signed) => signed,
        Err(response) => return response,
    };
    let Some(role) = Role::parse(&form.role) else {
        return redirect("/admin/accounts?error=role");
    };
    let result = state.accounts.set_role(id, role);
    changed(
        &signed,
        "set_role",
        serde_json::json!({ "account_id": id, "role": role.as_str() }),
        &result,
    );
    after_change(&state, result, "role")
}

#[derive(Deserialize)]
pub struct ActiveForm {
    csrf: String,
    active: bool,
}

pub async fn set_active(
    State(state): App,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Form(form): Form<ActiveForm>,
) -> Response {
    let signed = match admin_post(&state, &headers, &form.csrf) {
        Ok(signed) => signed,
        Err(response) => return response,
    };
    let ok = if form.active { "enabled" } else { "disabled" };
    let result = state.accounts.set_active(id, form.active);
    changed(&signed, ok, serde_json::json!({ "account_id": id }), &result);
    after_change(&state, result, ok)
}

#[derive(Deserialize)]
pub struct ResetForm {
    csrf: String,
    password: String,
}

pub async fn reset_password(
    State(state): App,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Form(form): Form<ResetForm>,
) -> Response {
    let signed = match admin_post(&state, &headers, &form.csrf) {
        Ok(signed) => signed,
        Err(response) => return response,
    };
    let result = blocking(&state, move |s| s.accounts.set_password(id, &form.password)).await;
    changed(
        &signed,
        "reset_password",
        serde_json::json!({ "account_id": id }),
        &result,
    );
    if result.is_ok() && id == signed.session.account.id {
        // An administrator who resets their own password stays signed in.
        state.guard.forget_verified();
        return start_session(&state, &signed.session.account, "/admin/accounts?ok=reset");
    }
    after_change(&state, result, "reset")
}
