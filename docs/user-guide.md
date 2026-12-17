# Using ZapTide

See the [README](../README.md#install) for installation.

## Accounts and updates

Link from WhatsApp's **Linked devices**, using a QR code or your phone number.
The avatar adds or switches accounts. **Remove Account…** unlinks that account
and deletes its local data; other accounts are unaffected.

Flatpak installs from the Luminus repository update with `flatpak update`, or
from GNOME Software or Discover. To update a Flatpak bundle instead, download
the new version and replace the filename, or move it to the repository as the
[README](../README.md#install) shows:

```sh
flatpak install --user --reinstall ./zaptide-vX.Y.Z-x86_64.flatpak
```

Use `--system` instead of `--user` for a system installation. AppImages support
[AppImageUpdate](https://github.com/AppImageCommunity/AppImageUpdate), which
downloads changed blocks. Replace pre-0.7.2 AppImages manually once because
they lack update information.

After updating, quit with Ctrl+Q or the menu and reopen. Closing the window
with Ctrl+W can leave the old version running. ZapTide has no built-in updater.

## Interface language

ZapTide follows the desktop language by default. To choose a language for
ZapTide, open **Preferences → Appearance → Language**. Choose **English**,
**Español** or **Português (Brasil)**, then quit with Ctrl+Q and reopen the
application. Choose **System default** to follow the desktop again. Standard
GTK controls and system dialogs follow the desktop language.

## Messages

Enter sends and Shift+Enter adds a line; this is configurable. Escape dismisses
selection, edits or replies before closing the chat. **Close Chat** returns
home, keeps drafts and marks nothing as read. Choosing an emoji returns focus
to the composer.

To manage a conversation without opening it, right-click its row in the
sidebar, or focus the row and press Shift+F10. To enlarge a contact's profile
picture, open **Contact Info** and select the picture. Press Escape or click
outside the preview to close it.

Names take priority over numbers: saved contact name, then WhatsApp name, then
phone number. This applies to messages, sidebar previews and notifications.
Mentions use bold text and the theme's accent color.

To start a conversation by phone number, open **New Chat → New Contact**.
Select the country and enter the number with its area code. For Brazil, you
can enter a fixed line or mobile number with its DDD. If the number starts
with `+` or `00`, ZapTide uses the country code you entered instead of the
selected country. Check the international preview before choosing
**Add contact**. ZapTide checks the number on WhatsApp only after you confirm.

The composer and bubbles support WhatsApp formatting:

````text
*bold* _italic_ ~strikethrough~
`inline code`
```monospace```
- bulleted item
1. numbered item
> quoted text
````

The composer keeps delimiters visible and sends the original text. List items
keep their indentation when wrapped, and links remain selectable and clickable.
Bubbles fit their text up to the conversation's width limit; sender names,
quotes and attachments may need more space.

Formatting has not met the required work and whole-process memory bounds for
large, densely formatted messages and is not release-ready. The private GTK
and Pango builds used to investigate this are not supported dependencies.

**Delete for Me**, **Clear Chat** and **Delete Chat** remove messages here and
ask your phone and other linked devices to do the same. The request waits in
the encrypted archive until ZapTide is connected and history sync has
finished, so a delay does not lose it. After repeated failures, or after 14
days, ZapTide gives up and your other devices keep the messages. A chat-level
request covers only messages up to the newest one saved on this computer, so
newer messages elsewhere stay. A chat with no saved messages is removed here
only. Deletions made on your phone are applied here. Missing archive data, a
reset archive or an unfinished sync never delete anything on your phone.

## Notifications

Under **Preferences → Notifications**, choose whether to play a sound and the
minimum interval between sounds. The default is 30 seconds; choices range from
no interval to two minutes, shared across chats and accounts. The desktop
controls playback, including Do Not Disturb and its own sound settings.

Flatpak uses version 2 of the notification portal for sound. Other builds use
the desktop notification service when it supports sound. If neither supports
it, or the app's sound is off, notifications still arrive and the desktop may
play its own sound. [Sound attribution](../assets/sounds/README.md).

ZapTide goes offline soon after you leave it or stop using it, so WhatsApp can
notify your phone. The delay is configurable under Notifications.

## Media and downloads

Photos and playable videos open in the main panel. Back or Escape returns to
the chat. Photos support zoom and album navigation; videos have playback,
volume and fullscreen controls. **View Caption** opens a long caption without
shrinking the media. **Open With Another App** remains available. Right-click
a downloaded photo and choose **Copy Image** to copy it to the clipboard.

A photo sent as a photo is turned upright, reduced to at most 1600 pixels on
its long side and saved again as JPEG, which removes its metadata, including
any location. This covers JPEG, PNG, WebP, BMP and TIFF. Other image formats,
such as HEIC, AVIF or SVG, are not sent as photos because their metadata could
not be removed; send them as a document to share the original file.

Videos sent in chats are converted to MP4 when needed and have their metadata
blanked. Videos posted to your status, and audio files sent in chats, have
their metadata blanked before upload without re-encoding. Audio covers M4A,
MP3, AAC, WAV, FLAC and Ogg Opus or Vorbis; any other audio format is not
sent, and neither is a status video in a format that cannot be blanked. Send
a file as a document to share it unchanged. Documents, forwarded messages and
stickers keep what they carry.

Turn on **HD** above the staged files to send photos at up to 2560 pixels and
videos at up to 720p instead of 1600 pixels and 480p. It applies to that send
only, as a single copy. A video that other clients may not play, or that is
larger than the chosen size, is converted to H.264 before upload. While a file
is being sent, the chat shows it dimmed with a progress circle.

When someone sends a photo in HD, the chat shows the standard copy and an
**HD** button with the size of the larger one. Once downloaded, it replaces the
standard copy on screen. To fetch HD copies of new photos automatically, turn
on **Preferences → Storage → Always download photos in HD** while images
download automatically. Videos in HD are not linked this way yet.

Before sending, use the edit button on a staged photo or video card.
Photos can be cropped, drawn on, and labelled with text (including
strikethrough), emoji or stickers, with HD chosen per file. Videos show
their length and first frame; trim the range, mute it, and optionally lay
text, emoji or stickers over every frame. Edited copies are prepared as
new files; the originals are never changed.

GIFs play silently while visible. Hiding them releases playback resources;
showing them again restarts playback. Lottie stickers play only when they use
the supported animation subset, including positions animated on separate axes.
Unsupported animations show a placeholder.

Copy `.webp` files into subfolders of the account's stickers folder under
`packs/` to get one picker page per pack, named after its folder.

In the sticker picker, **Unstar** removes matching message stars from unlocked
chats without deleting saved files. **Remove** deletes matching copies from the
account's stickers folder without changing message stars.

Audio, PDF, EPUB, RTF, office documents, plain text, Markdown, CSV and common
archives open in their default app. Other documents, or files whose contents
do not match their names, ask for confirmation. These include scripts,
launchers, installers, packages, web pages, SVG, PostScript and playlists.
Flatpak then lets you choose the app. Very long filenames are shortened in
the download folder.

**Preferences → Storage → Delete old downloads** removes cached attachments
after the period you choose, from 30 days to one year. It runs after startup
and every few hours. Messages, saved stickers and files outside the media
cache stay. Viewing or playing a file protects it from cleanup. Removed media
can only download again while WhatsApp still has it.

Voice-note playback at 1.5x or 2x needs GStreamer's `scaletempo` plugin from
gst-plugins-good. Without it, playback works at 1x and other speeds show an error.

## Calls

> [!WARNING]
> No voice or video call against a phone has been verified. Audio quality and
> video interoperability remain untested, as do desktop ring playback and
> notification-button interaction. Treat calls as experimental.

Use the phone or camera button in a direct chat. Incoming calls appear in the
main window and offer Answer and Decline in a desktop notification, including
for inactive accounts. The call screen has mute and camera controls. You can
browse chats and choose **Return to call** in the sidebar. The Calls tab and
chat events show call history, including calls synced from your phone.

Only one call can be active. A second offers **Decline** or **End and answer**;
ignoring it leaves a missed call. There is no hold or busy reply. Only one
waiting call is announced; a third just rings. Group calls do not ring, and
quitting ends the call.

Calls use WhatsApp relay servers over UDP and the default microphone and
speaker. Video needs a camera, an H.264 encoder (`openh264` or `x264`) and a
decoder (`libav` or `openh264`). Without a camera the call can continue without
your picture. Outside a sandbox, ZapTide tries direct camera access, then the
camera portal if it finds none.

Flatpak uses the camera portal without direct device access. Refusing access
or leaving the prompt unanswered for one minute stops a video call you place;
an answered call continues without your picture. The portal route was tested
outside a sandbox, not inside a built Flatpak. The GNOME runtime's
`codecs-extra` extension supplies x264 when the remote offers it; the missing
extension case has not been tested. AppImage includes a decoder, but its
encoder and camera plugins have not been checked; voice calls are its
supported call path, subject to the testing warning above.

Ringing uses the desktop sound theme or a generated fallback tone. Incoming
ringing respects the app's notification setting and desktop Do Not Disturb.
The sandbox may not be able to read Do Not Disturb and will ring in that case.
The outgoing tone is unaffected. Answering or declining stops the incoming ring.

## Status updates

Open the Updates tab in the sidebar to see status updates from your contacts,
newest first. A colored ring marks threads with updates you have not seen yet; muted
threads sit at the end of the list. Select a thread to play it full-screen:
progress segments show each update, with its posting time underneath. Photos
and videos download on demand into ZapTide's own cache, even if you chose
another download folder. Watching an update tells its sender you saw it,
unless read receipts are off in ZapTide or on your account. Use the reply field to answer in the sender's direct chat, the heart
button or the emoji picker to react, and the menu to mute the sender, open
the chat, or delete your own updates. Playback stops while the window is
minimised and goes on when you return.

Choose New status to post your own text, photo, or video update. The privacy
button picks who receives it:

- **Public**: everyone whose number ZapTide knows, including people you have
  not saved, such as someone who wrote in one of your groups.
- **My contacts**: the contacts saved in your WhatsApp account. Chats with
  people you have not saved are not included.
- **My contacts except…**: the saved contacts you do not exclude.
- **Only share with…**: the people you choose.

Blocked numbers never receive an update. Until you choose here, ZapTide follows
your phone's status privacy; a phone setting it cannot read, such as close
friends, asks you to choose people. A choice made in ZapTide is kept for this
computer and does not change the phone. Statuses expire after 24 hours, like on the
phone. ZapTide saves them in the encrypted archive so they are still listed
after a restart, and removes expired ones the next time it updates the list.
Unlinking the account removes them too.

## Channels

Channels you follow are listed below the statuses in the Updates tab, with
pinned channels first. To follow a new one, choose **+** next to Channels,
then **Follow channel by link…**, and paste a link such as
`https://whatsapp.com/channel/…`. ZapTide opens the channel so you can read
its posts before choosing **Follow** below them. Following channels whose
links you do not have, such as through a directory, is not supported.

Posts can be read, reacted to and voted on. Channels have no replies, and their
posts cannot be forwarded or pinned. Right-click or long-press a channel, or
use the chat menu, to see its details and link, mute its notifications, pin it
or unfollow it.

**Create channel…** makes a channel you own, with a name, description and
photo that anyone can see. As owner or admin you can post text and polls,
edit or delete your own posts, and edit the channel from its details. Sending
photos, videos, voice notes, files or stickers to a channel is not supported.
Deleting a channel removes it for every follower and cannot be undone.

## Data and backups

Messages in `archive.db` and linked-device credentials in `session.db` are
encrypted. Both depend on the archive's keyring credential. Downloads, saved
stickers and settings are unencrypted; use full-disk encryption for those files
and their backups.

Outside Flatpak, the credential lives in a desktop Secret Service such as
GNOME Keyring or KWallet. Inside Flatpak it normally lives in
`~/.var/app/org.luminusos.ZapTide/data/keyrings/default.keyring`, encrypted with
a per-app secret stored in the desktop keyring by the Secret portal. Back up
both the file and the desktop keyring. Without a Secret portal backend,
Flatpak uses the desktop Secret Service directly.

Unlock a locked keyring or restore a missing credential. Do not replace the
key or delete the archive to work around an error. If the credential is
permanently lost, removing and relinking the account deletes the unreadable
files; only history sent by the phone during linking can return. Older builds
cannot read encrypted `session.db`, so downgrading requires relinking.

ZapTide keeps its data and credentials separate from ZapFast, FastsApp and
FastWhatsApp. Link it separately. Native and Flatpak runs also use separate
data directories and may need separate linking.

Link previews contact websites directly while composing, without proxies or
redirects. Private and reserved destinations are blocked. Disable previews
per account or remove an individual preview.

If phone settings cannot be read, stored chats remain available with a notice.
Chats locked on the phone stay hidden, including their calls and starred
messages. Manage locks on your phone; ZapTide has no lock code or bypass.

## View once, pins and disappearing messages

Photos, videos and voice messages sent as view once are shown like ordinary
media and carry a **View once** note. If WhatsApp does not deliver the body to
this device, the chat shows a placeholder instead. ZapTide does not send view
once messages and does not delete the media after you view it.

**Pin** in the message menu pins a message for everyone for 24 hours, 7 days or
30 days; **Unpin** removes it. The newest pin shows in a bar above the
conversation, and a click goes to the message. A line in the chat tells who
pinned a message.

Chat details show **Disappearing messages**. In a direct chat, or in a group
where you are an admin, choose Off, 24 hours, 7 days or 90 days. ZapTide sends
messages with the chat's timer. Messages with a known deadline no longer
appear in new transcript pages or previews after that deadline. A periodic
cleanup removes them from the local archive and closes any open viewer that
contains them. ZapTide leaves on disk files that other messages still use,
files outside its cache, and files it cannot verify as its own. Messages
ZapTide knows were kept are exempt from cleanup. Removal is local and never
asks other devices to delete anything. A line in the chat reports a timer
change.

Choose **Keep** in the menu of an eligible disappearing message to keep it in
the conversation. Kept messages show a **Kept** marker. Choose **Unkeep** to
restore the message's original deadline. If that deadline has passed, the
message can disappear immediately.

## Archived chats

Choose **Archive Chat** and confirm to move a chat out of the main list.
**Unarchive Chat** moves it back without asking for confirmation.

Choose **Archived** at the top of the chat list or **Archived Chats** in the
open chat's menu. The row appears when the active account has at least one
unlocked archived chat. If you don't see it, clear the search and filters
and leave any custom list. The counter shows how many archived chats have
unread messages.

The archive has its own search and filters. Your open chat stays open.
Use the back arrow to restore the main list's search, filters and scroll
position. Opening a chat from a notification can reset these if the chat
would otherwise stay hidden.

ZapTide saves changes locally first. If it can't send a change, it warns you
and doesn't automatically retry after reconnecting. Changes made at nearly
the same time on different devices can also leave them out of sync.
If a chat says **archive status uncertain**, check it on your phone.
Right-click the chat in the list and choose **Review Archive Status…**.
**Acknowledge** dismisses that warning without syncing the chat.

## Other limitations

Communities and group administration are not supported.
Custom lists made on the phone label chats and filter the chat list. In a
chat's context menu, **Add to List** adds the chat to a list or, on a list
that already has it (marked with a check), removes it. ZapTide reports the
change as done only after its synced copy of the lists shows it.
When lists are updating, unavailable or the connection is offline, the menu
keeps **Add to list** visible and explains why it cannot be used. Channels and
broadcasts cannot be added to a list.

Open your profile, then **Manage lists** to see, create, rename and delete editable
custom lists. **New list** asks for a name of up to 25 characters that no
other list uses, ignoring case and surrounding spaces. If the connection or
the lists are temporarily unavailable, the dialog keeps the name you typed.
In a chat's context menu, **Add to List**, then **New List…** opens the
creation dialog with that chat selected.
The dialog also offers eight colours. The one selected at the start is the
colour ZapTide would give the list anyway, and you can pick another with the
mouse or the arrow keys. ZapTide places the list last and shows it only
after its synced copy of the lists includes it. The list can take a
moment to appear. If the synced list for the chosen identifier does not match
the requested list, ZapTide reports a conflict and does not try again. Check
your lists before trying again. If a name is already in use, choose a different
one.

Under **Chats**, select **Add chats and groups** to search and select
available chats and groups. The count includes selected chats that are not
shown in the picker. Choose **Done** to keep your selection in the list
dialog, or **Cancel** to discard changes made in the picker. The selection
is not saved until you choose **Create** or **Save** in the list dialog.
For a new list, ZapTide tries to add the selected chats after creation.

Choose the pencil beside a list to change its name, colour or chats. The
current name is selected for replacement, and the current colour is already
chosen if it is one of the eight. With a valid name and the list available,
**Save** turns on when the name, colour or selected chats change. The old name
and colour stay visible while the change syncs. If that
list is the active filter, the filter keeps the same chats and shows the new
name once it syncs. If the list changed before ZapTide could send the rename,
close the editor and reopen it to review the current name. Simultaneous
edits on another device can still conflict; ZapTide does not resend an
unconfirmed rename.

List creation and edits can have partial results: some chat changes can
succeed while others fail, are not attempted or remain unconfirmed. If a name
or colour change is not confirmed, ZapTide does not attempt the accompanying
chat changes. Check the list after it syncs before making further changes.
After a retryable edit involving chat changes, review the reconciled chat
selection before saving again: previous chat choices can be discarded.
For chat changes that need attention, choose **View Results** in the result
dialog to see the full details. Use **Previous Page** and **Next Page** to
move through the results, or **Close** to leave them available for later.

In **Manage lists**, **View Last Results** reopens the most recent retained
batch that needs attention. Results are kept temporarily in memory for the
active account and are discarded when you switch accounts or quit. To remove
a batch sooner, open it and choose **Discard Results**. If an earlier batch
is still retained, **View Last Results** then opens the next most recent one.
These controls do not retry the changes. See the
[results controls](../src/application/list_manager.rs#L859-L925) and
[account-scoped retention](../src/model/batch_chat_results.rs#L144-L224).

Deleting a list removes it from your devices, not the chats or
groups in it. The list stays visible while ZapTide waits for the deletion
to sync. If it was the selected filter, the sidebar returns to **Any list**
when the deletion appears in the synced copy. If the list name changed
before the request could be sent, review the new name and confirm again.

ZapTide cannot reorder lists. It shows them in the order provided by its synced
catalogue. Check the order on your phone if an exact match matters. The colours
are an approximation of the ZapTide design, not a verified WhatsApp palette;
unknown colours appear neutral. The filter appears only once
ZapTide holds a complete copy of the lists, and the active list's name stays
visible above the chat list. A list created or emptied on the phone can take
up to about 30 seconds to show up. If ZapTide detects that an already linked
account never received a complete copy, it can request one from WhatsApp
automatically. Recovery has a limit of three attempts before a verified
baseline; an interrupted connection can consume an attempt even if no request
was sent. Normal sync can still establish a verified baseline and reset the
limit. See the [recovery contract](architecture-contracts.md#L388-L406).
The filter popover and the Lists dialog show **Updating lists…**
while recovery is under way. If the dialog shows **Lists unavailable**,
**Try again** checks only the local copy. It never requests another download,
so it cannot get past the automatic limit.
The dialog distinguishes lists that are still unavailable from a check that
could not be completed.

After the third automatic attempt, or if WhatsApp refused the request,
ZapTide stops asking and shows **Lists unavailable** instead of **Updating
lists…**. There is no manual way to ask again. The count is kept across
restarts, so closing and reopening ZapTide does not restore the attempts.
The lists on your phone are not changed. They appear on their own when a
normal sync gives ZapTide a complete copy. That also ends the limit, unless
WhatsApp refused the request. Unlinking this device and linking it again
starts with an empty record, but it also erases the local conversations on
this device, so use it only as a last resort.

If ZapTide is closed or you are signed out while a request to WhatsApp is
still unanswered, ZapTide waits up to 10 seconds for it and then continues.
The request is not cancelled. The attempt stays counted.
Channels accept only text and polls from ZapTide. Keyboard shortcuts and screen-reader
labels are available, but accessibility is incomplete. The account-wide
disappearing-messages default is not supported.
