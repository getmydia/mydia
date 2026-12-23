//! Offset cursors and pagination, against `browse_resolver.ex:98-229`.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use mydia_graphql::cursor::{PageInfoData, encode, paginate, start_offset};

#[test]
fn cursor_round_trip_and_after_semantics() {
    assert_eq!(encode(5), "Y3Vyc29yOjU=");
    assert_eq!(encode(0), "Y3Vyc29yOjA=");
    assert_eq!(start_offset(Some(&encode(5))), 6);
    assert_eq!(start_offset(Some("garbage")), 1);
    assert_eq!(start_offset(None), 0);
    // Decodes, but not to `cursor:<n>`: Elixir's `decode_cursor` gives 0.
    assert_eq!(start_offset(Some(&STANDARD.encode("offset:5"))), 1);
    assert_eq!(start_offset(Some("")), 1);
    // `cursor:<non-integer>` raises in Elixir; a deliberate fix starts at 1.
    assert_eq!(start_offset(Some(&STANDARD.encode("cursor:abc"))), 1);
    assert_eq!(start_offset(Some(&STANDARD.encode("cursor:+4"))), 5);
    assert_eq!(start_offset(Some(&STANDARD.encode("cursor:-1"))), 0);
}

#[test]
fn edge_cursors_are_page_relative_page_info_absolute() {
    let items: Vec<u32> = (0..10).collect();

    let first = paginate(items.clone(), 3, None);
    assert_eq!(first.total_count, 10);
    assert_eq!(
        first.edges,
        vec![(encode(0), 0), (encode(1), 1), (encode(2), 2)]
    );
    assert_eq!(
        first.page_info,
        PageInfoData {
            has_next_page: true,
            has_previous_page: false,
            start_cursor: Some(encode(0)),
            end_cursor: Some(encode(2)),
        }
    );

    // After the page's end cursor (absolute offset 2): offsets 3..=5, edge
    // cursors still 0..=2.
    let second = paginate(items.clone(), 3, first.page_info.end_cursor.as_deref());
    assert_eq!(
        second.edges,
        vec![(encode(0), 3), (encode(1), 4), (encode(2), 5)]
    );
    assert_eq!(
        second.page_info,
        PageInfoData {
            has_next_page: true,
            has_previous_page: true,
            start_cursor: Some(encode(3)),
            end_cursor: Some(encode(5)),
        }
    );
    assert_eq!(second.total_count, 10);

    // The last page: `remaining > first` is false once exactly `first` remain.
    let last = paginate(items.clone(), 3, Some(&encode(6)));
    assert_eq!(last.edges.len(), 3);
    assert!(!last.page_info.has_next_page);
    assert_eq!(last.page_info.end_cursor, Some(encode(9)));

    // Past the end: an empty page with no cursors.
    let empty = paginate(items.clone(), 3, Some(&encode(42)));
    assert!(empty.edges.is_empty());
    assert_eq!(
        empty.page_info,
        PageInfoData {
            has_next_page: false,
            has_previous_page: true,
            start_cursor: None,
            end_cursor: None,
        }
    );
    assert_eq!(empty.total_count, 10);

    // An unreadable cursor starts at offset 1.
    let garbage = paginate(items, 2, Some("garbage"));
    assert_eq!(garbage.edges, vec![(encode(0), 1), (encode(1), 2)]);
    assert_eq!(garbage.page_info.start_cursor, Some(encode(1)));
    assert!(garbage.page_info.has_previous_page);
}
