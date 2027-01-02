//! Tokio worker for WhatsApp, the archive, attachments, and profile pictures.
//!
//! Messages are archived before reaching the UI. Privacy ids (`@lid`) are
//! canonicalized to phone-number ids as soon as their mapping is known.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use tokio::sync::mpsc;
use whatsapp_rust::download::MediaType;
use whatsapp_rust::features::PresencePolicy;
use whatsapp_rust::features::message_edit::{
    SecretEncKind, decrypt_secret_encrypted_with_fallback, extract_secret_encrypted,
};
use whatsapp_rust::media::{
    AudioOptions, DocumentOptions, ImageOptions, VideoOptions, audio_message, document_message,
    image_message, video_message,
};
use whatsapp_rust::pair_code::PairCodeOptions;
use whatsapp_rust::prelude::{
    Bot, BotHandle, Client, Jid, MessageBuilderExt, MessageExt, MessageField, SendOptions,
    SendRequest, wa,
};
use whatsapp_rust::send::RevokeType;
use whatsapp_rust::types::events as wa_events;
use whatsapp_rust::types::message::{MessageInfo, MessageSource};
use whatsapp_rust::types::presence::{ChatActivity, ReceiptType};
use whatsapp_rust::upload::UploadOptions;
use whatsapp_rust::wacore::download::Downloadable;
use whatsapp_rust::wacore::history_sync::{HistorySyncStream, MAX_DECOMPRESSED};
use whatsapp_rust::wacore::store::DevicePropsOverride;
use whatsapp_rust::wacore_binary::jid::JidExt;
use whatsapp_rust::waproto::protobuf::Message as _;
use whatsapp_rust::{MediaRetryResult, MediaReuploadRequest};

mod answers;
#[cfg(test)]
mod archived_tests;
mod avatars;
mod calls;
mod commands;
mod contacts;
mod custom_lists;
mod device_store;
mod downloads;
mod events;
mod expiry;
mod failures;
mod groups;
mod history;
mod identity;
mod ingest;
mod link_phone;
mod list_allocation;
mod maintenance;
mod media_cache;
mod newsletters;
pub(crate) use newsletters::extract_channel_invite_code;
mod older;
mod outbound;
mod outgoing_messages;
mod pins;
mod poll_history;
mod polls;
mod presence;
mod privacy;
mod profile;
mod protocol;
mod reactions;
mod reads;
mod remote_delete;
mod retention;
mod revoke;
mod session;
mod stars;
mod status;
mod status_audience;
mod status_download;
mod stickers;
mod system;
mod transport;
#[cfg(test)]
use avatars::{
    AVATAR_FRESH, AVATAR_SPREAD, FetchedPicture, KnownPicture, PictureSource, avatar_is_fresh,
    avatar_spread, fetch_picture, keep_session_cache_file, write_avatar_cache,
};
use stars::STARRED_LIMIT;
#[cfg(test)]
use whatsapp_rust::features::ProfilePictureLookup;

#[cfg(test)]
use history::ParsedHistory;
#[cfg(test)]
use history::parse_conversation;
use history::{HistoryReaction, HistoryReactionBody};
use media_cache::{StagedDownload, download_staging_path, media_path, stream_session_cache_file};
use outbound::{FileSendRequest, PastedImageRequest};
#[cfg(test)]
use outbound::{
    THUMBNAIL_SIDE, carries_caption, consume_attachment_reply, encode_jpeg, send_caption,
    thumbnail_jpeg,
};
use protocol::{base_message, base_message_mut, classify};
use status::StatusStore;

use super::{
    Command, Completion, Done, DownloadFailure, Event, LinkPhoneStatus, LinkStatus,
    ListRefreshOutcome, PageKey, StatusOp, Wake, read_sync::ReadSync,
};
use crate::archive::Archive;
use crate::link_preview;

const PAGE: usize = 60;
const LOCAL_LINK_PREVIEWS: &str = "link_previews_locally_set";
use crate::model::{
    Chat, ChatId, ChatKind, Contact, Content, Delivery, LinkPreview, Media, MentionRef, Message,
    Quoted, Reaction,
};
use crate::paths::AppDirs;

/// Delay after the last history chunk before sync is complete.
const SYNC_QUIET: Duration = Duration::from_secs(20);

fn emit_after_history_chunk(on_demand: bool, failed: bool, progress: Option<u32>) -> bool {
    on_demand || failed || progress.is_some_and(|progress| progress >= 100)
}
/// Profile-picture lookups and downloads in flight at once.
const AVATAR_FETCHES: usize = 4;
/// Phone history-request timeout.
const PHONE_PATIENCE: Duration = Duration::from_secs(30);
/// Phone history-request batch size.
const PHONE_BATCH: i32 = 50;
/// Leave room for app-state conflict recovery while bounding a stalled collection write.
const READ_SYNC_TIMEOUT: Duration = Duration::from_secs(20 * 60);
/// Retry completed downloads when their archive identity cannot yet be read.
const DOWNLOAD_VALIDATION_RETRY: Duration = Duration::from_secs(5);
/// `HistorySync.sync_type` for on-demand history responses.
const ON_DEMAND: i32 = 6;
/// Prevent unrelated response IDs from growing while a send is not yet registered.
const MAX_EARLY_HISTORY_IDS: usize = 16;
/// Sticker download batch size for the picker.
const STICKER_FETCH_LIMIT: usize = 40;
/// Phone stickers listed for the picker. Recent and starred listings below
/// are separate workloads with their own limits.
const PHONE_STICKER_LIMIT: usize = 500;
/// Own stickers listed as recent in the picker.
const RECENT_STICKER_LIMIT: usize = 500;
/// Starred stickers listed in the picker.
const STARRED_STICKER_LIMIT: usize = 500;
/// Bump to re-derive stored rows after `classify` or `thumbnail_of` change.
const DERIVED_VERSION: &str = "11";
/// Rows visited per maintenance step; bounds how long a queued event waits.
const MAINTENANCE_BATCH: usize = 256;
/// Turns handled while maintenance waits before one step runs regardless,
/// so a steady stream of events, as history sync sends, cannot starve it.
const MAINTENANCE_DEFERRALS: u32 = 32;
/// Archive meta key holding `version:rowid` of an unfinished re-derive pass.
const DERIVED_CURSOR: &str = "derived_cursor";
/// How long private content waits for phone lock state before it is shown
/// unconfirmed. A healthy sync answers well within this.
const PRIVACY_GRACE: Duration = Duration::from_secs(10);

/// Waits longer after each failed lock-state recovery, so a collection the
/// server keeps refusing is not rebuilt every few seconds.
fn privacy_backoff(attempts: u32) -> Duration {
    Duration::from_secs(30)
        .saturating_mul(1 << attempts.saturating_sub(1).min(5))
        .min(Duration::from_secs(15 * 60))
}

/// Recover locks independently: a bad RegularHigh snapshot must not abort
/// RegularLow before its lock mutations are applied.
async fn recover_chat_preferences<F, Fut, E>(snapshot: bool, mut resync: F) -> (bool, bool)
where
    F: FnMut(Vec<whatsapp_rust::WAPatchName>, whatsapp_rust::AppStateResyncMode) -> Fut,
    Fut: Future<Output = Result<whatsapp_rust::AppStateResyncReport, E>>,
    E: std::fmt::Display,
{
    use whatsapp_rust::{AppStateResyncMode, WAPatchName};
    let mode = if snapshot {
        AppStateResyncMode::Snapshot
    } else {
        AppStateResyncMode::Incremental
    };
    let mut collections = vec![WAPatchName::RegularLow];
    if snapshot {
        collections.push(WAPatchName::RegularHigh);
    }
    let (mut locks, mut complete) = (false, true);
    for name in collections {
        let synced = match resync(vec![name], mode).await {
            Ok(report) => {
                if !report.all_synced() {
                    log::warn!(
                        "chat settings recovery incomplete ({name:?}, {mode:?}): fatal {:?}, retryable {:?}, skipped {:?}",
                        report.fatal,
                        report.retryable,
                        report.skipped
                    );
                }
                report.all_synced() && report.synced.contains(&name)
            }
            Err(error) => {
                log::warn!("chat settings recovery failed ({name:?}, {mode:?}): {error}");
                false
            }
        };
        if name == WAPatchName::RegularLow {
            locks = synced;
        }
        complete &= synced;
    }
    (locks, complete)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReadSyncOutcome {
    Success,
    Failed,
    TimedOut,
}

async fn bounded_read_sync<F, E>(timeout: Duration, future: F) -> ReadSyncOutcome
where
    F: Future<Output = Result<(), E>>,
{
    match tokio::time::timeout(timeout, future).await {
        Ok(Ok(())) => ReadSyncOutcome::Success,
        Ok(Err(_)) => ReadSyncOutcome::Failed,
        Err(_) => ReadSyncOutcome::TimedOut,
    }
}

fn account_allows_receipts(
    settings: &whatsapp_rust::wacore::iq::privacy::PrivacySettingsResponse,
) -> bool {
    use whatsapp_rust::wacore::iq::privacy::{PrivacyCategory, PrivacyValue};
    matches!(
        settings.get_value(&PrivacyCategory::ReadReceipts),
        Some(PrivacyValue::All)
    )
}

/// The library's persisted privacy value is refreshed during connection setup,
/// which can finish after messages arrive and does not track later phone edits.
/// Check the account before disclosing a read/play; an unavailable setting is
/// not permission to send a receipt. Chat-state sync does not use this gate.
async fn receipts_allowed(
    client: &Client,
    jid: &Jid,
    commands: &mpsc::UnboundedSender<Command>,
    session_generation: u64,
) -> bool {
    if jid.is_group() {
        return true;
    }
    match client.fetch_privacy_settings().await {
        Ok(settings) => {
            let allowed = account_allows_receipts(&settings);
            let _ = Completion {
                generation: session_generation,
                done: Done::ReceiptsPrivacy { disabled: !allowed },
            }
            .send(commands);
            allowed
        }
        Err(error) => {
            log::debug!("receipt withheld: account privacy unavailable: {error}");
            false
        }
    }
}

/// Downloadable recent sticker from the phone.
struct PhoneSticker(wa::StickerMetadata);

impl Downloadable for PhoneSticker {
    fn direct_path(&self) -> Option<&str> {
        self.0.direct_path.as_deref()
    }

    fn media_key(&self) -> Option<&[u8]> {
        self.0.media_key.as_deref()
    }

    fn file_enc_sha256(&self) -> Option<&[u8]> {
        self.0.file_enc_sha256.as_deref()
    }

    fn file_sha256(&self) -> Option<&[u8]> {
        self.0.file_sha256.as_deref()
    }

    fn file_length(&self) -> Option<u64> {
        self.0.file_length
    }

    fn app_info(&self) -> MediaType {
        MediaType::Sticker
    }
}

/// App version in WhatsApp device-property format.
fn app_version() -> wa::device_props::AppVersion {
    let mut parts = env!("CARGO_PKG_VERSION")
        .split('.')
        .map(|part| part.parse::<u32>().ok());
    from_default!(wa::device_props::AppVersion {
        primary: parts.next().flatten(),
        secondary: parts.next().flatten(),
        tertiary: parts.next().flatten(),
    })
}

fn message_raw_fingerprint(raw: &[u8]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    Sha256::digest(raw).into()
}

/// Stable sticker hash across messages and the phone's recent list.
fn sticker_hash(sha256: Option<&[u8]>, enc_sha256: Option<&[u8]>) -> Option<String> {
    let bytes = sha256
        .filter(|bytes| !bytes.is_empty())
        .or(enc_sha256.filter(|bytes| !bytes.is_empty()))?;
    Some(hex::encode(bytes))
}

fn archive_cleanup_markers(dirs: &AppDirs) -> [PathBuf; 3] {
    [
        dirs.state.join("archive-cleanup-required"),
        dirs.config.join("archive-cleanup-required"),
        dirs.cache.join("archive-cleanup-required"),
    ]
}

fn archive_cleanup_marker_exists(markers: &[PathBuf; 3]) -> std::io::Result<bool> {
    for marker in markers {
        if marker.try_exists()? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn persist_archive_cleanup_marker(markers: &[PathBuf; 3]) -> bool {
    let mut persisted = false;
    for marker in markers {
        let write = (|| {
            use std::io::Write;
            let mut file = std::fs::OpenOptions::new()
                .create(true)
                .truncate(true)
                .write(true)
                .open(marker)?;
            file.write_all(b"required\n")?;
            file.sync_all()?;
            if let Some(parent) = marker.parent() {
                std::fs::File::open(parent)?.sync_all()?;
            }
            Ok::<_, std::io::Error>(())
        })();
        match write {
            Ok(()) => persisted = true,
            Err(_error) => log::error!("could not durably persist archive cleanup marker"),
        }
    }
    persisted
}

fn remove_archive_cleanup_markers(markers: &[PathBuf; 3]) -> std::io::Result<()> {
    for marker in markers {
        match std::fs::remove_file(marker) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    for parent in markers
        .iter()
        .filter_map(|marker| marker.parent())
        .collect::<std::collections::HashSet<_>>()
    {
        std::fs::File::open(parent)?.sync_all()?;
    }
    Ok(())
}

fn sync_directory(path: &Path) -> std::io::Result<()> {
    std::fs::File::open(path)?.sync_all()
}

fn remove_if_present(path: PathBuf) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn remove_dir_if_present(path: PathBuf) -> std::io::Result<()> {
    match std::fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn clear_logged_out_data(dirs: &AppDirs, archive: &Archive) -> anyhow::Result<()> {
    archive.clear()?;
    let session = dirs.session_db();
    for suffix in ["", "-wal", "-shm", "-journal", ".encrypting"] {
        let mut path = session.clone().into_os_string();
        path.push(suffix);
        remove_if_present(PathBuf::from(path))?;
    }
    if let Some(parent) = session.parent() {
        sync_directory(parent)?;
    }
    let cache_directories = [
        dirs.avatar_cache_dir(),
        dirs.media_cache_dir(),
        dirs.sticker_cache_dir(),
    ];
    for directory in &cache_directories {
        remove_dir_if_present(directory.clone())?;
    }
    let cache_parents = cache_directories
        .iter()
        .filter_map(|directory| directory.parent())
        .collect::<std::collections::HashSet<_>>();
    for parent in cache_parents {
        sync_directory(parent)?;
    }
    Ok(())
}

async fn wait_for_shutdown<F: Future>(timeout: Duration, shutdown: F) -> bool {
    tokio::time::timeout(timeout, shutdown).await.is_ok()
}

async fn wait_for_reconnect(inbox: &mut mpsc::UnboundedReceiver<Command>) -> bool {
    loop {
        match inbox.recv().await {
            Some(Command::Reconnect) => return true,
            Some(Command::Shutdown) | None => return false,
            _ => {}
        }
    }
}

async fn write_session_cache_file(
    directory: &Path,
    path: &Path,
    bytes: &[u8],
    generation: u64,
    current_generation: &AtomicU64,
    request_generation: Option<(u64, &AtomicU64)>,
    cache_lock: &tokio::sync::Mutex<()>,
) -> Result<PathBuf, String> {
    let _guard = cache_lock.lock().await;
    let active = || {
        current_generation.load(Ordering::Acquire) == generation
            && request_generation
                .is_none_or(|(expected, current)| current.load(Ordering::Acquire) == expected)
    };
    if !active() {
        return Err("The linked account changed during the download".to_owned());
    }
    tokio::fs::create_dir_all(directory)
        .await
        .map_err(|error| error.to_string())?;
    if !active() {
        return Err("The linked account changed during the download".to_owned());
    }
    tokio::fs::write(path, bytes)
        .await
        .map_err(|error| error.to_string())?;
    if !active() {
        let _ = tokio::fs::remove_file(path).await;
        return Err("The linked account changed during the download".to_owned());
    }
    Ok(path.to_owned())
}

pub async fn run(
    dirs: AppDirs,
    events: std::sync::mpsc::Sender<Event>,
    commands: mpsc::UnboundedSender<Command>,
    mut inbox: mpsc::UnboundedReceiver<Command>,
    waker: Arc<dyn Wake>,
) {
    let archive = loop {
        let path = dirs.archive_db();
        let cleanup_dirs = dirs.clone();
        let cleanup_markers = archive_cleanup_markers(&dirs);
        let cleanup_required = match archive_cleanup_marker_exists(&cleanup_markers) {
            Ok(required) => required,
            Err(_error) => {
                log::error!("could not check local archive cleanup state");
                let _ = events.send(Event::Link(LinkStatus::Failed(
                    "Local conversation cleanup state could not be checked".to_owned(),
                )));
                waker.wake();
                if !wait_for_reconnect(&mut inbox).await {
                    return;
                }
                continue;
            }
        };
        let opened = tokio::task::spawn_blocking(move || {
            let archive = Archive::open(&path)?;
            let cleanup_required = cleanup_required || archive.logout_cleanup_required()?;
            if cleanup_required {
                clear_logged_out_data(&cleanup_dirs, &archive)?;
                archive.finish_logout_cleanup()?;
            }
            Ok::<_, anyhow::Error>((archive, cleanup_required))
        })
        .await;
        match opened {
            Ok(Ok((archive, cleanup_required))) => {
                if cleanup_required
                    && let Err(error) = remove_archive_cleanup_markers(&cleanup_markers)
                {
                    log::error!("could not remove archive cleanup marker: {error}");
                    let _ = events.send(Event::Link(LinkStatus::Failed(
                        "Local conversation cleanup could not be finalized".to_owned(),
                    )));
                    waker.wake();
                    if !wait_for_reconnect(&mut inbox).await {
                        return;
                    }
                } else {
                    break archive;
                }
            }
            result => {
                let error = match result {
                    Ok(Err(error)) => format!("{error:#}"),
                    Err(_) => "Archive unlock worker failed".to_owned(),
                    Ok(Ok(_)) => unreachable!(),
                };
                log::error!("could not unlock the message archive: {error}");
                let _ = events.send(Event::Link(LinkStatus::Failed(error)));
                waker.wake();
                // Do not connect with a disposable archive: history is replayed
                // only once and would be lost if the keyring were locked.
                if !wait_for_reconnect(&mut inbox).await {
                    return;
                }
            }
        }
    };
    let (wa_sender, wa_events) = mpsc::unbounded_channel();
    let mut worker = Worker::new(WorkerParts {
        dirs,
        events,
        commands,
        waker,
        archive,
        wa_sender,
        wa_events,
    });

    worker.load_state();
    worker.recover_interrupted_answers();

    worker.start_bot().await;
    worker.remove_stale_staging();
    worker.start_maintenance();
    let mut tick = tokio::time::interval(Duration::from_secs(5));

    while worker.turn(&mut inbox, &mut tick).await {}
    worker.finish_shutdown().await;
}

/// Delivers SDK events to a fixture worker as `whatsapp-rust` would after it
/// commits an app-state batch.
#[cfg(test)]
#[derive(Clone)]
pub(crate) struct SdkEvents(mpsc::UnboundedSender<RuntimeEvent>);

#[cfg(test)]
impl SdkEvents {
    pub(crate) fn dispatch(&self, event: wa_events::Event) {
        let _ = self.0.send(RuntimeEvent::WhatsApp(Arc::new(event)));
    }
}

#[cfg(test)]
pub(super) struct ListFixture {
    store: whatsapp_rust::store::SqliteStore,
    chats: Vec<Chat>,
    sdk_events: mpsc::UnboundedReceiver<RuntimeEvent>,
    sdk_sender: mpsc::UnboundedSender<RuntimeEvent>,
}

#[cfg(test)]
impl ListFixture {
    pub(super) fn new(
        store: whatsapp_rust::store::SqliteStore,
        chats: Vec<Chat>,
    ) -> (Self, SdkEvents) {
        let (sdk_sender, sdk_events) = mpsc::unbounded_channel();
        let events = SdkEvents(sdk_sender.clone());
        (
            Self {
                store,
                chats,
                sdk_events,
                sdk_sender,
            },
            events,
        )
    }
}

#[cfg(test)]
pub(super) async fn run_shared_link_fixture(
    dirs: AppDirs,
    path: std::path::PathBuf,
    events: std::sync::mpsc::Sender<Event>,
    commands: mpsc::UnboundedSender<Command>,
    mut inbox: mpsc::UnboundedReceiver<Command>,
    waker: Arc<dyn Wake>,
    chats: Vec<Chat>,
) {
    let archive = Archive::open_encrypted_for_test(&path, &[42; 32]).unwrap();
    let (wa_sender, wa_events) = mpsc::unbounded_channel();
    let mut worker = Worker::new(WorkerParts {
        dirs,
        events,
        commands,
        waker,
        archive,
        wa_sender,
        wa_events,
    });
    worker.privacy.privacy_ready = true;
    worker.privacy.privacy_confirmed = true;
    worker.set_status(LinkStatus::Connected);
    worker.emit(Event::Chats(chats));
    while let Some(command) = inbox.recv().await {
        if matches!(command, Command::Shutdown) {
            break;
        }
        worker.handle_command(command).await;
    }
}

#[cfg(test)]
pub(super) async fn run_list_fixture(
    dirs: AppDirs,
    events: std::sync::mpsc::Sender<Event>,
    commands: mpsc::UnboundedSender<Command>,
    mut inbox: mpsc::UnboundedReceiver<Command>,
    waker: Arc<dyn Wake>,
    fixture: ListFixture,
) {
    let ListFixture {
        store,
        chats,
        sdk_events,
        sdk_sender,
    } = fixture;
    let archive = Archive::in_memory().unwrap();
    let (wa_sender, wa_events) = (sdk_sender, sdk_events);
    let client = Bot::builder()
        .with_backend(store)
        .with_transport_factory(transport::WebSocketTransportFactory::new().unwrap())
        .build()
        .await
        .unwrap()
        .client();
    let mut worker = Worker::new(WorkerParts {
        dirs,
        events,
        commands,
        waker,
        archive,
        wa_sender,
        wa_events,
    });
    worker.privacy.privacy_ready = true;
    worker.privacy.privacy_confirmed = true;
    worker.offline_fixture = true;
    worker.set_status(LinkStatus::Connected);
    worker.emit(Event::Chats(chats));
    worker.identity.me_pn = client.pn().map(|jid| jid.to_non_ad_string());
    worker.custom_lists.client = Some(client);
    worker.refresh_custom_lists().await;
    let mut tick = tokio::time::interval_at(
        tokio::time::Instant::now() + Duration::from_secs(60),
        Duration::from_secs(60),
    );
    while worker.turn(&mut inbox, &mut tick).await {}
}

/// Startup archive upkeep, run a step at a time between events: whatsapp-rust
/// acknowledges a message once it is queued for this worker, so a long pass
/// before the event loop would leave acknowledged messages only in memory.
enum Maintenance {
    Backfill(Backfill),
    ConfirmAnswers,
    RelocateMedia(Relocation),
}

struct Backfill {
    after: i64,
    updated: usize,
    failed: usize,
    retry_required: bool,
    started: Instant,
}

#[derive(Default)]
struct Relocation {
    after: i64,
    moved: usize,
    forgotten: usize,
    scanned: usize,
    started: Option<Instant>,
}

#[derive(Default)]
struct DeferredSnapshots {
    chats: HashSet<String>,
    statuses: bool,
}

enum RuntimeEvent {
    WhatsApp(Arc<wa_events::Event>),
    PreferencesRecovered {
        generation: u64,
        locks: bool,
        complete: bool,
    },
    AddressBookRecovered {
        generation: u64,
        synced: bool,
    },
}

struct PendingOlder {
    request: u64,
    queued: Option<(u64, super::PageKey)>,
    request_id: u64,
    asked: Instant,
    before: super::PageKey,
    protocol_id: Option<String>,
    received_count: usize,
    more_on_phone: Option<bool>,
    /// History can race request-send completion; retain response identity briefly.
    early_responses: HashMap<String, EarlyOlderResponse>,
}

#[derive(Default)]
struct EarlyOlderResponse {
    received_count: usize,
    more_on_phone: Option<bool>,
}

struct UiEvents(mpsc::UnboundedSender<RuntimeEvent>);

impl wa_events::EventHandler for UiEvents {
    fn handle_event(&self, event: Arc<wa_events::Event>) {
        let _ = self.0.send(RuntimeEvent::WhatsApp(event));
    }
}

struct DeferredDownload {
    retry_at: Instant,
    completion: Option<Command>,
}

impl Drop for DeferredDownload {
    fn drop(&mut self) {
        if let Some(Command::Completed(completion)) = self.completion.take() {
            completion.done.discard();
        }
    }
}

#[derive(Clone)]
struct PendingRevoke {
    attempt_id: u64,
    content: Content,
    edited: bool,
}

/// A transcript read whose answer was withheld with the rest of the private
/// content, to be read again once content is shown.
#[derive(Clone, Debug, PartialEq)]
enum WithheldPage {
    /// `Command::LoadChat`.
    Page(ChatId, Option<super::PageKey>, Option<u64>),
    /// `Command::LoadUntil`.
    Until(ChatId, String, super::PageKey),
}

struct PrivacyGate {
    /// Private content may reach the UI.
    privacy_ready: bool,
    /// Phone lock state is known to be mirrored in the archive.
    privacy_confirmed: bool,
    /// Lock state must be rebuilt from a snapshot rather than caught up.
    privacy_snapshot: bool,
    /// When content is shown even though lock state is still unconfirmed.
    privacy_reveal_at: Option<Instant>,
    privacy_attempts: u32,
    privacy_warned: bool,
    privacy_recovering: bool,
    privacy_generation: u64,
    privacy_retry: Instant,
    /// Transcript pages asked for while private content was withheld. Their
    /// answers never reached the interface, which still waits for them, so
    /// they are read again once content is shown.
    withheld_pages: Vec<WithheldPage>,
}

struct Identity {
    me_pn: Option<String>,
    me_lid: Option<String>,
    me_name: Option<String>,
    me_about: Option<String>,
    /// Privacy-id user part to phone-number user part.
    lid_to_pn: HashMap<String, String>,
    /// Phone-number user part to privacy-id user part, kept in step with
    /// `lid_to_pn` so known identities never need an SDK backend lookup.
    pn_to_lid: HashMap<String, String>,
    contacts: HashMap<String, Contact>,
    /// Ids the account saved as contacts.
    address_book: HashSet<String>,
}

struct GroupInfoQueue {
    pending_names: HashMap<String, String>,
    /// Groups queued or already requested. Queries are rate-limited.
    group_info_requested: HashSet<String>,
    /// Pending group metadata queue.
    group_info_queue: std::collections::VecDeque<String>,
    /// Group metadata attempt counts.
    group_info_tries: HashMap<String, u32>,
    /// Next retry time for failed group metadata requests.
    group_info_retry: Vec<(Instant, String)>,
}

struct OlderRequests {
    /// Pending phone-history request and response identity by chat.
    pending_older: HashMap<ChatId, PendingOlder>,
    next_older_request_id: u64,
    /// Chats already notified about a phone-history timeout.
    older_warned: HashSet<ChatId>,
}

struct WorkerParts {
    dirs: AppDirs,
    events: std::sync::mpsc::Sender<Event>,
    commands: mpsc::UnboundedSender<Command>,
    waker: Arc<dyn Wake>,
    archive: Archive,
    wa_sender: mpsc::UnboundedSender<RuntimeEvent>,
    wa_events: mpsc::UnboundedReceiver<RuntimeEvent>,
}

#[derive(Clone, Copy)]
struct ArchiveSend {
    intended: bool,
    pending: Option<bool>,
    sequence: i64,
    local: bool,
    invalidated: bool,
}

struct Worker {
    archived_sends: HashMap<ChatId, ArchiveSend>,
    deferred_archived: Option<HashMap<ChatId, bool>>,
    #[cfg(test)]
    test_archived_requests: Option<Vec<(ChatId, bool)>>,
    privacy: PrivacyGate,
    read_sync: ReadSync,
    /// Confirmed deletions on their way to the other devices; the archive
    /// holds the durable queue.
    remote_delete: remote_delete::RemoteDeleteSync,
    poll_decrypting: usize,
    poll_history: poll_history::Requests,
    /// Answer message id to (chat, buttons message id), until the send ends.
    answer_sends: HashMap<String, (ChatId, String)>,
    pending_revokes: HashMap<(ChatId, String), PendingRevoke>,
    next_revoke_attempt: u64,
    poll_sending: HashSet<(ChatId, String)>,
    /// What the window wants announced as this account's presence.
    presence_wish: tokio::sync::watch::Sender<presence::PresenceWish>,
    calls: calls::Calls,
    retention: retention::Retention,
    expiry: expiry::Expiry,
    /// Custom folder for new downloads; `None` means `dirs.media_cache_dir()`.
    media_dir_override: Option<PathBuf>,
    dirs: AppDirs,
    events: std::sync::mpsc::Sender<Event>,
    commands: mpsc::UnboundedSender<Command>,
    waker: Arc<dyn Wake>,
    archive: Archive,
    client: Option<Arc<Client>>,
    handle: Option<BotHandle>,
    custom_lists: custom_lists::CustomLists,
    list_recovery_task: Option<tokio::task::JoinHandle<()>>,
    #[cfg(test)]
    offline_fixture: bool,
    wa_sender: mpsc::UnboundedSender<RuntimeEvent>,
    wa_events: mpsc::UnboundedReceiver<RuntimeEvent>,
    identity: Identity,
    status: LinkStatus,
    session_generation: u64,
    session_generation_shared: Arc<AtomicU64>,
    /// Last forward still sending per destination; the next one to that chat
    /// waits for it so a batch arrives in the order it was picked.
    forward_tails: HashMap<ChatId, tokio::task::JoinHandle<bool>>,
    avatar_generations: HashMap<(String, bool), Arc<AtomicU64>>,
    session_cache_lock: Arc<tokio::sync::Mutex<()>>,
    pairing_phone: Option<String>,
    pair_code: Option<String>,
    pair_request_id: u64,
    archive_cleanup_failed: bool,
    qr: Option<String>,
    syncing: bool,
    sync_deadline: Option<Instant>,
    deferred_snapshots: Option<DeferredSnapshots>,
    /// A full chat list emission requested while snapshots were deferred.
    full_chats_pending: bool,
    group_info: GroupInfoQueue,
    newsletter_names: HashMap<String, String>,
    newsletter_requested: HashSet<String>,
    newsletter_queue: std::collections::VecDeque<String>,
    newsletter_running: bool,
    newsletter_list_running: bool,
    newsletter_list_pending: bool,
    newsletter_retry: Vec<(Instant, String)>,
    newsletter_tries: HashMap<String, u32>,
    newsletter_live_until: HashMap<ChatId, Instant>,
    channel_subscriptions: HashMap<ChatId, Arc<()>>,
    newsletter_fetching: HashMap<(ChatId, Option<u64>), newsletters::ChannelRefresh>,
    newsletter_invite: Option<newsletters::PendingChannelInvite>,
    newsletter_open_chat: Option<ChatId>,
    newsletter_history_end: bool,
    channel_reactions_sending: HashSet<(ChatId, String)>,
    channel_edits_sending: HashSet<(ChatId, String)>,
    presence_subscribed: HashSet<String>,
    older: OlderRequests,
    /// Deferred profile-picture requests and retry counts.
    pending_avatars: HashMap<(String, bool), u32>,
    avatar_permits: Arc<tokio::sync::Semaphore>,
    avatar_preview_permits: Arc<tokio::sync::Semaphore>,
    /// Active recent-sticker downloads by hash.
    sticker_fetches: HashSet<String>,
    /// Active chat-sticker downloads by chat, message id, and raw fingerprint.
    sticker_downloads: HashSet<(ChatId, String, [u8; 32])>,
    stickers_dirty: bool,
    /// Live status updates by sender, mirrored in the encrypted archive.
    statuses: StatusStore,
    /// Completed downloads waiting for an archive read, not another network fetch.
    deferred_downloads: Vec<DeferredDownload>,
    /// Correlates selected-file completion events without exposing error details.
    next_attachment_batch: u64,
    maintenance: Option<Maintenance>,
    maintenance_deferred: u32,
    /// Events emitted inside an archive batch, held until it commits so the
    /// window never shows a row that a rollback took away.
    uncommitted_events: std::sync::Mutex<Option<Vec<Event>>>,
    deferred_incoming: std::collections::VecDeque<(Arc<wa::Message>, MessageInfo)>,
    read_elsewhere: reads::ReadElsewhere,
}

/// An archive batch begun by `Worker::begin_batch`.
#[must_use = "finish the batch so it commits"]
struct Batch<'a> {
    worker: &'a mut Worker,
    /// False when an outer batch owns the commit, or when the batch could not
    /// begin and the writes commit one by one as without a batch.
    owned: bool,
    state: Option<BatchState>,
    archived_sends: Option<HashMap<ChatId, ArchiveSend>>,
}

struct BatchState {
    lid_to_pn: HashMap<String, String>,
    pn_to_lid: HashMap<String, String>,
    contacts: Option<HashMap<String, Contact>>,
    pending_revokes: HashMap<(ChatId, String), PendingRevoke>,
}

impl std::ops::Deref for Batch<'_> {
    type Target = Worker;

    fn deref(&self) -> &Worker {
        self.worker
    }
}

impl std::ops::DerefMut for Batch<'_> {
    fn deref_mut(&mut self) -> &mut Worker {
        self.worker
    }
}

impl Drop for Batch<'_> {
    fn drop(&mut self) {
        if self.owned {
            self.worker.archive.rollback_batch();
            self.worker.uncommitted().take();
            self.worker.deferred_archived = None;
            if let Some(sends) = self.archived_sends.take() {
                self.worker.archived_sends = sends;
            }
            self.restore_state();
        }
    }
}

impl Batch<'_> {
    fn protect_state(&mut self, contacts: bool) {
        assert!(self.owned && self.state.is_none());
        self.state = Some(BatchState {
            lid_to_pn: self.worker.identity.lid_to_pn.clone(),
            pn_to_lid: self.worker.identity.pn_to_lid.clone(),
            contacts: contacts.then(|| self.worker.identity.contacts.clone()),
            pending_revokes: self.worker.pending_revokes.clone(),
        });
    }

    fn restore_state(&mut self) {
        if let Some(state) = self.state.take() {
            self.worker.identity.lid_to_pn = state.lid_to_pn;
            self.worker.identity.pn_to_lid = state.pn_to_lid;
            self.worker.pending_revokes = state.pending_revokes;
            if let Some(contacts) = state.contacts {
                self.worker.identity.contacts = contacts;
            }
        }
    }

    fn finish(mut self) -> bool {
        if !self.owned {
            return true;
        }
        let committed = self.worker.archive.commit_batch();
        let events = self.worker.uncommitted().take().unwrap_or_default();
        self.owned = false;
        if let Err(error) = committed {
            self.worker.deferred_archived = None;
            if let Some(sends) = self.archived_sends.take() {
                self.worker.archived_sends = sends;
            }
            self.restore_state();
            log::warn!("could not save a batch of archive changes: {error}");
            self.worker.emit_chats();
            self.worker.emit(Event::RefreshTranscript);
            return false;
        }
        self.state = None;
        let deferred = self.worker.deferred_archived.take().unwrap_or_default();
        if !events.is_empty() {
            for event in events {
                let _ = self.worker.events.send(event);
            }
            self.worker.waker.wake();
        }
        for (chat, archived) in deferred {
            match self.worker.archive.archive_intent(&chat) {
                Ok(Some(intent)) if intent.local && intent.archived == archived => {
                    self.worker.send_archived(chat, archived);
                }
                Ok(_) => {}
                Err(_) => self.worker.emit(Event::Error(
                    crate::backend::ARCHIVE_REMOTE_UNCERTAIN.into(),
                )),
            }
        }
        true
    }
}

impl Worker {
    async fn finish_shutdown(&mut self) {
        self.drain_shutdown_events().await;
        if !self.deferred_incoming.is_empty() {
            log::warn!(
                "incoming messages awaiting archive recovery need history replay after restart"
            );
        }
        self.end_call_for_shutdown().await;
        let client = self.client.clone();
        let _ = self.stop_bot().await;
        self.file_events_of_stopped_client(client).await;
        self.wait_for_list_recovery().await;
    }

    fn new(parts: WorkerParts) -> Self {
        let WorkerParts {
            dirs,
            events,
            commands,
            waker,
            archive,
            wa_sender,
            wa_events,
        } = parts;
        let privacy_confirmed = archive
            .meta("chat_privacy_ready_v1")
            .ok()
            .flatten()
            .as_deref()
            == Some("complete");
        // Only an archive filled before lock state was mirrored needs its lock
        // state rebuilt from a snapshot; a new link receives it with the first sync.
        let privacy_snapshot =
            !privacy_confirmed && archive.chats().is_ok_and(|chats| !chats.is_empty());
        let mut worker = Self {
            archived_sends: HashMap::new(),
            deferred_archived: None,
            #[cfg(test)]
            test_archived_requests: None,
            older: OlderRequests {
                pending_older: HashMap::new(),
                next_older_request_id: 0,
                older_warned: HashSet::new(),
            },
            group_info: GroupInfoQueue {
                pending_names: HashMap::new(),
                group_info_requested: HashSet::new(),
                group_info_queue: std::collections::VecDeque::new(),
                group_info_tries: HashMap::new(),
                group_info_retry: Vec::new(),
            },
            newsletter_names: HashMap::new(),
            newsletter_requested: HashSet::new(),
            newsletter_queue: std::collections::VecDeque::new(),
            newsletter_running: false,
            newsletter_list_running: false,
            newsletter_list_pending: false,
            newsletter_retry: Vec::new(),
            newsletter_tries: HashMap::new(),
            newsletter_live_until: HashMap::new(),
            channel_subscriptions: HashMap::new(),
            newsletter_fetching: HashMap::new(),
            newsletter_invite: None,
            newsletter_open_chat: None,
            newsletter_history_end: false,
            channel_reactions_sending: HashSet::new(),
            channel_edits_sending: HashSet::new(),
            identity: Identity {
                me_pn: None,
                me_lid: None,
                me_name: None,
                me_about: None,
                lid_to_pn: HashMap::new(),
                pn_to_lid: HashMap::new(),
                contacts: HashMap::new(),
                address_book: HashSet::new(),
            },
            privacy: PrivacyGate {
                privacy_ready: privacy_confirmed,
                privacy_confirmed,
                privacy_snapshot,
                // Existing archives retain the offline fallback. A fresh link starts
                // its grace only when recovery begins, not while waiting for pairing.
                privacy_reveal_at: privacy_snapshot.then(|| Instant::now() + PRIVACY_GRACE),
                privacy_attempts: 0,
                privacy_warned: false,
                privacy_recovering: false,
                privacy_generation: 0,
                privacy_retry: Instant::now(),
                withheld_pages: Vec::new(),
            },
            dirs,
            events,
            commands,
            waker,
            archive,
            client: None,
            handle: None,
            custom_lists: Default::default(),
            list_recovery_task: None,
            #[cfg(test)]
            offline_fixture: false,
            wa_sender,
            wa_events,
            status: LinkStatus::Starting,
            session_generation: 0,
            session_generation_shared: Arc::new(AtomicU64::new(0)),
            forward_tails: HashMap::new(),
            avatar_generations: HashMap::new(),
            session_cache_lock: Arc::new(tokio::sync::Mutex::new(())),
            pairing_phone: None,
            pair_code: None,
            pair_request_id: 0,
            archive_cleanup_failed: false,
            qr: None,
            syncing: false,
            deferred_snapshots: None,
            full_chats_pending: false,
            sync_deadline: None,
            presence_subscribed: HashSet::new(),
            pending_avatars: HashMap::new(),
            avatar_permits: Arc::new(tokio::sync::Semaphore::new(AVATAR_FETCHES)),
            avatar_preview_permits: Arc::new(tokio::sync::Semaphore::new(1)),
            sticker_fetches: HashSet::new(),
            sticker_downloads: HashSet::new(),
            stickers_dirty: false,
            statuses: StatusStore::default(),
            deferred_downloads: Vec::new(),
            next_attachment_batch: 0,
            maintenance: None,
            maintenance_deferred: 0,
            uncommitted_events: std::sync::Mutex::new(None),
            deferred_incoming: std::collections::VecDeque::new(),
            read_elsewhere: Default::default(),
            read_sync: ReadSync::default(),
            remote_delete: Default::default(),
            poll_decrypting: 0,
            poll_history: Default::default(),
            answer_sends: HashMap::new(),
            pending_revokes: HashMap::new(),
            next_revoke_attempt: 0,
            poll_sending: HashSet::new(),
            presence_wish: tokio::sync::watch::Sender::new(Default::default()),
            calls: Default::default(),
            retention: Default::default(),
            expiry: Default::default(),
            media_dir_override: None,
        };
        // Statuses live in the encrypted archive between sessions because the
        // server does not deliver an acknowledged update twice.
        worker.restore_statuses();
        worker
    }

    /// Where new attachments go: the configured folder, as long as it can
    /// currently be written to; the application's own cache directory
    /// otherwise, including while none was chosen. Checked fresh each call
    /// so a drive unplugged after the folder was chosen is noticed rather
    /// than failing every download.
    fn effective_media_dir(&self) -> PathBuf {
        match &self.media_dir_override {
            Some(custom) if crate::settings::directory_usable(custom) => custom.clone(),
            _ => self.dirs.media_cache_dir(),
        }
    }

    pub(super) fn set_media_download_dir(&mut self, dir: Option<PathBuf>) {
        self.media_dir_override = dir;
    }

    /// Handles one command, event or timer, or else one maintenance step.
    /// Returns false on shutdown.
    async fn turn(
        &mut self,
        inbox: &mut mpsc::UnboundedReceiver<Command>,
        tick: &mut tokio::time::Interval,
    ) -> bool {
        if self.maintenance.is_some() {
            if self.maintenance_deferred >= MAINTENANCE_DEFERRALS {
                self.maintain();
                return true;
            }
            self.maintenance_deferred += 1;
        }
        let deadline = self.sync_deadline;
        tokio::select! {
            command = inbox.recv() => {
                match command {
                    Some(Command::Shutdown) | None => return false,
                    Some(command) => self.handle_command(command).await,
                }
            }
            Some(event) = self.wa_events.recv() => self.handle_runtime_event(event).await,
            _ = async {
                match deadline {
                    Some(deadline) => tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)).await,
                    None => std::future::pending::<()>().await,
                }
            } => {
                self.sync_deadline = None;
                self.set_syncing(false);
                self.emit_chats();
            }
            _ = tick.tick() => {
                self.retry_deferred_incoming();
                self.retry_deferred_downloads(Instant::now()).await;
                self.reveal_unconfirmed_after_grace();
                self.maintain_custom_lists().await;
                self.refresh_legacy_preferences();
                self.expire_older_requests();
                self.retry_avatars();
                self.pump_group_info();
                self.pump_newsletter_info();
                self.pump_read_sync();
                self.pump_remote_deletions();
                self.pump_poll_votes();
                self.pump_poll_history();
                self.pump_media_retention();
                self.pump_expiry();
                self.flush_stickers();
                self.flush_snapshots();
            }
            // yield_now is pending on its first poll, so anything already
            // queued when this turn starts is handled before the next step.
            () = tokio::task::yield_now(), if self.maintenance.is_some() => self.maintain(),
        }
        true
    }

    async fn handle_runtime_event(&mut self, event: RuntimeEvent) {
        match event {
            RuntimeEvent::WhatsApp(event) => self.handle_wa_event(event).await,
            RuntimeEvent::PreferencesRecovered {
                generation,
                locks,
                complete,
            } => {
                self.preferences_recovered(generation, locks, complete);
            }
            RuntimeEvent::AddressBookRecovered { generation, synced } => {
                self.address_book_recovered(generation, synced);
            }
        }
    }

    async fn drain_shutdown_events(&mut self) {
        // whatsapp-rust acknowledges messages before it queues them here, so
        // the server never sends again what is left unread. Counting first
        // keeps a client that is still receiving from prolonging the drain.
        for _ in 0..self.wa_events.len() {
            let Ok(event) = self.wa_events.try_recv() else {
                break;
            };
            self.handle_runtime_event(event).await;
        }
    }

    /// Stopping the client commits its open offline batch: it acknowledges
    /// those messages and only then queues them here.
    async fn file_events_of_stopped_client(&mut self, client: Option<Arc<Client>>) {
        for _ in 0..self.wa_events.len() {
            let Ok(event) = self.wa_events.try_recv() else {
                break;
            };
            let RuntimeEvent::WhatsApp(event) = event else {
                continue;
            };
            if !Self::is_filed_after_stop(&event) {
                continue;
            }
            // Its local store still tells which number a privacy ID belongs
            // to, and with it the chat and that chat's lock. Filing itself
            // goes without a client, as nothing may be requested any more.
            self.client.clone_from(&client);
            match &*event {
                wa_events::Event::Messages(batch) => {
                    for inbound in batch.messages.iter() {
                        let _ = self.learn_cached_identity(&inbound.info.source.chat).await;
                    }
                }
                wa_events::Event::MissedCall(missed) => {
                    let _ = self.learn_cached_identity(&missed.from).await;
                }
                _ => {}
            }
            self.client = None;
            self.handle_wa_event(event).await;
        }
    }

    fn ephemeral_expiration(&self, chat: &str) -> Option<u32> {
        self.archive
            .ephemeral_expiration(chat)
            .ok()
            .flatten()
            .filter(|expiration| *expiration > 0)
    }

    fn apply_ephemeral(&self, chat: &str, message: &mut wa::Message) -> Option<u32> {
        apply_ephemeral_expiration(message, self.ephemeral_expiration(chat))
    }

    fn emit_profile(&self) {
        self.emit(Event::AccountKnown(
            self.identity.me_pn.is_some() || self.identity.me_lid.is_some(),
        ));
        self.emit(Event::Profile {
            phone: self
                .identity
                .me_pn
                .as_deref()
                .and_then(crate::model::phone_of)
                .map(crate::util::phone),
            name: self.identity.me_name.clone(),
        });
    }

    fn emit(&self, mut event: Event) {
        match &mut event {
            Event::Sent { chat, .. }
            | Event::Edited { chat, .. }
            | Event::Media { chat, .. }
            | Event::AttachmentCompleted { chat, .. }
            | Event::AttachmentCaption { chat, .. }
            | Event::MessageDeleted { chat, .. }
            | Event::HdCopy { chat, .. }
            | Event::HdArrived { chat, .. }
            | Event::OlderFetched { chat, .. }
            | Event::PollCreated { chat, .. }
            | Event::KeptChanged { chat, .. }
            | Event::PollVoted { chat, .. } => *chat = self.canonical_str(chat),
            _ => {}
        }
        if let Event::Syncing(syncing) = &mut event {
            *syncing |= !self.privacy.privacy_ready;
        }
        // An upgraded archive has no reliable lock state until the library's
        // authenticated replay has completed. Keep private content off the UI
        // and out of notifications during recovery, including failed retries.
        if !self.privacy.privacy_ready
            && matches!(
                event,
                Event::Chats(_)
                    | Event::ChatUpdated(_)
                    | Event::Messages { .. }
                    | Event::MessageUpdated(_)
                    | Event::MessagesUpdated(_)
                    | Event::Incoming { .. }
                    | Event::Contacts(_)
                    | Event::AddressBook(_)
                    | Event::Typing { .. }
                    | Event::Calls { .. }
                    | Event::Pinned { .. }
                    | Event::KeptChanged { .. }
                    | Event::HdCopy { .. }
                    | Event::HdArrived { .. }
            )
        {
            return;
        }
        if let Event::Messages {
            chat,
            messages,
            keep_states,
            ..
        } = &mut event
            && !messages.is_empty()
        {
            let archived_chat = self.canonical_str(chat);
            match self.archive.keep_states(&archived_chat, messages) {
                Ok(states) => *keep_states = states,
                Err(_) => log::warn!("could not read Keep in Chat state"),
            }
        }
        if let Some(uncommitted) = self.uncommitted().as_mut() {
            uncommitted.push(event);
            return;
        }
        let _ = self.events.send(event);
        self.waker.wake();
    }

    fn uncommitted(&self) -> std::sync::MutexGuard<'_, Option<Vec<Event>>> {
        self.uncommitted_events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Groups archive writes until the batch is finished.
    /// A row that fails is still skipped alone, as it is without a batch.
    fn begin_batch(&mut self) -> Batch<'_> {
        let mut uncommitted = self.uncommitted();
        if uncommitted.is_some() {
            drop(uncommitted);
            return Batch {
                worker: self,
                owned: false,
                state: None,
                archived_sends: None,
            };
        }
        if let Err(error) = self.archive.begin_batch() {
            log::warn!("could not begin an archive batch: {error}");
            drop(uncommitted);
            return Batch {
                worker: self,
                owned: false,
                state: None,
                archived_sends: None,
            };
        }
        *uncommitted = Some(Vec::new());
        drop(uncommitted);
        self.deferred_archived = Some(HashMap::new());
        let archived_sends = Some(self.archived_sends.clone());
        Batch {
            worker: self,
            owned: true,
            state: None,
            archived_sends,
        }
    }

    /// Syncs a chat setting to the phone without blocking the worker.
    fn tell_phone<F, Fut>(&self, chat: &str, call: F)
    where
        F: FnOnce(Arc<Client>, Jid) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Result<(), String>> + Send + 'static,
    {
        let (Some(client), Some(jid)) = (self.client.clone(), Self::jid_of(chat)) else {
            return;
        };
        tokio::spawn(async move {
            if call(client, jid).await.is_err() {
                log::warn!("could not synchronize a chat preference");
            }
        });
    }

    fn emit_chats(&mut self) {
        if self.deferred_snapshots.is_some() {
            self.full_chats_pending = true;
            return;
        }
        match self.archive.chats() {
            Ok(mut chats) => {
                // Early preference sync can create an empty privacy-id row.
                // Once mapped, its preferences live on the canonical chat, so
                // the mapped duplicate hides here. History sync also brings
                // chats with no messages at all; those stay visible, as on
                // the phone, and opening one asks the phone for its history.
                chats.retain(|chat| self.canonical_str(&chat.id) == chat.id);
                for chat in &mut chats {
                    self.polish_chat(chat);
                }
                log::info!("chat list holds {} chats", chats.len());
                self.emit(Event::Chats(chats));
            }
            Err(error) => log::warn!("could not list chats: {error}"),
        }
    }

    fn flush_snapshots(&mut self) {
        let full = std::mem::take(&mut self.full_chats_pending);
        let Some(pending) = self.deferred_snapshots.take() else {
            if full {
                self.emit_chats();
            }
            return;
        };
        if full {
            self.emit_chats();
            if pending.statuses {
                self.emit_statuses();
            }
            return;
        }
        if pending.statuses {
            self.emit_statuses();
        }
        if pending.chats.len() >= 50 {
            log::info!("flushing {} deferred chat updates", pending.chats.len());
        }
        // A later message in this batch can join two previously distinct chats.
        let mut emitted = HashSet::new();
        for id in pending.chats {
            let canonical = self.canonical_str(&id);
            if !emitted.contains(&canonical) {
                self.emit_chat_snapshot(&canonical);
                emitted.insert(canonical);
            }
        }
    }

    fn emit_chat(&mut self, id: &str) {
        if let Some(deferred) = &mut self.deferred_snapshots {
            deferred.chats.insert(id.to_owned());
            return;
        }
        self.emit_chat_snapshot(&self.canonical_str(id));
    }

    fn emit_chat_snapshot(&self, id: &str) {
        if let Ok(Some(mut chat)) = self.archive.chat(id) {
            self.polish_chat(&mut chat);
            self.emit(Event::ChatUpdated(Box::new(chat)));
        }
    }

    fn polish_chat(&self, chat: &mut Chat) {
        if !chat.is_group()
            && chat.kind != ChatKind::Broadcast
            && (self.contact_name(&chat.id).is_some() || chat.id == self.me())
        {
            chat.name = self.chat_name(&chat.id, None);
        }
        if let Some(last) = chat.last.as_mut() {
            if !last.from_me
                && let Some(name) = self.contact_name(&last.sender)
            {
                last.sender_name = Some(name);
            }
            last.summary = self.preview_mentions(&last.summary);
        }
    }

    fn emit_message(&self, chat: &str, id: &str) {
        if let Some(message) = self.updated_message(chat, id) {
            self.emit(Event::MessageUpdated(Box::new(message)));
        }
    }

    fn updated_message(&self, chat: &str, id: &str) -> Option<Message> {
        let chat = &*self.canonical_str(chat);
        let mut message = self.archive.message(chat, id).ok().flatten()?;
        self.polish(&mut message);
        Some(message)
    }

    fn emit_messages(&self, messages: Vec<Message>) {
        if !messages.is_empty() {
            self.emit(Event::MessagesUpdated(messages));
        }
    }

    fn set_status(&mut self, status: LinkStatus) {
        if self.status != status {
            log::info!("link: {}", status.log_label());
            self.invalidate_list_changes();
            self.status = status.clone();
            self.recovery_status_changed();
            self.emit(Event::Link(status));
        }
    }

    fn set_syncing(&mut self, syncing: bool) {
        if self.syncing != syncing {
            self.syncing = syncing;
            self.emit(Event::Syncing(syncing));
        }
    }

    fn clear_history_sync_state(&mut self) {
        self.sync_deadline = None;
        self.set_syncing(false);
        self.older.pending_older.clear();
        self.older.older_warned.clear();
    }

    fn unlinked(&self) -> LinkStatus {
        LinkStatus::Unlinked {
            qr: self.qr.clone(),
            pair_code: self.pair_code.clone(),
            pairing_phone: self.pairing_phone.clone(),
        }
    }

    /// Canonical id used for our account.
    fn me(&self) -> String {
        self.identity
            .me_pn
            .clone()
            .or_else(|| self.identity.me_lid.clone())
            .unwrap_or_else(|| "me".to_owned())
    }

    fn is_me(&self, id: &str) -> bool {
        self.identity.me_pn.as_deref() == Some(id) || self.identity.me_lid.as_deref() == Some(id)
    }

    fn archive_matches_account(&self, pn: Option<&str>, lid: Option<&str>) -> bool {
        match (self.identity.me_pn.as_deref(), pn) {
            (Some(previous), Some(current)) => previous == current,
            _ => match (self.identity.me_lid.as_deref(), lid) {
                (Some(previous), Some(current)) => previous == current,
                _ => true,
            },
        }
    }

    fn load_state(&mut self) {
        if !matches!(self.archive.has_uncertain_archives(), Ok(false)) {
            self.emit(Event::Error(
                crate::backend::ARCHIVE_REMOTE_UNCERTAIN.into(),
            ));
        }
        self.identity.me_pn = self.archive.meta("me_pn").ok().flatten();
        self.identity.me_lid = self.archive.meta("me_lid").ok().flatten();
        self.identity.me_name = self.archive.meta("me_name").ok().flatten();
        self.identity.me_about = self.archive.meta("me_about").ok().flatten();
        if let Ok(lids) = self.archive.lids() {
            self.identity.lid_to_pn = lids.into_iter().collect();
            self.identity.pn_to_lid = self
                .identity
                .lid_to_pn
                .iter()
                .map(|(lid, pn)| (pn.clone(), lid.clone()))
                .collect();
        }
        if let Ok(contacts) = self.archive.contacts() {
            self.identity.contacts = contacts
                .into_iter()
                .map(|contact| (contact.id.clone(), contact))
                .collect();
        }
        self.emit(Event::Contacts(
            self.identity.contacts.values().cloned().collect(),
        ));
        if let Ok(saved) = self.archive.address_book() {
            self.identity.address_book = saved.into_iter().collect();
        }
        self.emit(Event::AddressBook(
            self.identity
                .address_book
                .iter()
                .map(|id| (self.canonical_str(id), true))
                .collect(),
        ));
        self.emit_status_privacy();
        self.emit_chats();
        self.emit_profile();
    }

    /// Refreshes stored quote ids and names with current mappings.
    fn polish(&self, message: &mut Message) {
        self.polish_poll(message);
        self.polish_hd(message);
        // Archived messages may predate the contact's current name.
        if !message.from_me
            && let Some(name) = self.contact_name(&message.sender)
        {
            message.sender_name = Some(name);
        }
        if message.sender_name.is_none() && crate::model::is_channel_id(&message.sender) {
            message.sender_name = self.channel_name(&message.sender);
        }
        if let Some(quoted) = message.quoted.as_mut() {
            let sender = self.canonical_str(&quoted.sender);
            if sender != quoted.sender || quoted.sender_name.is_none() {
                quoted.sender_name = self.name_for(&sender);
                quoted.sender = sender;
            } else if quoted.sender_name.as_deref() != Some("You")
                && let Some(name) = self.contact_name(&quoted.sender)
            {
                quoted.sender_name = Some(name);
            }
            quoted.summary = self.pn_tokens(&quoted.summary);
            for mention in &mut quoted.mentions {
                let original_name = self.whatsapp_name(mention);
                if let Some(phone) = self.identity.lid_to_pn.get(&mention.user) {
                    mention.user = phone.clone();
                }
                mention.id = self.canonical_str(&mention.id);
                mention.name = self
                    .whatsapp_name(mention)
                    .or(original_name)
                    .or_else(|| mention.name.take());
            }
            if quoted.mentions.is_empty() {
                quoted.mentions = self.mention_tokens(&quoted.summary);
                for mention in &mut quoted.mentions {
                    mention.name = self.whatsapp_name(mention);
                }
            }
        }
        for mention in &mut message.mentions {
            mention.id = self.canonical_str(&mention.id);
        }
        // Senders may omit the mention list; recover it from `@user` tokens,
        // as is done for quotes, so the names still show.
        if message.mentions.is_empty() {
            let text = match &message.content {
                Content::Text { text, .. } => Some(text.as_str()),
                Content::Image { caption, .. }
                | Content::Video { caption, .. }
                | Content::Document { caption, .. } => caption.as_deref(),
                _ => None,
            };
            if let Some(text) = text {
                // Only tokens that map to someone we know: a number typed
                // after `@` that is not a person stays plain text.
                message.mentions = self
                    .mention_tokens(text)
                    .into_iter()
                    .filter(|mention| {
                        self.identity.lid_to_pn.contains_key(&mention.user)
                            || self.contact_name(&mention.id).is_some()
                    })
                    .collect();
            }
        }
        for mention in &mut message.mentions {
            mention.name = self.whatsapp_name(mention);
        }
    }

    /// The name a mentioned person goes by on WhatsApp (their push name),
    /// looked up under every id they may have been seen with.
    fn whatsapp_name(&self, mention: &MentionRef) -> Option<String> {
        let known = self.identity.lid_to_pn.get(&mention.user);
        [
            Some(mention.id.clone()),
            Some(format!("{}@lid", mention.user)),
            known.map(|pn| format!("{pn}@s.whatsapp.net")),
        ]
        .into_iter()
        .flatten()
        .find_map(|id| {
            self.identity
                .contacts
                .get(&id)?
                .push_name
                .clone()
                .filter(|name| !name.is_empty())
        })
    }
}

// --- free helpers ----------------------------------------------------------

fn outgoing_forward(original: &wa::Message, expiration: Option<u32>) -> (wa::Message, Option<u32>) {
    let mut message = base_message(original).prepare_for_forward();
    if let Some(mut context) = context_of(&message).cloned() {
        // A forward belongs to the destination chat. The library retains the
        // source timer, including when the destination has no timer at all.
        context.expiration = None;
        context.ephemeral_setting_timestamp = None;
        context.ephemeral_shared_secret = None;
        message.set_context_info(context);
    }
    let expiration = apply_ephemeral_expiration(&mut message, expiration);
    (message, expiration)
}

fn apply_ephemeral_expiration(message: &mut wa::Message, expiration: Option<u32>) -> Option<u32> {
    let expiration = expiration.filter(|expiration| *expiration > 0)?;
    message
        .set_ephemeral_expiration(expiration)
        .then_some(expiration)
}

struct OutgoingSession {
    client: Arc<Client>,
    commands: mpsc::UnboundedSender<Command>,
    generation: u64,
    generation_shared: Arc<AtomicU64>,
}

async fn send_outgoing(
    session: OutgoingSession,
    chat: ChatId,
    jid: Jid,
    id: String,
    message: wa::Message,
    ephemeral_expiration: Option<u32>,
) -> bool {
    send_outgoing_with_kind(session, chat, jid, id, message, ephemeral_expiration, false).await
}

async fn send_outgoing_with_kind(
    session: OutgoingSession,
    chat: ChatId,
    jid: Jid,
    id: String,
    message: wa::Message,
    ephemeral_expiration: Option<u32>,
    contact: bool,
) -> bool {
    let OutgoingSession {
        client,
        commands,
        generation: session_generation,
        generation_shared: session_generation_shared,
    } = session;
    let session_is_current =
        || session_generation_shared.load(Ordering::Acquire) == session_generation;
    if !session_is_current() {
        return false;
    }
    let result = async {
        if !session_is_current() {
            return Err("The linked account changed before the message was sent".to_owned());
        }
        if jid.is_group() {
            // Uses whatsapp-rust's send cache; only a miss queries the server,
            // exactly as encryption would. No separate burst of metadata queries.
            let group = client
                .groups()
                .routing_info(&jid)
                .await
                .map_err(|error| error.to_string())?;
            let lids = group
                .participants
                .iter()
                .filter(|jid| jid.is_lid())
                .filter_map(|lid| {
                    group
                        .phone_jid_for_lid_user(lid.user_base())
                        .map(|pn| (lid.user_base().to_owned(), pn.user_base().to_owned()))
                })
                .collect();
            let recipients = group
                .participants
                .iter()
                .map(Jid::to_non_ad_string)
                .collect();
            let (stored, mut saved) = mpsc::unbounded_channel();
            Completion { generation: session_generation, done: Done::GroupRecipients {
                    chat: chat.clone(),
                    id: id.clone(),
                    recipients,
                    lids,
                    stored,
                } }.send(&commands)
                .map_err(|_| "The application is shutting down".to_owned())?;
            if saved.recv().await != Some(true) {
                return Err("Could not save the group message recipients".to_owned());
            }
        }
        if !session_is_current() {
            return Err("The linked account changed before the message was sent".to_owned());
        }
        let message_id = whatsapp_rust::MessageId::new(&id).map_err(|error| error.to_string())?;
        let mut options = SendOptions::default().with_message_id(message_id);
        if let Some(expiration) = ephemeral_expiration {
            options = options.with_ephemeral_expiration(expiration);
        }
        let send = client.send(SendRequest::new(&jid, message).with_options(options));
        tokio::pin!(send);
        loop {
            tokio::select! {
                result = &mut send => {
                    result.map_err(|error| error.to_string())?;
                    break;
                }
                _ = tokio::time::sleep(Duration::from_millis(50)) => {
                    if !session_is_current() {
                        return Err("The linked account changed before the message was sent".to_owned());
                    }
                }
            }
        }
        Ok(())
    }
    .await;
    if !session_is_current() {
        return false;
    }
    let success = result.is_ok();
    let error = result.err().map(|_| sanitized_send_error().to_owned());
    let completion = if contact {
        Completion {
            generation: session_generation,
            done: Done::ContactSent { chat, id, error },
        }
    } else {
        Completion {
            generation: session_generation,
            done: Done::Sent { chat, id, error },
        }
    };
    let _ = completion.send(&commands);
    success
}

fn sanitized_send_error() -> &'static str {
    "Could not send message"
}

fn forwarded_row(
    mut source: Message,
    chat: ChatId,
    sender: String,
    id: String,
    timestamp: i64,
    mentions: Vec<MentionRef>,
    thumbnail: Option<Vec<u8>>,
) -> Message {
    source.id = id;
    source.chat = chat;
    source.sender = sender;
    source.sender_name = None;
    source.from_me = true;
    source.timestamp = timestamp;
    source.status = Delivery::Pending;
    source.delivered_at = None;
    source.read_at = None;
    source.quoted = None;
    source.reactions.clear();
    source.edited = false;
    source.mentions = mentions;
    source.forwarded = true;
    source.thumbnail = thumbnail;
    source
}

/// Fallback chat name from a phone number or bare id.
fn fallback_name(id: &str) -> String {
    match crate::model::phone_of(id) {
        Some(digits) => crate::util::phone(digits),
        None if ChatKind::from_id(id) == ChatKind::Group => "Group".to_owned(),
        None => id.split('@').next().unwrap_or(id).to_owned(),
    }
}

/// Normalizes WhatsApp timestamps to seconds.
fn seconds(timestamp: i64) -> i64 {
    if timestamp > 100_000_000_000 {
        timestamp / 1000
    } else {
        timestamp.max(0)
    }
}

fn extension_for(mime: &str, file_name: Option<&str>) -> String {
    if let Some(extension) = file_name
        .and_then(|name| Path::new(name).extension())
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
        .filter(|extension| {
            (1..=8).contains(&extension.len())
                && extension
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        })
    {
        return extension;
    }
    let mime = mime.split(';').next().unwrap_or(mime).trim();
    match mime {
        "image/jpeg" => "jpg",
        "image/png" => "png",
        "image/webp" => "webp",
        "image/gif" => "gif",
        "video/mp4" => "mp4",
        "video/3gpp" => "3gp",
        "audio/ogg" => "ogg",
        "audio/mpeg" => "mp3",
        "audio/mp4" => "m4a",
        "audio/aac" => "aac",
        "audio/wav" => "wav",
        "application/pdf" => "pdf",
        "text/plain" => "txt",
        _ => mime.rsplit('/').next().unwrap_or("bin"),
    }
    .chars()
    .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
    .take(16)
    .collect::<String>()
}

fn media(
    mime: Option<&String>,
    size: Option<u64>,
    width: Option<u32>,
    height: Option<u32>,
) -> Media {
    Media {
        mime: mime.cloned().unwrap_or_default(),
        size: size.unwrap_or(0),
        width,
        height,
        path: None,
        state: Default::default(),
        view_once: false,
    }
}

fn non_empty(text: &Option<String>) -> Option<String> {
    text.clone().filter(|text| !text.trim().is_empty())
}

/// Builds a text body with optional quote and mention context.
fn outgoing_text(
    text: String,
    mut context: Option<wa::ContextInfo>,
    mentions: &[String],
) -> wa::Message {
    if !mentions.is_empty() {
        context.get_or_insert_default().mentioned_jid = mentions.to_vec();
    }
    match context {
        Some(context) => wa::Message::text_with_context(text, context),
        None => wa::Message::text(text),
    }
}

/// Wire message for text that links a page, with the title and description the
/// recipient sees under it.
fn with_link_preview(
    message: wa::Message,
    text: &str,
    preview: crate::model::LinkPreview,
    thumbnail: Option<Vec<u8>>,
    expiration: Option<u32>,
) -> wa::Message {
    use whatsapp_rust::prelude::MessageField;
    let context = message
        .extended_text_message
        .as_option()
        .and_then(|extended| extended.context_info.as_option().cloned());
    let mut wire = from_default!(wa::Message {
        extended_text_message: MessageField::some(from_default!(
            wa::message::ExtendedTextMessage {
                text: Some(text.to_owned()),
                matched_text: Some(preview.url),
                title: preview.title,
                description: preview.description,
                jpeg_thumbnail: thumbnail,
                context_info: context.map_or_else(MessageField::none, MessageField::some),
            }
        )),
    });
    apply_ephemeral_expiration(&mut wire, expiration);
    wire
}

/// Wire message answering a quick-reply button.
fn buttons_response(button_id: &str, label: &str, context: Option<wa::ContextInfo>) -> wa::Message {
    use wa::message::buttons_response_message::Response;
    use whatsapp_rust::prelude::MessageField;
    from_default!(wa::Message {
        buttons_response_message: MessageField::some(from_default!(
            wa::message::ButtonsResponseMessage {
                selected_button_id: Some(button_id.to_owned()),
                context_info: context.map_or_else(MessageField::none, MessageField::some),
                r#type: Some(wa::message::buttons_response_message::Type::DISPLAY_TEXT),
                response: Some(Response::SelectedDisplayText(label.to_owned())),
            }
        )),
    })
}

/// Wire message answering a list row.
fn list_response(
    row_id: &str,
    title: &str,
    description: Option<String>,
    context: Option<wa::ContextInfo>,
) -> wa::Message {
    use whatsapp_rust::prelude::MessageField;
    from_default!(wa::Message {
        list_response_message: MessageField::some(from_default!(
            wa::message::ListResponseMessage {
                title: Some(title.to_owned()),
                list_type: Some(wa::message::list_response_message::ListType::SINGLE_SELECT),
                single_select_reply: MessageField::some(from_default!(
                    wa::message::list_response_message::SingleSelectReply {
                        selected_row_id: Some(row_id.to_owned()),
                    }
                ),),
                context_info: context.map_or_else(MessageField::none, MessageField::some),
                description,
            }
        )),
    })
}

fn response_choice_id(base: &wa::Message) -> Option<String> {
    base.buttons_response_message
        .as_option()
        .and_then(|response| response.selected_button_id.clone())
        .or_else(|| {
            base.list_response_message
                .as_option()
                .and_then(|response| response.single_select_reply.as_option())
                .and_then(|reply| reply.selected_row_id.clone())
        })
}

fn answer_choice_id(archive: &Archive, chat: &str, id: &str) -> Option<String> {
    let raw = archive.raw(chat, id).ok().flatten()?;
    let message = wa::Message::decode_from_slice(&raw).ok()?;
    response_choice_id(message.get_base_message())
}

fn full_choice(base: &wa::Message, id: &str) -> Option<(String, Option<String>)> {
    if let Some(buttons) = base.buttons_message.as_option() {
        return buttons
            .buttons
            .iter()
            .find(|button| button.button_id.as_deref() == Some(id))
            .and_then(|button| button.button_text.as_option()?.display_text.clone())
            .map(|label| (label, None));
    }
    base.list_message
        .as_option()?
        .sections
        .iter()
        .flat_map(|section| &section.rows)
        .find(|row| row.row_id.as_deref() == Some(id))
        .and_then(|row| Some((row.title.clone()?, row.description.clone())))
}

/// Extracts quote and mention context from a message.
fn context_of(base: &wa::Message) -> Option<&wa::ContextInfo> {
    if let Some(text) = base.extended_text_message.as_option() {
        return text.context_info.as_option();
    }
    if let Some(image) = base.image_message.as_option() {
        return image.context_info.as_option();
    }
    if let Some(video) = base
        .video_message
        .as_option()
        .or(base.ptv_message.as_option())
    {
        return video.context_info.as_option();
    }
    if let Some(audio) = base.audio_message.as_option() {
        return audio.context_info.as_option();
    }
    if let Some(document) = base.document_message.as_option() {
        return document.context_info.as_option();
    }
    if let Some(sticker) = base.sticker_message.as_option() {
        return sticker.context_info.as_option();
    }
    if let Some(location) = base.location_message.as_option() {
        return location.context_info.as_option();
    }
    if let Some(location) = base.live_location_message.as_option() {
        return location.context_info.as_option();
    }
    if let Some(contact) = base.contact_message.as_option() {
        return contact.context_info.as_option();
    }
    if let Some(contacts) = base.contacts_array_message.as_option() {
        return contacts.context_info.as_option();
    }
    if let Some(poll) = base
        .poll_creation_message
        .as_option()
        .or(base.poll_creation_message_v2.as_option())
        .or(base.poll_creation_message_v3.as_option())
    {
        return poll.context_info.as_option();
    }
    if let Some(buttons) = base.buttons_message.as_option() {
        return buttons.context_info.as_option();
    }
    if let Some(list) = base.list_message.as_option() {
        return list.context_info.as_option();
    }
    if let Some(response) = base.buttons_response_message.as_option() {
        return response.context_info.as_option();
    }
    if let Some(response) = base.list_response_message.as_option() {
        return response.context_info.as_option();
    }
    None
}

/// Returns raw JIDs mentioned by a message.
fn mentioned_of(base: &wa::Message) -> Vec<String> {
    context_of(base)
        .map(|context| context.mentioned_jid.clone())
        .unwrap_or_default()
}

fn forwarded_of(base: &wa::Message) -> bool {
    context_of(base).is_some_and(|context| {
        context.is_forwarded.unwrap_or(false) || context.forwarding_score.unwrap_or(0) > 0
    })
}

fn first_link(text: &str) -> Option<String> {
    text.split_whitespace()
        .find(|token| token.starts_with("http://") || token.starts_with("https://"))
        .map(|url| url.trim_end_matches(['.', ',', ')', ']']).to_owned())
}

/// Extracts the attachment or link-preview thumbnail, dropping one that is
/// too large or not JPEG, PNG, or WebP.
fn thumbnail_of(base: &wa::Message) -> Option<Vec<u8>> {
    let bytes = if let Some(image) = base.image_message.as_option() {
        image.jpeg_thumbnail.clone()
    } else if let Some(video) = base
        .video_message
        .as_option()
        .or(base.ptv_message.as_option())
    {
        video.jpeg_thumbnail.clone()
    } else if let Some(document) = base.document_message.as_option() {
        document.jpeg_thumbnail.clone()
    } else if let Some(text) = base.extended_text_message.as_option() {
        text.jpeg_thumbnail.clone()
    } else if let Some(location) = base.location_message.as_option() {
        location.jpeg_thumbnail.clone()
    } else if let Some(live) = base.live_location_message.as_option() {
        live.jpeg_thumbnail.clone()
    } else {
        None
    };
    bytes.filter(|bytes| crate::native_media::is_inline_thumbnail(bytes))
}

/// Displayed emoji for a reaction: `text`, else `groupingKey` when text is empty.
fn reaction_emoji(text: Option<&str>, grouping_key: Option<&str>) -> Option<String> {
    [text, grouping_key]
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|emoji| !emoji.is_empty())
        .map(str::to_owned)
}

fn message_secret_from_raw(raw: &[u8]) -> Option<Vec<u8>> {
    let message = wa::Message::decode_from_slice(raw).ok()?;
    let base = message.get_base_message();
    message
        .message_context_info
        .as_option()
        .or(base.message_context_info.as_option())
        .and_then(|context| context.message_secret.clone())
        .filter(|secret| secret.len() == 32)
}

fn ensure_message_secret(raw: Vec<u8>, secret: Option<&[u8]>) -> Vec<u8> {
    let Some(secret) = secret.filter(|secret| secret.len() == 32) else {
        return raw;
    };
    if message_secret_from_raw(&raw).is_some() {
        return raw;
    }
    let Ok(mut message) = wa::Message::decode_from_slice(&raw) else {
        return raw;
    };
    let mut context = message
        .message_context_info
        .into_option()
        .unwrap_or_default();
    context.message_secret = Some(secret.to_vec());
    message.message_context_info = MessageField::some(context);
    message.encode_to_vec()
}

#[cfg(test)]
mod tests;
