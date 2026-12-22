//! Offset cursors and in-memory pagination, as `browse_resolver.ex:98-229`.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;

/// `base64("cursor:<offset>")`, standard alphabet with padding.
pub fn encode(offset: usize) -> String {
    STANDARD.encode(format!("cursor:{offset}"))
}

/// Where a page after `after` starts: `0` without a cursor, the decoded
/// offset + 1 otherwise. A cursor that does not decode starts at `1`, as
/// Elixir's `decode_cursor` returns `0` for it; so does `cursor:<text>`
/// that is not an integer (Elixir raises there; a deliberate fix). A
/// negative offset starts at `0`.
pub fn start_offset(after: Option<&str>) -> usize {
    let Some(after) = after else { return 0 };
    let decoded = STANDARD
        .decode(after)
        .ok()
        .and_then(|bytes| String::from_utf8(bytes).ok());
    let Some(offset) = decoded.as_deref().and_then(|t| t.strip_prefix("cursor:")) else {
        return 1;
    };
    // `String.to_integer/1`: an optional sign, then digits.
    let (negative, digits) = match offset.as_bytes().first() {
        Some(b'-') => (true, &offset[1..]),
        Some(b'+') => (false, &offset[1..]),
        _ => (false, offset),
    };
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return 1;
    }
    if negative {
        return 0;
    }
    digits
        .parse::<usize>()
        .map_or(usize::MAX, |n| n.saturating_add(1))
}

/// `PageInfo` as the browse resolvers fill it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageInfoData {
    pub has_next_page: bool,
    pub has_previous_page: bool,
    /// The absolute offset of the first item, when the page is not empty.
    pub start_cursor: Option<String>,
    /// The absolute offset of the last item, when the page is not empty.
    pub end_cursor: Option<String>,
}

/// One page of a list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page<T> {
    /// Each item with its cursor, which encodes its index within the page
    /// (as Elixir's `Enum.with_index`), not its absolute offset.
    pub edges: Vec<(String, T)>,
    pub page_info: PageInfoData,
    /// The size of the whole list.
    pub total_count: usize,
}

/// Up to `first` items after the `after` cursor (`paginate/3`).
pub fn paginate<T>(items: Vec<T>, first: usize, after: Option<&str>) -> Page<T> {
    let total_count = items.len();
    let offset = start_offset(after);
    let remaining = total_count.saturating_sub(offset);
    let edges: Vec<(String, T)> = items
        .into_iter()
        .skip(offset)
        .take(first)
        .enumerate()
        .map(|(idx, item)| (encode(idx), item))
        .collect();
    let (start_cursor, end_cursor) = if edges.is_empty() {
        (None, None)
    } else {
        (Some(encode(offset)), Some(encode(offset + edges.len() - 1)))
    };
    Page {
        page_info: PageInfoData {
            has_next_page: remaining > first,
            has_previous_page: offset > 0,
            start_cursor,
            end_cursor,
        },
        edges,
        total_count,
    }
}
