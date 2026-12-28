use std::{collections::HashSet, hint::black_box, rc::Rc, sync::Arc};

use criterion::{BatchSize, BenchmarkId, Criterion, criterion_group, criterion_main};
use zaptide::{
    benchmark::{
        ACTIVE_MESSAGE_LIMIT, BatchChatResults, BatchOperation, BatchOutcome, CallOutcome, Chat,
        ChatKind, Content, Delivery, LastMessage, ListMembers, ListRow, ListSection, Media,
        MediaState, MentionCandidate, Message, NativeComposerState, PollState, QuickReply, Quoted,
        Reaction, SystemEvent, TemplateLink, TranscriptRow, active_mention_query, copied_text,
        encode_mentions, trim_message_window,
    },
    native_chat_list::{ArchiveFilter, ChatListFilters, ChatListProjection, MutedFilter},
    native_media::project_content,
};

fn chats(count: usize) -> Vec<Rc<Chat>> {
    (0..count)
        .map(|i| Rc::new(Chat::new(format!("fixture-{i}"), format!("Contact {i:05}"))))
        .collect()
}

fn mixed_chats(count: usize) -> Vec<Rc<Chat>> {
    let mut list = Vec::with_capacity(count + count / 20);
    for i in 0..count {
        let id = match i % 20 {
            0 => format!("120363{i:06}@newsletter"),
            1..=4 => format!("120363{i:06}@g.us"),
            _ => format!("55119{:08}@s.whatsapp.net", 10_000_000 + i),
        };
        let name = if i % 11 == 0 {
            format!("São Paulo Café Team {i:05}")
        } else if i % 5 == 0 {
            format!("Engineering Group {i:05}")
        } else {
            format!("Contact {i:05}")
        };
        let mut chat = Chat::new(id, name);
        chat.last_activity = 1_750_000_000 - (i as i64) * 60;
        if i % 7 == 0 {
            chat.unread = (i % 9 + 1) as u32;
        } else if i % 29 == 0 {
            chat.marked_unread = true;
        }
        if i % 40 == 1 {
            chat.pinned = true;
            chat.pinned_at = 1_750_000_000_000 - (i as i64) * 1_000;
        }
        if i % 13 == 0 {
            chat.archived = true;
        }
        if i % 9 == 0 {
            chat.muted_until = Some(0);
        }
        chat.last = Some(LastMessage {
            from_me: i % 2 == 0,
            sender: chat.id.clone(),
            sender_name: (chat.kind == ChatKind::Group).then(|| format!("Member {}", i % 17)),
            summary: if i % 15 == 0 {
                format!("Quarterly release checklist review #{i}")
            } else {
                format!("Latest synthetic preview message #{i}")
            },
            status: Delivery::Read,
        });
        list.push(Rc::new(chat));
        if i % 50 == 7 {
            list.push(Rc::clone(list.last().expect("pushed chat")));
        }
    }
    list
}

fn projections(c: &mut Criterion) {
    let mut group = c.benchmark_group("chat_list");
    for count in [1_000, 10_000] {
        let fixture = chats(count);
        group.bench_with_input(
            BenchmarkId::new("replace_snapshot", count),
            &fixture,
            |b, chats| {
                b.iter_batched(
                    || chats.clone(),
                    |snapshot| {
                        let mut projection = ChatListProjection::default();
                        projection.replace_shared_snapshot(snapshot);
                        black_box(projection)
                    },
                    BatchSize::SmallInput,
                )
            },
        );
        let mut projection = ChatListProjection::default();
        projection.replace_shared_snapshot(fixture);
        let last_id = format!("fixture-{}", count - 1);
        assert!(projection.select(&last_id));
        group.bench_with_input(
            BenchmarkId::new("select_last_id", count),
            &last_id,
            |b, id| b.iter(|| black_box(projection.select(black_box(id.as_str())))),
        );
        for query in ["Contact", "Contact 00042", "not found"] {
            projection.set_query(query);
            let expected = match query {
                "Contact" => count,
                "Contact 00042" => 1,
                _ => 0,
            };
            assert_eq!(projection.visible().count(), expected);
            group.bench_with_input(
                BenchmarkId::new(format!("search_{query}"), count),
                &projection,
                |b, projection| b.iter(|| black_box(projection.visible().count())),
            );
        }

        let mixed = mixed_chats(count);
        group.bench_with_input(
            BenchmarkId::new("replace_snapshot_mixed_pinned_and_duplicates", count),
            &mixed,
            |b, chats| {
                b.iter_batched(
                    || chats.clone(),
                    |snapshot| {
                        let mut projection = ChatListProjection::default();
                        projection.replace_shared_snapshot(snapshot);
                        black_box(projection)
                    },
                    BatchSize::SmallInput,
                )
            },
        );
    }

    let mixed_10k = mixed_chats(10_000);

    let mut unread_groups = ChatListProjection::default();
    unread_groups.replace_shared_snapshot(mixed_10k.clone());
    unread_groups.set_filters(ChatListFilters {
        unread_only: true,
        groups_only: true,
        ..Default::default()
    });
    assert!(unread_groups.visible().count() > 0);
    group.bench_function("filter_unread_groups/10000", |b| {
        b.iter(|| black_box(unread_groups.visible().count()))
    });

    let mut custom_list = ChatListProjection::default();
    custom_list.replace_shared_snapshot(mixed_10k.clone());
    let members: HashSet<String> = mixed_10k
        .iter()
        .step_by(40)
        .filter(|chat| !chat.is_channel())
        .map(|chat| chat.id.clone())
        .collect();
    custom_list.set_list_members(Some(Arc::new(members)));
    assert!(custom_list.visible().count() > 0);
    group.bench_function("filter_custom_list/10000", |b| {
        b.iter(|| black_box(custom_list.visible().count()))
    });

    let mut multi_term = ChatListProjection::default();
    multi_term.replace_shared_snapshot(mixed_10k.clone());
    multi_term.set_query("quarterly checklist");
    assert!(multi_term.visible().count() > 0);
    group.bench_function("search_multi_term_summary/10000", |b| {
        b.iter(|| black_box(multi_term.visible().count()))
    });

    let mut unicode_search = ChatListProjection::default();
    unicode_search.replace_shared_snapshot(mixed_10k.clone());
    unicode_search.set_query("são café");
    assert!(unicode_search.visible().count() > 0);
    group.bench_function("search_unicode_name/10000", |b| {
        b.iter(|| black_box(unicode_search.visible().count()))
    });

    let mut archived_muted = ChatListProjection::default();
    archived_muted.replace_shared_snapshot(mixed_10k);
    archived_muted.set_filters(ChatListFilters {
        archive: ArchiveFilter::Only,
        muted: MutedFilter::Only,
        ..Default::default()
    });
    assert!(archived_muted.visible().count() > 0);
    group.bench_function("filter_archived_and_muted/10000", |b| {
        b.iter(|| black_box(archived_muted.visible().count()))
    });

    group.finish();
}

fn history_window(c: &mut Criterion) {
    let ids: Vec<_> = (0..ACTIVE_MESSAGE_LIMIT + 100)
        .map(|i| format!("synthetic-{i}"))
        .collect();
    for (name, older) in [("older_page", true), ("newer_page", false)] {
        let mut retained = ids.clone();
        let removed = trim_message_window(&mut retained, older, ACTIVE_MESSAGE_LIMIT);
        if older {
            assert_eq!(retained, ids[..ACTIVE_MESSAGE_LIMIT]);
            assert!(removed.iter().eq(ids[ACTIVE_MESSAGE_LIMIT..].iter().rev()));
        } else {
            assert_eq!(retained, ids[100..]);
            assert_eq!(removed, ids[..100]);
        }
        c.bench_function(&format!("history/trim_window_ids_{name}_100"), |b| {
            b.iter_batched(
                || ids.clone(),
                |mut ids| {
                    let removed = trim_message_window(&mut ids, older, ACTIVE_MESSAGE_LIMIT);
                    black_box((ids, removed))
                },
                BatchSize::SmallInput,
            )
        });
    }
}

fn mixed_messages(count: usize) -> Vec<Message> {
    let reactions = vec![
        Reaction {
            sender: "5511900000001@s.whatsapp.net".into(),
            from_me: false,
            emoji: "👍".into(),
            count: None,
        },
        Reaction {
            sender: "5511900000002@s.whatsapp.net".into(),
            from_me: true,
            emoji: "👍".into(),
            count: None,
        },
        Reaction {
            sender: "5511900000003@s.whatsapp.net".into(),
            from_me: false,
            emoji: "🎉".into(),
            count: Some(3),
        },
    ];
    let quoted = Some(Quoted {
        id: "parent-0".into(),
        sender: "5511900000001@s.whatsapp.net".into(),
        sender_name: Some("Ada".into()),
        summary: "Earlier message summary".into(),
        mentions: Vec::new(),
    });
    let sample_media = |mime: &str, size: u64| Media {
        mime: mime.into(),
        size,
        width: Some(1280),
        height: Some(720),
        path: None,
        state: MediaState::Idle,
        view_once: false,
    };

    (0..count)
        .map(|i| {
            let content = match i % 10 {
                0 => Content::Document {
                    media: sample_media("application/pdf", 2_450_000),
                    file_name: format!("C:\\Users\\demo\\report_{i}.pdf"),
                    caption: Some("Attached report".into()),
                    pages: Some(18),
                },
                1 => Content::Contact {
                    display_name: format!("Contact {i}"),
                    vcard: "BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Contact\r\nEND:VCARD".into(),
                },
                2 => Content::Location {
                    latitude: -23.5505,
                    longitude: -46.6333,
                    name: Some("Downtown Station".into()),
                    address: Some("Synthetic Ave 100".into()),
                },
                3 => Content::Poll {
                    question: "Which day works best?".into(),
                    options: vec!["Monday".into(), "Wednesday".into(), "Friday".into()],
                    state: PollState {
                        selectable: 1,
                        quiz: false,
                        correct: None,
                        counts: vec![4, 7, 2],
                        selected: vec![1],
                        voters: 13,
                        can_vote: true,
                        ..Default::default()
                    },
                },
                4 => Content::Buttons {
                    text: "Confirm synthetic appointment?".into(),
                    footer: Some("Reply below".into()),
                    buttons: vec![
                        QuickReply {
                            id: "yes".into(),
                            label: "Confirm".into(),
                        },
                        QuickReply {
                            id: "no".into(),
                            label: "Reschedule".into(),
                        },
                    ],
                    answered: Some("yes".into()),
                },
                5 => Content::List {
                    title: "Choose a topic".into(),
                    description: Some("Select one category".into()),
                    button: "Open options".into(),
                    footer: Some("Support menu".into()),
                    sections: vec![ListSection {
                        title: Some("General".into()),
                        rows: vec![
                            ListRow {
                                id: "r1".into(),
                                title: "Billing".into(),
                                description: Some("Invoices and receipts".into()),
                            },
                            ListRow {
                                id: "r2".into(),
                                title: "Technical".into(),
                                description: Some("Setup and troubleshooting".into()),
                            },
                        ],
                    }],
                    answered: Some("r2".into()),
                },
                6 => Content::Template {
                    text: "Your synthetic order shipped.".into(),
                    footer: Some("Tracking".into()),
                    links: vec![TemplateLink {
                        label: "Track package".into(),
                        url: "https://example.com/track/123".into(),
                    }],
                },
                7 => Content::Call {
                    video: i % 2 == 0,
                    outgoing: i % 3 == 0,
                    outcome: CallOutcome::Completed,
                    seconds: Some(185),
                },
                8 => Content::System {
                    event: SystemEvent::Timer { seconds: 604_800 },
                },
                _ => Content::Video {
                    caption: Some("Clip".into()),
                    media: sample_media("video/mp4", 4_200_000),
                    seconds: Some(12),
                    gif: false,
                },
            };
            Message {
                id: format!("msg-{i}"),
                chat: "120363000001@g.us".into(),
                sender: "5511900000001@s.whatsapp.net".into(),
                sender_name: Some("Ada".into()),
                from_me: i % 2 == 0,
                timestamp: 1_750_000_000 + i as i64,
                content,
                status: Delivery::Read,
                delivered_at: None,
                read_at: None,
                quoted: if i % 3 == 0 { quoted.clone() } else { None },
                reactions: if i % 2 == 0 {
                    reactions.clone()
                } else {
                    Vec::new()
                },
                edited: false,
                mentions: Vec::new(),
                forwarded: i % 4 == 0,
                thumbnail: None,
            }
        })
        .collect()
}

fn presentation_and_lists(c: &mut Criterion) {
    let messages = mixed_messages(100);
    let projected: Vec<_> = messages.iter().map(project_content).collect();
    assert_eq!(projected.len(), 100);
    assert_eq!(projected[0].reactions.len(), 2);
    c.bench_function("presentation/project_content_mixed_100", |b| {
        b.iter(|| {
            let mut count = 0usize;
            for message in black_box(&messages) {
                count += project_content(message).reactions.len();
            }
            black_box(count)
        })
    });

    let rows: Vec<_> = (0..200)
        .map(|i| TranscriptRow {
            header: format!("[14:{:02}, 8/18/2026] Contact {}: ", i % 60, i % 12),
            text: format!("Synthetic transcript line #{i} with emoji 🎉 and details."),
        })
        .collect();
    let sample_copy = copied_text(&rows).expect("non-empty transcript");
    assert_eq!(sample_copy.lines().count(), 200);
    c.bench_function("presentation/copied_text_200", |b| {
        b.iter(|| black_box(copied_text(black_box(&rows))))
    });

    let initial: Vec<String> = (0..1_000).map(|i| format!("chat-{i:04}")).collect();
    let updated: Vec<String> = (100..1_100).map(|i| format!("chat-{i:04}")).collect();
    let mut probe = ListMembers::new(initial.iter().cloned());
    for i in 0..50 {
        probe.set(&format!("chat-{i:04}"), false);
        probe.set(&format!("added-{i:04}"), true);
    }
    probe.reconcile(updated.iter().cloned());
    let (adds, removes) = probe.changes();
    assert_eq!(adds.len(), 50);
    assert!(removes.is_empty());
    c.bench_function("list_state/reconcile_and_diff_1000", |b| {
        b.iter(|| {
            let mut members = ListMembers::new(black_box(&initial).iter().cloned());
            for i in 0..50 {
                members.set(&format!("chat-{i:04}"), false);
                members.set(&format!("added-{i:04}"), true);
            }
            members.reconcile(black_box(&updated).iter().cloned());
            black_box(members.changes())
        })
    });

    let batch_ids: Vec<String> = (0..500).map(|i| format!("chat-{i:04}")).collect();
    let mut batch_probe = BatchChatResults::new(1u64, 42, batch_ids.iter().cloned());
    for id in &batch_ids {
        assert!(batch_probe.record(1u64, 42, id, BatchOperation::Add, BatchOutcome::Confirmed));
    }
    assert_eq!(batch_probe.rows().count(), 500);
    c.bench_function("list_state/batch_chat_results_500", |b| {
        b.iter(|| {
            let mut batch = BatchChatResults::new(1u64, 42, black_box(&batch_ids).iter().cloned());
            for id in &batch_ids {
                batch.record(1u64, 42, id, BatchOperation::Add, BatchOutcome::Confirmed);
            }
            black_box(batch.rows().count())
        })
    });
}

fn composer_benchmarks(c: &mut Criterion) {
    let mut group = c.benchmark_group("composer");

    let participants: Vec<String> = (0..256)
        .map(|i| format!("5511900{:06}@s.whatsapp.net", i))
        .collect();
    let candidates: Vec<MentionCandidate> = participants
        .iter()
        .enumerate()
        .map(|(i, id)| MentionCandidate {
            id: id.clone(),
            label: format!("Participant {i:03}"),
            avatar: None,
        })
        .collect();
    let mention_draft = "Syncing with @Participant 000, @Participant 127, @Participant 255 and \
        @5511900000042 about tomorrow's release; cc @unknown.";
    let (wire, found) = encode_mentions(mention_draft, &participants, &candidates);
    assert_eq!(found.len(), 4);
    assert!(wire.contains("@5511900000255"));
    group.bench_function("encode_mentions_256_participants", |b| {
        b.iter(|| {
            black_box(encode_mentions(
                black_box(mention_draft),
                black_box(&participants),
                black_box(&candidates),
            ))
        })
    });

    let long_draft = format!(
        "{} please review @particip",
        "Synthetic draft paragraph with context. ".repeat(30)
    );
    assert_eq!(active_mention_query(&long_draft), Some("particip"));
    group.bench_function("active_mention_query_long_draft", |b| {
        b.iter(|| black_box(active_mention_query(black_box(&long_draft))))
    });

    let alias = "900001@lid";
    let canonical = "5511900000001@s.whatsapp.net";
    group.bench_function("state_merge_alias_drafts", |b| {
        b.iter_batched(
            || {
                let mut state = NativeComposerState::default();
                state.set_draft(alias, "Pending alias draft line");
                state.set_draft(canonical, "Canonical draft line");
                state
            },
            |mut state| {
                state.merge_chat(alias, canonical, false);
                black_box(state)
            },
            BatchSize::SmallInput,
        )
    });

    group.finish();
}

criterion_group!(
    benches,
    projections,
    history_window,
    presentation_and_lists,
    composer_benchmarks
);
criterion_main!(benches);
