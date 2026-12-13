use super::*;

#[tokio::test]
async fn synthetic_group_names_rename_known_groups_only() {
    let (mut worker, events, _, _) = worker();
    let known = "120363000000000001@g.us";
    let unknown = "120363000000000002@g.us";
    worker.archive.ensure_chat(known, "Group").unwrap();
    worker.session_generation = 2;
    worker
        .handle_command(Command::Completed(Completion {
            generation: 1,
            done: Done::GroupNames {
                names: vec![(known.into(), "Stale Group".into())],
            },
        }))
        .await;
    assert_eq!(worker.archive.chat(known).unwrap().unwrap().name, "Group");
    worker
        .handle_command(Command::Completed(Completion {
            generation: 2,
            done: Done::GroupNames {
                names: vec![
                    (known.into(), "Synthetic Group".into()),
                    (unknown.into(), "Not Archived".into()),
                ],
            },
        }))
        .await;
    assert_eq!(
        worker.archive.chat(known).unwrap().unwrap().name,
        "Synthetic Group"
    );
    assert!(worker.archive.chat(unknown).unwrap().is_none());
    assert!(
        events.try_iter().any(
            |event| matches!(event, Event::ChatUpdated(chat) if chat.name == "Synthetic Group")
        )
    );
}

#[test]
fn synthetic_group_names_arriving_before_history_are_retained() {
    let (mut worker, _, _, _) = worker();
    let id = "120363000000000001@g.us";
    worker.apply_group_names(vec![(id.into(), "Synthetic Group".into())]);
    assert!(worker.archive.chat(id).unwrap().is_none());
    let history = ParsedHistory {
        chats: vec![parse_conversation(from_default!(wa::Conversation {
            id: id.into()
        }))],
        push_names: vec![],
        lids: vec![],
        stickers: vec![],
        favorite_stickers: Vec::new(),
    };
    assert!(worker.apply_history(history, true).1);
    assert_eq!(
        worker.archive.chat(id).unwrap().unwrap().name,
        "Synthetic Group"
    );
}

#[test]
fn synthetic_group_history_without_subject_preserves_existing_name() {
    let (mut worker, _, _, _) = worker();
    let id = "120363000000000001@g.us";
    worker.archive.ensure_chat(id, "Synthetic Group").unwrap();
    let history = ParsedHistory {
        chats: vec![parse_conversation(from_default!(wa::Conversation {
            id: id.into()
        }))],
        push_names: vec![],
        lids: vec![],
        stickers: vec![],
        favorite_stickers: Vec::new(),
    };
    assert!(worker.apply_history(history, true).1);
    assert_eq!(
        worker.archive.chat(id).unwrap().unwrap().name,
        "Synthetic Group"
    );
}
