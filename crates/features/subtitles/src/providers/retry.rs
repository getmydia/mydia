//! Req's `:safe_transient` retry policy (`Req.Steps.retry/1`), shared by the
//! Gestdown and `OpenSubtitles` adapters.
//!
//! Safe requests (GET and HEAD) retry HTTP 408/429/500/502/503/504 and
//! transport timeouts, refused connections and closed connections, up to
//! three retries (four attempts). A 429 or 503 honours `Retry-After`;
//! otherwise the delay is `trunc(2^n * 1000 * (1 - 0.1 * rand))` ms.
//! POSTs and other methods are sent once.

use std::time::Duration;

use mydia_net::{Method, NetError, RawReply, RawRequest};

use super::ProviderCtx;

/// `Req.Steps`'s `max_retries: 3`: four requests including the first.
const MAX_RETRIES: u32 = 3;

/// Sends `req` with Req's `:safe_transient` retry policy.
pub(super) async fn send(ctx: &ProviderCtx, req: RawRequest) -> Result<RawReply, NetError> {
    if !matches!(req.method, Method::Get | Method::Head) {
        return ctx.client.raw(req).await;
    }
    let mut attempt = 0u32;
    loop {
        let outcome = ctx.client.raw(req.clone()).await;
        let retry_after = match &outcome {
            Ok(reply) if transient_status(reply.status) => {
                if matches!(reply.status, 429 | 503) {
                    retry_after(reply)
                } else {
                    None
                }
            }
            Err(err) if transient_error(err) => None,
            _ => return outcome,
        };
        if attempt >= MAX_RETRIES {
            return outcome;
        }
        let delay = match retry_after {
            Some(seconds) => seconds,
            None => backoff_ms(attempt, rand::random::<f64>()) / 1000.0,
        } * ctx.endpoints.backoff_scale;
        let delay = Duration::from_secs_f64(delay.max(0.0));
        tracing::warn!(
            attempt,
            delay = ?delay,
            "Subtitle provider request failed, retrying"
        );
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
        attempt += 1;
    }
}

fn transient_status(status: u16) -> bool {
    matches!(status, 408 | 429 | 500 | 502 | 503 | 504)
}

fn transient_error(err: &NetError) -> bool {
    let NetError::Request(message) = err else {
        return false;
    };
    let message = message.to_ascii_lowercase();
    [
        "timed out",
        "timeout",
        "refused",
        "closed",
        "reset",
        "aborted",
        "broken pipe",
        "eof",
        "end of file",
    ]
    .iter()
    .any(|needle| message.contains(needle))
}

/// `exp_backoff_with_jitter/1` (`req/lib/req/steps.ex:1880`):
/// `trunc(2^n * 1000 * (1 - 0.1 * u))` ms for `u` in `[0, 1)`.
fn backoff_ms(retry_count: u32, jitter: f64) -> f64 {
    (f64::from(2u32.pow(retry_count)) * 1000.0 * (1.0 - 0.1 * jitter)).trunc()
}

/// `Req.Response.get_retry_after/1` as seconds: the one `retry-after` value
/// as a non-negative integer, or an HTTP date still in the future. Anything
/// else leaves the exponential backoff in charge.
fn retry_after(reply: &RawReply) -> Option<f64> {
    let mut values = reply
        .headers
        .iter()
        .filter(|(name, _)| name.eq_ignore_ascii_case("retry-after"))
        .map(|(_, value)| value.trim());
    let (Some(value), None) = (values.next(), values.next()) else {
        return None;
    };
    if let Ok(seconds) = value.parse::<i64>() {
        return (seconds >= 0).then(|| Duration::from_secs(seconds.unsigned_abs()).as_secs_f64());
    }
    let date = chrono::DateTime::parse_from_rfc2822(value).ok()?;
    let ms = (date.with_timezone(&chrono::Utc) - chrono::Utc::now()).num_milliseconds();
    (ms >= 0).then(|| Duration::from_millis(ms.unsigned_abs()).as_secs_f64())
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::panic,
        reason = "tests may unwrap or panic"
    )]

    use super::*;

    fn reply(headers: &[(&str, &str)]) -> RawReply {
        RawReply {
            status: 429,
            headers: headers
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
            body: Vec::new(),
        }
    }

    #[test]
    fn backoff_matches_req_exponential_jitter() {
        for (count, jitter, expected) in [
            (0, 0.0, 1000.0),
            (0, 0.5, 950.0),
            (1, 0.25, 1950.0),
            (2, 0.999_9, 3600.0),
        ] {
            let actual = backoff_ms(count, jitter);
            assert!(
                (actual - expected).abs() < 1e-9,
                "{count} {jitter}: {actual}"
            );
        }
    }

    #[test]
    fn retry_after_reads_a_non_negative_integer_or_future_date() {
        assert_eq!(retry_after(&reply(&[("retry-after", "5")])), Some(5.0));
        assert_eq!(retry_after(&reply(&[("retry-after", "0")])), Some(0.0));
        assert_eq!(retry_after(&reply(&[("retry-after", "+2")])), Some(2.0));
        assert_eq!(retry_after(&reply(&[("retry-after", "-1")])), None);
        assert_eq!(
            retry_after(&reply(&[("retry-after", "Wed, 21 Oct 2015 07:28:00 GMT")])),
            None
        );
        let soon = (chrono::Utc::now() + chrono::Duration::seconds(30)).to_rfc2822();
        let seconds = retry_after(&reply(&[("retry-after", &soon)])).unwrap();
        assert!((28.0..=30.0).contains(&seconds), "{seconds}");
        assert_eq!(retry_after(&reply(&[])), None);
        assert_eq!(
            retry_after(&reply(&[("retry-after", "1"), ("retry-after", "2")])),
            None
        );
        assert_eq!(retry_after(&reply(&[("retry-after", "soon")])), None);
    }
}
