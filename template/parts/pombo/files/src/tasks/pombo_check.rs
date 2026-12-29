//! `app task pombo_check [<address>]`: proves the Pombo setup from where it runs. Checks the key
//! and its scopes; with an address, sends the test email there and reports what happened to it.

use std::time::Duration;

use crate::{kernel::pombo::Pombo, mailers::test_mailer, state::AppState};

const WAIT: Duration = Duration::from_secs(120);
const EVERY: Duration = Duration::from_secs(3);

pub async fn run(state: &AppState, args: Vec<String>) -> anyhow::Result<()> {
    let c = &state.config;
    let Some(key) = c.pombo.api_key.as_deref() else {
        anyhow::bail!("POMBO_API_KEY is not set");
    };
    let pombo = Pombo::new(&c.pombo.url, key)?;
    let ping = pombo.ping().await?;
    println!("key: ok ({})", ping.organization.name);
    let has = |scope: &str| ping.scopes.iter().any(|s| s == scope);
    println!(
        "events:write: {}",
        if has("events:write") {
            "yes"
        } else {
            "no (track_later will fail)"
        }
    );
    if !has("transactional:send") {
        anyhow::bail!("the key lacks the transactional:send scope, so it can't send email");
    }
    println!("transactional:send: yes");
    println!("this environment delivers through: {}", state.mailer.kind());

    let Some(to) = args.first() else {
        println!("to send a test email: app task pombo_check <address>");
        return Ok(());
    };
    let from = c
        .mail
        .from
        .parse()
        .map_err(|_| anyhow::anyhow!("MAIL_FROM is not a valid address"))?;
    let id = pombo.send(&from, &test_mailer::test_email(c, to)?).await?;
    println!("accepted: {id}");
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let delivery = pombo.delivery(&id).await?;
        match delivery.status.as_str() {
            "queued" if tokio::time::Instant::now() < deadline => tokio::time::sleep(EVERY).await,
            "queued" => anyhow::bail!(
                "still queued after {}s{}",
                WAIT.as_secs(),
                delivery
                    .last_error
                    .map(|e| format!(": {e}"))
                    .unwrap_or_default()
            ),
            "sent" => {
                println!("sent to {to}");
                return Ok(());
            }
            other => anyhow::bail!("{other}: {}", delivery.last_error.unwrap_or_default()),
        }
    }
}
