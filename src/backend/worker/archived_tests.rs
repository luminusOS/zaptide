use super::*;

const CHAT: &str = "15550001001@s.whatsapp.net";
const ALIAS: &str = "900001@lid";

#[tokio::test]
async fn archive_send_failures_renew_uncertainty_and_survive_reopening() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("archive.db");
    let key = [72; 32];
    let (mut worker, _, _, _) = super::tests::worker();
    worker.archive = Archive::open_encrypted_for_test(&path, &key).unwrap();
    worker.archive.ensure_chat(CHAT, "Phone").unwrap();
    worker
        .handle_command(Command::SetArchived(CHAT.into(), true))
        .await;
    let first = worker.archive.archive_uncertainty(CHAT).unwrap().unwrap();
    let reopened = Archive::open_encrypted_for_test(&path, &key).unwrap();
    assert_eq!(
        reopened.archive_uncertainty(CHAT).unwrap().as_deref(),
        Some(first.as_str())
    );
    drop(reopened);
    assert!(
        worker
            .archive
            .acknowledge_archive_uncertainty(CHAT, &first)
            .unwrap()
    );
    worker
        .archived_sends
        .insert(CHAT.into(), active(true, None));
    worker
        .handle_command(Command::Completed(Completion {
            generation: worker.session_generation,
            done: Done::ArchivedFinished {
                chat: CHAT.into(),
                success: false,
            },
        }))
        .await;
    let second = worker.archive.archive_uncertainty(CHAT).unwrap().unwrap();
    assert_ne!(first, second);
    assert!(
        !worker
            .archive
            .acknowledge_archive_uncertainty(CHAT, &first)
            .unwrap()
    );
    drop(worker);
    let reopened = Archive::open_encrypted_for_test(&path, &key).unwrap();
    assert_eq!(reopened.archive_uncertainty(CHAT).unwrap(), Some(second));
    assert!(reopened.chat(CHAT).unwrap().unwrap().archived);
}

#[test]
fn uncertainty_acknowledgement_is_scoped_and_survives_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("one.db");
    let other_path = dir.path().join("two.db");
    let key = [61; 32];
    let first = Archive::open_encrypted_for_test(&path, &key).unwrap();
    let other = Archive::open_encrypted_for_test(&other_path, &key).unwrap();
    for archive in [&first, &other] {
        archive.ensure_chat(CHAT, "Phone").unwrap();
        archive.ensure_chat(ALIAS, "Alias").unwrap();
        archive
            .put_lid_with_archived("900001", "15550001001", true, true)
            .unwrap();
    }
    let token = first.archive_uncertainty(CHAT).unwrap().unwrap();
    assert!(!other.acknowledge_archive_uncertainty(CHAT, &token).unwrap());
    drop(first);
    let first = Archive::open_encrypted_for_test(&path, &key).unwrap();
    assert_eq!(
        first.archive_uncertainty(CHAT).unwrap().as_deref(),
        Some(token.as_str())
    );
    first
        .put_lid_with_archived("900001", "15550001001", false, true)
        .unwrap();
    assert!(!first.acknowledge_archive_uncertainty(CHAT, &token).unwrap());
    let latest = first.archive_uncertainty(CHAT).unwrap().unwrap();
    assert!(
        first
            .acknowledge_archive_uncertainty(CHAT, &latest)
            .unwrap()
    );
    assert!(first.archive_uncertainty(CHAT).unwrap().is_none());
    assert!(other.archive_uncertainty(CHAT).unwrap().is_some());
    drop(first);
    let first = Archive::open_encrypted_for_test(&path, &key).unwrap();
    assert!(first.archive_uncertainty(CHAT).unwrap().is_none());
    assert!(!first.chat(CHAT).unwrap().unwrap().archived);
}

#[tokio::test]
async fn uncertainty_acknowledgement_respects_privacy_and_stale_targets() {
    let (mut worker, _, _, _) = super::tests::worker();
    worker.archive.ensure_chat(CHAT, "Phone").unwrap();
    worker.archive.ensure_chat(ALIAS, "Alias").unwrap();
    worker
        .archive
        .put_lid_with_archived("900001", "15550001001", true, true)
        .unwrap();
    let token = worker.archive.archive_uncertainty(CHAT).unwrap().unwrap();
    worker.privacy.privacy_ready = false;
    worker
        .handle_command(Command::AcknowledgeArchiveUncertainty {
            chat: CHAT.into(),
            token: token.clone(),
        })
        .await;
    assert!(worker.archive.archive_uncertainty(CHAT).unwrap().is_some());
    worker.privacy.privacy_ready = true;
    archive_update(&mut worker, CHAT, false).await;
    assert_eq!(
        worker.archive.archive_uncertainty(CHAT).unwrap().as_deref(),
        Some(token.as_str())
    );
    assert!(!worker.archive.chat(CHAT).unwrap().unwrap().archived);
    worker.archive.set_locked(CHAT, true).unwrap();
    worker
        .handle_command(Command::AcknowledgeArchiveUncertainty {
            chat: CHAT.into(),
            token: token.clone(),
        })
        .await;
    assert!(worker.archive.archive_uncertainty(CHAT).unwrap().is_some());
    worker.archive.set_locked(CHAT, false).unwrap();
    worker
        .handle_command(Command::AcknowledgeArchiveUncertainty {
            chat: ALIAS.into(),
            token: token.clone(),
        })
        .await;
    assert!(worker.archive.archive_uncertainty(CHAT).unwrap().is_some());
    worker
        .handle_command(Command::AcknowledgeArchiveUncertainty {
            chat: CHAT.into(),
            token,
        })
        .await;
    assert!(worker.archive.archive_uncertainty(CHAT).unwrap().is_none());
    assert!(!worker.archive.chat(CHAT).unwrap().unwrap().archived);
}

#[tokio::test]
async fn early_archive_update_survives_history_snapshot() {
    for archived in [false, true] {
        let (mut worker, _, _, _) = super::tests::worker();
        archive_update(&mut worker, CHAT, archived).await;
        let mut snapshot = worker.archive.chat(CHAT).unwrap().unwrap();
        snapshot.archived = !archived;
        worker.archive.upsert_chat(&snapshot).unwrap();
        assert_eq!(
            worker.archive.chat(CHAT).unwrap().unwrap().archived,
            archived
        );
    }
}

#[tokio::test]
async fn early_archive_update_does_not_expose_chat_before_privacy_confirmation() {
    let (mut worker, events, _, _) = super::tests::worker();
    worker.privacy.privacy_ready = false;
    archive_update(&mut worker, CHAT, true).await;
    assert!(worker.archive.chat(CHAT).unwrap().unwrap().archived);
    assert!(
        !events
            .try_iter()
            .any(|event| matches!(event, Event::ChatUpdated(_) | Event::Chats(_)))
    );
}

#[tokio::test]
async fn history_snapshot_does_not_replace_pending_archive_observation() {
    for archived in [false, true] {
        let (mut worker, _, _, _) = super::tests::worker();
        worker.archive.ensure_chat(CHAT, "Phone").unwrap();
        worker.test_archived_requests = Some(Vec::new());
        worker
            .handle_command(Command::SetArchived(CHAT.into(), archived))
            .await;
        let mut snapshot = worker.archive.chat(CHAT).unwrap().unwrap();
        snapshot.archived = !archived;
        worker.archive.upsert_chat(&snapshot).unwrap();
        assert_eq!(
            worker.archive.chat(CHAT).unwrap().unwrap().archived,
            archived
        );
    }
}

#[tokio::test]
async fn restart_reports_unfinished_alias_followup() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("archive.db");
    let key = [31; 32];
    let (mut worker, events, _, _) = super::tests::worker();
    worker.archive = Archive::open_encrypted_for_test(&path, &key).unwrap();
    worker.archive.ensure_chat(CHAT, "Phone").unwrap();
    worker.archive.ensure_chat(ALIAS, "Alias").unwrap();
    worker.test_archived_requests = Some(Vec::new());
    worker
        .handle_command(Command::SetArchived(ALIAS.into(), true))
        .await;
    worker
        .handle_command(Command::SetArchived(CHAT.into(), false))
        .await;
    worker.learn_lid("900001", "15550001001");
    worker.archive = Archive::in_memory().unwrap();
    worker.archived_sends.clear();
    worker.archive = Archive::open_encrypted_for_test(&path, &key).unwrap();
    let _ = events.try_iter().count();
    worker.load_state();
    assert!(events.try_iter().any(|event| matches!(
        event, Event::Error(error) if error == crate::backend::ARCHIVE_REMOTE_UNCERTAIN
    )));
}

#[tokio::test]
async fn alias_followup_waits_for_history_batch_commit() {
    for commit in [false, true] {
        let (mut worker, _, _, _) = super::tests::worker();
        worker.archive.ensure_chat(CHAT, "Phone").unwrap();
        worker.archive.ensure_chat(ALIAS, "Alias").unwrap();
        worker.test_archived_requests = Some(Vec::new());
        worker
            .handle_command(Command::SetArchived(ALIAS.into(), true))
            .await;
        worker
            .handle_command(Command::SetArchived(CHAT.into(), false))
            .await;
        for chat in [ALIAS, CHAT] {
            worker
                .handle_command(Command::Completed(Completion {
                    generation: worker.session_generation,
                    done: Done::ArchivedFinished {
                        chat: chat.into(),
                        success: true,
                    },
                }))
                .await;
        }
        {
            let mut batch = worker.begin_batch();
            batch.learn_lid("900001", "15550001001");
            assert_eq!(batch.test_archived_requests.as_ref().unwrap().len(), 2);
            if commit {
                assert!(batch.finish());
            }
        }
        assert_eq!(
            worker.test_archived_requests.as_ref().unwrap().len(),
            if commit { 3 } else { 2 }
        );
    }
}

#[tokio::test]
async fn deferred_followup_does_not_override_newer_remote_observation() {
    let (mut worker, _, _, _) = super::tests::worker();
    worker.archive.ensure_chat(CHAT, "Phone").unwrap();
    worker.archive.ensure_chat(ALIAS, "Alias").unwrap();
    worker.test_archived_requests = Some(Vec::new());
    worker
        .handle_command(Command::SetArchived(ALIAS.into(), true))
        .await;
    worker
        .handle_command(Command::SetArchived(CHAT.into(), false))
        .await;
    for chat in [ALIAS, CHAT] {
        worker
            .handle_command(Command::Completed(Completion {
                generation: worker.session_generation,
                done: Done::ArchivedFinished {
                    chat: chat.into(),
                    success: true,
                },
            }))
            .await;
    }
    let mut batch = worker.begin_batch();
    batch.learn_lid("900001", "15550001001");
    archive_update(&mut batch, CHAT, true).await;
    assert!(batch.finish());
    assert!(worker.archive.chat(CHAT).unwrap().unwrap().archived);
    assert_eq!(worker.test_archived_requests.as_ref().unwrap().len(), 2);
}

fn active(intended: bool, pending: Option<bool>) -> ArchiveSend {
    ArchiveSend {
        intended,
        pending,
        sequence: 0,
        local: true,
        invalidated: false,
    }
}

async fn archive_update(worker: &mut Worker, jid: &str, archived: bool) {
    let update = wa_events::ArchiveUpdate::builder()
        .jid(jid.parse().unwrap())
        .timestamp(whatsapp_rust::wacore::time::now_utc())
        .from_full_sync(false)
        .action(Box::new(from_default!(
            wa::sync_action_value::ArchiveChatAction {
                archived: Some(archived),
            }
        )))
        .build();
    worker
        .handle_wa_event(Arc::new(wa_events::Event::ArchiveUpdate(update)))
        .await;
}

#[tokio::test]
async fn archive_conflicting_event_preserves_pending_intent_across_aliases() {
    for pending in [false, true] {
        let (mut worker, events, _, _) = super::tests::worker();
        worker.archive.ensure_chat(CHAT, "Synthetic").unwrap();
        worker
            .archived_sends
            .insert(ALIAS.into(), active(false, None));
        worker.learn_lid("900001", "15550001001");
        worker
            .handle_command(Command::SetArchived(CHAT.into(), pending))
            .await;
        while events.try_recv().is_ok() {}

        archive_update(&mut worker, ALIAS, !pending).await;
        assert_eq!(
            worker.archive.chat(CHAT).unwrap().unwrap().archived,
            pending
        );
        assert_eq!(
            worker.archived_sends.get(ALIAS).unwrap().pending,
            Some(pending)
        );
        assert!(events.try_iter().any(|event| matches!(
            event, Event::Error(error) if error == crate::backend::ARCHIVE_REMOTE_UNCERTAIN
        )));
        worker
            .handle_command(Command::Completed(Completion {
                generation: worker.session_generation,
                done: Done::ArchivedFinished {
                    chat: ALIAS.into(),
                    success: true,
                },
            }))
            .await;
        assert_eq!(
            worker.archive.chat(CHAT).unwrap().unwrap().archived,
            pending
        );
        assert!(events.try_iter().any(|event| matches!(
            event, Event::Error(error) if error == crate::backend::ARCHIVE_REMOTE_UNCERTAIN
        )));
    }
}

#[tokio::test]
async fn archive_matching_and_nonpending_updates_remain_accepted() {
    let (mut worker, events, _, _) = super::tests::worker();
    worker.archive.ensure_chat(CHAT, "Synthetic").unwrap();
    worker
        .archived_sends
        .insert(CHAT.into(), active(true, Some(true)));
    worker.archive.set_archived(CHAT, true).unwrap();
    archive_update(&mut worker, CHAT, true).await;
    assert!(worker.archive.chat(CHAT).unwrap().unwrap().archived);
    assert!(
        !events
            .try_iter()
            .any(|event| matches!(event, Event::Error(_)))
    );
    worker
        .handle_command(Command::Completed(Completion {
            generation: worker.session_generation,
            done: Done::ArchivedFinished {
                chat: CHAT.into(),
                success: true,
            },
        }))
        .await;
    archive_update(&mut worker, CHAT, false).await;
    assert!(!worker.archive.chat(CHAT).unwrap().unwrap().archived);
}

#[tokio::test]
async fn archive_conflicting_update_during_active_send_is_suppressed() {
    let (mut worker, events, _, _) = super::tests::worker();
    worker.archive.ensure_chat(CHAT, "Synthetic").unwrap();
    worker
        .archived_sends
        .insert(CHAT.into(), active(false, None));
    archive_update(&mut worker, CHAT, true).await;
    assert!(!worker.archive.chat(CHAT).unwrap().unwrap().archived);
    assert!(events.try_iter().any(|event| matches!(
        event, Event::Error(error) if error == crate::backend::ARCHIVE_REMOTE_UNCERTAIN
    )));
}

#[tokio::test]
async fn archive_delayed_echo_during_followup_preserves_new_intent() {
    let (mut worker, events, _, _) = super::tests::worker();
    worker.archive.ensure_chat(CHAT, "Synthetic").unwrap();
    worker.test_archived_requests = Some(Vec::new());
    worker
        .handle_command(Command::SetArchived(CHAT.into(), false))
        .await;
    worker
        .handle_command(Command::SetArchived(CHAT.into(), true))
        .await;
    worker
        .handle_command(Command::Completed(Completion {
            generation: worker.session_generation,
            done: Done::ArchivedFinished {
                chat: CHAT.into(),
                success: true,
            },
        }))
        .await;
    assert_eq!(
        worker.test_archived_requests.as_ref().unwrap(),
        &vec![(CHAT.into(), false), (CHAT.into(), true)]
    );
    while events.try_recv().is_ok() {}
    archive_update(&mut worker, CHAT, false).await;
    assert!(worker.archive.chat(CHAT).unwrap().unwrap().archived);
    assert!(events.try_iter().any(|event| matches!(
        event, Event::Error(error) if error == crate::backend::ARCHIVE_REMOTE_UNCERTAIN
    )));
    worker
        .handle_command(Command::Completed(Completion {
            generation: worker.session_generation,
            done: Done::ArchivedFinished {
                chat: CHAT.into(),
                success: true,
            },
        }))
        .await;
    archive_update(&mut worker, CHAT, false).await;
    assert!(!worker.archive.chat(CHAT).unwrap().unwrap().archived);
}

#[tokio::test]
async fn archive_alias_merge_preserves_pending_false_against_archived_row() {
    let (mut worker, _, _, _) = super::tests::worker();
    worker.archive.ensure_chat(CHAT, "Phone").unwrap();
    worker.archive.ensure_chat(ALIAS, "Alias").unwrap();
    worker.archive.set_archived(CHAT, true).unwrap();
    worker.test_archived_requests = Some(Vec::new());
    worker
        .handle_command(Command::SetArchived(ALIAS.into(), true))
        .await;
    worker
        .handle_command(Command::SetArchived(ALIAS.into(), false))
        .await;
    worker.learn_lid("900001", "15550001001");
    assert!(!worker.archive.chat(CHAT).unwrap().unwrap().archived);
    archive_update(&mut worker, CHAT, true).await;
    assert!(!worker.archive.chat(CHAT).unwrap().unwrap().archived);
}

#[tokio::test]
async fn archive_alias_merge_rolls_back_if_intent_cannot_be_restored() {
    let (mut worker, events, _, _) = super::tests::worker();
    worker.archive.ensure_chat(CHAT, "Phone").unwrap();
    worker.archive.ensure_chat(ALIAS, "Alias").unwrap();
    worker.archive.set_archived(CHAT, true).unwrap();
    worker.test_archived_requests = Some(Vec::new());
    worker
        .handle_command(Command::SetArchived(ALIAS.into(), false))
        .await;
    worker
        .archive
        .execute_batch_for_test(
            "CREATE TRIGGER reject_restoration BEFORE UPDATE OF archived ON chats
         WHEN NEW.id = '15550001001@s.whatsapp.net'
         BEGIN SELECT RAISE(FAIL, 'fixture'); END;",
        )
        .unwrap();
    while events.try_recv().is_ok() {}
    worker.learn_lid("900001", "15550001001");
    assert_eq!(worker.canonical_str(ALIAS), ALIAS);
    assert!(worker.archive.chat(CHAT).unwrap().unwrap().archived);
    assert!(!worker.archive.chat(ALIAS).unwrap().unwrap().archived);
    assert!(events.try_iter().any(|event| matches!(
        event, Event::Error(error) if error == crate::backend::ARCHIVE_REMOTE_UNCERTAIN
    )));
}

#[tokio::test]
async fn archive_alias_merge_waits_for_both_sends_in_either_completion_order() {
    for first in [CHAT, ALIAS] {
        let (mut worker, events, _, _) = super::tests::worker();
        worker.archive.ensure_chat(CHAT, "Phone").unwrap();
        worker.archive.ensure_chat(ALIAS, "Alias").unwrap();
        worker.test_archived_requests = Some(Vec::new());
        worker
            .handle_command(Command::SetArchived(CHAT.into(), true))
            .await;
        worker
            .handle_command(Command::SetArchived(ALIAS.into(), false))
            .await;
        worker.learn_lid("900001", "15550001001");
        assert!(!worker.archive.chat(CHAT).unwrap().unwrap().archived);
        while events.try_recv().is_ok() {}
        archive_update(&mut worker, CHAT, true).await;
        assert!(!worker.archive.chat(CHAT).unwrap().unwrap().archived);
        assert!(events.try_iter().any(|event| matches!(
            event, Event::Error(error) if error == crate::backend::ARCHIVE_REMOTE_UNCERTAIN
        )));
        let second = if first == CHAT { ALIAS } else { CHAT };
        worker
            .handle_command(Command::Completed(Completion {
                generation: worker.session_generation,
                done: Done::ArchivedFinished {
                    chat: first.into(),
                    success: true,
                },
            }))
            .await;
        assert!(worker.archived_sends.contains_key(second));
        assert_eq!(worker.test_archived_requests.as_ref().unwrap().len(), 2);
        assert!(
            events
                .try_iter()
                .all(|event| !matches!(event, Event::Error(_)))
        );
        worker
            .handle_command(Command::Completed(Completion {
                generation: worker.session_generation,
                done: Done::ArchivedFinished {
                    chat: second.into(),
                    success: true,
                },
            }))
            .await;
        assert_eq!(
            worker.test_archived_requests.as_ref().unwrap(),
            &vec![
                (CHAT.into(), true),
                (ALIAS.into(), false),
                (CHAT.into(), false)
            ]
        );
        assert!(worker.archived_sends.contains_key(CHAT));
        assert!(!worker.archive.chat(CHAT).unwrap().unwrap().archived);
        assert!(
            events
                .try_iter()
                .all(|event| !matches!(event, Event::Error(_)))
        );
    }
}

#[tokio::test]
async fn archive_alias_merge_keeps_last_intent_after_early_completions() {
    for latest in [false, true] {
        for first in [CHAT, ALIAS] {
            for both_finished in [false, true] {
                let (mut worker, _, _, _) = super::tests::worker();
                worker.archive.ensure_chat(CHAT, "Phone").unwrap();
                worker.archive.ensure_chat(ALIAS, "Alias").unwrap();
                worker.test_archived_requests = Some(Vec::new());
                worker
                    .handle_command(Command::SetArchived(CHAT.into(), !latest))
                    .await;
                worker
                    .handle_command(Command::SetArchived(ALIAS.into(), latest))
                    .await;
                let second = if first == CHAT { ALIAS } else { CHAT };
                for done in [Some(first), both_finished.then_some(second)]
                    .into_iter()
                    .flatten()
                {
                    worker
                        .handle_command(Command::Completed(Completion {
                            generation: worker.session_generation,
                            done: Done::ArchivedFinished {
                                chat: done.into(),
                                success: true,
                            },
                        }))
                        .await;
                }
                worker.learn_lid("900001", "15550001001");
                assert_eq!(worker.archive.chat(CHAT).unwrap().unwrap().archived, latest);
                if !both_finished {
                    assert_eq!(worker.test_archived_requests.as_ref().unwrap().len(), 2);
                    worker
                        .handle_command(Command::Completed(Completion {
                            generation: worker.session_generation,
                            done: Done::ArchivedFinished {
                                chat: second.into(),
                                success: true,
                            },
                        }))
                        .await;
                }
                assert_eq!(
                    worker.test_archived_requests.as_ref().unwrap(),
                    &vec![
                        (CHAT.into(), !latest),
                        (ALIAS.into(), latest),
                        (CHAT.into(), latest)
                    ]
                );
            }
        }
    }
}

#[tokio::test]
async fn archive_intent_survives_archive_reopen_before_alias_merge() {
    for latest in [false, true] {
        for last_alias in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("archive.db");
            let key = [42; 32];
            let (mut worker, _, _, _) = super::tests::worker();
            worker.archive = Archive::open_encrypted_for_test(&path, &key).unwrap();
            worker.archive.ensure_chat(CHAT, "Phone").unwrap();
            worker.archive.ensure_chat(ALIAS, "Alias").unwrap();
            worker.test_archived_requests = Some(Vec::new());
            let (first, last) = if last_alias {
                (CHAT, ALIAS)
            } else {
                (ALIAS, CHAT)
            };
            worker
                .handle_command(Command::SetArchived(first.into(), !latest))
                .await;
            worker
                .handle_command(Command::SetArchived(last.into(), latest))
                .await;
            worker.archive = Archive::in_memory().unwrap();
            worker.archived_sends.clear();
            worker.archive = Archive::open_encrypted_for_test(&path, &key).unwrap();
            worker.learn_lid("900001", "15550001001");
            assert_eq!(worker.archive.chat(CHAT).unwrap().unwrap().archived, latest);
        }
    }
}

#[tokio::test]
async fn deleted_alias_send_is_not_revived_by_other_alias_intent() {
    let (mut worker, _, _, _) = super::tests::worker();
    worker.archive.ensure_chat(CHAT, "Phone").unwrap();
    worker.archive.ensure_chat(ALIAS, "Alias").unwrap();
    worker.test_archived_requests = Some(Vec::new());
    worker
        .handle_command(Command::SetArchived(ALIAS.into(), true))
        .await;
    worker
        .handle_command(Command::DeleteChat(ALIAS.into()))
        .await;
    worker.archive.ensure_chat(ALIAS, "New").unwrap();
    worker
        .handle_command(Command::SetArchived(CHAT.into(), false))
        .await;
    worker
        .handle_command(Command::Completed(Completion {
            generation: worker.session_generation,
            done: Done::ArchivedFinished {
                chat: CHAT.into(),
                success: true,
            },
        }))
        .await;
    worker.learn_lid("900001", "15550001001");
    assert_eq!(worker.test_archived_requests.as_ref().unwrap().len(), 2);
    worker
        .handle_command(Command::Completed(Completion {
            generation: worker.session_generation,
            done: Done::ArchivedFinished {
                chat: ALIAS.into(),
                success: true,
            },
        }))
        .await;
    assert_eq!(
        worker.test_archived_requests.as_ref().unwrap(),
        &vec![
            (ALIAS.into(), true),
            (CHAT.into(), false),
            (CHAT.into(), false)
        ]
    );
}

#[tokio::test]
async fn invalidated_send_does_not_suppress_remote_update_after_alias_merge() {
    let (mut worker, _, _, _) = super::tests::worker();
    worker.archive.ensure_chat(CHAT, "Phone").unwrap();
    worker.archive.ensure_chat(ALIAS, "Alias").unwrap();
    worker.test_archived_requests = Some(Vec::new());
    worker
        .handle_command(Command::SetArchived(ALIAS.into(), true))
        .await;
    worker
        .handle_command(Command::DeleteChat(ALIAS.into()))
        .await;
    worker.archive.ensure_chat(ALIAS, "New").unwrap();
    worker
        .handle_command(Command::SetArchived(CHAT.into(), false))
        .await;
    worker
        .handle_command(Command::Completed(Completion {
            generation: worker.session_generation,
            done: Done::ArchivedFinished {
                chat: CHAT.into(),
                success: true,
            },
        }))
        .await;
    worker.learn_lid("900001", "15550001001");
    assert!(worker.archived_sends.get(ALIAS).unwrap().invalidated);
    archive_update(&mut worker, CHAT, true).await;
    assert!(worker.archive.chat(CHAT).unwrap().unwrap().archived);
    worker
        .handle_command(Command::Completed(Completion {
            generation: worker.session_generation,
            done: Done::ArchivedFinished {
                chat: ALIAS.into(),
                success: true,
            },
        }))
        .await;
    assert_eq!(worker.test_archived_requests.as_ref().unwrap().len(), 2);
}

#[tokio::test]
async fn archive_send_limit_keeps_local_value_and_reports_uncertainty() {
    let (mut worker, events, _, _) = super::tests::worker();
    worker.archive.ensure_chat(CHAT, "Phone").unwrap();
    worker.test_archived_requests = Some(Vec::new());
    for i in 0..1024 {
        worker
            .archived_sends
            .insert(format!("{i}@s.whatsapp.net"), active(true, None));
    }
    worker
        .handle_command(Command::SetArchived(CHAT.into(), true))
        .await;
    assert!(worker.archive.chat(CHAT).unwrap().unwrap().archived);
    assert_eq!(worker.archived_sends.len(), 1024);
    assert!(worker.test_archived_requests.as_ref().unwrap().is_empty());
    assert!(events.try_iter().any(|event| matches!(
        event, Event::Error(error) if error == crate::backend::ARCHIVE_REMOTE_UNCERTAIN
    )));
}

#[tokio::test]
async fn archived_state_is_removed_on_logout_and_old_completions_are_ignored() {
    let (mut worker, _, _, _) = super::tests::worker();
    let dir = tempfile::tempdir().unwrap();
    worker.dirs = AppDirs::under(dir.path());
    worker.dirs.ensure().unwrap();
    worker.offline_fixture = true;
    worker.learn_lid("900001", "15550001001");
    worker.archive.ensure_chat(CHAT, "Phone").unwrap();
    worker.test_archived_requests = Some(Vec::new());
    worker
        .handle_command(Command::SetArchived(CHAT.into(), true))
        .await;
    let old_generation = worker.session_generation;
    worker.on_logged_out().await;
    assert!(worker.identity.pn_to_lid.is_empty());
    assert!(worker.identity.lid_to_pn.is_empty());
    assert!(worker.archive.archive_intent(CHAT).unwrap().is_none());
    worker.archive.ensure_chat(CHAT, "New").unwrap();
    worker.privacy.privacy_ready = true;
    worker
        .handle_command(Command::SetArchived(CHAT.into(), false))
        .await;
    assert!(
        worker.archived_sends.contains_key(CHAT),
        "new send missing before stale completion; cleanup_failed={}",
        worker.archive_cleanup_failed
    );
    worker
        .handle_command(Command::Completed(Completion {
            generation: old_generation,
            done: Done::ArchivedFinished {
                chat: CHAT.into(),
                success: true,
            },
        }))
        .await;
    assert!(worker.archived_sends.contains_key(CHAT));
    assert!(!worker.archive.chat(CHAT).unwrap().unwrap().archived);
}

#[tokio::test]
async fn remote_observation_after_local_write_survives_reopen_and_startup_merge() {
    for remote in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("archive.db");
        let key = [43; 32];
        let (mut worker, _, _, _) = super::tests::worker();
        worker.archive = Archive::open_encrypted_for_test(&path, &key).unwrap();
        worker.archive.ensure_chat(CHAT, "Phone").unwrap();
        worker.archive.ensure_chat(ALIAS, "Alias").unwrap();
        worker.test_archived_requests = Some(Vec::new());
        worker
            .handle_command(Command::SetArchived(ALIAS.into(), !remote))
            .await;
        worker
            .handle_command(Command::Completed(Completion {
                generation: worker.session_generation,
                done: Done::ArchivedFinished {
                    chat: ALIAS.into(),
                    success: true,
                },
            }))
            .await;
        archive_update(&mut worker, CHAT, remote).await;
        worker
            .archive
            .execute_batch_for_test("INSERT INTO lids (lid, pn) VALUES ('900001', '15550001001')")
            .unwrap();
        worker.archive = Archive::in_memory().unwrap();
        worker.archive = Archive::open_encrypted_for_test(&path, &key).unwrap();
        assert_eq!(worker.archive.chat(CHAT).unwrap().unwrap().archived, remote);
        worker.learn_lid("900001", "15550001001");
        assert_eq!(worker.test_archived_requests.as_ref().unwrap().len(), 1);
    }
}

#[tokio::test]
async fn archive_remote_change_after_completion_survives_later_alias_merge() {
    for remote in [false, true] {
        let (mut worker, _, _, _) = super::tests::worker();
        worker.archive.ensure_chat(CHAT, "Phone").unwrap();
        worker.archive.ensure_chat(ALIAS, "Alias").unwrap();
        worker.archive.set_archived(ALIAS, !remote).unwrap();
        worker.test_archived_requests = Some(Vec::new());
        worker
            .handle_command(Command::SetArchived(CHAT.into(), !remote))
            .await;
        worker
            .handle_command(Command::Completed(Completion {
                generation: worker.session_generation,
                done: Done::ArchivedFinished {
                    chat: CHAT.into(),
                    success: true,
                },
            }))
            .await;
        archive_update(&mut worker, CHAT, remote).await;
        worker.learn_lid("900001", "15550001001");
        assert_eq!(worker.archive.chat(CHAT).unwrap().unwrap().archived, remote);
        assert_eq!(worker.test_archived_requests.as_ref().unwrap().len(), 1);
    }
}

#[tokio::test]
async fn archive_remote_change_on_unknown_alias_does_not_cause_a_writeback() {
    let (mut worker, events, _, _) = super::tests::worker();
    worker.archive.ensure_chat(CHAT, "Phone").unwrap();
    worker.archive.ensure_chat(ALIAS, "Alias").unwrap();
    worker.test_archived_requests = Some(Vec::new());
    worker
        .handle_command(Command::SetArchived(ALIAS.into(), true))
        .await;
    archive_update(&mut worker, CHAT, false).await;
    while events.try_recv().is_ok() {}
    worker.learn_lid("900001", "15550001001");
    assert!(!worker.archive.chat(CHAT).unwrap().unwrap().archived);
    assert!(events.try_iter().any(|event| matches!(
        event, Event::Error(error) if error == crate::backend::ARCHIVE_REMOTE_UNCERTAIN
    )));
    worker
        .handle_command(Command::Completed(Completion {
            generation: worker.session_generation,
            done: Done::ArchivedFinished {
                chat: ALIAS.into(),
                success: true,
            },
        }))
        .await;
    assert_eq!(worker.test_archived_requests.as_ref().unwrap().len(), 1);
}

#[tokio::test]
async fn deleting_a_chat_invalidates_old_archive_sends_before_identity_merge() {
    for remote in [false, true] {
        let (mut worker, _, _, _) = super::tests::worker();
        worker.archive.ensure_chat(CHAT, "Phone").unwrap();
        worker.archive.ensure_chat(ALIAS, "Alias").unwrap();
        worker.test_archived_requests = Some(Vec::new());
        worker
            .handle_command(Command::SetArchived(ALIAS.into(), true))
            .await;
        worker
            .handle_command(Command::SetArchived(ALIAS.into(), false))
            .await;
        if remote {
            let update = wa_events::DeleteChatUpdate::builder()
                .jid(ALIAS.parse().unwrap())
                .delete_media(false)
                .timestamp(whatsapp_rust::wacore::time::now_utc())
                .from_full_sync(false)
                .action(Box::new(from_default!(
                    wa::sync_action_value::DeleteChatAction {
                        message_range: MessageField::some(whatsapp_rust::message_range(
                            100,
                            None,
                            Vec::new()
                        )),
                    }
                )))
                .build();
            worker
                .handle_wa_event(Arc::new(wa_events::Event::DeleteChatUpdate(update)))
                .await;
        } else {
            worker
                .handle_command(Command::DeleteChat(ALIAS.into()))
                .await;
        }
        assert!(worker.archive.chat(ALIAS).unwrap().is_none());
        worker.archive.ensure_chat(ALIAS, "New").unwrap();
        worker.learn_lid("900001", "15550001001");
        assert!(!worker.archive.chat(CHAT).unwrap().unwrap().archived);
        worker
            .handle_command(Command::Completed(Completion {
                generation: worker.session_generation,
                done: Done::ArchivedFinished {
                    chat: ALIAS.into(),
                    success: true,
                },
            }))
            .await;
        assert_eq!(worker.test_archived_requests.as_ref().unwrap().len(), 1);
    }
}

#[tokio::test]
async fn recreated_chat_queues_new_intent_behind_invalidated_send() {
    let (mut worker, _, _, _) = super::tests::worker();
    worker.archive.ensure_chat(CHAT, "Phone").unwrap();
    worker.test_archived_requests = Some(Vec::new());
    worker
        .handle_command(Command::SetArchived(CHAT.into(), true))
        .await;
    worker
        .handle_command(Command::DeleteChat(CHAT.into()))
        .await;
    worker.archive.ensure_chat(CHAT, "New").unwrap();
    worker
        .handle_command(Command::SetArchived(CHAT.into(), false))
        .await;
    assert_eq!(worker.test_archived_requests.as_ref().unwrap().len(), 1);
    worker
        .handle_command(Command::Completed(Completion {
            generation: worker.session_generation,
            done: Done::ArchivedFinished {
                chat: CHAT.into(),
                success: true,
            },
        }))
        .await;
    assert_eq!(
        worker.test_archived_requests.as_ref().unwrap(),
        &vec![(CHAT.into(), true), (CHAT.into(), false)]
    );
}

#[tokio::test]
async fn archive_uses_the_canonical_chat_and_reports_offline() {
    let (mut worker, events, _, _) = super::tests::worker();
    worker.archive.ensure_chat(CHAT, "Synthetic").unwrap();
    worker.learn_lid("900001", "15550001001");
    while events.try_recv().is_ok() {}

    worker
        .handle_command(Command::SetArchived(ALIAS.into(), true))
        .await;

    assert!(worker.archive.chat(CHAT).unwrap().unwrap().archived);
    assert!(events.try_iter().any(|event| matches!(
        event, Event::Error(error) if error == crate::backend::ARCHIVE_REMOTE_UNCERTAIN
    )));
}

#[tokio::test]
async fn archive_rejects_missing_rows_and_failed_writes() {
    let (mut worker, events, _, _) = super::tests::worker();
    worker
        .handle_command(Command::SetArchived(CHAT.into(), true))
        .await;
    assert!(events.try_iter().any(|event| matches!(
        event, Event::Error(error) if error == crate::backend::ARCHIVE_LOCAL_FAILED
    )));

    worker.archive.ensure_chat(CHAT, "Synthetic").unwrap();
    worker
        .archive
        .execute_batch_for_test(
            "CREATE TRIGGER reject_archive BEFORE UPDATE OF archived ON chats
         BEGIN SELECT RAISE(FAIL, 'fixture'); END;",
        )
        .unwrap();
    worker
        .handle_command(Command::SetArchived(CHAT.into(), true))
        .await;
    assert!(!worker.archive.chat(CHAT).unwrap().unwrap().archived);
    let emitted: Vec<_> = events.try_iter().collect();
    assert!(emitted.iter().any(|event| matches!(
        event, Event::Error(error) if error == crate::backend::ARCHIVE_LOCAL_FAILED
    )));
    assert!(
        !emitted
            .iter()
            .any(|event| matches!(event, Event::ChatUpdated(_)))
    );
}

#[tokio::test]
async fn archive_busy_and_stale_completion_do_not_reverse_local_state() {
    let (mut worker, events, _, _) = super::tests::worker();
    worker.archive.ensure_chat(CHAT, "Synthetic").unwrap();
    worker
        .archived_sends
        .insert(CHAT.into(), active(false, None));
    worker
        .handle_command(Command::SetArchived(CHAT.into(), true))
        .await;
    assert!(worker.archive.chat(CHAT).unwrap().unwrap().archived);
    assert_eq!(worker.archived_sends.get(CHAT).unwrap().pending, Some(true));
    assert!(
        !events
            .try_iter()
            .any(|event| matches!(event, Event::Error(_)))
    );
    worker.session_generation = 2;
    worker
        .handle_command(Command::Completed(Completion {
            generation: 1,
            done: Done::ArchivedFinished {
                chat: CHAT.into(),
                success: false,
            },
        }))
        .await;
    assert_eq!(worker.archived_sends.get(CHAT).unwrap().pending, Some(true));
    assert!(events.try_iter().next().is_none());
    assert!(worker.archive.chat(CHAT).unwrap().unwrap().archived);
}

#[tokio::test]
async fn archive_failure_from_current_session_reports_uncertainty() {
    let (mut worker, events, _, _) = super::tests::worker();
    worker.archive.ensure_chat(CHAT, "Synthetic").unwrap();
    worker.archive.set_archived(CHAT, true).unwrap();
    worker
        .archived_sends
        .insert(CHAT.into(), active(true, None));
    worker
        .handle_command(Command::Completed(Completion {
            generation: worker.session_generation,
            done: Done::ArchivedFinished {
                chat: CHAT.into(),
                success: false,
            },
        }))
        .await;
    assert!(!worker.archived_sends.contains_key(CHAT));
    assert!(worker.archive.chat(CHAT).unwrap().unwrap().archived);
    assert!(events.try_iter().any(|event| matches!(
        event, Event::Error(error) if error == crate::backend::ARCHIVE_REMOTE_UNCERTAIN
    )));
}

#[tokio::test]
async fn archive_coalesces_changes_and_reports_unavailable_followup() {
    let (mut worker, events, _, _) = super::tests::worker();
    worker.archive.ensure_chat(CHAT, "Synthetic").unwrap();
    worker
        .archived_sends
        .insert(CHAT.into(), active(false, None));
    for archived in [true, false, true] {
        worker
            .handle_command(Command::SetArchived(CHAT.into(), archived))
            .await;
    }
    assert_eq!(worker.archived_sends.get(CHAT).unwrap().pending, Some(true));
    assert!(worker.archive.chat(CHAT).unwrap().unwrap().archived);
    while events.try_recv().is_ok() {}
    worker
        .handle_command(Command::Completed(Completion {
            generation: worker.session_generation,
            done: Done::ArchivedFinished {
                chat: CHAT.into(),
                success: true,
            },
        }))
        .await;
    assert!(!worker.archived_sends.contains_key(CHAT));
    assert!(events.try_iter().any(|event| matches!(
        event, Event::Error(error) if error == crate::backend::ARCHIVE_REMOTE_UNCERTAIN
    )));
    assert!(worker.archive.chat(CHAT).unwrap().unwrap().archived);
}

#[tokio::test]
async fn archive_pending_change_does_not_overwrite_a_newer_remote_state() {
    let (mut worker, events, _, _) = super::tests::worker();
    worker.archive.ensure_chat(CHAT, "Synthetic").unwrap();
    worker
        .archived_sends
        .insert(CHAT.into(), active(true, Some(true)));
    worker.archive.set_archived(CHAT, false).unwrap();
    worker
        .handle_command(Command::Completed(Completion {
            generation: worker.session_generation,
            done: Done::ArchivedFinished {
                chat: CHAT.into(),
                success: true,
            },
        }))
        .await;
    assert!(!worker.archived_sends.contains_key(CHAT));
    assert!(!worker.archive.chat(CHAT).unwrap().unwrap().archived);
    assert!(events.try_iter().any(|event| matches!(
        event, Event::Error(error) if error == crate::backend::ARCHIVE_REMOTE_UNCERTAIN
    )));
}

#[tokio::test]
async fn archive_pending_change_is_attempted_after_a_failed_send() {
    let (mut worker, events, _, _) = super::tests::worker();
    worker.archive.ensure_chat(CHAT, "Synthetic").unwrap();
    worker.archive.set_archived(CHAT, true).unwrap();
    worker
        .archived_sends
        .insert(CHAT.into(), active(true, Some(true)));
    worker
        .handle_command(Command::Completed(Completion {
            generation: worker.session_generation,
            done: Done::ArchivedFinished {
                chat: CHAT.into(),
                success: false,
            },
        }))
        .await;
    let warnings = events
        .try_iter()
        .filter(|event| {
            matches!(
                event, Event::Error(error) if error == crate::backend::ARCHIVE_REMOTE_UNCERTAIN
            )
        })
        .count();
    assert_eq!(warnings, 2);
    assert!(!worker.archived_sends.contains_key(CHAT));
    assert!(worker.archive.chat(CHAT).unwrap().unwrap().archived);
}

#[tokio::test]
async fn archive_coalesces_across_a_newly_resolved_alias() {
    let (mut worker, _, _, _) = super::tests::worker();
    worker.archive.ensure_chat(CHAT, "Synthetic").unwrap();
    worker
        .archived_sends
        .insert(ALIAS.into(), active(false, None));
    worker.learn_lid("900001", "15550001001");
    worker
        .handle_command(Command::SetArchived(CHAT.into(), true))
        .await;
    assert_eq!(
        worker.archived_sends.get(ALIAS).unwrap().pending,
        Some(true)
    );
    assert_eq!(worker.archived_sends.len(), 1);
}

#[tokio::test]
async fn archive_does_not_write_while_privacy_is_unconfirmed() {
    let (mut worker, events, _, _) = super::tests::worker();
    worker.archive.ensure_chat(CHAT, "Synthetic").unwrap();
    worker.privacy.privacy_ready = false;
    worker
        .handle_command(Command::SetArchived(CHAT.into(), true))
        .await;
    assert!(!worker.archive.chat(CHAT).unwrap().unwrap().archived);
    assert!(events.try_iter().any(|event| matches!(
        event, Event::Error(error) if error == crate::backend::ARCHIVE_LOCAL_FAILED
    )));
}
