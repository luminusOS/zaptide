use super::*;

fn subscription(id: &str) -> crate::backend::ChannelMetadataEntry {
    crate::backend::ChannelMetadataEntry {
        id: id.into(),
        name: "Synthetic news".into(),
        info: crate::model::ChannelInfo::default(),
        muted: None,
    }
}

#[tokio::test]
async fn channel_management_reports_write_failures_without_publishing_changes() {
    let (mut worker, events, _, _) = worker();
    let id = "123@newsletter";
    worker.finish_channel_created(Ok(subscription(id)));
    worker.finish_channel_history(id.into(), vec![channel_post()], vec![], false, None);
    events.try_iter().for_each(drop);
    worker
        .archive
        .execute_batch_for_test("PRAGMA query_only = ON")
        .unwrap();
    let other = "456@newsletter";
    worker.finish_channel_followed(other.into(), Ok(subscription(other)));
    worker.finish_channel_created(Ok(subscription(other)));
    let mut updated = subscription(id);
    updated.name = "Unsaved".into();
    worker
        .finish_channel_updated(id.into(), false, Ok(updated))
        .await;
    worker.finish_channel_unfollowed(id.into(), Ok(()));
    worker.finish_channel_deleted(id.into(), Ok(())).await;
    let failures = events
        .try_iter()
        .map(|event| match event {
            Event::ChannelFollowed { error: Some(_), .. } => "follow",
            Event::ChannelCreated { result: Err(_) } => "create",
            Event::ChannelUpdated { error: Some(_), .. } => "edit",
            Event::ChannelUnfollowed { error: Some(_), .. } => "unfollow",
            Event::ChannelDeleted { error: Some(_), .. } => "delete",
            _ => panic!("unexpected event after failed write: {event:?}"),
        })
        .collect::<Vec<_>>();
    assert_eq!(failures, ["follow", "create", "edit", "unfollow", "delete"]);
    assert!(!worker.newsletter_names.contains_key(other));
    assert_eq!(worker.newsletter_names[id], "Synthetic news");
    assert!(worker.archive.message(id, "post").unwrap().is_some());
}

#[tokio::test]
async fn deleting_an_owned_channel_removes_its_posts_and_rejects_late_edits() {
    let (mut worker, events, _, _) = worker();
    let id = "123@newsletter";
    worker.finish_channel_created(Ok(subscription(id)));
    let mut edited = subscription(id);
    edited.name = "Edited".into();
    edited.muted = Some(true);
    worker
        .finish_channel_updated(id.into(), true, Ok(edited))
        .await;
    let chat = worker.archive.chat(id).unwrap().unwrap();
    assert!(chat.is_channel_owner() && chat.can_send() && chat.muted(1));
    assert_eq!(chat.name, "Edited");
    worker.load_chat(id.into(), None, 1);
    worker.finish_channel_history(id.into(), vec![channel_post()], vec![], false, None);
    worker
        .newsletter_live_until
        .insert(id.into(), Instant::now());
    let previous = worker.channel_subscription(id);
    worker.finish_channel_deleted(id.into(), Ok(())).await;
    assert!(
        events
            .try_iter()
            .any(|event| matches!(event, Event::ChannelDeleted { error: None, .. }))
    );
    worker
        .finish_channel_updated(id.into(), false, Ok(subscription(id)))
        .await;
    worker
        .handle_command(Command::Completed(Completion {
            generation: worker.session_generation,
            done: Done::ChannelLiveSubscribed {
                subscription: previous,
                chat: id.into(),
                duration_secs: 600,
            },
        }))
        .await;
    assert!(!worker.newsletter_live_until.contains_key(id));
    assert!(worker.archive.chat(id).unwrap().is_none());
    assert!(worker.archive.message(id, "post").unwrap().is_none());
    assert!(!worker.newsletter_names.contains_key(id));
    assert!(worker.newsletter_open_chat.is_none());
    assert!(
        !events
            .try_iter()
            .any(|event| matches!(event, Event::ChannelUpdated { error: None, .. }))
    );
}

#[test]
fn superseded_invite_cannot_restore_a_removed_channel() {
    let (mut worker, _, _, _) = worker();
    let id = "123@newsletter";
    worker.finish_channel_followed(id.into(), Ok(subscription(id)));
    worker.newsletter_invite = Some(newsletters::PendingChannelInvite::new(1));
    worker.preview_channel_invite("!".into(), 2);
    worker.finish_channel_unfollowed(id.into(), Ok(()));
    worker.finish_channel_invite_preview(1, Ok(subscription(id)));
    assert!(worker.archive.chat(id).unwrap().is_none());
    assert!(!worker.newsletter_names.contains_key(id));
}

#[test]
fn invite_respects_membership_changes_during_lookup() {
    let (mut worker, events, _, _) = worker();
    let id = "123@newsletter";
    let mut preview = subscription(id);
    preview.info.role = crate::model::ChannelRole::Guest;
    worker.newsletter_invite = Some(newsletters::PendingChannelInvite::new(2));
    worker.finish_channel_followed(id.into(), Ok(subscription(id)));
    worker.finish_channel_invite_preview(1, Ok(subscription("456@newsletter")));
    worker.finish_channel_invite_preview(2, Ok(preview));
    assert!(worker.archive.chat("456@newsletter").unwrap().is_none());
    assert!(events.try_iter().any(|event| matches!(
        event,
        Event::ChannelInvitePreview { request: 2, result: Ok(chat) } if chat.is_following_channel()
    )));

    worker.newsletter_invite = Some(newsletters::PendingChannelInvite::new(3));
    worker.finish_channel_unfollowed(id.into(), Ok(()));
    worker.finish_channel_invite_preview(3, Ok(subscription(id)));
    assert!(worker.archive.chat(id).unwrap().is_none());
    assert!(events.try_iter().any(|event| matches!(
        event,
        Event::ChannelInvitePreview {
            request: 3,
            result: Err(_)
        }
    )));
}

#[test]
fn subscription_snapshot_rolls_back_metadata_and_posts_when_pruning_fails() {
    let (mut worker, events, _, _) = worker();
    let gone = "123@newsletter";
    let new = "456@newsletter";
    let open = "789@newsletter";
    worker.apply_newsletter_metadata(vec![subscription(gone), subscription(open)], None, true);
    worker.finish_channel_history(gone.into(), vec![channel_post()], vec![], false, None);
    worker.load_chat(open.into(), None, 1);
    events.try_iter().for_each(drop);
    worker
        .archive
        .execute_batch_for_test(
            "CREATE TRIGGER fail_removal BEFORE DELETE ON chats
         BEGIN SELECT RAISE(ABORT, 'simulated failure'); END;",
        )
        .unwrap();
    worker.apply_newsletter_metadata(vec![subscription(new)], None, true);
    assert!(worker.archive.chat(new).unwrap().is_none());
    assert!(!worker.newsletter_names.contains_key(new));
    assert!(worker.archive.message(gone, "post").unwrap().is_some());
    assert!(
        worker
            .archive
            .chat(open)
            .unwrap()
            .unwrap()
            .is_following_channel()
    );
    assert!(matches!(events.try_recv(), Ok(Event::Error(_))));
    assert!(events.try_recv().is_err());

    worker
        .archive
        .execute_batch_for_test("DROP TRIGGER fail_removal")
        .unwrap();
    worker.apply_newsletter_metadata(vec![subscription(new)], None, true);
    assert!(
        worker
            .archive
            .chat(new)
            .unwrap()
            .unwrap()
            .is_following_channel()
    );
    assert!(!worker.newsletter_names.contains_key(gone));
    assert!(worker.archive.message(gone, "post").unwrap().is_none());
    assert!(
        !worker
            .archive
            .chat(open)
            .unwrap()
            .unwrap()
            .is_following_channel()
    );
    assert!(
        events
            .try_iter()
            .any(|event| matches!(event, Event::ChatDeleted(id) if id == gone))
    );
}

#[test]
fn delayed_subscription_list_cannot_delete_a_new_follow_or_restore_an_unfollow() {
    let (mut worker, _, _, _) = worker();
    let joined = "123@newsletter";
    let left = "456@newsletter";
    worker.finish_channel_followed(left.into(), Ok(subscription(left)));
    worker.newsletter_list_running = true;
    worker.finish_channel_followed(joined.into(), Ok(subscription(joined)));
    let post = crate::archive::tests::message(joined, "post", 123, false);
    worker.archive.insert_message(&post, None).unwrap();
    worker.finish_channel_unfollowed(left.into(), Ok(()));
    worker.apply_newsletter_metadata(vec![subscription(left)], None, true);
    assert!(worker.archive.message(joined, "post").unwrap().is_some());
    assert!(worker.archive.chat(left).unwrap().is_none());
    assert!(!worker.newsletter_list_running);
    assert!(worker.newsletter_list_pending);
}

fn channel_post() -> crate::backend::FetchedChannelPost {
    crate::backend::FetchedChannelPost {
        id: "post".into(),
        server_id: 1,
        timestamp: 123,
        from_me: false,
        sender_name: None,
        content: Content::text("Synthetic news"),
        edited: false,
        forwarded: false,
        mentions: vec![],
        thumbnail: None,
        raw: None,
        reactions: vec![],
        poll_tallies: vec![],
    }
}

#[tokio::test]
async fn channel_edits_and_revokes_cannot_share_a_post_ack() {
    let (mut worker, _, _, _) = worker();
    let chat = "123@newsletter";
    worker.finish_channel_created(Ok(subscription(chat)));
    let mut post = channel_post();
    post.from_me = true;
    worker.finish_channel_history(chat.into(), vec![post], vec![], false, None);
    assert!(worker.begin_channel_edit(chat, "post"));
    assert!(!worker.begin_channel_edit(chat, "post"));
    assert_eq!(worker.begin_revoke(chat, "post").unwrap(), None);
    let previous = stored(&worker, chat, "post").content;
    let subscription = worker.channel_subscription(chat);
    worker
        .handle_command(Command::Completed(Completion {
            generation: worker.session_generation,
            done: Done::Edited {
                subscription: Some(subscription),
                chat: chat.into(),
                id: "post".into(),
                success: false,
                content: Content::text("Rejected"),
                mentions: vec![],
            },
        }))
        .await;
    assert_eq!(stored(&worker, chat, "post").content, previous);
    let attempt_id = worker.begin_revoke(chat, "post").unwrap().unwrap();
    assert!(!worker.begin_channel_edit(chat, "post"));
    worker
        .handle_command(Command::Completed(Completion {
            generation: worker.session_generation,
            done: Done::RevokeFinished {
                chat: chat.into(),
                message: "post".into(),
                attempt_id,
                success: false,
            },
        }))
        .await;
    assert_eq!(stored(&worker, chat, "post").content, previous);
    assert!(worker.begin_channel_edit(chat, "post"));
}

#[tokio::test]
async fn delayed_channel_history_preserves_a_second_edit_and_merges_counts() {
    let (mut worker, _, _, _) = worker();
    let chat = "123@newsletter";
    worker.finish_channel_created(Ok(subscription(chat)));
    let mut post = crate::backend::FetchedChannelPost {
        edited: true,
        from_me: true,
        ..channel_post()
    };
    worker.finish_channel_history(chat.into(), vec![post.clone()], vec![], true, None);
    post.id = "srv-1".into();
    post.reactions.push(("👍".into(), 3));
    worker
        .newsletter_fetching
        .entry((chat.into(), None))
        .or_default();
    let edit = Done::Edited {
        subscription: Some(worker.channel_subscription(chat)),
        chat: chat.into(),
        id: "post".into(),
        success: true,
        content: Content::text("Confirmed edit"),
        mentions: vec![],
    };
    worker
        .handle_command(Command::Completed(Completion {
            generation: worker.session_generation,
            done: edit,
        }))
        .await;
    worker.finish_channel_history(chat.into(), vec![post.clone()], vec![], true, None);
    let row = stored(&worker, chat, "post");
    assert_eq!(row.content, Content::text("Confirmed edit"));
    assert_eq!(row.reactions[0].count, Some(3));

    worker
        .newsletter_fetching
        .entry((chat.into(), Some(42)))
        .or_default();
    let info = MessageInfo {
        id: "post".into(),
        newsletter_server_id: Some(1),
        source: MessageSource {
            chat: chat.parse().unwrap(),
            sender: chat.parse().unwrap(),
            is_from_me: true,
            ..Default::default()
        },
        edit: whatsapp_rust::wacore::types::message::EditAttribute::AdminEdit,
        ..Default::default()
    };
    worker.ingest(&Arc::new(wa_text("Live edit")), &info);
    assert_eq!(
        stored(&worker, chat, "post").content,
        Content::text("Live edit")
    );
    worker.finish_channel_history(
        chat.into(),
        vec![post.clone()],
        vec![],
        false,
        Some((42, (124, "next".into()))),
    );
    assert_eq!(
        stored(&worker, chat, "post").content,
        Content::text("Live edit")
    );

    post.content = Content::text("Later revision");
    worker.finish_channel_history(chat.into(), vec![post], vec![], false, None);
    assert_eq!(
        stored(&worker, chat, "post").content,
        Content::text("Later revision")
    );
}

#[tokio::test]
async fn channel_edit_completion_cannot_restore_a_revoked_post() {
    let (mut worker, events, _, _) = worker();
    let chat = "123@newsletter";
    worker.finish_channel_created(Ok(subscription(chat)));
    let mut post = channel_post();
    post.from_me = true;
    worker.finish_channel_history(chat.into(), vec![post], vec![], false, None);
    let edit = Command::Completed(Completion {
        generation: worker.session_generation,
        done: Done::Edited {
            subscription: Some(worker.channel_subscription(chat)),
            chat: chat.into(),
            id: "post".into(),
            success: true,
            content: Content::text("Late edit"),
            mentions: vec![],
        },
    });
    worker.confirm_revoke(chat, "post");
    events.try_iter().for_each(drop);
    worker.handle_command(edit).await;
    assert_eq!(stored(&worker, chat, "post").content, Content::Revoked);
    assert!(matches!(
        events.try_recv(),
        Ok(Event::Edited { success: false, .. })
    ));
}

#[tokio::test]
async fn channel_history_confirmation_prevents_a_late_revoke_rollback() {
    let (mut worker, _, _, _) = worker();
    let id = "123@newsletter";
    worker.finish_channel_created(Ok(subscription(id)));
    let mut post = channel_post();
    post.from_me = true;
    worker.finish_channel_history(id.into(), vec![post.clone()], vec![], false, None);
    let attempt_id = worker.begin_revoke(id, "post").unwrap().unwrap();
    post.content = Content::Revoked;
    post.id = "srv-1".into();
    worker
        .archive
        .execute_batch_for_test(
            "CREATE TRIGGER fail_second_post BEFORE INSERT ON messages WHEN NEW.id = 'second'
         BEGIN SELECT RAISE(ABORT, 'simulated failure'); END;",
        )
        .unwrap();
    let second = crate::backend::FetchedChannelPost {
        id: "second".into(),
        server_id: 2,
        ..channel_post()
    };
    worker.finish_channel_history(id.into(), vec![post.clone(), second], vec![], false, None);
    assert!(
        worker
            .pending_revokes
            .contains_key(&(id.into(), "post".into()))
    );
    worker
        .archive
        .execute_batch_for_test("DROP TRIGGER fail_second_post")
        .unwrap();
    worker.finish_channel_history(id.into(), vec![post], vec![], false, None);
    worker
        .handle_command(Command::Completed(Completion {
            generation: worker.session_generation,
            done: Done::RevokeFinished {
                attempt_id,
                chat: id.into(),
                message: "post".into(),
                success: false,
            },
        }))
        .await;
    assert_eq!(
        worker.archive.message(id, "post").unwrap().unwrap().content,
        Content::Revoked
    );
}

#[test]
fn opening_a_channel_delivers_remote_posts_after_the_local_page() {
    let (mut worker, events, _, _) = worker();
    let id = "123@newsletter";
    worker.finish_channel_followed(id.into(), Ok(subscription(id)));
    worker.load_chat(id.into(), None, 42);
    let post = channel_post();
    worker.finish_channel_history(id.into(), vec![post], vec![], false, None);
    let pages = events
        .try_iter()
        .filter_map(|event| match event {
            Event::Messages {
                chat,
                messages,
                request,
                ..
            } if chat == id => Some((
                request,
                messages.into_iter().map(|row| row.id).collect::<Vec<_>>(),
            )),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(pages, [(Some(42), vec![]), (None, vec!["post".to_owned()])]);
}

#[tokio::test]
async fn channel_posts_are_signed_by_the_channel_unless_an_admin_is_named() {
    let (mut worker, events, _, _) = worker();
    let id = "123@newsletter";
    worker.finish_channel_followed(id.into(), Ok(subscription(id)));
    worker.load_chat(id.into(), None, 42);
    let by_admin = crate::backend::FetchedChannelPost {
        id: "by-admin".into(),
        server_id: 2,
        timestamp: 124,
        sender_name: Some("Synthetic admin".into()),
        ..channel_post()
    };
    worker.finish_channel_history(
        id.into(),
        vec![channel_post(), by_admin],
        vec![],
        false,
        None,
    );
    // A restart shows cached posts before the channel list is fetched again.
    worker.newsletter_names.clear();
    worker.load_chat(id.into(), None, 43);
    for post in ["post", "by-admin"] {
        assert!(worker.archive.set_starred(id, post, true, 1).unwrap());
    }
    worker.handle_command(Command::LoadStarred(id.into())).await;
    let signatures = |messages: Vec<Message>| {
        let mut names: Vec<_> = messages
            .into_iter()
            .map(|message| (message.id, message.sender_name.unwrap_or_default()))
            .collect();
        names.sort();
        names
    };
    let shown: Vec<_> = events
        .try_iter()
        .filter_map(|event| match event {
            Event::Messages { messages, .. } if !messages.is_empty() => Some(signatures(messages)),
            Event::StarredList(list) => Some(signatures(
                list.into_iter().map(|starred| starred.message).collect(),
            )),
            _ => None,
        })
        .collect();
    let expected = vec![
        ("by-admin".to_owned(), "Synthetic admin".to_owned()),
        ("post".to_owned(), "Synthetic news".to_owned()),
    ];
    assert_eq!(shown, vec![expected; 3]);
}

#[tokio::test]
async fn channel_ack_matches_the_message_and_channel_even_when_it_arrives_early() {
    use newsletters::await_channel_ack;
    let chat: Jid = "123@newsletter".parse().unwrap();
    let other: Jid = "456@newsletter".parse().unwrap();
    let ack = |id: &str, class: &str, from: &Jid, error: Option<&str>| {
        Arc::new(wa_events::Event::ServerAck(
            wa_events::ServerAck::builder()
                .id(id.to_owned())
                .class(class.to_owned())
                .from(from.clone())
                .maybe_error(error.map(str::to_owned))
                .build(),
        ))
    };
    let timeout = Duration::from_secs(1);
    let sent = || std::future::ready(whatsapp_rust::StanzaId::new("sent"));
    let (tx, rx) = async_channel::bounded(4);
    for event in [
        ack("other", "message", &chat, Some("479")),
        ack("sent", "receipt", &chat, Some("479")),
        ack("sent", "message", &other, Some("479")),
        ack("sent", "message", &chat, None),
    ] {
        tx.try_send(event).unwrap();
    }
    assert_eq!(
        await_channel_ack(&chat, sent(), rx, timeout)
            .await
            .as_deref(),
        Some("sent")
    );

    let (tx, rx) = async_channel::bounded(1);
    tx.try_send(ack("sent", "message", &chat, Some("479")))
        .unwrap();
    assert!(
        await_channel_ack(&chat, sent(), rx.clone(), timeout)
            .await
            .is_none()
    );
    tx.try_send(ack("sent", "message", &chat, None)).unwrap();
    assert!(
        await_channel_ack(&chat, async { Err(()) }, rx, timeout)
            .await
            .is_none()
    );

    let (_tx, rx) = async_channel::bounded(1);
    assert!(
        await_channel_ack(&chat, sent(), rx, Duration::ZERO)
            .await
            .is_none()
    );
}

#[tokio::test]
async fn channel_reaction_requires_confirmation_in_the_sending_session() {
    let (mut worker, events, _, _) = worker();
    let chat = "123@newsletter";
    worker.finish_channel_followed(chat.into(), Ok(subscription(chat)));
    worker.finish_channel_history(chat.into(), vec![channel_post()], vec![], false, None);
    events.try_iter().for_each(drop);
    let generation = worker.session_generation;
    let key = (chat.to_owned(), "post".to_owned());
    let subscription = worker.channel_subscription(chat);
    let complete = |generation, accepted| {
        Command::Completed(Completion {
            generation,
            done: Done::ChannelReacted {
                subscription: subscription.clone(),
                chat: key.0.clone(),
                message: key.1.clone(),
                emoji: "👍".into(),
                accepted,
            },
        })
    };
    worker.channel_reactions_sending.insert(key.clone());
    worker
        .handle_command(complete(generation.wrapping_add(1), true))
        .await;
    assert!(worker.channel_reactions_sending.contains(&key));
    assert!(events.try_recv().is_err());
    worker.handle_command(complete(generation, false)).await;
    assert!(matches!(events.try_recv(), Ok(Event::Error(_))));
    assert!(
        worker
            .archive
            .message(chat, "post")
            .unwrap()
            .unwrap()
            .reactions
            .is_empty()
    );

    assert!(worker.channel_reactions_sending.insert(key.clone()));
    worker.handle_command(complete(generation, true)).await;
    assert!(matches!(events.try_recv(), Ok(Event::MessageUpdated(_))));
    let row = worker.archive.message(chat, "post").unwrap().unwrap();
    assert_eq!(row.reactions.len(), 1);
    assert!(row.reactions[0].from_me);
    assert_eq!(row.reactions[0].emoji, "👍");
    assert_eq!(row.reactions[0].count, Some(1));
}

#[test]
fn delayed_channel_history_cannot_undo_an_edit_or_revocation() {
    let (mut worker, _, _, _) = worker();
    let id = "123@newsletter";
    worker.finish_channel_followed(id.into(), Ok(subscription(id)));
    let original = || crate::backend::FetchedChannelPost {
        raw: Some(b"original".to_vec()),
        ..channel_post()
    };
    let edited = crate::backend::FetchedChannelPost {
        content: Content::text("Updated"),
        edited: true,
        raw: Some(b"updated".to_vec()),
        ..channel_post()
    };
    worker.finish_channel_history(id.into(), vec![edited], vec![], false, None);
    worker.finish_channel_history(id.into(), vec![original()], vec![], false, None);
    let stored = worker.archive.message(id, "post").unwrap().unwrap();
    assert_eq!(stored.content, Content::text("Updated"));
    assert!(stored.edited);
    assert_eq!(worker.archive.raw(id, "post").unwrap().unwrap(), b"updated");

    let revoked = crate::backend::FetchedChannelPost {
        content: Content::Revoked,
        ..channel_post()
    };
    worker.finish_channel_history(id.into(), vec![revoked], vec![], false, None);
    worker.finish_channel_history(id.into(), vec![original()], vec![], false, None);
    assert_eq!(
        worker.archive.message(id, "post").unwrap().unwrap().content,
        Content::Revoked
    );
}

#[test]
fn channel_paging_reaches_the_server_after_the_cached_page() {
    let (mut worker, events, _, _) = worker();
    let id = "123@newsletter";
    worker.finish_channel_followed(id.into(), Ok(subscription(id)));
    worker.load_chat(id.into(), None, 42);
    let posts = (1..=50)
        .map(|n| crate::backend::FetchedChannelPost {
            id: n.to_string(),
            server_id: n,
            timestamp: n as i64,
            ..channel_post()
        })
        .collect();
    worker.finish_channel_history(id.into(), posts, vec![], true, None);
    assert!(events.try_iter().any(|event| matches!(
        event,
        Event::Messages { request: None, complete: false, messages, .. } if messages.len() == 50
    )));
    let before = (1, "1".to_owned());
    worker.load_chat(id.into(), Some(before.clone()), 43);
    assert!(events.try_iter().any(|event| matches!(
        event,
        Event::OlderFetched {
            request: 43,
            more: true,
            ..
        }
    )));
    worker.finish_channel_history(id.into(), vec![], vec![], false, Some((44, before)));
    assert!(events.try_iter().any(|event| matches!(
        event,
        Event::Messages {
            request: Some(44),
            older: true,
            complete: true,
            ..
        }
    )));
}

fn channel_poll() -> crate::backend::FetchedChannelPost {
    use whatsapp_rust::wacore::poll::compute_option_hash;
    crate::backend::FetchedChannelPost {
        content: Content::Poll {
            question: "When?".into(),
            options: vec!["Today".into(), "Tomorrow".into()],
            state: Default::default(),
        },
        poll_tallies: vec![
            (compute_option_hash("Today"), 7),
            (compute_option_hash("Tomorrow"), 5),
        ],
        ..channel_post()
    }
}

#[test]
fn channel_selection_without_tallies_preserves_other_votes() {
    use whatsapp_rust::wacore::poll::compute_option_hash;
    let (mut worker, _, _, _) = worker();
    let id = "123@newsletter";
    worker.finish_channel_followed(id.into(), Ok(subscription(id)));
    worker.finish_channel_history(id.into(), vec![channel_poll()], vec![], false, None);
    let addon = crate::backend::FetchedChannelAddOn {
        server_id: 1,
        reaction: None,
        poll_hashes: Some(vec![compute_option_hash("Tomorrow")]),
    };
    worker.finish_channel_history(id.into(), vec![], vec![addon], false, None);
    let message = worker.archive.message(id, "post").unwrap().unwrap();
    let Content::Poll { state, .. } = message.content else {
        panic!("expected a poll");
    };
    assert_eq!(state.counts, [7, 5]);
    assert_eq!(state.selected, [1]);
    assert_eq!(state.voters, 12);
}

#[test]
fn channel_refresh_cannot_undo_confirmed_interactions() {
    use whatsapp_rust::wacore::poll::compute_option_hash;
    let (mut worker, _, _, _) = worker();
    let chat = "123@newsletter";
    let key = (chat.to_owned(), "post".to_owned());
    worker.finish_channel_followed(chat.into(), Ok(subscription(chat)));
    worker.finish_channel_history(chat.into(), vec![channel_poll()], vec![], false, None);
    worker
        .newsletter_fetching
        .entry((chat.into(), None))
        .or_default();
    worker.poll_sending.insert(key.clone());
    worker.channel_reactions_sending.insert(key.clone());
    worker.poll_voted(chat.into(), "post".into(), vec![1], 123, Ok("sent".into()));
    worker.finish_channel_reaction(chat.into(), "post".into(), "👍".into(), true);
    let stale = crate::backend::FetchedChannelAddOn {
        server_id: 1,
        reaction: Some("👎".into()),
        poll_hashes: Some(vec![compute_option_hash("Today")]),
    };
    let mut post = channel_poll();
    post.reactions.push(("👎".into(), 2));
    worker.finish_channel_history(chat.into(), vec![post], vec![stale.clone()], false, None);
    let row = worker.archive.message(chat, "post").unwrap().unwrap();
    let Content::Poll { state, .. } = row.content else {
        panic!("expected poll")
    };
    assert_eq!(state.selected, [1]);
    assert_eq!(state.counts, [7, 6]);
    assert_eq!(row.reactions[0].emoji, "👍");
    assert!(row.reactions[0].from_me);

    worker
        .newsletter_fetching
        .entry((chat.into(), None))
        .or_default();
    worker.poll_sending.insert(key.clone());
    worker.channel_reactions_sending.insert(key);
    worker.poll_voted(
        chat.into(),
        "post".into(),
        vec![],
        124,
        Ok("withdraw".into()),
    );
    worker.finish_channel_reaction(chat.into(), "post".into(), String::new(), true);
    worker.finish_channel_history(chat.into(), vec![], vec![stale.clone()], false, None);
    let row = worker.archive.message(chat, "post").unwrap().unwrap();
    let Content::Poll { state, .. } = row.content else {
        panic!("expected poll")
    };
    assert!(state.selected.is_empty());
    assert_eq!(state.counts, [7, 5]);
    assert!(row.reactions.is_empty());

    worker.finish_channel_history(chat.into(), vec![channel_poll()], vec![stale], false, None);
    let row = worker.archive.message(chat, "post").unwrap().unwrap();
    let Content::Poll { state, .. } = row.content else {
        panic!("expected poll")
    };
    assert_eq!(state.selected, [0]);
    assert_eq!(row.reactions[0].emoji, "👎");
}

#[tokio::test]
async fn following_again_rejects_completions_from_the_previous_subscription() {
    let (mut worker, _, _, _) = worker();
    let chat = "123@newsletter";
    let key = (chat.to_owned(), "post".to_owned());
    let refresh = (chat.to_owned(), None);
    worker.finish_channel_followed(chat.into(), Ok(subscription(chat)));
    worker.finish_channel_history(chat.into(), vec![channel_poll()], vec![], false, None);
    worker
        .newsletter_fetching
        .entry(refresh.clone())
        .or_default();
    worker.channel_reactions_sending.insert(key.clone());
    worker.poll_sending.insert(key.clone());
    let previous = worker.channel_subscription(chat);
    let old = |done| {
        Command::Completed(Completion {
            generation: worker.session_generation,
            done,
        })
    };
    let reaction = old(Done::ChannelReacted {
        subscription: previous.clone(),
        chat: chat.into(),
        message: "post".into(),
        emoji: "👍".into(),
        accepted: true,
    });
    let vote = old(Done::PollVoted {
        subscription: Some(previous.clone()),
        chat: chat.into(),
        message: "post".into(),
        choices: vec![1],
        at: 123,
        result: Ok("old".into()),
    });
    let edit = old(Done::Edited {
        subscription: Some(previous.clone()),
        chat: chat.into(),
        id: "post".into(),
        success: true,
        content: Content::text("Old edit"),
        mentions: vec![],
    });
    let page = old(Done::ChannelHistoryFetched {
        subscription: previous,
        chat: chat.into(),
        posts: vec![channel_post()],
        addons: vec![],
        has_more: false,
        older: None,
    });
    worker.finish_channel_unfollowed(chat.into(), Ok(()));
    assert!(!worker.newsletter_fetching.contains_key(&refresh));
    assert!(!worker.channel_reactions_sending.contains(&key));
    assert!(!worker.poll_sending.contains(&key));
    worker.finish_channel_followed(chat.into(), Ok(subscription(chat)));
    worker.finish_channel_history(chat.into(), vec![channel_poll()], vec![], false, None);
    let current = worker.channel_subscription(chat);
    worker
        .newsletter_fetching
        .entry(refresh.clone())
        .or_default();
    worker.channel_reactions_sending.insert(key.clone());
    worker.poll_sending.insert(key.clone());
    worker.handle_command(reaction).await;
    worker.handle_command(vote).await;
    worker.handle_command(page).await;
    worker.handle_command(edit).await;
    assert!(current.upgrade().is_some());
    let row = worker.archive.message(chat, "post").unwrap().unwrap();
    assert!(row.reactions.is_empty());
    assert!(matches!(row.content, Content::Poll { .. }));
    assert!(worker.newsletter_fetching.contains_key(&refresh));
    assert!(worker.channel_reactions_sending.contains(&key));
    assert!(worker.poll_sending.contains(&key));
}

#[tokio::test]
async fn channel_vote_changes_only_after_confirmation_and_survives_live_counts() {
    use whatsapp_rust::types::events::{
        NewsletterLiveUpdate, NewsletterLiveUpdateMessage, NewsletterLiveUpdatePollVote,
        NewsletterLiveUpdateReaction,
    };
    use whatsapp_rust::wacore::poll::compute_option_hash;
    let (mut worker, events, _, _) = worker();
    let chat = "123@newsletter";
    worker.finish_channel_followed(chat.into(), Ok(subscription(chat)));
    worker.finish_channel_history(chat.into(), vec![channel_poll()], vec![], false, None);
    events.try_iter().for_each(drop);
    let key = (chat.to_owned(), "post".to_owned());
    let subscription = worker.channel_subscription(chat);
    let vote = |generation, result| {
        Command::Completed(Completion {
            generation,
            done: Done::PollVoted {
                subscription: Some(subscription.clone()),
                chat: key.0.clone(),
                message: key.1.clone(),
                choices: vec![1],
                at: 124,
                result,
            },
        })
    };
    let generation = worker.session_generation;
    assert!(worker.poll_sending.insert(key.clone()));
    worker
        .handle_command(vote(generation.wrapping_add(1), Ok("old".into())))
        .await;
    assert!(events.try_recv().is_err());
    worker
        .handle_command(vote(generation, Err("Rejected".into())))
        .await;
    assert!(matches!(
        events.try_recv(),
        Ok(Event::PollVoted { error: Some(_), .. })
    ));
    let poll = |worker: &Worker| {
        let row = worker.archive.message(chat, "post").unwrap().unwrap();
        let Content::Poll { state, .. } = row.content else {
            panic!("expected poll")
        };
        state
    };
    assert!(poll(&worker).selected.is_empty());
    assert_eq!(poll(&worker).counts, [7, 5]);

    assert!(worker.poll_sending.insert(key.clone()));
    worker
        .handle_command(vote(generation, Ok("sent".into())))
        .await;
    assert!(matches!(events.try_recv(), Ok(Event::MessageUpdated(_))));
    assert!(matches!(
        events.try_recv(),
        Ok(Event::PollVoted { error: None, .. })
    ));
    assert_eq!(poll(&worker).selected, [1]);
    assert_eq!(poll(&worker).counts, [7, 6]);
    let update = NewsletterLiveUpdate::builder()
        .newsletter_jid(chat.parse().unwrap())
        .messages(vec![
            NewsletterLiveUpdateMessage::builder()
                .server_id(1)
                .reactions(vec![
                    NewsletterLiveUpdateReaction::builder()
                        .code("👍".into())
                        .count(3)
                        .build(),
                ])
                .votes(vec![
                    NewsletterLiveUpdatePollVote::builder()
                        .option_hash(compute_option_hash("Tomorrow"))
                        .count(9)
                        .build(),
                ])
                .build(),
        ])
        .build();
    worker
        .newsletter_fetching
        .entry((chat.into(), None))
        .or_default();
    worker.on_newsletter_live_update(&update);
    assert!(
        matches!(events.try_recv(), Ok(Event::MessagesUpdated(rows)) if rows.len() == 1 && rows[0].reactions[0].count == Some(3))
    );
    assert_eq!(poll(&worker).counts, [0, 9]);
    assert_eq!(poll(&worker).selected, [1]);
    worker.on_newsletter_live_update(&update);
    assert!(events.try_recv().is_err());

    let mut stale = channel_poll();
    stale.reactions.push(("👍".into(), 1));
    let own = crate::backend::FetchedChannelAddOn {
        server_id: 1,
        reaction: Some("👍".into()),
        poll_hashes: Some(vec![compute_option_hash("Tomorrow")]),
    };
    worker.finish_channel_history(chat.into(), vec![stale], vec![own], false, None);
    let row = worker.archive.message(chat, "post").unwrap().unwrap();
    assert!(row.reactions[0].from_me);
    assert_eq!(row.reactions[0].count, Some(3));
    assert_eq!(poll(&worker).counts, [0, 9]);
    assert_eq!(poll(&worker).selected, [1]);
}

#[test]
fn delayed_metadata_cannot_restore_an_unfollowed_channel() {
    let (mut worker, _, _, _) = worker();
    let id = "123@newsletter";
    worker.finish_channel_followed(id.into(), Ok(subscription(id)));
    worker.newsletter_running = true;
    worker.finish_channel_unfollowed(id.into(), Ok(()));
    worker.apply_newsletter_metadata(vec![subscription(id)], Some(id.into()), false);
    assert!(worker.archive.chat(id).unwrap().is_none());
    assert!(!worker.newsletter_running);
}

#[test]
fn channel_history_after_unfollow_does_not_recreate_the_chat() {
    let (mut worker, _, _, _) = worker();
    let id = "123@newsletter";
    worker.finish_channel_followed(id.into(), Ok(subscription(id)));
    worker.finish_channel_unfollowed(id.into(), Ok(()));
    worker.finish_channel_history(id.into(), vec![], vec![], false, None);
    assert!(worker.archive.chat(id).unwrap().is_none());
}

#[test]
fn synthetic_newsletter_without_metadata_displays_numeric_id() {
    let (mut worker, _events, _inbox, _wa) = worker();
    let id = "123456@newsletter";
    worker.ensure_chat(id, None);
    assert_eq!(worker.archive.chat(id).unwrap().unwrap().name, "123456");
}

#[test]
fn synthetic_newsletter_existing_name_survives_incoming_message() {
    let (mut worker, _events, _inbox, _wa) = worker();
    let id = "123456@newsletter";
    worker.archive.ensure_chat(id, "Synthetic Channel").unwrap();
    worker.ensure_chat(id, None);
    assert_eq!(
        worker.archive.chat(id).unwrap().unwrap().name,
        "Synthetic Channel"
    );
}

#[tokio::test]
async fn synthetic_newsletter_metadata_updates_existing_chat_and_rejects_stale_session() {
    let (mut worker, events, _, _) = worker();
    let id = "123456@newsletter";
    worker.ensure_chat(id, None);
    worker.session_generation = 2;
    worker
        .handle_command(Command::Completed(Completion {
            generation: 1,
            done: Done::NewsletterNames {
                names: vec![(id.into(), "Old channel".into())],
                requested: None,
            },
        }))
        .await;
    assert_eq!(worker.archive.chat(id).unwrap().unwrap().name, "123456");
    worker
        .handle_command(Command::Completed(Completion {
            generation: 2,
            done: Done::NewsletterNames {
                names: vec![(id.into(), "Synthetic Channel".into())],
                requested: None,
            },
        }))
        .await;
    assert_eq!(
        worker.archive.chat(id).unwrap().unwrap().name,
        "Synthetic Channel"
    );
    assert!(events.try_iter().any(
        |event| matches!(event, Event::ChatUpdated(chat) if chat.name == "Synthetic Channel")
    ));
    worker.ensure_chat(id, None);
    assert_eq!(
        worker.archive.chat(id).unwrap().unwrap().name,
        "Synthetic Channel"
    );
}

#[test]
fn synthetic_newsletter_failed_lookup_retries_without_another_message() {
    let (mut worker, _, _, _) = worker();
    let id = "123456@newsletter";
    worker.ensure_chat(id, None);
    worker.newsletter_queue.clear();
    worker.newsletter_running = true;
    worker.apply_newsletter_names(Vec::new(), Some(id.into()));
    assert!(worker.newsletter_requested.contains(id));
    assert_eq!(worker.newsletter_retry.len(), 1);
    worker.newsletter_retry[0].0 = Instant::now();
    worker.pump_newsletter_info();
    assert_eq!(worker.newsletter_queue.pop_front().as_deref(), Some(id));
    worker.apply_newsletter_names(vec![(id.into(), "Channel".into())], Some(id.into()));
    assert_eq!(worker.archive.chat(id).unwrap().unwrap().name, "Channel");
}

#[test]
fn synthetic_newsletter_reconnect_defers_list_until_individual_lookup_finishes() {
    let (mut worker, _, _, _) = worker();
    let id = "123456@newsletter";
    worker.ensure_chat(id, None);
    worker.newsletter_running = true;
    worker.fetch_subscribed_newsletters();
    assert!(worker.newsletter_list_pending);
    assert!(!worker.newsletter_list_running);
    worker.apply_newsletter_names(vec![(id.into(), "Old name".into())], Some(id.into()));
    assert!(worker.newsletter_list_pending);
    worker.newsletter_list_pending = false;
    worker.newsletter_list_running = true;
    worker.apply_newsletter_names(vec![(id.into(), "New name".into())], None);
    assert_eq!(worker.archive.chat(id).unwrap().unwrap().name, "New name");
}

#[test]
fn synthetic_newsletter_retries_stop_until_reconnect_after_limit() {
    let (mut worker, _, _, _) = worker();
    let id = "123456@newsletter";
    worker.ensure_chat(id, None);
    worker.newsletter_queue.clear();
    for attempt in 1..=8 {
        worker.newsletter_running = true;
        worker.apply_newsletter_names(Vec::new(), Some(id.into()));
        assert_eq!(worker.newsletter_retry.len(), usize::from(attempt <= 7));
        worker.newsletter_retry.clear();
    }
    worker.fetch_subscribed_newsletters();
    assert!(!worker.newsletter_requested.contains(id));
    assert!(!worker.newsletter_tries.contains_key(id));
}

#[test]
fn synthetic_newsletter_history_does_not_replace_metadata_with_fallback() {
    let (mut worker, _, _, _) = worker();
    let id = "123456@newsletter";
    worker.archive.ensure_chat(id, "Synthetic Channel").unwrap();
    let conversation = from_default!(wa::Conversation { id: id.into() });
    let history = ParsedHistory {
        chats: vec![parse_conversation(conversation)],
        push_names: vec![],
        lids: vec![],
        stickers: vec![],
        favorite_stickers: Vec::new(),
    };
    assert!(worker.apply_history(history, true).1);
    assert_eq!(
        worker.archive.chat(id).unwrap().unwrap().name,
        "Synthetic Channel"
    );
}

#[test]
fn synthetic_newsletter_metadata_before_message_does_not_create_chat() {
    let (mut worker, _, _, _) = worker();
    let id = "123456@newsletter";
    worker.apply_newsletter_names(vec![(id.into(), "Synthetic Channel".into())], None);
    assert!(worker.archive.chat(id).unwrap().is_none());
    worker.ensure_chat(id, None);
    assert_eq!(
        worker.archive.chat(id).unwrap().unwrap().name,
        "Synthetic Channel"
    );
}
