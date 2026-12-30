//! Decides whether a request reaches the gate at all: access token, browser
//! origin, principal headers and rate limits, in that order.

use std::{num::NonZeroU32, time::Duration};

use axum::{
    http::{
        HeaderMap, HeaderName, HeaderValue, StatusCode,
        header::{AUTHORIZATION, ORIGIN, RETRY_AFTER, WWW_AUTHENTICATE},
    },
    response::{IntoResponse, Response},
};
use governor::{
    DefaultDirectRateLimiter, DefaultKeyedRateLimiter, Quota, RateLimiter,
    clock::{Clock, DefaultClock},
};
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::{gate::PrincipalType, operator::check_name};

const PRINCIPAL_TYPE: HeaderName = HeaderName::from_static("crucible-principal-type");
const PRINCIPAL_ID: HeaderName = HeaderName::from_static("crucible-principal-id");

/// Shortest accepted access token.
const MIN_TOKEN: usize = 32;

/// Most principals whose recent requests are remembered. One that made a single
/// request is forgotten in under a second.
const MAX_TRACKED: usize = 10_000;

#[derive(Debug, Error)]
#[error(
    "CRUCIBLE_API_TOKEN must have at least {MIN_TOKEN} characters, without spaces or accented letters"
)]
pub struct InvalidToken;

/// The deployment's shared access token, kept only as a hash. Comparing hashes
/// also means the time taken says nothing useful about the token.
pub struct AccessToken([u8; 32]);

impl AccessToken {
    pub fn new(token: &str) -> Result<Self, InvalidToken> {
        if token.len() < MIN_TOKEN || !token.bytes().all(|byte| byte.is_ascii_graphic()) {
            return Err(InvalidToken);
        }
        Ok(Self(Sha256::digest(token).into()))
    }

    fn matches(&self, headers: &HeaderMap) -> bool {
        single(headers, &AUTHORIZATION)
            .and_then(|value| value.as_bytes().split_at_checked(7))
            .is_some_and(|(scheme, token)| {
                scheme.eq_ignore_ascii_case(b"bearer ")
                    && <[u8; 32]>::from(Sha256::digest(token)) == self.0
            })
    }
}

/// Requests allowed each minute, on average and at once.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub per_principal: NonZeroU32,
    /// For all callers together, because a caller can change its ID.
    pub overall: NonZeroU32,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            per_principal: const { NonZeroU32::new(100).unwrap() },
            overall: const { NonZeroU32::new(1_000).unwrap() },
        }
    }
}

/// Who a request claims to come from.
#[derive(Debug, Clone)]
pub(super) struct Principal {
    pub principal_type: PrincipalType,
    pub principal_id: String,
}

/// Why a request went no further. Messages never repeat what was sent.
#[derive(Debug, Error)]
pub(super) enum Refusal {
    #[error("a valid access token is required")]
    Token,
    #[error("requests from web pages are not accepted")]
    Origin,
    #[error("{PRINCIPAL_TYPE} must be given once, as human, orchestrator or agent")]
    PrincipalType,
    #[error("{PRINCIPAL_ID} must be given once, as a short name without control characters")]
    PrincipalId,
    #[error("too many requests from this principal")]
    PrincipalLimit(Duration),
    #[error("too many requests to this service")]
    OverallLimit(Duration),
    #[error("the request took too long")]
    TimedOut,
}

impl IntoResponse for &Refusal {
    fn into_response(self) -> Response {
        let status = match self {
            Refusal::Token => StatusCode::UNAUTHORIZED,
            Refusal::Origin => StatusCode::FORBIDDEN,
            Refusal::PrincipalType | Refusal::PrincipalId => StatusCode::BAD_REQUEST,
            Refusal::PrincipalLimit(_) | Refusal::OverallLimit(_) => StatusCode::TOO_MANY_REQUESTS,
            Refusal::TimedOut => StatusCode::SERVICE_UNAVAILABLE,
        };
        let mut response = (status, self.to_string()).into_response();
        let headers = response.headers_mut();
        match self {
            Refusal::Token => {
                headers.insert(WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
            }
            Refusal::PrincipalLimit(wait) | Refusal::OverallLimit(wait) => {
                headers.insert(RETRY_AFTER, HeaderValue::from(wait.as_secs() + 1));
            }
            _ => {}
        }
        response
    }
}

pub(super) struct Guard {
    token: AccessToken,
    principals: DefaultKeyedRateLimiter<String>,
    overall: DefaultDirectRateLimiter,
    clock: DefaultClock,
}

impl Guard {
    pub fn new(token: AccessToken, limits: Limits) -> Self {
        Self {
            token,
            principals: RateLimiter::keyed(Quota::per_minute(limits.per_principal)),
            overall: RateLimiter::direct(Quota::per_minute(limits.overall)),
            clock: DefaultClock::default(),
        }
    }

    pub fn admit(&self, headers: &HeaderMap) -> Result<Principal, Refusal> {
        if !self.token.matches(headers) {
            return Err(Refusal::Token);
        }
        // Browsers add this header, and no browser client exists.
        if headers.contains_key(ORIGIN) {
            return Err(Refusal::Origin);
        }
        let principal = principal(headers)?;
        self.limit(&principal.principal_id)?;
        Ok(principal)
    }

    /// Checks the principal first, so that one over its own limit does not use
    /// up everybody else's.
    fn limit(&self, principal_id: &String) -> Result<(), Refusal> {
        if self.principals.len() >= MAX_TRACKED {
            self.principals.retain_recent();
            if self.principals.len() >= MAX_TRACKED {
                return Err(Refusal::OverallLimit(Duration::ZERO));
            }
        }
        let now = self.clock.now();
        self.principals
            .check_key(principal_id)
            .map_err(|until| Refusal::PrincipalLimit(until.wait_time_from(now)))?;
        self.overall
            .check()
            .map_err(|until| Refusal::OverallLimit(until.wait_time_from(now)))
    }
}

fn principal(headers: &HeaderMap) -> Result<Principal, Refusal> {
    let text =
        |name| single(headers, &name).and_then(|value| str::from_utf8(value.as_bytes()).ok());
    Ok(Principal {
        principal_type: text(PRINCIPAL_TYPE)
            .and_then(PrincipalType::parse)
            .ok_or(Refusal::PrincipalType)?,
        principal_id: text(PRINCIPAL_ID)
            .filter(|id| check_name("the principal ID", id).is_ok())
            .ok_or(Refusal::PrincipalId)?
            .to_owned(),
    })
}

/// The value of a header that was sent exactly once. With two, a proxy and the
/// engine could each believe a different one.
fn single<'a>(headers: &'a HeaderMap, name: &HeaderName) -> Option<&'a HeaderValue> {
    let mut values = headers.get_all(name).iter();
    values.next().filter(|_| values.next().is_none())
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKEN: &str = "0123456789abcdef0123456789abcdef";

    fn guard(per_principal: u32, overall: u32) -> Guard {
        let limit = |count| NonZeroU32::new(count).expect("not zero");
        Guard::new(
            AccessToken::new(TOKEN).expect("valid token"),
            Limits {
                per_principal: limit(per_principal),
                overall: limit(overall),
            },
        )
    }

    #[test]
    fn weak_or_unusable_tokens_are_refused() {
        assert!(AccessToken::new(TOKEN).is_ok());
        for token in ["", &TOKEN[1..], &format!("{TOKEN} "), &format!("{TOKEN}é")] {
            assert!(AccessToken::new(token).is_err(), "{token}");
        }
    }

    #[test]
    fn one_principal_cannot_use_up_the_overall_limit() {
        let guard = guard(2, 5);
        let busy = "busy".to_owned();
        for _ in 0..2 {
            guard.limit(&busy).expect("within its limit");
        }
        for _ in 0..50 {
            let refusal = guard.limit(&busy).expect_err("over its limit");
            assert!(matches!(refusal, Refusal::PrincipalLimit(_)));
        }
        for id in ["a", "b", "c"] {
            guard.limit(&id.to_owned()).expect("others are unaffected");
        }
        // Changing the ID does not help a caller past the overall limit.
        let refusal = guard.limit(&"d".to_owned()).expect_err("over the limit");
        assert!(matches!(refusal, Refusal::OverallLimit(_)));
    }

    #[test]
    fn a_flood_of_ids_does_not_use_unlimited_memory() {
        let guard = guard(1, 1);
        for id in 0..MAX_TRACKED * 2 {
            let _ = guard.limit(&id.to_string());
        }
        assert!(guard.principals.len() <= MAX_TRACKED);
    }
}
