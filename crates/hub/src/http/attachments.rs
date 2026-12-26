use super::{AppState, background};
use crate::{
    attachments::{MAX_BYTES, mime},
    ingress::NativeIngress,
    project_grants::ProjectGrants,
    store::{Fault, Store, attachments::Download, now_ms},
};
use axum::{
    Extension,
    body::Body,
    extract::{Path, RawQuery, State},
    http::{HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use std::{sync::OnceLock, time::Duration};

static HTTP: OnceLock<Option<reqwest::Client>> = OnceLock::new();
static DOWNLOADS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(8);

fn query(input: Option<&str>) -> Option<(i64, [u8; 32])> {
    let mut expires = None;
    let mut signature = None;
    for part in input?.split('&') {
        let (key, value) = part.split_once('=')?;
        match key {
            "expires"
                if expires.is_none()
                    && !value.is_empty()
                    && value.len() <= 19
                    && value.bytes().all(|b| b.is_ascii_digit()) =>
            {
                let n = value.parse::<i64>().ok()?;
                if value != n.to_string() {
                    return None;
                }
                expires = Some(n);
            }
            "signature" if signature.is_none() => {
                let mut digest = [0_u8; 32];
                if base16ct::lower::decode(value, &mut digest).ok()?.len() != digest.len() {
                    return None;
                }
                signature = Some(digest);
            }
            _ => return None,
        }
    }
    Some((expires?, signature?))
}

struct Access {
    store: Store,
    grants: ProjectGrants,
    job: String,
    file: String,
    proof: (i64, [u8; 32]),
}

impl Access {
    async fn lookup(&self) -> Result<Download, Fault> {
        let store = self.store.clone();
        let (job, file) = (self.job.clone(), self.file.clone());
        let (expires, proof) = self.proof;
        let grants = self.grants.clone();
        background(move || store.attachment((&job, &file), (expires, &proof), &grants, now_ms()))
            .await
    }
}

#[cfg(test)]
#[derive(Clone)]
pub(super) struct Fixture(pub(super) reqwest::Url);

pub(super) async fn handle(
    State(state): State<AppState>,
    Extension(grants): Extension<ProjectGrants>,
    Extension(native): Extension<NativeIngress>,
    Path((job, file)): Path<(String, String)>,
    RawQuery(raw): RawQuery,
    method: Method,
    #[cfg(test)] fixture: Option<Extension<Fixture>>,
) -> Response {
    if method != Method::GET {
        return (StatusCode::METHOD_NOT_ALLOWED, [(header::ALLOW, "GET")]).into_response();
    }
    let Some(proof) = query(raw.as_deref()) else {
        return missing();
    };
    let access = Access {
        store: state.store,
        grants,
        job,
        file,
        proof,
    };
    let Ok(file) = access.lookup().await else {
        return missing();
    };
    let Some(auth) = native.attachment_auth(&file.org, &file.provider, &file.connection) else {
        return missing();
    };
    let Ok(_permit) = DOWNLOADS.try_acquire() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            "Attachment downloads are busy.",
        )
            .into_response();
    };
    let client = HTTP.get_or_init(|| {
        reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .timeout(Duration::from_secs(10))
            .build()
            .ok()
    });
    let Some(client) = client else {
        return upstream_error();
    };
    let url = file.locator;
    #[cfg(test)]
    let url = fixture
        .and_then(|Extension(fixture)| fixture.0.join(url.path()).ok())
        .unwrap_or(url);
    let mut request = client.get(url).header(header::ACCEPT_ENCODING, "identity");
    if let Some(auth) = auth {
        request = request.header(header::AUTHORIZATION, auth);
    }
    let Ok(mut response) = request.send().await else {
        return upstream_error();
    };
    if response.status() != StatusCode::OK
        || response.headers().contains_key(header::CONTENT_ENCODING)
        || response
            .content_length()
            .is_some_and(|length| length > MAX_BYTES as u64)
    {
        return upstream_error();
    }
    let kind = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| mime(s.split(';').next()?.trim()))
        .or(file.mime)
        .unwrap_or_else(|| "application/octet-stream".into());
    let mut data = Vec::new();
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) if chunk.len() <= MAX_BYTES - data.len() => {
                data.extend_from_slice(&chunk);
            }
            Ok(None) => break,
            _ => return upstream_error(),
        }
    }
    if file.size.is_some_and(|size| size as usize != data.len()) {
        return upstream_error();
    }
    // A slower provider response must not bypass a lease expiry or revocation.
    if access.lookup().await.is_err() {
        return missing();
    }
    let Ok(disposition) =
        HeaderValue::from_str(&format!("attachment; filename=\"{}\"", file.filename))
    else {
        return upstream_error();
    };
    (
        [
            (header::CONTENT_DISPOSITION, disposition),
            (
                header::CONTENT_TYPE,
                HeaderValue::from_str(&kind).expect("validated MIME type"),
            ),
            (
                header::CONTENT_LENGTH,
                HeaderValue::from_str(&data.len().to_string()).expect("length"),
            ),
            (
                header::REFERRER_POLICY,
                HeaderValue::from_static("no-referrer"),
            ),
        ],
        Body::from(data),
    )
        .into_response()
}

fn missing() -> Response {
    (
        StatusCode::NOT_FOUND,
        "Attachment unavailable or link expired.",
    )
        .into_response()
}

fn upstream_error() -> Response {
    (
        StatusCode::BAD_GATEWAY,
        "Hub could not retrieve this attachment from its provider.",
    )
        .into_response()
}

#[cfg(test)]
mod tests;
