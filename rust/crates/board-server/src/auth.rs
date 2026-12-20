use axum::{
    extract::{Request, State},
    http::{header::AUTHORIZATION, HeaderMap, Method},
    middleware::Next,
    response::{IntoResponse, Response},
};

use crate::{error::ApiError, AppState};

pub const AGENT_HEADER: &str = "x-board-agent";
pub const DEFAULT_AGENT: &str = "anonymous";

/// Authenticated/identified agent extracted from the `X-Board-Agent` header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Agent(pub String);

impl Agent {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let mut diff = (a.len() ^ b.len()) as u8;
    let max_len = a.len().max(b.len());
    for i in 0..max_len {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        diff |= x ^ y;
    }
    diff == 0
}

fn extract_bearer_token(headers: &HeaderMap) -> Option<&str> {
    let raw = headers.get(AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = raw.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let token = token.trim();
    if token.is_empty() {
        return None;
    }
    Some(token)
}

fn extract_agent(headers: &HeaderMap) -> Result<Agent, ApiError> {
    let Some(header) = headers.get(AGENT_HEADER) else {
        return Ok(Agent(DEFAULT_AGENT.to_owned()));
    };
    let raw = header
        .to_str()
        .map_err(|_| ApiError::invalid_input("X-Board-Agent header must be valid ASCII/UTF-8"))?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(Agent(DEFAULT_AGENT.to_owned()));
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return Err(ApiError::invalid_input(
            "X-Board-Agent header cannot contain control characters",
        ));
    }
    Ok(Agent(trimmed.to_owned()))
}

/// Middleware that enforces optional bearer authentication and inserts `Agent` into request extensions.
pub async fn auth_and_identity(
    State(state): State<AppState>,
    mut req: Request,
    next: Next,
) -> Response {
    let is_health = req.method() == Method::GET && req.uri().path() == "/health";
    let is_options = req.method() == Method::OPTIONS;

    if !is_health && !is_options {
        if let Some(expected) = state.token.as_deref() {
            match extract_bearer_token(req.headers()) {
                Some(provided) if constant_time_eq(provided.as_bytes(), expected.as_bytes()) => {}
                Some(_) => {
                    return ApiError::unauthorized("invalid bearer token").into_response();
                }
                None => {
                    return ApiError::unauthorized("missing or malformed bearer token")
                        .into_response();
                }
            }
        }
    }

    let agent = match extract_agent(req.headers()) {
        Ok(agent) => agent,
        Err(err) => return err.into_response(),
    };
    req.extensions_mut().insert(agent);

    next.run(req).await
}
