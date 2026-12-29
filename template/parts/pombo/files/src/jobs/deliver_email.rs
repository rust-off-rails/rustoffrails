//! `deliver_later`: the job that sends a rendered email, with retries. Never for an email that
//! carries a token (a sign-in link, a reset): job args are readable in the jobs dashboard.
//! GUIDE: .offrails/guides/mailers.md#delivering

use chrono::{DateTime, Utc};
use sea_orm::ConnectionTrait;
use serde::{Deserialize, Serialize};

use crate::{
    error::AppError,
    jobs::{self, Inserted, JobInfo, Outcome, Worker},
    kernel::{mailer::Email, pombo::PomboError},
    state::AppState,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeliverEmailJob {
    // WHY: flattened, so a row that is a bare `Email` still decodes.
    #[serde(flatten)]
    pub email: Email,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<DateTime<Utc>>,
}

impl Worker for DeliverEmailJob {
    const NAME: &'static str = "deliver_email";
    const QUEUE: &'static str = "mailers"; // APP: must be in APP_QUEUES, as it is by default
    const MAX_ATTEMPTS: i32 = 10;

    async fn perform(self, _job: &JobInfo, state: &AppState) -> anyhow::Result<Outcome> {
        if let Some(at) = self.expires_at
            && at <= Utc::now()
        {
            return Ok(Outcome::Discard(format!(
                "expired at {at} before it was delivered"
            )));
        }
        match state.mailer.deliver(self.email).await {
            Ok(()) => Ok(Outcome::Done),
            Err(e) => retry_or_give_up(e),
        }
    }
}

/// A refusal is final, a rate limit waits without using up an attempt, the rest retries.
pub fn retry_or_give_up(error: anyhow::Error) -> anyhow::Result<Outcome> {
    match error.downcast_ref::<PomboError>() {
        Some(PomboError::Refused(_)) => Ok(Outcome::Discard(error.to_string())),
        Some(PomboError::RateLimited(seconds)) => Ok(Outcome::Snooze(chrono::Duration::seconds(
            i64::try_from(*seconds).unwrap_or(60),
        ))),
        _ => Err(error),
    }
}

// INVARIANT: the key is set once, when the job is queued, so every retry sends the same one (test: a_retried_job_sends_the_same_idempotency_key)
fn keyed(mut email: Email) -> Email {
    email
        .key
        .get_or_insert_with(|| uuid::Uuid::new_v4().to_string());
    email
}

/// Action Mailer's `deliver_later`. Pass the transaction that made the email true.
pub async fn deliver_later(db: &impl ConnectionTrait, email: Email) -> Result<Inserted, AppError> {
    let email = keyed(email);
    jobs::enqueue(
        db,
        DeliverEmailJob {
            email,
            expires_at: None,
        },
    )
    .await
}

/// Time-limited mail without a secret (an event reminder): discarded once expired.
pub async fn deliver_later_until(
    db: &impl ConnectionTrait,
    email: Email,
    expires_at: DateTime<Utc>,
) -> Result<Inserted, AppError> {
    let job = DeliverEmailJob {
        email: keyed(email),
        expires_at: Some(expires_at),
    };
    Ok(job.into_job().max_attempts(5).insert(db).await?)
}
