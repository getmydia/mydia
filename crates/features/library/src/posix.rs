//! Erlang POSIX atom names for OS errors (`:file.format_error/1`).

use std::io::ErrorKind;

/// The atom Elixir's `File.posix()` carries for `error`: the lowercase errno
/// name Unix gives it (`EACCES` is `eacces`), or the errno Erlang maps a
/// Windows error code to. An errno the platform cannot name is `unknown`, as
/// `erl_errno_id/1` answers; a Windows error with no mapping is `eio`, as
/// `windows_to_posix_errno/1` answers.
pub(crate) fn name(error: &std::io::Error) -> String {
    if let Some(code) = error.raw_os_error() {
        return atom(code).to_owned();
    }
    match kind_atom(error.kind()) {
        Some(atom) => atom.to_owned(),
        None => error.to_string(),
    }
}

fn kind_atom(kind: ErrorKind) -> Option<&'static str> {
    match kind {
        ErrorKind::PermissionDenied => Some("eacces"),
        ErrorKind::NotFound => Some("enoent"),
        ErrorKind::DirectoryNotEmpty => Some("enotempty"),
        ErrorKind::ReadOnlyFilesystem => Some("erofs"),
        ErrorKind::NotADirectory => Some("enotdir"),
        _ => None,
    }
}

fn atom(code: i32) -> &'static str {
    TABLE
        .binary_search_by_key(&code, |&(errno, _)| errno)
        .map_or(FALLBACK, |index| TABLE[index].1)
}

#[cfg(windows)]
const FALLBACK: &str = "eio";

#[cfg(not(windows))]
const FALLBACK: &str = "unknown";

#[cfg(any(target_os = "linux", target_os = "android"))]
const TABLE: &[(i32, &str)] = &[
    (1, "eperm"),
    (2, "enoent"),
    (3, "esrch"),
    (4, "eintr"),
    (5, "eio"),
    (6, "enxio"),
    (7, "e2big"),
    (8, "enoexec"),
    (9, "ebadf"),
    (10, "echild"),
    (11, "eagain"),
    (12, "enomem"),
    (13, "eacces"),
    (14, "efault"),
    (15, "enotblk"),
    (16, "ebusy"),
    (17, "eexist"),
    (18, "exdev"),
    (19, "enodev"),
    (20, "enotdir"),
    (21, "eisdir"),
    (22, "einval"),
    (23, "enfile"),
    (24, "emfile"),
    (25, "enotty"),
    (26, "etxtbsy"),
    (27, "efbig"),
    (28, "enospc"),
    (29, "espipe"),
    (30, "erofs"),
    (31, "emlink"),
    (32, "epipe"),
    (33, "edom"),
    (34, "erange"),
    (35, "edeadlk"),
    (36, "enametoolong"),
    (37, "enolck"),
    (38, "enosys"),
    (39, "enotempty"),
    (40, "eloop"),
    (42, "enomsg"),
    (43, "eidrm"),
    (44, "echrng"),
    (45, "el2nsync"),
    (46, "el3hlt"),
    (47, "el3rst"),
    (48, "elnrng"),
    (49, "eunatch"),
    (50, "enocsi"),
    (51, "el2hlt"),
    (52, "ebade"),
    (53, "ebadr"),
    (54, "exfull"),
    (55, "enoano"),
    (56, "ebadrqc"),
    (57, "ebadslt"),
    (59, "ebfont"),
    (60, "enostr"),
    (61, "enodata"),
    (62, "etime"),
    (63, "enosr"),
    (64, "enonet"),
    (65, "enopkg"),
    (66, "eremote"),
    (67, "enolink"),
    (68, "eadv"),
    (69, "esrmnt"),
    (70, "ecomm"),
    (71, "eproto"),
    (72, "emultihop"),
    (73, "edotdot"),
    (74, "ebadmsg"),
    (75, "eoverflow"),
    (76, "enotuniq"),
    (77, "ebadfd"),
    (78, "eremchg"),
    (79, "elibacc"),
    (80, "elibbad"),
    (81, "elibscn"),
    (82, "elibmax"),
    (83, "elibexec"),
    (84, "eilseq"),
    (85, "erestart"),
    (86, "estrpipe"),
    (87, "eusers"),
    (88, "enotsock"),
    (89, "edestaddrreq"),
    (90, "emsgsize"),
    (91, "eprototype"),
    (92, "enoprotoopt"),
    (93, "eprotonosupport"),
    (94, "esocktnosupport"),
    (95, "enotsup"),
    (96, "epfnosupport"),
    (97, "eafnosupport"),
    (98, "eaddrinuse"),
    (99, "eaddrnotavail"),
    (100, "enetdown"),
    (101, "enetunreach"),
    (102, "enetreset"),
    (103, "econnaborted"),
    (104, "econnreset"),
    (105, "enobufs"),
    (106, "eisconn"),
    (107, "enotconn"),
    (108, "eshutdown"),
    (109, "etoomanyrefs"),
    (110, "etimedout"),
    (111, "econnrefused"),
    (112, "ehostdown"),
    (113, "ehostunreach"),
    (114, "ealready"),
    (115, "einprogress"),
    (116, "estale"),
    (117, "euclean"),
    (118, "enotnam"),
    (119, "enavail"),
    (120, "eisnam"),
    (121, "eremoteio"),
    (122, "edquot"),
    (123, "enomedium"),
    (124, "emediumtype"),
    (125, "ecanceled"),
    (126, "enokey"),
    (127, "ekeyexpired"),
    (128, "ekeyrevoked"),
    (129, "ekeyrejected"),
    (130, "eownerdead"),
    (131, "enotrecoverable"),
    (132, "erfkill"),
    (133, "ehwpoison"),
    (134, "eftype"),
];

#[cfg(any(target_os = "macos", target_os = "ios"))]
const TABLE: &[(i32, &str)] = &[
    (1, "eperm"),
    (2, "enoent"),
    (3, "esrch"),
    (4, "eintr"),
    (5, "eio"),
    (6, "enxio"),
    (7, "e2big"),
    (8, "enoexec"),
    (9, "ebadf"),
    (10, "echild"),
    (11, "edeadlk"),
    (12, "enomem"),
    (13, "eacces"),
    (14, "efault"),
    (15, "enotblk"),
    (16, "ebusy"),
    (17, "eexist"),
    (18, "exdev"),
    (19, "enodev"),
    (20, "enotdir"),
    (21, "eisdir"),
    (22, "einval"),
    (23, "enfile"),
    (24, "emfile"),
    (25, "enotty"),
    (26, "etxtbsy"),
    (27, "efbig"),
    (28, "enospc"),
    (29, "espipe"),
    (30, "erofs"),
    (31, "emlink"),
    (32, "epipe"),
    (33, "edom"),
    (34, "erange"),
    (35, "eagain"),
    (36, "einprogress"),
    (37, "ealready"),
    (38, "enotsock"),
    (39, "edestaddrreq"),
    (40, "emsgsize"),
    (41, "eprototype"),
    (42, "enoprotoopt"),
    (43, "eprotonosupport"),
    (44, "esocktnosupport"),
    (45, "enotsup"),
    (46, "epfnosupport"),
    (47, "eafnosupport"),
    (48, "eaddrinuse"),
    (49, "eaddrnotavail"),
    (50, "enetdown"),
    (51, "enetunreach"),
    (52, "enetreset"),
    (53, "econnaborted"),
    (54, "econnreset"),
    (55, "enobufs"),
    (56, "eisconn"),
    (57, "enotconn"),
    (58, "eshutdown"),
    (59, "etoomanyrefs"),
    (60, "etimedout"),
    (61, "econnrefused"),
    (62, "eloop"),
    (63, "enametoolong"),
    (64, "ehostdown"),
    (65, "ehostunreach"),
    (66, "enotempty"),
    (67, "eproclim"),
    (68, "eusers"),
    (69, "edquot"),
    (70, "estale"),
    (71, "eremote"),
    (72, "ebadrpc"),
    (73, "erpcmismatch"),
    (74, "eprogunavail"),
    (75, "eprogmismatch"),
    (76, "eprocunavail"),
    (77, "enolck"),
    (78, "enosys"),
    (79, "eftype"),
    (80, "eauth"),
    (81, "eneedauth"),
    (82, "epwroff"),
    (83, "edeverr"),
    (84, "eoverflow"),
    (85, "ebadexec"),
    (86, "ebadarch"),
    (87, "eshlibvers"),
    (88, "ebadmacho"),
    (89, "ecanceled"),
    (90, "eidrm"),
    (91, "enomsg"),
    (92, "eilseq"),
    (93, "enoattr"),
    (94, "ebadmsg"),
    (95, "emultihop"),
    (96, "enodata"),
    (97, "enolink"),
    (98, "enosr"),
    (99, "enostr"),
    (100, "eproto"),
    (101, "etime"),
    (102, "eopnotsupp"),
    (103, "enopolicy"),
    (104, "enotrecoverable"),
    (105, "eownerdead"),
    (106, "eqfull"),
    (107, "enotcapable"),
];

#[cfg(windows)]
const TABLE: &[(i32, &str)] = &[
    (1, "einval"),
    (2, "enoent"),
    (3, "enoent"),
    (4, "emfile"),
    (5, "eacces"),
    (6, "ebadf"),
    (7, "eio"),
    (8, "enomem"),
    (9, "eio"),
    (10, "eio"),
    (11, "enoexec"),
    (12, "eacces"),
    (13, "einval"),
    (14, "enomem"),
    (15, "enxio"),
    (16, "eacces"),
    (17, "exdev"),
    (18, "enoent"),
    (19, "erofs"),
    (20, "enxio"),
    (21, "enxio"),
    (22, "eio"),
    (23, "eio"),
    (24, "e2big"),
    (25, "espipe"),
    (26, "enodev"),
    (27, "espipe"),
    (28, "eio"),
    (29, "eio"),
    (30, "eio"),
    (31, "enodev"),
    (32, "eacces"),
    (33, "eacces"),
    (34, "eio"),
    (36, "emfile"),
    (38, "epipe"),
    (39, "enospc"),
    (50, "enotsup"),
    (51, "enxio"),
    (52, "enxio"),
    (53, "enxio"),
    (54, "enxio"),
    (55, "enxio"),
    (67, "enxio"),
    (80, "eexist"),
    (82, "eexist"),
    (84, "enomem"),
    (85, "ebusy"),
    (86, "eacces"),
    (87, "einval"),
    (88, "eio"),
    (89, "eagain"),
    (108, "eacces"),
    (109, "epipe"),
    (111, "e2big"),
    (112, "enospc"),
    (113, "emfile"),
    (114, "einval"),
    (117, "einval"),
    (123, "enoent"),
    (131, "einval"),
    (145, "eexist"),
    (183, "eexist"),
    (267, "enotdir"),
    (1314, "eperm"),
    (1921, "emlink"),
];

#[cfg(not(any(
    target_os = "linux",
    target_os = "android",
    target_os = "macos",
    target_os = "ios",
    windows
)))]
const TABLE: &[(i32, &str)] = &[];

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Error;

    #[test]
    fn every_errno_maps_to_its_erlang_posix_name() {
        #[cfg(any(
            target_os = "linux",
            target_os = "android",
            target_os = "macos",
            target_os = "ios",
            windows
        ))]
        assert!(!TABLE.is_empty());

        for &(code, expected) in TABLE {
            assert_eq!(atom(code), expected, "errno {code}");
            assert_eq!(
                name(&Error::from_raw_os_error(code)),
                expected,
                "errno {code}"
            );
        }
    }

    #[test]
    fn errno_table_is_sorted_and_unique() {
        for pair in TABLE.windows(2) {
            assert!(
                pair[0].0 < pair[1].0,
                "errno {} must come before {}",
                pair[0].0,
                pair[1].0
            );
        }
    }

    #[test]
    fn unknown_errno_falls_back_to_the_platform_default() {
        let unknown = i32::MAX;
        assert_eq!(atom(unknown), FALLBACK);
        assert_eq!(name(&Error::from_raw_os_error(unknown)), FALLBACK);
    }

    #[test]
    fn an_error_without_an_os_errno_uses_its_kind() {
        let error = Error::new(ErrorKind::PermissionDenied, "denied");
        assert_eq!(name(&error), "eacces");
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    #[test]
    fn common_linux_errnos_match_erl_errno_id() {
        let cases = [
            (1, "eperm"),
            (5, "eio"),
            (11, "eagain"),
            (13, "eacces"),
            (16, "ebusy"),
            (17, "eexist"),
            (18, "exdev"),
            (20, "enotdir"),
            (21, "eisdir"),
            (28, "enospc"),
            (30, "erofs"),
            (35, "edeadlk"),
            (36, "enametoolong"),
            (39, "enotempty"),
            (40, "eloop"),
            (95, "enotsup"),
            (122, "edquot"),
            (125, "ecanceled"),
            (133, "ehwpoison"),
        ];
        for (code, expected) in cases {
            assert_eq!(atom(code), expected, "errno {code}");
            assert_eq!(
                name(&Error::from_raw_os_error(code)),
                expected,
                "errno {code}"
            );
        }
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    #[test]
    fn common_darwin_errnos_match_erl_errno_id() {
        let cases = [
            (1, "eperm"),
            (2, "enoent"),
            (11, "edeadlk"),
            (13, "eacces"),
            (16, "ebusy"),
            (17, "eexist"),
            (18, "exdev"),
            (20, "enotdir"),
            (21, "eisdir"),
            (30, "erofs"),
            (35, "eagain"),
            (36, "einprogress"),
            (45, "enotsup"),
            (60, "etimedout"),
            (63, "enametoolong"),
            (66, "enotempty"),
            (102, "eopnotsupp"),
            (107, "enotcapable"),
        ];
        for (code, expected) in cases {
            assert_eq!(atom(code), expected, "errno {code}");
            assert_eq!(
                name(&Error::from_raw_os_error(code)),
                expected,
                "errno {code}"
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn common_windows_errors_match_win_prim_file() {
        let cases = [
            (2, "enoent"),
            (3, "enoent"),
            (5, "eacces"),
            (13, "einval"),
            (17, "exdev"),
            (19, "erofs"),
            (32, "eacces"),
            (50, "enotsup"),
            (80, "eexist"),
            (108, "eacces"),
            (145, "eexist"),
            (183, "eexist"),
            (267, "enotdir"),
            (1314, "eperm"),
            (1921, "emlink"),
            (999, "eio"),
        ];
        for (code, expected) in cases {
            assert_eq!(atom(code), expected, "errno {code}");
            assert_eq!(
                name(&Error::from_raw_os_error(code)),
                expected,
                "errno {code}"
            );
        }
    }
}
