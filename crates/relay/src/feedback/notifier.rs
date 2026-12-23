//! `MetadataRelay.Feedback.Notifier` and `MetadataRelay.Mailer`: the
//! maintainer's notification mail for a new submission, and how it is sent.
//!
//! [`deliver_new_submission`] builds the [`Mail`] from the stored submission
//! and the `FEEDBACK_*` settings and hands it to a [`Notifier`]:
//! [`SmtpNotifier`] (Swoosh's SMTP adapter as `runtime.exs` configures it:
//! STARTTLS always, verified against the system roots, login only when both
//! `SMTP_USERNAME` and `SMTP_PASSWORD` are set, two retries), [`NullNotifier`]
//! when there is no `SMTP_HOST` (allowed outside prod: nothing is delivered),
//! or [`RecordingNotifier`] in tests.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use lettre::message::{Mailbox, header::ContentType};
use lettre::transport::smtp::authentication::Credentials;
use lettre::{AsyncSmtpTransport, AsyncTransport as _, Message, Tokio1Executor};
use mydia_core::error::{Classify, ErrorKind};
use regex::Regex;
use unicode_segmentation::UnicodeSegmentation as _;

use crate::config::{FeedbackMail, SmtpConfig};
use crate::db::entities::feedback_submissions::Model as Submission;

/// Swoosh SMTP `retries: 2`: attempts after the first.
const RETRIES: u32 = 2;
/// `gen_smtp`'s pause between attempts.
const RETRY_DELAY: Duration = Duration::from_secs(15);
const SUBJECT_PREVIEW_GRAPHEMES: usize = 80;

/// One notification email (`Swoosh.Email` as the notifier builds it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mail {
    pub to: String,
    pub from: String,
    /// Set only when the contact looks like an address.
    pub reply_to: Option<String>,
    pub subject: String,
    pub text_body: String,
}

/// Why a mail was not sent.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NotifyError {
    /// The mail could not be built (an address that does not parse).
    #[error("could not build the mail: {0}")]
    Build(String),
    /// The server refused it or could not be reached.
    #[error("could not send the mail: {0}")]
    Send(String),
}

impl Classify for NotifyError {
    fn kind(&self) -> ErrorKind {
        match self {
            NotifyError::Build(_) => ErrorKind::Invalid,
            NotifyError::Send(_) => ErrorKind::Unavailable,
        }
    }
}

/// `MetadataRelay.Mailer.deliver/1`.
#[async_trait]
pub trait Notifier: Send + Sync {
    async fn deliver(&self, mail: Mail) -> Result<(), NotifyError>;
}

/// `Notifier.deliver_new_submission/1`: nothing when no recipient is
/// configured.
pub async fn deliver_new_submission(
    notifier: &dyn Notifier,
    config: Option<&FeedbackMail>,
    submission: &Submission,
) -> Result<(), NotifyError> {
    let Some(config) = config else {
        return Ok(());
    };
    notifier
        .deliver(new_submission_mail(config, submission))
        .await
}

/// `Notifier.new_submission_email/2`.
pub fn new_submission_mail(config: &FeedbackMail, submission: &Submission) -> Mail {
    Mail {
        to: config.recipient.clone(),
        from: config.from.clone(),
        reply_to: contact_address(submission.contact.as_deref()),
        subject: format!(
            "[Mydia feedback] {}: {}",
            submission.r#type,
            subject_preview(&submission.message)
        ),
        text_body: text_body(config, submission),
    }
}

fn text_body(config: &FeedbackMail, submission: &Submission) -> String {
    let dashboard_line = match config.dashboard_url.as_deref().and_then(normalize_optional) {
        Some(url) => format!(
            "\n\nDashboard: {}/feedback#feedback-{}",
            url.trim_end_matches('/'),
            submission.id
        ),
        None => String::new(),
    };
    let body = format!(
        "New Mydia feedback received.\n\n\
         Type: {}\n\
         Contact: {}\n\
         Instance: {}\n\
         Mydia version: {}\n\
         Source IP: {}\n\
         Submitted at: {}\n\n\
         Message:\n\
         {}\n\
         {}\n",
        submission.r#type,
        optional_value(submission.contact.as_deref()),
        optional_value(submission.instance_id.as_deref()),
        optional_value(submission.mydia_version.as_deref()),
        optional_value(submission.source_ip.as_deref()),
        submission.inserted_at.get().format("%Y-%m-%dT%H:%M:%SZ"),
        submission.message,
        dashboard_line,
    );
    body.trim().to_owned()
}

/// `subject_preview/1`: whitespace runs collapsed to one space, trimmed, the
/// first 80 graphemes.
fn subject_preview(message: &str) -> String {
    let collapsed = WHITESPACE.replace_all(message, " ");
    collapsed
        .trim()
        .graphemes(true)
        .take(SUBJECT_PREVIEW_GRAPHEMES)
        .collect()
}

/// PCRE's `\s` without the `u` flag: ASCII whitespace only.
#[expect(clippy::expect_used, reason = "a constant pattern")]
static WHITESPACE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[ \t\n\x0B\x0C\r]+").expect("valid regex"));

#[expect(clippy::expect_used, reason = "a constant pattern")]
static CONTACT_ADDRESS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"^[^ \t\n\x0B\x0C\r@,;:<>"]+@[^ \t\n\x0B\x0C\r@,;:<>"]+\.[^ \t\n\x0B\x0C\r@,;:<>"]+$"#,
    )
    .expect("valid regex")
});

/// `contact_address/1`: the trimmed contact when it looks like an address.
/// Strict on purpose (`\A..\z`, and the excluded characters keep a crafted
/// contact from injecting headers).
fn contact_address(contact: Option<&str>) -> Option<String> {
    let value = normalize_optional(contact?)?;
    CONTACT_ADDRESS.is_match(value).then(|| value.to_owned())
}

/// `normalize_optional_string/1`: trimmed, blank is nothing.
fn normalize_optional(value: &str) -> Option<&str> {
    let trimmed = value.trim();
    (!trimmed.is_empty()).then_some(trimmed)
}

fn optional_value(value: Option<&str>) -> &str {
    value.and_then(normalize_optional).unwrap_or("-")
}

impl Mail {
    /// The wire message. A `Reply-To` that lettre cannot parse (a non-ASCII
    /// contact) is left off rather than losing the mail.
    pub fn to_message(&self) -> Result<Message, NotifyError> {
        let build = |error: &dyn std::fmt::Display| NotifyError::Build(error.to_string());
        let to: Mailbox = self.to.parse().map_err(|e| build(&e))?;
        let from: Mailbox = self.from.parse().map_err(|e| build(&e))?;
        let mut builder = Message::builder()
            .to(to)
            .from(from)
            .subject(self.subject.clone());
        if let Some(reply_to) = self
            .reply_to
            .as_deref()
            .and_then(|address| address.parse::<Mailbox>().ok())
        {
            builder = builder.reply_to(reply_to);
        }
        builder
            .header(ContentType::TEXT_PLAIN)
            .body(self.text_body.clone())
            .map_err(|e| build(&e))
    }
}

/// Swoosh's SMTP adapter with `runtime.exs`'s options.
pub struct SmtpNotifier {
    config: SmtpConfig,
    retry_delay: Duration,
}

impl SmtpNotifier {
    pub fn new(config: SmtpConfig) -> SmtpNotifier {
        SmtpNotifier {
            config,
            retry_delay: RETRY_DELAY,
        }
    }

    /// The pause between attempts (tests).
    #[must_use]
    pub fn with_retry_delay(mut self, delay: Duration) -> SmtpNotifier {
        self.retry_delay = delay;
        self
    }

    fn transport(&self) -> Result<AsyncSmtpTransport<Tokio1Executor>, NotifyError> {
        // `tls: :always` is STARTTLS that must succeed; the certificate is
        // verified against the system roots and the host name.
        let mut builder = AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(&self.config.host)
            .map_err(|e| NotifyError::Build(e.to_string()))?
            .port(self.config.port);
        if self.config.auth_always()
            && let (Some(user), Some(password)) = (&self.config.username, &self.config.password)
        {
            builder = builder.credentials(Credentials::new(user.clone(), password.clone()));
        }
        Ok(builder.build())
    }
}

#[async_trait]
impl Notifier for SmtpNotifier {
    async fn deliver(&self, mail: Mail) -> Result<(), NotifyError> {
        let message = mail.to_message()?;
        let transport = self.transport()?;
        let mut retries = 0;
        loop {
            match transport.send(message.clone()).await {
                Ok(_) => return Ok(()),
                Err(error) if retries < RETRIES && !error.is_permanent() => {
                    retries += 1;
                    tokio::time::sleep(self.retry_delay).await;
                }
                Err(error) => return Err(NotifyError::Send(error.to_string())),
            }
        }
    }
}

/// No `SMTP_HOST`: nothing is delivered.
pub struct NullNotifier;

#[async_trait]
impl Notifier for NullNotifier {
    async fn deliver(&self, _mail: Mail) -> Result<(), NotifyError> {
        Ok(())
    }
}

/// `Swoosh.Adapters.Test`: keeps what it was given. [`RecordingNotifier::fail`]
/// makes every delivery fail, to prove a mail failure never fails a request.
#[derive(Default)]
pub struct RecordingNotifier {
    sent: Mutex<Vec<Mail>>,
    failing: AtomicBool,
}

impl RecordingNotifier {
    pub fn new() -> RecordingNotifier {
        RecordingNotifier::default()
    }

    /// Every mail delivered so far, oldest first.
    pub fn sent(&self) -> Vec<Mail> {
        self.sent
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Fail (or stop failing) every following delivery.
    pub fn fail(&self, failing: bool) {
        self.failing.store(failing, Ordering::SeqCst);
    }
}

#[async_trait]
impl Notifier for RecordingNotifier {
    async fn deliver(&self, mail: Mail) -> Result<(), NotifyError> {
        if self.failing.load(Ordering::SeqCst) {
            return Err(NotifyError::Send("connection refused".to_owned()));
        }
        self.sent
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(mail);
        Ok(())
    }
}
