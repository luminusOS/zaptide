//! Ordering and runtime support shared by notification transports.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::rc::{Rc, Weak};

const WITHDRAW_GRACE: std::time::Duration = std::time::Duration::from_secs(10);
pub(super) const AMBIGUOUS: &str = "ambiguous notification transport";

pub(super) type LocalTask = Pin<Box<dyn Future<Output = Result<(), String>>>>;
pub(super) type Start = Box<dyn FnOnce() -> LocalTask>;
/// Receives the outcome and whether the operation is still the newest for its ID.
pub(super) type Finish = Box<dyn FnOnce(Result<(), String>, bool)>;
type Lanes = Rc<RefCell<HashMap<String, Lane>>>;

struct Operation {
    generation: u64,
    start: Start,
    finish: Finish,
}

struct Lane {
    generation: Rc<Cell<u64>>,
    /// Operations that have run to the end, to tell a stuck lane from a busy one.
    finished: Rc<Cell<u64>>,
    pending: Rc<RefCell<Option<Operation>>>,
    quarantined: Rc<Cell<bool>>,
    abort: futures_util::future::AbortHandle,
}

impl Lane {
    fn spawn(lanes: Weak<RefCell<HashMap<String, Lane>>>, id: &str) -> Self {
        let generation = Rc::new(Cell::new(0));
        let finished = Rc::new(Cell::new(0));
        let pending = Rc::new(RefCell::new(None));
        let quarantined = Rc::new(Cell::new(false));
        let (abort, registration) = futures_util::future::AbortHandle::new_pair();
        relm4::gtk::glib::spawn_future_local(futures_util::future::Abortable::new(
            run_lane(
                lanes,
                id.to_owned(),
                generation.clone(),
                finished.clone(),
                pending.clone(),
                quarantined.clone(),
            ),
            registration,
        ));
        Self {
            generation,
            finished,
            pending,
            quarantined,
            abort,
        }
    }
}

async fn run_lane(
    lanes: Weak<RefCell<HashMap<String, Lane>>>,
    id: String,
    generation: Rc<Cell<u64>>,
    finished: Rc<Cell<u64>>,
    pending: Rc<RefCell<Option<Operation>>>,
    quarantined: Rc<Cell<bool>>,
) {
    loop {
        let Some(operation) = pending.borrow_mut().take() else {
            if let Some(lanes) = lanes.upgrade() {
                lanes.borrow_mut().remove(&id);
            }
            return;
        };
        let result = (operation.start)().await;
        finished.set(finished.get().wrapping_add(1));
        if matches!(&result, Err(reason) if reason == AMBIGUOUS) {
            quarantined.set(true);
            return;
        }
        (operation.finish)(result, operation.generation == generation.get());
    }
}

/// Runs notification operations in order, in one lane per notification ID.
///
/// A lane runs one operation at a time. While one is in flight only the newest
/// request waits behind it: each add or removal replaces the waiting one and
/// drops its payload, and `finish` learns whether its operation is still the
/// newest, so a superseded add never falls back. A lane is abandoned, with
/// whatever waits in it, when a removal is still waiting after the grace
/// period or nothing in the lane has finished since that removal was queued.
///
/// An operation that fails with [`AMBIGUOUS`] may or may not have reached the
/// desktop, so its lane is quarantined: nothing more runs for that ID, and the
/// next removal drops the lane without asking the desktop. A notification the
/// desktop showed late may then stay on screen.
#[derive(Clone)]
pub struct Queue {
    lanes: Lanes,
    grace: std::time::Duration,
}

impl Default for Queue {
    fn default() -> Self {
        Self {
            lanes: Lanes::default(),
            grace: WITHDRAW_GRACE,
        }
    }
}

impl Queue {
    #[cfg(test)]
    pub(super) fn with_grace(grace: std::time::Duration) -> Self {
        Self {
            grace,
            ..Self::default()
        }
    }

    pub(super) fn has_pending(&self, id: &str) -> bool {
        self.lanes.borrow().contains_key(id)
    }

    #[cfg(test)]
    pub(super) fn is_quarantined(&self, id: &str) -> bool {
        self.lanes
            .borrow()
            .get(id)
            .is_some_and(|lane| lane.quarantined.get())
    }

    #[cfg(test)]
    pub(super) async fn wait_quarantined(&self, id: &str) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            if self
                .lanes
                .borrow()
                .get(id)
                .is_some_and(|lane| lane.quarantined.get())
            {
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "lane {id} was not quarantined"
            );
            relm4::gtk::glib::timeout_future(std::time::Duration::from_millis(5)).await;
        }
    }

    pub(super) fn enqueue(&self, id: &str, remove: bool, start: Start, finish: Finish) {
        let mut lanes = self.lanes.borrow_mut();
        if remove && lanes.get(id).is_some_and(|lane| lane.quarantined.get()) {
            if let Some(lane) = lanes.remove(id) {
                lane.abort.abort();
            }
            return;
        }
        let lane = lanes
            .entry(id.to_owned())
            .or_insert_with(|| Lane::spawn(Rc::downgrade(&self.lanes), id));
        let generation = lane.generation.get().wrapping_add(1);
        lane.generation.set(generation);
        *lane.pending.borrow_mut() = Some(Operation {
            generation,
            start,
            finish,
        });
        if remove {
            let finished = lane.finished.get();
            self.abandon_after_grace(id, generation, finished, Rc::downgrade(&lane.generation));
        }
    }

    fn abandon_after_grace(&self, id: &str, generation: u64, finished: u64, lane: Weak<Cell<u64>>) {
        let lanes = Rc::downgrade(&self.lanes);
        let grace = self.grace;
        let id = id.to_owned();
        relm4::gtk::glib::spawn_future_local(async move {
            relm4::gtk::glib::timeout_future(grace).await;
            let Some(lanes) = lanes.upgrade() else {
                return;
            };
            let mut lanes = lanes.borrow_mut();
            let stuck = lanes.get(&id).is_some_and(|current| {
                lane.upgrade()
                    .is_some_and(|lane| Rc::ptr_eq(&lane, &current.generation))
                    && (current.generation.get() == generation
                        || current.finished.get() == finished)
            });
            if stuck && let Some(lane) = lanes.remove(&id) {
                lane.abort.abort();
            }
        });
    }
}

/// An error reply does not guarantee that the desktop had no side effects.
pub(super) fn classify(_error: &ashpd::zbus::Error) -> String {
    AMBIGUOUS.to_owned()
}

pub(super) async fn on_runtime(
    future: impl Future<Output = Result<(), String>> + Send + 'static,
) -> Result<(), String> {
    let (sender, receiver) = async_channel::bounded(1);
    crate::portal::spawn(async move {
        tokio::select! {
            result = future => { let _ = sender.send(result).await; }
            _ = sender.closed() => {}
        }
    });
    receiver.recv().await.map_err(|_| AMBIGUOUS.to_owned())?
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHORT_GRACE: std::time::Duration = std::time::Duration::from_millis(200);

    #[derive(Clone, Default)]
    struct QueuedFake {
        remote: Rc<RefCell<HashMap<String, String>>>,
        fallbacks: Rc<RefCell<Vec<String>>>,
    }

    impl QueuedFake {
        fn add(
            &self,
            queue: &Queue,
            message: (&str, &str),
            gate: async_channel::Receiver<()>,
            started: async_channel::Sender<()>,
            done: async_channel::Sender<()>,
            fail: bool,
        ) {
            let (id, body) = message;
            let key = id.to_owned();
            let value = body.to_owned();
            let remote = self.remote.clone();
            let fallbacks = self.fallbacks.clone();
            queue.enqueue(
                id,
                false,
                Box::new(move || {
                    Box::pin(async move {
                        started.send(()).await.unwrap();
                        gate.recv().await.unwrap();
                        if fail {
                            return Err("refused".into());
                        }
                        remote.borrow_mut().insert(key, value);
                        Ok(())
                    })
                }),
                Box::new(move |result, current| {
                    if result.is_err() && current {
                        fallbacks.borrow_mut().push("fallback".into());
                    }
                    done.try_send(()).unwrap();
                }),
            );
        }

        fn remove(&self, queue: &Queue, id: &str, done: async_channel::Sender<()>) {
            let key = id.to_owned();
            let remote = self.remote.clone();
            queue.enqueue(
                id,
                true,
                Box::new(move || {
                    Box::pin(async move {
                        remote.borrow_mut().remove(&key);
                        Ok(())
                    })
                }),
                Box::new(move |_, _| {
                    done.try_send(()).unwrap();
                }),
            );
        }
    }

    #[test]
    fn withdrawal_releases_a_call_that_never_replies() {
        let context = relm4::gtk::glib::MainContext::new();
        context
            .with_thread_default(|| {
                context.block_on(async {
                    let fake = QueuedFake::default();
                    let queue = Queue::with_grace(SHORT_GRACE);
                    let (_gate, release) = async_channel::bounded(1);
                    let (started, started_rx) = async_channel::bounded(1);
                    let (done, done_rx) = async_channel::bounded(2);
                    fake.add(
                        &queue,
                        ("chat", "old"),
                        release,
                        started,
                        done.clone(),
                        false,
                    );
                    started_rx.recv().await.unwrap();
                    let payload = Rc::new(vec![0u8; 1024]);
                    let weak = Rc::downgrade(&payload);
                    queue.enqueue(
                        "chat",
                        true,
                        Box::new(move || {
                            Box::pin(async move {
                                drop(payload);
                                Ok(())
                            })
                        }),
                        Box::new(|_, _| panic!("abandoned remove ran")),
                    );
                    on_runtime(async {
                        tokio::time::sleep(SHORT_GRACE * 2).await;
                        Ok(())
                    })
                    .await
                    .unwrap();
                    assert!(!queue.lanes.borrow().contains_key("chat"));
                    assert!(weak.upgrade().is_none());
                    assert!(done_rx.try_recv().is_err());
                })
            })
            .unwrap();
    }

    #[test]
    fn an_add_that_replaced_a_withdrawal_behind_a_hung_call_is_released_after_grace() {
        let context = relm4::gtk::glib::MainContext::new();
        context
            .with_thread_default(|| {
                context.block_on(async {
                    let fake = QueuedFake::default();
                    let queue = Queue::with_grace(SHORT_GRACE);
                    let (_gate, release) = async_channel::bounded(1);
                    let (started, started_rx) = async_channel::bounded(1);
                    let (done, done_rx) = async_channel::bounded(2);
                    fake.add(
                        &queue,
                        ("chat", "old"),
                        release,
                        started,
                        done.clone(),
                        false,
                    );
                    started_rx.recv().await.unwrap();
                    fake.remove(&queue, "chat", done.clone());
                    let payload = Rc::new(());
                    let weak = Rc::downgrade(&payload);
                    queue.enqueue(
                        "chat",
                        false,
                        Box::new(move || {
                            Box::pin(async move {
                                drop(payload);
                                Ok(())
                            })
                        }),
                        Box::new(|_, _| panic!("abandoned add ran")),
                    );
                    relm4::gtk::glib::timeout_future(SHORT_GRACE * 2).await;
                    assert!(!queue.has_pending("chat"));
                    assert!(weak.upgrade().is_none());
                    assert!(done_rx.try_recv().is_err());
                })
            })
            .unwrap();
    }

    #[test]
    fn pending_replacements_release_superseded_payloads_and_preserve_withdrawal() {
        let context = relm4::gtk::glib::MainContext::new();
        context
            .with_thread_default(|| {
                context.block_on(async {
                    for withdraw in [false, true] {
                        let fake = QueuedFake::default();
                        let queue = Queue::default();
                        let (gate, release) = async_channel::bounded(1);
                        let (started, started_rx) = async_channel::bounded(1);
                        let (done, done_rx) = async_channel::bounded(2);
                        fake.add(
                            &queue,
                            ("chat", "old"),
                            release,
                            started,
                            done.clone(),
                            false,
                        );
                        started_rx.recv().await.unwrap();
                        let mut payloads = Vec::new();
                        for number in 0..1000 {
                            let payload = Rc::new(format!("message-{number}"));
                            payloads.push(Rc::downgrade(&payload));
                            let remote = fake.remote.clone();
                            let done = done.clone();
                            queue.enqueue(
                                "chat",
                                false,
                                Box::new(move || {
                                    Box::pin(async move {
                                        remote
                                            .borrow_mut()
                                            .insert("chat".into(), (*payload).clone());
                                        Ok(())
                                    })
                                }),
                                Box::new(move |_, _| {
                                    done.try_send(()).unwrap();
                                }),
                            );
                        }
                        assert_eq!(
                            payloads
                                .iter()
                                .filter(|payload| payload.strong_count() != 0)
                                .count(),
                            1
                        );
                        if withdraw {
                            fake.remove(&queue, "chat", done.clone());
                            assert!(payloads.iter().all(|payload| payload.strong_count() == 0));
                        }
                        gate.send(()).await.unwrap();
                        done_rx.recv().await.unwrap();
                        done_rx.recv().await.unwrap();
                        assert_eq!(
                            fake.remote.borrow().get("chat").map(String::as_str),
                            if withdraw { None } else { Some("message-999") }
                        );
                    }
                })
            })
            .unwrap();
    }

    #[test]
    fn blocked_adds_are_ordered_before_replacement_and_withdrawal() {
        let context = relm4::gtk::glib::MainContext::new();
        context
            .with_thread_default(|| {
                context.block_on(async {
                    for remove in [false, true] {
                        let fake = QueuedFake::default();
                        let queue = Queue::default();
                        let (gate, release) = async_channel::bounded(1);
                        let (started, started_rx) = async_channel::bounded(2);
                        let (done, done_rx) = async_channel::bounded(2);
                        fake.add(
                            &queue,
                            ("chat", "old"),
                            release,
                            started.clone(),
                            done.clone(),
                            false,
                        );
                        started_rx.recv().await.unwrap();
                        if remove {
                            fake.remove(&queue, "chat", done.clone());
                        } else {
                            let (next_gate, next_release) = async_channel::bounded(1);
                            next_gate.send(()).await.unwrap();
                            fake.add(
                                &queue,
                                ("chat", "new"),
                                next_release,
                                started,
                                done.clone(),
                                false,
                            );
                        }
                        gate.send(()).await.unwrap();
                        done_rx.recv().await.unwrap();
                        done_rx.recv().await.unwrap();
                        assert_eq!(
                            fake.remote.borrow().get("chat").map(String::as_str),
                            if remove { None } else { Some("new") }
                        );
                    }
                })
            })
            .unwrap();
    }

    #[test]
    fn an_add_after_a_waiting_withdrawal_replaces_it() {
        let context = relm4::gtk::glib::MainContext::new();
        context
            .with_thread_default(|| {
                context.block_on(async {
                    let fake = QueuedFake::default();
                    let queue = Queue::default();
                    let (gate, release) = async_channel::bounded(1);
                    let (started, started_rx) = async_channel::bounded(2);
                    let (done, done_rx) = async_channel::bounded(2);
                    fake.add(
                        &queue,
                        ("chat", "old"),
                        release,
                        started.clone(),
                        done.clone(),
                        false,
                    );
                    started_rx.recv().await.unwrap();
                    fake.remove(&queue, "chat", done.clone());
                    let (next_gate, next_release) = async_channel::bounded(1);
                    next_gate.send(()).await.unwrap();
                    fake.add(
                        &queue,
                        ("chat", "new"),
                        next_release,
                        started,
                        done.clone(),
                        false,
                    );
                    gate.send(()).await.unwrap();
                    done_rx.recv().await.unwrap();
                    done_rx.recv().await.unwrap();
                    assert_eq!(
                        fake.remote.borrow().get("chat").map(String::as_str),
                        Some("new")
                    );
                })
            })
            .unwrap();
    }

    #[test]
    fn failed_old_add_never_falls_back_after_withdrawal_or_replacement() {
        let context = relm4::gtk::glib::MainContext::new();
        context
            .with_thread_default(|| {
                context.block_on(async {
                    for remove in [false, true] {
                        let fake = QueuedFake::default();
                        let queue = Queue::default();
                        let (gate, release) = async_channel::bounded(1);
                        let (started, started_rx) = async_channel::bounded(2);
                        let (done, done_rx) = async_channel::bounded(2);
                        fake.add(
                            &queue,
                            ("chat", "old"),
                            release,
                            started.clone(),
                            done.clone(),
                            true,
                        );
                        started_rx.recv().await.unwrap();
                        if remove {
                            fake.remove(&queue, "chat", done.clone());
                        } else {
                            let (next_gate, next_release) = async_channel::bounded(1);
                            next_gate.send(()).await.unwrap();
                            fake.add(
                                &queue,
                                ("chat", "new"),
                                next_release,
                                started,
                                done.clone(),
                                false,
                            );
                        }
                        gate.send(()).await.unwrap();
                        done_rx.recv().await.unwrap();
                        done_rx.recv().await.unwrap();
                        assert!(fake.fallbacks.borrow().is_empty());
                        assert_eq!(
                            fake.remote.borrow().get("chat").map(String::as_str),
                            if remove { None } else { Some("new") }
                        );
                    }
                })
            })
            .unwrap();
    }
}
