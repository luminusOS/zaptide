use super::*;

const RENAMED: &str = "Sunday";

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
        self.worker
            .handle_command(Command::RenameList {
                list: list.into(),
                list_name: expected.unwrap_or("Unnamed list").into(),
                expected_name: expected.map(str::to_owned),
                name: name.into(),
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
