//! File System tools and abstractions

use bytes::Bytes;
use futures_util::{Stream, TryStreamExt};
use mime::Mime;
use std::{
    io,
    path::{Path, PathBuf},
    pin::pin,
};
use tempfile::{NamedTempFile, PathPersistError, TempPath};
use tokio::{
    fs::File,
    io::{AsyncWriteExt, BufWriter},
    task::spawn_blocking,
};

#[cfg(feature = "static-files")]
pub mod static_files;

/// Returns a file MIME type or `application/octet-stream` if unable to determine
#[inline]
pub fn get_mime_or_octet_stream<P: AsRef<Path>>(path: P) -> Mime {
    mime_guess::from_path(&path).first_or_octet_stream()
}

/// Reduces a file name a client sent to one that stays inside the folder it is saved to.
///
/// Takes what follows the last `/` or `\`, so `../../etc/passwd` becomes `passwd` and
/// `C:\Users\me\report.pdf` becomes `report.pdf`. Returns `None` when nothing usable is
/// left: an empty name, one made only of dots and spaces (`.`, `..`), or one the platform
/// reads as more than a plain file name, such as `C:x` on Windows.
pub(crate) fn file_name_in_folder(name: &str) -> Option<&str> {
    use std::path::Component;

    let name = name.rsplit(['/', '\\']).next()?;
    if name.trim_matches(['.', ' ']).is_empty() {
        return None;
    }

    let mut components = Path::new(name).components();
    match (components.next(), components.next()) {
        (Some(Component::Normal(_)), None) => Some(name),
        _ => None,
    }
}

/// Writes `stream` to a temporary file in the folder of `path`, then moves it to `path` with
/// `persist`. The temporary file is removed if that fails or the future is dropped.
pub(crate) async fn save_stream(
    stream: impl Stream<Item = io::Result<Bytes>>,
    path: PathBuf,
    persist: fn(TempPath, PathBuf) -> Result<(), PathPersistError>,
) -> io::Result<()> {
    let folder = path.parent().unwrap_or(Path::new("")).to_owned();
    let temp_file = spawn_blocking(move || create_temp_file(&folder)).await??;
    let (file, temp_path) = temp_file.into_parts();

    let mut writer = BufWriter::new(File::from_std(file));
    let mut stream = pin!(stream);
    while let Some(chunk) = stream.try_next().await? {
        writer.write_all(&chunk).await?;
    }
    writer.flush().await?;

    spawn_blocking(move || persist(temp_path, path)).await??;
    Ok(())
}

fn create_temp_file(folder: &Path) -> io::Result<NamedTempFile> {
    // `tempfile` defaults to 0600; 0666 with the umask applied is what `File::create` uses
    #[cfg(unix)]
    let temp_file = tempfile::Builder::new()
        .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o666))
        .tempfile_in(folder);
    #[cfg(not(unix))]
    let temp_file = NamedTempFile::new_in(folder);

    // The message of the original error contains the path, which must not reach the client
    temp_file.map_err(|err| err.kind().into())
}

#[cfg(test)]
mod tests {
    use super::file_name_in_folder;

    #[test]
    fn it_keeps_a_plain_file_name() {
        assert_eq!(file_name_in_folder("report.pdf"), Some("report.pdf"));
        assert_eq!(file_name_in_folder(".env"), Some(".env"));
        assert_eq!(file_name_in_folder("a..b"), Some("a..b"));
        assert_eq!(file_name_in_folder("résumé.pdf"), Some("résumé.pdf"));
    }

    #[test]
    fn it_takes_the_last_segment_of_a_path() {
        assert_eq!(file_name_in_folder("../x.txt"), Some("x.txt"));
        assert_eq!(file_name_in_folder("../../etc/passwd"), Some("passwd"));
        assert_eq!(file_name_in_folder("/tmp/x.txt"), Some("x.txt"));
        assert_eq!(file_name_in_folder("a/b.txt"), Some("b.txt"));
        assert_eq!(file_name_in_folder("..\\x.txt"), Some("x.txt"));
        assert_eq!(
            file_name_in_folder("C:\\Users\\me\\report.pdf"),
            Some("report.pdf")
        );
    }

    #[test]
    fn it_refuses_a_name_with_nothing_usable_left() {
        for name in ["", ".", "..", "...", " . ", "a/", "a/..", "..\\", "/"] {
            assert_eq!(file_name_in_folder(name), None, "{name:?}");
        }
    }
}
