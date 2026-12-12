use super::*;

pub(super) fn upload_staging_file(directory: &Path) -> std::io::Result<tempfile::NamedTempFile> {
    tempfile::Builder::new()
        .prefix(".upload-")
        .suffix(".tmp")
        .rand_bytes(32)
        .tempfile_in(directory)
}

pub(super) async fn snapshot_session_file(
    source: &Path,
    directory: &Path,
    generation: u64,
    current_generation: &AtomicU64,
    cache_lock: &tokio::sync::Mutex<()>,
) -> Result<tempfile::NamedTempFile, String> {
    let staging = {
        let _guard = cache_lock.lock().await;
        if current_generation.load(Ordering::Acquire) != generation {
            return Err(ACCOUNT_CHANGED.to_owned());
        }
        tokio::fs::create_dir_all(directory)
            .await
            .map_err(|error| error.to_string())?;
        if current_generation.load(Ordering::Acquire) != generation {
            return Err(ACCOUNT_CHANGED.to_owned());
        }
        upload_staging_file(directory).map_err(|error| error.to_string())?
    };
    let source = source.to_owned();
    let staging = tokio::task::spawn_blocking(move || {
        let mut input = std::fs::File::open(source)?;
        let mut staging = staging;
        std::io::copy(&mut input, staging.as_file_mut())?;
        Ok::<_, std::io::Error>(staging)
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())?;
    let _guard = cache_lock.lock().await;
    if current_generation.load(Ordering::Acquire) != generation {
        return Err(ACCOUNT_CHANGED.to_owned());
    }
    Ok(staging)
}

pub(super) async fn promote_session_snapshot(
    staging: tempfile::NamedTempFile,
    destination: &Path,
    generation: u64,
    current_generation: &AtomicU64,
    cache_lock: &tokio::sync::Mutex<()>,
) -> Result<PathBuf, String> {
    let _guard = cache_lock.lock().await;
    if current_generation.load(Ordering::Acquire) != generation {
        return Err(ACCOUNT_CHANGED.to_owned());
    }
    promote_download(staging.path(), destination, None).map_err(|error| error.to_string())
}

pub(super) const ACCOUNT_CHANGED: &str = "The linked account changed during the download";

/// Why a streamed download produced no staging file.
#[derive(Debug)]
pub(super) enum StagedDownload<E> {
    /// The download itself failed, verification included.
    Fetch(E),
    /// The cache could not take the file, or the account changed.
    Local(String),
}

/// Streams a download into a new staging file at `path`. `fetch` receives
/// the open file and returns it once the media is complete and verified; on
/// any failure the staging file is removed. The cache lock is held only
/// while the file is created and while the result is checked, not while the
/// body streams, so a logout does not wait for a large download; a cleanup
/// that runs meanwhile bumps the generation and the file is discarded.
pub(super) async fn stream_session_cache_file<E, F, Fut>(
    directory: &Path,
    path: &Path,
    generation: u64,
    current_generation: &AtomicU64,
    cache_lock: &tokio::sync::Mutex<()>,
    fetch: F,
) -> Result<PathBuf, StagedDownload<E>>
where
    F: FnOnce(std::fs::File) -> Fut,
    Fut: std::future::Future<Output = Result<std::fs::File, E>>,
{
    let active = || current_generation.load(Ordering::Acquire) == generation;
    let local = |error: std::io::Error| StagedDownload::Local(error.to_string());
    let file = {
        let _guard = cache_lock.lock().await;
        if !active() {
            return Err(StagedDownload::Local(ACCOUNT_CHANGED.to_owned()));
        }
        tokio::fs::create_dir_all(directory).await.map_err(local)?;
        if !active() {
            return Err(StagedDownload::Local(ACCOUNT_CHANGED.to_owned()));
        }
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .map_err(local)?;
        (RemoveOnDrop(Some(path)), file)
    };
    let (staging, file) = file;
    let fetched = fetch(file).await;
    let _guard = cache_lock.lock().await;
    match fetched {
        Ok(file) => {
            drop(file);
            if active() {
                staging.disarm();
                Ok(path.to_owned())
            } else {
                drop(staging);
                Err(StagedDownload::Local(ACCOUNT_CHANGED.to_owned()))
            }
        }
        Err(error) => {
            drop(staging);
            Err(StagedDownload::Fetch(error))
        }
    }
}

/// Removes a staging file unless the download it holds was kept, so a task
/// dropped mid-download (a runtime shutting down) leaves no partial file.
struct RemoveOnDrop<'a>(Option<&'a Path>);

impl RemoveOnDrop<'_> {
    fn disarm(mut self) {
        self.0 = None;
    }
}

impl Drop for RemoveOnDrop<'_> {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Keep staging names short and independent for overlapping downloads, even
/// when both attempts fetch the same message payload. Stay in the destination
/// directory so promotion can use an atomic rename.
pub(super) fn download_staging_path(dir: &Path) -> Result<PathBuf, getrandom::Error> {
    download_staging_path_with(dir, |bytes| getrandom::fill(bytes))
}

pub(super) fn download_staging_path_with<E>(
    dir: &Path,
    fill: impl FnOnce(&mut [u8; 16]) -> Result<(), E>,
) -> Result<PathBuf, E> {
    let mut bytes = [0; 16];
    fill(&mut bytes)?;
    Ok(dir.join(format!(".download-{}.tmp", hex::encode(bytes))))
}

/// Staging files untouched for this long belong to a download that was
/// interrupted, never to one still streaming in another instance.
const STALE_STAGING_AGE: Duration = Duration::from_secs(60 * 60);

impl Worker {
    /// Clears staging files left by transfers that a crash or a quit cut
    /// short, off the async threads.
    pub(super) fn remove_stale_staging(&self) {
        let dir = self.effective_media_dir();
        tokio::task::spawn_blocking(move || {
            let removed =
                remove_stale_staging_files(&dir, STALE_STAGING_AGE, std::time::SystemTime::now());
            if removed > 0 {
                log::info!("removed {removed} interrupted transfer staging files");
            }
        });
    }
}

/// Whether `name` is exactly what [`download_staging_path`] produces.
pub(super) fn is_staging_name(name: &std::ffi::OsStr) -> bool {
    name.to_str()
        .and_then(|name| name.strip_prefix(".download-"))
        .and_then(|rest| rest.strip_suffix(".tmp"))
        .is_some_and(|token| {
            token.len() == 32
                && token
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        })
}

pub(super) fn is_upload_staging_name(name: &std::ffi::OsStr) -> bool {
    name.to_str()
        .and_then(|name| name.strip_prefix(".upload-"))
        .and_then(|rest| rest.strip_suffix(".tmp"))
        .is_some_and(|token| token.len() == 32 && token.bytes().all(|b| b.is_ascii_alphanumeric()))
}

/// Removes staging files that interrupted transfers left directly in `dir`:
/// regular files only (a symlink is never followed or removed), named
/// exactly like a staging file, last modified at least `max_age` before
/// `now`. Returns how many were removed.
pub(super) fn remove_stale_staging_files(
    dir: &Path,
    max_age: Duration,
    now: std::time::SystemTime,
) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .filter_map(Result::ok)
        .filter(|entry| {
            is_staging_name(&entry.file_name()) || is_upload_staging_name(&entry.file_name())
        })
        // DirEntry::file_type and DirEntry::metadata describe the entry
        // itself and do not traverse symlinks.
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .filter(|entry| {
            entry
                .metadata()
                .and_then(|metadata| metadata.modified())
                .is_ok_and(|modified| now.duration_since(modified).is_ok_and(|age| age >= max_age))
        })
        .filter(|entry| std::fs::remove_file(entry.path()).is_ok())
        .count()
}

fn sanitize(id: &str) -> String {
    id.chars()
        .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '_' })
        .collect()
}

/// Keep the cache name well under the 255-byte file name limit once the
/// parts, the extension and a collision number are joined.
const MAX_NAME_CHARS: usize = 120;
const MAX_ID_CHARS: usize = 64;

pub(super) fn media_path(
    dir: &Path,
    chat: &str,
    id: &str,
    mime: &str,
    file_name: Option<&str>,
) -> PathBuf {
    let extension = extension_for(mime, file_name);
    let capped = |text: &str, limit: usize| {
        let mut text = sanitize(text);
        text.truncate(limit);
        text
    };
    let id = capped(id, MAX_ID_CHARS);
    let stem = match file_name.and_then(|name| Path::new(name).file_stem()?.to_str()) {
        Some(name) => format!("{id}-{}-{}", chat_tag(chat), capped(name, MAX_NAME_CHARS)),
        None => format!("{}-{id}", capped(chat, MAX_ID_CHARS)),
    };
    dir.join(format!("{stem}.{extension}"))
}

/// Message ids are only unique per sender, so named documents carry a short
/// digest of their chat to keep two chats from sharing a cache file.
pub(super) fn chat_tag(chat: &str) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(&Sha256::digest(chat.as_bytes())[..4])
}

const PROMOTION_ATTEMPTS: usize = 100;

/// Moves a finished download to `destination`. `recorded` is the path the
/// archive already holds for this message: when it is `destination` or one
/// of its numbered siblings, the file is this message's own and is replaced
/// (as when two downloads of it overlap). Otherwise no existing file is
/// replaced and a numbered name next to `destination` is used. Returns the
/// path the download now lives at.
pub(super) fn promote_download(
    staged: &Path,
    destination: &Path,
    recorded: Option<&Path>,
) -> std::io::Result<PathBuf> {
    if let Some(own) = recorded.filter(|path| is_destination_or_sibling(path, destination)) {
        std::fs::rename(staged, own)?;
        return Ok(own.to_owned());
    }
    for attempt in 0..PROMOTION_ATTEMPTS {
        let candidate = match attempt {
            0 => destination.to_owned(),
            n => numbered_path(destination, n),
        };
        match rename_no_replace(staged, &candidate) {
            Ok(()) => return Ok(candidate),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(std::io::ErrorKind::AlreadyExists.into())
}

fn numbered_path(path: &Path, n: usize) -> PathBuf {
    let stem = path
        .file_stem()
        .map(|stem| stem.to_string_lossy())
        .unwrap_or_default();
    let name = match path.extension() {
        Some(extension) => format!("{stem}-{n}.{}", extension.to_string_lossy()),
        None => format!("{stem}-{n}"),
    };
    path.with_file_name(name)
}

fn is_destination_or_sibling(path: &Path, destination: &Path) -> bool {
    if path == destination {
        return true;
    }
    if path.parent() != destination.parent() || path.extension() != destination.extension() {
        return false;
    }
    let (Some(stem), Some(own)) = (
        destination.file_stem().and_then(|stem| stem.to_str()),
        path.file_stem().and_then(|stem| stem.to_str()),
    ) else {
        return false;
    };
    own.strip_prefix(stem)
        .and_then(|rest| rest.strip_prefix('-'))
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|byte| byte.is_ascii_digit()))
}

fn rename_no_replace(from: &Path, to: &Path) -> std::io::Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    use rustix::io::Errno;
    match renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE) {
        Ok(()) => Ok(()),
        // Some filesystems (NFS, older FUSE) reject the flag; a hard link
        // gives the same no-replace guarantee there.
        Err(Errno::INVAL | Errno::NOSYS) => match std::fs::hard_link(from, to) {
            Ok(()) => {
                if std::fs::remove_file(from).is_err() {
                    log::debug!("could not remove a staged download after linking it");
                }
                Ok(())
            }
            Err(error)
                if matches!(
                    Errno::from_io_error(&error),
                    Some(Errno::PERM | Errno::NOTSUP | Errno::NOSYS)
                ) =>
            {
                rename_if_absent(from, to)
            }
            Err(error) => Err(error),
        },
        Err(errno) => Err(errno.into()),
    }
}

/// Last resort where the filesystem has neither the rename flag nor hard
/// links (FAT, some FUSE mounts): not atomic, but it still never replaces
/// a file that is already there when the check runs.
pub(super) fn rename_if_absent(from: &Path, to: &Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(to) {
        Ok(_) => Err(std::io::ErrorKind::AlreadyExists.into()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => std::fs::rename(from, to),
        Err(error) => Err(error),
    }
}
