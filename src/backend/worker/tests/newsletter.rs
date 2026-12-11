use super::*;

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
