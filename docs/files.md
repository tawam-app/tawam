# File drop

Send files and folders between the phone and the desktop, either way. This note is
the design; [protocol.md](protocol.md) has the wire summary and `core/src/files.rs` the rules.

## Goals

- Share from any Android app ("Tawam" in the share sheet), or drop onto the desktop window, and
  the file is on the other device a moment later, with no prompt on the receiving side: both
  devices are the user's own and already paired and confirmed.
- Several GB without loading it into memory; a dropped connection resumes where it stopped.
- Never overwrites anything, never writes outside the download folder, and checks every file
  against a hash before it shows up under its real name.
- A notification when it's done, with "Open" and "Show in folder".

## Flow

```
sender                                            receiver
  |-- FileOffer { transfer_id, files[], total } ---->|  (control stream)
  |<-- FileAnswer { id, accept, offsets, finished } -|  checks space, finds kept .part files
  |== bulk stream: BulkHeader{id, index, offset} ===>|  one QUIC stream per file, in order
  |   bytes[offset..size], then BLAKE3(whole file)   |  writes, then checks the hash
  |<-- FileDone { transfer_id, index, ok } ----------|  renamed to its real name
  |   ... next file ...                              |
```

- **`FileOffer`** names every file up front: `{ name, size }`, where `name` is a relative path
  with `/` between folder names when a folder is sent. At most 1,000 files and 512 KiB of offer
  per transfer; a bigger selection goes as several transfers.
- **`FileAnswer`** accepts or refuses (feature off, not enough space, too many files) and gives,
  for each file, how many bytes the receiver already has (0 for a new transfer) and whether it's
  already in. The second is needed because a `FileDone` can be lost to a dropped connection, and
  "all bytes here" doesn't mean "checked and saved".
- **Bulk streams** are unidirectional QUIC streams the sender opens, one per file, one at a time.
  A 4 GB file shares the connection with the control stream without delaying notifications
  (protocol.md, "Why QUIC"). The stream carries a length-prefixed `BulkHeader`, then exactly
  `size - offset` bytes, then the 32-byte BLAKE3 hash of the whole file. The size is known from
  the offer, so no other framing is needed.
- **`FileDone`** from the receiver confirms each file, or says it failed (hash mismatch, couldn't
  write). The sender moves on to the next file only after it. A failed file is sent again from
  the start; the second failure skips it on both sides, and the transfer finishes reporting how
  many were skipped.
- **`FileCancel { transfer_id }`** either way stops it: both sides stop their workers, the
  receiver deletes its `.part` files, and a later offer of that ID is refused. A cancel made while
  disconnected isn't delivered; the receiver drops the parts when it gives up after 24 hours.
- A file that can't be read any more (deleted, shrunk) cancels the whole transfer.

## Delivery and resume

Offers aren't outbox messages. The sender keeps its unfinished transfers and offers each again,
with the same `transfer_id`, on every new connection. The receiver recognizes the ID and answers
with the offsets of the `.part` files it kept, so only the rest is sent. Both sides give up on a
transfer after 24 hours. Hashing covers the whole file: on resume the receiver hashes the part it
already has before appending to it.

- **Receiver:** keeps unfinished incoming transfers in a small JSON file, so it can restart in the
  middle too; on start it drops (and cleans up after) the expired ones.
- **Desktop sender:** keeps unfinished transfers on disk too (`<state>/transfers/<phone>-sending.json`:
  each file's path, the name and size offered, and how far it got), so they survive a restart of
  `tawamd`: they show as waiting at start and are offered again, same ID, when the phone connects.
  A file changed since is caught like any other (shorter: the transfer stops; otherwise the
  receiver's hash check sends it again). Unpairing deletes them.
- **Phone sender:** a share gives Tawam access to `content://` URIs only while the process lives,
  so a transfer resumes across reconnects but not after Android kills the app. That's the main
  limit of this design, and acceptable for now.

## Saving on the receiver

- **Linux:** `$XDG_DOWNLOAD_DIR/Tawam` (usually `~/Downloads/Tawam`), or a folder the user picks
  in settings (the XDG file chooser portal). A transfer finishes in the folder it started in, even
  if the folder changes meanwhile: the engine keeps each incoming transfer's folder with it.
- **Android:** `Download/Tawam` through MediaStore (no storage permission on Android 10+). Files
  are received into the app's private folder, then copied into a MediaStore entry and deleted:
  simpler than writing through MediaStore in place (resume needs a real file to append to and
  rehash), at the cost of writing each file twice. Android 8–9 have no MediaStore Downloads
  collection: there the file is copied straight into `Download/Tawam`, which needs the storage
  permission (`WRITE_EXTERNAL_STORAGE`, declared for Android 9 and older only; Settings → Files
  asks for it), then indexed by the media scanner so Open works. Without the permission files go
  to Tawam's own folder, `Android/data/app.tawam.mobile/files/Download/Tawam`, and the
  notification says how to allow it. Downloads gets the sender's name for the file, not the name it
  had in the private folder, so `name (1)` only comes from a file already in Downloads. A file
  that never made it out of the private folder (the app died first, or the copy failed) is moved
  at the next start, before the core can receive more.
- **Sender, while the receiver is away:** the transfer stays active ("Waiting for the phone to
  come back" on Linux) and is offered again when it reconnects.
- While a file is coming it's a hidden `.<name>.tawam-part` next to where it'll go. After its
  hash checks out it's renamed to its name, or `name (1).ext`, `name (2).ext`, … if that's taken.
- Names from the other side are untrusted. Each path part is cleaned: no `/`, `\`, NUL or control
  characters, not `.` or `..`, at most 255 bytes, and leading dots and trailing dots or spaces
  are removed. At most 8 folder levels. A name with nothing left becomes `file`. On Windows
  `:` and `<>"|?*` also become `_` (so `D:x` can't name another drive), and a device name like
  `NUL` or `COM1.txt` gets a `_` in front.
- Space is checked against the offer's total before accepting, leaving 1 GiB free.

## Security

Only confirmed peers can send (the link already drops data from unconfirmed ones). Files land
only in the Tawam folder, never overwrite, and never run: the desktop opens a file only when the
user presses "Open". Logs record sizes and counts, not names. Receiving can be turned off on each
device.

A name can't hide its extension behind bidi controls: those and invisible format characters are
removed before the rest of the cleaning, so `Scan` RLO `fdp.exe` arrives as `Scanfdp.exe`, not
reading as `Scanexe.pdf` (the joiners ZWJ and ZWNJ stay). Tawam never sets an exec bit on a
received file, and on Windows it gives each one Mark-of-the-Web (a `Zone.Identifier` stream, zone
3), so Windows warns before running it; on macOS, the quarantine attribute, so Gatekeeper checks it. "Open" on a "Received" notification shows a program or script in its folder instead of
opening it: on Windows by its extension (`exe`, `msi`, `bat`, `cmd`, `scr`, `ps1`, `js`, `lnk`,
`jar`, …; `desktop/src/files.rs` has the list), on Linux a `.desktop`, `.sh`, `.run`, `.bin`,
`.AppImage` or `.jar` file or any file with an exec bit. Everything else opens as before.

## Build order

1. **Protocol and rules** (`core/src/files.rs`): messages, name cleaning, unique names, limits,
   the bulk header and hash trailer, with unit tests.
2. **Bulk streams on the link** (done): `DesktopHub::open_bulk` / `PhoneLink::open_bulk` open
   one to the peer; incoming ones arrive as `DesktopEvent::Bulk` and on `PhoneLink::take_bulk`.
   The desktop stops streams from unconfirmed phones, and a phone stops any it isn't reading.
3. **Transfer engine** (done): `core/src/transfer.rs`, one task per peer
   (`Transfers::spawn(wire, receive_config)`). The app feeds it connects, file messages and bulk
   streams, and gets `TransferEvent`s (started, progress, saved, finished, stopped).
   `core/tests/files.rs` cuts the connection a third of the way into a file and checks that it
   resumes from the kept part, plus folders, never overwriting, refusal, and cancel.
4. **Linux** (done): `tawamd` runs one engine per phone, receives into the download folder (or
   the one picked in settings), shows "Received from …" with Open / Show in folder, and lists
   transfers over D-Bus (`GetTransfers`, `TransfersChanged`). Sending is the "Send files" button
   by each phone and the tray (both open the XDG file chooser portal), dropping files on the
   window, or `SendFiles`. See desktop/README.md. Drag-and-drop is plain GTK in the runner
   (`app/linux/runner/my_application.cc`), which passes the paths to Dart on the `tawam/drop`
   channel; no plugin. Right-clicking files in Dolphin or Nautilus offers "Send with Tawam" → <phone>:
   tawamd keeps a service menu / scripts in step with the paired phones (`desktop/src/filemenu.rs`),
   each running `tawamd send --to ID FILES`.
5. **Android** (done): the phone core runs one engine with the link. "Send to desktop" in the
   share sheet (`SendFilesActivity`) opens the shared files at once, while Android's grant lasts,
   and hands the open file descriptors to the core; a stream that can't seek is copied to the
   cache first. Received files land in the app's private `tawam/incoming/`, and `PhoneFiles`
   moves each into `Download/Tawam` through MediaStore as soon as it's checked (so partial files
   never show in Downloads). Notifications: progress with Cancel, then "Received from …" with
   Open and Show in Downloads, or why it stopped.
6. **iPhone** (while the app is open): pick from Files or Photos, or share to Tawam. The share
   extension copies by streaming into an App Group queue and never gets the device key; the app
   sends the queue when it is open, and says so ("Will be sent when Tawam is open"). Received
   files land in the private incoming folder, then move into Documents/Tawam (visible in the
   Files app) under a cleaned unique name, never overwriting. Progress and Cancel show in the
   app. A background-task assertion gives a transfer in progress the time iOS allows. What's
   left to send is kept for each desktop (`sending-*.json`) and survives iOS ending the app.
