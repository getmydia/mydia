use crate::token::{BracketContext, Token};

pub fn assemble(tokens: &[Token], title_boundary: Option<usize>) -> Option<String> {
    let filtered: Vec<&Token> = tokens
        .iter()
        .filter(|token| within_title_zone(token, title_boundary))
        .collect();
    let mut chunks: Vec<Vec<&Token>> = Vec::new();
    for token in filtered {
        match chunks.last_mut() {
            Some(chunk)
                if chunk.last().map(|last| last.bracket_context) == Some(token.bracket_context) =>
            {
                chunk.push(token);
            }
            _ => chunks.push(vec![token]),
        }
    }
    let rendered: Vec<String> = chunks
        .into_iter()
        .map(render_chunk)
        .filter(|chunk| !chunk.is_empty())
        .collect();
    let joined = rendered.join(" ");
    if joined.is_empty() {
        None
    } else {
        Some(joined)
    }
}

fn render_chunk(chunk: Vec<&Token>) -> String {
    let is_paren = chunk
        .first()
        .is_some_and(|token| token.bracket_context == Some(BracketContext::Paren));
    let words = render_words(&chunk);
    if is_paren {
        if words.is_empty() {
            String::new()
        } else {
            format!("({words})")
        }
    } else {
        words
    }
}

fn render_words(chunk: &[&Token]) -> String {
    chunk
        .iter()
        .map(|token| strip_outer_punct(&token.value))
        .filter(|word| !word.is_empty())
        .map(|word| smart_capitalize(&word))
        .collect::<Vec<String>>()
        .join(" ")
}

fn within_title_zone(token: &Token, title_boundary: Option<usize>) -> bool {
    match title_boundary {
        None => true,
        Some(boundary) => token.byte_offset < boundary,
    }
}

fn strip_outer_punct(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut start = 0usize;
    while start < bytes.len() && is_punct(bytes[start]) {
        start += 1;
    }
    let mut end = bytes.len();
    while end > start && is_punct(bytes[end - 1]) {
        end -= 1;
    }
    value[start..end].to_string()
}

fn is_punct(byte: u8) -> bool {
    matches!(
        byte,
        b'-' | b'_' | b'.' | b',' | b':' | b';' | b'!' | b'?' | b'\'' | b'"'
    )
}

fn smart_capitalize(value: &str) -> String {
    if value.is_empty() {
        return String::new();
    }
    if all_digits(value) || contains_dash(value) {
        value.to_string()
    } else if all_ascii_alpha(value) && all_lower(value) {
        title_case_byte(value)
    } else if all_ascii_alpha(value) && all_upper(value) {
        title_case_byte(value)
    } else if all_ascii_alpha(value) && already_capitalized(value) {
        value.to_string()
    } else if all_ascii_alpha(value) {
        title_case_byte(value)
    } else {
        value.to_string()
    }
}

fn contains_dash(value: &str) -> bool {
    value.as_bytes().contains(&b'-')
}

fn all_ascii_alpha(value: &str) -> bool {
    value.as_bytes().iter().all(u8::is_ascii_alphabetic)
}

fn all_lower(value: &str) -> bool {
    value.as_bytes().iter().all(u8::is_ascii_lowercase)
}

fn all_upper(value: &str) -> bool {
    value.as_bytes().iter().all(u8::is_ascii_uppercase)
}

fn already_capitalized(value: &str) -> bool {
    let bytes = value.as_bytes();
    let Some((&first, rest)) = bytes.split_first() else {
        return false;
    };
    first.is_ascii_uppercase() && rest.iter().all(u8::is_ascii_lowercase)
}

fn all_digits(value: &str) -> bool {
    value.as_bytes().iter().all(u8::is_ascii_digit)
}

fn title_case_byte(value: &str) -> String {
    let bytes = value.as_bytes();
    let Some(&first) = bytes.first() else {
        return String::new();
    };
    if first.is_ascii_lowercase() || first.is_ascii_uppercase() {
        let upper = first.to_ascii_uppercase() as char;
        let rest = &value[1..];
        format!("{upper}{}", rest.to_lowercase())
    } else {
        value.to_string()
    }
}
