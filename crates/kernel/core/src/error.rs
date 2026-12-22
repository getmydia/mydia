//! Error classification shared by all slices.

/// Coarse category of an error, used to map slice errors to transport codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorKind {
    NotFound,
    Invalid,
    Unauthorized,
    Forbidden,
    Conflict,
    Unavailable,
    Internal,
}

/// Implemented by every slice error enum.
pub trait Classify {
    fn kind(&self) -> ErrorKind;
}

#[cfg(test)]
mod tests {
    use super::*;

    enum Sample {
        Missing,
    }

    impl Classify for Sample {
        fn kind(&self) -> ErrorKind {
            match self {
                Sample::Missing => ErrorKind::NotFound,
            }
        }
    }

    #[test]
    fn classify_reports_kind() {
        assert_eq!(Sample::Missing.kind(), ErrorKind::NotFound);
    }
}
