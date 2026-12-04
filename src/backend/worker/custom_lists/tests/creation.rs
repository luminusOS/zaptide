//! Creating a custom list. Same harness as the membership tests: a real
//! temporary SQLite device store, a fake sender in place of the SDK call, and
//! a projection that only a committed snapshot or patch changes.

use super::*;

const SUNDAY: &str = "Sunday";

type Creation<'a> = (
    &'a str,
    ListChangeOutcome,
    Option<&'a str>,
    Option<ListChangeOutcome>,
);

fn creations(told: &[Told]) -> Vec<Creation<'_>> {
    told.iter()
        .filter_map(|event| match event {
            Told::Creation {
                name,
                outcome,
                chat,
                added,
                ..
            } => Some((&**name, *outcome, chat.as_deref(), *added)),
            _ => None,
        })
        .collect()
}

impl FakeWriter {
    fn labels(&self) -> Vec<ChatLabel> {
        self.labels.lock().unwrap().clone()
    }
}

impl Fixture {
    async fn create(&mut self, name: &str, then_add: Option<&str>) {
        self.create_in_color(name, None, then_add).await;
    }

    async fn create_in_color(&mut self, name: &str, color: Option<i32>, then_add: Option<&str>) {
        self.worker
            .handle_command(Command::CreateList {
                name: name.into(),
                color,
                then_add: then_add.map(str::to_owned),
            })
            .await;
    }

    fn floor(&self) -> i32 {
        self.worker.archive.custom_list_id_floor().unwrap()
    }

    /// The definition the worker sent, as a catalog entry the projection can
    /// commit.
    fn committed_as_sent(label: &ChatLabel) -> ListSpec<'_> {
        ListSpec {
            id: &label.id,
            name: &label.name,
            custom: true,
            immutable: false,
            members: &[],
            color: label.color,
            order: label.order_index,
        }
    }
}

async fn sent_once(fake: &FakeWriter, fixture: &mut Fixture) -> ChatLabel {
    fixture
        .turns_until("the label is sent", |_| !fake.labels().is_empty())
        .await;
    assert_eq!(fake.labels().len(), 1);
    fake.labels().remove(0)
}

#[tokio::test]
async fn a_new_list_is_written_as_an_active_custom_list_with_a_trimmed_name() {
    let fake = FakeWriter::accepting();
    let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[]).await;

    fixture.create("  Sunday  ", None).await;
    let label = sent_once(&fake, &mut fixture).await;

    assert_eq!(label.id, "100");
    assert_eq!(label.name, SUNDAY);
    assert_eq!(label.list_type, Some(5));
    assert_eq!(label.is_active, Some(true));
    assert!(
        label
            .color
            .is_some_and(|color| crate::model::list_color::LIST_COLORS.contains(&color))
    );
    assert_eq!(label.order_index, None);
    assert_eq!(label.is_immutable, None);
    assert_eq!(label.predefined_id, None);
    assert_eq!(fixture.worker.custom_lists.pending.len(), 1);
    assert!(fake.calls().is_empty() && fake.deletions.lock().unwrap().is_empty());
}

#[tokio::test]
async fn the_identifier_is_above_the_view_the_floor_and_the_minimum() {
    type Case<'a> = (&'a [(&'a str, bool)], i32, &'a str);
    let cases: [Case; 5] = [
        (&[], 0, "100"),
        (&[("7", true), ("99", true)], 0, "100"),
        (&[("150", true), ("-1004", true), ("abc", true)], 0, "151"),
        (&[("150", true)], 400, "401"),
        (&[("0100", true)], 0, "101"),
    ];
    for (ids, floor, expected) in cases {
        let fake = FakeWriter::accepting();
        let specs: Vec<_> = ids
            .iter()
            .map(|(id, custom)| ListSpec {
                id,
                custom: *custom,
                members: &[],
                ..SATURDAY
            })
            .collect();
        let refs: Vec<_> = specs.iter().collect();
        let mut fixture = Fixture::with_catalog(&refs, &fake, &[]).await;
        if floor > 0 {
            fixture
                .worker
                .archive
                .reserve_custom_list_id(floor)
                .unwrap();
        }
        fixture.create(SUNDAY, None).await;
        let label = sent_once(&fake, &mut fixture).await;
        assert_eq!(label.id, expected, "{ids:?} with floor {floor}");
    }
}

#[tokio::test]
async fn the_identifier_is_reserved_before_the_write_even_if_the_write_never_completes() {
    let fake = FakeWriter::held();
    let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[]).await;
    assert_eq!(fixture.floor(), 0);

    fixture.create(SUNDAY, None).await;
    fixture
        .turns_until("the write is in flight", |_| !fake.labels().is_empty())
        .await;

    assert_eq!(
        fixture.floor(),
        100,
        "the floor must be saved before the send"
    );
}

#[tokio::test]
async fn a_failed_write_burns_its_identifier_and_the_next_list_gets_a_new_one() {
    let fake = FakeWriter::rejecting();
    let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[]).await;
    fixture.create(SUNDAY, None).await;
    fixture.handle_list_change_completion().await;
    assert_eq!(
        creations(&told(&fixture.events)),
        [(SUNDAY, ListChangeOutcome::Rejected, None, None)]
    );
    assert_eq!(fixture.floor(), 100);

    fixture.create("Monday", None).await;
    fixture.handle_list_change_completion().await;

    let ids: Vec<_> = fake.labels().into_iter().map(|label| label.id).collect();
    assert_eq!(ids, ["100", "101"]);
}

#[tokio::test]
async fn the_identifier_of_a_deleted_list_is_not_reused() {
    let fake = FakeWriter::accepting();
    let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[]).await;
    fixture.create(SUNDAY, None).await;
    let label = sent_once(&fake, &mut fixture).await;
    fixture
        .commit_catalog(2, &[&SATURDAY, &Fixture::committed_as_sent(&label)])
        .await;
    fixture
        .turns_until("the list is confirmed", |f| {
            f.worker.custom_lists.pending.is_empty()
        })
        .await;
    fixture.commit_catalog(3, &[&SATURDAY]).await;
    assert!(fixture.worker.refresh_custom_lists().await);

    fixture.create("Monday", None).await;
    fixture
        .turns_until("the second label is sent", |_| fake.labels().len() == 2)
        .await;

    assert_eq!(fake.labels()[1].id, "101");
}

#[tokio::test]
async fn an_unreadable_floor_blocks_creation_instead_of_restarting_the_numbering() {
    let fake = FakeWriter::accepting();
    let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[]).await;
    fixture
        .worker
        .archive
        .set_meta("custom_list_id_floor", "garbled")
        .unwrap();

    fixture.create(SUNDAY, None).await;

    assert_eq!(
        creations(&told(&fixture.events)),
        [(SUNDAY, ListChangeOutcome::Unavailable, None, None)]
    );
    assert!(fake.labels().is_empty() && fixture.worker.custom_lists.pending.is_empty());
}

#[tokio::test]
async fn an_exhausted_identifier_range_writes_nothing() {
    let fake = FakeWriter::accepting();
    let last = ListSpec {
        id: "2147483647",
        members: &[],
        ..SATURDAY
    };
    let mut fixture = Fixture::with_catalog(&[&last], &fake, &[]).await;

    fixture.create(SUNDAY, None).await;

    assert_eq!(
        creations(&told(&fixture.events)),
        [(SUNDAY, ListChangeOutcome::Unavailable, None, None)]
    );
    assert!(fake.labels().is_empty());
    assert_eq!(fixture.floor(), 0);
}

#[tokio::test]
async fn the_colour_is_the_least_used_permitted_one_and_the_position_goes_last() {
    let coloured = |id, color, order| ListSpec {
        id,
        name: id,
        color,
        order,
        members: &[],
        ..SATURDAY
    };
    let specs = [
        coloured("a", Some(1), Some(3)),
        coloured("b", Some(1), None),
        coloured("c", Some(2), Some(9)),
        coloured("d", Some(0), Some(4)),
        coloured("e", None, None),
        coloured("f", Some(10), None),
    ];
    let refs: Vec<_> = specs.iter().collect();
    let fake = FakeWriter::accepting();
    let mut fixture = Fixture::with_catalog(&refs, &fake, &[]).await;

    fixture.create(SUNDAY, None).await;
    let label = sent_once(&fake, &mut fixture).await;

    assert_eq!(label.color, Some(3));
    assert_eq!(label.order_index, Some(10));
}

#[tokio::test]
async fn a_requested_colour_is_written_and_only_that_colour_confirms_the_list() {
    let used = ListSpec {
        color: Some(6),
        ..SATURDAY
    };
    let fake = FakeWriter::accepting();
    let mut fixture = Fixture::with_catalog(&[&used], &fake, &[]).await;

    fixture.create_in_color(SUNDAY, Some(6), None).await;
    let label = sent_once(&fake, &mut fixture).await;
    assert_eq!(label.color, Some(6), "the allocator overrode the choice");

    let other_colour = ListSpec {
        color: Some(7),
        ..Fixture::committed_as_sent(&label)
    };
    fixture.commit_catalog(2, &[&used, &other_colour]).await;
    fixture
        .turns_until("the clash is reported", |f| {
            f.worker.custom_lists.pending.is_empty()
        })
        .await;
    assert_eq!(
        creations(&told(&fixture.events)),
        [(SUNDAY, ListChangeOutcome::Conflict, None, None)]
    );

    let fake = FakeWriter::accepting();
    let mut fixture = Fixture::with_catalog(&[&used], &fake, &[]).await;
    fixture.create_in_color(SUNDAY, Some(6), None).await;
    let label = sent_once(&fake, &mut fixture).await;
    fixture
        .commit_catalog(2, &[&used, &Fixture::committed_as_sent(&label)])
        .await;
    fixture
        .turns_until("the commit confirms the list", |f| {
            f.worker.custom_lists.pending.is_empty()
        })
        .await;
    assert_eq!(
        creations(&told(&fixture.events)),
        [(SUNDAY, ListChangeOutcome::Confirmed, None, None)]
    );
}

#[tokio::test]
async fn a_colour_outside_the_shared_palette_is_refused_before_an_identifier_is_reserved() {
    let fake = FakeWriter::accepting();
    let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[]).await;
    for color in [0, 10, 20, 21, -1, 99] {
        fixture.create_in_color(SUNDAY, Some(color), None).await;
        assert_eq!(
            creations(&told(&fixture.events)),
            [(SUNDAY, ListChangeOutcome::Rejected, None, None)],
            "colour {color}"
        );
    }
    assert!(fake.labels().is_empty());
    assert!(fixture.worker.custom_lists.pending.is_empty());
    assert_eq!(fixture.floor(), 0);
}

#[tokio::test]
async fn names_that_are_empty_too_long_or_taken_are_never_sent() {
    let fake = FakeWriter::held();
    let locked = ListSpec {
        id: "locked",
        name: "Locked",
        immutable: true,
        members: &[],
        ..SATURDAY
    };
    let built_in = ListSpec {
        id: "built-in",
        name: "Favourites",
        custom: false,
        members: &[],
        ..SATURDAY
    };
    let mut fixture = Fixture::with_catalog(&[&SATURDAY, &locked, &built_in], &fake, &[]).await;
    let too_long = "a".repeat(26);
    let attempts = [
        ("", ListChangeOutcome::Rejected),
        ("   ", ListChangeOutcome::Rejected),
        (too_long.as_str(), ListChangeOutcome::Rejected),
        ("saturday", ListChangeOutcome::NameTaken),
        ("  SATURDAY ", ListChangeOutcome::NameTaken),
        ("locked", ListChangeOutcome::NameTaken),
    ];
    for (name, outcome) in attempts {
        fixture.create(name, None).await;
        assert_eq!(
            creations(&told(&fixture.events)),
            [(name.trim(), outcome, None, None)],
            "{name:?}"
        );
    }
    assert!(fake.labels().is_empty());
    assert!(fixture.worker.custom_lists.pending.is_empty());
    assert_eq!(fixture.floor(), 0, "a refused name reserved an identifier");
}

#[tokio::test]
async fn the_length_limit_counts_characters_and_accepts_exactly_the_limit() {
    let fake = FakeWriter::held();
    let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[]).await;

    fixture.create(&"é".repeat(25), None).await;
    fixture
        .turns_until("the label is sent", |_| !fake.labels().is_empty())
        .await;

    assert_eq!(fake.labels()[0].name.chars().count(), 25);
}

#[tokio::test]
async fn an_accepted_request_is_not_a_created_list_until_the_projection_shows_it() {
    let outcomes: [fn() -> LabelWriteResult; 4] = [
        || Ok(LabelWriteOutcome::Synced),
        || Ok(LabelWriteOutcome::SyncPending),
        || Err(AppStateError::StaleConnection),
        iq_timeout_after_send,
    ];
    for result in outcomes {
        let fake = FakeWriter::accepting();
        *fake.result.lock().unwrap() = result;
        let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[]).await;
        fixture.create(SUNDAY, None).await;
        let label = sent_once(&fake, &mut fixture).await;
        fixture.turns(3 * REREAD_TICKS).await;
        let waiting = told(&fixture.events);
        assert!(creations(&waiting).is_empty(), "{waiting:?}");
        assert_eq!(fixture.worker.custom_lists.pending.len(), 1);
        assert_eq!(fake.labels().len(), 1, "a tick or a reply sent it again");

        fixture
            .commit_catalog(2, &[&SATURDAY, &Fixture::committed_as_sent(&label)])
            .await;
        fixture
            .turns_until("the commit confirms the list", |f| {
                f.worker.custom_lists.pending.is_empty()
            })
            .await;
        let confirmed = told(&fixture.events);
        assert_eq!(
            creations(&confirmed),
            [(SUNDAY, ListChangeOutcome::Confirmed, None, None)]
        );
        assert!(
            last_catalog(&confirmed)
                .is_some_and(|lists| lists.iter().any(|list| list.0 == label.id && list.4))
        );
        assert_eq!(fake.labels().len(), 1);
    }
}

#[tokio::test]
async fn the_same_identifier_with_another_definition_is_a_conflict_without_a_resend() {
    let others: [fn(&ChatLabel) -> ListSpec<'_>; 3] = [
        |label| ListSpec {
            name: "Written elsewhere",
            ..Fixture::committed_as_sent(label)
        },
        |label| ListSpec {
            color: Some(label.color.unwrap() % 19 + 1),
            ..Fixture::committed_as_sent(label)
        },
        |label| ListSpec {
            immutable: true,
            ..Fixture::committed_as_sent(label)
        },
    ];
    for other in others {
        let fake = FakeWriter::accepting();
        let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[]).await;
        fixture.create(SUNDAY, None).await;
        let label = sent_once(&fake, &mut fixture).await;
        told(&fixture.events);

        fixture
            .commit_catalog(2, &[&SATURDAY, &other(&label)])
            .await;
        fixture
            .turns_until("the clash is reported", |f| {
                f.worker.custom_lists.pending.is_empty()
            })
            .await;

        assert_eq!(
            creations(&told(&fixture.events)),
            [(SUNDAY, ListChangeOutcome::Conflict, None, None)]
        );
        fixture.turns(3 * REREAD_TICKS).await;
        assert_eq!(fake.labels().len(), 1);
    }
}

#[tokio::test]
async fn a_second_creation_with_the_same_name_is_refused_while_the_first_is_pending() {
    let fake = FakeWriter::held();
    let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[]).await;
    fixture.create(SUNDAY, None).await;
    fixture.create(" sunday", None).await;
    assert_eq!(
        creations(&told(&fixture.events)),
        [(
            SUNDAY.to_lowercase().as_str(),
            ListChangeOutcome::NameTaken,
            None,
            None
        )]
    );
    fixture.create("Monday", None).await;
    fixture
        .turns_until("both labels are sent", |_| fake.labels().len() == 2)
        .await;

    let ids: Vec<_> = fake.labels().into_iter().map(|label| label.id).collect();
    assert_eq!(ids, ["100", "101"]);
}

#[tokio::test]
async fn a_chat_is_added_only_after_the_new_list_is_confirmed_and_one_event_reports_both() {
    let fake = FakeWriter::accepting();
    let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[NEW_CHAT]).await;
    fixture.create(SUNDAY, Some(NEW_CHAT)).await;
    let label = sent_once(&fake, &mut fixture).await;
    fixture.turns(3 * REREAD_TICKS).await;
    assert!(
        fake.calls().is_empty(),
        "the chat was added to a list that is not confirmed"
    );
    assert!(creations(&told(&fixture.events)).is_empty());

    let created = Fixture::committed_as_sent(&label);
    fixture.commit_catalog(2, &[&SATURDAY, &created]).await;
    fixture
        .turns_until("the addition is sent", |_| !fake.calls().is_empty())
        .await;
    assert_eq!(fake.calls(), [(label.id.clone(), NEW_CHAT.to_owned())]);
    let sent = told(&fixture.events);
    assert!(
        creations(&sent).is_empty() && additions(&sent).is_empty(),
        "nothing is final before the member shows: {sent:?}"
    );

    fixture
        .commit_catalog(
            3,
            &[
                &SATURDAY,
                &ListSpec {
                    members: &[NEW_CHAT],
                    ..created
                },
            ],
        )
        .await;
    fixture
        .turns_until("the member is confirmed", |f| {
            f.worker.custom_lists.pending.is_empty()
        })
        .await;

    let done = told(&fixture.events);
    assert_eq!(
        creations(&done),
        [(
            SUNDAY,
            ListChangeOutcome::Confirmed,
            Some(NEW_CHAT),
            Some(ListChangeOutcome::Confirmed)
        )]
    );
    assert!(additions(&done).is_empty(), "a second toast would follow");
    assert_eq!(fake.calls().len(), 1);
}

#[tokio::test]
async fn continuation_never_writes_after_reconnect_before_disconnected() {
    assert_continuation_stops_after_confirmation(true).await;
}

#[tokio::test]
async fn rename_cannot_invalidate_a_queued_creation_continuation() {
    assert_rename_waits_for_creation_continuation(true).await;
}

#[tokio::test]
async fn rename_cannot_invalidate_a_pending_creation_continuation() {
    assert_rename_waits_for_creation_continuation(false).await;
}

async fn assert_rename_waits_for_creation_continuation(queued: bool) {
    let fake = FakeWriter::accepting();
    let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[NEW_CHAT]).await;
    fixture.create(SUNDAY, Some(NEW_CHAT)).await;
    let label = sent_once(&fake, &mut fixture).await;
    let created = Fixture::committed_as_sent(&label);
    fixture.commit_catalog(2, &[&SATURDAY, &created]).await;
    let client = fixture.worker.custom_lists.client.clone().unwrap();
    assert!(
        fixture
            .worker
            .update_custom_lists(&client, client.labels().view().await.unwrap())
            .await
    );
    assert_eq!(fixture.worker.custom_lists.follow_ups.len(), 1);
    let latest_rename_lock = |fixture: &Fixture| {
        fixture
            .events
            .try_iter()
            .filter_map(|event| match event {
                Event::CustomLists(Some(lists)) => lists
                    .into_iter()
                    .find(|list| list.id == label.id)
                    .map(|list| list.pending_creation_add),
                _ => None,
            })
            .last()
    };
    assert_eq!(
        latest_rename_lock(&fixture),
        Some(true),
        "the queued continuation disables rename"
    );
    if !queued {
        fixture.worker.start_follow_ups().await;
        fixture
            .turns_until("the continuation has sent its association", |_| {
                !fake.calls().is_empty()
            })
            .await;
        assert!(
            fixture
                .worker
                .custom_lists
                .pending
                .iter()
                .any(|change| matches!(change.target, ListChangeTarget::Created { .. }))
        );
        assert_eq!(
            latest_rename_lock(&fixture),
            Some(true),
            "the dispatched continuation still disables rename"
        );
    }

    let rename_target = || ListChangeTarget::Rename {
        batch: None,
        expected_name: Some(SUNDAY.into()),
        name: "Monday".into(),
        color: None,
    };
    fixture
        .worker
        .start_list_change(rename_target(), label.id.clone(), SUNDAY.into())
        .await;
    let rename_admitted = fixture
        .worker
        .custom_lists
        .pending
        .iter()
        .any(|change| matches!(change.target, ListChangeTarget::Rename { .. }));
    if queued {
        fixture.worker.start_follow_ups().await;
        fixture
            .turns_until("the continuation has sent its association", |_| {
                !fake.calls().is_empty()
            })
            .await;
    }
    if rename_admitted {
        fixture
            .turns_until("the incorrect rename left the worker", |_| {
                fake.labels.lock().unwrap().len() == 2
            })
            .await;
    }
    let writes_before_settlement = fake.labels.lock().unwrap().len();
    fixture
        .commit_catalog(
            3,
            &[
                &SATURDAY,
                &ListSpec {
                    name: if writes_before_settlement == 2 {
                        "Monday"
                    } else {
                        SUNDAY
                    },
                    members: &[NEW_CHAT],
                    ..created
                },
            ],
        )
        .await;
    assert!(fixture.worker.refresh_custom_lists().await);
    let events = told(&fixture.events);
    assert_eq!(
        (writes_before_settlement, creations(&events)),
        (
            1,
            vec![(
                SUNDAY,
                ListChangeOutcome::Confirmed,
                Some(NEW_CHAT),
                Some(ListChangeOutcome::Confirmed)
            )]
        ),
        "a rename during the continuation can make a synced membership look unconfirmed"
    );
    fixture
        .worker
        .change_list(rename_target(), label.id.clone(), SUNDAY.into())
        .await;
    fixture
        .turns_until("rename is allowed after the continuation settles", |_| {
            fake.labels.lock().unwrap().len() == 2
        })
        .await;
    assert_eq!(fake.labels.lock().unwrap()[1].name, "Monday");
}

#[tokio::test]
async fn continuation_never_writes_to_a_replaced_definition() {
    assert_continuation_stops_after_confirmation(false).await;
}

#[test]
fn definition_identity_ignores_only_the_action_timestamp() {
    let mut confirmed = ChatLabel::custom("100", SUNDAY);
    confirmed.color = Some(1);
    confirmed.order_index = Some(3);
    let mut observed = confirmed.clone();
    observed.action_timestamp_ms = Some(99);
    assert!(same_definition(&confirmed, &observed));
    observed.order_index = Some(4);
    assert!(!same_definition(&confirmed, &observed));
    observed.order_index = confirmed.order_index;
    observed.color = Some(2);
    assert!(!same_definition(&confirmed, &observed));
}

async fn assert_continuation_stops_after_confirmation(reconnect: bool) {
    let fake = FakeWriter::accepting();
    let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[NEW_CHAT]).await;
    fixture.create(SUNDAY, Some(NEW_CHAT)).await;
    let label = sent_once(&fake, &mut fixture).await;
    let created = Fixture::committed_as_sent(&label);
    fixture.commit_catalog(2, &[&SATURDAY, &created]).await;
    let client = fixture.worker.custom_lists.client.clone().unwrap();
    assert!(
        fixture
            .worker
            .update_custom_lists(&client, client.labels().view().await.unwrap())
            .await
    );
    assert_eq!(fixture.worker.custom_lists.follow_ups.len(), 1);
    assert!(creations(&told(&fixture.events)).is_empty());

    let replacement_scope = whatsapp_rust::wacore::runtime::ShutdownNotifier::new();
    if reconnect {
        fake.scope_withdrawal.notify();
        fixture.worker.custom_lists.withdrawal = Some(replacement_scope.subscribe());
    } else {
        fixture
            .commit_catalog(
                3,
                &[
                    &SATURDAY,
                    &ListSpec {
                        name: "Replacement",
                        ..created
                    },
                ],
            )
            .await;
    }
    assert!(fixture.worker.status.is_connected());
    fixture.worker.start_follow_ups().await;
    if !fixture.worker.custom_lists.pending.is_empty() {
        fixture
            .turns_until("the unsafe dispatch or the partial result", |fixture| {
                !fake.calls().is_empty() || fixture.worker.custom_lists.pending.is_empty()
            })
            .await;
    }

    let reported = told(&fixture.events);
    assert!(
        fake.calls().is_empty(),
        "an unsafe second patch was sent: {:?}",
        fake.calls()
    );
    assert_eq!(
        creations(&reported),
        [(
            SUNDAY,
            ListChangeOutcome::Confirmed,
            Some(NEW_CHAT),
            Some(ListChangeOutcome::Unavailable)
        )],
        "the second step must end as partial success without dispatch"
    );
    assert!(fake.deletions.lock().unwrap().is_empty());
    assert_eq!(fake.labels.lock().unwrap().len(), 1);
    assert!(fixture.worker.custom_lists.pending.is_empty());
}

#[tokio::test]
async fn continuation_cannot_confirm_membership_through_a_replacement_guard() {
    let fake = FakeWriter::accepting();
    let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[NEW_CHAT]).await;
    fixture.create(SUNDAY, Some(NEW_CHAT)).await;
    let label = sent_once(&fake, &mut fixture).await;
    let created = Fixture::committed_as_sent(&label);
    fixture.commit_catalog(2, &[&SATURDAY, &created]).await;
    fixture
        .turns_until("the association is in flight", |_| !fake.calls().is_empty())
        .await;
    fake.scope_withdrawal.notify();
    let replacement = whatsapp_rust::wacore::runtime::ShutdownNotifier::new();
    fixture.worker.custom_lists.withdrawal = Some(replacement.subscribe());
    fixture
        .commit_catalog(
            3,
            &[
                &SATURDAY,
                &ListSpec {
                    members: &[NEW_CHAT],
                    ..created
                },
            ],
        )
        .await;
    assert!(fixture.worker.refresh_custom_lists().await);

    assert_eq!(
        creations(&told(&fixture.events)),
        [(
            SUNDAY,
            ListChangeOutcome::Confirmed,
            Some(NEW_CHAT),
            Some(ListChangeOutcome::Unavailable)
        )]
    );
    assert_eq!(fake.calls(), [(label.id, NEW_CHAT.into())]);
    assert!(fake.deletions.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_creation_that_fails_never_adds_the_chat() {
    let fake = FakeWriter::rejecting();
    let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[NEW_CHAT]).await;
    fixture.create(SUNDAY, Some(NEW_CHAT)).await;
    fixture.handle_list_change_completion().await;

    assert_eq!(
        creations(&told(&fixture.events)),
        [(SUNDAY, ListChangeOutcome::Rejected, Some(NEW_CHAT), None)]
    );
    fixture.turns(3 * REREAD_TICKS).await;
    assert!(fake.calls().is_empty());
}

#[tokio::test]
async fn a_confirmed_list_with_a_failed_addition_is_reported_as_created_empty() {
    let fake = FakeWriter::accepting();
    let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[]).await;
    fixture.create(SUNDAY, Some(NEW_CHAT)).await;
    let label = sent_once(&fake, &mut fixture).await;
    fixture
        .commit_catalog(2, &[&SATURDAY, &Fixture::committed_as_sent(&label)])
        .await;
    fixture
        .turns_until("the creation is reported", |f| {
            f.worker.custom_lists.pending.is_empty()
        })
        .await;

    assert_eq!(
        creations(&told(&fixture.events)),
        [(
            SUNDAY,
            ListChangeOutcome::Confirmed,
            Some(NEW_CHAT),
            Some(ListChangeOutcome::Unavailable)
        )]
    );
    assert!(fake.calls().is_empty());
}

#[tokio::test]
async fn leaving_the_account_or_the_link_between_the_steps_drops_the_continuation() {
    for change in ["forget", "disconnect"] {
        let fake = FakeWriter::accepting();
        let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[NEW_CHAT]).await;
        fixture.create(SUNDAY, Some(NEW_CHAT)).await;
        let label = sent_once(&fake, &mut fixture).await;
        told(&fixture.events);
        if change == "forget" {
            fixture
                .worker
                .handle_command(Command::ForgetPendingListChanges)
                .await;
        } else {
            fixture.worker.set_status(LinkStatus::Disconnected {
                reason: "synthetic".into(),
            });
        }
        assert!(fixture.worker.custom_lists.pending.is_empty());

        fixture
            .commit_catalog(2, &[&SATURDAY, &Fixture::committed_as_sent(&label)])
            .await;
        fixture.worker.set_status(LinkStatus::Connected);
        fixture.turns(3 * REREAD_TICKS).await;

        let after = told(&fixture.events);
        assert!(creations(&after).is_empty(), "{change}: {after:?}");
        assert!(fake.calls().is_empty(), "{change}");
    }
}

#[tokio::test]
async fn nothing_is_created_without_a_connected_synced_session_and_a_live_guard() {
    let fake = FakeWriter::accepting();
    let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[]).await;
    let unavailable = [(SUNDAY, ListChangeOutcome::Unavailable, None, None)];

    fixture.rewrite_label_state("label_flags = label_flags & ~1");
    fixture.create(SUNDAY, None).await;
    assert_eq!(
        creations(&told(&fixture.events)),
        unavailable,
        "partial projection"
    );
    fixture.rewrite_label_state("label_flags = label_flags | 1");

    fixture.worker.set_status(LinkStatus::Connecting);
    fixture.create(SUNDAY, None).await;
    assert_eq!(
        creations(&told(&fixture.events)),
        unavailable,
        "not connected"
    );
    fixture.worker.set_status(LinkStatus::Connected);

    fixture.worker.custom_lists.writer = None;
    fixture.create(SUNDAY, None).await;
    assert_eq!(creations(&told(&fixture.events)), unavailable, "no guard");

    assert!(fake.labels().is_empty());
    assert!(fixture.worker.custom_lists.pending.is_empty());
    assert_eq!(fixture.floor(), 0);
}

#[tokio::test]
async fn another_accounts_store_is_never_written_to() {
    let fake = FakeWriter::accepting();
    let mut fixture = Fixture::new(OTHER_ACCOUNT, Some(&[MEMBER])).await;
    fixture.worker.custom_lists.writer = Some(fake.sender());
    fixture.connect().await;
    told(&fixture.events);
    fixture.start_bot_like_the_worker();
    fixture.worker.set_status(LinkStatus::Connected);

    fixture.create(SUNDAY, None).await;

    assert_eq!(
        creations(&told(&fixture.events)),
        [(SUNDAY, ListChangeOutcome::Unavailable, None, None)]
    );
    assert!(fake.labels().is_empty());
    assert_eq!(fixture.floor(), 0);
}

/// The SDK encodes `write_label` as a `label_edit` mutation whose
/// `LabelEditAction` copies these fields. Applying that patch through the
/// SDK's own processor shows what the projection makes of the definition the
/// worker hands over.
#[tokio::test]
async fn the_written_definition_becomes_a_confirmed_custom_list_in_the_sqlite_projection() {
    use whatsapp_rust::{
        wacore::appstate::{encode_record, expand_app_state_keys, schemas::LABEL_EDIT},
        waproto::codec::syncd_patch_decode,
    };

    let fake = FakeWriter::accepting();
    let ordered = ListSpec {
        order: Some(4),
        ..SATURDAY
    };
    let mut fixture = Fixture::with_catalog(&[&ordered], &fake, &[]).await;
    fixture.create(SUNDAY, None).await;
    let label = sent_once(&fake, &mut fixture).await;
    assert_eq!(label.order_index, Some(5));

    let mut value = wa::SyncActionValue::default();
    let edit = value.label_edit_action.get_or_insert_default();
    edit.name = Some(label.name.clone());
    edit.color = label.color;
    edit.predefined_id = label.predefined_id;
    edit.deleted = Some(false);
    edit.order_index = label.order_index;
    edit.is_active = label.is_active;
    assert_eq!(label.list_type, Some(5));
    edit.r#type = Some(wa::sync_action_value::label_edit_action::ListType::CUSTOM);
    value.timestamp = Some(1_800_000_000_000);
    let index = format!(r#"["label_edit","{}"]"#, label.id);
    let (mutation, _) = encode_record(
        wa::syncd_mutation::SyncdOperation::Set,
        index.as_bytes(),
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
    let mut version = wa::SyncdVersion::default();
    version.version = Some(base_version + 1);
    patch.version = version.into();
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

    let persisted = fixture.client.labels().view().await.unwrap();
    let stored = persisted
        .label(&label.id)
        .expect("the new list is persisted");
    assert_eq!(stored.list_type, Some(5));
    assert_eq!(stored.is_active, Some(true));
    assert_eq!(stored.color, label.color);
    assert_eq!(stored.order_index, Some(5));
    assert!(stored.is_custom());
    assert!(fixture.worker.refresh_custom_lists().await);
    assert_eq!(
        creations(&told(&fixture.events)),
        [(SUNDAY, ListChangeOutcome::Confirmed, None, None)]
    );
}
