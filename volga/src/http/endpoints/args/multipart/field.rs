//! Multipart field - represents a single part of an incoming multipart stream.

use bytes::Bytes;
use futures_util::{Stream, TryStreamExt};
use std::{
    io,
    ops::{Deref, DerefMut},
    path::Path,
};
use tempfile::TempPath;

use super::error::MultipartError;
use crate::{
    error::Error,
    fs::{file_name_in_folder, save_stream},
};

/// Represents a single field in a multipart stream
///
///> See also [`multer::Field`]
#[derive(Debug)]
pub struct Field(pub(super) multer::Field<'static>);

impl Field {
    /// Tries to read a file name, if it's not present tries to read a field name, otherwise returns [`Error`]
    ///
    /// It is the client's name, as sent: it may hold `/`, `\` or `..`. [`save`](Self::save)
    /// keeps it inside its folder; a path built from it by hand has to do the same.
    #[inline]
    pub fn try_get_file_name(&self) -> Result<&str, Error> {
        self.0
            .file_name()
            .or(self.name())
            .ok_or(MultipartError::missing_file_name())
    }

    /// Returns the full field data as text.
    ///
    ///> See also [`multer::Field::text`]
    #[inline]
    pub async fn text(self) -> Result<String, Error> {
        self.0.text().await.map_err(MultipartError::read_error)
    }

    /// Stream a chunk of the field data.
    ///
    /// When the field data has been exhausted, this will return [`None`].
    ///
    ///> See also [`multer::Field::chunk`]
    #[inline]
    pub async fn chunk(&mut self) -> Result<Option<Bytes>, Error> {
        self.0.chunk().await.map_err(MultipartError::read_error)
    }

    /// Saves the field to the `path` folder under its file name, or under the field name if it
    /// has none.
    ///
    /// Only the part of the name after the last `/` or `\` is used: `../../etc/passwd` is saved
    /// as `passwd`. An existing file is not overwritten.
    ///
    /// # Errors
    /// - `400 Bad Request`: the name is missing or not a valid file name, such as `..`.
    /// - `409 Conflict`: the folder already has a file with this name.
    /// - `413 Payload Too Large`: the body exceeds the limit. Nothing is saved.
    ///
    /// # Example
    /// ```no_run
    /// use volga::{HttpResult, Multipart, ok};
    ///
    /// async fn handle(mut files: Multipart) -> HttpResult {
    ///     while let Some(field) = files.next_field().await? {
    ///         field.save("path/to/folder").await?;
    ///     }
    ///     ok!("File saved!")
    /// }
    /// ```
    #[inline]
    pub async fn save(self, path: impl AsRef<Path>) -> Result<(), std::io::Error> {
        let file_name = self.try_get_file_name()?;
        let file_name = file_name_in_folder(file_name).ok_or(MultipartError::invalid_file_name())?;
        let file_path = path.as_ref().join(file_name);
        save_stream(self.into_stream(), file_path, TempPath::persist_noclobber).await
    }

    /// Saves the field to `path`, replacing an existing file.
    ///
    /// The data is written to a temporary file in the same folder, which is then moved to
    /// `path`. If the upload fails, the existing file is left unchanged.
    ///
    /// # Errors
    /// - `413 Payload Too Large`: the body exceeds the limit.
    ///
    /// # Example
    /// ```no_run
    /// use volga::{HttpResult, Multipart, ok};
    /// use std::path::Path;
    ///
    /// async fn handle(mut files: Multipart) -> HttpResult {
    ///     let path = Path::new("path/to/folder");
    ///     let mut counter = 0;
    ///     while let Some(field) = files.next_field().await? {
    ///         field.save_as(path.join(format!("file_{counter}.dat"))).await?;
    ///         counter += 1;
    ///     }
    ///     ok!("File saved!")
    /// }
    /// ```
    #[inline]
    pub async fn save_as(self, path: impl AsRef<Path>) -> Result<(), std::io::Error> {
        let path = path.as_ref().to_owned();
        save_stream(self.into_stream(), path, TempPath::persist).await
    }

    fn into_stream(self) -> impl Stream<Item = io::Result<Bytes>> {
        self.0.map_err(|err| MultipartError::read_error(err).into())
    }
}

impl Deref for Field {
    type Target = multer::Field<'static>;

    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for Field {
    #[inline]
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}
