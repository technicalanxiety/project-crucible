//! Bounded Ollama connectivity checks and model-list response validation.

use std::time::Duration;

use reqwest::{Client, StatusCode, Url};
use serde::Deserialize;
use thiserror::Error;

/// Maximum duration allowed for an Ollama connectivity attempt.
pub const MAX_OLLAMA_ATTEMPT_TIMEOUT: Duration = Duration::from_secs(10);

/// Successful Ollama connectivity information.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OllamaConnectivity {
    /// Number of models returned by Ollama.
    pub model_count: usize,
}

/// Failures produced while checking Ollama connectivity.
///
/// Error messages intentionally omit URLs, credentials, and response bodies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum OllamaConnectivityError {
    /// The service name could not be resolved or a connection could not be established.
    #[error("could not resolve or connect to the Ollama service")]
    ResolutionOrConnection,

    /// The bounded connectivity attempt did not complete in time.
    #[error("the Ollama connectivity attempt timed out")]
    Timeout,

    /// Ollama returned a non-success HTTP response.
    #[error("Ollama returned HTTP status {status}")]
    HttpStatus { status: StatusCode },

    /// Ollama returned malformed JSON or an invalid model-list shape.
    #[error("Ollama response validation failed")]
    InvalidJson,
}

#[derive(Debug, Deserialize)]
struct OllamaTagsResponse {
    models: Vec<serde_json::Value>,
}

/// Validate an Ollama `/api/tags` response without performing transport work.
///
/// The response must be a JSON object containing a `models` array. Model entries
/// are deliberately treated as opaque values because connectivity does not depend
/// on a particular Ollama model-metadata version.
pub fn validate_model_list(
    response_body: &[u8],
) -> Result<OllamaConnectivity, OllamaConnectivityError> {
    let response: OllamaTagsResponse =
        serde_json::from_slice(response_body).map_err(|_| OllamaConnectivityError::InvalidJson)?;

    Ok(OllamaConnectivity {
        model_count: response.models.len(),
    })
}

/// Request and validate Ollama's model-list endpoint.
///
/// `attempt_timeout` is capped at ten seconds. The deadline encloses URL request
/// construction, DNS resolution, connection establishment, response receipt, and
/// body validation, so connection attempts cannot outlive the overall bound.
pub async fn check_ollama(
    client: &Client,
    base_url: &Url,
    attempt_timeout: Duration,
) -> Result<OllamaConnectivity, OllamaConnectivityError> {
    let attempt_timeout = attempt_timeout.min(MAX_OLLAMA_ATTEMPT_TIMEOUT);
    let endpoint = base_url
        .join("/api/tags")
        .map_err(|_| OllamaConnectivityError::ResolutionOrConnection)?;

    match tokio::time::timeout(attempt_timeout, async {
        let response = client
            .get(endpoint)
            .timeout(attempt_timeout)
            .send()
            .await
            .map_err(classify_transport_error)?;

        let status = response.status();
        if !status.is_success() {
            return Err(OllamaConnectivityError::HttpStatus { status });
        }

        let response_body = response.bytes().await.map_err(classify_transport_error)?;

        validate_model_list(&response_body)
    })
    .await
    {
        Ok(result) => result,
        Err(_) => Err(OllamaConnectivityError::Timeout),
    }
}

fn classify_transport_error(error: reqwest::Error) -> OllamaConnectivityError {
    if error.is_timeout() {
        OllamaConnectivityError::Timeout
    } else {
        OllamaConnectivityError::ResolutionOrConnection
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use reqwest::{Client, StatusCode, Url};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    use super::{
        MAX_OLLAMA_ATTEMPT_TIMEOUT, OllamaConnectivity, OllamaConnectivityError, check_ollama,
        validate_model_list,
    };

    #[test]
    fn validates_non_empty_and_empty_model_lists() {
        assert_eq!(
            validate_model_list(br#"{"models":[{"name":"first"},{"future_field":true}]}"#),
            Ok(OllamaConnectivity { model_count: 2 })
        );
        assert_eq!(
            validate_model_list(br#"{"models":[]}"#),
            Ok(OllamaConnectivity { model_count: 0 })
        );
    }

    #[test]
    fn rejects_malformed_or_invalid_model_list_shapes() {
        for body in [
            br#"not json"#.as_slice(),
            br#"{}"#.as_slice(),
            br#"{"models":null}"#.as_slice(),
            br#"{"models":{}}"#.as_slice(),
        ] {
            assert_eq!(
                validate_model_list(body),
                Err(OllamaConnectivityError::InvalidJson)
            );
        }
    }

    #[tokio::test]
    async fn requests_api_tags_and_preserves_non_success_status() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = [0_u8; 1024];
            let bytes_read = stream.read(&mut request).await.unwrap();
            let request = String::from_utf8_lossy(&request[..bytes_read]);
            assert!(request.starts_with("GET /api/tags HTTP/1.1"));

            stream
                .write_all(
                    b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 16\r\n\r\nsensitive body!!",
                )
                .await
                .unwrap();
        });

        let base_url = Url::parse(&format!("http://user:secret@{address}/nested/path")).unwrap();
        let error = check_ollama(&Client::new(), &base_url, Duration::from_secs(1))
            .await
            .unwrap_err();

        assert_eq!(
            error,
            OllamaConnectivityError::HttpStatus {
                status: StatusCode::SERVICE_UNAVAILABLE
            }
        );
        let diagnostic = error.to_string();
        assert!(!diagnostic.contains("secret"));
        assert!(!diagnostic.contains("sensitive body"));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn bounds_the_complete_attempt_and_reports_timeout() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (_stream, _) = listener.accept().await.unwrap();
            tokio::time::sleep(Duration::from_millis(200)).await;
        });

        let base_url = Url::parse(&format!("http://{address}")).unwrap();
        let result = check_ollama(&Client::new(), &base_url, Duration::from_millis(20)).await;

        assert_eq!(result, Err(OllamaConnectivityError::Timeout));
        server.abort();
    }

    #[test]
    fn maximum_attempt_timeout_is_ten_seconds() {
        assert_eq!(MAX_OLLAMA_ATTEMPT_TIMEOUT, Duration::from_secs(10));
    }
}
