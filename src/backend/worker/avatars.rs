use super::*;
use whatsapp_rust::features::ProfilePictureLookup;

/// Profile-picture cache lifetime.
pub(super) const AVATAR_FRESH: Duration = Duration::from_secs(24 * 60 * 60);
/// Part of that lifetime given up per contact, so pictures fetched together
/// after linking go stale over half a day instead of all at once.
pub(super) const AVATAR_SPREAD: Duration = Duration::from_secs(12 * 60 * 60);
const AVATAR_TIMEOUT: Duration = Duration::from_secs(20);

/// One agent for every profile-picture download, so connections to the
/// picture servers are reused and a stalled server cannot hold a thread.
static AVATAR_AGENT: std::sync::LazyLock<ureq::Agent> = std::sync::LazyLock::new(|| {
    ureq::Agent::config_builder()
        .timeout_global(Some(AVATAR_TIMEOUT))
        .tls_config(whatsapp_rust::http::UreqHttpClient::tls_config_builder().build())
        .build()
        .new_agent()
});

pub(super) fn avatar_spread(id: &str) -> Duration {
    // FNV-1a: stable across runs and builds, unlike the std hasher.
    let hash = id.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    });
    Duration::from_secs(hash % AVATAR_SPREAD.as_secs())
}

pub(super) fn avatar_is_fresh(id: &str, age: Duration) -> bool {
    age < AVATAR_FRESH - avatar_spread(id)
}

/// The picture a cached avatar file came from, and the query that found it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct KnownPicture {
    pub(super) jid: String,
    pub(super) preview: bool,
    pub(super) id: String,
}

impl KnownPicture {
    pub(super) fn sidecar(path: &Path) -> PathBuf {
        let mut sidecar = path.as_os_str().to_owned();
        sidecar.push(".id");
        PathBuf::from(sidecar)
    }

    pub(super) fn read(path: &Path) -> Option<Self> {
        let text = std::fs::read_to_string(Self::sidecar(path)).ok()?;
        let mut lines = text.lines();
        let jid = lines.next()?.to_owned();
        let preview = match lines.next()? {
            "preview" => true,
            "image" => false,
            _ => return None,
        };
        let id = lines.next().filter(|id| !id.is_empty())?.to_owned();
        Some(Self { jid, preview, id })
    }

    pub(super) fn encode(&self) -> String {
        let kind = if self.preview { "preview" } else { "image" };
        format!("{}\n{kind}\n{}\n", self.jid, self.id)
    }
}

pub(super) enum FetchedPicture {
    Missing,
    /// The server confirmed the cached file is still the current picture.
    Unchanged,
    Downloaded {
        bytes: Vec<u8>,
        picture: Option<KnownPicture>,
    },
}

/// The network side of a profile-picture fetch, separate so tests can stand
/// in for WhatsApp and the picture servers.
pub(super) trait PictureSource: Send + Sync + 'static {
    fn lookup(
        &self,
        jid: &Jid,
        preview: bool,
        existing_id: Option<&str>,
    ) -> impl Future<Output = Result<ProfilePictureLookup, String>> + Send;

    fn download(&self, url: String) -> impl Future<Output = Result<Vec<u8>, String>> + Send;
}

struct ClientPictures(Arc<Client>);

impl PictureSource for ClientPictures {
    async fn lookup(
        &self,
        jid: &Jid,
        preview: bool,
        existing_id: Option<&str>,
    ) -> Result<ProfilePictureLookup, String> {
        use whatsapp_rust::{ProfilePictureRequest, ProfilePictureTarget, ProfilePictureType};
        let target = if jid.is_group() {
            ProfilePictureTarget::Group(jid)
        } else {
            ProfilePictureTarget::Contact(jid)
        };
        let size = if preview {
            ProfilePictureType::Preview
        } else {
            ProfilePictureType::Full
        };
        let request = ProfilePictureRequest::new(target, size)
            .existing_id(existing_id)
            .timeout(Some(AVATAR_TIMEOUT));
        // A rate limit now arrives as an error, which counts as a failed
        // lookup like any other.
        let outcome = self.0.pictures().lookup(request).await;
        if jid.is_newsletter()
            && !matches!(
                outcome,
                Ok(ProfilePictureLookup::Found(_) | ProfilePictureLookup::Unchanged)
            )
            && let Ok(meta) = self.0.newsletter().get_metadata(jid).await
        {
            let direct = if preview {
                meta.preview_url.or(meta.picture_url)
            } else {
                meta.picture_url.or(meta.preview_url)
            };
            if let Some(direct) = direct.filter(|path| !path.is_empty()) {
                if existing_id.is_some_and(|known| known == direct) {
                    return Ok(ProfilePictureLookup::Unchanged);
                }
                let (url, direct_path) = if direct.starts_with("https://") {
                    (direct.clone(), None)
                } else if direct.starts_with('/') {
                    (
                        format!("https://pps.whatsapp.net{direct}"),
                        Some(direct.clone()),
                    )
                } else {
                    (
                        format!("https://pps.whatsapp.net/{direct}"),
                        Some(direct.clone()),
                    )
                };
                return Ok(ProfilePictureLookup::Found(
                    whatsapp_rust::features::ProfilePicture {
                        id: direct,
                        url,
                        direct_path,
                        hash: None,
                    },
                ));
            }
        }
        outcome.map_err(|error| error.to_string())
    }

    async fn download(&self, url: String) -> Result<Vec<u8>, String> {
        tokio::task::spawn_blocking(move || {
            AVATAR_AGENT
                .get(&url)
                .call()
                .and_then(|mut response| response.body_mut().read_to_vec())
                .map_err(|error| error.to_string())
        })
        .await
        .map_err(|error| error.to_string())?
    }
}

/// Looks the picture up for each candidate id, the requested size first,
/// and downloads it. Separate permits for background avatars and interactive
/// previews prevent the chat list from delaying a requested preview.
pub(super) async fn fetch_picture(
    source: &impl PictureSource,
    permits: &tokio::sync::Semaphore,
    still_wanted: impl Fn() -> bool,
    candidates: &[Jid],
    full: bool,
    known: Option<&KnownPicture>,
) -> Result<FetchedPicture, String> {
    let _permit = permits.acquire().await.map_err(|error| error.to_string())?;
    // A logout or picture update while queued makes the answer useless.
    if !still_wanted() {
        return Err("The profile-picture request is no longer current".to_owned());
    }
    let mut failed = false;
    for jid in candidates {
        let jid_text = jid.to_string();
        for preview in [!full, false] {
            let existing = known
                .filter(|known| known.jid == jid_text && known.preview == preview)
                .map(|known| known.id.as_str());
            match source.lookup(jid, preview, existing).await {
                Ok(ProfilePictureLookup::Found(picture)) => {
                    let bytes = source.download(picture.url).await?;
                    let picture = (!picture.id.is_empty()).then_some(KnownPicture {
                        jid: jid_text,
                        preview,
                        id: picture.id,
                    });
                    return Ok(FetchedPicture::Downloaded { bytes, picture });
                }
                // wacore reads an empty reply to a lookup with an id as
                // unchanged; a removed picture still arrives as PictureUpdate.
                Ok(ProfilePictureLookup::Unchanged) if existing.is_some() => {
                    return Ok(FetchedPicture::Unchanged);
                }
                Ok(_) => {}
                Err(error) => {
                    log::debug!("picture lookup failed: {error}");
                    failed = true;
                }
            }
        }
    }
    if failed {
        Err("lookup failed".to_owned())
    } else {
        Ok(FetchedPicture::Missing)
    }
}

/// Writes a downloaded picture and the id it came with, in one locked step
/// checked against logout and picture updates. The old id goes first, so a
/// failed write can only cost a download later, never keep an old picture.
pub(super) async fn write_avatar_cache(
    path: &Path,
    bytes: &[u8],
    picture: Option<&KnownPicture>,
    generation: u64,
    current_generation: &AtomicU64,
    request_generation: (u64, &AtomicU64),
    cache_lock: &tokio::sync::Mutex<()>,
) -> Result<PathBuf, String> {
    let _guard = cache_lock.lock().await;
    let (expected, current) = request_generation;
    let active = || {
        current_generation.load(Ordering::Acquire) == generation
            && current.load(Ordering::Acquire) == expected
    };
    let stale = || "The linked account or picture changed during the download".to_owned();
    if !active() {
        return Err(stale());
    }
    let parent = path
        .parent()
        .ok_or_else(|| "Profile-picture cache path is invalid".to_owned())?;
    let sidecar = KnownPicture::sidecar(path);
    tokio::fs::create_dir_all(parent)
        .await
        .map_err(|error| error.to_string())?;
    match tokio::fs::remove_file(&sidecar).await {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            return Err(error.to_string());
        }
        _ => {}
    }
    tokio::fs::write(path, bytes)
        .await
        .map_err(|error| error.to_string())?;
    if let Some(picture) = picture {
        let _ = tokio::fs::write(&sidecar, picture.encode()).await;
    }
    if !active() {
        let _ = tokio::fs::remove_file(path).await;
        let _ = tokio::fs::remove_file(&sidecar).await;
        return Err(stale());
    }
    Ok(path.to_owned())
}

/// Marks a cached picture the server confirmed as fresh again.
pub(super) async fn keep_session_cache_file(
    path: &Path,
    generation: u64,
    current_generation: &AtomicU64,
    request_generation: (u64, &AtomicU64),
    cache_lock: &tokio::sync::Mutex<()>,
) -> Result<PathBuf, String> {
    let _guard = cache_lock.lock().await;
    let (expected, current) = request_generation;
    if current_generation.load(Ordering::Acquire) != generation
        || current.load(Ordering::Acquire) != expected
    {
        return Err("The linked account changed during the lookup".to_owned());
    }
    std::fs::File::options()
        .write(true)
        .open(path)
        .and_then(|file| file.set_modified(std::time::SystemTime::now()))
        .map_err(|error| error.to_string())?;
    Ok(path.to_owned())
}

impl Worker {
    pub(super) fn avatar_file(&self, id: &str, full: bool) -> PathBuf {
        self.dirs.avatar_file(id, full)
    }

    /// Removes a cached picture and its id; callers hold `session_cache_lock`.
    pub(super) fn remove_avatar_files(&self, id: &str, full: bool) {
        let path = self.avatar_file(id, full);
        let _ = std::fs::remove_file(KnownPicture::sidecar(&path));
        let _ = std::fs::remove_file(path);
    }

    pub(super) fn fetch_avatar(&mut self, id: String, full: bool) {
        self.fetch_avatar_for(id, full, None);
    }

    pub(super) fn fetch_avatar_preview(&mut self, id: String, request: u64) {
        self.fetch_avatar_for(id, true, Some(request));
    }

    pub(super) fn avatar_result(
        &self,
        id: String,
        full: bool,
        request: Option<u64>,
        path: Option<PathBuf>,
    ) {
        if let Some(request) = request {
            self.emit(Event::AvatarPreview { request, path });
        } else {
            self.emit(Event::Avatar { id, full, path });
        }
    }

    fn fetch_avatar_for(&mut self, id: String, full: bool, request: Option<u64>) {
        let path = self.avatar_file(&id, full);
        let cached = std::fs::metadata(&path).ok();
        if let Some(metadata) = &cached
            && metadata
                .modified()
                .ok()
                .and_then(|modified| modified.elapsed().ok())
                .is_some_and(|age| avatar_is_fresh(&id, age))
        {
            let path = (metadata.len() > 0).then_some(path);
            self.avatar_result(id, full, request, path);
            return;
        }
        // Background pictures wait while history syncs: after time offline
        // every freshness window lapses at once, and hundreds of lookups
        // would compete with the message backlog for the same connection.
        if request.is_none() && self.syncing {
            self.pending_avatars.entry((id, full)).or_insert(0);
            return;
        }
        // Try both of our ids for our profile picture.
        let candidates: Vec<Jid> = if self.is_me(&id) || id == self.me() {
            [self.identity.me_pn.clone(), self.identity.me_lid.clone()]
                .into_iter()
                .flatten()
                .filter_map(|id| Self::jid_of(&id))
                .collect()
        } else {
            Self::jid_of(&id).into_iter().collect()
        };
        if candidates.is_empty() {
            self.avatar_result(id, full, request, None);
            return;
        }
        let connected = self
            .client
            .as_ref()
            .is_some_and(|client| client.is_socket_connected());
        let Some(client) = self.client.clone().filter(|_| connected) else {
            if request.is_some() {
                let path = cached
                    .is_some_and(|metadata| metadata.len() > 0)
                    .then_some(path);
                self.avatar_result(id, full, request, path);
            } else {
                self.pending_avatars.entry((id, full)).or_insert(0);
            }
            return;
        };
        let known = cached
            .filter(|metadata| metadata.len() > 0)
            .and_then(|_| KnownPicture::read(&path));
        let permits = if request.is_some() {
            self.avatar_preview_permits.clone()
        } else {
            self.avatar_permits.clone()
        };
        let commands = self.commands.clone();
        let session_generation = self.session_generation;
        let session_generation_shared = self.session_generation_shared.clone();
        let avatar_generation_shared = self.avatar_generation(&id, full);
        let avatar_generation = avatar_generation_shared.load(Ordering::Acquire);
        let session_cache_lock = self.session_cache_lock.clone();
        tokio::spawn(async move {
            let fetched = async {
                let source = ClientPictures(client);
                let still_wanted = || {
                    session_generation_shared.load(Ordering::Acquire) == session_generation
                        && avatar_generation_shared.load(Ordering::Acquire) == avatar_generation
                };
                let fetched = fetch_picture(
                    &source,
                    &permits,
                    still_wanted,
                    &candidates,
                    full,
                    known.as_ref(),
                )
                .await?;
                let (bytes, picture) = match fetched {
                    FetchedPicture::Missing => return Ok(None),
                    FetchedPicture::Unchanged => {
                        return keep_session_cache_file(
                            &path,
                            session_generation,
                            &session_generation_shared,
                            (avatar_generation, &avatar_generation_shared),
                            &session_cache_lock,
                        )
                        .await
                        .map(Some);
                    }
                    FetchedPicture::Downloaded { bytes, picture } => (bytes, picture),
                };
                let path = write_avatar_cache(
                    &path,
                    &bytes,
                    picture.as_ref(),
                    session_generation,
                    &session_generation_shared,
                    (avatar_generation, &avatar_generation_shared),
                    &session_cache_lock,
                )
                .await?;
                Ok::<Option<PathBuf>, String>(Some(path))
            }
            .await;
            match fetched {
                Ok(path) => {
                    let _ = Completion {
                        generation: session_generation,
                        done: Done::AvatarFetched {
                            id,
                            full,
                            request,
                            avatar_generation,
                            path,
                        },
                    }
                    .send(&commands);
                }
                Err(_error) => {
                    log::debug!("profile picture lookup failed");
                    let _ = Completion {
                        generation: session_generation,
                        done: Done::AvatarFailed {
                            id,
                            full,
                            request,
                            avatar_generation,
                        },
                    }
                    .send(&commands);
                }
            }
        });
    }

    pub(super) fn avatar_generation(&mut self, id: &str, full: bool) -> Arc<AtomicU64> {
        self.avatar_generations
            .entry((id.to_owned(), full))
            .or_insert_with(|| Arc::new(AtomicU64::new(0)))
            .clone()
    }

    pub(super) fn invalidate_avatar_generations(&mut self, id: &str) {
        for full in [false, true] {
            self.avatar_generation(id, full)
                .fetch_add(1, Ordering::AcqRel);
        }
    }

    /// Retries deferred or failed profile-picture requests.
    pub(super) fn retry_avatars(&mut self) {
        if self.syncing {
            return;
        }
        if !self
            .client
            .as_ref()
            .is_some_and(|client| client.is_socket_connected())
        {
            return;
        }
        let due: Vec<(String, bool)> = self.pending_avatars.keys().cloned().collect();
        for (id, full) in due {
            let attempts = self
                .pending_avatars
                .remove(&(id.clone(), full))
                .unwrap_or(0);
            if attempts >= 3 {
                self.emit(Event::Avatar {
                    id,
                    full,
                    path: None,
                });
                continue;
            }
            self.fetch_avatar(id, full);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::AVATAR_AGENT;

    #[test]
    fn avatar_agent_configures_tls_crypto_provider() {
        assert!(
            AVATAR_AGENT
                .config()
                .tls_config()
                .unversioned_rustls_crypto_provider()
                .is_some()
        );
    }
}
