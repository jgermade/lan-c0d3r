//! The HTTP server: the API under `/api`, the embedded UI everywhere else.

pub mod api;
#[allow(dead_code)] // its constants are also used by build.rs
pub mod asset_meta;
pub mod assets;
pub mod auth;
mod ci;
mod drops;
mod events;
mod files;
pub mod guard;
mod host;
mod integrations;
mod passkeys;
pub mod profiles;
mod resources;
pub mod screen;
pub mod sessions;
pub mod static_files;
pub mod terminal;
pub mod tunnel;
mod tunnel_passkeys;
pub mod updates;

use std::time::Instant;

use axum::Router;
use axum::extract::Request;
use axum::http::{HeaderMap, Method, Uri};
use axum::middleware::{self, Next};
use axum::response::Response;

pub use api::AppState;
pub use assets::Assets;
pub use guard::AccessPolicy;
pub use host::monitor;

/// The whole application, as one listener serves it. Every request passes
/// the Host and Origin checks first, then API requests need a device.
pub fn router(assets: Assets, state: AppState, policy: AccessPolicy) -> Router {
    let gate = auth::Gate {
        auth: state.auth.clone(),
        via: policy.via(),
        origin: policy.tunnel_origin(),
        passkeys: state.tunnel_passkeys.clone(),
        strangers: Default::default(),
    };
    let via = policy.via();
    let db = state.db.clone();
    Router::new()
        .nest("/api", api::router(state))
        .fallback(move |method: Method, uri: Uri, headers: HeaderMap| {
            let db = db.clone();
            async move {
                let endpoint = if via == crate::auth::Via::Tunnel
                    && static_files::resolve(&assets, uri.path())
                        .is_some_and(|asset| asset.content_type.starts_with("text/html"))
                {
                    db.tunnel_settings()
                        .await
                        .ok()
                        .flatten()
                        .and_then(|settings| {
                            static_files::intergate_renew_endpoint(&settings, &headers)
                        })
                } else {
                    None
                };
                static_files::serve_with_renew_endpoint(
                    &assets,
                    &method,
                    uri.path(),
                    &headers,
                    endpoint.as_deref(),
                )
            }
        })
        .layer(middleware::from_fn_with_state(gate, auth::middleware))
        .layer(middleware::from_fn_with_state(policy, guard::middleware))
        .layer(middleware::from_fn(log_request))
}

/// What the tunnel serves: the same application, for the tunnel's public
/// host name only (`AccessPolicy::tunnel`).
pub fn tunnel_router(assets: Assets, state: AppState) -> crate::tunnel::RouterFor {
    std::sync::Arc::new(move |host: &str| router(assets, state.clone(), AccessPolicy::tunnel(host)))
}

/// Serves `router` on `listener` (plain TCP in tests, TLS on the LAN) until
/// `shutdown` completes.
pub async fn serve<L>(
    listener: L,
    router: Router,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> std::io::Result<()>
where
    L: axum::serve::Listener,
    L::Addr: std::fmt::Debug,
{
    axum::serve(listener, router)
        .with_graceful_shutdown(shutdown)
        .await
}

async fn log_request(request: Request, next: Next) -> Response {
    let method = request.method().clone();
    let path = request.uri().path().to_owned();
    let started = Instant::now();
    let response = next.run(request).await;
    tracing::debug!(
        %method,
        path,
        status = response.status().as_u16(),
        elapsed_us = started.elapsed().as_micros() as u64,
        "request"
    );
    response
}
