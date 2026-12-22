//! Uploaded subtitle files (`Mydia.Subtitles.Uploader`): stores the file
//! beside the media file as `<basename>.<language>.<format>`, exactly where
//! `Downloader` writes, with `provider`/`origin` `upload`.

use mydia_core::error::{Classify, ErrorKind};
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_library::storage::{StorageError, StorageErrorKind};
use sea_orm::{ActiveModelTrait as _, Set};
use uuid::Uuid;

use crate::Subtitles;
use crate::entities::subtitles;
use crate::format::{DetectError, detect};
use crate::search::{destination, display_name, media_storage_path, owning_other, valid_language};
use crate::sidecars::content_hash;

/// What an upload stamps on the stored subtitle row.
#[derive(Debug, Clone)]
pub struct UploadOptions {
    /// ISO 639-1/639-3 code (validated before it reaches a path).
    pub language: String,
    pub forced: bool,
    pub hearing_impaired: bool,
}

/// Why an upload was refused. Display texts are Elixir's operator-facing
/// messages.
#[derive(Debug, thiserror::Error)]
pub enum UploadError {
    #[error("Media file not found")]
    MediaFileNotFound,
    #[error("That is not a valid language code")]
    InvalidLanguage,
    #[error("That file is a {0} subtitle, which Mydia cannot read")]
    UnsupportedFormat(String),
    #[error("That file is not a subtitle Mydia can read")]
    UnrecognizedContent,
    #[error("Could not resolve where that media file lives on disk")]
    PathNotResolved,
    #[error("There is already a subtitle for that language. Delete it first.")]
    AlreadyExists,
    #[error("{0}")]
    OwnedByOther(String),
    #[error("{0}")]
    ReadOnly(String),
    #[error("Could not write the subtitle file: {0}")]
    Write(String),
    #[error("Mydia already has a subtitle with identical content for this file")]
    DuplicateContent,
    #[error("Could not save that subtitle. Check the server logs for details.")]
    SaveFailed,
    #[error("{0}")]
    Internal(String),
}

impl Classify for UploadError {
    fn kind(&self) -> ErrorKind {
        match self {
            Self::MediaFileNotFound => ErrorKind::NotFound,
            Self::InvalidLanguage
            | Self::UnsupportedFormat(_)
            | Self::UnrecognizedContent
            | Self::PathNotResolved => ErrorKind::Invalid,
            Self::AlreadyExists | Self::OwnedByOther(_) | Self::DuplicateContent => {
                ErrorKind::Conflict
            }
            Self::ReadOnly(_) => ErrorKind::Forbidden,
            Self::Write(_) | Self::SaveFailed | Self::Internal(_) => ErrorKind::Internal,
        }
    }
}

fn dir_name(path: &str) -> String {
    match path.rsplit_once('/') {
        Some((dir, _)) if !dir.is_empty() => dir.to_owned(),
        _ => ".".to_owned(),
    }
}

fn write_error(path: &str, error: &StorageError) -> UploadError {
    match error.kind {
        StorageErrorKind::Exists => UploadError::AlreadyExists,
        StorageErrorKind::Forbidden => UploadError::ReadOnly(format!(
            "Cannot write to {}. That library path is read-only.",
            dir_name(path)
        )),
        _ => UploadError::Write(error.message.clone()),
    }
}

impl Subtitles {
    /// `Mydia.Subtitles.Uploader.upload/3`: validates the language and the
    /// bytes' format, refuses an existing path or a sidecar another sibling
    /// owns, writes exclusively, then inserts the `upload` row (removing the
    /// file if the insert fails, e.g. on identical content).
    pub async fn upload(
        &self,
        file_id: Uuid,
        content: &[u8],
        opts: UploadOptions,
    ) -> Result<subtitles::Model, UploadError> {
        let library = self
            .library
            .as_ref()
            .ok_or_else(|| UploadError::Internal("library service unavailable".into()))?;
        let subject = library
            .subtitle_subject(file_id)
            .await
            .map_err(|e| UploadError::Internal(e.to_string()))?
            .ok_or(UploadError::MediaFileNotFound)?;
        if !valid_language(&opts.language) {
            return Err(UploadError::InvalidLanguage);
        }
        let format = detect(content).map_err(|e| match e {
            DetectError::Unsupported(other) => UploadError::UnsupportedFormat(other.to_owned()),
            DetectError::Unrecognized => UploadError::UnrecognizedContent,
        })?;
        let media_path = media_storage_path(&subject).ok_or(UploadError::PathNotResolved)?;
        let final_path = destination(&media_path, &opts.language, format);
        if self.stored_path_exists(&final_path).await {
            return Err(UploadError::AlreadyExists);
        }
        if let Some(owner) = owning_other(library, &subject, &final_path)
            .await
            .map_err(UploadError::Internal)?
        {
            let mine = display_name(&media_path);
            let theirs = display_name(&owner.path);
            return Err(UploadError::OwnedByOther(format!(
                "{mine} shares its filename with {theirs} in the same folder, and only one of \
                 them can own this subtitle. Upload it from {theirs} instead."
            )));
        }
        let storage = self
            .storage()
            .ok_or_else(|| UploadError::Internal("storage unavailable".into()))?;
        let source = storage
            .at(&final_path)
            .await
            .map_err(|e| UploadError::Write(e.message))?;
        source
            .put_binary(content.to_vec(), true, true)
            .await
            .map_err(|e| write_error(&final_path, &e))?;

        let now = UtcSeconds::new(self.clock.now());
        let row = subtitles::ActiveModel {
            id: Set(DbUuid(Uuid::new_v4())),
            media_file_id: Set(DbUuid(file_id)),
            language: Set(opts.language),
            provider: Set("upload".into()),
            subtitle_hash: Set(content_hash(content)),
            file_path: Set(final_path.clone()),
            format: Set(format.to_owned()),
            rating: Set(None),
            download_count: Set(None),
            hearing_impaired: Set(opts.hearing_impaired),
            inserted_at: Set(now),
            updated_at: Set(now),
            origin: Set("upload".into()),
            forced: Set(opts.forced),
        };
        match row.insert(self.db.conn()).await {
            Ok(saved) => Ok(saved),
            Err(error) => {
                let duplicate = matches!(
                    error.sql_err(),
                    Some(sea_orm::SqlErr::UniqueConstraintViolation(_))
                );
                let _ = self.delete_stored_path(&final_path).await;
                tracing::warn!(
                    %file_id,
                    %error,
                    "Subtitle upload not saved"
                );
                if duplicate {
                    Err(UploadError::DuplicateContent)
                } else {
                    Err(UploadError::SaveFailed)
                }
            }
        }
    }
}
