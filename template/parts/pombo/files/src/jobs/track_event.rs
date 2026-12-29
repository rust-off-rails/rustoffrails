//! `track_later`: tells Pombo something happened in the app (`signup`, `order.paid`), so a
//! sequence there can react. Queued in the caller's transaction: no event for work rolled back.
//! GUIDE: .offrails/guides/mailers.md#pombo

use sea_orm::ConnectionTrait;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::{
    error::AppError,
    jobs::{self, Inserted, JobInfo, Outcome, Worker, deliver_email::retry_or_give_up},
    state::AppState,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrackEventJob {
    pub event: String,
    pub email: String,
    #[serde(default)]
    pub properties: Map<String, Value>,
}

impl Worker for TrackEventJob {
    const NAME: &'static str = "track_event";
    const MAX_ATTEMPTS: i32 = 10;

    async fn perform(self, _job: &JobInfo, state: &AppState) -> anyhow::Result<Outcome> {
        // INVARIANT: development and tests never send real events (test: development_and_tests_never_reach_pombo_by_default)
        let Some(pombo) = &state.pombo else {
            tracing::info!(event = %self.event, "event not sent (Pombo is not in use here)");
            return Ok(Outcome::Done);
        };
        match pombo
            .event(&self.event, &self.email, &self.properties)
            .await
        {
            Ok(()) => Ok(Outcome::Done),
            Err(e) => retry_or_give_up(e.into()),
        }
    }
}

/// `track_later(&txn, "signup", &user.email, json!({ "plan": "free" })).await?`
///
/// A retry after a lost answer can record an event twice: Pombo has no idempotency key for
/// events. `properties` is a JSON object. Never put a secret in `properties`: job args are readable in the jobs dashboard.
pub async fn track_later(
    db: &impl ConnectionTrait,
    event: &str,
    email: &str,
    properties: Value,
) -> Result<Inserted, AppError> {
    let Value::Object(properties) = properties else {
        return Err(anyhow::anyhow!("track_later: properties must be a JSON object").into());
    };
    jobs::enqueue(
        db,
        TrackEventJob {
            event: event.to_owned(),
            email: email.to_owned(),
            properties,
        },
    )
    .await
}
