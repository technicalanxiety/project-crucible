//! Engine health response and bounded local readiness probe.

use std::time::Duration;

use axum::{Json, Router, routing::get};
use reqwest::{StatusCode, Url};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Maximum duration allowed for a health probe attempt.
pub const MAX_HEALTH_PROBE_TIMEOUT: Duration = Duration::from_secs(10);

/// Stable response returned by the engine health endpoint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthResponse {
    pub status: String,
    pub service: String,
    pub version: String,
}

impl HealthResponse {
    /// Creates the healthy response for this engine build.
    #[must_use]
    pub fn healthy() -> Self {
        Self {
            status: "ok".to_owned(),
            service: "crucible-engine".to_owned(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
        }
    }

    fn validate(&self) -> Result<(), HealthPayloadError> {
        let expected = Self::healthy();

        if self.status != expected.status {
            return Err(HealthPayloadError::UnexpectedStatus);
        }
        if self.service != expected.service {
            return Err(HealthPayloadError::UnexpectedService);
        }
        if self.version != expected.version {
            return Err(HealthPayloadError::UnexpectedVersion);
        }

        Ok(())
    }
}

/// Handles `GET /health` requests.
pub async fn health_handler() -> Json<HealthResponse> {
    Json(HealthResponse::healthy())
}

/// Builds a router containing the engine's `GET /health` endpoint.
pub fn health_router() -> Router {
    Router::new().route("/health", get(health_handler))
}

/// Performs a bounded health request and validates the complete stable payload.
///
/// Attempts are capped at [`MAX_HEALTH_PROBE_TIMEOUT`] even when a larger
/// timeout is requested. The returned error variants are suitable for mapping
/// directly to actionable process diagnostics and a nonzero exit status.
pub async fn probe_health(
    url: &Url,
    requested_timeout: Duration,
) -> Result<HealthResponse, HealthProbeError> {
    let timeout = requested_timeout.min(MAX_HEALTH_PROBE_TIMEOUT);
    // The probe targets a local address, so it must not go through a proxy.
    let client = reqwest::Client::builder()
        .no_proxy()
        .build()
        .map_err(classify_transport_error)?;
    let request = async {
        let response = client
            .get(url.clone())
            .send()
            .await
            .map_err(classify_transport_error)?;

        let status = response.status();
        if status != StatusCode::OK {
            return Err(HealthProbeError::HttpStatus { status });
        }

        let body = response.bytes().await.map_err(classify_transport_error)?;
        let payload: HealthResponse =
            serde_json::from_slice(&body).map_err(|_| HealthProbeError::InvalidPayload {
                reason: HealthPayloadError::MalformedJson,
            })?;
        payload
            .validate()
            .map_err(|reason| HealthProbeError::InvalidPayload { reason })?;

        Ok(payload)
    };

    tokio::time::timeout(timeout, request)
        .await
        .map_err(|_| HealthProbeError::Timeout { timeout })?
}

fn classify_transport_error(error: reqwest::Error) -> HealthProbeError {
    if error.is_timeout() {
        HealthProbeError::Timeout {
            timeout: MAX_HEALTH_PROBE_TIMEOUT,
        }
    } else {
        HealthProbeError::Connection
    }
}

/// Reasons a successful HTTP response can fail health payload validation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum HealthPayloadError {
    #[error("response is not valid health JSON")]
    MalformedJson,
    #[error("status is not `ok`")]
    UnexpectedStatus,
    #[error("service is not `crucible-engine`")]
    UnexpectedService,
    #[error("version does not match the running engine")]
    UnexpectedVersion,
}

/// Typed failures produced by the bounded health probe.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum HealthProbeError {
    #[error("could not connect to the health endpoint")]
    Connection,
    #[error("health probe timed out after {timeout:?}")]
    Timeout { timeout: Duration },
    #[error("health endpoint returned HTTP status {status}")]
    HttpStatus { status: StatusCode },
    #[error("health endpoint returned an invalid payload: {reason}")]
    InvalidPayload { reason: HealthPayloadError },
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;

    use axum::{body::Body, http::Request};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
        time::sleep,
    };
    use tower::ServiceExt;

    use super::*;

    #[test]
    fn healthy_payload_has_stable_fields() {
        assert_eq!(
            HealthResponse::healthy(),
            HealthResponse {
                status: "ok".to_owned(),
                service: "crucible-engine".to_owned(),
                version: env!("CARGO_PKG_VERSION").to_owned(),
            }
        );
    }

    #[tokio::test]
    async fn router_serves_health_only_via_get() {
        let get_response = health_router()
            .oneshot(
                Request::builder()
                    .uri("/health")
                    .method("GET")
                    .body(Body::empty())
                    .expect("valid request"),
            )
            .await
            .expect("router response");
        assert_eq!(get_response.status(), StatusCode::OK);

        let post_response = health_router()
            .oneshot(
                Request::builder()
                    .uri("/health")
                    .method("POST")
                    .body(Body::empty())
                    .expect("valid request"),
            )
            .await
            .expect("router response");
        assert_eq!(post_response.status(), StatusCode::METHOD_NOT_ALLOWED);
    }

    #[tokio::test]
    async fn probe_accepts_the_stable_health_payload() {
        let body = serde_json::to_string(&HealthResponse::healthy()).expect("serializable payload");
        let url = spawn_response("200 OK", body, Duration::ZERO).await;

        let result = probe_health(&url, Duration::from_secs(1)).await;

        assert_eq!(result, Ok(HealthResponse::healthy()));
    }

    #[tokio::test]
    async fn probe_distinguishes_connection_failure() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind port");
        let address = listener.local_addr().expect("local address");
        drop(listener);
        let url = Url::parse(&format!("http://{address}/health")).expect("valid URL");

        let result = probe_health(&url, Duration::from_secs(1)).await;

        assert_eq!(result, Err(HealthProbeError::Connection));
    }

    #[tokio::test]
    async fn probe_distinguishes_timeout() {
        let body = serde_json::to_string(&HealthResponse::healthy()).expect("serializable payload");
        let url = spawn_response("200 OK", body, Duration::from_millis(100)).await;

        let result = probe_health(&url, Duration::from_millis(10)).await;

        assert_eq!(
            result,
            Err(HealthProbeError::Timeout {
                timeout: Duration::from_millis(10),
            })
        );
    }

    #[tokio::test]
    async fn probe_preserves_non_ok_http_status() {
        let url = spawn_response("503 Service Unavailable", "{}".to_owned(), Duration::ZERO).await;

        let result = probe_health(&url, Duration::from_secs(1)).await;

        assert_eq!(
            result,
            Err(HealthProbeError::HttpStatus {
                status: StatusCode::SERVICE_UNAVAILABLE,
            })
        );
    }

    #[tokio::test]
    async fn probe_distinguishes_payload_validation_failure() {
        let body = serde_json::json!({
            "status": "starting",
            "service": "crucible-engine",
            "version": env!("CARGO_PKG_VERSION"),
        })
        .to_string();
        let url = spawn_response("200 OK", body, Duration::ZERO).await;

        let result = probe_health(&url, Duration::from_secs(1)).await;

        assert_eq!(
            result,
            Err(HealthProbeError::InvalidPayload {
                reason: HealthPayloadError::UnexpectedStatus,
            })
        );
    }

    #[tokio::test]
    async fn probe_rejects_malformed_health_json() {
        let url = spawn_response("200 OK", "not-json".to_owned(), Duration::ZERO).await;

        let result = probe_health(&url, Duration::from_secs(1)).await;

        assert_eq!(
            result,
            Err(HealthProbeError::InvalidPayload {
                reason: HealthPayloadError::MalformedJson,
            })
        );
    }

    async fn spawn_response(status: &str, body: String, delay: Duration) -> Url {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind server");
        let address = listener.local_addr().expect("local address");
        let status = status.to_owned();

        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.expect("accept connection");
            let mut request = [0_u8; 1024];
            let _ = stream.read(&mut request).await;
            sleep(delay).await;
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes()).await;
        });

        health_url(address)
    }

    fn health_url(address: SocketAddr) -> Url {
        Url::parse(&format!("http://{address}/health")).expect("valid health URL")
    }
}
