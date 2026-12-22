//! Minimal safe wrapper over the `pcre2-sys` bindings with the options and
//! limits Elixir's `Mydia.Settings.CustomFormats.Matcher` uses: `:re.compile`
//! with `[:caseless, :unicode]` (UTF without UCP) and `:re.run` with
//! `match_limit` and `match_limit_recursion` of 10,000.

use std::fmt;
use std::os::raw::c_int;
use std::ptr;
use std::sync::Arc;

use pcre2_sys::{
    PCRE2_CASELESS, PCRE2_ERROR_NOMATCH, PCRE2_UTF, pcre2_code_8, pcre2_code_free_8,
    pcre2_compile_8, pcre2_get_error_message_8, pcre2_match_8, pcre2_match_context_8,
    pcre2_match_context_create_8, pcre2_match_context_free_8, pcre2_match_data_create_8,
    pcre2_match_data_free_8, pcre2_set_depth_limit_8, pcre2_set_match_limit_8,
};

/// `Matcher`'s `:re` match limit: bounds the engine's internal `match()` calls.
const MATCH_LIMIT: u32 = 10_000;

/// `Matcher`'s `:re` `match_limit_recursion`: bounds the backtracking depth.
const DEPTH_LIMIT: u32 = 10_000;

/// A compiled PCRE2 pattern.
#[derive(Clone)]
pub struct Regex {
    pattern: String,
    code: Arc<Code>,
}

impl fmt::Debug for Regex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Regex").field(&self.pattern).finish()
    }
}

struct Code {
    raw: *mut pcre2_code_8,
    match_context: *mut pcre2_match_context_8,
}

// SAFETY: compiled PCRE2 code is immutable and safe to use from multiple
// threads; the match context is not modified after construction.
unsafe impl Send for Code {}
// SAFETY: see `Send`.
unsafe impl Sync for Code {}

impl Drop for Code {
    fn drop(&mut self) {
        // SAFETY: both pointers were created by PCRE2 and are owned only by
        // this `Code`; they are freed exactly once here.
        unsafe {
            pcre2_match_context_free_8(self.match_context);
            pcre2_code_free_8(self.raw);
        }
    }
}

impl Regex {
    /// Compiles `pattern` case-insensitively in UTF mode without UCP.
    ///
    /// On a compile error returns Elixir's `:re` message shape:
    /// `<reason> at position <offset>`.
    pub fn compile(pattern: &str) -> Result<Regex, String> {
        let mut error_code: c_int = 0;
        let mut error_offset: usize = 0;
        // SAFETY: `pattern` is a valid slice with its length, and the error
        // out-pointers are valid for the duration of the call.
        let raw = unsafe {
            pcre2_compile_8(
                pattern.as_ptr(),
                pattern.len(),
                PCRE2_CASELESS | PCRE2_UTF,
                &raw mut error_code,
                &raw mut error_offset,
                ptr::null_mut(),
            )
        };
        if raw.is_null() {
            return Err(format!(
                "{} at position {error_offset}",
                error_message(error_code)
            ));
        }

        // SAFETY: passes the default general context (null); the returned
        // pointer is checked before use.
        let match_context = unsafe { pcre2_match_context_create_8(ptr::null_mut()) };
        if match_context.is_null() {
            // SAFETY: `raw` came from `pcre2_compile_8` and is not shared.
            unsafe { pcre2_code_free_8(raw) };
            return Err("failed to allocate PCRE2 match context".to_owned());
        }

        // SAFETY: `match_context` is a live context and the limits are valid.
        let match_limit = unsafe { pcre2_set_match_limit_8(match_context, MATCH_LIMIT) };
        // SAFETY: as above.
        let depth_limit = unsafe { pcre2_set_depth_limit_8(match_context, DEPTH_LIMIT) };
        if match_limit != 0 || depth_limit != 0 {
            let code = if match_limit != 0 {
                match_limit
            } else {
                depth_limit
            };
            // SAFETY: both pointers were created above and are not shared.
            unsafe {
                pcre2_match_context_free_8(match_context);
                pcre2_code_free_8(raw);
            }
            return Err(error_message(code));
        }

        Ok(Regex {
            pattern: pattern.to_owned(),
            code: Arc::new(Code { raw, match_context }),
        })
    }

    /// True when the pattern matches `subject`.
    ///
    /// A match that exhausts the match or depth limit is an error whose
    /// message names the limit (Elixir's `{:error, :match_limit}`).
    pub fn is_match(&self, subject: &str) -> Result<bool, String> {
        // SAFETY: creates a match data block with one ovector pair (the
        // matches are boolean, as Elixir's `{:capture, :none}`); the pointer
        // is checked before use.
        let match_data = unsafe { pcre2_match_data_create_8(1, ptr::null_mut()) };
        if match_data.is_null() {
            return Err("failed to allocate PCRE2 match data".to_owned());
        }

        // SAFETY: `subject` is valid UTF-8 of known length; the compiled code
        // and match context are immutable for this call; `match_data` is
        // unique to this call.
        let rc = unsafe {
            pcre2_match_8(
                self.code.raw,
                subject.as_ptr(),
                subject.len(),
                0,
                0,
                match_data,
                self.code.match_context,
            )
        };
        // SAFETY: `match_data` was created above and is not used afterwards.
        unsafe { pcre2_match_data_free_8(match_data) };

        if rc >= 0 {
            Ok(true)
        } else if rc == PCRE2_ERROR_NOMATCH {
            Ok(false)
        } else {
            Err(error_message(rc))
        }
    }
}

/// The PCRE2 error message for `code`, without the `PCRE2: ...` wrapper.
fn error_message(code: c_int) -> String {
    let mut buffer = [0u8; 256];
    // SAFETY: `buffer` is writable for its full length and `code` came from
    // PCRE2; PCRE2 writes at most `buffer.len()` bytes.
    let len = unsafe { pcre2_get_error_message_8(code, buffer.as_mut_ptr(), buffer.len()) };
    if len < 0 {
        return format!("PCRE2 error {code}");
    }
    let len = usize::try_from(len).unwrap_or_default().min(buffer.len());
    String::from_utf8_lossy(&buffer[..len]).into_owned()
}
