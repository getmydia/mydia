use mydia_cardigann_bench::metrics::Failure;
use mydia_cardigann_bench::redact::Redactor;

fn redactor() -> Redactor {
    Redactor::new(["p@ss w\"rd/ü", "p@ss", "", "true"].map(str::to_owned))
}

#[test]
fn redaction_covers_raw_and_encoded_secrets() {
    for text in [
        "login p@ss w\"rd/ü failed",
        r#"login {"password":"p@ss w\"rd/ü"} failed"#,
        "login ?p=p%40ss%20w%22rd%2F%C3%BC failed",
        "login ?p=p%40ss%20w%22rd%2f%c3%bc failed",
        "login ?p=p%40ss+w%22rd%2F%C3%BC failed",
        "login p@ss failed",
    ] {
        let clean = redactor().clean(text);
        assert!(
            clean.starts_with("login ") && clean.ends_with(" failed"),
            "{clean}"
        );
        for part in ["p@ss", "p%40ss", "rd/ü", "rd%2"] {
            assert!(!clean.contains(part), "{clean}");
        }
    }
}

#[test]
fn text_without_a_secret_stays_and_a_switch_is_no_secret() {
    assert_eq!(
        redactor().clean("it is true: 1080p ü"),
        "it is true: 1080p ü"
    );
}

#[test]
fn a_secret_across_the_cut_is_removed_before_the_text_is_cut() {
    let detail = format!("{}p@ss tail", "ü".repeat(298));
    let failure = redactor().failure(Failure::new("http", detail));
    assert_eq!(failure.kind, "http");
    assert_eq!(failure.detail.chars().count(), 300);
    assert!(!failure.detail.contains("p@"));
}

#[test]
fn log_lines_are_cleaned_on_their_way_out() {
    use std::io::Write as _;
    let mut out = Vec::new();
    let line = "WARN url=/?p=p%40ss\n";
    let written = redactor().writer(&mut out).write(line.as_bytes()).unwrap();
    assert_eq!(written, line.len());
    assert_eq!(out, b"WARN url=/?p=[removed]\n");
}

#[test]
#[allow(clippy::panic, reason = "test: the panic is what is under test")]
fn a_panic_is_told_without_its_secret() {
    let note = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let seen = std::sync::Arc::clone(&note);
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        *seen.lock().unwrap() = redactor().panic(info);
    }));
    let _ = std::panic::catch_unwind(|| panic!("bad url https://t.invalid/?p=p%40ss end"));
    std::panic::set_hook(before);
    let note = note.lock().unwrap();
    assert!(
        note.contains("bad url https://t.invalid/?p=[removed] end"),
        "{note}"
    );
    assert!(note.contains("redact.rs"), "{note}");
}
