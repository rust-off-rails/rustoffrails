//! The pombo sample against a stand-in for Pombo's API on localhost: what goes over the wire, what
//! each answer does to the job, and when the app never calls Pombo at all.

use std::sync::{Arc, Mutex};

use axum::{
    Router,
    body::Bytes,
    http::{HeaderMap, Method, StatusCode, Uri},
    response::{IntoResponse, Response},
};
use offrails_host::config::{AppEnv, Config, MailConfig, PomboConfig};
use offrails_host::jobs::{self, track_event::track_later};
use offrails_host::kernel::jobs::{JobState, executor, job, stage};
use offrails_host::kernel::mailer::{Attachment, Email, Mailer};
use offrails_host::kernel::pombo::{Pombo, PomboError};
use offrails_host::mailers::deliver_later;
use offrails_host::state::{select_mailer, select_pombo};
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, sea_query::Expr};
use serde_json::{Value, json};

use crate::support::TestApp;

const KEY: &str = "pombo_test_key_never_shown";

#[derive(Clone, Debug)]
struct Seen {
    method: Method,
    path: String,
    headers: HeaderMap,
    body: Value,
}

/// Answers with each response in turn, then repeats the last one.
struct Fake {
    url: String,
    seen: Arc<Mutex<Vec<Seen>>>,
}

type Answer = (u16, &'static [(&'static str, &'static str)], &'static str);

const OK: Answer = (202, &[], r#"{"ok":true,"outbox_message_id":"msg_1"}"#);

async fn fake(answers: Vec<Answer>) -> Fake {
    let seen: Arc<Mutex<Vec<Seen>>> = Arc::default();
    let log = seen.clone();
    let app = Router::new().fallback(
        move |method: Method, uri: Uri, headers: HeaderMap, body: Bytes| {
            let mut log = log.lock().unwrap();
            let (status, extra, text) = answers[log.len().min(answers.len() - 1)];
            log.push(Seen {
                method,
                path: uri.to_string(),
                headers,
                body: serde_json::from_slice(&body).unwrap_or(Value::Null),
            });
            let mut response: Response =
                (StatusCode::from_u16(status).unwrap(), text).into_response();
            for (name, value) in extra {
                response.headers_mut().insert(*name, value.parse().unwrap());
            }
            async move { response }
        },
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Fake { url, seen }
}

impl Fake {
    fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }

    fn pombo(&self) -> Pombo {
        Pombo::new(&self.url, KEY).unwrap()
    }
}

fn email() -> Email {
    Email::new("ada@example.com", "Hi", "<p>Hi</p>", "Hi")
}

fn from() -> lettre::message::Mailbox {
    "My App <hi@example.com>".parse().unwrap()
}

fn config(env: AppEnv, mailer: Option<&str>, key: Option<&str>, smtp: Option<&str>) -> Config {
    Config {
        env,
        mail: MailConfig {
            mailer: mailer.map(str::to_owned),
            smtp_url: smtp.map(str::to_owned),
            ..MailConfig::test()
        },
        pombo: PomboConfig {
            api_key: key.map(str::to_owned),
            ..PomboConfig::test()
        },
        ..Config::test()
    }
}

/// An app whose mail and events go to the stand-in.
async fn app_with(fake: &Fake) -> TestApp {
    let mut app = TestApp::new().await;
    app.state.mailer = Mailer::Pombo {
        client: fake.pombo(),
        from: from(),
    };
    app.state.pombo = Some(fake.pombo());
    app
}

/// Runs every due job.
async fn drain(app: &TestApp) {
    executor::drain(
        app.db(),
        &jobs::dispatch_fn(app.state.clone()),
        jobs::worker_config,
        None,
        false,
    )
    .await
    .unwrap();
}

/// As if the backoff had passed.
async fn make_due(app: &TestApp, id: i64) {
    job::Entity::update_many()
        .col_expr(
            job::Column::ScheduledAt,
            Expr::value(chrono::Utc::now() - chrono::Duration::seconds(1)),
        )
        .filter(job::Column::Id.eq(id))
        .exec(app.db())
        .await
        .unwrap();
    stage(app.db(), chrono::Utc::now()).await.unwrap();
}

async fn only_job(app: &TestApp) -> job::Model {
    let mut rows = job::Entity::find().all(app.db()).await.unwrap();
    assert_eq!(rows.len(), 1);
    rows.remove(0)
}

#[tokio::test]
async fn an_email_is_sent_as_rendered_with_the_key_in_the_header() {
    let fake = fake(vec![OK]).await;
    let id = fake
        .pombo()
        .send(&from(), &email().reply_to("help@example.com"))
        .await
        .unwrap();
    assert_eq!(id, "msg_1");
    let seen = fake.seen();
    assert_eq!(seen[0].method, Method::POST);
    assert_eq!(seen[0].path, "/api/v1/transactional_emails");
    assert_eq!(seen[0].headers["authorization"], format!("Bearer {KEY}"));
    assert_eq!(seen[0].body["from"], "My App <hi@example.com>");
    assert_eq!(seen[0].body["to"], "ada@example.com");
    assert_eq!(seen[0].body["subject"], "Hi");
    assert_eq!(seen[0].body["html"], "<p>Hi</p>");
    assert_eq!(seen[0].body["text"], "Hi");
    assert_eq!(seen[0].body["reply_to"], "help@example.com");
}

#[tokio::test]
async fn what_pombo_cannot_carry_is_refused_not_dropped() {
    let fake = fake(vec![OK]).await;
    for bad in [
        email().cc("bob@example.com"),
        email().bcc("bob@example.com"),
        email().attach(Attachment::new("a.txt", "text/plain", b"x")),
        Email::new("ada@example.com", "Hi\r\nBcc: eve@example.com", "x", "x"),
    ] {
        let error = fake.pombo().send(&from(), &bad).await.unwrap_err();
        assert!(matches!(error, PomboError::Refused(_)), "{error}");
    }
    assert!(fake.seen().is_empty());
}

#[tokio::test]
async fn a_retried_job_sends_the_same_idempotency_key() {
    let fake = fake(vec![(503, &[], "{}"), OK]).await;
    let app = app_with(&fake).await;
    deliver_later(app.db(), email()).await.unwrap();
    drain(&app).await;
    let job = only_job(&app).await;
    assert_eq!(job.state, JobState::Retryable);
    make_due(&app, job.id).await;
    drain(&app).await;
    assert_eq!(only_job(&app).await.state, JobState::Completed);
    let seen = fake.seen();
    assert_eq!(seen.len(), 2);
    assert_eq!(
        seen[0].headers["idempotency-key"],
        seen[1].headers["idempotency-key"]
    );
}

#[tokio::test]
async fn different_emails_never_share_an_idempotency_key() {
    let fake = fake(vec![OK]).await;
    let pombo = fake.pombo();
    let keyed = email().key("receipt-1");
    let other = Email {
        to: "bob@example.com".to_owned(),
        ..keyed.clone()
    };
    for e in [&keyed, &keyed, &other, &email(), &email()] {
        pombo.send(&from(), e).await.unwrap();
    }
    let keys: Vec<_> = fake
        .seen()
        .iter()
        .map(|s| s.headers["idempotency-key"].clone())
        .collect();
    assert_eq!(keys[0], keys[1], "the same email with the same key");
    assert_ne!(keys[0], keys[2], "another recipient");
    assert_ne!(keys[3], keys[4], "no key: two sends on purpose");
}

#[tokio::test]
async fn a_refused_email_is_discarded_with_the_reason() {
    let refused = r#"{"error":"invalid","message":"the address bounced before"}"#;
    let fake = fake(vec![(422, &[], refused)]).await;
    let app = app_with(&fake).await;
    deliver_later(app.db(), email()).await.unwrap();
    drain(&app).await;
    let job = only_job(&app).await;
    assert_eq!(job.state, JobState::Discarded);
    assert!(
        job.errors
            .to_string()
            .contains("the address bounced before")
    );
}

#[tokio::test]
async fn a_rate_limit_waits_without_using_an_attempt() {
    let fake = fake(vec![(429, &[("retry-after", "120")], "{}")]).await;
    let app = app_with(&fake).await;
    deliver_later(app.db(), email()).await.unwrap();
    drain(&app).await;
    let job = only_job(&app).await;
    assert_eq!(job.state, JobState::Scheduled);
    let wait = (job.scheduled_at - chrono::Utc::now()).num_seconds();
    assert!((100..=121).contains(&wait), "{wait}");
}

#[tokio::test]
async fn a_bad_key_keeps_the_email_for_a_retry() {
    let fake = fake(vec![(401, &[], "{}")]).await;
    let error = fake.pombo().send(&from(), &email()).await.unwrap_err();
    assert!(matches!(error, PomboError::Retry(_)));
    assert!(error.to_string().contains("POMBO_API_KEY"));
}

#[tokio::test]
async fn an_event_reaches_pombo_through_a_job() {
    // An empty 202 is enough: nothing in the answer is read.
    let fake = fake(vec![(202, &[], "")]).await;
    let app = app_with(&fake).await;
    track_later(
        app.db(),
        "signup",
        "ada@example.com",
        json!({"plan": "free"}),
    )
    .await
    .unwrap();
    drain(&app).await;
    assert_eq!(only_job(&app).await.state, JobState::Completed);
    let seen = fake.seen();
    assert_eq!(seen[0].path, "/api/v1/events");
    assert_eq!(
        seen[0].body,
        json!({"event": "signup", "email": "ada@example.com", "properties": {"plan": "free"}})
    );
    let not_an_object = track_later(app.db(), "signup", "ada@example.com", json!("free")).await;
    assert!(not_an_object.is_err());
}

#[tokio::test]
async fn delivery_ids_cannot_change_the_path() {
    let fake = fake(vec![(200, &[], r#"{"status":"bounced"}"#)]).await;
    let delivery = fake.pombo().delivery("../events?x=1").await.unwrap();
    assert_eq!(delivery.status, "bounced");
    assert_eq!(
        fake.seen()[0].path,
        "/api/v1/transactional_emails/..%2Fevents%3Fx=1"
    );
}

#[tokio::test]
async fn the_key_only_travels_over_https_and_never_follows_a_redirect() {
    assert!(Pombo::new("http://flypombo.com", KEY).is_err());
    assert!(Pombo::new("http://localhost.evil.example", KEY).is_err());
    assert!(Pombo::new("https://flypombo.com", KEY).is_ok());
    assert!(Pombo::new("https://flypombo.com/", KEY).is_ok());
    assert!(Pombo::new("https://flypombo.com/api/v1", KEY).is_err());
    assert!(Pombo::new("https://flypombo.com", "a b").is_err());

    let elsewhere = fake(vec![OK]).await;
    let to: &'static str = Box::leak(format!("{}/x", elsewhere.url).into_boxed_str());
    let headers: &'static [(&str, &str)] = Box::leak(Box::new([("location", to)]));
    let fake = fake(vec![(307, headers, "{}")]).await;
    assert!(fake.pombo().send(&from(), &email()).await.is_err());
    assert!(elsewhere.seen().is_empty());
}

#[test]
fn the_pombo_key_never_shows_in_debug() {
    let c = config(AppEnv::Production, None, Some(KEY), None);
    let client = select_pombo(&c).unwrap().unwrap();
    for shown in [format!("{c:?}"), format!("{client:?}")] {
        assert!(!shown.contains(KEY));
        assert!(shown.contains("[redacted]"));
    }
}

#[tokio::test]
async fn development_and_tests_never_reach_pombo_by_default() {
    let db = offrails_host::kernel::db::connect("sqlite::memory:", 1)
        .await
        .unwrap();
    for (env, kind) in [
        (AppEnv::Development, "local (dev mailbox)"),
        (AppEnv::Test, "memory (tests)"),
    ] {
        let c = config(env, None, Some(KEY), None);
        assert_eq!(select_mailer(&c, &db).unwrap().kind(), kind);
        assert!(select_pombo(&c).unwrap().is_none());
    }
    // Asked for by name, development does, and `MAILER=pombo` is a value the config accepts.
    assert!(offrails_host::kernel::mailer::NAMES.contains(&"pombo"));
    let c = config(AppEnv::Development, Some("pombo"), Some(KEY), None);
    assert_eq!(select_mailer(&c, &db).unwrap().kind(), "pombo");
    assert!(select_pombo(&c).unwrap().is_some());
}

#[tokio::test]
async fn production_picks_pombo_from_its_key_and_never_guesses_between_two() {
    let db = offrails_host::kernel::db::connect("sqlite::memory:", 1)
        .await
        .unwrap();
    let smtp = Some("smtps://u:p@smtp.example.com:465");
    let prod = |mailer, key, smtp| {
        select_mailer(&config(AppEnv::Production, mailer, key, smtp), &db).map(|m| m.kind())
    };
    assert_eq!(prod(None, Some(KEY), None).unwrap(), "pombo");
    assert_eq!(prod(None, None, smtp).unwrap(), "smtp");
    assert_eq!(prod(Some("smtp"), Some(KEY), smtp).unwrap(), "smtp");
    assert_eq!(prod(Some("pombo"), Some(KEY), smtp).unwrap(), "pombo");
    assert!(prod(None, Some(KEY), smtp).is_err());
    assert!(prod(Some("pombo"), None, None).is_err());
}
