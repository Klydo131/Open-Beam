//! Saved views: a person's own names for ways of looking at a dataset.
//!
//! A view is already described by its address (see [`crate::table`]), so
//! saving one keeps that address under a name. Nothing about the data is
//! kept, and opening a view goes through the same checks as typing its
//! address: it can never show more than its owner may see now.

use crate::app::AppState;
use crate::catalog;
use crate::table::{view_query, TableQuery};
use crate::web::{check_csrf, message_page, redirect, require_signed_in};
use axum::extract::{Form, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use beam_accounts::{AccountError, SavedView, MAX_VIEW_NAME_CHARS};
use beam_odata::EntitySet;
use maud::{html, Markup};
use serde::Deserialize;
use std::sync::Arc;

type App = State<Arc<AppState>>;

pub fn address(dataset: &str, view: &SavedView) -> String {
    format!("/datasets/{dataset}?{}", view.settings)
}

/// Links to the views this person saved on the dataset; `here` is the view
/// on screen, as [`view_query`] writes it.
pub fn links(set: &EntitySet, saved: &[SavedView], here: &str) -> Markup {
    html! {
        @if !saved.is_empty() {
            nav.saved-views aria-label="Your saved views" {
                span { "Your views" }
                @for view in saved {
                    a.quiet href=(address(&set.name, view)) aria-current=[(view.settings == here).then_some("true")] { (view.name) }
                }
            }
        }
    }
}

/// Offers to save the view on screen, or to remove it when it is saved.
pub fn save_or_remove(set: &EntitySet, saved: &[SavedView], here: &str, works: bool, csrf: &str) -> Markup {
    let mut same = saved.iter().filter(|view| view.settings == here).peekable();
    html! {
        @if same.peek().is_some() {
            @for view in same {
                form.filter method="post" action={ "/datasets/" (set.name) "/views/" (view.id) "/remove" } {
                    input type="hidden" name="csrf" value=(csrf);
                    span { "This is your saved view " strong { (view.name) } "." }
                    button.quiet type="submit" { "Remove this view" }
                }
            }
        } @else if works && !here.is_empty() {
            form.filter method="post" action={ "/datasets/" (set.name) "/views" } {
                input type="hidden" name="csrf" value=(csrf);
                input type="hidden" name="settings" value=(here);
                label for="view-name" { "Save this view as" }
                input #view-name name="name" required maxlength=(MAX_VIEW_NAME_CHARS) autocomplete="off" aria-describedby="view-hint";
                button.quiet type="submit" { "Save view" }
                span.hint #view-hint { "Only you see it. A name you already use is replaced." }
            }
        }
    }
}

#[derive(Deserialize)]
pub struct SaveForm {
    csrf: String,
    name: String,
    settings: String,
}

pub async fn save(
    State(state): App,
    Path(name): Path<String>,
    headers: HeaderMap,
    Form(form): Form<SaveForm>,
) -> Response {
    let signed = match require_signed_in(&state, &headers) {
        Ok(signed) => signed,
        Err(response) => return response,
    };
    if let Err(response) = check_csrf(&signed, &form.csrf) {
        return response;
    }
    let account = &signed.session.account;
    let Some(entry) = catalog::find(&state, account, &name) else {
        return message_page(
            StatusCode::NOT_FOUND,
            "Dataset not found",
            "There is no dataset with that name.",
        );
    };
    let dataset = &entry.set.name;
    // Written again by our own code, so only a view's settings are kept, in
    // the one form the Table view compares them in.
    let pairs: Vec<(String, String)> = form_urlencoded::parse(form.settings.as_bytes()).into_owned().collect();
    let settings = view_query(&TableQuery::from_pairs(&pairs), 1, None);
    if settings.is_empty() {
        return redirect(&format!("/datasets/{dataset}"));
    }
    let outcome = match state.accounts.save_view(account.id, dataset, &form.name, &settings) {
        Ok(()) => "ok=view-saved",
        Err(AccountError::InvalidText) => "error=view",
        Err(AccountError::TooMany(_)) => "error=views-full",
        Err(_) => "error=failed",
    };
    redirect(&format!("/datasets/{dataset}?{settings}&{outcome}"))
}

#[derive(Deserialize)]
pub struct RemoveForm {
    csrf: String,
}

pub async fn remove(
    State(state): App,
    Path((name, id)): Path<(String, i64)>,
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
    let account = &signed.session.account;
    let Some(entry) = catalog::find(&state, account, &name) else {
        return message_page(
            StatusCode::NOT_FOUND,
            "Dataset not found",
            "There is no dataset with that name.",
        );
    };
    let outcome = match state.accounts.remove_view(account.id, &entry.set.name, id) {
        Ok(()) => "ok=view-removed",
        Err(_) => "error=failed",
    };
    redirect(&format!("/datasets/{}?{outcome}", entry.set.name))
}
