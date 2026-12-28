# Architecture contracts

Read the relevant section before changing a subsystem. These are required
constraints, not a history of fixes. See [ARCHITECTURE.md](../ARCHITECTURE.md)
for layout and [AGENTS.md](../AGENTS.md) for privacy and workflow rules.

## Worker and lifecycle

Operation implementations belong in `src/backend/worker/`; shared state,
batch invariants and orchestration stay in the parent. Startup connects before
staging cleanup or archive re-derivation. Maintenance yields between 256-row
steps, interleaving incoming events. Archive batches emit only after commit
and restore protected in-memory state on rollback.

Account-bound results use `Command::Completed(Completion { generation, done })`.
Keep the central session guard separate from avatar, request, attempt, call
and privacy generations. A completed media sweep releases its running slot
before stale-result rejection, including after an account change.

Stale results and failed enqueue discard only owned staging paths, never
destination files, and notify waiting outbound-batch and group-recipient
callbacks once with `false`. Owned deferred-download drop uses the same path.
Successful enqueue followed by receiver shutdown is not covered by that
cleanup; never add cleanup `Drop` to cloneable completion payloads.

`application::OpenChatState` centralizes reset state, but callers retain
cleanup order. Leaving an account preserves starred messages; complete chat
reset clears them. Invalidate request tokens and preserve callback ownership.
Resource permits in `src/shared_resource.rs` remain separate by workload.

The window owns presence through `Command::SetOnline` and
`application/chat/presence.rs`; the worker announces it in `worker/presence.rs`.
Keep `PresencePolicy::Manual`. Automatic announces availability on reconnect
and prevents the phone from notifying while the linked device is online.

`src/logging.rs` installs the only `log` backend. Records from other crates,
mainly whatsapp-rust, are redacted before output: a rendered protocol node
keeps only its tag and digit runs of seven or more are masked. ZapTide's own
records are not redacted, so they must not contain personal data in the first
place. GLib and GTK messages use GLib's writer and are not redacted.

Quitting shuts the backend down on a thread before calling
`self.app.quit()`. GApplication provides single-instance
activation. Notification presentation belongs in `src/native_notifications.rs`.
Updates belong to the package manager or Flatpak remote, never an app updater.

## Archive and credentials

The archive stores messages, chats, contacts and privacy-ID mappings. History
replays at linking, so the local archive is the only retained copy. Preserve
raw protobufs: they carry attachment-fetch keys.

`archive/encryption.rs` opens SQLCipher with a random key managed through oo7
in `archive/secrets.rs`. Outside Flatpak, find credentials in any Secret
Service collection and create no duplicate. Inside Flatpak, use the Secret
portal's file keyring. Copy a missing key once from the legacy Secret Service
item, then read it back from disk before use. Never write or delete that
legacy item. Packaging documents the no-portal fallback and migration gate.

Keyring work runs in order on one thread. GTK waits only for the one-time key
copy during legacy-layout migration, for at most two minutes. Plaintext
migration checkpoints the old WAL and verifies encrypted staging before
atomic replacement. Missing or locked keys stop linking; no disposable archive.
Tests use fixtures and mock credentials only.

`backend/worker/device_store.rs` encrypts `session.db` with an HKDF key derived
from the folder's archive key, not a second keyring item. Apply the key through
a connection hook to every pooled connection. Create a new key only when
neither database in the folder is encrypted.

## History, identity and receipts

Canonicalize incoming JIDs with `Worker::canonical`. File privacy-ID chats
under their phone-number ID once the mapping is known. Page the archive first;
only request phone history after it is exhausted. `Command::FetchOlder` uses
`Client::fetch_message_history`, answered by `HistorySync` with
`sync_type == ON_DEMAND`. A named chat with no messages requests history on
load or open, anchored at the present with an empty message ID.

Verified privacy-ID mappings join both archived histories in a savepoint and
repair older splits when opening the archive. Never infer a mapping from a
name or avatar. Keep unique message rowids, attachment keys and poll senders.
Resolve old completion addresses without changing their request, attempt or
payload guards. Publish identity redirects only after the owning batch commits;
redirect the open composer before replacing the chat list and reject old pages.
Authorize queued sends against the canonical destination. Keep ordinary drafts
separate from edit buffers and resolve delayed picker results through verified
aliases. A revocation already confirmed in either history invalidates pending
rollback ownership; restore that ownership if the enclosing batch rolls back.

Group names and members use `groups().get_metadata` through `pump_group_info`,
one request at a time, two per five-second tick. Retry failures from 30 seconds
with doubling backoff, at most seven tries. Item-not-found, forbidden and
not-authorized are final. Do not turn history sync into a metadata-query burst.

Group delivery saves recipients when filing each outgoing message, records
individual receipts and takes the least advanced recipient. Never promote a
group from one reader, apply a receipt to earlier messages or infer historical
recipients from current members. History trusts the phone's aggregate status,
not a partial `user_receipt` list.

Private read-state writes use `regular_low`. `backend::read_sync` serializes
them and backs off the whole queue on failure; do not add per-chat retry
queues. Pending positions remain archived until acknowledged. Snapshot
recovery and no-progress conflict detection belong to whatsapp-rust.

whatsapp-rust handles receipts inline but decrypts messages in per-chat lanes,
so a read from another of our devices can arrive before its message. Remember
such message ids in memory, at most 1,024, and apply each one when the
incoming message is stored: it neither counts as unread nor notifies.

The linked-device name and icon come from `DevicePropsOverride` in `start_bot`:
`os` names the device and platform type picks its icon. Changes take effect
only after unlinking and pairing again.

## Deletion sync

A deletion reaches the phone and other linked devices only when a person
confirmed it in a dialog. `Command::DeleteLocal`, `ClearChat` and `DeleteChat`
are the only entry points. `backend/worker/remote_delete.rs` checks the request
against the archive, then removes the local rows and queues the request in the
`remote_deletions` table inside one savepoint (`Archive::atomically`).

Never derive a remote deletion from what the archive lacks. A missing row, a
reset or corrupted archive, an incomplete history sync or an incoming phone
event must not queue, send or retry one. Incoming deletion events change only
the archive and never queue a request, so a deletion cannot echo between
devices. The queue is cleared with the archive on unlinking.

A message request needs the archived row and a sender that can be addressed.
A chat-level request needs at least one archived message and carries the
newest message's timestamp as its range, so nothing newer than what the person
saw is covered. A chat with no archived message is removed locally only, with
a notice. Newsletters, status and broadcast lists are local only. Requests are
keyed by their target; repeating one queues no second row, and a chat-level
request replaces its queued twin only when it reaches a newer message.

`pump_remote_deletions` runs each tick and sends one request at a time. It
waits unless the link is `Connected`, history sync is quiet, privacy ids are
resolved and no logout cleanup is pending. Only the phone's acceptance removes
a row. A result applies only to the range sent by that attempt, even if a
newer request for the same chat arrived while it was in flight.
A failure or timeout keeps it and backs off from 30 seconds to 15
minutes. After six failures or 14 days it is dropped, leaving the local
deletion in place. Keep this queue separate from the read-state queue.

Incoming chat deletions and clears are bounded by the action's message range.
Without a valid range, keep the archive unchanged. The action timestamp says
when the deletion was requested, not which messages it covered.

## Pins and disappearing messages

Pins live in their own `pins` table, keyed by chat and message id. Each change
carries the sender's timestamp, the newest wins, and an unpin is kept as a
marker, so the order history and live events arrive in cannot undo a later
change. Deleting a message drops its pin by trigger, and chat identity merges
copy pins with the stars. `Event::Pinned` is private content and waits for
privacy confirmation like the other chat events. A pin or timer change reaches
the archive only after WhatsApp accepted it.

A message with a timer remembers when it runs out in `messages.expires_at`
(send time plus the timer it was sent with, never the chat's current timer).
`messages.kept` records a keep event recognized by the app. A replay cannot
extend a known deadline and newly loaded pages and previews exclude overdue
messages unless kept. `pump_expiry` removes due rows at most every 30 seconds,
up to 200 at a time. It queues cleanup only for files it can identify in the
app-managed cache, and preserves files in use by another message. Expiry is
local and never queues a remote deletion.

Chat events such as a pin or a timer change are `Content::System` rows. They
are stored like messages so they keep their place, but they skip unread
counts, receipts and notifications. They do not advance chat activity or
bound archive and deletion requests sent to the phone.

## Custom lists

The worker reads `client.labels().view()`, the SDK's persisted projection.
Only a `Synced` view replaces the catalogue: `Uninitialized` and `Partial`
leave the previous catalogue untouched. `Event::CustomLists(None)` means no
baseline is known. With `CustomListsUpdating(true)`, the filter popover and
Lists dialog show progress instead of suggesting the catalogue is empty.
"No custom lists" appears only for a confirmed empty catalogue. A verified
catalogue ends progress even if the final `false` is lost. An open surface
announces the arrival of a populated catalogue once without moving focus.
Eligible chat menus show an unavailable, updating or offline reason when
membership cannot be changed. Their custom check items display confirmed
membership without toggling optimistically. The dispatch checks the account,
connection, chat, list identity, editability and membership again before
requesting a write; catalogue and link updates close an open menu.

The projection lives in the device store, which can belong to another account
than the archive. Both `PairSuccess` and `Connected` can record the worker's
account identity. `refresh_custom_lists` compares that identity with the
device store's phone number (PN) and LID. A field is comparable only if both
sides know it. The worker reads the projection only if at least one
comparable field matches and no comparable field differs.

A list write adds or removes a chat, deletes, creates or renames a list. It requires
a connected worker, a fresh `Synced` read bracketed by account checks, and an
editable custom destination in that read. For membership changes, the worker
resolves chat aliases and checks the account's archive before sending. Missing
rows and archive read errors reject the request without sending. Adding a
chat the list already holds, or removing one it does not hold, sends nothing.
The list can store one chat under several IDs, including PN, LID and device
forms. A removal names every matching stored association, deduplicating only
identical SDK patch indexes. It does not rewrite those IDs to the canonical
ID used for comparison and display.

Pending requests are separate from committed membership and carry their
kind. Learning an alias republishes the catalogue when it changes a member or
pending chat's canonical ID. While a request is pending, the same canonical
pair accepts no second membership request. A pending deletion excludes all
writes to its list, and a deletion cannot start while a membership change
for that list is pending. Rename and deletion exclude each other on the
same list. A second rename of that list cannot start while one is pending.
Membership changes use separate mutation keys and can proceed during a
rename. The SDK reply alone never confirms a request.
A `Synced` read through that request's original SDK guard must show the chat
present for an addition, the chat absent for a removal, or the list absent
for a deletion. An account-verified read without that guard can still update
the visible catalogue, but cannot settle the request. The notice
describes the resulting state, which another device can produce. Absence
never starts or repeats a write. The account-scoped action carries its
displayed destination name for feedback, including rejections before a
request becomes pending. Deletion also carries the raw name from the
confirmed row. The worker compares it with the guarded persisted definition
before sending; a mismatch requires a new confirmation. This check is local,
not a conditional server write. The SDK's conflict handling does not repeat
the name comparison after the write has been handed off. When a list disappears,
its pending membership requests end as unavailable. A list that stops being
editable ends any requests for that list as unavailable. Account switches and
link status changes discard pending requests and their names. The worker
checks the session generation and request ID
before applying each completion. These checks do not undo a patch already
sent.

For correlated batch membership results, loss of the destination after a
write entered the SDK is unconfirmed rather than proof of failure. A
confirmation from the projection cancels the corresponding local future
before it is forgotten; cancellation cannot retract I/O already started.
The SDK serializes app-state writes through its send lock, including their
responses and reconciliation. A slow or lost response can therefore delay
other writes, even when the worker schedules their futures concurrently.

ZapTide pins `whatsapp-rust` at `56b20548259f2fab336254ceed072e225e9fbbb3`,
which contains [the guarded recovery of uninitialized projections](https://github.com/oxidezap/whatsapp-rust/pull/2195),
[the guarded label definition write](https://github.com/oxidezap/whatsapp-rust/pull/2176)
and [the guarded label API](https://github.com/oxidezap/whatsapp-rust/pull/2168).
The worker captures the guard before reading the destination view and
hands the validated request back to the task that owns that guard. The
task keeps the guard for settlement reads even after the write returns.
No guard means no write. No guarded read means no confirmation, even if
the worker has not yet received `Disconnected`. The SDK binds the write
and its conflict recovery to the captured connection. Only
`InvalidRequest`, produced before dispatch by
the pinned guarded write paths, is treated as a rejection. Other outcomes
trigger a local reread without resending. A stale result or an IQ timeout
can follow a send on the captured connection; `Internal` does not prove
that the write failed. An unresolved request remains pending and cannot be
submitted again within the same pending lifecycle. If the link status
changes, its pending UI is discarded and the next connection refreshes
the catalogue. This does not deduplicate across reconnects or restarts.
Neither a synced SDK reply nor a connection guard alone proves server
acceptance or fresh membership. The SDK checks the guard around the local
read; it does not make that read and the worker's event emission atomic.

A creation sends the complete definition through `GuardedLabels::write_label`,
built with `ChatLabel::custom` (type `CUSTOM`, active) plus a name, a colour
and, if any list has one, an order index. The SDK upserts by ID, so the
worker never reuses an ID it could have shown or reserved. Inside the task
that holds the guard, it reads a `Synced` view and takes the new ID as the
highest of the canonical positive decimal IDs in that view, the floor this
device persisted for the account in the archive's `meta` table
(`custom_list_id_floor`) and 99, plus one. IDs that are negative, not
numeric or not canonical never raise the maximum, but any decimal spelling
of a used number counts as occupied. The floor is saved before the write
leaves the worker, so an ID burned by a failed write or reused after a
deletion is never offered again. An unreadable floor, a full range or a
failed save ends the request as unavailable without a write. The floor
is lost if the account's archive is erased, and it does not see IDs that
another device creates inside the same sync window.

Unless the dialog requests one, the colour is the least used of `1..=9`
and `11..=19`, the indices both WhatsApp palette generations share, with the
lowest winning ties (`model::list_color::least_used_color`). `0`, `10`, `20`
and `21` are never written; a requested colour outside that set ends as
`Rejected` before an identifier is reserved. The raw index travels with the
committed list. The interface maps known indices to eight design tokens and
uses a neutral colour for unknown indices. That mapping is an approximation
and is not verified against WhatsApp.

The name dialog offers eight swatches, one per token, as a single-choice
group with one Tab stop. A new list preselects the swatch of
`least_used_color` over the current catalogue; a rename preselects the
swatch of the list's colour, or none for a colour the palette lacks. The
dialog sends a colour only when the person chose a swatch other than the
preselected one, so an untouched picker leaves allocation to the worker and
leaves a stored colour as it is. A rename that changes only the colour keeps
the name and is confirmed only by a `Synced` read through the original
guard that shows both the name and the colour. Save stays disabled while a
rename has neither a new name nor a new colour. The
order index is one past the highest in the view, or unset when no list has
one. The name is trimmed. The dialog and the worker share one rule
(`model::list_name`): it must not be empty, must have at most 25
characters (a provisional limit that no SDK source defines) and must not
match another list's name, or a pending creation or rename, after trimming and
lowercasing. A worker that finds an empty or long name rejects the request;
a repeated name ends as `NameTaken`. Both end without a write.

A creation is confirmed only by a `Synced` read through the original guard
that shows the list's ID as an editable custom list with the requested name
and colour. The same ID with any other definition ends as `Conflict`; the
source of that definition is not established, and nothing is sent again. The SDK reply, a stale
result and a timeout confirm nothing and never resend. The worker does not
see a newly written ID until the projection commits it, so the list never
enters the filter or the "Add to list" menu before that. To create a list
for a chat, the worker waits for that confirmation and keeps the original
guard for the addition and its confirmation. Before sending, it verifies
the confirmed definition again (ignoring the action timestamp), checks
that the chat is still eligible in the account archive, and reads the
associations again. The SDK does not offer an atomic compare-and-write on
the definition. If the guard is withdrawn or the definition changes, the
worker does not start or retry the addition. Once the list is confirmed,
it reports any unconfirmed addition as a partial result. It does not
delete the list or reverse a write.

A rename compares the original raw name (including the absence of a name)
with the current definition in a fresh `Synced` view from the captured
guard. It applies the shared name rules without comparing the list to
itself, so a case-only rename is allowed. An unchanged name sends nothing.
The worker clones the full `ChatLabel` and replaces `name`, and `color`
when the request carries one. This preserves opaque IDs, order, type and the
presence of optional metadata, and the colour when none was requested. A
rename whose name and colour already match the definition sends nothing. The SDK sets the action timestamp. Memberships are not rewritten.

Only a `Synced` read through the original guard can settle the rename. The
requested name, and the requested colour if any, on the same editable ID
confirm; a missing or now
uneditable list ends the request as unavailable. Any other name leaves the
request pending until the expected projection appears or the connection
changes. The filter keeps its ID and membership, and takes its label from
the committed catalogue rather than the pending request.

The comparison before dispatch is local. The SDK sends a full upsert, not
a server-side compare-and-swap, and does not repeat that comparison during
conflict recovery. A simultaneous definition change can be overwritten or
can replace the rename, including metadata the other device changed after
the read. ZapTide does not resend based on a stale connection, a
`SyncPending` reply or a timeout.

The queued and in-flight create-and-add continuation blocks rename of its
list until it settles. It checks the original definition even when the
membership already appears. A normal membership operation does not block
rename.

The SDK has no post-commit notification for the projection. The worker
rereads it on `LabelEditUpdate`, `LabelAssociationUpdate`,
`AppStateSyncFailed`, `OfflineSyncCompleted` and `Connected`. A commit that
carries no label mutation, such as a snapshot that removes every list, raises
none of these, so a connected session also rereads the local store on every
sixth worker tick (nominally 30 seconds, not a delivery deadline). The
reread is one local SQLite snapshot query and uses no network traffic. It
runs only while the status is `Connected` and a client is set, and
`clear_custom_lists` ends it on logout or account change. Serializing
rereads in the worker does not guarantee the order in which they observe
SDK commits.

An already linked account whose device store has a `regular` baseline but
no label metadata cannot complete the projection with incremental patches.
The worker can ask for a snapshot via `GuardedLabels::rebuild_if_uninitialized`.
It must prove the account at the reads and before starting, be connected for
at least 30 seconds, and read the same `Uninitialized` state at least twice,
30 seconds apart. A `Partial` projection does not start recovery: the SDK
leaves it to incremental sync. Recovery does not start during history sync, the first session after
pairing, or while a list write or follow-up is pending. A rebuild also blocks
new list writes. Normal app-state sync never asks for this snapshot by itself.

The SDK rereads the projection after reserving the `regular` collection. A
`Synced` or `Partial` projection is returned with an empty report and no
request, so the worker's earlier reads cannot cause a reset that a concurrent
sync has made unnecessary. Only an `Uninitialized` projection resets the local
version and MACs before the snapshot is requested. `Partial` is left to
incremental sync. The worker keeps observing it and never treats the call as
a snapshot request. The call uses the connection captured by the guard and
returns `StaleConnection` if that connection retires. The SDK does not
request missing decode keys from the peer under a guard; normal sync does.

Reserve an attempt in the account archive's `custom_lists_recovery` metadata
before letting the task call the SDK. Allow one start per connection, at most
three attempts before a verified baseline, with at least six hours before the
second and 24 hours before the third. A verdict that proves no snapshot was
requested restores the saved budget: `NotAdmitted` (a refusal before entering
the SDK) and `NotNeeded` (the SDK found the projection `Synced` or `Partial`).
Neither permits another start on the same connection. `Stale` spends the
attempt because the guard can retire before or after a request or committed
pages, and the SDK does not distinguish these cases. It keeps the replay
window below. A retryable report spends the attempt: an expired
reservation and missing decode keys both land in the same bucket, so the worker
cannot tell whether a request was sent. `NotConnected` returned by the SDK can
leave the baseline erased even if no IQ was sent; it spends the attempt. A
server refusal or an unreadable record blocks further recovery. A verified
baseline resets the budget unless the server has refused the collection.
The budget uses the existing per-account record and survives application or
system restart; no new persisted outcome or schema is required. Counting an
ambiguous `Stale` can exhaust the budget even if the connection retired before
the request. Normal sync can still establish a verified baseline and reset it.

Retain the original SDK guard from validation through the SDK call and recheck
the worker connection epoch before calling it. The SDK binds the request, the
reply and the writes that follow to that guard's connection, so a replacement
connection never receives the request.

Never cancel the SDK future, including when the UI stops showing progress
after 120 seconds. On shutdown, stop the client and let the rebuild finish
before retiring its runtime or erasing the session store, but wait at most
10 seconds: the SDK call has no deadline, and an unanswered request would
otherwise block shutdown and logout cleanup for good. When the wait expires,
log a line without account data and stop waiting. The task is detached, not
cancelled, and its attempt stays spent. Completion checks
the session generation, request and client identity before reading or changing
account state. During recovery and for 15 seconds after completion, discard
full-sync call-log and link-preview events and coalesce label events into a
single local reread per maintenance tick. Both mutation types belong to
`regular` at the pinned SDK revision. When a pending recovery first verifies
the projection, renew the quiet window for events already queued. A verdict
that proves no request (`NotAdmitted`, `NotNeeded`) opens no window. Outside
the window, a full-sync call can enrich an existing chat but cannot create
one, since the archive cannot distinguish deleted chats from unknown chats.
A full-sync preference may seed an unset value but cannot replace a local
edit or saved preference. Live changes still apply. The SDK does not
identify which snapshot emitted the events or guarantee their arrival in
the quiet window.

Once the budget is spent, or the server has refused the collection, nothing
starts recovery again. A verified baseline from normal sync shows the lists
and resets the budget unless the server refused. Linking the account anew
also clears the record along with the archive. The dialog then shows **Lists unavailable** rather than **Updating
lists…**, and no control requests another snapshot.

**Try again** always rereads the local projection without requesting a
snapshot. The dialog reports the start and result of that bounded read even
if the catalogue does not change. A successful read of an unavailable
projection is distinct from a failed check. Closing the dialog or switching
accounts discards its feedback.

The sidebar, list manager, filter and chat menu preserve the order of the SDK's
catalogue, which is sorted by `order_index`. ZapTide writes `order_index` only
to place a new list last and has no reordering. Deleting a list removes its
associations from the projection but does not delete chats from the archive.

The Lists dialog is reachable from the profile and closes
when leaving its account. Its New list button and the chat menu's
New List entry open one name dialog, which also closes with its account. The
name stays in the dialog while the connection or catalogue is unavailable.
Create stays disabled until both return and the name is valid in that
catalogue. The dialog closes when the request is sent; a creation in flight
shows as a busy row in the Lists dialog and disables further creation. The
catalogue and selected list belong to one account. Clear both on logout.
A selected list that disappears from the
catalogue is dropped together with the row selection it filtered.

## Sidebar scrolling

The scrolled window owns the proxy adjustment; the list owns the real
adjustment. Outside a pending restoration, keep `real = proxy + origin` and
translate adjustment limits by the same origin. Ordinary layout must not
change the origin or replay input.

Projection updates commit the model immediately and preserve a surviving
visible chat by identity and offset before its first snapshot. Pending input
must be applied once, including input received before the model update.
Exhausting materialization attempts is cancellation, not a successful restore.

A chat whose rows keep their order and identity is rebound in place, keeping
its list item, selection and GTK's scroll anchor; only insertions, removals
and moves go through restoration. Opening a chat does not scroll the sidebar
beyond GTK bringing a partly hidden clicked row into view, so a pending
restoration continues across it.

Cancel pending restoration coherently on account navigation, unmap or
adjustment replacement. Reentrant signals and old callbacks must not modify a
newer transaction or publish to a replaced adjustment. Release Rust borrows
before calling GTK setters that can emit signals. Selection and application state
remain owned by `NativeApplication`; the bridge owns only widget coordinates and geometry.

## Archived chats

The main list opens with a synthetic row (`ChatRowKind::ArchivedEntry`,
`ARCHIVED_ENTRY_ID`) when an unlocked archived chat exists and no search,
filter or custom list narrows the list. `chat_ids` and `ChatTargets` include it
at index 0, so positions index them consistently, but it is never a chat:
`ChatTargets::position` refuses its id, `select_chat` ignores it and no chat
action or notification may target it. Activating it shows the archive
view, which swaps the filters and query and saves them with the scroll anchor
in `MainListContext`. Leaving restores them. Account changes and a plain
`reset_chat_filters` drop that context. A chat opened from outside keeps it
unless the chat would otherwise stay hidden.

The account database orders local archive changes and remote updates by
`archive_sequence`, not by message time. Unversioned history must not replace
an observed value. When two identities merge, keep the latest observation
and wait for the transaction to commit before sending a follow-up. Coalesce
pending changes across aliases. A deleted chat's outstanding send still
blocks a new send for that identity until it finishes.

The SDK does not distinguish a delayed echo from a new change on another
device. After the last send finishes, accept incoming updates again. A
warning token identifies one occurrence for one chat. Acknowledging it can
clear only that warning on an unlocked chat in the same account. It neither
retries a send nor confirms remote state.

## Transcript scrolling

A transcript resting at its end stays there when content grows after layout,
such as decoded thumbnails, the typing indicator or a taller composer.
Leaving the end through any input stops following until the view rests at the
end again. Programmatic positioning (unread marker, message jumps, reading
anchor restoration) stops following before its model change is laid out,
corrects the row's place each frame until it holds, and yields to user input
through the shared scroll generation. A placed row clamped at the end of the
list rests there, so later growth below it is followed like any other.

A row must report its final height before it is first shown. GTK works out drags
and flicks from the height of the transcript, so a row that corrects itself on
screen takes the messages away from the finger.

## Polls

Use whatsapp-rust's `Client::polls()` for creation, voting and decryption.
`backend/worker/polls.rs` retains the creator identity and key in the encrypted
archive. `archive/polls.rs` keeps each voter's latest timestamp and message ID,
including encrypted updates received before their parent. History must not
undo a newer vote or withdrawal.

Decrypt in batches of eight and retry failures after reconnecting. The UI
receives option counts and its own selection, never keys or protobufs.
Visible polls request phone history after the creation message to include
the vote snapshot. `poll_history.rs` serializes requests, retrying from 30
seconds to 15 minutes without a UI timer. Request timestamps are Unix seconds
despite the library and wire field names ending in `Ms`; never multiply by
1,000. A repeated question without a usable vote snapshot cannot end recovery.

Inline voting requires explicit submission and carries account, chat and
message identity. Keep unsent choices through result updates, including a newer
draft made while an earlier vote is pending. Clear a matching confirmed draft
or a recycled poll's draft; stale controls must not submit or change its
replacement. Counts change only through backend events. Quizzes hide results
until answered and cannot be answered again.

## Downloads and message presentation

Downloads stream to same-directory staging files without clobbering existing
files. Use fallible OS entropy for staging names; failure is a local download
error, not a reason to invent a fallback name. HTTP 403/404/410 uses
`client.media_reupload().request(..)` for a fresh `direct_path`, then one fetch
retry before reporting that WhatsApp no longer has the file. Do not retry
local staging failures or add download caps through this helper. Failures
stay in the bubble with click-to-retry, never a toast.

With retention enabled, `backend/worker/retention.rs` schedules
`media_retention::sweep` on a blocking thread about 30 seconds after receiving
the setting and every six hours. Nothing is scheduled while off. Sweep only
archived paths directly in the account media cache, older than the retention
period by modification time and not held by a viewer or playing clip.
Exclude stickers, messages missing re-fetch keys, and pending or failed sends.
Clear the archived `media.path` after removal so the UI offers downloading again.

`transcript::refine` maps emoji placeholders back through row `placements`.
Keep copying consistent with displayed text. A bubble reads right-clicks over
its own rectangle and opens `Popup::menu`; `Popup::context_menu` on an inner
response misses clicks consumed by its child widgets.

## Voice notes

`src/voice.rs` handles OGG/Opus, the 64-bar waveform and mono/48 kHz resampling.
The `ogg` crate supplies the container; `opus` bundles libopus through cmake.
`src/services/media.rs` plays one clip at a time with GStreamer's `playbin`.
`scaletempo` preserves pitch at 1.5x and 2x; without it only 1x works and other
speeds report an error in the bubble.

Bounded waveform decoding runs on a worker thread in `src/audio.rs`, using
`opus` for Ogg Opus and `decodebin` into an appsink for other audio. Because
decoding starts without a click, reject adaptive, source, video, image and
subtitle elements: received media must never open another URL or file.

`Recorder` reads the selected microphone as mono 48 kHz through a threaded appsink,
rejecting silent fallback when no sound server or microphone exists. It keeps
loudness per 50 ms for live bars. `StartRecording`, `CancelRecording` and
`SendRecording` drive it from the composer. `Command::SendVoice` normalizes
quiet input with capped gain, encodes it and sends push-to-talk with waveform
and reply quote. `Command::MarkPlayed` sends one played receipt per incoming note.

## Calls

`backend/worker/calls.rs` owns one call and drives whatsapp-rust's `voip()`;
`model/call.rs` owns its state machine. File calls as `Content::Call` messages;
`archive/calls.rs` queries them for the Calls tab. Devices and H.264 pipelines
live in `src/calls/`.

Each call takes a copy of the shared device choices when it begins. Resolve
PulseAudio names off the GTK thread when opening the devices. A missing
microphone or speaker uses `autoaudiosrc` or `autoaudiosink` without clearing
the saved name. The microphone also applies to voice notes. The ringer and
media playback always follow the system output.

In Preferences, only Find Cameras may request camera access. Save the
PipeWire node name and resolve it again on the call's portal connection.
Serial numbers are valid only for the current node. Use the desktop's first
camera if the saved one is missing. A voice call that switches to video
keeps the camera choice it started with.

Reject an unanswered offer without a handle through `voip().reject` only
when we decide to end it, never when the caller or another device ends it.
Close and hang up use one command because only the worker knows the phase.
Release media before waiting on network operations.

One `Ringer` in `calls/ringtone.rs` is driven only by `sync_ring`. Every end or
close path must pass through it. Call notification tokens are keyed by account
and call ID, separate from chat tokens. A second incoming call becomes
`waiting` and rings; there is no hold or busy reply in whatsapp-rust.
Never log `CallError`: it contains relay addresses and JIDs.
