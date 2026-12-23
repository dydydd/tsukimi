//! A reqwest-backed [`HttpClient`] for GPUI.
//!
//! GPUI ships only `NullHttpClient`, whose `send` always bails, and
//! `gpui_http_client` provides the trait and wrappers but no transport (it has
//! no reqwest dependency). Without a real client installed,
//! `img()` with a `Resource::Uri` source — which is how every remote Jellyfin
//! poster loads — fetches through `cx.http_client()` and can never succeed.

use std::sync::Arc;

use anyhow::{
    Context as _,
    anyhow,
};
use futures_util::future::BoxFuture;
use gpui::http_client::{
    AsyncBody,
    HttpClient,
    http::{
        HeaderValue,
        Response,
        StatusCode,
    },
};
use reqwest::Client;
use tsukimi_core::client::runtime;

/// Drains an [`AsyncBody`] into a contiguous buffer.
///
/// `AsyncBody` implements `http_body::Body`, so it is read frame by frame rather
/// than through a bespoke method. This buffers the whole body: acceptable for
/// image and JSON payloads, which are size-bounded by the callers.
async fn collect_body(mut body: AsyncBody) -> anyhow::Result<Vec<u8>> {
    use http_body_util::BodyExt as _;

    let mut out = Vec::new();
    while let Some(frame) = body.frame().await {
        let frame = frame.context("reading request body frame")?;
        if let Ok(data) = frame.into_data() {
            out.extend_from_slice(&data);
        }
    }
    Ok(out)
}

/// Image fetches that may be in flight at once.
const MAX_CONCURRENT_IMAGES: usize = 24;

/// Aborts a runtime task when the future GPUI owns is dropped.
struct AbortOnDrop(tokio::task::AbortHandle);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Bridges GPUI's `AsyncBody` to a streaming reqwest body.
///
/// GPUI hands us a body and expects a streaming response; reqwest wants bytes
/// up front. Image payloads are bounded by GPUI itself
/// (`MAX_REMOTE_IMAGE_BYTES`), so buffering is acceptable here. Other call sites
/// that need true streaming should not use this client without revisiting this.
pub struct ReqwestHttpClient {
    client: Client,
    user_agent: Option<HeaderValue>,
    /// Bounds concurrent image downloads. A fast scroll asks for many posters at
    /// once; without a cap the dropped requests still occupy connections and
    /// make the ones on screen slower.
    limit: Arc<tokio::sync::Semaphore>,
}

impl ReqwestHttpClient {
    pub fn new(user_agent: impl Into<String>) -> anyhow::Result<Arc<Self>> {
        let user_agent: String = user_agent.into();
        let value = HeaderValue::from_str(&user_agent)
            .map_err(|error| anyhow!("invalid user agent {user_agent:?}: {error}"))?;
        // GPUI's image loader relies on the client to enforce the request
        // deadline (it does not time out the response stream itself). Match the
        // core client's generous limits: images can be large, but a dead
        // server must not leave a fetch pending forever.
        let client = Client::builder()
            .user_agent(user_agent)
            .connect_timeout(std::time::Duration::from_secs(10))
            .timeout(std::time::Duration::from_secs(60))
            // A library page requests many posters from one host. The default
            // idle pool is two connections, which turns each scroll into a new
            // TCP+TLS handshake burst.
            .pool_max_idle_per_host(16)
            .tcp_nodelay(true)
            .build()?;
        Ok(Arc::new(Self {
            client,
            user_agent: Some(value),
            limit: Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_IMAGES)),
        }))
    }
}

impl HttpClient for ReqwestHttpClient {
    fn user_agent(&self) -> Option<&HeaderValue> {
        self.user_agent.as_ref()
    }

    fn proxy(&self) -> Option<&reqwest::Url> {
        // reqwest resolves proxies from the environment on its own; GPUI only
        // uses this to report and reconfigure. Nothing to expose.
        None
    }

    fn send(
        &self, req: gpui::http_client::http::Request<AsyncBody>,
    ) -> BoxFuture<'static, anyhow::Result<Response<AsyncBody>>> {
        let client = self.client.clone();
        let limit = Arc::clone(&self.limit);
        let (parts, body) = req.into_parts();

        Box::pin(async move {
            let bytes = collect_body(body).await?;

            // GPUI polls this future on its own executor, which has no tokio
            // reactor; reqwest needs one for DNS and sockets, so the request
            // runs on the shared client runtime and only its output crosses
            // back.
            //
            // The task is aborted when GPUI drops this future. Image loads are
            // speculative: scrolling past a poster must cancel its fetch rather
            // than leave it queued behind the ones now on screen.
            let task = runtime()
                .handle()
                .spawn(send_on_runtime(client, parts, bytes, limit));
            let _abort_on_drop = AbortOnDrop(task.abort_handle());
            task.await
                .map_err(|error| anyhow!("image request task failed: {error}"))?
                .inspect_err(|error| tracing::debug!("image request failed: {error}"))
        })
    }
}

/// Largest image body accepted; matches GPUI's own remote image cap.
// A misbehaving server must not be able to exhaust memory, whether or not it
// declared a `Content-Length`.
const MAX_RESPONSE_BYTES: u64 = 32 * 1024 * 1024;

/// Appends one body chunk, refusing to grow past [`MAX_RESPONSE_BYTES`].
///
/// Checking per chunk means a known-small image is never over-allocated and an
/// undeclared large body is rejected as soon as it crosses the cap, instead of
/// after it has been buffered in full.
fn push_chunk(payload: &mut Vec<u8>, chunk: &[u8]) -> anyhow::Result<()> {
    let total = payload.len() as u64 + chunk.len() as u64;
    if total > MAX_RESPONSE_BYTES {
        return Err(anyhow!("image response exceeds {MAX_RESPONSE_BYTES} bytes"));
    }
    payload.extend_from_slice(chunk);
    Ok(())
}

/// One request, executed on the shared tokio runtime.
///
/// A named function rather than an inline block so the error type is written
/// down: `runtime::spawn` constrains nothing, and an inferred `Result` here
/// would be ambiguous between `anyhow` and `reqwest`.
async fn send_on_runtime(
    client: Client, parts: gpui::http_client::http::request::Parts, bytes: Vec<u8>,
    limit: Arc<tokio::sync::Semaphore>,
) -> anyhow::Result<Response<AsyncBody>> {
    // The permit is released when this request finishes or is aborted, so a
    // burst of scroll-driven image requests cannot starve the visible ones.
    let _permit = limit
        .acquire()
        .await
        .map_err(|_| anyhow!("image request limiter closed"))?;
    let mut builder = client
        .request(parts.method, parts.uri.to_string())
        .headers(parts.headers);
    if !bytes.is_empty() {
        builder = builder.body(bytes);
    }

    // GPUI reports a failed HTTP response with its complete URI. Image
    // URLs can carry an account token, so return a URL-free error instead.
    let mut response = builder
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(reqwest::Error::without_url)?;
    if !response.status().is_success() {
        return Err(anyhow!("request returned {}", response.status()));
    }
    let content_length = response.content_length();
    if content_length.is_some_and(|length| length > MAX_RESPONSE_BYTES) {
        return Err(anyhow!("image response exceeds {MAX_RESPONSE_BYTES} bytes"));
    }
    let status = response.status();
    let headers = response.headers().clone();
    // Reserve only what the server declared, so a small poster is not
    // over-allocated the way a flat `bytes()` buffer would be.
    let mut payload = Vec::with_capacity(content_length.unwrap_or(0) as usize);
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(reqwest::Error::without_url)?
    {
        push_chunk(&mut payload, &chunk)?;
    }

    let mut out = Response::new(AsyncBody::from_bytes(payload.into()));
    *out.status_mut() = StatusCode::from_u16(status.as_u16())?;
    *out.headers_mut() = headers;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Known-small bodies are buffered as they arrive, not over-allocated.
    #[test]
    fn small_chunks_accumulate() {
        let mut payload = Vec::new();
        push_chunk(&mut payload, b"ab").expect("first chunk");
        push_chunk(&mut payload, b"cd").expect("second chunk");
        assert_eq!(payload, b"abcd");
        assert_eq!(payload.len(), 4);
    }

    /// A body exactly at the cap is accepted.
    #[test]
    fn body_at_the_cap_is_accepted() {
        let mut payload = Vec::new();
        let chunk = vec![0u8; MAX_RESPONSE_BYTES as usize];
        push_chunk(&mut payload, &chunk).expect("cap is inclusive");
        assert_eq!(payload.len() as u64, MAX_RESPONSE_BYTES);
    }

    /// One byte over the cap is rejected, with no URL or token in the message.
    #[test]
    fn oversized_body_is_rejected_without_request_details() {
        let mut payload = Vec::new();
        push_chunk(&mut payload, b"header").expect("first chunk");
        let chunk = vec![0u8; MAX_RESPONSE_BYTES as usize];
        let error = push_chunk(&mut payload, &chunk)
            .expect_err("chunk over the cap must fail")
            .to_string();
        assert!(error.contains("exceeds"), "unexpected message: {error}");
        for leaked in ["http://", "https://", "token", "api_key", "ApiKey"] {
            assert!(
                !error.contains(leaked),
                "error must not carry request details, found {leaked:?}: {error}"
            );
        }
        // The rejected chunk is not buffered.
        assert_eq!(payload, b"header");
    }
}
