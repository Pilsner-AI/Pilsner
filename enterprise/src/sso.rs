use crate::{
    identity::{SsoPending, identity_text},
    store::{Store, StoreError},
    valid_id,
};
use axum::{
    Form, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::DateTime;
use nornir_auth_saml::sp;
use openidconnect::{
    ClientId, IssuerUrl, Nonce,
    core::{CoreIdToken, CoreIdTokenVerifier, CoreJsonWebKeySet, CoreJwsSigningAlgorithm},
};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, sync::Arc, time::Duration};
use subtle::ConstantTimeEq;
use url::Url;

#[derive(Clone, Deserialize)]
#[serde(tag = "protocol", rename_all = "snake_case", deny_unknown_fields)]
pub enum Protocol {
    Oidc {
        issuer: String,
        authorization_url: Url,
        token_url: Url,
        redirect_url: Url,
        client_id: String,
        client_secret: Option<String>,
        jwks: CoreJsonWebKeySet,
    },
    Saml {
        idp_entity_id: String,
        idp_sso_url: Url,
        sp_entity_id: String,
        acs_url: Url,
        idp_certificates: Vec<String>,
    },
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Provider {
    pub organization_id: String,
    pub id: String,
    pub protocol: Protocol,
}

#[derive(Clone)]
pub struct Sso {
    store: Arc<Store>,
    providers: Arc<BTreeMap<(String, String), Provider>>,
    outbound: reqwest::Client,
    clock: Arc<dyn Fn() -> i64 + Send + Sync>,
}

fn secure_url(url: &Url) -> bool {
    url.scheme() == "https"
        && url.host().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
}

impl Provider {
    fn validate(&self) -> Result<(), StoreError> {
        if !valid_id(&self.organization_id) || !valid_id(&self.id) {
            return Err(StoreError::InvalidIdentity);
        }
        let valid = match &self.protocol {
            Protocol::Oidc {
                issuer,
                authorization_url,
                token_url,
                redirect_url,
                client_id,
                jwks,
                ..
            } => {
                Url::parse(issuer).is_ok_and(|url| secure_url(&url) && url.query().is_none())
                    && [authorization_url, token_url, redirect_url]
                        .into_iter()
                        .all(secure_url)
                    && identity_text(client_id)
                    && !jwks.keys().is_empty()
            }
            Protocol::Saml {
                idp_entity_id,
                idp_sso_url,
                sp_entity_id,
                acs_url,
                idp_certificates,
            } => {
                identity_text(idp_entity_id)
                    && identity_text(sp_entity_id)
                    && [idp_sso_url, acs_url].into_iter().all(secure_url)
                    && !idp_certificates.is_empty()
                    && idp_certificates
                        .iter()
                        .all(|c| sp::parse_certificate_pem_or_b64(c).is_ok())
            }
        };
        if valid {
            Ok(())
        } else {
            Err(StoreError::InvalidIdentity)
        }
    }

    pub fn authorization_url(&self, pending: &SsoPending, now: i64) -> Result<String, StoreError> {
        match &self.protocol {
            Protocol::Oidc {
                authorization_url,
                redirect_url,
                client_id,
                ..
            } => {
                let mut url = authorization_url.clone();
                let challenge =
                    URL_SAFE_NO_PAD.encode(Sha256::digest(pending.code_verifier.as_bytes()));
                url.query_pairs_mut()
                    .append_pair("response_type", "code")
                    .append_pair("scope", "openid")
                    .append_pair("client_id", client_id)
                    .append_pair("redirect_uri", redirect_url.as_str())
                    .append_pair("state", &pending.state)
                    .append_pair("nonce", &pending.nonce)
                    .append_pair("code_challenge", &challenge)
                    .append_pair("code_challenge_method", "S256");
                Ok(url.into())
            }
            Protocol::Saml {
                idp_sso_url,
                sp_entity_id,
                acs_url,
                ..
            } => {
                let instant = DateTime::from_timestamp(now, 0)
                    .ok_or(StoreError::InvalidIdentity)?
                    .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
                let xml = sp::authn_request_xml(
                    &pending.nonce,
                    &instant,
                    sp_entity_id,
                    acs_url.as_str(),
                    idp_sso_url.as_str(),
                );
                sp::redirect_url(idp_sso_url.as_str(), &xml, &pending.state)
                    .map_err(|_| StoreError::InvalidIdentity)
            }
        }
    }

    pub fn verify_oidc(
        &self,
        signed: &str,
        pending: &SsoPending,
        now: i64,
    ) -> Result<String, StoreError> {
        let Protocol::Oidc {
            issuer,
            client_id,
            jwks,
            ..
        } = &self.protocol
        else {
            return Err(StoreError::InvalidIdentity);
        };
        if signed.len() > 32 * 1024 {
            return Err(StoreError::InvalidIdentity);
        }
        let id_token: CoreIdToken = signed.parse().map_err(|_| StoreError::InvalidIdentity)?;
        let date = DateTime::from_timestamp(now, 0).ok_or(StoreError::InvalidIdentity)?;
        let verifier = CoreIdTokenVerifier::new_public_client(
            ClientId::new(client_id.clone()),
            IssuerUrl::new(issuer.clone()).map_err(|_| StoreError::InvalidIdentity)?,
            jwks.clone(),
        )
        .set_allowed_algs([
            CoreJwsSigningAlgorithm::RsaSsaPkcs1V15Sha256,
            CoreJwsSigningAlgorithm::RsaSsaPssSha256,
            CoreJwsSigningAlgorithm::EdDsa,
        ])
        .set_time_fn(move || date)
        .set_issue_time_verifier_fn(move |issued_at| {
            if (now.saturating_sub(600)..=now.saturating_add(30)).contains(&issued_at.timestamp()) {
                Ok(())
            } else {
                Err("out-of-range issue time".into())
            }
        });
        let nonce = Nonce::new(pending.nonce.clone());
        let claims = id_token
            .claims(&verifier, &nonce)
            .map_err(|_| StoreError::InvalidIdentity)?;
        Ok(claims.subject().as_str().to_owned())
    }

    pub fn verify_saml(
        &self,
        signed: &str,
        pending: &SsoPending,
        now: i64,
    ) -> Result<String, StoreError> {
        let Protocol::Saml {
            idp_entity_id,
            sp_entity_id,
            acs_url,
            idp_certificates,
            ..
        } = &self.protocol
        else {
            return Err(StoreError::InvalidIdentity);
        };
        if signed.len() > 256 * 1024 {
            return Err(StoreError::InvalidIdentity);
        }
        let certs = idp_certificates
            .iter()
            .map(|cert| sp::parse_certificate_pem_or_b64(cert))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| StoreError::InvalidIdentity)?;
        let assertion = sp::verify_response_b64(
            signed,
            &sp::Expect {
                idp_entity_id,
                sp_entity_id,
                acs_url: acs_url.as_str(),
                request_id: Some(&pending.nonce),
                now_unix: now,
                skew_secs: 30,
                certificates_der: &certs,
            },
        )
        .map_err(|_| StoreError::InvalidIdentity)?;
        // The state is single-use; the signed request ID also binds the assertion to exactly one flow.
        Ok(assertion.name_id)
    }
}

impl Sso {
    pub fn new(
        store: Arc<Store>,
        providers: Vec<Provider>,
        clock: impl Fn() -> i64 + Send + Sync + 'static,
    ) -> Result<Self, StoreError> {
        Self::with_oidc_ca(store, providers, clock, None)
    }

    pub fn with_oidc_ca(
        store: Arc<Store>,
        providers: Vec<Provider>,
        clock: impl Fn() -> i64 + Send + Sync + 'static,
        ca_bundle: Option<&[u8]>,
    ) -> Result<Self, StoreError> {
        let mut by_id = BTreeMap::new();
        for provider in providers {
            provider.validate()?;
            if by_id
                .insert(
                    (provider.organization_id.clone(), provider.id.clone()),
                    provider,
                )
                .is_some()
            {
                return Err(StoreError::IdentityConflict);
            }
        }
        let mut outbound = reqwest::Client::builder()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(10));
        if let Some(bundle) = ca_bundle {
            let certificates = reqwest::Certificate::from_pem_bundle(bundle)
                .map_err(|_| StoreError::InvalidIdentity)?;
            if certificates.is_empty() {
                return Err(StoreError::InvalidIdentity);
            }
            for certificate in certificates {
                outbound = outbound.add_root_certificate(certificate);
            }
        }
        let outbound = outbound.build().map_err(|_| StoreError::StoreUnavailable)?;
        Ok(Self {
            store,
            providers: Arc::new(by_id),
            outbound,
            clock: Arc::new(clock),
        })
    }

    pub fn router(self) -> Router {
        Router::new()
            .route("/v1/organizations/{org}/sso/{provider}/start", get(start))
            .route(
                "/v1/organizations/{org}/sso/{provider}/oidc",
                get(oidc_callback),
            )
            .route(
                "/v1/organizations/{org}/sso/{provider}/saml",
                post(saml_callback),
            )
            .route(
                "/v1/organizations/{org}/sso/{provider}/metadata",
                get(metadata),
            )
            .route(
                "/v1/organizations/{org}/sso/session",
                get(session).delete(sign_out),
            )
            .with_state(self)
    }

    fn provider(&self, org: &str, provider: &str) -> Result<&Provider, SsoError> {
        self.providers
            .get(&(org.into(), provider.into()))
            .ok_or(SsoError(StatusCode::NOT_FOUND))
    }
}

#[derive(Debug)]
struct SsoError(StatusCode);

impl IntoResponse for SsoError {
    fn into_response(self) -> Response {
        (self.0, "Identity request could not be completed.").into_response()
    }
}

fn denied(_: StoreError) -> SsoError {
    SsoError(StatusCode::UNAUTHORIZED)
}

fn cookie<'a>(headers: &'a HeaderMap, key: &str) -> Option<&'a str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|h| h.to_str().ok())
        .flat_map(|h| h.split(';'))
        .filter_map(|part| part.trim().split_once('='))
        .find(|(name, _)| *name == key)
        .map(|(_, value)| value)
}

fn callback_state(headers: &HeaderMap, supplied: &str) -> Result<(), SsoError> {
    let expected = cookie(headers, "pilsner_sso_state").unwrap_or_default();
    if supplied.len() == 43 && bool::from(expected.as_bytes().ct_eq(supplied.as_bytes())) {
        Ok(())
    } else {
        Err(SsoError(StatusCode::UNAUTHORIZED))
    }
}

fn add_cookie(response: &mut Response, value: String) -> Result<(), SsoError> {
    response.headers_mut().append(
        header::SET_COOKIE,
        HeaderValue::from_str(&value).map_err(|_| SsoError(StatusCode::INTERNAL_SERVER_ERROR))?,
    );
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(())
}

async fn start(
    State(app): State<Sso>,
    Path((org, provider)): Path<(String, String)>,
) -> Result<Response, SsoError> {
    let configured = app.provider(&org, &provider)?;
    let now = (app.clock)();
    let pending = app.store.begin_sso(&org, &provider, now).map_err(denied)?;
    let url = configured
        .authorization_url(&pending, now)
        .map_err(denied)?;
    let mut response = Redirect::to(&url).into_response();
    add_cookie(
        &mut response,
        format!(
            "pilsner_sso_state={}; Path=/; HttpOnly; Secure; SameSite=None; Max-Age=300",
            pending.state
        ),
    )?;
    Ok(response)
}

fn complete(
    app: &Sso,
    org: &str,
    provider: &str,
    state: &str,
    subject: &str,
    now: i64,
) -> Result<Response, SsoError> {
    let session = app
        .store
        .finish_sso(org, provider, state, subject, now)
        .map_err(denied)?;
    let mut response = Redirect::to(&format!("/console?org={org}")).into_response();
    add_cookie(
        &mut response,
        "pilsner_sso_state=; Path=/; HttpOnly; Secure; SameSite=None; Max-Age=0".into(),
    )?;
    add_cookie(
        &mut response,
        format!("pilsner_session={session}; Path=/; HttpOnly; Secure; SameSite=Lax; Max-Age=28800"),
    )?;
    Ok(response)
}

#[derive(Deserialize)]
struct Code {
    state: String,
    code: String,
}

#[derive(Deserialize)]
struct Tokens {
    id_token: String,
}

async fn oidc_callback(
    State(app): State<Sso>,
    Path((org, provider)): Path<(String, String)>,
    headers: HeaderMap,
    Query(code): Query<Code>,
) -> Result<Response, SsoError> {
    callback_state(&headers, &code.state)?;
    let configured = app.provider(&org, &provider)?;
    let Protocol::Oidc {
        token_url,
        redirect_url,
        client_id,
        client_secret,
        ..
    } = &configured.protocol
    else {
        return Err(SsoError(StatusCode::NOT_FOUND));
    };
    let now = (app.clock)();
    let pending = app
        .store
        .sso_pending(&org, &provider, &code.state, now)
        .map_err(denied)?;
    let mut params = vec![
        ("grant_type", "authorization_code"),
        ("code", code.code.as_str()),
        ("redirect_uri", redirect_url.as_str()),
        ("code_verifier", &pending.code_verifier),
    ];
    let mut request = app.outbound.post(token_url.clone());
    if let Some(secret) = client_secret {
        let encode = |value: &str| {
            url::form_urlencoded::byte_serialize(value.as_bytes()).collect::<String>()
        };
        request = request.basic_auth(encode(client_id), Some(encode(secret)));
    } else {
        params.push(("client_id", client_id));
    }
    let failure = |_| SsoError(StatusCode::BAD_GATEWAY);
    let mut response = request
        .form(&params)
        .send()
        .await
        .map_err(failure)?
        .error_for_status()
        .map_err(failure)?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(failure)? {
        if bytes.len() + chunk.len() > 128 * 1024 {
            return Err(SsoError(StatusCode::BAD_GATEWAY));
        }
        bytes.extend_from_slice(&chunk);
    }
    let tokens: Tokens =
        serde_json::from_slice(&bytes).map_err(|_| SsoError(StatusCode::BAD_GATEWAY))?;
    let now = (app.clock)();
    let subject = configured
        .verify_oidc(&tokens.id_token, &pending, now)
        .map_err(denied)?;
    complete(&app, &org, &provider, &pending.state, &subject, now)
}

#[derive(Deserialize)]
struct SamlForm {
    #[serde(rename = "RelayState")]
    state: String,
    #[serde(rename = "SAMLResponse")]
    response: String,
}

async fn saml_callback(
    State(app): State<Sso>,
    Path((org, provider)): Path<(String, String)>,
    headers: HeaderMap,
    Form(form): Form<SamlForm>,
) -> Result<Response, SsoError> {
    callback_state(&headers, &form.state)?;
    let configured = app.provider(&org, &provider)?;
    let now = (app.clock)();
    let pending = app
        .store
        .sso_pending(&org, &provider, &form.state, now)
        .map_err(denied)?;
    let subject = configured
        .verify_saml(&form.response, &pending, now)
        .map_err(denied)?;
    complete(&app, &org, &provider, &pending.state, &subject, now)
}

async fn metadata(
    State(app): State<Sso>,
    Path((org, provider)): Path<(String, String)>,
) -> Result<Response, SsoError> {
    match &app.provider(&org, &provider)?.protocol {
        Protocol::Saml {
            sp_entity_id,
            acs_url,
            ..
        } => Ok((
            [(header::CONTENT_TYPE, "application/samlmetadata+xml")],
            sp::sp_metadata_xml(sp_entity_id, acs_url.as_str()),
        )
            .into_response()),
        _ => Err(SsoError(StatusCode::NOT_FOUND)),
    }
}

async fn session(
    State(app): State<Sso>,
    Path(org): Path<String>,
    headers: HeaderMap,
) -> Result<Response, SsoError> {
    let token = cookie(&headers, "pilsner_session").ok_or(SsoError(StatusCode::UNAUTHORIZED))?;
    let session = app
        .store
        .session_identity(&org, token, (app.clock)())
        .map_err(denied)?
        .ok_or(SsoError(StatusCode::UNAUTHORIZED))?;
    Ok(([(header::CACHE_CONTROL, "no-store")], axum::Json(session)).into_response())
}

async fn sign_out(
    State(app): State<Sso>,
    Path(org): Path<String>,
    headers: HeaderMap,
) -> Result<Response, SsoError> {
    // A cross-origin browser cannot send this header without a successful CORS preflight.
    if headers
        .get("x-pilsner-request")
        .and_then(|value| value.to_str().ok())
        != Some("sign-out")
    {
        return Err(SsoError(StatusCode::FORBIDDEN));
    }
    if let Some(token) = cookie(&headers, "pilsner_session") {
        app.store
            .sign_out(&org, token, (app.clock)())
            .map_err(denied)?;
    }
    let mut response = StatusCode::NO_CONTENT.into_response();
    add_cookie(
        &mut response,
        "pilsner_session=; Path=/; HttpOnly; Secure; SameSite=Lax; Max-Age=0".into(),
    )?;
    Ok(response)
}

#[cfg(test)]
mod tests;
