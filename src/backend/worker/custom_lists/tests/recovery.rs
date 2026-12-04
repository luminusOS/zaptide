use super::*;
use crate::archive::{ListRecovery, RecoveryOutcome};
use crate::backend::ListRecoveryVerdict;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::Notify;
use whatsapp_rust::wacore::appstate::hash::HashState;
use whatsapp_rust::wacore::types::labels::LabelCommit;

const REGULAR: &str = "regular";
const STARTED_AFTER: Duration = Duration::from_secs(30);

struct RecoveryFixture {
    fixture: Fixture,
    store: SqliteStore,
    starts: Arc<AtomicUsize>,
    started: Arc<Notify>,
    release: Arc<Notify>,
    archive_path: PathBuf,
}

impl RecoveryFixture {
    async fn new(verdict: ListRecoveryVerdict) -> Self {
        let mut fixture = Fixture::new(ARCHIVE_ACCOUNT, None).await;
        let path = fixture.dir.path().join("session.db");
        let database = SqliteDatabase::open(path.to_str().unwrap(), Default::default())
            .await
            .unwrap();
        let store = database.store(1);
        store
            .set_version(
                REGULAR,
                HashState {
                    version: 41,
                    bootstrapped: true,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(
            fixture.client.labels().view().await.unwrap().sync_state,
            ChatLabelsSyncState::Uninitialized
        );

        let archive_path = fixture.dir.path().join("archive.db");
        fixture.worker.archive =
            Archive::open_encrypted_for_test(&archive_path, &[19; 32]).unwrap();
        fixture.worker.set_list_recovery_store(store.clone());
        let starts = Arc::new(AtomicUsize::new(0));
        let started = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        fixture.worker.custom_lists.recovery.rebuild = Some(Arc::new({
            let (store, starts, started, release, path) = (
                store.clone(),
                starts.clone(),
                started.clone(),
                release.clone(),
                archive_path.clone(),
            );
            move |_| {
                let (store, starts, started, release, path) = (
                    store.clone(),
                    starts.clone(),
                    started.clone(),
                    release.clone(),
                    path.clone(),
                );
                Box::pin(async move {
                    let attempt = starts.fetch_add(1, Ordering::SeqCst) + 1;
                    let record = Archive::open_encrypted_for_test(&path, &[19; 32])
                        .unwrap()
                        .list_recovery()
                        .unwrap();
                    let expected = if verdict == ListRecoveryVerdict::NotNeeded {
                        1
                    } else {
                        attempt
                    };
                    assert_eq!(record.attempts as usize, expected);
                    assert_eq!(record.outcome, RecoveryOutcome::Started);
                    if !matches!(
                        verdict,
                        ListRecoveryVerdict::NotConnected | ListRecoveryVerdict::NotNeeded
                    ) {
                        store.delete_version(REGULAR).await.unwrap();
                    }
                    started.notify_one();
                    release.notified().await;
                    if verdict == ListRecoveryVerdict::Complete {
                        AppStateProcessor::new(Arc::new(store), Arc::new(TokioRuntime))
                            .apply_snapshot_recovery(
                                catalog_recovery(42, &[&SATURDAY]),
                                REGULAR,
                                &|| true,
                            )
                            .await
                            .unwrap();
                    }
                    verdict
                })
            }
        }));
        fixture.worker.set_status(LinkStatus::Connected);
        fixture.worker.refresh_custom_lists().await;
        Self {
            fixture,
            store,
            starts,
            started,
            release,
            archive_path,
        }
    }

    fn count(&self) -> usize {
        self.starts.load(Ordering::SeqCst)
    }

    fn record(&self) -> ListRecovery {
        self.fixture.worker.archive.list_recovery().unwrap()
    }

    async fn tick(&mut self, by: Duration) {
        let worker = &mut self.fixture.worker;
        worker.custom_lists.recovery.clock.advance(by);
        worker.maintain_custom_lists().await;
    }

    async fn observe_again(&mut self) {
        self.fixture.worker.custom_lists.ticks_since_read = REREAD_EVERY_TICKS - 1;
        self.tick(STARTED_AFTER).await;
    }

    async fn start(&mut self) {
        self.observe_again().await;
        assert_eq!(
            self.record().outcome,
            RecoveryOutcome::Started,
            "an eligible pre-migration store did not start recovery"
        );
        tokio::time::timeout(Duration::from_secs(5), self.started.notified())
            .await
            .expect("the detached SDK task must start after the reservation");
    }

    async fn completion(&mut self) -> Command {
        self.release.notify_one();
        tokio::time::timeout(Duration::from_secs(5), self.fixture.inbox.recv())
            .await
            .unwrap()
            .unwrap()
    }

    async fn finish(&mut self) {
        let command = self.completion().await;
        self.fixture.worker.handle_command(command).await;
    }

    fn reconnect(&mut self) {
        self.fixture.worker.set_status(LinkStatus::Connecting);
        self.fixture.worker.set_status(LinkStatus::Connected);
    }
}

#[tokio::test]
async fn app_recovers_the_migrated_store_and_publishes_one_catalogue() {
    let mut r = RecoveryFixture::new(ListRecoveryVerdict::Complete).await;
    assert!(
        r.fixture
            .events
            .try_iter()
            .any(|e| matches!(e, Event::CustomListsUpdating(true)))
    );
    r.start().await;
    assert_eq!(r.record().attempts, 1);
    r.finish().await;
    assert_eq!(r.record(), ListRecovery::default());
    for _ in 0..100 {
        r.tick(Duration::from_secs(5)).await;
    }
    let events: Vec<_> = r.fixture.events.try_iter().collect();
    assert_eq!(events.iter().filter(|e| matches!(e, Event::CustomLists(Some(catalogue)) if catalogue.len() == 1 && catalogue[0].members.contains(MEMBER))).count(), 1);
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, Event::CustomListsUpdating(false)))
            .count(),
        1
    );
    assert_eq!(r.count(), 1);
}

#[tokio::test]
async fn a_failure_after_deleting_the_version_stays_unknown_and_throttles_after_restart() {
    let mut r = RecoveryFixture::new(ListRecoveryVerdict::Failed).await;
    r.start().await;
    r.finish().await;
    assert!(r.store.get_version(REGULAR).await.unwrap().is_none());
    assert_eq!(
        r.fixture.client.labels().view().await.unwrap().sync_state,
        ChatLabelsSyncState::Uninitialized
    );
    assert!(r.fixture.worker.custom_lists.stored.is_none());
    assert_eq!(r.record().outcome, RecoveryOutcome::Failed);
    assert!(
        r.fixture
            .events
            .try_iter()
            .any(|e| matches!(e, Event::CustomListsUpdating(false)))
    );
    for _ in 0..1_000 {
        r.tick(Duration::from_secs(5)).await;
    }
    assert_eq!(r.count(), 1);

    let (mut worker, events, inbox, _) = super::super::super::tests::worker();
    worker.archive = Archive::open_encrypted_for_test(&r.archive_path, &[19; 32]).unwrap();
    worker.custom_lists.client = Some(r.fixture.client.clone());
    worker.set_list_recovery_store(r.store.clone());
    worker.custom_lists.recovery.rebuild = r.fixture.worker.custom_lists.recovery.rebuild.clone();
    r.fixture.worker = worker;
    r.fixture.events = events;
    r.fixture.inbox = inbox;
    r.reconnect();
    r.fixture.worker.refresh_custom_lists().await;
    r.observe_again().await;
    assert_eq!(r.record().attempts, 1);
    r.tick(Duration::from_secs(6 * 60 * 60)).await;
    assert_eq!(r.record().attempts, 2);
    r.finish().await;
    assert_eq!(r.count(), 2);
}

#[tokio::test]
async fn the_ui_deadline_is_not_a_rebuild_deadline_even_across_reconnect() {
    let mut r = RecoveryFixture::new(ListRecoveryVerdict::Complete).await;
    r.start().await;
    r.tick(Duration::from_secs(120)).await;
    assert!(
        r.fixture
            .events
            .try_iter()
            .any(|e| matches!(e, Event::CustomListsUpdating(false)))
    );
    r.reconnect();
    r.observe_again().await;
    assert_eq!(r.count(), 1);
    r.finish().await;
    assert_eq!(r.count(), 1);
    assert!(matches!(r.fixture.published().as_slice(), [Some(lists)] if lists.len() == 1));
}

#[tokio::test]
async fn round2_reconnect_before_task_admission_does_not_send_on_the_new_connection() {
    let mut r = RecoveryFixture::new(ListRecoveryVerdict::Failed).await;
    r.observe_again().await;
    assert_eq!(r.record().outcome, RecoveryOutcome::Started);
    r.reconnect();
    r.finish().await;
    assert_eq!(
        r.count(),
        0,
        "the new connection never passed the stability gate"
    );
    assert_eq!(r.record(), ListRecovery::default());
    assert_eq!(
        r.store.get_version(REGULAR).await.unwrap().unwrap().version,
        41
    );
}

#[tokio::test]
async fn a_late_completion_cannot_write_to_the_new_account_or_client() {
    for change_generation in [false, true] {
        let mut r = RecoveryFixture::new(ListRecoveryVerdict::Complete).await;
        r.start().await;
        if change_generation {
            r.fixture.worker.session_generation += 1;
            r.fixture.worker.clear_custom_lists();
        }
        let next = Fixture::new(OTHER_ACCOUNT, None).await;
        r.fixture.worker.custom_lists.client = Some(next.client.clone());
        r.fixture.worker.identity.me_pn = Some(OTHER_ACCOUNT.into());
        r.fixture.worker.archive = Archive::in_memory().unwrap();
        r.finish().await;
        assert_eq!(r.record(), ListRecovery::default());
        assert!(r.fixture.published().is_empty());
    }
}

#[tokio::test]
async fn completion_generation_token_and_client_are_independent_fences() {
    let mut r = RecoveryFixture::new(ListRecoveryVerdict::Failed).await;
    r.start().await;
    let Command::Completed(Completion {
        generation,
        done: Done::ListRecoveryFinished { token, verdict },
    }) = r.completion().await
    else {
        panic!("expected the recovery completion");
    };
    for (generation, token) in [(generation + 1, token), (generation, token + 1)] {
        r.fixture
            .worker
            .handle_command(Command::Completed(Completion {
                generation,
                done: Done::ListRecoveryFinished { token, verdict },
            }))
            .await;
        assert_eq!(r.record().outcome, RecoveryOutcome::Started);
        assert!(r.fixture.worker.custom_lists.recovery.in_progress());
    }
    let same_account_client = offline_client(r.store.clone()).await;
    assert!(
        r.fixture
            .worker
            .custom_list_account_proven(&same_account_client)
    );
    assert!(!Arc::ptr_eq(&r.fixture.client, &same_account_client));
    r.fixture.worker.custom_lists.client = Some(same_account_client);
    r.fixture
        .worker
        .handle_command(Command::Completed(Completion {
            generation,
            done: Done::ListRecoveryFinished { token, verdict },
        }))
        .await;
    assert_eq!(
        r.record().outcome,
        RecoveryOutcome::Started,
        "a replacement client with the same identity cannot own the completion"
    );
    assert!(r.fixture.published().is_empty());
}

#[tokio::test]
async fn worker_shutdown_joins_without_cancelling_an_admitted_recovery() {
    let mut r = RecoveryFixture::new(ListRecoveryVerdict::Complete).await;
    r.start().await;
    r.fixture.worker.commands.send(Command::Shutdown).unwrap();
    while r
        .fixture
        .worker
        .turn(&mut r.fixture.inbox, &mut r.fixture.tick)
        .await
    {}

    let mut shutdown = std::pin::pin!(r.fixture.worker.finish_shutdown());
    std::future::poll_fn(|cx| {
        assert!(
            shutdown.as_mut().poll(cx).is_pending(),
            "shutdown returned while the snapshot was still in progress"
        );
        std::task::Poll::Ready(())
    })
    .await;
    r.release.notify_one();
    tokio::time::timeout(Duration::from_secs(5), shutdown)
        .await
        .unwrap();
    assert!(r.fixture.client.labels().view().await.unwrap().is_synced());
}

#[tokio::test]
async fn worker_shutdown_stops_waiting_for_an_unanswered_recovery() {
    let mut r = RecoveryFixture::new(ListRecoveryVerdict::Complete).await;
    r.fixture.worker.custom_lists.recovery.shutdown_join = Some(Duration::from_millis(100));
    r.start().await;
    r.fixture.worker.commands.send(Command::Shutdown).unwrap();
    while r
        .fixture
        .worker
        .turn(&mut r.fixture.inbox, &mut r.fixture.tick)
        .await
    {}

    tokio::time::timeout(Duration::from_secs(5), r.fixture.worker.finish_shutdown())
        .await
        .expect("shutdown must not wait for a recovery request that never answers");

    let command = r.completion().await;
    assert!(
        matches!(
            command,
            Command::Completed(Completion {
                done: Done::ListRecoveryFinished { .. },
                ..
            })
        ),
        "the abandoned request must keep running instead of being cancelled"
    );
}

#[tokio::test]
async fn worker_logout_stops_waiting_for_an_unanswered_recovery() {
    let mut r = RecoveryFixture::new(ListRecoveryVerdict::Complete).await;
    r.fixture.worker.custom_lists.recovery.shutdown_join = Some(Duration::from_millis(100));
    r.fixture.worker.dirs.state = r.fixture.dir.path().to_path_buf();
    r.start().await;
    let path = r.fixture.worker.dirs.session_db();
    assert!(path.exists());
    let event = wa_events::LoggedOut::builder()
        .on_connect(false)
        .reason(wa_events::ConnectFailureReason::LoggedOut)
        .build();
    tokio::time::timeout(
        Duration::from_secs(5),
        r.fixture
            .worker
            .handle_runtime_event(RuntimeEvent::WhatsApp(Arc::new(
                wa_events::Event::LoggedOut(Box::new(event)),
            ))),
    )
    .await
    .expect("logout must not wait for a recovery request that never answers");
    assert!(!path.exists());
    assert!(
        r.fixture
            .events
            .try_iter()
            .any(|e| matches!(e, Event::Link(LinkStatus::LoggedOut)))
    );
}

#[tokio::test]
async fn worker_logout_waits_before_erasing_the_device_store() {
    let mut r = RecoveryFixture::new(ListRecoveryVerdict::Complete).await;
    r.fixture.worker.dirs.state = r.fixture.dir.path().to_path_buf();
    r.start().await;
    let path = r.fixture.worker.dirs.session_db();
    assert!(path.exists());
    let event = wa_events::LoggedOut::builder()
        .on_connect(false)
        .reason(wa_events::ConnectFailureReason::LoggedOut)
        .build();
    let mut logout = std::pin::pin!(
        r.fixture
            .worker
            .handle_runtime_event(RuntimeEvent::WhatsApp(Arc::new(
                wa_events::Event::LoggedOut(Box::new(event))
            ),))
    );
    std::future::poll_fn(|cx| {
        assert!(
            logout.as_mut().poll(cx).is_pending(),
            "logout returned before the snapshot finished"
        );
        std::task::Poll::Ready(())
    })
    .await;
    assert!(
        path.exists(),
        "logout erased the store while it was still in use"
    );
    r.release.notify_one();
    tokio::time::timeout(Duration::from_secs(5), logout)
        .await
        .unwrap();
    assert!(!path.exists());
    assert!(
        r.fixture
            .events
            .try_iter()
            .any(|e| matches!(e, Event::Link(LinkStatus::LoggedOut)))
    );
}

#[tokio::test]
async fn lost_account_proof_still_quiets_replay_from_the_same_client() {
    let mut r = RecoveryFixture::new(ListRecoveryVerdict::Complete).await;
    r.start().await;
    r.fixture.worker.identity.me_pn = Some(OTHER_ACCOUNT.into());
    r.finish().await;
    assert_eq!(r.record().outcome, RecoveryOutcome::Started);
    assert!(r.fixture.published().is_empty());
    assert!(r.fixture.worker.drops_replayed_mutation(true));
    r.tick(Duration::from_secs(15)).await;
    assert!(!r.fixture.worker.drops_replayed_mutation(true));
    assert_eq!(r.record().outcome, RecoveryOutcome::Started);
    r.fixture.worker.identity.me_pn = Some(ARCHIVE_ACCOUNT.into());
    assert!(r.fixture.worker.refresh_custom_lists().await);
    assert!(r.fixture.worker.drops_replayed_mutation(true));
    r.tick(Duration::from_secs(15)).await;
    assert!(!r.fixture.worker.drops_replayed_mutation(true));
}

#[tokio::test]
async fn a_regular_sync_that_completes_between_reads_prevents_recovery() {
    let mut r = RecoveryFixture::new(ListRecoveryVerdict::Complete).await;
    r.fixture.commit_catalog(42, &[&SATURDAY]).await;
    r.observe_again().await;
    assert_eq!(r.record(), ListRecovery::default());
    assert_eq!(r.count(), 0);
    assert!(matches!(r.fixture.published().as_slice(), [Some(lists)] if lists.len() == 1));
}

#[tokio::test]
async fn an_uninitialized_projection_restarts_observation_when_regular_advances() {
    let mut r = RecoveryFixture::new(ListRecoveryVerdict::Failed).await;
    r.store
        .set_version(
            REGULAR,
            HashState {
                version: 42,
                bootstrapped: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(
        r.fixture.client.labels().view().await.unwrap().sync_state,
        ChatLabelsSyncState::Uninitialized
    );
    r.observe_again().await;
    assert_eq!(r.record(), ListRecovery::default());
    r.start().await;
    r.finish().await;
}

#[tokio::test]
async fn losing_account_proof_discards_the_observation() {
    let mut r = RecoveryFixture::new(ListRecoveryVerdict::Failed).await;
    r.fixture.worker.identity.me_pn = Some(OTHER_ACCOUNT.into());
    r.tick(Duration::from_secs(30)).await;
    r.fixture.worker.identity.me_pn = Some(ARCHIVE_ACCOUNT.into());
    r.observe_again().await;
    assert_eq!(r.record(), ListRecovery::default());
    r.start().await;
    r.finish().await;
}

#[tokio::test]
async fn a_pending_write_defers_recovery_and_a_running_rebuild_rejects_new_writes() {
    let mut r = RecoveryFixture::new(ListRecoveryVerdict::Complete).await;
    let (scoped_reads, _reads) = mpsc::channel(1);
    r.fixture
        .worker
        .custom_lists
        .pending
        .push(PendingListChange {
            request: 1,
            target: ListChangeTarget::Delete {
                confirmed_name: Some("Saturday".into()),
            },
            list: LIST.into(),
            list_name: Some("Saturday".into()),
            scoped_reads,
            continuation: None,
            batch_continuation: None,
            dispatch: None,
            session_cancel: None,
            initial_cancel: None,
        });
    r.observe_again().await;
    assert_eq!(r.record(), ListRecovery::default());
    r.fixture.worker.invalidate_list_changes();
    r.start().await;

    let fake = FakeWriter::accepting();
    r.fixture.worker.custom_lists.writer = Some(fake.sender());
    r.fixture.commit_catalog(42, &[&SATURDAY]).await;
    r.fixture
        .worker
        .handle_command(Command::DeleteList {
            list: LIST.into(),
            list_name: "Saturday".into(),
            confirmed_name: Some("Saturday".into()),
        })
        .await;
    assert!(r.fixture.events.try_iter().any(|event| matches!(
        event,
        Event::CustomListDeletion {
            outcome: ListChangeOutcome::Unavailable,
            ..
        }
    )));
    assert!(fake.deletions.lock().unwrap().is_empty());
    r.finish().await;
}

#[tokio::test]
async fn a_new_link_and_a_refused_snapshot_do_not_start_on_reconnect() {
    let mut paired = RecoveryFixture::new(ListRecoveryVerdict::Complete).await;
    paired.fixture.worker.mark_new_link_for_lists();
    paired.reconnect();
    paired.observe_again().await;
    paired.observe_again().await;
    assert_eq!(paired.record(), ListRecovery::default());

    let mut refused = RecoveryFixture::new(ListRecoveryVerdict::Refused).await;
    refused.start().await;
    refused.finish().await;
    assert_eq!(refused.record().outcome, RecoveryOutcome::Refused);
    refused.reconnect();
    refused.tick(Duration::from_secs(86_400)).await;
    refused.observe_again().await;
    refused.observe_again().await;
    assert_eq!(refused.record().attempts, 1);
}

#[tokio::test]
async fn a_disconnect_returned_by_the_sdk_spends_the_attempt_even_if_the_version_survives() {
    let mut r = RecoveryFixture::new(ListRecoveryVerdict::NotConnected).await;
    r.start().await;
    r.finish().await;
    assert_eq!(r.record().attempts, 1);
    assert_eq!(r.record().outcome, RecoveryOutcome::Failed);
    r.observe_again().await;
    assert_eq!(r.record().attempts, 1);
    assert_eq!(r.count(), 1);
}

#[tokio::test]
async fn a_projection_found_current_under_the_reservation_spends_nothing_and_retries_on_a_new_connection()
 {
    let mut r = RecoveryFixture::new(ListRecoveryVerdict::NotNeeded).await;
    r.start().await;
    r.finish().await;
    assert_eq!(r.count(), 1);
    assert_eq!(r.record(), ListRecovery::default());
    assert!(!r.fixture.worker.drops_replayed_mutation(true));
    assert_eq!(
        r.store.get_version(REGULAR).await.unwrap().unwrap().version,
        41
    );
    for _ in 0..20 {
        r.observe_again().await;
    }
    assert_eq!(r.count(), 1, "one start per connection");
    r.reconnect();
    r.fixture.worker.refresh_custom_lists().await;
    r.start().await;
    r.finish().await;
    assert_eq!(r.count(), 2);
    assert_eq!(r.record(), ListRecovery::default());
}

#[tokio::test]
async fn a_partial_projection_is_observed_and_never_spends_an_attempt() {
    let mut r = RecoveryFixture::new(ListRecoveryVerdict::NotNeeded).await;
    r.store
        .set_version_with_labels(
            REGULAR,
            HashState {
                version: 8,
                ..Default::default()
            },
            Some(LabelCommit {
                replace: true,
                ops: &[],
            }),
        )
        .await
        .unwrap();
    assert_eq!(
        r.fixture.client.labels().view().await.unwrap().sync_state,
        ChatLabelsSyncState::Partial { version: 8 }
    );
    for _ in 0..2 {
        r.observe_again().await;
    }
    assert_eq!(
        r.count(),
        0,
        "a partial projection must not request a snapshot"
    );
    for _ in 0..3 {
        r.observe_again().await;
    }
    assert_eq!(r.count(), 0);
    assert_eq!(r.record(), ListRecovery::default());
    assert_eq!(
        r.fixture.client.labels().view().await.unwrap().sync_state,
        ChatLabelsSyncState::Partial { version: 8 }
    );
}

#[tokio::test]
async fn a_retired_connection_spends_the_attempt_and_keeps_the_replay_window() {
    let mut r = RecoveryFixture::new(ListRecoveryVerdict::Stale).await;
    r.start().await;
    r.finish().await;
    assert_eq!(r.record().attempts, 1);
    assert_eq!(r.record().outcome, RecoveryOutcome::Failed);
    assert!(r.fixture.worker.drops_replayed_mutation(true));
    for _ in 0..20 {
        r.observe_again().await;
    }
    assert_eq!(r.count(), 1, "one start per connection");
    r.reconnect();
    r.fixture.worker.refresh_custom_lists().await;
    r.observe_again().await;
    assert_eq!(r.count(), 1);
    r.tick(Duration::from_secs(6 * 60 * 60)).await;
    assert_eq!(r.record().attempts, 2);
    tokio::time::timeout(Duration::from_secs(5), r.started.notified())
        .await
        .unwrap();
    r.finish().await;
    assert_eq!(r.count(), 2);
    assert_eq!(r.record().attempts, 2);
}

#[tokio::test]
async fn stale_attempts_survive_restart_stop_at_three_and_reset_after_a_verified_baseline() {
    let mut r = RecoveryFixture::new(ListRecoveryVerdict::Stale).await;
    r.start().await;
    r.finish().await;

    let (mut worker, events, inbox, _) = super::super::super::tests::worker();
    worker.archive = Archive::open_encrypted_for_test(&r.archive_path, &[19; 32]).unwrap();
    worker.custom_lists.client = Some(r.fixture.client.clone());
    worker.set_list_recovery_store(r.store.clone());
    worker.custom_lists.recovery.rebuild = r.fixture.worker.custom_lists.recovery.rebuild.clone();
    r.fixture.worker = worker;
    r.fixture.events = events;
    r.fixture.inbox = inbox;
    r.reconnect();
    r.fixture.worker.refresh_custom_lists().await;
    r.observe_again().await;
    assert_eq!(r.count(), 1);
    assert_eq!(r.record().attempts, 1);

    for (gap, attempt) in [(6 * 60 * 60, 2), (24 * 60 * 60, 3)] {
        r.tick(Duration::from_secs(gap)).await;
        tokio::time::timeout(Duration::from_secs(5), r.started.notified())
            .await
            .unwrap();
        assert_eq!(r.record().attempts, attempt);
        r.finish().await;
        r.reconnect();
        r.fixture.worker.refresh_custom_lists().await;
        r.observe_again().await;
    }
    r.tick(Duration::from_secs(7 * 24 * 60 * 60)).await;
    assert_eq!(r.count(), 3);
    assert_eq!(r.record().attempts, 3);

    r.fixture.commit_catalog(42, &[&SATURDAY]).await;
    r.fixture.worker.refresh_custom_lists().await;
    assert_eq!(r.record(), ListRecovery::default());
}

#[tokio::test]
async fn a_retryable_collection_spends_the_attempt_and_schedules_the_next_one() {
    let mut r = RecoveryFixture::new(ListRecoveryVerdict::Retryable).await;
    r.start().await;
    r.finish().await;
    let first = r.record();
    assert_eq!(
        (first.attempts, first.outcome),
        (1, RecoveryOutcome::Incomplete)
    );
    for _ in 0..20 {
        r.observe_again().await;
    }
    assert_eq!(r.count(), 1, "one start per connection");
    r.reconnect();
    r.observe_again().await;
    r.observe_again().await;
    assert_eq!(r.count(), 1, "the second attempt waits six hours");
    r.tick(Duration::from_secs(6 * 60 * 60)).await;
    assert_eq!(r.record().attempts, 2);
    r.finish().await;
    assert_eq!(r.count(), 2);
}

#[tokio::test]
async fn a_stale_completion_after_an_account_change_writes_nothing() {
    for verdict in [ListRecoveryVerdict::Stale, ListRecoveryVerdict::NotNeeded] {
        let mut r = RecoveryFixture::new(verdict).await;
        r.start().await;
        let next = Fixture::new(OTHER_ACCOUNT, None).await;
        r.fixture.worker.custom_lists.client = Some(next.client.clone());
        r.fixture.worker.identity.me_pn = Some(OTHER_ACCOUNT.into());
        r.fixture.worker.archive = Archive::in_memory().unwrap();
        r.finish().await;
        assert_eq!(r.record(), ListRecovery::default(), "{verdict:?}");
        assert!(r.fixture.published().is_empty(), "{verdict:?}");
    }
}

fn call_event(chat: &str, from_full_sync: bool) -> RuntimeEvent {
    let mut record = wa::CallLogRecord::default();
    record.call_result = Some(wa::call_log_record::CallResult::CONNECTED);
    record.start_time = Some(1_700_000_000);
    RuntimeEvent::WhatsApp(Arc::new(wa_events::Event::CallLogSync(
        wa_events::CallLogSync::builder()
            .call_creator_jid(chat.parse().unwrap())
            .call_id("synthetic-replay".into())
            .from_me(false)
            .timestamp(whatsapp_rust::time::now_utc())
            .record(Box::new(record))
            .from_full_sync(from_full_sync)
            .build(),
    )))
}

fn preference_event(from_full_sync: bool) -> RuntimeEvent {
    RuntimeEvent::WhatsApp(Arc::new(wa_events::Event::DisableLinkPreviewsUpdate(
        wa_events::DisableLinkPreviewsUpdate::builder()
            .previews_disabled(true)
            .timestamp(whatsapp_rust::time::now_utc())
            .action(Box::default())
            .from_full_sync(from_full_sync)
            .build(),
    )))
}

#[tokio::test]
async fn round3_sdk_not_connected_after_stand_down_keeps_the_attempt_and_protects_late_replay() {
    let mut r = RecoveryFixture::new(ListRecoveryVerdict::NotConnected).await;
    r.fixture.worker.client = None;
    r.fixture
        .worker
        .handle_command(Command::SetLinkPreviews(true))
        .await;
    r.fixture
        .worker
        .archive
        .ensure_chat(NEW_CHAT, "Deleted before recovery")
        .unwrap();
    r.fixture
        .worker
        .archive
        .delete_chat(NEW_CHAT, i64::MAX)
        .unwrap();
    r.start().await;
    r.store.delete_version(REGULAR).await.unwrap();
    r.finish().await;
    r.fixture.worker.set_status(LinkStatus::Connecting);
    r.tick(Duration::from_secs(120)).await;
    r.reconnect();
    r.fixture.events.try_iter().for_each(drop);
    r.fixture
        .worker
        .handle_runtime_event(call_event(NEW_CHAT, true))
        .await;
    r.fixture
        .worker
        .handle_runtime_event(preference_event(true))
        .await;
    let chat = r.fixture.worker.archive.chat(NEW_CHAT).unwrap();
    let preferences: Vec<_> = r
        .fixture
        .events
        .try_iter()
        .filter_map(|event| match event {
            Event::LinkPreviewsChanged(enabled) => Some(enabled),
            _ => None,
        })
        .collect();
    assert_eq!(
        (r.record().attempts, chat.map(|chat| chat.name), preferences),
        (1, None, vec![]),
        "an SDK-side disconnect can stand the version down even without a sent IQ"
    );
}

#[tokio::test]
async fn round3_synced_read_before_maintenance_renews_quiet_for_queued_events() {
    let mut r = RecoveryFixture::new(ListRecoveryVerdict::Failed).await;
    r.start().await;
    r.finish().await;
    r.fixture.worker.set_status(LinkStatus::Connecting);
    r.tick(Duration::from_secs(120)).await;
    r.reconnect();
    r.fixture.commit_catalog(42, &[&SATURDAY]).await;
    r.fixture
        .worker
        .archive
        .ensure_chat(NEW_CHAT, "Existing conversation")
        .unwrap();
    for event in [call_event(NEW_CHAT, true), preference_event(true)] {
        r.fixture.worker.wa_sender.send(event).unwrap();
    }
    assert!(r.fixture.worker.refresh_custom_lists().await);
    r.fixture.events.try_iter().for_each(drop);
    for _ in 0..2 {
        let event = r.fixture.worker.wa_events.try_recv().unwrap();
        r.fixture.worker.handle_runtime_event(event).await;
    }
    assert!(
        r.fixture.worker.archive.calls(1).unwrap().is_empty()
            && !r
                .fixture
                .events
                .try_iter()
                .any(|e| matches!(e, Event::LinkPreviewsChanged(false))),
        "the first verified read must reopen the quiet window for queued replay"
    );
    r.tick(Duration::from_secs(15)).await;
    r.fixture
        .worker
        .handle_runtime_event(call_event(NEW_CHAT, true))
        .await;
    assert_eq!(
        r.fixture.worker.archive.calls(1).unwrap()[0].id,
        "synthetic-replay",
        "a legitimate event is no longer quiet after the renewed window"
    );
}

#[tokio::test]
async fn round3_pending_recovery_does_not_discard_ordinary_full_sync() {
    let mut r = RecoveryFixture::new(ListRecoveryVerdict::Failed).await;
    r.start().await;
    r.finish().await;
    r.tick(Duration::from_secs(120)).await;
    r.fixture
        .worker
        .archive
        .ensure_chat(NEW_CHAT, "Existing conversation")
        .unwrap();
    r.fixture.events.try_iter().for_each(drop);
    r.fixture
        .worker
        .handle_runtime_event(call_event(NEW_CHAT, true))
        .await;
    r.fixture
        .worker
        .handle_runtime_event(preference_event(true))
        .await;
    let calls = r.fixture.worker.archive.calls(1).unwrap();
    assert_eq!(
        calls
            .first()
            .map(|call| (call.chat.as_str(), call.id.as_str())),
        Some((NEW_CHAT, "synthetic-replay"))
    );
    assert!(
        r.fixture
            .events
            .try_iter()
            .any(|event| matches!(event, Event::LinkPreviewsChanged(false)))
    );
}

#[tokio::test]
async fn round3_old_history_cannot_undo_local_state_outside_any_recovery_window() {
    let mut r = RecoveryFixture::new(ListRecoveryVerdict::Failed).await;
    r.fixture.worker.client = None;
    r.fixture
        .worker
        .handle_command(Command::SetLinkPreviews(true))
        .await;
    r.fixture
        .worker
        .archive
        .ensure_chat(NEW_CHAT, "Deleted conversation")
        .unwrap();
    r.fixture
        .worker
        .archive
        .delete_chat(NEW_CHAT, i64::MAX)
        .unwrap();
    r.fixture.worker.archive =
        Archive::open_encrypted_for_test(&r.archive_path, &[19; 32]).unwrap();
    r.fixture.events.try_iter().for_each(drop);
    r.fixture
        .worker
        .handle_runtime_event(call_event(NEW_CHAT, true))
        .await;
    r.fixture
        .worker
        .handle_runtime_event(preference_event(true))
        .await;
    let chat = r.fixture.worker.archive.chat(NEW_CHAT).unwrap();
    let preferences: Vec<_> = r
        .fixture
        .events
        .try_iter()
        .filter_map(|event| match event {
            Event::LinkPreviewsChanged(enabled) => Some(enabled),
            _ => None,
        })
        .collect();
    assert_eq!((chat.map(|chat| chat.name), preferences), (None, vec![]));
    r.fixture
        .worker
        .handle_runtime_event(preference_event(false))
        .await;
    assert!(
        r.fixture
            .events
            .try_iter()
            .any(|e| matches!(e, Event::LinkPreviewsChanged(false)))
    );
}

#[tokio::test]
async fn round3_snapshot_cannot_replace_a_preexisting_saved_preference() {
    let mut r = RecoveryFixture::new(ListRecoveryVerdict::Failed).await;
    let path = r.fixture.worker.dirs.account_settings_file();
    crate::account::AccountSettings {
        link_previews: true,
        ..Default::default()
    }
    .save(&path)
    .unwrap();
    r.fixture.events.try_iter().for_each(drop);
    r.fixture
        .worker
        .handle_runtime_event(preference_event(true))
        .await;
    assert!(
        !r.fixture
            .events
            .try_iter()
            .any(|event| matches!(event, Event::LinkPreviewsChanged(false))),
        "a snapshot cannot replace a preference saved before this process started"
    );
}

#[tokio::test]
async fn round3_retired_sdk_socket_is_rejected_before_worker_disconnect_arrives() {
    use whatsapp_rust::wacore::runtime::ShutdownNotifier;
    let mut r = RecoveryFixture::new(ListRecoveryVerdict::Failed).await;
    let original = ShutdownNotifier::default();
    r.fixture.worker.custom_lists.withdrawal = Some(original.subscribe());
    r.observe_again().await;
    assert_eq!(r.record().outcome, RecoveryOutcome::Started);
    original.notify();
    let replacement = ShutdownNotifier::default();
    r.fixture.worker.custom_lists.withdrawal = Some(replacement.subscribe());
    assert!(r.fixture.worker.status.is_connected());
    r.finish().await;
    assert_eq!(
        (
            r.count(),
            r.record(),
            r.store
                .get_version(REGULAR)
                .await
                .unwrap()
                .map(|v| v.version)
        ),
        (0, ListRecovery::default(), Some(41)),
        "the still-connected worker must not substitute the replacement socket guard"
    );
}

#[tokio::test]
async fn round2_failed_rebuild_replay_is_contained_on_a_later_reconnect() {
    let mut r = RecoveryFixture::new(ListRecoveryVerdict::Failed).await;
    let worker = &mut r.fixture.worker;
    worker.client = None;
    worker.handle_command(Command::SetLinkPreviews(true)).await;
    worker
        .archive
        .ensure_chat(NEW_CHAT, "Removed conversation")
        .unwrap();
    worker.archive.delete_chat(NEW_CHAT, i64::MAX).unwrap();
    r.start().await;
    r.finish().await;
    assert!(r.store.get_version(REGULAR).await.unwrap().is_none());
    r.fixture.worker.set_status(LinkStatus::Connecting);
    r.tick(Duration::from_secs(120)).await;
    r.reconnect();
    r.fixture.events.try_iter().for_each(drop);
    r.fixture
        .worker
        .handle_runtime_event(call_event(NEW_CHAT, true))
        .await;
    r.fixture
        .worker
        .handle_runtime_event(preference_event(true))
        .await;
    let deleted_chat = r.fixture.worker.archive.chat(NEW_CHAT).unwrap();
    let preference_changes: Vec<_> = r
        .fixture
        .events
        .try_iter()
        .filter_map(|event| match event {
            Event::LinkPreviewsChanged(enabled) => Some(enabled),
            _ => None,
        })
        .collect();
    assert_eq!(
        (
            deleted_chat.as_ref().map(|chat| chat.name.as_str()),
            preference_changes
        ),
        (None, vec![]),
        "resumed recovery must not recreate the deleted conversation or overwrite the local preference"
    );
    r.fixture.commit_catalog(42, &[&SATURDAY]).await;
    assert!(r.fixture.worker.refresh_custom_lists().await);
    r.tick(Duration::from_secs(15)).await;
    r.fixture
        .worker
        .handle_runtime_event(call_event(NEW_CHAT, true))
        .await;
    r.fixture
        .worker
        .handle_runtime_event(preference_event(true))
        .await;
    assert!(r.fixture.worker.archive.chat(NEW_CHAT).unwrap().is_none());
    assert!(
        !r.fixture
            .events
            .try_iter()
            .any(|e| matches!(e, Event::LinkPreviewsChanged(false)))
    );
}

#[tokio::test]
async fn round2_periodic_and_dirty_replay_deadlines_read_only_once() {
    let mut r = RecoveryFixture::new(ListRecoveryVerdict::Complete).await;
    r.start().await;
    r.finish().await;
    r.fixture
        .worker
        .handle_runtime_event(label_event("synthetic"))
        .await;
    let before = r.fixture.worker.custom_lists.refreshes;
    r.fixture.worker.custom_lists.ticks_since_read = REREAD_EVERY_TICKS - 1;
    r.tick(Duration::from_secs(15)).await;
    assert_eq!(
        r.fixture.worker.custom_lists.refreshes - before,
        1,
        "one local view per maintenance tick"
    );
}

#[tokio::test]
async fn snapshot_replay_does_not_restore_deleted_chats_or_overwrite_preferences() {
    let mut r = RecoveryFixture::new(ListRecoveryVerdict::Complete).await;
    let worker = &mut r.fixture.worker;
    worker.handle_runtime_event(call_event(MEMBER, false)).await;
    worker.archive.set_pinned(MEMBER, true).unwrap();
    worker.archive.set_archived(MEMBER, true).unwrap();
    worker.archive.set_muted(MEMBER, Some(0)).unwrap();
    worker
        .archive
        .ensure_chat(NEW_CHAT, "Synthetic deleted chat")
        .unwrap();
    worker.archive.delete_chat(NEW_CHAT, i64::MAX).unwrap();
    let before = worker.archive.list_recovery_archive_counts().unwrap();
    assert_eq!(before, [1, 1, 1, 1, 1, 1]);
    r.start().await;
    r.fixture.events.try_iter().for_each(drop);

    for running in [true, false] {
        if !running {
            r.finish().await;
            r.fixture.events.try_iter().for_each(drop);
        }
        let worker = &mut r.fixture.worker;
        worker
            .handle_runtime_event(call_event(NEW_CHAT, true))
            .await;
        worker.handle_runtime_event(preference_event(true)).await;
        assert!(worker.archive.chat(NEW_CHAT).unwrap().is_none());
        assert_eq!(
            worker.archive.list_recovery_archive_counts().unwrap(),
            before
        );
        assert!(
            r.fixture.events.try_recv().is_err(),
            "snapshot replay escaped"
        );
    }
    let worker = &mut r.fixture.worker;
    worker.handle_runtime_event(preference_event(false)).await;
    assert!(
        r.fixture
            .events
            .try_iter()
            .any(|e| matches!(e, Event::LinkPreviewsChanged(false)))
    );

    r.fixture.commit_empty_snapshot(43).await;
    for _ in 0..5 {
        r.fixture
            .worker
            .handle_runtime_event(label_event("synthetic"))
            .await;
    }
    assert!(r.fixture.published().is_empty());
    r.tick(Duration::from_secs(15)).await;
    assert!(is_empty_catalog(&r.fixture.published()));
    r.fixture
        .worker
        .handle_runtime_event(call_event(NEW_CHAT, true))
        .await;
    r.fixture
        .worker
        .handle_runtime_event(preference_event(true))
        .await;
    assert!(r.fixture.worker.archive.chat(NEW_CHAT).unwrap().is_none());
    assert!(
        r.fixture
            .events
            .try_iter()
            .any(|e| matches!(e, Event::LinkPreviewsChanged(false)))
    );
}
