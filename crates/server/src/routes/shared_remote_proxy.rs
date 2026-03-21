use axum::{
    Router,
    body::{Body, Bytes},
    extract::{Path, State},
    http::{HeaderMap, HeaderName, Method, Response, StatusCode, Uri},
    routing::any,
};
use deployment::Deployment;
use reqwest::Client;
use services::services::remote_client::RemoteClientError;

use crate::{DeploymentImpl, error::ApiError};

pub fn router() -> Router<DeploymentImpl> {
    Router::new()
        .route("/shared-remote", any(proxy_root))
        .route("/shared-remote/{*path}", any(proxy_path))
}

async fn proxy_root(
    State(deployment): State<DeploymentImpl>,
    method: Method,
    headers: HeaderMap,
    uri: Uri,
    body: Bytes,
) -> Result<Response<Body>, ApiError> {
    proxy_request(deployment, method, headers, uri, body, String::new()).await
}

async fn proxy_path(
    State(deployment): State<DeploymentImpl>,
    Path(path): Path<String>,
    method: Method,
    headers: HeaderMap,
    uri: Uri,
    body: Bytes,
) -> Result<Response<Body>, ApiError> {
    proxy_request(deployment, method, headers, uri, body, path).await
}

async fn proxy_request(
    deployment: DeploymentImpl,
    method: Method,
    headers: HeaderMap,
    uri: Uri,
    body: Bytes,
    path: String,
) -> Result<Response<Body>, ApiError> {
    let remote = deployment.remote_client()?;
    let token = remote.access_token().await.map_err(map_remote_auth_error)?;

    let target = build_target_url(remote.base_url(), &path, uri.query());
    let http = Client::new();
    let mut request = http
        .request(method, target)
        .bearer_auth(token)
        .header("X-Client-Version", env!("CARGO_PKG_VERSION"))
        .header("X-Client-Type", "local-backend-proxy");

    for (name, value) in &headers {
        if should_forward_request_header(name) {
            request = request.header(name, value);
        }
    }

    if !body.is_empty() {
        request = request.body(body.to_vec());
    }

    let upstream = request
        .send()
        .await
        .map_err(|err| ApiError::RemoteClient(RemoteClientError::Transport(err.to_string())))?;

    let status = upstream.status();
    let upstream_headers = upstream.headers().clone();
    let bytes = upstream
        .bytes()
        .await
        .map_err(|err| ApiError::RemoteClient(RemoteClientError::Transport(err.to_string())))?;

    let mut response = Response::builder().status(status);
    for (name, value) in &upstream_headers {
        if should_forward_response_header(name) {
            response = response.header(name, value);
        }
    }

    response.body(Body::from(bytes)).map_err(|err| {
        ApiError::BadRequest(format!("Failed to build shared remote proxy response: {err}"))
    })
}

fn build_target_url(base_url: &str, path: &str, query: Option<&str>) -> String {
    let trimmed_base = base_url.trim_end_matches('/');
    let trimmed_path = path.trim_start_matches('/');
    let path_part = if trimmed_path.is_empty() {
        String::new()
    } else {
        format!("/{trimmed_path}")
    };
    let query_part = query.map(|value| format!("?{value}")).unwrap_or_default();
    format!("{trimmed_base}{path_part}{query_part}")
}

fn should_forward_request_header(name: &HeaderName) -> bool {
    !matches!(
        name.as_str(),
        "host"
            | "authorization"
            | "connection"
            | "cookie"
            | "origin"
            | "referer"
            | "content-length"
    )
}

fn should_forward_response_header(name: &HeaderName) -> bool {
    !matches!(
        name.as_str(),
        "connection" | "content-length" | "content-encoding" | "transfer-encoding"
    )
}

fn map_remote_auth_error(error: RemoteClientError) -> ApiError {
    match error {
        RemoteClientError::Auth | RemoteClientError::TokenRefreshTimeout => ApiError::Unauthorized,
        other => ApiError::RemoteClient(other),
    }
}

#[cfg(test)]
mod tests {
    use super::build_target_url;

    #[test]
    fn builds_target_url_with_path_and_query() {
        assert_eq!(
            build_target_url(
                "http://vibe-remote:8081",
                "v1/organizations",
                Some("limit=10")
            ),
            "http://vibe-remote:8081/v1/organizations?limit=10"
        );
    }

    #[test]
    fn builds_target_url_for_base_path() {
        assert_eq!(
            build_target_url("http://vibe-remote:8081/", "", None),
            "http://vibe-remote:8081"
        );
    }
}
