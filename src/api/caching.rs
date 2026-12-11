//! HTTP caching for immutable-per-version resources (covers, pages).

use axum::http::{HeaderMap, HeaderValue, header};
use axum::response::Response;

/// Whether the client's `If-None-Match` already names `etag`.
pub fn etag_matches(headers: &HeaderMap, etag: &str) -> bool {
    headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.split(',').any(|t| t.trim() == etag || t.trim() == "*"))
}

/// Set `ETag` and `Cache-Control`. A URL naming the current version
/// (`?v=`) never changes content, so it may be cached for a year.
pub fn set_cache_headers(res: &mut Response, etag: &str, versioned: bool) {
    let h = res.headers_mut();
    if let Ok(v) = HeaderValue::from_str(etag) {
        h.insert(header::ETAG, v);
    }
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(if versioned {
            "private, max-age=31536000, immutable"
        } else {
            "private, no-cache"
        }),
    );
}
