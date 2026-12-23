use mydia_cardigann_bench::release::Release;
use mydia_indexers::SearchResult;
use serde_json::json;

const HEX: &str = "0123456789abcdef0123456789abcdef01234567";
const BASE32: &str = "AERUKZ4JVPG66AJDIVTYTK6N54ASGRLH";

fn found(size: i64, link: &str) -> Release {
    Release::from(SearchResult::new("Tin Meadow", size, None, None, link, "x"))
}

#[test]
fn a_hash_is_the_same_in_hex_and_base32_from_either_side() {
    let hex = format!("magnet:?xt=urn:btih:{}&dn=x", HEX.to_uppercase());
    let base32 = format!("magnet:?dn=x&xt=urn:btih:{BASE32}");
    for link in [&hex, &base32] {
        assert_eq!(found(1, link).info_hash.as_deref(), Some(HEX));
    }
    for hash in [HEX.to_uppercase(), BASE32.to_owned()] {
        let release = Release::from_prowlarr(&json!({"title": "Tin Meadow", "infoHash": hash}));
        assert_eq!(release.info_hash.as_deref(), Some(HEX));
    }
}

#[test]
fn a_plain_link_and_an_empty_hash_give_none() {
    assert_eq!(
        found(1, "https://tracker.example/1.torrent").info_hash,
        None
    );
    for hash in [json!(null), json!(""), json!("nonsense")] {
        let release = Release::from_prowlarr(&json!({"title": "a", "infoHash": hash}));
        assert_eq!(release.info_hash, None);
    }
}

#[test]
fn size_0_is_unknown_on_both_sides() {
    assert_eq!(found(0, "x").size, None);
    assert_eq!(found(7, "x").size, Some(7));
    let prowlarr = |size| Release::from_prowlarr(&json!({"title": "a", "size": size})).size;
    assert_eq!(prowlarr(0), None);
    assert_eq!(prowlarr(7), Some(7));
}

#[test]
fn prowlarrs_link_is_the_download_or_else_the_magnet_and_is_never_written() {
    let both =
        json!({"title": "a", "downloadUrl": "http://p/d?apikey=k", "magnetUrl": "http://p/m"});
    let release = Release::from_prowlarr(&both);
    assert_eq!(release.link.as_deref(), Some("http://p/d?apikey=k"));
    assert!(!serde_json::to_string(&release).unwrap().contains("apikey"));
    let magnet = json!({"title": "a", "magnetUrl": "http://p/m"});
    assert_eq!(
        Release::from_prowlarr(&magnet).link.as_deref(),
        Some("http://p/m")
    );
}
