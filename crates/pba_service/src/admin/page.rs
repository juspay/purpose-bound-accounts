//! Helpers every admin page uses: rendering a template, and the path of an
//! admin page under the service's path prefix.

use askama::Template;
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Response};

use crate::AppState;

pub(super) fn render<T: Template>(tmpl: T) -> Response {
    match tmpl.render() {
        Ok(html) => Html(html).into_response(),
        Err(e) => {
            tracing::error!("Template render error: {e}");
            (StatusCode::INTERNAL_SERVER_ERROR, "Template render error").into_response()
        }
    }
}

pub(super) fn prefixed(state: &AppState, path: &str) -> String {
    format!("{}{path}", state.path_prefix)
}
