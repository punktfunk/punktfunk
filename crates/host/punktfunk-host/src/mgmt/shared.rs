//! Shared management-API plumbing: [`ApiError`] envelope, [`api_error`], [`ApiJson`].
//!
//! Every non-2xx body is [`ApiError`]. [`ApiJson`] rewraps axum JSON rejections
//! so that contract holds. Handler modules `use super::shared::*` for the
//! axum/serde/utoipa prelude.

use axum::extract::Request;
use std::collections::BTreeMap;

pub(crate) use super::MgmtState;
pub(crate) use axum::extract::{Path, Query, State};
pub(crate) use axum::http::StatusCode;
pub(crate) use axum::response::{IntoResponse, Response};
pub(crate) use axum::Json;
pub(crate) use serde::{Deserialize, Serialize};
pub(crate) use std::sync::Arc;
pub(crate) use utoipa::ToSchema;

/// Envelope for every non-2xx body.
///
/// A sentence written for a person carries `code`: an app words it as the host message
/// `apierr_<code>` with `params`, and shows `error` for a code it does not know. Without
/// `code`, `error` is developer text and an app words the failure itself.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq)]
pub(crate) struct ApiError {
    /// The sentence in English, or developer text when `code` is absent.
    pub(crate) error: String,
    /// The sentence's id: the message `apierr_<code>` in the host's messages.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) code: Option<String>,
    /// The values of that message's placeholders, by name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) params: Option<BTreeMap<String, String>>,
}

/// The code of a sentence for a person, carried to the place that answers with it: the host
/// message `apierr_<code>`. A literal code is written here, so that a test finds it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Code(pub(crate) &'static str);

impl ApiError {
    /// A sentence for a person, named by its code alone: `error` is the English of the message
    /// `apierr_<code>`, the code itself where a host has no such message.
    pub(crate) fn coded(code: &str) -> Self {
        Self {
            error: english(code, &BTreeMap::new()).unwrap_or_else(|| code.to_string()),
            code: Some(code.to_string()),
            params: None,
        }
    }

    /// Developer text, which an app does not word.
    pub(crate) fn plain(text: impl Into<String>) -> Self {
        Self {
            error: text.into(),
            code: None,
            params: None,
        }
    }

    /// Fills the placeholder `name`, in `error` too.
    pub(crate) fn param(mut self, name: &str, value: impl ToString) -> Self {
        let params = self.params.get_or_insert_with(BTreeMap::new);
        params.insert(name.to_string(), value.to_string());
        if let Some(said) = self.code.as_deref().and_then(|c| english(c, params)) {
            self.error = said;
        }
        self
    }

    pub(crate) fn respond(self, status: StatusCode) -> Response {
        (status, Json(self)).into_response()
    }
}

/// The English of the host message `apierr_<code>` filled with `params`, whatever language the
/// host runs in. `None` for a code with no message. A `count` param picks the plural form.
pub(crate) fn english(code: &str, params: &BTreeMap<String, String>) -> Option<String> {
    pf_l10n::with_language("en", || {
        let message = pf_l10n::get(&format!("apierr_{code}"))?;
        let args: Vec<(&str, &dyn std::fmt::Display)> = params
            .iter()
            .map(|(name, value)| (name.as_str(), value as &dyn std::fmt::Display))
            .collect();
        let count = params.get("count").and_then(|n| n.parse::<u64>().ok());
        Some(match count {
            Some(n) => message.format_count(n, &args),
            None => message.format(&args),
        })
    })
}

/// A sentence for a person whose cause is an error chain: the chain goes to the log.
pub(crate) fn api_error_logged(
    status: StatusCode,
    code: &str,
    e: &dyn std::fmt::Display,
) -> Response {
    tracing::warn!(code, error = %e, "management request failed");
    api_error_coded(status, code)
}

/// The generic 500 for a failure whose only text is an error chain: the chain goes to the log.
pub(crate) fn host_error(what: &str, e: &dyn std::fmt::Display) -> Response {
    tracing::warn!(error = %e, "{what}");
    api_error_coded(StatusCode::INTERNAL_SERVER_ERROR, "host_error")
}

/// Bulk-unpair result, shared by `/clients` and `/native/clients`.
///
/// A count, not 204: unpair-everything is idempotent, and the operator still
/// needs to know whether that was three devices or none.
#[derive(Serialize, ToSchema)]
pub(crate) struct UnpairAllResult {
    #[schema(example = 3)]
    pub(crate) unpaired: u32,
}

/// Developer text: a request the console never sends, a stale id, plumbing.
pub(crate) fn api_error(status: StatusCode, message: &str) -> Response {
    ApiError::plain(message).respond(status)
}

/// A sentence for a person, with no placeholders: the message `apierr_<code>`.
pub(crate) fn api_error_coded(status: StatusCode, code: &str) -> Response {
    ApiError::coded(code).respond(status)
}

/// How long an answer waits for work that may take minutes, a folder's ACL on a large Windows tree
/// or an install, before it says 202. The console's server gives a request two minutes, and the
/// proxy to a seat's host 30 s.
pub(super) const ANSWER_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// Runs `f` off the async worker. A worker that never finishes is logged and answers 500
/// `apierr_worker_<worker>_stopped`; the panic text stays in the log.
pub(super) async fn blocking<T, F>(worker: &'static str, f: F) -> Result<T, Response>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(f).await.map_err(|e| {
        tracing::error!(worker, error = %e, "management worker did not finish");
        worker_stopped(worker)
    })
}

/// The 500 for the management worker `worker` that never finished. A worker with no message
/// answers the generic 500.
pub(super) fn worker_stopped(worker: &str) -> Response {
    let code = format!("worker_{worker}_stopped");
    if english(&code, &BTreeMap::new()).is_none() {
        return host_error("management worker has no message", &worker);
    }
    api_error_coded(StatusCode::INTERNAL_SERVER_ERROR, &code)
}

/// `axum::Json` that rewraps rejections (400/422/415) in [`ApiError`].
pub(crate) struct ApiJson<T>(pub(crate) T);

impl<S, T> axum::extract::FromRequest<S> for ApiJson<T>
where
    Json<T>: axum::extract::FromRequest<S, Rejection = axum::extract::rejection::JsonRejection>,
    S: Send + Sync,
{
    type Rejection = Response;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        match Json::<T>::from_request(req, state).await {
            Ok(Json(value)) => Ok(ApiJson(value)),
            Err(rejection) => Err(api_error(rejection.status(), &rejection.body_text())),
        }
    }
}
