use super::*;
use crate::backend::worker::status::StatusRecord;
use crate::model::Media;
use std::path::PathBuf;

const SENDER: &str = "synthetic@s.whatsapp.net";
const ID: &str = "synthetic-status";
const RAW: &[u8] = b"synthetic-status-payload";

fn status(path: Option<PathBuf>) -> StatusRecord {
    StatusRecord {
        id: ID.to_owned(),
        from_me: false,
        timestamp: crate::util::now(),
        content: Content::Image {
            caption: None,
            media: Media {
                mime: "image/jpeg".to_owned(),
                size: 9,
                width: None,
                height: None,
                path,
                state: Default::default(),
                view_once: false,
            },
        },
        thumbnail: None,
        raw: RAW.to_vec(),
        background: None,
        viewed: false,
        reactions: Vec::new(),
        viewers: Vec::new(),
        recipients: Vec::new(),
    }
}

fn completion(
    generation: u64,
    raw: &[u8],
    destination: PathBuf,
    result: Result<PathBuf, DownloadFailure>,
) -> Command {
    Command::Completed(Completion {
        generation,
        done: Done::StatusDownloaded {
            sender: SENDER.to_owned(),
            id: ID.to_owned(),
            raw_fingerprint: message_raw_fingerprint(raw),
            destination,
            result,
        },
    })
}

#[tokio::test]
async fn disconnected_download_reports_error_even_when_cached() {
    let dir = tempfile::tempdir().unwrap();
    let cached = dir.path().join("cached.jpg");
    std::fs::write(&cached, b"cached").unwrap();
    let (mut worker, events, _inbox, _wa) = worker();
    worker
        .statuses
        .upsert(SENDER.to_owned(), status(Some(cached.clone())));

    worker
        .handle_command(Command::DownloadStatus {
            sender: SENDER.to_owned(),
            id: ID.to_owned(),
        })
        .await;

    assert!(matches!(
        events.try_recv(),
        Ok(Event::StatusMedia { sender, id, result: Err(DownloadFailure::Other(error)) })
            if sender == SENDER && id == ID && error == "Not connected to WhatsApp"
    ));
    assert!(events.try_recv().is_err());
    assert_eq!(std::fs::read(cached).unwrap(), b"cached");
}

#[tokio::test]
async fn current_completion_promotes_and_persists_status_media() {
    let dir = tempfile::tempdir().unwrap();
    let staged = dir.path().join("staged");
    let destination = dir.path().join("status.jpg");
    std::fs::write(&staged, b"synthetic media").unwrap();
    let (mut worker, events, _inbox, _wa) = worker();
    worker.statuses.upsert(SENDER.to_owned(), status(None));

    worker
        .handle_command(completion(
            worker.session_generation,
            RAW,
            destination.clone(),
            Ok(staged.clone()),
        ))
        .await;

    assert!(!staged.exists());
    assert_eq!(std::fs::read(&destination).unwrap(), b"synthetic media");
    let Event::Statuses(threads) = events.try_recv().unwrap() else {
        panic!("expected status snapshot");
    };
    assert_eq!(threads.len(), 1);
    assert_eq!(threads[0].items.len(), 1);
    assert_eq!(
        threads[0].items[0].content.media().unwrap().path.as_ref(),
        Some(&destination)
    );
    assert!(matches!(
        events.try_recv(),
        Ok(Event::StatusMedia { sender, id, result: Ok(path) })
            if sender == SENDER && id == ID && path == destination
    ));
    assert!(events.try_recv().is_err());
    let stored = worker.archive.statuses().unwrap();
    assert_eq!(stored.len(), 1);
    assert_eq!(
        stored[0].content.media().unwrap().path.as_ref(),
        Some(&destination)
    );
}

#[tokio::test]
async fn stale_generation_discards_only_staged_status_media() {
    let dir = tempfile::tempdir().unwrap();
    let staged = dir.path().join("staged");
    let destination = dir.path().join("status.jpg");
    std::fs::write(&staged, b"new").unwrap();
    std::fs::write(&destination, b"existing").unwrap();
    let (mut worker, events, _inbox, _wa) = worker();
    worker.statuses.upsert(SENDER.to_owned(), status(None));
    worker.session_generation = 2;

    worker
        .handle_command(completion(1, RAW, destination.clone(), Ok(staged.clone())))
        .await;

    assert!(!staged.exists());
    assert_eq!(std::fs::read(destination).unwrap(), b"existing");
    assert!(events.try_recv().is_err());
    assert!(worker.archive.statuses().unwrap().is_empty());
    assert!(
        worker
            .statuses
            .get(SENDER, ID)
            .unwrap()
            .content
            .media()
            .unwrap()
            .path
            .is_none()
    );
}

#[tokio::test]
async fn removed_or_changed_status_discards_late_completion() {
    for changed in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let staged = dir.path().join("staged");
        let destination = dir.path().join("status.jpg");
        std::fs::write(&staged, b"new").unwrap();
        std::fs::write(&destination, b"existing").unwrap();
        let (mut worker, events, _inbox, _wa) = worker();
        if changed {
            let mut replacement = status(None);
            replacement.raw = b"replacement".to_vec();
            worker.statuses.upsert(SENDER.to_owned(), replacement);
        }

        worker
            .handle_command(completion(
                worker.session_generation,
                RAW,
                destination.clone(),
                Ok(staged.clone()),
            ))
            .await;

        assert!(!staged.exists());
        assert_eq!(std::fs::read(destination).unwrap(), b"existing");
        assert!(events.try_recv().is_err());
        assert!(worker.archive.statuses().unwrap().is_empty());
        if changed {
            assert!(
                worker
                    .statuses
                    .get(SENDER, ID)
                    .unwrap()
                    .content
                    .media()
                    .unwrap()
                    .path
                    .is_none()
            );
        } else {
            assert!(worker.statuses.get(SENDER, ID).is_none());
        }
    }
}

#[tokio::test]
async fn failed_download_reports_error_without_changing_status() {
    let dir = tempfile::tempdir().unwrap();
    let destination = dir.path().join("status.jpg");
    std::fs::write(&destination, b"existing").unwrap();
    let (mut worker, events, _inbox, _wa) = worker();
    worker.statuses.upsert(SENDER.to_owned(), status(None));

    worker
        .handle_command(completion(
            worker.session_generation,
            RAW,
            destination.clone(),
            Err(DownloadFailure::Expired),
        ))
        .await;

    assert!(matches!(
        events.try_recv(),
        Ok(Event::StatusMedia { sender, id, result: Err(DownloadFailure::Expired) })
            if sender == SENDER && id == ID
    ));
    assert!(events.try_recv().is_err());
    assert_eq!(std::fs::read(destination).unwrap(), b"existing");
    assert!(worker.archive.statuses().unwrap().is_empty());
    assert!(
        worker
            .statuses
            .get(SENDER, ID)
            .unwrap()
            .content
            .media()
            .unwrap()
            .path
            .is_none()
    );
}

#[tokio::test]
async fn failed_promotion_removes_staging_and_reports_save_error() {
    let dir = tempfile::tempdir().unwrap();
    let staged = dir.path().join("staged");
    let destination = dir.path().join("missing").join("status.jpg");
    std::fs::write(&staged, b"synthetic media").unwrap();
    let (mut worker, events, _inbox, _wa) = worker();
    worker.statuses.upsert(SENDER.to_owned(), status(None));

    worker
        .handle_command(completion(
            worker.session_generation,
            RAW,
            destination.clone(),
            Ok(staged.clone()),
        ))
        .await;

    assert!(!staged.exists());
    assert!(!destination.exists());
    assert!(matches!(
        events.try_recv(),
        Ok(Event::StatusMedia { sender, id, result: Err(DownloadFailure::Other(error)) })
            if sender == SENDER && id == ID && error == "The attachment could not be saved"
    ));
    assert!(events.try_recv().is_err());
    assert!(worker.archive.statuses().unwrap().is_empty());
    assert!(
        worker
            .statuses
            .get(SENDER, ID)
            .unwrap()
            .content
            .media()
            .unwrap()
            .path
            .is_none()
    );
}
