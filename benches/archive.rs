use std::{collections::HashSet, hint::black_box};

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use zaptide::benchmark::{
    Archive, CallOutcome, ChannelInfo, ChannelRole, Chat, Content, Delivery, Message, PollVote,
    Reaction,
};

fn synthetic_message(chat: &str, id: &str, timestamp: i64, from_me: bool) -> Message {
    Message {
        id: id.into(),
        chat: chat.into(),
        sender: if from_me {
            "5511900000000@s.whatsapp.net"
        } else {
            chat
        }
        .into(),
        sender_name: (!from_me).then(|| "Synthetic Sender".into()),
        from_me,
        timestamp,
        content: Content::text(format!("Synthetic archived message {id} at {timestamp}")),
        status: if from_me {
            Delivery::Sent
        } else {
            Delivery::None
        },
        delivered_at: None,
        read_at: None,
        quoted: None,
        reactions: if timestamp % 10 == 0 {
            vec![Reaction {
                sender: "5511900000001@s.whatsapp.net".into(),
                from_me: false,
                emoji: "👍".into(),
                count: None,
            }]
        } else {
            Vec::new()
        },
        edited: false,
        mentions: Vec::new(),
        forwarded: false,
        thumbnail: None,
    }
}

fn populated_read_archive() -> (Archive, String, (i64, String)) {
    let archive = Archive::in_memory().expect("in-memory archive");
    let hot_chat = "5511910000000@s.whatsapp.net".to_owned();
    let group_chat = "120363000001@g.us".to_owned();

    archive
        .atomic(|| {
            for i in 0..500 {
                let id = format!("551191000{:04}@s.whatsapp.net", i);
                let mut chat = Chat::new(id.clone(), format!("Contact {i:04}"));
                chat.last_activity = 1_750_000_000 + (i as i64) * 60;
                chat.unread = (i % 4) as u32;
                chat.pinned = i < 3;
                chat.pinned_at = if i < 3 {
                    1_750_000_000_000 + i as i64
                } else {
                    0
                };
                archive.upsert_chat(&chat)?;
                let msg =
                    synthetic_message(&id, &format!("latest-{i}"), chat.last_activity, i % 2 == 0);
                archive.insert_message(&msg, None)?;
            }

            archive.ensure_chat(&group_chat, "Engineering Group")?;
            let mut group_msg = synthetic_message(&group_chat, "grp-1", 1_750_100_000, false);
            group_msg.sender = "5511920000001@s.whatsapp.net".into();
            archive.insert_message(&group_msg, None)?;

            for i in 0..2_000 {
                let ts = 1_749_000_000 + i * 30;
                let id = format!("m-{i:05}");
                let mut msg = synthetic_message(&hot_chat, &id, ts, i % 2 == 0);
                if i % 25 == 0 {
                    msg.content = Content::Call {
                        video: i % 50 == 0,
                        outgoing: i % 2 == 0,
                        outcome: CallOutcome::Completed,
                        seconds: Some(95),
                    };
                }
                archive.insert_message(&msg, None)?;
                if i % 40 == 0 {
                    archive.set_starred(&hot_chat, &id, true, ts)?;
                }
            }

            archive.save_poll(
                &group_chat,
                "poll-1",
                "5511920000001@s.whatsapp.net",
                &[7; 32],
            )?;
            for voter in 0..200 {
                archive.save_poll_vote(&PollVote {
                    chat: group_chat.clone(),
                    poll: "poll-1".into(),
                    voter: format!("551193000{:04}@s.whatsapp.net", voter),
                    sender: format!("551193000{:04}@s.whatsapp.net", voter),
                    update_id: format!("upd-{voter:04}"),
                    at: 1_750_100_000 + voter as i64,
                    from_me: voter == 0,
                    choices: Some(vec![voter % 4]),
                    encrypted: None,
                })?;
            }

            archive.put_lid("900001", "5511910000000")?;
            Ok(())
        })
        .expect("seed fixture");

    let cursor = (1_749_000_000 + 1_000 * 30, "m-01000".to_owned());
    (archive, hot_chat, cursor)
}

fn archive_reads(c: &mut Criterion) {
    let (archive, hot_chat, cursor) = populated_read_archive();
    let mut group = c.benchmark_group("archive");

    let chats = archive.chats().expect("chats");
    assert_eq!(chats.len(), 501);
    group.bench_function("chats_snapshot_500", |b| {
        b.iter(|| black_box(archive.chats().expect("chats")))
    });

    let latest = archive
        .visible_messages(&hot_chat, None, 50)
        .expect("latest page");
    assert_eq!(latest.len(), 50);
    group.bench_function("visible_messages_latest_50", |b| {
        b.iter(|| {
            black_box(
                archive
                    .visible_messages(black_box(&hot_chat), None, 50)
                    .expect("latest"),
            )
        })
    });

    let older = archive
        .visible_messages(&hot_chat, Some((cursor.0, cursor.1.as_str())), 50)
        .expect("older page");
    assert_eq!(older.len(), 50);
    group.bench_function("visible_messages_older_page_50", |b| {
        b.iter(|| {
            black_box(
                archive
                    .visible_messages(
                        black_box(&hot_chat),
                        Some((cursor.0, cursor.1.as_str())),
                        50,
                    )
                    .expect("older"),
            )
        })
    });

    let range_from = cursor.0 - 100 * 30;
    let range = archive
        .messages_range(&hot_chat, range_from, (cursor.0, cursor.1.as_str()), 100)
        .expect("range");
    assert_eq!(range.len(), 100);
    group.bench_function("messages_range_100", |b| {
        b.iter(|| {
            black_box(
                archive
                    .messages_range(
                        black_box(&hot_chat),
                        range_from,
                        (cursor.0, cursor.1.as_str()),
                        100,
                    )
                    .expect("range"),
            )
        })
    });

    let starred = archive.starred_messages(&hot_chat, 50).expect("starred");
    assert_eq!(starred.len(), 50);
    group.bench_function("starred_messages_50", |b| {
        b.iter(|| {
            black_box(
                archive
                    .starred_messages(black_box(&hot_chat), 50)
                    .expect("starred"),
            )
        })
    });

    let votes = archive
        .poll_votes("120363000001@g.us", "poll-1")
        .expect("poll votes");
    assert_eq!(votes.len(), 200);
    group.bench_function("poll_votes_200", |b| {
        b.iter(|| {
            black_box(
                archive
                    .poll_votes("120363000001@g.us", "poll-1")
                    .expect("poll votes"),
            )
        })
    });

    assert!(
        !archive
            .put_lid("900001", "5511910000000")
            .expect("lid noop")
    );
    group.bench_function("put_lid_already_joined_noop", |b| {
        b.iter(|| {
            black_box(
                archive
                    .put_lid(black_box("900001"), black_box("5511910000000"))
                    .expect("lid"),
            )
        })
    });

    let collision_check = synthetic_message("120363000001@g.us", "grp-1", 1_750_100_000, false);
    assert!(
        archive
            .sender_collision(&collision_check)
            .expect("collision check")
    );
    group.bench_function("sender_collision_group", |b| {
        b.iter(|| {
            black_box(
                archive
                    .sender_collision(black_box(&collision_check))
                    .expect("collision"),
            )
        })
    });

    let calls = archive.calls(50).expect("calls");
    assert_eq!(calls.len(), 50);
    group.bench_function("calls_history_50", |b| {
        b.iter(|| black_box(archive.calls(50).expect("calls")))
    });

    group.finish();
}

fn archive_writes(c: &mut Criterion) {
    let mut group = c.benchmark_group("archive");
    let chat_id = "5511955550000@s.whatsapp.net";
    let batch: Vec<Message> = (0..50)
        .map(|i| {
            synthetic_message(
                chat_id,
                &format!("batch-{i:04}"),
                1_750_500_000 + i * 10,
                i % 2 == 0,
            )
        })
        .collect();

    let probe = Archive::in_memory().expect("probe archive");
    probe.ensure_chat(chat_id, "Batch Target").expect("chat");
    probe
        .atomic(|| {
            for message in &batch {
                probe.insert_message(message, Some(b"synthetic-raw-protobuf"))?;
            }
            Ok(())
        })
        .expect("probe batch insert");
    assert_eq!(
        probe
            .visible_messages(chat_id, None, 100)
            .expect("read")
            .len(),
        50
    );

    group.bench_function("insert_message_batch_50", |b| {
        b.iter_batched(
            || {
                let archive = Archive::in_memory().expect("archive");
                archive.ensure_chat(chat_id, "Batch Target").expect("chat");
                archive
            },
            |archive| {
                archive
                    .atomic(|| {
                        for message in black_box(&batch) {
                            archive.insert_message(message, Some(b"synthetic-raw-protobuf"))?;
                        }
                        Ok(())
                    })
                    .expect("insert batch");
                black_box(archive)
            },
            BatchSize::SmallInput,
        )
    });

    let replay_archive = Archive::in_memory().expect("replay archive");
    replay_archive
        .ensure_chat(chat_id, "Replay Target")
        .expect("chat");
    replay_archive
        .atomic(|| {
            for message in &batch {
                replay_archive.insert_message(message, Some(b"synthetic-raw-protobuf"))?;
            }
            Ok(())
        })
        .expect("seed replay");
    group.bench_function("upsert_replay_batch_50", |b| {
        b.iter(|| {
            replay_archive
                .atomic(|| {
                    for message in black_box(&batch) {
                        replay_archive.insert_message(message, Some(b"synthetic-raw-protobuf"))?;
                    }
                    Ok(())
                })
                .expect("replay batch");
        })
    });

    let status_messages: Vec<Message> = (0..100)
        .map(|i| synthetic_message(chat_id, &format!("out-{i:04}"), 1_750_600_000 + i, true))
        .collect();
    group.bench_function("advance_statuses_100", |b| {
        b.iter_batched(
            || {
                let archive = Archive::in_memory().expect("archive");
                archive
                    .ensure_chat(chat_id, "Receipt Target")
                    .expect("chat");
                archive
                    .atomic(|| {
                        for message in &status_messages {
                            archive.insert_message(message, None)?;
                        }
                        Ok(())
                    })
                    .expect("seed");
                archive
            },
            |archive| {
                let changed = archive
                    .advance_statuses(chat_id, 1_750_600_200, Delivery::Read, 1_750_600_500)
                    .expect("advance");
                black_box((archive, changed))
            },
            BatchSize::SmallInput,
        )
    });

    let channel_id = "120363999001@newsletter";
    let channel_info = ChannelInfo {
        description: Some("Synthetic release updates".into()),
        subscriber_count: 12_500,
        verified: true,
        invite_code: Some("synthetic-code".into()),
        role: ChannelRole::Subscriber,
        picture_path: None,
        preview_path: None,
    };
    let channel_posts: Vec<Message> = (0..50)
        .map(|i| {
            synthetic_message(
                channel_id,
                &format!("post-{i:04}"),
                1_750_700_000 + i,
                false,
            )
        })
        .collect();
    group.bench_function("channel_upsert_and_server_id_lookup", |b| {
        b.iter_batched(
            || {
                let archive = Archive::in_memory().expect("archive");
                archive
                    .upsert_channel_info(channel_id, "Release Channel", &channel_info, Some(false))
                    .expect("channel");
                archive
                    .atomic(|| {
                        for (idx, post) in channel_posts.iter().enumerate() {
                            archive.insert_message(post, None)?;
                            archive.set_message_server_id(
                                channel_id,
                                &post.id,
                                1_000 + idx as u64,
                            )?;
                        }
                        Ok(())
                    })
                    .expect("seed posts");
                archive
            },
            |archive| {
                archive
                    .upsert_channel_info(channel_id, "Release Channel", &channel_info, Some(true))
                    .expect("upsert");
                let mut hits = 0usize;
                for server_id in 1_000..1_050 {
                    if archive
                        .message_id_by_server_id(channel_id, server_id)
                        .expect("lookup")
                        .is_some()
                    {
                        hits += 1;
                    }
                }
                assert_eq!(hits, 50);
                black_box((archive, hits))
            },
            BatchSize::SmallInput,
        )
    });

    let subscribed: HashSet<String> = (0..25)
        .map(|i| format!("12036388{:04}@newsletter", i))
        .collect();
    group.bench_function("prune_unfollowed_channels_50", |b| {
        b.iter_batched(
            || {
                let archive = Archive::in_memory().expect("archive");
                archive
                    .atomic(|| {
                        for i in 0..50 {
                            let id = format!("12036388{:04}@newsletter", i);
                            archive.upsert_channel_info(
                                &id,
                                &format!("Channel {i:02}"),
                                &channel_info,
                                None,
                            )?;
                        }
                        Ok(())
                    })
                    .expect("seed channels");
                archive
            },
            |archive| {
                let removed = archive
                    .prune_unfollowed_channels(black_box(&subscribed), None)
                    .expect("prune");
                assert_eq!(removed.len(), 25);
                black_box((archive, removed))
            },
            BatchSize::SmallInput,
        )
    });

    let call_batch: Vec<Message> = (0..50)
        .map(|i| {
            let mut msg = synthetic_message(
                chat_id,
                &format!("call-{i:04}"),
                1_750_800_000 + i,
                i % 2 == 0,
            );
            msg.content = Content::Call {
                video: i % 3 == 0,
                outgoing: i % 2 == 0,
                outcome: CallOutcome::Completed,
                seconds: Some(60 + i as u32),
            };
            msg
        })
        .collect();
    group.bench_function("insert_call_upsert_50", |b| {
        b.iter_batched(
            || {
                let archive = Archive::in_memory().expect("archive");
                archive.ensure_chat(chat_id, "Calls Target").expect("chat");
                archive
            },
            |archive| {
                archive
                    .atomic(|| {
                        for call in black_box(&call_batch) {
                            archive.insert_call(call)?;
                        }
                        Ok(())
                    })
                    .expect("insert calls");
                black_box(archive)
            },
            BatchSize::SmallInput,
        )
    });

    group.finish();
}

criterion_group!(benches, archive_reads, archive_writes);
criterion_main!(benches);
