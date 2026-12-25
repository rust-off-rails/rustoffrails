//! Pombo (flypombo.com) over its REST API: transactional email the app rendered itself, delivery
//! status, and app events that start Pombo sequences. `Mailer::Pombo` sends through it.
//!
//! Errors say whether trying again can help (`PomboError::Refused` never does), so the job that
//! sends decides without reading messages.
//! GUIDE: .offrails/guides/mailers.md#pombo

use std::{sync::Arc, time::Duration};

use lettre::message::Mailbox;
use reqwest::{Method, StatusCode, Url};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::kernel::mailer::{Email, validate};

pub const DEFAULT_URL: &str = "https://flypombo.com";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const TIMEOUT: Duration = Duration::from_secs(20);
const MAX_RESPONSE_BYTES: usize = 64 * 1024;
/// Without a usable `Retry-After` on a 429.
const DEFAULT_RETRY_AFTER: u64 = 60;

#[derive(Debug, thiserror::Error)]
pub enum PomboError {
    /// No answer, a 5xx, or a key problem someone can fix (401, 403): keep the email and retry.
    #[error("Pombo: {0}")]
    Retry(String),
    /// 429: the key's hourly budget is spent. Seconds until it resets.
    #[error("Pombo: rate limited, retry in {0}s")]
    RateLimited(u64),
    /// This message will never be accepted as it is: sending it again gives the same answer.
    #[error("Pombo refused: {0}")]
    Refused(String),
}

/// `GET /ping`: who the key belongs to and what it may do.
#[derive(Debug, Deserialize)]
pub struct Ping {
    pub organization: Organization,
    #[serde(default)]
    pub scopes: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct Organization {
    pub name: String,
}

/// `GET /transactional_emails/{id}`.
#[derive(Debug, Deserialize)]
pub struct Delivery {
    /// `queued`, `sent`, `failed`, `bounced` or `complained`.
    pub status: String,
    #[serde(default)]
    pub delivered_at: Option<String>,
    #[serde(default)]
    pub last_error: Option<String>,
}

#[derive(Deserialize)]
struct Accepted {
    outbox_message_id: String,
}

// WHY: one pointer. `AppState` holds a client twice (the mailer, and for events), and every open
// socket of the realtime sample keeps copies of `AppState` in a future with a size budget.
#[derive(Clone)]
pub struct Pombo(Arc<Inner>);

struct Inner {
    http: reqwest::Client,
    base: Url,
    api_key: String,
}

// SECURITY: the API key can send mail as this app; Debug never shows it (test: the_pombo_key_never_shows_in_debug)
impl std::fmt::Debug for Pombo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pombo")
            .field("base", &self.0.base.as_str())
            .field("api_key", &"[redacted]")
            .finish()
    }
}

impl Pombo {
    // SECURITY: the key travels on every request, so plain http is refused except to this machine,
    // and no redirect is followed (test: the_key_only_travels_over_https_and_never_follows_a_redirect)
    pub fn new(base: &str, api_key: &str) -> anyhow::Result<Self> {
        let base = Url::parse(base.trim_end_matches('/'))
            .map_err(|_| anyhow::anyhow!("POMBO_URL is not a valid URL"))?;
        let local = matches!(base.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
        if base.scheme() != "https" && !(base.scheme() == "http" && local) {
            anyhow::bail!("POMBO_URL must be https:// (http:// only for localhost)");
        }
        // WHY: `call` adds /api/v1. With it here too every request is a 404, which reads as a
        // refusal and discards the email.
        if base.path() != "/" || base.query().is_some() {
            anyhow::bail!("POMBO_URL is the address only (https://flypombo.com), no /api/v1");
        }
        if api_key.is_empty() || !api_key.chars().all(|c| c.is_ascii_graphic()) {
            anyhow::bail!("POMBO_API_KEY is empty or has a space or line break in it");
        }
        let http = reqwest::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok(Self(Arc::new(Inner {
            http,
            base,
            api_key: api_key.to_owned(),
        })))
    }

    /// Hands one email to Pombo and returns its id there. Accepted, not yet delivered: ask
    /// [`Pombo::delivery`] for what happened next.
    pub async fn send(&self, from: &Mailbox, email: &Email) -> Result<String, PomboError> {
        validate(email).map_err(|e| PomboError::Refused(format!("{e:#}")))?;
        // INVARIANT: what Pombo can't carry is refused, never dropped (test: what_pombo_cannot_carry_is_refused_not_dropped)
        if !email.cc.is_empty() || !email.bcc.is_empty() {
            return Err(PomboError::Refused(
                "cc and bcc are not supported; send one email per recipient".to_owned(),
            ));
        }
        if !email.attachments.is_empty() {
            return Err(PomboError::Refused(
                "attachments are not supported; link to the file instead".to_owned(),
            ));
        }
        let to: Mailbox = email
            .to
            .parse()
            .map_err(|_| PomboError::Refused("the recipient is not a valid address".to_owned()))?;
        let mut body = json!({
            "from": from.to_string(),
            "to": to.email.to_string(),
            "subject": email.subject,
            "html": email.html,
        });
        if !email.text.is_empty() {
            body["text"] = json!(email.text);
        }
        if let Some(reply_to) = &email.reply_to {
            body["reply_to"] = json!(reply_to);
        }
        let key = idempotency_key(email, &body);
        let accepted: Accepted = self
            .call(
                Method::POST,
                &["transactional_emails"],
                Some(&body),
                Some(&key),
            )
            .await?;
        Ok(accepted.outbox_message_id)
    }

    /// What happened to an email after [`Pombo::send`] returned its id.
    pub async fn delivery(&self, id: &str) -> Result<Delivery, PomboError> {
        self.call(Method::GET, &["transactional_emails", id], None, None)
            .await
    }

    /// Records an event on the contact with this address (created if new); Pombo sequences that
    /// listen for `event` start from it. Needs the `events:write` scope.
    pub async fn event(
        &self,
        event: &str,
        email: &str,
        properties: &Map<String, Value>,
    ) -> Result<(), PomboError> {
        let body = json!({ "event": event, "email": email, "properties": properties });
        // WHY: any 2xx is enough. Nothing in the answer is used, and a retry over its shape
        // would record the event again.
        self.request(Method::POST, &["events"], Some(&body), None)
            .await?;
        Ok(())
    }

    /// Checks the key without sending anything.
    pub async fn ping(&self) -> Result<Ping, PomboError> {
        self.call(Method::GET, &["ping"], None, None).await
    }

    async fn call<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &[&str],
        body: Option<&Value>,
        idempotency_key: Option<&str>,
    ) -> Result<T, PomboError> {
        let bytes = self.request(method, path, body, idempotency_key).await?;
        serde_json::from_slice(&bytes)
            .map_err(|_| PomboError::Retry("2xx without the expected JSON".to_owned()))
    }

    /// The body of a 2xx answer; anything else is the error that says what to do next.
    async fn request(
        &self,
        method: Method,
        path: &[&str],
        body: Option<&Value>,
        idempotency_key: Option<&str>,
    ) -> Result<Vec<u8>, PomboError> {
        let mut url = self.0.base.clone();
        // WHY: path segments, not a formatted string: an id can't add a segment or a query.
        url.path_segments_mut()
            .map_err(|()| PomboError::Refused("POMBO_URL cannot have a path".to_owned()))?
            .extend(["api", "v1"])
            .extend(path);
        let mut request = self
            .0
            .http
            .request(method, url)
            .bearer_auth(&self.0.api_key);
        if let Some(body) = body {
            request = request.json(body);
        }
        if let Some(key) = idempotency_key {
            request = request.header("Idempotency-Key", key);
        }
        let mut response = request
            .send()
            .await
            .map_err(|e| PomboError::Retry(e.without_url().to_string()))?;
        let status = response.status();
        let retry_after = response
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<u64>().ok());
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|e| PomboError::Retry(e.without_url().to_string()))?
        {
            if bytes.len() + chunk.len() > MAX_RESPONSE_BYTES {
                return Err(PomboError::Retry("the answer is too large".to_owned()));
            }
            bytes.extend_from_slice(&chunk);
        }
        if status.is_success() {
            return Ok(bytes);
        }
        let message = serde_json::from_slice::<Value>(&bytes)
            .ok()
            .and_then(|v| v["message"].as_str().map(str::to_owned))
            .unwrap_or_else(|| "no message".to_owned());
        Err(match status {
            StatusCode::TOO_MANY_REQUESTS => {
                PomboError::RateLimited(retry_after.unwrap_or(DEFAULT_RETRY_AFTER).clamp(1, 3600))
            }
            StatusCode::UNAUTHORIZED => {
                PomboError::Retry("401: POMBO_API_KEY is wrong or revoked".to_owned())
            }
            StatusCode::FORBIDDEN => PomboError::Retry(format!("403: {message}")),
            StatusCode::BAD_REQUEST
            | StatusCode::NOT_FOUND
            | StatusCode::PAYLOAD_TOO_LARGE
            | StatusCode::UNPROCESSABLE_ENTITY => {
                PomboError::Refused(format!("{}: {message}", status.as_u16()))
            }
            _ => PomboError::Retry(format!("{}: {message}", status.as_u16())),
        })
    }
}

/// The same email retried gives the same key. An email without a `key` gets a new one per call:
/// two identical emails sent on purpose both arrive.
// WHY: the content is hashed in, so reusing one `key` for another recipient or text is another
// email, not a 422 from Pombo.
fn idempotency_key(email: &Email, body: &Value) -> String {
    let key = email
        .key
        .clone()
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let digest = Sha256::digest(format!("{key}\n{body}").as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}
