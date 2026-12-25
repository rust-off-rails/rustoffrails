//! Which mailer delivers, per environment. Development always uses the dev mailbox unless `MAILER`
//! says otherwise, so a copied `SMTP_URL` can never email real people.
//! GUIDE: .offrails/guides/mailers.md#kernel-spec-srckernelmailerrs

use sea_orm::DatabaseConnection;

use crate::{
    config::{AppEnv, Config},
    kernel::mailer::Mailer,
};

/// Which mailer this environment uses.
/// INVARIANT: development is always the dev mailbox unless MAILER says otherwise, even with SMTP_URL set (test: development_always_uses_the_dev_mailbox_even_with_smtp_url_set).
pub fn select_mailer(c: &Config, db: &DatabaseConnection) -> anyhow::Result<Mailer> {
    let from: lettre::message::Mailbox = c
        .mail
        .from
        .parse()
        .map_err(|_| anyhow::anyhow!("MAIL_FROM is not a valid address: {:?}", c.mail.from))?;
    let smtp = |url: Option<&str>| match url {
        Some(url) => Mailer::smtp(url, from.clone()),
        None => anyhow::bail!("MAILER=smtp needs SMTP_URL"),
    };
    Ok(match (c.env, c.mail.mailer.as_deref()) {
        (AppEnv::Test, _) => Mailer::memory(),
        (_, Some("smtp")) => smtp(c.mail.smtp_url.as_deref())?,
        (_, Some("local")) => Mailer::local(db.clone(), from),
        (_, Some("log")) => Mailer::Log,
        // samples: mailer selection
        (_, Some(other)) => anyhow::bail!("unknown MAILER {other:?}"),
        (AppEnv::Development, None) => Mailer::local(db.clone(), from),
        // samples: mailer production
        (AppEnv::Production, None) => match c.mail.smtp_url.as_deref() {
            Some(url) => smtp(Some(url))?,
            None => {
                tracing::warn!("SMTP_URL is not set: email is logged, not sent");
                Mailer::Log
            }
        },
    })
}
