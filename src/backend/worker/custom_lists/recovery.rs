//! Automatic recovery of an account whose label projection never completes.
//!
//! An account linked before the SDK materialised labels keeps `regular` at a
//! stored version with no label metadata. The SDK then asks only for patches,
//! so the projection stays `Uninitialized` and only a snapshot can complete it.
//! The worker asks for that snapshot once, on its own, under the conditions in
//! [`decide`].

use super::*;
use crate::archive::{ListRecovery, RecoveryOutcome};
use crate::backend::ListRecoveryVerdict;
use std::sync::atomic::{AtomicBool, Ordering};
use whatsapp_rust::store::{AppSyncStore, SqliteStore};
use whatsapp_rust::wacore::types::labels::ChatLabelsSyncState;
use whatsapp_rust::{AppStateResyncReport, ChatLabelsRebuild};

/// A connection must have held this long before the worker trusts it.
pub(super) const STABLE_CONNECTION: Duration = Duration::from_secs(30);
/// How long an unchanged `Uninitialized` state is watched before asking.
pub(super) const UNINITIALIZED_SPAN: Duration = Duration::from_secs(30);
pub(super) const MAX_ATTEMPTS: u32 = 3;
/// Wait before the second and third attempts, in seconds.
pub(super) const SECOND_ATTEMPT_AFTER: u64 = 6 * 60 * 60;
pub(super) const THIRD_ATTEMPT_AFTER: u64 = 24 * 60 * 60;
/// How long the window says the lists are updating. The request itself is
/// never abandoned; only the wording changes.
pub(super) const UI_PATIENCE: Duration = Duration::from_secs(120);
/// The SDK can deliver queued mutations after `rebuild` has returned.
pub(super) const REPLAY_QUIET: Duration = Duration::from_secs(15);
/// How long shutdown and logout wait for a recovery request still in flight.
/// The SDK call has no deadline of its own, so an unanswered request would
/// otherwise block both for good.
const SHUTDOWN_JOIN: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Baseline {
    Synced(u64),
    Uninitialized(Option<u64>),
    Partial(u64),
    /// A state this build does not know. It is never recovered.
    Unrecognized,
}

impl Baseline {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Synced(_) => "synced",
            Self::Uninitialized(_) => "uninitialized",
            Self::Partial(_) => "partial",
            Self::Unrecognized => "unrecognized",
        }
    }

    fn span(self) -> Duration {
        UNINITIALIZED_SPAN
    }
}

/// The same baseline seen again and again. A different state or version
/// starts over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Watch {
    pub(super) baseline: Baseline,
    pub(super) since: Duration,
    pub(super) last: Duration,
    pub(super) reads: u32,
}

impl Watch {
    pub(super) fn seen(previous: Option<Self>, baseline: Baseline, now: Duration) -> Self {
        match previous {
            Some(previous) if previous.baseline == baseline => Self {
                reads: previous.reads.saturating_add(1),
                last: now,
                ..previous
            },
            _ => Self {
                baseline,
                since: now,
                last: now,
                reads: 1,
            },
        }
    }

    fn settled(&self) -> bool {
        self.reads >= 2 && self.last.saturating_sub(self.since) >= self.baseline.span()
    }
}

/// Everything the decision depends on. It holds no clock and does no I/O.
pub(super) struct Facts {
    pub(super) now: Duration,
    pub(super) unix: u64,
    pub(super) connected_since: Option<Duration>,
    pub(super) proven: bool,
    pub(super) watch: Option<Watch>,
    pub(super) writes_pending: bool,
    pub(super) syncing: bool,
    pub(super) paired_this_session: bool,
    pub(super) attempted_this_epoch: bool,
    pub(super) running: bool,
    /// `None` when the stored record cannot be read.
    pub(super) record: Option<ListRecovery>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Decision {
    Start,
    /// Not now; the same facts can allow it later.
    Hold(Reason),
    /// Not on any amount of waiting.
    Never(Reason),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Reason {
    Synced,
    Partial,
    Unrecognized,
    BadMeta,
    Refused,
    Cap,
    Unproven,
    Running,
    Disconnected,
    Unstable,
    Paired,
    Pending,
    Syncing,
    Epoch,
    Gap,
    NoRead,
    Observing,
}

impl Reason {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Synced => "synced",
            Self::Partial => "partial",
            Self::Unrecognized => "unrecognized",
            Self::BadMeta => "bad_meta",
            Self::Refused => "refused",
            Self::Cap => "cap",
            Self::Unproven => "unproven",
            Self::Running => "running",
            Self::Disconnected => "disconnected",
            Self::Unstable => "unstable",
            Self::Paired => "paired",
            Self::Pending => "pending",
            Self::Syncing => "syncing",
            Self::Epoch => "epoch",
            Self::Gap => "gap",
            Self::NoRead => "no_read",
            Self::Observing => "observing",
        }
    }

    /// The reasons worth a log line. The others are the ordinary wait.
    fn is_reported(self) -> bool {
        !matches!(
            self,
            Self::Running | Self::Unstable | Self::NoRead | Self::Observing
        )
    }
}

/// Whether the worker may ask the server for a snapshot of `regular` now.
pub(super) fn decide(facts: &Facts) -> Decision {
    use Decision::{Hold, Never, Start};
    match facts.watch.map(|watch| watch.baseline) {
        Some(Baseline::Synced(_)) => return Never(Reason::Synced),
        Some(Baseline::Partial(_)) => return Never(Reason::Partial),
        Some(Baseline::Unrecognized) => return Never(Reason::Unrecognized),
        _ => {}
    }
    let Some(record) = facts.record else {
        return Never(Reason::BadMeta);
    };
    if record.outcome == RecoveryOutcome::Refused {
        return Never(Reason::Refused);
    }
    if !facts.proven {
        return Never(Reason::Unproven);
    }
    let Some(connected_since) = facts.connected_since else {
        return Hold(Reason::Disconnected);
    };
    if facts.running {
        return Hold(Reason::Running);
    }
    if record.attempts >= MAX_ATTEMPTS {
        return Never(Reason::Cap);
    }
    if facts.paired_this_session {
        return Hold(Reason::Paired);
    }
    if facts.writes_pending {
        return Hold(Reason::Pending);
    }
    if facts.syncing {
        return Hold(Reason::Syncing);
    }
    if facts.attempted_this_epoch {
        return Hold(Reason::Epoch);
    }
    let required_gap = match record.attempts {
        0 => 0,
        1 => SECOND_ATTEMPT_AFTER,
        _ => THIRD_ATTEMPT_AFTER,
    };
    if facts.unix.saturating_sub(record.last) < required_gap {
        return Hold(Reason::Gap);
    }
    if facts.now.saturating_sub(connected_since) < STABLE_CONNECTION {
        return Hold(Reason::Unstable);
    }
    let Some(watch) = facts.watch else {
        return Hold(Reason::NoRead);
    };
    if !watch.settled() {
        return Hold(Reason::Observing);
    }
    Start
}

/// Whether the window should say the lists are on their way. A request that
/// has run past [`UI_PATIENCE`] no longer does.
pub(super) fn promises_lists(decision: Decision, running_for: Option<Duration>) -> bool {
    match decision {
        Decision::Start | Decision::Hold(Reason::Observing | Reason::Unstable) => true,
        Decision::Hold(Reason::Running) => running_for.is_some_and(|elapsed| elapsed < UI_PATIENCE),
        Decision::Hold(_) | Decision::Never(_) => false,
    }
}

impl ListRecoveryVerdict {
    /// The outcome stored for an attempt, or `None` when the verdict proves
    /// that no snapshot was requested and the saved budget stays intact.
    fn spent_outcome(self) -> Option<RecoveryOutcome> {
        match self {
            Self::Complete => Some(RecoveryOutcome::Complete),
            Self::Incomplete | Self::Retryable => Some(RecoveryOutcome::Incomplete),
            Self::Refused => Some(RecoveryOutcome::Refused),
            Self::NotConnected | Self::Failed | Self::Stale => Some(RecoveryOutcome::Failed),
            Self::NotAdmitted | Self::NotNeeded => None,
        }
    }

    /// Whether snapshot pages may still reach the worker as full-sync events.
    /// `Stale` keeps the window: pages committed before the connection retired
    /// can replay later.
    fn may_replay(self) -> bool {
        !matches!(self, Self::NotAdmitted | Self::NotNeeded)
    }

    fn label(self) -> &'static str {
        match self {
            Self::Complete => "complete",
            Self::Incomplete => "incomplete",
            Self::Refused => "refused",
            Self::NotAdmitted => "not_admitted",
            Self::NotNeeded => "not_needed",
            Self::Stale => "stale",
            Self::Retryable => "retryable",
            Self::NotConnected => "not_connected",
            Self::Failed => "failed",
        }
    }
}

/// The part of the SDK's answer the verdict depends on.
struct GuardedReply {
    sync_state: ChatLabelsSyncState,
    report: AppStateResyncReport,
}

impl From<ChatLabelsRebuild> for GuardedReply {
    fn from(rebuild: ChatLabelsRebuild) -> Self {
        Self {
            sync_state: rebuild.view.sync_state,
            report: rebuild.report,
        }
    }
}

impl GuardedReply {
    fn verdict(&self) -> ListRecoveryVerdict {
        let synced = matches!(self.sync_state, ChatLabelsSyncState::Synced { .. });
        let current = synced || matches!(self.sync_state, ChatLabelsSyncState::Partial { .. });
        if !self.report.fatal.is_empty() {
            ListRecoveryVerdict::Refused
        } else if !self.report.retryable.is_empty() {
            ListRecoveryVerdict::Retryable
        } else if current && self.report == AppStateResyncReport::default() {
            ListRecoveryVerdict::NotNeeded
        } else if synced && self.report.all_synced() {
            ListRecoveryVerdict::Complete
        } else {
            ListRecoveryVerdict::Incomplete
        }
    }
}

fn verdict_of(result: Result<GuardedReply, AppStateError>) -> ListRecoveryVerdict {
    match result {
        Ok(reply) => reply.verdict(),
        Err(AppStateError::StaleConnection) => ListRecoveryVerdict::Stale,
        Err(AppStateError::NotConnected) => ListRecoveryVerdict::NotConnected,
        Err(_) => ListRecoveryVerdict::Failed,
    }
}

/// Asks the SDK to rebuild an `Uninitialized` projection on the connection the
/// guard captured and reduces the answer to a verdict. The SDK rereads the
/// projection under its collection reservation and sends nothing for `Synced`
/// or `Partial`. The report names and identifies nothing in a way the log may
/// keep, so none of it leaves this function. Never cancel after entry.
async fn rebuild_labels(guard: &GuardedLabels<'_>) -> ListRecoveryVerdict {
    verdict_of(
        guard
            .rebuild_if_uninitialized()
            .await
            .map(GuardedReply::from),
    )
}

/// Runs the rebuild. Tests replace it.
#[cfg(test)]
pub(super) type Rebuilder = Arc<
    dyn Fn(Arc<Client>) -> std::pin::Pin<Box<dyn Future<Output = ListRecoveryVerdict> + Send>>
        + Send
        + Sync,
>;

/// Monotonic and wall-clock time. Tests move both forward together.
pub(super) struct Clock {
    origin: Instant,
    #[cfg(test)]
    skew: Duration,
}

impl Default for Clock {
    fn default() -> Self {
        Self {
            origin: Instant::now(),
            #[cfg(test)]
            skew: Duration::ZERO,
        }
    }
}

impl Clock {
    fn skew(&self) -> Duration {
        #[cfg(test)]
        {
            self.skew
        }
        #[cfg(not(test))]
        {
            Duration::ZERO
        }
    }

    pub(super) fn elapsed(&self) -> Duration {
        self.origin.elapsed() + self.skew()
    }

    pub(super) fn unix(&self) -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_secs())
            + self.skew().as_secs()
    }

    #[cfg(test)]
    pub(super) fn advance(&mut self, by: Duration) {
        self.skew += by;
    }
}

/// The request in flight. Its task is never cancelled: dropping the future
/// while the SDK applies a snapshot leaves the collection half replaced.
struct Running {
    token: u64,
    client: Arc<Client>,
    attempt: u32,
    previous: ListRecovery,
    started: Duration,
    started_unix: u64,
    epoch: u64,
}

#[derive(Default)]
pub(super) struct Recovery {
    pub(super) clock: Clock,
    store: Option<SqliteStore>,
    watch: Option<Watch>,
    connected_since: Option<Duration>,
    admission: Arc<AtomicBool>,
    /// Counts connections that reached `Connected`. One attempt at most each.
    epoch: u64,
    attempted_epoch: Option<u64>,
    /// Set by `PairSuccess` and kept for the process: the SDK's own bootstrap
    /// handles the first session of a new link.
    pub(super) paired_this_session: bool,
    running: Option<Running>,
    next_token: u64,
    updating: bool,
    replay_until: Option<Duration>,
    replay_dirty: bool,
    /// The stored record is known to be the empty one.
    record_cleared: bool,
    logged_watch: Option<(Baseline, u32)>,
    logged_reason: Option<Reason>,
    #[cfg(test)]
    pub(super) rebuild: Option<Rebuilder>,
    #[cfg(test)]
    pub(super) shutdown_join: Option<Duration>,
}

impl Recovery {
    /// What survives an account or client change. A late completion of an
    /// abandoned request must never match a later token, so the counter stays.
    pub(super) fn cleared(self) -> Self {
        self.admission.store(false, Ordering::Release);
        Self {
            clock: self.clock,
            connected_since: self.connected_since,
            admission: Arc::new(AtomicBool::new(self.connected_since.is_some())),
            epoch: self.epoch,
            paired_this_session: self.paired_this_session,
            next_token: self.next_token,
            #[cfg(test)]
            rebuild: self.rebuild,
            #[cfg(test)]
            shutdown_join: self.shutdown_join,
            ..Default::default()
        }
    }

    pub(super) fn was_updating(&self) -> bool {
        self.updating
    }

    pub(super) fn in_progress(&self) -> bool {
        self.running.is_some()
    }

    fn replay_active(&self) -> bool {
        self.running.is_some()
            || self
                .replay_until
                .is_some_and(|until| self.clock.elapsed() < until)
    }
}

impl Worker {
    fn recovery_facts(&self) -> Facts {
        let recovery = &self.custom_lists.recovery;
        let watching_synced = matches!(
            recovery.watch.map(|watch| watch.baseline),
            Some(Baseline::Synced(_))
        );
        Facts {
            now: recovery.clock.elapsed(),
            unix: recovery.clock.unix(),
            connected_since: recovery
                .connected_since
                .filter(|_| self.status.is_connected()),
            proven: self
                .custom_lists
                .client
                .as_ref()
                .is_some_and(|client| self.custom_list_account_proven(client)),
            watch: recovery.watch,
            writes_pending: !self.custom_lists.pending.is_empty()
                || !self.custom_lists.follow_ups.is_empty()
                || !self.custom_lists.batch_follow_ups.is_empty(),
            syncing: self.syncing,
            paired_this_session: recovery.paired_this_session,
            attempted_this_epoch: recovery.attempted_epoch == Some(recovery.epoch),
            running: recovery.running.is_some(),
            record: if watching_synced {
                Some(ListRecovery::default())
            } else {
                self.archive.list_recovery().ok()
            },
        }
    }

    fn running_for(&self) -> Option<Duration> {
        let recovery = &self.custom_lists.recovery;
        recovery
            .running
            .as_ref()
            .map(|running| recovery.clock.elapsed().saturating_sub(running.started))
    }

    pub(in crate::backend::worker) fn set_list_recovery_store(&mut self, store: SqliteStore) {
        self.custom_lists.recovery.store = Some(store);
    }

    async fn read_label_baseline(&mut self, view: &ChatLabelsView) -> Option<Baseline> {
        Some(match view.sync_state {
            ChatLabelsSyncState::Uninitialized => {
                // The view hides the raw collection version in this state.
                // A delta advancing `regular` still restarts the wait.
                let store = self.custom_lists.recovery.store.as_ref()?;
                let version = store
                    .get_version("regular")
                    .await
                    .ok()?
                    .map(|state| state.version);
                Baseline::Uninitialized(version)
            }
            ChatLabelsSyncState::Partial { version } => Baseline::Partial(version),
            ChatLabelsSyncState::Synced { version } => Baseline::Synced(version),
            _ => Baseline::Unrecognized,
        })
    }

    pub(super) async fn note_label_baseline(&mut self, client: &Client, view: &ChatLabelsView) {
        let baseline = self.read_label_baseline(view).await;
        if let Some(baseline) = baseline
            && self.custom_list_account_proven(client)
        {
            self.observe_label_baseline(baseline);
        } else {
            self.reset_label_observation();
        }
    }

    fn observe_label_baseline(&mut self, baseline: Baseline) {
        let was_pending =
            matches!(baseline, Baseline::Synced(_)) && self.recovery_snapshot_pending();
        let recovery = &mut self.custom_lists.recovery;
        let watch = Watch::seen(recovery.watch, baseline, recovery.clock.elapsed());
        recovery.watch = Some(watch);
        match baseline {
            Baseline::Synced(_) if !recovery.in_progress() => {
                if was_pending {
                    recovery.replay_until = Some(recovery.clock.elapsed() + REPLAY_QUIET);
                }
                self.forget_recovery_history();
            }
            Baseline::Synced(_) => {}
            Baseline::Unrecognized => {}
            Baseline::Uninitialized(_) | Baseline::Partial(_) => {
                let seen = (baseline, watch.reads.min(2));
                if recovery.logged_watch != Some(seen) {
                    recovery.logged_watch = Some(seen);
                    log::info!(
                        target: "zaptide::lists",
                        "lists: baseline={} observed={}/2",
                        baseline.label(),
                        seen.1
                    );
                }
            }
        }
    }

    /// A verified baseline ends the account's recovery history, so a later
    /// drift can be recovered again.
    fn forget_recovery_history(&mut self) {
        if self.custom_lists.recovery.record_cleared {
            return;
        }
        match self.archive.list_recovery() {
            Ok(record) if record == ListRecovery::default() => {
                self.custom_lists.recovery.record_cleared = true;
            }
            Ok(record) if record.outcome == RecoveryOutcome::Refused => {}
            Ok(_) => {
                if self
                    .archive
                    .set_list_recovery(ListRecovery::default())
                    .is_ok()
                {
                    self.custom_lists.recovery.record_cleared = true;
                }
            }
            Err(_) => {}
        }
    }

    pub(in crate::backend::worker) fn recovery_status_changed(&mut self) {
        let connected = self.status.is_connected();
        let recovery = &mut self.custom_lists.recovery;
        if connected {
            if recovery.connected_since.is_none() {
                recovery.connected_since = Some(recovery.clock.elapsed());
                recovery.epoch += 1;
                recovery.admission = Arc::new(AtomicBool::new(true));
            }
            return;
        }
        recovery.admission.store(false, Ordering::Release);
        recovery.connected_since = None;
        recovery.watch = None;
        recovery.logged_watch = None;
        recovery.logged_reason = None;
        self.sync_updating(false);
    }

    pub(in crate::backend::worker) fn mark_new_link_for_lists(&mut self) {
        self.custom_lists.recovery.paired_this_session = true;
        self.refresh_lists_updating();
    }

    pub(super) fn reset_label_observation(&mut self) {
        self.custom_lists.recovery.watch = None;
        self.custom_lists.recovery.logged_watch = None;
        self.sync_updating(false);
    }

    fn sync_updating(&mut self, updating: bool) {
        if self.custom_lists.recovery.updating != updating {
            self.custom_lists.recovery.updating = updating;
            self.emit(Event::CustomListsUpdating(updating));
        }
    }

    /// Re-evaluates what the window should say after a read or a state change.
    pub(super) fn refresh_lists_updating(&mut self) {
        let decision = decide(&self.recovery_facts());
        self.apply_updating_decision(decision);
    }

    fn apply_updating_decision(&mut self, decision: Decision) {
        let wish = self.custom_lists.recovery.watch.is_some()
            && self.custom_lists.stored.is_none()
            && promises_lists(decision, self.running_for());
        self.sync_updating(wish);
    }

    fn report_decision(&mut self, decision: Decision) {
        let reason = match decision {
            Decision::Start => None,
            Decision::Hold(reason) | Decision::Never(reason) => Some(reason),
        };
        let recovery = &mut self.custom_lists.recovery;
        if recovery.logged_reason == reason {
            return;
        }
        recovery.logged_reason = reason;
        if let Some(reason) = reason.filter(|reason| reason.is_reported()) {
            log::info!(
                target: "zaptide::lists",
                "lists: recovery skipped reason={}",
                reason.label()
            );
        }
    }

    /// Runs on the worker tick, after the local reread.
    pub(in crate::backend::worker) async fn recover_custom_lists_on_tick(&mut self) {
        if self.custom_lists.client.is_none() {
            return;
        }
        let facts = self.recovery_facts();
        if !facts.proven {
            self.reset_label_observation();
        }
        let decision = decide(&facts);
        self.report_decision(decision);
        self.apply_updating_decision(decision);
        if decision == Decision::Start {
            self.start_recovery().await;
        }
    }

    async fn start_recovery(&mut self) {
        let Some(client) = self.custom_lists.client.clone() else {
            return;
        };
        if !self.custom_list_account_proven(&client) {
            self.reset_label_observation();
            return;
        }
        if self
            .list_recovery_task
            .as_ref()
            .is_some_and(|task| !task.is_finished())
        {
            return;
        }
        let (view_reply, validated_view) = oneshot::channel();
        let (admit, permit) = oneshot::channel::<u64>();
        let guarded_client = client.clone();
        let admission = self.custom_lists.recovery.admission.clone();
        let commands = self.commands.clone();
        let generation = self.session_generation;
        #[cfg(test)]
        let rebuild = self.custom_lists.recovery.rebuild.clone();
        #[cfg(test)]
        let withdrawal = self.custom_lists.withdrawal.clone();
        // The guard borrows the client, so both live in this task from the
        // validation read through admission. The worker reserves first.
        let task = tokio::spawn(async move {
            let labels = guarded_client.labels();
            #[cfg(test)]
            let synthetic = rebuild.is_some();
            #[cfg(not(test))]
            let synthetic = false;
            let guard = if synthetic {
                None
            } else {
                let Ok(guard) = labels.guard() else { return };
                Some(guard)
            };
            let view = match &guard {
                Some(guard) => guard.view().await,
                None => labels.view().await,
            };
            let Ok(view) = view else { return };
            if view_reply.send(view).is_err() {
                return;
            }
            let Ok(token) = permit.await else { return };
            let verdict = if !admission.load(Ordering::Acquire) {
                ListRecoveryVerdict::NotAdmitted
            } else if let Some(guard) = &guard {
                rebuild_labels(guard).await
            } else {
                #[cfg(test)]
                {
                    match rebuild {
                        Some(rebuild)
                            if withdrawal.as_ref().is_none_or(|signal| !signal.is_fired()) =>
                        {
                            rebuild(guarded_client).await
                        }
                        _ => ListRecoveryVerdict::NotAdmitted,
                    }
                }
                #[cfg(not(test))]
                ListRecoveryVerdict::NotAdmitted
            };
            let _ = Completion {
                generation,
                done: Done::ListRecoveryFinished { token, verdict },
            }
            .send(&commands);
        });
        let Ok(view) = validated_view.await else {
            self.reset_label_observation();
            return;
        };
        if !self.custom_list_account_proven(&client) {
            self.reset_label_observation();
            return;
        }
        if view.is_synced() {
            self.update_custom_lists(&client, view).await;
            self.refresh_lists_updating();
            return;
        }
        self.note_label_baseline(&client, &view).await;
        let facts = self.recovery_facts();
        if decide(&facts) != Decision::Start || !self.custom_list_account_proven(&client) {
            self.refresh_lists_updating();
            return;
        }
        let (Some(previous), Some(watch)) = (facts.record, facts.watch) else {
            return;
        };
        let attempt = previous.attempts + 1;
        let recovery = &mut self.custom_lists.recovery;
        recovery.attempted_epoch = Some(recovery.epoch);
        // Written before anything is asked, so an app closed mid-request still
        // spends the attempt.
        let started = ListRecovery {
            attempts: attempt,
            last: facts.unix,
            outcome: RecoveryOutcome::Started,
        };
        if self.archive.set_list_recovery(started).is_err() {
            log::info!(target: "zaptide::lists", "lists: recovery skipped reason=bad_meta");
            self.sync_updating(false);
            return;
        }
        recovery.record_cleared = false;
        recovery.next_token += 1;
        let token = recovery.next_token;
        recovery.running = Some(Running {
            token,
            client: client.clone(),
            attempt,
            previous,
            started: facts.now,
            started_unix: facts.unix,
            epoch: recovery.epoch,
        });
        log::info!(
            target: "zaptide::lists",
            "lists: recovery start attempt={attempt} epoch={} baseline={}",
            recovery.epoch,
            watch.baseline.label()
        );
        log_archive_counts(&self.archive, "before");
        self.list_recovery_task = Some(task);
        let _ = admit.send(token);
        self.refresh_lists_updating();
    }

    pub(in crate::backend::worker) async fn list_recovery_finished(
        &mut self,
        token: u64,
        verdict: ListRecoveryVerdict,
    ) {
        let recovery = &mut self.custom_lists.recovery;
        let Some(running) = recovery.running.take_if(|running| running.token == token) else {
            return;
        };
        let current = self
            .custom_lists
            .client
            .as_ref()
            .is_some_and(|client| Arc::ptr_eq(client, &running.client));
        if current && verdict.may_replay() {
            recovery.replay_until = Some(recovery.clock.elapsed() + REPLAY_QUIET);
        }
        if !current || !self.custom_list_account_proven(&running.client) {
            self.reset_label_observation();
            return;
        }
        let recorded = match verdict.spent_outcome() {
            Some(outcome) => ListRecovery {
                attempts: running.attempt,
                last: running.started_unix,
                outcome,
            },
            None => running.previous,
        };
        if self.archive.set_list_recovery(recorded).is_err() {
            log::info!(target: "zaptide::lists", "lists: recovery result_record=failed");
        }
        let recovery = &mut self.custom_lists.recovery;
        recovery.attempted_epoch = Some(running.epoch);
        recovery.record_cleared = false;
        let elapsed = recovery.clock.elapsed().saturating_sub(running.started);
        self.refresh_custom_lists().await;
        self.refresh_lists_updating();
        let (baseline, version) = match self.custom_lists.recovery.watch.map(|watch| watch.baseline)
        {
            Some(Baseline::Synced(version)) => ("synced", Some(version)),
            Some(baseline) => (baseline.label(), None),
            None => ("unread", None),
        };
        let stored = self.custom_lists.stored.as_deref().unwrap_or_default();
        log::info!(
            target: "zaptide::lists",
            "lists: recovery end attempt={} verdict={} baseline={baseline} version={} lists={} memberships={} elapsed_s={}",
            running.attempt,
            verdict.label(),
            version.map_or_else(|| "none".to_owned(), |version| version.to_string()),
            stored.len(),
            stored.iter().map(|list| list.chats.len()).sum::<usize>(),
            elapsed.as_secs()
        );
        log_archive_counts(&self.archive, "after");
    }

    /// Whether a replayed mutation must be ignored: the snapshot re-sends the
    /// whole collection, and acting on it would revive deleted chats and
    /// overwrite settings the account holder changed here.
    pub(in crate::backend::worker) fn drops_replayed_mutation(&self, from_full_sync: bool) -> bool {
        // At the pinned SDK revision both mutation schemas belong to Regular.
        from_full_sync && self.custom_lists.recovery.replay_active()
    }

    fn recovery_snapshot_pending(&self) -> bool {
        let recovery = &self.custom_lists.recovery;
        !matches!(
            recovery.watch.map(|watch| watch.baseline),
            Some(Baseline::Synced(_))
        ) && !recovery.record_cleared
            && self
                .archive
                .list_recovery()
                .is_ok_and(|record| record.attempts != 0)
    }

    /// Holds a label event for one reread at the end of the window.
    pub(in crate::backend::worker) fn defers_label_reread(&mut self) -> bool {
        let recovery = &mut self.custom_lists.recovery;
        if recovery.replay_active() {
            recovery.replay_dirty = true;
            return true;
        }
        false
    }

    pub(super) fn take_expired_replay_reread(&mut self) -> bool {
        let recovery = &mut self.custom_lists.recovery;
        if recovery.running.is_some()
            || recovery
                .replay_until
                .is_none_or(|until| recovery.clock.elapsed() < until)
        {
            return false;
        }
        recovery.replay_until = None;
        std::mem::take(&mut recovery.replay_dirty)
    }

    fn shutdown_join(&self) -> Duration {
        #[cfg(test)]
        if let Some(limit) = self.custom_lists.recovery.shutdown_join {
            return limit;
        }
        SHUTDOWN_JOIN
    }

    pub(in crate::backend::worker) async fn wait_for_list_recovery(&mut self) {
        let Some(task) = self.list_recovery_task.take() else {
            return;
        };
        // Giving up only detaches the handle. The task is never cancelled,
        // because dropping it while the SDK applies a snapshot would leave
        // the collection half replaced.
        if tokio::time::timeout(self.shutdown_join(), task)
            .await
            .is_err()
        {
            log::warn!(
                target: "zaptide::lists",
                "lists: recovery request unanswered at shutdown, no longer waiting"
            );
        }
    }
}

fn log_archive_counts(archive: &Archive, phase: &'static str) {
    if log::log_enabled!(target: "zaptide::lists", log::Level::Debug)
        && let Ok([chats, pins, mutes, archived, messages, calls]) =
            archive.list_recovery_archive_counts()
    {
        log::debug!(
            target: "zaptide::lists",
            "lists: archive phase={phase} chats={chats} pins={pins} mutes={mutes} archived={archived} messages={messages} calls={calls}"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: u64 = 60 * 60;

    fn secs(seconds: u64) -> Duration {
        Duration::from_secs(seconds)
    }

    /// A connected, proven account whose projection was read twice, 30 s apart.
    fn ready() -> Facts {
        Facts {
            now: secs(1_000),
            unix: 2_000_000,
            connected_since: Some(secs(900)),
            proven: true,
            watch: Some(Watch {
                baseline: Baseline::Uninitialized(Some(41)),
                since: secs(960),
                last: secs(1_000),
                reads: 2,
            }),
            writes_pending: false,
            syncing: false,
            paired_this_session: false,
            attempted_this_epoch: false,
            running: false,
            record: Some(ListRecovery::default()),
        }
    }

    fn after(attempts: u32, last: u64, outcome: RecoveryOutcome) -> Option<ListRecovery> {
        Some(ListRecovery {
            attempts,
            last,
            outcome,
        })
    }

    #[test]
    fn a_ready_account_starts() {
        assert_eq!(decide(&ready()), Decision::Start);
    }

    #[test]
    fn a_synced_baseline_never_starts_whatever_the_attempt_count() {
        for attempts in 0..=2 {
            for baseline in [Baseline::Synced(7), Baseline::Synced(0)] {
                let facts = Facts {
                    watch: Some(Watch {
                        baseline,
                        since: secs(0),
                        last: secs(1_000),
                        reads: 9,
                    }),
                    record: after(attempts, 0, RecoveryOutcome::Failed),
                    ..ready()
                };
                assert_eq!(decide(&facts), Decision::Never(Reason::Synced));
            }
        }
    }

    #[test]
    fn an_unrecognized_baseline_never_starts() {
        let facts = Facts {
            watch: Some(Watch {
                baseline: Baseline::Unrecognized,
                since: secs(0),
                last: secs(1_000),
                reads: 9,
            }),
            ..ready()
        };
        assert_eq!(decide(&facts), Decision::Never(Reason::Unrecognized));
    }

    #[test]
    fn one_read_waits_and_two_reads_closer_than_the_span_wait() {
        let facts = |reads, since| Facts {
            watch: Some(Watch {
                baseline: Baseline::Uninitialized(Some(41)),
                since: secs(since),
                last: secs(1_000),
                reads,
            }),
            ..ready()
        };
        assert_eq!(decide(&facts(1, 0)), Decision::Hold(Reason::Observing));
        assert_eq!(decide(&facts(2, 971)), Decision::Hold(Reason::Observing));
        assert_eq!(decide(&facts(2, 970)), Decision::Start);
    }

    #[test]
    fn no_read_at_all_waits() {
        let facts = Facts {
            watch: None,
            ..ready()
        };
        assert_eq!(decide(&facts), Decision::Hold(Reason::NoRead));
    }

    #[test]
    fn partial_projection_never_schedules_a_snapshot() {
        let facts = Facts {
            watch: Some(Watch {
                baseline: Baseline::Partial(5),
                since: secs(0),
                last: secs(1_000),
                reads: 4,
            }),
            ..ready()
        };
        assert_ne!(decide(&facts), Decision::Start);
        assert!(!promises_lists(decide(&facts), None));
    }

    #[test]
    fn a_partial_projection_does_not_start_after_waiting() {
        let facts = |since| Facts {
            watch: Some(Watch {
                baseline: Baseline::Partial(5),
                since: secs(since),
                last: secs(1_000),
                reads: 4,
            }),
            ..ready()
        };
        assert_eq!(decide(&facts(920)), Decision::Never(Reason::Partial));
        assert_eq!(decide(&facts(911)), Decision::Never(Reason::Partial));
        assert_eq!(decide(&facts(910)), Decision::Never(Reason::Partial));
    }

    #[test]
    fn letting_time_pass_after_two_close_reads_does_not_start() {
        let first = Watch::seen(None, Baseline::Uninitialized(Some(41)), secs(950));
        let last = Watch::seen(Some(first), first.baseline, secs(951));
        let facts = Facts {
            watch: Some(last),
            ..ready()
        };
        assert_eq!(decide(&facts), Decision::Hold(Reason::Observing));
    }

    #[test]
    fn a_new_state_or_version_starts_the_observation_over() {
        let first = Watch::seen(None, Baseline::Partial(5), secs(0));
        let same = Watch::seen(Some(first), Baseline::Partial(5), secs(30));
        assert_eq!((same.since, same.reads), (secs(0), 2));
        let advanced = Watch::seen(Some(same), Baseline::Partial(6), secs(60));
        assert_eq!((advanced.since, advanced.reads), (secs(60), 1));
        let other = Watch::seen(Some(advanced), Baseline::Uninitialized(Some(41)), secs(90));
        assert_eq!((other.since, other.reads), (secs(90), 1));
    }

    #[test]
    fn the_conditions_that_forbid_a_start_each_do() {
        let cases: [(&str, Facts, Decision); 8] = [
            (
                "disconnected",
                Facts {
                    connected_since: None,
                    ..ready()
                },
                Decision::Hold(Reason::Disconnected),
            ),
            (
                "connected under 30 s",
                Facts {
                    connected_since: Some(secs(971)),
                    ..ready()
                },
                Decision::Hold(Reason::Unstable),
            ),
            (
                "a new link this session",
                Facts {
                    paired_this_session: true,
                    ..ready()
                },
                Decision::Hold(Reason::Paired),
            ),
            (
                "a list write pending",
                Facts {
                    writes_pending: true,
                    ..ready()
                },
                Decision::Hold(Reason::Pending),
            ),
            (
                "history syncing",
                Facts {
                    syncing: true,
                    ..ready()
                },
                Decision::Hold(Reason::Syncing),
            ),
            (
                "an attempt on this connection",
                Facts {
                    attempted_this_epoch: true,
                    ..ready()
                },
                Decision::Hold(Reason::Epoch),
            ),
            (
                "a recovery running",
                Facts {
                    running: true,
                    ..ready()
                },
                Decision::Hold(Reason::Running),
            ),
            (
                "an account that is not proven",
                Facts {
                    proven: false,
                    ..ready()
                },
                Decision::Never(Reason::Unproven),
            ),
        ];
        for (name, facts, expected) in cases {
            assert_eq!(decide(&facts), expected, "{name}");
        }
    }

    #[test]
    fn attempts_are_capped_and_spaced() {
        let at = |attempts, since: u64| Facts {
            record: after(attempts, 2_000_000 - since, RecoveryOutcome::Failed),
            ..ready()
        };
        assert_eq!(decide(&at(1, 6 * HOUR - 1)), Decision::Hold(Reason::Gap));
        assert_eq!(decide(&at(1, 6 * HOUR)), Decision::Start);
        assert_eq!(decide(&at(2, 24 * HOUR - 1)), Decision::Hold(Reason::Gap));
        assert_eq!(decide(&at(2, 24 * HOUR)), Decision::Start);
        assert_eq!(decide(&at(3, 7 * 24 * HOUR)), Decision::Never(Reason::Cap));
    }

    #[test]
    fn a_clock_that_moved_back_does_not_shorten_the_gap() {
        let facts = Facts {
            record: after(1, 2_000_000 + 10 * HOUR, RecoveryOutcome::Failed),
            ..ready()
        };
        assert_eq!(decide(&facts), Decision::Hold(Reason::Gap));
    }

    #[test]
    fn an_unreadable_record_never_starts() {
        let facts = Facts {
            record: None,
            ..ready()
        };
        assert_eq!(decide(&facts), Decision::Never(Reason::BadMeta));
    }

    #[test]
    fn a_refusal_by_the_server_never_starts_again() {
        let facts = Facts {
            record: after(1, 0, RecoveryOutcome::Refused),
            ..ready()
        };
        assert_eq!(decide(&facts), Decision::Never(Reason::Refused));
    }

    #[test]
    fn a_thousand_ticks_after_a_failure_never_start_again() {
        for tick in 0..1_000u64 {
            let facts = Facts {
                now: secs(1_000 + tick * 5),
                unix: 2_000_000 + 6 * HOUR + tick * 5,
                attempted_this_epoch: true,
                record: after(1, 2_000_000, RecoveryOutcome::Failed),
                ..ready()
            };
            assert_eq!(decide(&facts), Decision::Hold(Reason::Epoch));
            let next_connection = Facts {
                attempted_this_epoch: false,
                ..facts
            };
            assert_eq!(decide(&next_connection), Decision::Start);
        }
    }

    #[test]
    fn the_window_promises_lists_only_while_a_start_is_near_or_patience_lasts() {
        assert!(promises_lists(Decision::Start, None));
        assert!(promises_lists(Decision::Hold(Reason::Observing), None));
        assert!(promises_lists(Decision::Hold(Reason::Unstable), None));
        assert!(promises_lists(
            Decision::Hold(Reason::Running),
            Some(secs(119))
        ));
        assert!(!promises_lists(
            Decision::Hold(Reason::Running),
            Some(secs(120))
        ));
        for reason in [
            Reason::Gap,
            Reason::Epoch,
            Reason::Disconnected,
            Reason::Paired,
        ] {
            assert!(!promises_lists(Decision::Hold(reason), None), "{reason:?}");
        }
        for reason in [
            Reason::Synced,
            Reason::Cap,
            Reason::Refused,
            Reason::BadMeta,
        ] {
            assert!(!promises_lists(Decision::Never(reason), None), "{reason:?}");
        }
    }

    #[test]
    fn only_verdicts_that_requested_nothing_keep_the_saved_budget() {
        use ListRecoveryVerdict::*;
        for (verdict, outcome) in [
            (Complete, Some(RecoveryOutcome::Complete)),
            (Incomplete, Some(RecoveryOutcome::Incomplete)),
            (Retryable, Some(RecoveryOutcome::Incomplete)),
            (Refused, Some(RecoveryOutcome::Refused)),
            (NotConnected, Some(RecoveryOutcome::Failed)),
            (Failed, Some(RecoveryOutcome::Failed)),
            (NotAdmitted, None),
            (NotNeeded, None),
            (Stale, Some(RecoveryOutcome::Failed)),
        ] {
            assert_eq!(verdict.spent_outcome(), outcome, "{verdict:?}");
        }
    }

    #[test]
    fn replay_window_excludes_only_verdicts_proving_no_request() {
        use ListRecoveryVerdict::*;
        assert!(!NotAdmitted.may_replay());
        assert!(!NotNeeded.may_replay());
        assert!(Stale.may_replay());
        assert!(Retryable.may_replay());
    }

    fn reply(
        sync_state: ChatLabelsSyncState,
        edit: impl FnOnce(&mut AppStateResyncReport),
    ) -> GuardedReply {
        let mut report = AppStateResyncReport::default();
        edit(&mut report);
        GuardedReply { sync_state, report }
    }

    fn regular() -> Vec<whatsapp_rust::WAPatchName> {
        vec![whatsapp_rust::WAPatchName::Regular]
    }

    #[test]
    fn a_synced_or_partial_projection_with_an_empty_report_asks_for_nothing() {
        for state in [
            ChatLabelsSyncState::Synced { version: 9 },
            ChatLabelsSyncState::Partial { version: 8 },
        ] {
            assert_eq!(
                reply(state, |_| {}).verdict(),
                ListRecoveryVerdict::NotNeeded
            );
        }
    }

    #[test]
    fn a_snapshot_that_synced_the_collection_into_a_verified_view_is_complete() {
        let reply = reply(ChatLabelsSyncState::Synced { version: 42 }, |report| {
            report.synced = regular();
        });
        assert_eq!(reply.verdict(), ListRecoveryVerdict::Complete);
    }

    #[test]
    fn a_snapshot_that_leaves_the_view_unverified_is_incomplete() {
        for state in [
            ChatLabelsSyncState::Uninitialized,
            ChatLabelsSyncState::Partial { version: 42 },
        ] {
            let reply = reply(state, |report| report.synced = regular());
            assert_eq!(reply.verdict(), ListRecoveryVerdict::Incomplete);
        }
        assert_eq!(
            reply(ChatLabelsSyncState::Uninitialized, |_| {}).verdict(),
            ListRecoveryVerdict::Incomplete
        );
    }

    #[test]
    fn retryable_and_fatal_collections_are_told_apart_from_each_other_and_from_current() {
        assert_eq!(
            reply(ChatLabelsSyncState::Uninitialized, |report| {
                report.retryable = regular();
            })
            .verdict(),
            ListRecoveryVerdict::Retryable
        );
        assert_eq!(
            reply(ChatLabelsSyncState::Uninitialized, |report| {
                report.fatal = regular();
            })
            .verdict(),
            ListRecoveryVerdict::Refused
        );
        assert_eq!(
            reply(ChatLabelsSyncState::Partial { version: 8 }, |report| {
                report.retryable = regular();
            })
            .verdict(),
            ListRecoveryVerdict::Retryable
        );
    }

    #[test]
    fn sdk_errors_map_to_the_verdict_that_matches_what_they_prove() {
        assert_eq!(
            verdict_of(Err(AppStateError::StaleConnection)),
            ListRecoveryVerdict::Stale
        );
        assert_eq!(
            verdict_of(Err(AppStateError::NotConnected)),
            ListRecoveryVerdict::NotConnected
        );
        assert_eq!(
            verdict_of(Err(AppStateError::InvalidRequest(String::new()))),
            ListRecoveryVerdict::Failed
        );
    }
}
