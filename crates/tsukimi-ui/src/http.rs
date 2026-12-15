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

/// Bridges GPUI's `AsyncBody` to a streaming reqwest body.
///
/// GPUI hands us a body and expects a streaming response; reqwest wants bytes
/// up front. Image payloads are bounded by GPUI itself
/// (`MAX_REMOTE_IMAGE_BYTES`), so buffering is acceptable here. Other call sites
/// that need true streaming should not use this client without revisiting this.
pub struct ReqwestHttpClient {
    client: Client,
    user_agent: Option<HeaderValue>,
}

impl ReqwestHttpClient {
    pub fn new(user_agent: impl Into<String>) -> anyhow::Result<Arc<Self>> {
        let user_agent: String = user_agent.into();
        let value = HeaderValue::from_str(&user_agent)
            .map_err(|error| anyhow!("invalid user agent {user_agent:?}: {error}"))?;
        let client = Client::builder().user_agent(user_agent).build()?;
        Ok(Arc::new(Self {
            client,
            user_agent: Some(value),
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
        let (parts, body) = req.into_parts();

        Box::pin(async move {
            let bytes = collect_body(body).await?;

            let mut builder = client
                .request(parts.method, parts.uri.to_string())
                .headers(parts.headers);
            if !bytes.is_empty() {
                builder = builder.body(bytes.to_vec());
            }

            let response = builder.send().await?;
            let status = response.status();
            let headers = response.headers().clone();
            let payload = response.bytes().await?;

            let mut out = Response::new(AsyncBody::from_bytes(payload));
            *out.status_mut() = StatusCode::from_u16(status.as_u16())?;
            *out.headers_mut() = headers;
            Ok(out)
        })
    }
}
