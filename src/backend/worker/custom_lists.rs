use super::*;
use crate::model::CustomChatList;
use whatsapp_rust::wacore::types::labels::ChatLabelsView;

#[derive(Default)]
pub(super) struct CustomLists {
    pub(super) client: Option<Arc<Client>>,
    stored: Option<Vec<StoredList>>,
    ticks_since_read: u32,
}

/// Worker ticks between local rereads: 30 seconds at the five second tick.
const REREAD_EVERY_TICKS: u32 = 6;

#[derive(Clone, PartialEq, Eq)]
struct StoredList {
    id: String,
    name: Option<String>,
    chats: Vec<String>,
}

impl Worker {
    /// Reads the SDK's persisted projection; returns whether it was a
    /// verified, complete baseline.
    pub(super) async fn refresh_custom_lists(&mut self) -> bool {
        let Some(client) = self.custom_lists.client.clone() else {
            return false;
        };
        if !self.custom_list_account_proven(&client) {
            return false;
        }
        match client.labels().view().await {
            Ok(view) => self.apply_custom_list_view(view),
            Err(_) => {
                log::warn!("could not read the persisted custom lists");
                false
            }
        }
    }

    /// The persisted projection belongs to the device store, which can hold
    /// another account than the archive. It is read only once the store's own
    /// identity matches the archive's on a field both sides know.
    fn custom_list_account_proven(&self, client: &Client) -> bool {
        let mut matched = false;
        for (archived, device) in [
            (self.identity.me_pn.as_deref(), client.pn()),
            (self.identity.me_lid.as_deref(), client.lid()),
        ] {
            if let (Some(archived), Some(device)) = (archived, device) {
                if archived != device.to_non_ad_string() {
                    return false;
                }
                matched = true;
            }
        }
        matched
    }

    /// The SDK signals no commit that leaves the labels without a mutation,
    /// such as a snapshot that removes every list. A connected, validated
    /// session therefore rereads the local projection every few ticks. It
    /// never asks the server for anything.
    pub(super) async fn reread_custom_lists_on_tick(&mut self) {
        if self.custom_lists.client.is_none() || !matches!(self.status, LinkStatus::Connected) {
            self.custom_lists.ticks_since_read = 0;
            return;
        }
        self.custom_lists.ticks_since_read += 1;
        if self.custom_lists.ticks_since_read < REREAD_EVERY_TICKS {
            return;
        }
        self.custom_lists.ticks_since_read = 0;
        self.refresh_custom_lists().await;
    }

    fn apply_custom_list_view(&mut self, view: ChatLabelsView) -> bool {
        if !view.is_synced() {
            return false;
        }
        let lists = view
            .labels
            .iter()
            .map(|label| StoredList {
                id: label.id.clone(),
                name: Some(label.name.clone()).filter(|name| !name.is_empty()),
                chats: view
                    .chats_for_label(&label.id)
                    .map(|jid| jid.to_non_ad_string())
                    .collect(),
            })
            .collect();
        if self.custom_lists.stored.as_ref() != Some(&lists) {
            self.custom_lists.stored = Some(lists);
            self.emit_custom_lists();
        }
        true
    }

    pub(super) fn refresh_custom_list_alias(&self, lid: &str) {
        if self.custom_lists.stored.as_ref().is_some_and(|lists| {
            lists.iter().flat_map(|list| &list.chats).any(|chat| {
                Self::jid_of(chat).is_some_and(|jid| jid.is_lid() && jid.user_base() == lid)
            })
        }) {
            self.emit_custom_lists();
        }
    }

    fn emit_custom_lists(&self) {
        self.emit(Event::CustomLists(self.custom_lists.stored.as_ref().map(
            |lists| {
                lists
                    .iter()
                    .map(|list| CustomChatList {
                        id: list.id.clone(),
                        name: list.name.clone(),
                        members: Arc::new(
                            list.chats.iter().map(|id| self.canonical_str(id)).collect(),
                        ),
                    })
                    .collect()
            },
        )));
    }

    pub(super) fn clear_custom_lists(&mut self) {
        let previous = std::mem::take(&mut self.custom_lists);
        if previous.stored.is_some() {
            self.emit_custom_lists();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_chat_list::ChatListProjection;
    use whatsapp_rust::{
        TokioRuntime,
        appstate_sync::AppStateProcessor,
        store::{AppStateSyncKey, AppSyncStore, DeviceStore, SqliteDatabase, SqliteStore},
        wacore::appstate::patch_decode::{PatchList, WAPatchName},
        wacore::types::labels::{
            ChatLabel, ChatLabelMembership, ChatLabelsSyncState, ChatLabelsView,
        },
    };

    const LIST: &str = "list";
    const MEMBER: &str = "15550000001@s.whatsapp.net";

    fn custom(id: &str, name: &str) -> ChatLabel {
        let mut label = ChatLabel::new(id, name);
        label.list_type = Some(5);
        label
    }

    fn view(
        state: ChatLabelsSyncState,
        labels: &[ChatLabel],
        members: &[(&str, &str)],
    ) -> ChatLabelsView {
        ChatLabelsView::new(
            state,
            labels.to_vec(),
            members
                .iter()
                .map(|(label, chat)| ChatLabelMembership::new(*label, chat.parse().unwrap()))
                .collect(),
        )
    }

    fn lists(events: &std::sync::mpsc::Receiver<Event>) -> Vec<Option<Vec<CustomChatList>>> {
        events
            .try_iter()
            .filter_map(|event| match event {
                Event::CustomLists(lists) => Some(lists),
                _ => None,
            })
            .collect()
    }

    fn list_record(index: &[u8], value: wa::SyncActionValue) -> wa::SyncdPlainTextRecord {
        let mut action = wa::SyncActionData::default();
        action.index = Some(index.to_vec());
        action.value = value.into();
        let mut record = wa::SyncdPlainTextRecord::default();
        record.key_id = Some(b"synthetic-key".to_vec());
        record.mac = Some(vec![42; 32]);
        record.value = action.into();
        record
    }

    fn list_recovery(
        version: u64,
        records: Vec<wa::SyncdPlainTextRecord>,
    ) -> wa::SyncdSnapshotRecovery {
        let mut snapshot_version = wa::SyncdVersion::default();
        snapshot_version.version = Some(version);
        let mut recovery = wa::SyncdSnapshotRecovery::default();
        recovery.collection_name = Some("regular".into());
        recovery.collection_lthash = Some(vec![0; 128]);
        recovery.version = snapshot_version.into();
        recovery.mutation_records = records;
        recovery
    }

    fn committed_list(members: &[&str]) -> wa::SyncdSnapshotRecovery {
        let mut label = wa::SyncActionValue::default();
        label.label_edit_action.get_or_insert_default().r#type =
            Some(wa::sync_action_value::label_edit_action::ListType::CUSTOM);
        label.label_edit_action.get_or_insert_default().name = Some("Saturday".into());
        let mut records = vec![list_record(br#"["label_edit","list"]"#, label)];
        for member in members {
            let mut value = wa::SyncActionValue::default();
            value
                .label_association_action
                .get_or_insert_default()
                .labeled = Some(true);
            records.push(list_record(
                format!(r#"["label_jid","list","{member}"]"#).as_bytes(),
                value,
            ));
        }
        list_recovery(1, records)
    }

    async fn provisioned_store(dir: &std::path::Path) -> SqliteStore {
        let db = SqliteDatabase::open(dir.join("session.db").to_str().unwrap(), Default::default())
            .await
            .unwrap();
        let store = db.provision_device(1).await.unwrap();
        store
            .set_sync_key(
                b"synthetic-key",
                AppStateSyncKey {
                    key_data: vec![17; 32],
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        store
    }

    async fn set_device_account(store: &SqliteStore, account: Option<&str>) {
        let mut device = store.load().await.unwrap().expect("provisioned device");
        device.pn = account.map(|account| account.parse().unwrap());
        store.save(&device).await.unwrap();
    }

    async fn offline_client(store: SqliteStore) -> Arc<Client> {
        Bot::builder()
            .with_backend(store)
            .with_transport_factory(super::super::transport::WebSocketTransportFactory::new())
            .build()
            .await
            .unwrap()
            .client()
    }

    fn label_event(label: &str) -> RuntimeEvent {
        let mut action = wa::sync_action_value::LabelEditAction::default();
        action.name = Some(label.into());
        RuntimeEvent::WhatsApp(Arc::new(wa_events::Event::LabelEditUpdate(
            wa_events::LabelEditUpdate::builder()
                .label_id(LIST.into())
                .timestamp(whatsapp_rust::wacore::time::now_utc())
                .action(Box::new(action))
                .from_full_sync(false)
                .build(),
        )))
    }

    const ARCHIVE_ACCOUNT: &str = "15550001111@s.whatsapp.net";
    const OTHER_ACCOUNT: &str = "15550002222@s.whatsapp.net";

    async fn offline_startup_catalog(
        device_account: Option<&str>,
    ) -> Vec<Option<Vec<CustomChatList>>> {
        let fixture = tempfile::tempdir().unwrap();
        let store = provisioned_store(fixture.path()).await;
        set_device_account(&store, device_account).await;
        let processor = AppStateProcessor::new(Arc::new(store.clone()), Arc::new(TokioRuntime));
        processor
            .apply_snapshot_recovery(committed_list(&[MEMBER]), "regular", &|| true)
            .await
            .unwrap();

        let client = offline_client(store).await;
        assert_eq!(
            client.pn().as_ref().map(Jid::to_non_ad_string).as_deref(),
            device_account
        );
        assert!(client.lid().is_none());
        assert!(client.labels().view().await.unwrap().is_synced());

        let (mut worker, events, _, _) = super::super::tests::worker();
        worker.dirs = AppDirs::under(fixture.path());
        worker.archive.set_meta("me_pn", ARCHIVE_ACCOUNT).unwrap();
        worker.load_state();
        worker.set_status(LinkStatus::Connecting);
        worker.client = Some(client.clone());
        worker.custom_lists.client = Some(client);
        worker.refresh_custom_lists().await;
        lists(&events)
    }

    #[tokio::test]
    async fn offline_startup_does_not_publish_another_accounts_synced_catalog() {
        let published = offline_startup_catalog(Some(OTHER_ACCOUNT)).await;
        assert!(
            published.iter().all(Option::is_none),
            "a synced SDK catalog for account B was published against archive A before Connected"
        );
    }

    #[tokio::test]
    async fn offline_startup_does_not_publish_a_synced_catalog_without_device_identity() {
        let published = offline_startup_catalog(None).await;
        assert!(
            published.iter().all(Option::is_none),
            "a synced SDK catalog was published without a persisted device identity"
        );
    }

    #[tokio::test]
    async fn offline_startup_publishes_a_synced_catalog_with_matching_persisted_identity() {
        let published = offline_startup_catalog(Some(ARCHIVE_ACCOUNT)).await;
        assert!(matches!(
            published.as_slice(),
            [Some(catalog)] if matches!(
                catalog.as_slice(),
                [list] if list.id == LIST
                    && list.name.as_deref() == Some("Saturday")
                    && list.members.len() == 1
                    && list.members.contains(MEMBER)
            )
        ));
    }

    #[tokio::test]
    async fn unknown_and_partial_label_state_is_never_shown_as_empty() {
        let (mut worker, events, _inbox, _) = super::super::tests::worker();
        worker.apply_custom_list_view(ChatLabelsView::uninitialized());
        worker.apply_custom_list_view(view(ChatLabelsSyncState::Partial { version: 3 }, &[], &[]));
        assert!(lists(&events).is_empty());
        assert!(worker.custom_lists.stored.is_none());

        worker.apply_custom_list_view(view(ChatLabelsSyncState::Synced { version: 0 }, &[], &[]));
        assert!(matches!(lists(&events).as_slice(), [Some(lists)] if lists.is_empty()));
    }

    #[tokio::test]
    async fn an_unsynced_view_keeps_the_last_confirmed_lists() {
        let (mut worker, events, _inbox, _) = super::super::tests::worker();
        let label = custom(LIST, "Saturday");
        worker.apply_custom_list_view(view(
            ChatLabelsSyncState::Synced { version: 4 },
            std::slice::from_ref(&label),
            &[(LIST, MEMBER)],
        ));
        assert_eq!(lists(&events).len(), 1);

        for state in [
            ChatLabelsSyncState::Uninitialized,
            ChatLabelsSyncState::Partial { version: 5 },
        ] {
            worker.apply_custom_list_view(view(state, &[], &[]));
        }
        assert!(lists(&events).is_empty());
        assert_eq!(worker.custom_lists.stored.as_ref().map(Vec::len), Some(1));

        worker.apply_custom_list_view(view(
            ChatLabelsSyncState::Synced { version: 4 },
            std::slice::from_ref(&label),
            &[(LIST, MEMBER)],
        ));
        assert!(lists(&events).is_empty());
    }

    #[tokio::test]
    async fn list_members_follow_the_chat_identity_and_unnamed_lists_stay_unnamed() {
        let (mut worker, events, _inbox, _) = super::super::tests::worker();
        worker.learn_lid("101", "15550000001");
        worker.apply_custom_list_view(view(
            ChatLabelsSyncState::Synced { version: 2 },
            &[custom(LIST, "")],
            &[(LIST, "101@lid")],
        ));
        let lists = lists(&events).pop().flatten().unwrap();
        assert_eq!(lists[0].name, None);
        assert!(lists[0].members.contains(MEMBER));
    }

    #[tokio::test]
    async fn official_label_events_reread_the_committed_projection_and_filter_canonical_chats() {
        let fixture = tempfile::tempdir().unwrap();
        let store = provisioned_store(fixture.path()).await;
        set_device_account(&store, Some(ARCHIVE_ACCOUNT)).await;
        let processor = AppStateProcessor::new(Arc::new(store.clone()), Arc::new(TokioRuntime));
        let (mut worker, events, mut inbox, _) = super::super::tests::worker();
        let wa_sender = worker.wa_sender.clone();
        let mut tick = tokio::time::interval_at(
            tokio::time::Instant::now() + Duration::from_secs(60),
            Duration::from_secs(60),
        );
        worker.learn_lid("101", "15550000001");
        worker.custom_lists.client = Some(offline_client(store.clone()).await);
        assert!(!worker.refresh_custom_lists().await);
        assert!(lists(&events).is_empty());

        processor
            .process_patch_list(
                PatchList {
                    name: WAPatchName::Regular,
                    has_more_patches: false,
                    patches: Vec::new(),
                    snapshot: None,
                    snapshot_ref: None,
                    error: None,
                },
                true,
            )
            .await
            .unwrap();
        assert!(
            lists(&events).is_empty(),
            "a commit alone gives the worker no signal"
        );
        wa_sender.send(label_event("Saturday")).unwrap();
        assert!(worker.turn(&mut inbox, &mut tick).await);
        assert!(matches!(lists(&events).as_slice(), [Some(lists)] if lists.is_empty()));

        processor
            .apply_snapshot_recovery(committed_list(&["101@lid"]), "regular", &|| true)
            .await
            .unwrap();
        wa_sender.send(label_event("Saturday")).unwrap();
        assert!(worker.turn(&mut inbox, &mut tick).await);
        let catalog = lists(&events).pop().flatten().unwrap();

        let mut projection = ChatListProjection::default();
        projection.replace_snapshot([
            Chat::new(MEMBER.into(), "Member".into()),
            Chat::new("15550000002@s.whatsapp.net".into(), "Other".into()),
        ]);
        projection.set_list_members(Some(catalog[0].members.clone()));
        assert_eq!(
            projection
                .visible()
                .map(|chat| chat.id.as_str())
                .collect::<Vec<_>>(),
            [MEMBER]
        );

        processor
            .apply_snapshot_recovery(list_recovery(2, Vec::new()), "regular", &|| true)
            .await
            .unwrap();
        wa_sender
            .send(RuntimeEvent::WhatsApp(Arc::new(
                wa_events::Event::OfflineSyncCompleted(
                    wa_events::OfflineSyncCompleted::builder().count(0).build(),
                ),
            )))
            .unwrap();
        assert!(worker.turn(&mut inbox, &mut tick).await);
        assert!(matches!(lists(&events).as_slice(), [Some(lists)] if lists.is_empty()));
    }

    #[tokio::test]
    async fn connecting_without_a_baseline_leaves_the_catalog_unknown() {
        let mut fixture = Fixture::new(ARCHIVE_ACCOUNT, None).await;
        fixture
            .worker
            .wa_sender
            .send(RuntimeEvent::WhatsApp(Arc::new(
                wa_events::Event::Connected(wa_events::Connected::builder().build()),
            )))
            .unwrap();
        for _ in 0..8 {
            assert!(
                fixture
                    .worker
                    .turn(&mut fixture.inbox, &mut fixture.tick)
                    .await
            );
            if matches!(fixture.worker.status, LinkStatus::Connected) {
                break;
            }
        }
        assert!(matches!(fixture.worker.status, LinkStatus::Connected));
        assert!(fixture.published().is_empty());
        assert!(fixture.worker.custom_lists.stored.is_none());
    }

    #[tokio::test]
    async fn logout_forgets_the_catalog_and_the_client() {
        let fixture = tempfile::tempdir().unwrap();
        let store = provisioned_store(fixture.path()).await;
        let (mut worker, events, _inbox, _) = super::super::tests::worker();
        worker.custom_lists.client = Some(offline_client(store).await);
        worker.apply_custom_list_view(view(ChatLabelsSyncState::Synced { version: 1 }, &[], &[]));
        worker.clear_custom_lists();
        assert!(matches!(lists(&events).as_slice(), [Some(_), None]));
        assert!(worker.custom_lists.client.is_none());
        assert!(!worker.refresh_custom_lists().await);
        assert!(lists(&events).is_empty());
    }

    // The tests below drive `Worker::turn` with an injected interval, so each
    // turn is one worker tick and no wall-clock or SDK event decides the
    // outcome. They fix the contract of the bounded local reread: the
    // projection is reread from the local SQLite store on the worker's own
    // tick, so a tick count, never `Instant::now`, sets the cadence. The
    // reread covers the commits the SDK never signals, such as a snapshot
    // that removes every list.
    //
    // The two `silent_*` tests were the RED regressions. The others guard an
    // implementation that clears on an unsynced view, reads before the
    // account is validated or keeps reading after logout. No path asks the
    // server for a rebuild, so a tick can only read the local store.

    /// Upper bound, in worker ticks, for the reread to notice a commit. At the
    /// production five second tick it is one minute.
    const REREAD_TICKS: usize = 12;

    struct Fixture {
        dir: tempfile::TempDir,
        processor: AppStateProcessor,
        client: Arc<Client>,
        worker: Worker,
        events: std::sync::mpsc::Receiver<Event>,
        inbox: mpsc::UnboundedReceiver<Command>,
        tick: tokio::time::Interval,
    }

    impl Fixture {
        async fn new(device_account: &str, baseline: Option<&[&str]>) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let store = provisioned_store(dir.path()).await;
            set_device_account(&store, Some(device_account)).await;
            let processor = AppStateProcessor::new(Arc::new(store.clone()), Arc::new(TokioRuntime));
            if let Some(members) = baseline {
                processor
                    .apply_snapshot_recovery(committed_list(members), "regular", &|| true)
                    .await
                    .unwrap();
            }
            let client = offline_client(store).await;
            let (mut worker, events, inbox, _) = super::super::tests::worker();
            worker.dirs = AppDirs::under(&dir.path().join("app"));
            worker.dirs.ensure().unwrap();
            worker.offline_fixture = true;
            worker.archive.set_meta("me_pn", ARCHIVE_ACCOUNT).unwrap();
            worker.load_state();
            let mut fixture = Self {
                dir,
                processor,
                client,
                worker,
                events,
                inbox,
                tick: tokio::time::interval_at(
                    tokio::time::Instant::now() + Duration::from_millis(1),
                    Duration::from_millis(1),
                ),
            };
            fixture.start_bot_like_the_worker();
            fixture
        }

        /// What `start_bot` leaves behind: a client, no identity check yet.
        fn start_bot_like_the_worker(&mut self) {
            self.worker.client = Some(self.client.clone());
            self.worker.custom_lists.client = Some(self.client.clone());
            self.worker.set_status(LinkStatus::Connecting);
        }

        async fn turns(&mut self, count: usize) {
            for _ in 0..count {
                assert!(self.worker.turn(&mut self.inbox, &mut self.tick).await);
            }
        }

        /// Delivers `Connected` and waits until the worker has judged it.
        async fn connect(&mut self) {
            self.worker
                .wa_sender
                .send(RuntimeEvent::WhatsApp(Arc::new(
                    wa_events::Event::Connected(wa_events::Connected::builder().build()),
                )))
                .unwrap();
            for _ in 0..8 {
                assert!(self.worker.turn(&mut self.inbox, &mut self.tick).await);
                if !matches!(self.worker.status, LinkStatus::Connecting) {
                    break;
                }
            }
        }

        fn published(&self) -> Vec<Option<Vec<CustomChatList>>> {
            lists(&self.events)
        }

        /// Rewrites the SDK's label state behind its back, as a half-synced
        /// store looks on disk. Never touches message or contact data.
        fn rewrite_label_state(&self, assignment: &str) {
            let connection =
                rusqlite::Connection::open(self.dir.path().join("session.db")).unwrap();
            connection.busy_timeout(Duration::from_secs(5)).unwrap();
            let changed = connection
                .execute(
                    &format!("UPDATE app_state_versions SET {assignment} WHERE name = 'regular'"),
                    [],
                )
                .unwrap();
            assert_eq!(changed, 1);
        }

        async fn commit_empty_snapshot(&self, version: u64) {
            self.processor
                .apply_snapshot_recovery(list_recovery(version, Vec::new()), "regular", &|| true)
                .await
                .unwrap();
            let view = self.client.labels().view().await.unwrap();
            assert!(view.is_synced() && view.labels.is_empty());
        }
    }

    fn is_empty_catalog(published: &[Option<Vec<CustomChatList>>]) -> bool {
        matches!(published, [Some(catalog)] if catalog.is_empty())
    }

    #[tokio::test]
    async fn silent_empty_synced_commit_replaces_the_catalog_on_the_tick_without_an_sdk_event() {
        let mut fixture = Fixture::new(ARCHIVE_ACCOUNT, Some(&[MEMBER])).await;
        fixture.connect().await;
        assert!(matches!(
            fixture.published().as_slice(),
            [Some(catalog)] if catalog.len() == 1
        ));
        assert!(matches!(fixture.worker.status, LinkStatus::Connected));

        fixture.commit_empty_snapshot(2).await;
        assert!(
            fixture.published().is_empty(),
            "a commit alone gives the worker no signal"
        );
        fixture.turns(REREAD_TICKS).await;
        let published = fixture.published();
        assert!(
            is_empty_catalog(&published),
            "the tick did not converge on the confirmed empty catalogue within {REREAD_TICKS} ticks"
        );
    }

    #[tokio::test]
    async fn silent_first_empty_synced_commit_replaces_the_unknown_catalog_on_the_tick() {
        let mut fixture = Fixture::new(ARCHIVE_ACCOUNT, None).await;
        fixture.connect().await;
        assert!(matches!(fixture.worker.status, LinkStatus::Connected));
        assert!(fixture.published().is_empty());

        fixture.commit_empty_snapshot(1).await;
        fixture.turns(REREAD_TICKS).await;
        let published = fixture.published();
        assert!(
            is_empty_catalog(&published),
            "the unknown catalogue stayed unknown after a synced empty commit"
        );
    }

    #[tokio::test]
    async fn partial_label_state_keeps_the_catalog_across_ticks() {
        let mut fixture = Fixture::new(ARCHIVE_ACCOUNT, Some(&[MEMBER])).await;
        fixture.connect().await;
        assert!(!fixture.published().is_empty());

        fixture.rewrite_label_state("label_flags = label_flags & ~1");
        let view = fixture.client.labels().view().await.unwrap();
        assert!(matches!(
            view.sync_state,
            ChatLabelsSyncState::Partial { .. }
        ));
        fixture.turns(3 * REREAD_TICKS).await;
        assert!(
            fixture.published().is_empty(),
            "a partial projection neither clears the catalogue nor shows it as empty"
        );
        assert!(fixture.worker.custom_lists.stored.is_some());
    }

    #[tokio::test]
    async fn uninitialized_label_state_keeps_the_catalog_across_ticks() {
        let mut fixture = Fixture::new(ARCHIVE_ACCOUNT, Some(&[MEMBER])).await;
        fixture.connect().await;
        assert!(!fixture.published().is_empty());

        fixture.rewrite_label_state("label_flags = NULL, label_version = NULL");
        let view = fixture.client.labels().view().await.unwrap();
        assert!(matches!(
            view.sync_state,
            ChatLabelsSyncState::Uninitialized
        ));
        fixture.turns(3 * REREAD_TICKS).await;
        assert!(
            fixture.published().is_empty(),
            "an uninitialized projection neither clears the catalogue nor shows it as empty"
        );
        assert!(fixture.worker.custom_lists.stored.is_some());
    }

    #[tokio::test]
    async fn ticks_do_not_read_the_projection_before_the_account_is_validated() {
        let mut fixture = Fixture::new(ARCHIVE_ACCOUNT, Some(&[MEMBER])).await;
        assert!(matches!(fixture.worker.status, LinkStatus::Connecting));
        fixture.turns(3 * REREAD_TICKS).await;
        assert!(
            fixture.published().is_empty(),
            "a synced catalogue was published before Connected validated the account"
        );

        fixture.commit_empty_snapshot(2).await;
        fixture.turns(3 * REREAD_TICKS).await;
        assert!(fixture.published().is_empty());
    }

    #[tokio::test]
    async fn ticks_stop_reading_after_logout_even_when_the_account_was_validated() {
        let mut fixture = Fixture::new(ARCHIVE_ACCOUNT, Some(&[MEMBER])).await;
        fixture.connect().await;
        assert!(matches!(fixture.worker.status, LinkStatus::Connected));
        fixture.published();

        fixture.worker.on_logged_out().await;
        assert!(matches!(fixture.published().as_slice(), [None]));

        fixture.start_bot_like_the_worker();
        fixture.commit_empty_snapshot(2).await;
        fixture.turns(3 * REREAD_TICKS).await;
        assert!(
            fixture.published().is_empty(),
            "a tick read the projection after logout, before the new session was validated"
        );
    }

    #[tokio::test]
    async fn ticks_stop_reading_when_connected_proves_another_account() {
        let mut fixture = Fixture::new(OTHER_ACCOUNT, Some(&[MEMBER])).await;
        fixture.connect().await;
        assert!(matches!(
            fixture.worker.status,
            LinkStatus::LoggedOut | LinkStatus::Failed(_)
        ));
        assert!(fixture.published().iter().all(Option::is_none));

        fixture.start_bot_like_the_worker();
        fixture.commit_empty_snapshot(2).await;
        fixture.turns(3 * REREAD_TICKS).await;
        assert!(
            fixture.published().is_empty(),
            "a tick published the catalogue of another account"
        );
    }

    #[tokio::test]
    async fn board03_blocked_command_rejects_an_eligible_request_without_mutating() {
        let mut fixture = Fixture::new(ARCHIVE_ACCOUNT, Some(&[MEMBER])).await;
        fixture.connect().await;
        assert!(matches!(fixture.worker.status, LinkStatus::Connected));
        let before = fixture.published();
        let catalogue = before.last().unwrap().as_ref().unwrap();
        let list = catalogue.iter().find(|list| list.id == LIST).unwrap();
        let chat = "15550000002@s.whatsapp.net";
        assert!(list.members.contains(MEMBER));
        assert!(!list.members.contains(chat));

        fixture
            .worker
            .handle_command(Command::AddChatToList {
                chat: chat.into(),
                list: LIST.into(),
            })
            .await;
        let events: Vec<_> = fixture.events.try_iter().collect();
        assert!(
            matches!(events.as_slice(), [Event::CustomListWriteUnavailable {
            chat: rejected_chat,
            list: rejected_list,
        }] if rejected_chat == chat && rejected_list == LIST)
        );

        fixture.turns(2 * REREAD_TICKS).await;
        assert!(fixture.published().is_empty());
        let projection = fixture.client.labels().view().await.unwrap();
        assert!(projection.is_synced());
        let members: Vec<_> = projection
            .chats_for_label(LIST)
            .map(|id| id.to_non_ad_string())
            .collect();
        assert_eq!(members, [MEMBER]);
    }
}
