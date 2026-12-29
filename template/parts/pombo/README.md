# pombo

Email through [Pombo](https://flypombo.com)'s API for Rust off Rails apps, instead of an SMTP server. Your mailers, templates and previews don't change: this part adds another way to deliver them. Pombo is the email tool we recommend; it is optional, and SMTP keeps working.

- **One setting.** Production sends through Pombo as soon as `POMBO_API_KEY` is set. With `SMTP_URL` set too, the app refuses to boot until `MAILER` says which one.
- **Retries that don't send twice.** `deliver_later` gives each email a key when it is queued, and every retry sends the same `Idempotency-Key`.
- **Each answer has its own outcome.** A timeout or a 5xx retries, a 429 waits for `Retry-After` without using up an attempt, and a refusal is discarded with Pombo's reason on the job.
- **App events.** `track_later(&txn, "signup", &user.email, json!({}))` tells Pombo what happened, so a sequence there can start. It is queued in your transaction: no event for work that rolled back.
- **Nothing leaves development.** Email goes to the dev mailbox and events are skipped unless `MAILER=pombo`.
- **A command that proves the setup.** `app task pombo_check you@example.com` checks the key and its scopes, sends the test email and waits for the result.

Guide: [`.offrails/guides/mailers.md`](https://rustoffrails.org/docs/guides/mailers#pombo). Depends on: [mailer](../mailer/), [jobs](../jobs/).

## Screens

No UI. Emails show in the [dev mailbox](../dev-mailbox/), and their jobs in the [jobs dashboard](../jobs-dashboard/).

## Install

`tools/install.sh pombo <app>` does it all, dependencies first. By hand, after the [mailer](../mailer/) and [jobs](../jobs/) samples:

1. `cargo add reqwest --no-default-features --features rustls,json,http2` (never with a version).
2. Copy `files/` into the app, keeping the paths. In the test file replace `offrails_host` with your crate name.
3. Wiring, each at its `samples: <anchor>` comment (exact text in `sample.toml`):
   - `src/kernel/mod.rs`: `pub mod pombo;`.
   - `src/kernel/mailer.rs`: `"pombo"` in `NAMES`, the `Mailer::Pombo` variant, and its arms in `deliver` and `kind`.
   - `src/mailers/select.rs`: the `MAILER=pombo` arm, and the production arm.
   - `src/mailers/mod.rs`: the `deliver_later` and `deliver_later_until` re-export.
   - `src/jobs/mod.rs`: `deliver_email` and `track_event` at the four worker anchors.
   - `src/config.rs`: a `pombo: PomboConfig` field on `Config`, and the `PomboConfig` section.
   - `src/state.rs`: a `pombo: Option<Pombo>` field, and the `select_pombo` function.
   - `src/tasks/mod.rs`: `pombo_check`. `src/controllers/dev.rs`: the `POMBO_API_KEY` fact on `/dev/system`.
   - `.env.example`: `POMBO_API_KEY`, `MAILER`, `POMBO_URL`; `compose.yaml`: `POMBO_API_KEY`. `tests/app/main.rs`: `mod pombo_test;`.
4. `cargo fmt --all`, then the Definition of Done.

## After installing

1. In Pombo, add and verify the domain in `MAIL_FROM`.
2. Create an API key with the `transactional:send` scope, plus `events:write` if you use `track_later`.
3. Set `POMBO_API_KEY` in the deploy configuration, never in the repo.
4. Run `app task pombo_check <your address>` on the server.
5. Run a worker (`app worker`, or `APP_INLINE_WORKER=true` on one server) with the `mailers` and `default` queues: `deliver_later` and `track_later` are jobs.

## Adapting it

- **Your own idempotency key**: `email.key("receipt-42")`, when a business id should decide what counts as the same email.
- **Another Pombo host**: `POMBO_URL` (https, or http on localhost).
- **Back to SMTP**: set `SMTP_URL`, unset `POMBO_API_KEY`.

## What this does not cover

- **cc, bcc and attachments.** An email with any of them is refused, not sent without them. Use SMTP if the app needs them.
- **Bounce and complaint webhooks.** Pombo stops sending to addresses that bounced; the app isn't told. `Pombo::delivery(id)` reads the status of one email.
- **Exactly-once events.** An event can arrive twice after a retry.
- **Emails with a token** (sign-in links, resets). They still go through `state.mailer.deliver` in a job of their own, never `deliver_later`: job args are readable in the jobs dashboard.
