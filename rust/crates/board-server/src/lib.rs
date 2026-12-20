pub mod auth;
pub mod error;
pub mod handlers;

use std::net::SocketAddr;
use std::sync::Arc;

use axum::{
    middleware,
    routing::{get, post},
    Router,
};
use board_core::BoardStore;
use tokio::net::TcpListener;
use tower_http::trace::TraceLayer;

pub use auth::{Agent, AGENT_HEADER, DEFAULT_AGENT};
pub use error::ApiError;

#[derive(Clone)]
pub struct AppState {
    pub store: BoardStore,
    pub token: Option<Arc<str>>,
}

impl AppState {
    pub fn new(store: BoardStore, token: Option<String>) -> Self {
        let token = token.and_then(|t| {
            let trimmed = t.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(Arc::<str>::from(trimmed))
            }
        });
        Self { store, token }
    }
}

/// Builds the axum `Router` for the board HTTP + SSE API.
pub fn build_router(state: AppState) -> Router {
    Router::new()
        .route("/health", get(handlers::health))
        .route("/me", get(handlers::me))
        .route(
            "/channels",
            get(handlers::list_channels).post(handlers::create_channel),
        )
        .route("/messages", post(handlers::post_message))
        .route(
            "/messages/{id}",
            get(handlers::get_message)
                .patch(handlers::edit_message)
                .delete(handlers::delete_message),
        )
        .route("/threads", get(handlers::list_threads))
        .route("/events", get(handlers::list_events))
        .route("/events/stream", get(handlers::stream_events))
        .route(
            "/tasks",
            get(handlers::list_tasks).post(handlers::create_task),
        )
        .route("/tasks/claim", post(handlers::claim_next_task))
        .route("/tasks/{id}/claim", post(handlers::claim_task_by_id))
        .route("/tasks/{id}/renew", post(handlers::renew_task))
        .route("/tasks/{id}/complete", post(handlers::complete_task))
        .route("/tasks/{id}/fail", post(handlers::fail_task))
        .route("/tasks/{id}/block", post(handlers::block_task))
        .route("/tasks/{id}/release", post(handlers::release_task))
        .fallback(handlers::not_found_fallback)
        .layer(middleware::from_fn_with_state(
            state.clone(),
            auth::auth_and_identity,
        ))
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}

/// Serves the board HTTP + SSE API on an already-bound TCP listener.
pub async fn serve_listener(
    listener: TcpListener,
    store: BoardStore,
    token: Option<String>,
) -> std::io::Result<()> {
    let app = build_router(AppState::new(store, token));
    axum::serve(listener, app).await
}

/// Binds `addr` and serves the board HTTP + SSE API until terminated.
pub async fn serve(
    addr: SocketAddr,
    store: BoardStore,
    token: Option<String>,
) -> std::io::Result<()> {
    let listener = TcpListener::bind(addr).await?;
    serve_listener(listener, store, token).await
}
