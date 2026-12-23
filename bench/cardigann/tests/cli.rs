use clap::Parser as _;
use clap::error::ErrorKind;
use mydia_cardigann_bench::cli::{Args, api_key_in, password_in};

fn parse(args: &[&str]) -> Result<Args, clap::Error> {
    Args::try_parse_from(["cardigann-bench"].iter().chain(args))
}

#[test]
fn support_from_a_limited_run_is_refused_before_it_starts() {
    for limit in [["--only", "a,b"], ["--limit", "5"]] {
        let error = parse(&[limit[0], limit[1], "--write-support"]).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::ArgumentConflict);
        parse(&limit).unwrap();
    }
    assert!(parse(&["--write-support"]).unwrap().write_support);
}

#[test]
fn ids_are_separated_by_commas() {
    assert_eq!(parse(&["--only", "a,b"]).unwrap().only.unwrap(), ["a", "b"]);
}

#[test]
fn the_api_key_is_read_from_prowlarrs_config() {
    let config = "<Config>\n  <Port>9696</Port>\n  <ApiKey>abc123</ApiKey>\n</Config>";
    assert_eq!(api_key_in(config).as_deref(), Some("abc123"));
    assert_eq!(api_key_in("<Config><ApiKey></ApiKey></Config>"), None);
    assert_eq!(api_key_in("<Config></Config>"), None);
}

#[test]
fn a_password_in_prowlarrs_address_is_a_secret() {
    let password = |url| password_in(url);
    assert_eq!(
        password("https://alice:hunter%202@127.0.0.1:1/").as_deref(),
        Some("hunter 2")
    );
    assert_eq!(password("http://127.0.0.1:9696"), None);
    assert_eq!(password("not an address"), None);
}
