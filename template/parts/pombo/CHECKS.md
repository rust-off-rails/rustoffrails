# pombo: checks

What "working and safe" means for the Pombo part, and the test that proves each item. `tools/security-check.sh` fails when a test named here doesn't exist; `tools/ci.sh pombo` runs them all on SQLite and Postgres. The tests talk to a stand-in on localhost, never to Pombo.

## Threat model

The part adds no routes. Its attack surface is the API key and the requests the app makes.

| STRIDE | Threat | Control | Test |
|--------|--------|---------|------|
| Spoofing | A line break in a subject or address adds recipients | `mailer::validate` runs before anything is sent, as for every mailer | `what_pombo_cannot_carry_is_refused_not_dropped` |
| Tampering | An id with `/` or `?` in it reaches another endpoint | URLs are built from path segments, which are encoded | `delivery_ids_cannot_change_the_path` |
| Repudiation | An email is refused and nobody knows why | The job is discarded with Pombo's reason | `a_refused_email_is_discarded_with_the_reason` |
| Information disclosure | The API key shows in logs or `/dev/introspect.json` | Hand-written `Debug` on `Pombo` and `PomboConfig` | `the_pombo_key_never_shows_in_debug` |
| Information disclosure | The API key goes over plain http or to another host | https is required (http only on localhost), and redirects are not followed | `the_key_only_travels_over_https_and_never_follows_a_redirect` |
| Information disclosure | Development or tests email real people with a copied key | Pombo is used there only when `MAILER=pombo` asks for it | `development_and_tests_never_reach_pombo_by_default` |
| Denial of service | A spent rate limit uses up every attempt | A 429 waits for `Retry-After` and keeps the attempt | `a_rate_limit_waits_without_using_an_attempt` |
| Elevation of privilege | n/a: the part grants the visitor nothing | — | — |

## Invariants

| Invariant | Test |
|-----------|------|
| The email arrives as the app rendered it, with the key in the header | `an_email_is_sent_as_rendered_with_the_key_in_the_header` |
| Every retry of a queued email sends the same idempotency key | `a_retried_job_sends_the_same_idempotency_key` |
| Two different emails never share a key | `different_emails_never_share_an_idempotency_key` |
| A wrong key loses no email | `a_bad_key_keeps_the_email_for_a_retry` |
| An event reaches Pombo through a job | `an_event_reaches_pombo_through_a_job` |
| Production never guesses between two ways to deliver | `production_picks_pombo_from_its_key_and_never_guesses_between_two` |

## Checked by hand

`app task pombo_check <address>` against a real Pombo account with a verified domain.
