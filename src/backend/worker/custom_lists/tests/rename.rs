use super::*;

const RENAMED: &str = "Sunday";

impl Fixture {
    async fn correlated_rename(
        &mut self,
        batch_id: u64,
        name: &str,
    ) -> mpsc::UnboundedReceiver<crate::backend::ListBatchResult> {
        let (results, receiver) = mpsc::unbounded_channel();
        self.worker
            .handle_command(Command::RenameListBatch {
                batch_id,
                list: LIST.into(),
                list_name: "Saturday".into(),
                expected_name: Some("Saturday".into()),
                name: name.into(),
                color: Some(4),
                results,
            })
            .await;
        receiver
    }
}

#[tokio::test]
async fn correlated_rename_confirms_only_after_both_fields_are_projected() {
    use crate::backend::{ListBatchOperation, ListBatchStatus};
    let fake = FakeWriter::accepting();
    let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[]).await;
    let mut receiver = fixture.correlated_rename(72, RENAMED).await;
    fixture.handle_list_change_completion().await;
    assert!(receiver.try_recv().is_err());
    let renamed = ListSpec {
        name: RENAMED,
        color: Some(4),
        ..SATURDAY
    };
    fixture.commit_catalog(2, &[&renamed]).await;
    assert!(fixture.worker.refresh_custom_lists().await);
    let result = receiver.try_recv().unwrap();
    assert_eq!(result.batch_id, 72);
    assert_eq!(result.list.as_deref(), Some(LIST));
    assert_eq!(result.operation, ListBatchOperation::Rename);
    assert_eq!(
        result.status,
        ListBatchStatus::Settled(ListChangeOutcome::Confirmed)
    );
    assert!(receiver.try_recv().is_err());
}

#[tokio::test]
async fn correlated_rename_reports_rejection_and_noop() {
    use crate::backend::ListBatchStatus;
    let fake = FakeWriter::accepting();
    let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[]).await;
    let mut rejected = fixture.correlated_rename(73, "").await;
    assert_eq!(
        rejected.try_recv().unwrap().status,
        ListBatchStatus::Settled(ListChangeOutcome::Rejected)
    );
    let (results, mut noop) = mpsc::unbounded_channel();
    fixture
        .worker
        .handle_command(Command::RenameListBatch {
            batch_id: 74,
            list: LIST.into(),
            list_name: "Saturday".into(),
            expected_name: Some("Saturday".into()),
            name: "Saturday".into(),
            color: None,
            results,
        })
        .await;
    assert_eq!(
        noop.try_recv().unwrap().status,
        ListBatchStatus::Settled(ListChangeOutcome::Confirmed)
    );
    assert!(fake.labels.lock().unwrap().is_empty());
}

#[tokio::test]
async fn correlated_rename_invalidation_is_unconfirmed_and_ignores_late_response() {
    use crate::backend::ListBatchStatus;
    let fake = FakeWriter::held();
    let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[]).await;
    let mut receiver = fixture.correlated_rename(75, RENAMED).await;
    fixture
        .turns_until("rename dispatched", |_| {
            !fake.labels.lock().unwrap().is_empty()
        })
        .await;
    fixture
        .worker
        .handle_command(Command::ForgetPendingListChanges)
        .await;
    let result = receiver.try_recv().unwrap();
    assert_eq!(result.batch_id, 75);
    assert_eq!(result.status, ListBatchStatus::Unconfirmed);
    fake.release();
    fixture.handle_list_change_completion().await;
    assert!(receiver.try_recv().is_err());
}

#[tokio::test]
async fn correlated_rename_reports_sdk_rejection() {
    use crate::backend::ListBatchStatus;
    let fake = FakeWriter::rejecting();
    let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[]).await;
    let mut receiver = fixture.correlated_rename(76, RENAMED).await;
    fixture.handle_list_change_completion().await;
    assert_eq!(
        receiver.try_recv().unwrap().status,
        ListBatchStatus::Settled(ListChangeOutcome::Rejected)
    );
    assert!(receiver.try_recv().is_err());
}

#[tokio::test]
async fn correlated_rename_ambiguous_reply_stays_pending_until_invalidation() {
    use crate::backend::ListBatchStatus;
    let fake = FakeWriter::accepting();
    *fake.result.lock().unwrap() = iq_timeout_after_send;
    let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[]).await;
    let mut receiver = fixture.correlated_rename(77, RENAMED).await;
    fixture.handle_list_change_completion().await;
    assert!(receiver.try_recv().is_err());
    fixture
        .worker
        .handle_command(Command::ForgetPendingListChanges)
        .await;
    assert_eq!(
        receiver.try_recv().unwrap().status,
        ListBatchStatus::Unconfirmed
    );
    assert!(receiver.try_recv().is_err());
}

#[tokio::test]
async fn correlated_rename_destination_disappearing_after_dispatch_is_unconfirmed() {
    use crate::backend::ListBatchStatus;
    let fake = FakeWriter::held();
    let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[]).await;
    let mut receiver = fixture.correlated_rename(78, RENAMED).await;
    fixture
        .turns_until("rename dispatched", |_| {
            !fake.labels.lock().unwrap().is_empty()
        })
        .await;
    fixture.commit_catalog(2, &[]).await;
    assert!(fixture.worker.refresh_custom_lists().await);
    assert_eq!(
        receiver.try_recv().unwrap().status,
        ListBatchStatus::Unconfirmed
    );
    fake.release();
    fixture.handle_list_change_completion().await;
    assert!(receiver.try_recv().is_err());
}

fn rename_results(fixture: &Fixture) -> Vec<(String, String, String, ListChangeOutcome)> {
    let mut results = Vec::new();
    for event in fixture.events.try_iter() {
        if let Event::CustomListRename {
            list,
            list_name,
            name,
            outcome,
        } = event
        {
            results.push((list, list_name, name, outcome));
        }
    }
    results
}

fn result(outcome: ListChangeOutcome) -> (String, String, String, ListChangeOutcome) {
    (LIST.into(), "Saturday".into(), RENAMED.into(), outcome)
}

impl Fixture {
    async fn rename(&mut self, list: &str, expected: Option<&str>, name: &str) {
        self.rename_in_color(list, expected, name, None).await;
    }

    async fn rename_in_color(
        &mut self,
        list: &str,
        expected: Option<&str>,
        name: &str,
        color: Option<i32>,
    ) {
        self.worker
            .handle_command(Command::RenameList {
                list: list.into(),
                list_name: expected.unwrap_or("Unnamed list").into(),
                expected_name: expected.map(str::to_owned),
                name: name.into(),
                color,
            })
            .await;
    }
}

#[tokio::test]
async fn rename_clones_a_guarded_definition_and_only_changes_its_name() {
    let fake = FakeWriter::accepting();
    let original = ListSpec {
        id: "009:opaque-α",
        color: Some(0),
        order: Some(0),
        ..SATURDAY
    };
    let mut fixture = Fixture::with_catalog(&[&original], &fake, &[]).await;
    let mut snapshot = catalog_recovery(2, &[&original]);
    let value = snapshot.mutation_records[0]
        .value
        .get_or_insert_default()
        .value
        .get_or_insert_default();
    value.timestamp = Some(1_800_000_000_000);
    let edit = value.label_edit_action.get_or_insert_default();
    edit.predefined_id = Some(0);
    edit.is_active = Some(false);
    fixture
        .processor
        .apply_snapshot_recovery(snapshot, "regular", &|| true)
        .await
        .unwrap();
    let view = fixture.client.labels().view().await.unwrap();
    let mut expected = view.label(original.id).unwrap().clone();
    assert_eq!(expected.color, Some(0));
    assert_eq!(expected.order_index, Some(0));
    assert_eq!(expected.is_immutable, Some(false));
    assert_eq!(expected.predefined_id, Some(0));
    assert_eq!(expected.is_active, Some(false));
    assert_eq!(expected.list_type, Some(5));
    assert_eq!(expected.mute_end_time_ms, None);
    assert_eq!(expected.action_timestamp_ms, Some(1_800_000_000_000));
    expected.name = RENAMED.into();

    fixture
        .rename(original.id, Some("Saturday"), "  Sunday  ")
        .await;

    assert_eq!(fixture.worker.custom_lists.pending.len(), 1);
    fixture.handle_list_change_completion().await;
    let sent = {
        let labels = fake.labels.lock().unwrap();
        assert_eq!(labels.as_slice(), std::slice::from_ref(&expected));
        labels[0].clone()
    };
    assert_eq!(fixture.worker.custom_lists.pending.len(), 1);

    let pending = lists(&fixture.events).into_iter().flatten().last().unwrap();
    assert_eq!(pending[0].name.as_deref(), Some("Saturday"));
    assert_eq!(pending[0].pending_rename.as_deref(), Some(RENAMED));
    assert!(pending[0].members.contains(MEMBER));

    apply_rename_patch(&fixture, &sent).await;
    let view = fixture.client.labels().view().await.unwrap();
    assert_eq!(view.chats_for_label(original.id).count(), 1);
    expected.action_timestamp_ms = Some(1_800_000_000_001);
    assert_eq!(view.label(original.id), Some(&expected));
    assert!(fixture.worker.refresh_custom_lists().await);
    assert!(fixture.worker.custom_lists.pending.is_empty());
    assert_eq!(
        rename_results(&fixture),
        [(
            original.id.into(),
            "Saturday".into(),
            RENAMED.into(),
            ListChangeOutcome::Confirmed
        )]
    );
}

async fn apply_rename_patch(fixture: &Fixture, label: &ChatLabel) {
    use whatsapp_rust::{
        wacore::appstate::{encode_record, expand_app_state_keys, schemas::LABEL_EDIT},
        waproto::codec::syncd_patch_decode,
    };
    let mut value = wa::SyncActionValue::default();
    let edit = value.label_edit_action.get_or_insert_default();
    edit.name = Some(label.name.clone());
    edit.color = label.color;
    edit.predefined_id = label.predefined_id;
    edit.deleted = Some(false);
    edit.order_index = label.order_index;
    edit.is_active = label.is_active;
    edit.r#type = label.list_type_enum();
    edit.is_immutable = label.is_immutable;
    edit.mute_end_time_ms = label.mute_end_time_ms;
    value.timestamp = Some(1_800_000_000_001);
    let index = serde_json::to_vec(&["label_edit", &label.id]).unwrap();
    let (mutation, _) = encode_record(
        wa::syncd_mutation::SyncdOperation::Set,
        &index,
        &value,
        &expand_app_state_keys(&[17; 32]),
        b"synthetic-key",
        &[1; 16],
        LABEL_EDIT.version as i32,
    );
    let (bytes, base_version) = fixture
        .processor
        .build_patch("regular", vec![mutation])
        .await
        .unwrap();
    let mut patch = syncd_patch_decode(&bytes).unwrap();
    patch.version.get_or_insert_default().version = Some(base_version + 1);
    fixture
        .processor
        .process_patch_list(
            PatchList {
                name: WAPatchName::Regular,
                has_more_patches: false,
                patches: vec![patch],
                snapshot: None,
                snapshot_ref: None,
                error: None,
            },
            true,
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn rename_allows_case_only_changes_but_never_writes_the_same_name() {
    let fake = FakeWriter::accepting();
    let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[]).await;
    fixture.rename(LIST, Some("Saturday"), " Saturday ").await;
    assert!(fixture.worker.custom_lists.pending.is_empty());
    fixture.rename(LIST, Some("Saturday"), "saturday").await;
    assert_eq!(fixture.worker.custom_lists.pending.len(), 1);
    fixture.handle_list_change_completion().await;
    let labels = fake.labels.lock().unwrap();
    assert_eq!(labels.len(), 1);
    assert_eq!(labels[0].name, "saturday");
}

#[tokio::test]
async fn a_colour_alone_rewrites_the_definition_and_waits_for_the_committed_colour() {
    let fake = FakeWriter::accepting();
    let original = ListSpec {
        color: Some(1),
        order: Some(4),
        ..SATURDAY
    };
    let mut fixture = Fixture::with_catalog(&[&original], &fake, &[]).await;

    fixture
        .rename_in_color(LIST, Some("Saturday"), "Saturday", Some(6))
        .await;
    assert_eq!(fixture.worker.custom_lists.pending.len(), 1);
    fixture.handle_list_change_completion().await;
    let sent = fake.labels.lock().unwrap().clone();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].name, "Saturday");
    assert_eq!(sent[0].color, Some(6));
    assert_eq!(sent[0].order_index, Some(4));
    let pending = lists(&fixture.events).into_iter().flatten().last().unwrap();
    assert_eq!(pending[0].pending_rename.as_deref(), Some("Saturday"));
    assert!(rename_results(&fixture).is_empty());

    fixture.commit_catalog(2, &[&original]).await;
    assert!(fixture.worker.refresh_custom_lists().await);
    assert!(
        rename_results(&fixture).is_empty(),
        "the name alone must not confirm a colour change"
    );

    let recoloured = ListSpec {
        color: Some(6),
        ..original
    };
    fixture.commit_catalog(3, &[&recoloured]).await;
    assert!(fixture.worker.refresh_custom_lists().await);
    assert_eq!(
        rename_results(&fixture),
        [(
            LIST.into(),
            "Saturday".into(),
            "Saturday".into(),
            ListChangeOutcome::Confirmed
        )]
    );
    assert_eq!(fake.labels.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_name_and_colour_are_written_together_and_both_must_be_committed() {
    let fake = FakeWriter::accepting();
    let original = ListSpec {
        color: Some(1),
        ..SATURDAY
    };
    let mut fixture = Fixture::with_catalog(&[&original], &fake, &[]).await;
    fixture
        .rename_in_color(LIST, Some("Saturday"), RENAMED, Some(4))
        .await;
    fixture.handle_list_change_completion().await;
    {
        let sent = fake.labels.lock().unwrap();
        assert_eq!((sent[0].name.as_str(), sent[0].color), (RENAMED, Some(4)));
    }
    let name_only = ListSpec {
        name: RENAMED,
        ..original
    };
    fixture.commit_catalog(2, &[&name_only]).await;
    assert!(fixture.worker.refresh_custom_lists().await);
    assert!(rename_results(&fixture).is_empty());
    let both = ListSpec {
        name: RENAMED,
        color: Some(4),
        ..original
    };
    fixture.commit_catalog(3, &[&both]).await;
    assert!(fixture.worker.refresh_custom_lists().await);
    assert_eq!(
        rename_results(&fixture),
        [result(ListChangeOutcome::Confirmed)]
    );
}

#[tokio::test]
async fn an_unchanged_name_and_colour_send_nothing_and_a_missing_colour_keeps_the_stored_one() {
    let fake = FakeWriter::accepting();
    let original = ListSpec {
        color: Some(9),
        ..SATURDAY
    };
    let mut fixture = Fixture::with_catalog(&[&original], &fake, &[]).await;
    fixture
        .rename_in_color(LIST, Some("Saturday"), "Saturday", Some(9))
        .await;
    fixture
        .rename_in_color(LIST, Some("Saturday"), "Saturday", None)
        .await;
    assert!(fixture.worker.custom_lists.pending.is_empty());
    assert!(fake.labels.lock().unwrap().is_empty());
    assert!(rename_results(&fixture).is_empty());

    fixture.rename(LIST, Some("Saturday"), RENAMED).await;
    fixture.handle_list_change_completion().await;
    assert_eq!(fake.labels.lock().unwrap()[0].color, Some(9));
}

#[tokio::test]
async fn a_colour_outside_the_shared_palette_is_refused_without_a_write() {
    let fake = FakeWriter::accepting();
    let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[]).await;
    for color in [0, 10, 20, 21, -1, 99] {
        fixture
            .rename_in_color(LIST, Some("Saturday"), "Saturday", Some(color))
            .await;
        assert_eq!(
            rename_results(&fixture),
            [(
                LIST.into(),
                "Saturday".into(),
                "Saturday".into(),
                ListChangeOutcome::Rejected
            )],
            "colour {color}"
        );
    }
    assert!(fake.labels.lock().unwrap().is_empty());
    assert!(fixture.worker.custom_lists.pending.is_empty());
}

#[tokio::test]
async fn rename_rechecks_the_confirmed_raw_name_and_validates_the_requested_name() {
    let fake = FakeWriter::accepting();
    let other = ListSpec {
        id: OTHER_LIST,
        name: "Sunday",
        immutable: true,
        ..SATURDAY
    };
    let mut fixture = Fixture::with_catalog(&[&SATURDAY, &other], &fake, &[]).await;
    fixture.rename(LIST, Some(" Saturday"), RENAMED).await;
    assert_eq!(
        rename_results(&fixture),
        [(
            LIST.into(),
            " Saturday".into(),
            RENAMED.into(),
            ListChangeOutcome::Unavailable
        )]
    );
    fixture.rename(LIST, Some("Saturday"), "sUnDaY ").await;
    assert_eq!(rename_results(&fixture)[0].3, ListChangeOutcome::NameTaken);
    fixture.rename(LIST, Some("Saturday"), " \t ").await;
    assert_eq!(rename_results(&fixture)[0].3, ListChangeOutcome::Rejected);
    fixture
        .rename(LIST, Some("Saturday"), &"字".repeat(26))
        .await;
    assert_eq!(rename_results(&fixture)[0].3, ListChangeOutcome::Rejected);
    fixture.rename(OTHER_LIST, Some("Sunday"), "Friday").await;
    assert_eq!(
        rename_results(&fixture)[0].3,
        ListChangeOutcome::Unavailable
    );
    assert!(fake.labels.lock().unwrap().is_empty());
}

#[tokio::test]
async fn an_unnamed_list_can_be_renamed_without_an_expected_name() {
    let fake = FakeWriter::accepting();
    let unnamed = ListSpec {
        name: "",
        ..SATURDAY
    };
    let mut fixture = Fixture::with_catalog(&[&unnamed], &fake, &[]).await;
    fixture.rename(LIST, None, RENAMED).await;
    assert_eq!(fixture.worker.custom_lists.pending.len(), 1);
    fixture.handle_list_change_completion().await;
    assert_eq!(fake.labels.lock().unwrap()[0].name, RENAMED);
}

#[tokio::test]
async fn an_ack_and_another_name_do_not_confirm_a_rename() {
    let fake = FakeWriter::accepting();
    let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[]).await;
    fixture.rename(LIST, Some("Saturday"), RENAMED).await;
    assert_eq!(fixture.worker.custom_lists.pending.len(), 1);
    fixture.handle_list_change_completion().await;
    assert!(rename_results(&fixture).is_empty());

    let changed_elsewhere = ListSpec {
        name: "Monday",
        ..SATURDAY
    };
    fixture.commit_catalog(2, &[&changed_elsewhere]).await;
    assert!(fixture.worker.refresh_custom_lists().await);
    assert!(rename_results(&fixture).is_empty());
    assert_eq!(fixture.worker.custom_lists.pending.len(), 1);

    let renamed = ListSpec {
        name: RENAMED,
        ..SATURDAY
    };
    fixture.commit_catalog(3, &[&renamed]).await;
    assert!(fixture.worker.refresh_custom_lists().await);
    assert_eq!(
        rename_results(&fixture),
        [result(ListChangeOutcome::Confirmed)]
    );
    assert_eq!(fake.labels.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn disappearance_or_loss_of_editability_ends_a_rename_without_retrying() {
    for disappears in [true, false] {
        let fake = FakeWriter::accepting();
        let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[]).await;
        fixture.rename(LIST, Some("Saturday"), RENAMED).await;
        assert_eq!(fixture.worker.custom_lists.pending.len(), 1);
        let locked = ListSpec {
            name: RENAMED,
            immutable: true,
            ..SATURDAY
        };
        let specs = [&locked];
        fixture
            .commit_catalog(2, if disappears { &[] } else { &specs })
            .await;
        fixture.handle_list_change_completion().await;
        assert_eq!(
            rename_results(&fixture),
            [result(ListChangeOutcome::Unavailable)]
        );
        assert_eq!(fake.labels.lock().unwrap().len(), 1);
    }
}

#[tokio::test]
async fn ambiguous_rename_results_do_not_resend_and_only_the_original_scope_can_confirm() {
    let results: [fn() -> LabelWriteResult; 3] = [
        || Ok(LabelWriteOutcome::SyncPending),
        || Err(AppStateError::StaleConnection),
        iq_timeout_after_send,
    ];
    for sdk_result in results {
        let fake = FakeWriter::accepting();
        *fake.result.lock().unwrap() = sdk_result;
        let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[]).await;
        fixture.rename(LIST, Some("Saturday"), RENAMED).await;
        assert_eq!(fixture.worker.custom_lists.pending.len(), 1);
        fixture.handle_list_change_completion().await;
        assert!(rename_results(&fixture).is_empty());
        fake.scope_withdrawal.notify();
        let renamed = ListSpec {
            name: RENAMED,
            ..SATURDAY
        };
        fixture.commit_catalog(2, &[&renamed]).await;
        assert!(fixture.worker.refresh_custom_lists().await);
        assert!(rename_results(&fixture).is_empty());
        assert_eq!(fixture.worker.custom_lists.pending.len(), 1);
        assert_eq!(fake.labels.lock().unwrap().len(), 1);
    }
}

#[tokio::test]
async fn changing_accounts_drops_the_pending_rename_and_ignores_a_late_result() {
    let fake = FakeWriter::held();
    let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[]).await;
    fixture.rename(LIST, Some("Saturday"), RENAMED).await;
    assert_eq!(fixture.worker.custom_lists.pending.len(), 1);
    fixture
        .turns_until("rename dispatched", |_| {
            !fake.labels.lock().unwrap().is_empty()
        })
        .await;
    fixture
        .worker
        .handle_command(Command::ForgetPendingListChanges)
        .await;
    assert!(fixture.worker.custom_lists.pending.is_empty());
    let renamed = ListSpec {
        name: RENAMED,
        ..SATURDAY
    };
    fixture.commit_catalog(2, &[&renamed]).await;
    fake.release();
    fixture.handle_list_change_completion().await;
    assert!(rename_results(&fixture).is_empty());
    assert_eq!(fake.labels.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn rename_and_delete_exclude_each_other_and_reserve_the_new_name() {
    let fake = FakeWriter::held();
    let other = ListSpec {
        id: OTHER_LIST,
        name: "Monday",
        ..SATURDAY
    };
    let mut fixture = Fixture::with_catalog(&[&SATURDAY, &other], &fake, &[NEW_CHAT]).await;
    fixture.rename(LIST, Some("Saturday"), RENAMED).await;
    assert_eq!(fixture.worker.custom_lists.pending.len(), 1);
    fixture.rename(LIST, Some("Saturday"), "Tuesday").await;
    fixture.rename(OTHER_LIST, Some("Monday"), RENAMED).await;
    fixture
        .worker
        .handle_command(Command::CreateList {
            name: RENAMED.into(),
            color: None,
            then_add: None,
        })
        .await;
    let mut outcomes = Vec::new();
    for event in fixture.events.try_iter() {
        match event {
            Event::CustomListRename { outcome, .. } | Event::CustomListCreation { outcome, .. } => {
                outcomes.push(outcome)
            }
            _ => {}
        }
    }
    assert_eq!(
        outcomes,
        [
            ListChangeOutcome::Unavailable,
            ListChangeOutcome::NameTaken,
            ListChangeOutcome::NameTaken
        ]
    );
    fixture.delete(LIST).await;
    fixture
        .worker
        .handle_command(Command::DeleteList {
            list: OTHER_LIST.into(),
            list_name: "Monday".into(),
            confirmed_name: Some("Monday".into()),
        })
        .await;
    fixture.rename(OTHER_LIST, Some("Monday"), "Tuesday").await;
    assert_eq!(
        rename_results(&fixture)[0].3,
        ListChangeOutcome::Unavailable
    );
    fixture.add(NEW_CHAT, LIST).await;
    fixture
        .turns_until(
            "rename, deletion and membership sent to separate keys",
            |_| {
                fake.labels.lock().unwrap().len() == 1
                    && fake.deletions.lock().unwrap().len() == 1
                    && fake.calls().len() == 1
            },
        )
        .await;
    assert_eq!(*fake.deletions.lock().unwrap(), [OTHER_LIST]);
}
