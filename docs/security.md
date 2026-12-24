# Security design

Status: **current as of 1.0.** Kept up to date as the code changes.

Related: [protocol.md](protocol.md) for the exact pairing and transport details,
[architecture.md](architecture.md) for where keys and data live.
Reporting vulnerabilities: [SECURITY.md](../SECURITY.md).

## What we protect

Tawam moves some of the most sensitive data on a phone, so the bar is high.

| Asset | Why it matters |
| --- | --- |
| Notification contents | Private messages, one-time codes, bank alerts |
| Clipboard | Passwords copied from password managers |
| Files | Photos, documents |
| Screen and camera streams | Everything on screen, and what's playing; live video of the user |
| Ability to act on the phone | Sending replies, triggering notification actions |
| Ability to act on the desktop | Opening URLs, writing files, setting the clipboard |
| Device private keys | Whoever has one can impersonate that device to its peers |

## Adversaries

| # | Adversary | Capabilities | In scope |
| --- | --- | --- | --- |
| A1 | Passive attacker on the same network | Sees all LAN traffic, including mDNS | Yes |
| A2 | Active attacker on the same network | Spoofs mDNS, intercepts/redirects connections, runs a fake desktop or phone | Yes |
| A3 | Someone who briefly sees the pairing QR or code | Photo of the screen, shoulder surfing | Yes |
| A4 | A paired device turned hostile (stolen phone, compromised desktop) | Holds a valid key | Partly: limit damage, make revocation easy |
| A5 | Malicious app on the same phone | Normal app permissions, can send intents | Yes |
| A6 | Malicious local user/process on the desktop | Same user account | No: same-user processes can already read the clipboard and screen. We do avoid making it easier (D-Bus API access is per-user only) |
| A7 | Attacker with root on either device | Everything | No |

## Mitigations by threat

### A1 and A2: network attackers

- **All traffic is encrypted and mutually authenticated** with TLS 1.3 inside QUIC. There is no
  unencrypted mode, not even for discovery follow-ups.
- **Trust is pinned to device IDs** (hash of the public key), not to names, IPs or mDNS records.
  A spoofed mDNS answer can only send the phone to a host that then fails certificate pinning.
- **mDNS leaks little:** a short device ID, display name, platform and protocol version. Users can
  rename the device; the default name is the hostname. No account or phone number is ever broadcast.
- **No downgrade:** there is one cipher suite family (TLS 1.3 via rustls defaults) and the protocol
  version check happens after authentication.
- **Unknown peers are rejected at the handshake**, before any protocol message is parsed, except
  in pairing mode (time-limited, user-initiated), and a helper key with a grant waiting (below).
- **No 0-RTT.** The desktop accepts no early data and the phone and helper never send it, so
  nothing can be replayed before the handshake ends.
- **No resumption.** The desktop saves no TLS sessions: a resumed one would skip the check of the
  client certificate, so a phone since unpaired could get past it. Every connection is checked anew.

### Helper connections

An iPhone's screen comes from a broadcast extension over a connection of its own, with a key made
for that one session ([protocol.md](protocol.md#helper-connections), `core/src/transport/grants.rs`,
`core/src/transport/media_helper.rs`). That key is a way in, so it is kept narrow:

- **Granted, not paired.** The desktop grants a key only when the confirmed phone names it for
  the screen session the desktop asked that phone for, once per session. Never for a camera
  session, a session not asked for, an unconfirmed phone, or a key that is a paired device's.
  Grants live only in memory, on a clock that doesn't jump: a restart forgets them.
- **Short-lived and used once.** The key has 60 s to connect, and the first connection that
  claims the grant is the only one: a second, or a late one, is refused. A session lasts 4 hours
  at most. Unpairing, a stop from either side, a new session and the session ending revoke the
  grant at once, closing the connection if it's there.
- **Its own protocol.** The key can finish TLS only while its grant waits. On `tawam/1` it is
  refused at once, even in pairing mode, so it can never pair or act as a phone. On
  `tawam-media/1`, which the desktop tells apart right after TLS and before reading anything,
  only a live grant for that exact key gets in, also in pairing mode: a stranger there is
  refused. A helper connection gets no session, hub, pairing or bulk streams.
- **Strict.** One control stream and up to two media streams of the kinds, codecs and session
  granted; any other message, stream or session ID closes the connection. Each step before
  admission has a time limit (15 s for TLS, 10 s for the control stream and first message, 10 s
  for a media stream's header), and a silent connection is dropped after 10 s.
- **No input.** The desktop never sends input to an iPhone's screen, whatever the helper says.
- **On the phone.** The app writes the key, with where to connect, only once the desktop has
  granted it, as one Keychain item in a group only the app and the broadcast extension have (not
  the App Group, which the share extension has too): this device only, while unlocked, never
  synced or logged, expiring before the grant. The extension deletes it as it reads it, so a
  second broadcast finds nothing and ends. The device key's item is named into the app's own
  group, which the extension doesn't have.
- **What it can do** if the phone's app is hostile or the key leaks: send video for that one
  session, which the user asked for and watches, until it ends. Nothing more.
- **Known limit:** QUIC grants a new connection its initial stream credit before the desktop
  knows which protocol it speaks; a helper that opens more streams than allowed is closed as
  soon as one is seen.

### A3: seeing the pairing secret

- The QR secret is 128-bit, single-use, and expires after 2 minutes or the first successful pairing,
  whichever comes first. Someone who photographs the QR has to beat the real phone to it within that
  window — and the desktop then shows **two** paired phones, which the user sees.
- After pairing, the desktop shows the new phone's name and short device ID and asks the user to
  confirm. Until confirmed, the phone gets no data.
- The 6-digit code path uses SPAKE2, so an eavesdropper (A1) can't brute-force it offline, and an
  active attacker gets 3 online guesses (1 in 333,333 chance).

### A4: a paired device turns hostile

- **Unpair from either side** in one tap; the removed key is rejected from then on. A lost phone
  can be removed from the desktop even if the phone is gone.
- **Desktop-side confirmations** (default on): a link from the phone opens only from a
  notification that shows its host (as punycode, so look-alike letters stand out) unless the user
  chose "Open right away"; even then, a link that waited in the outbox for over 2 minutes asks.
  This stops a stolen, paired phone from silently opening phishing links. Received files go to the
  Tawam download folder and can be turned off.
- **Phone-side scope:** the desktop can only do what the protocol allows: reply to or act on
  existing notifications, set the clipboard, send files (saved to a Tawam folder, never overwriting),
  request media sessions. A media session always needs on-phone consent (MediaProjection prompt,
  persistent notification while active). No generic remote-execution message exists, and none will.
- **Desktop power is off by default:** a phone can lock or sleep the desktop only after the desktop's
  user allows it, since a stolen phone could otherwise keep locking it. The phone's own controls and
  Find my phone are on by default and can be turned off; the worst a hostile desktop does with them
  is make noise and change a setting, and percentages and modes are checked on arrival.
- **Per-feature toggles per device**, so a work laptop can get notifications but not the clipboard.
- **Known limit:** a hostile paired phone can use up the desktop's memory and disk writes, because
  incoming transfer offers and notifications have no limit yet. It costs availability, not data,
  and unpairing the phone ends it.

### A5: other apps on the phone

- Exported Android components are minimal: the share target (requires the user to choose Tawam in
  the share sheet), the quick-settings tile, the notification listener (only the system can bind
  it) and the boot receiver. The service is not exported.
- The iPhone share extension never gets the device key and never opens a connection. It streams
  shared files, links and text into an App Group container; the app sends them when it is open.
- The iPhone broadcast extension never gets the device key, the trusted peers, notifications or
  the App Group: only the one-session key above, and only for a broadcast the user started from
  Tawam. It never takes the microphone.
- Clipboard: copies marked as passwords are never synced automatically, on the desktop
  (`x-kde-passwordManagerHint`, set by KeePassXC and others) or on the phone (Android 13+
  `EXTRA_IS_SENSITIVE`); the user can still send one on purpose from the share sheet or the tile.
  Each direction can be turned off on each device, and logs record only sizes.
- Notifications are read only after the user grants notification access in Android's settings, and
  each app can be turned off in Tawam. Ongoing, local-only (apps asking to stay on the device) and
  secret-visibility notifications are never forwarded. Password managers, authenticators, banks
  and wallets are off until the user turns them on (a list of known apps plus words like "bank"
  in the package name; best effort). Notifications that look like one-time codes (4–8 digits
  next to a word like "code" or "verification") go with their text hidden and without their
  buttons, unless the user turns that off.
- Android 15+ redacts sensitive notification contents (one-time codes etc.) for listeners like
  Tawam; we don't ask to bypass that.
- The desktop can only dismiss, press a button on, or reply to notifications of apps the user still
  allows, and only to ones that are still on the phone. Android checks each command against the
  notification as it is on the phone now: one the phone wouldn't send (Tawam's own, ongoing,
  local-only, secret-visibility) or would send hidden for a code takes none, and only a button or
  reply the desktop would be sent with can be used. Logs record only that it happened.
- Files from the other device are taken only from a confirmed peer, only into the Tawam folder
  (`~/Downloads/Tawam`, `Download/Tawam`), with every name cleaned (no `..`, no absolute paths,
  no hidden files), never overwriting, and only after a BLAKE3 check of the whole file. Nothing
  received is opened or run without the user tapping Open. Receiving can be turned off on each
  device; logs record counts and sizes, never names.

## Keys and secrets at rest

| Platform | Private key | Trusted peers |
| --- | --- | --- |
| Android | Generated in Rust, then sealed (AES-256-GCM) with a key that lives in the **Android Keystore** and never leaves it: in StrongBox when the phone has one, else in the phone's regular Keystore (the TEE on most phones) (`DeviceKey.kt`). `filesDir/tawam/identity.json` holds only the certificate and the sealed key (IV, ciphertext, tag), in app-private storage excluded from backup (`android:allowBackup="false"`, data extraction rules). A copy of the file is useless off the phone; code running as Tawam on it can still unseal the key. A plain-text key file from an earlier build is deleted unread and a new identity made (pair again). If the Keystore can't seal or unseal the key, the core doesn't start and the home screen says why: no new identity is made over a key it can't unseal | App-private storage, excluded from backup |
| Linux | **Secret Service**, else a file with mode `0600`: see below | `$XDG_DATA_HOME/tawam/peers.json`, mode `0600` |
| Windows | Sealed with **DPAPI** for the current user (`CryptProtectData`, never showing UI). `%LOCALAPPDATA%\Tawam\identity.json` holds only the certificate and the sealed key: useless to other users and on other machines, but any program running as the user can unseal it. A plain-text key file from an earlier build is deleted unread and a new identity made (pair again). If DPAPI can't unseal the key, `tawamd` doesn't start | `%LOCALAPPDATA%\Tawam\peers.json`, in the user's own folder |
| iPhone | Generated in Rust, then sealed (AES-256-GCM) with a random key in the **Keychain** (`DeviceKey.swift`): this device only, after first unlock, not synced, in the app's own access group, which no extension has. Application Support (excluded from backup) holds only the certificate and the sealed key. Unseal never makes a new key: a missing Keychain key stops the core rather than replacing the identity. A screen session's own key is in a second group, shared only with the broadcast extension, for one session (above) | Application Support, excluded from backup |
| macOS | The **login Keychain**, one generic-password item per state folder. `~/Library/Application Support/Tawam/identity.json` holds only the certificate. If the Keychain can't be read, no longer has the key, or has a key that doesn't go with the certificate, `tawamd` doesn't start: it never makes a new identity while the old one may still be there. There is no plain-text fallback | `~/Library/Application Support/Tawam/peers.json`, mode `0600` |

On Linux, `tawamd` keeps the key in the **Secret Service** (GNOME Keyring, KWallet, KeePassXC…),
talking to it over the session bus (`desktop/src/keyring.rs`):

- The key is one item, labelled "Tawam device key", in the default keyring, with attributes
  `xdg:schema` = `app.tawam.DeviceKey` and `state` = the state folder.
  `$XDG_DATA_HOME/tawam/identity.json` then holds only the certificate and says the key is in the
  Secret Service. A locked keyring shows its unlock dialog.
- The Secret Service has no per-app access control: while the keyring is unlocked, any program of
  the user that can talk to it can read or replace the item, including sandboxed (Flatpak) apps
  that were granted `org.freedesktop.secrets` and can't read the state folder. The key crosses the
  session bus unencrypted (a "plain" session), between `tawamd` and the Secret Service.
- The calls get 5 s in all, plus up to 30 s for each dialog the user has to answer, so the Secret
  Service can't hold `tawamd` up for long.
- Once the key is there, if the Secret Service doesn't answer, stays locked, no longer has the key
  or has another one, `tawamd` doesn't start (the error says why): it never makes a new identity
  while the old one may still be there. After an unlock dialog the user dismissed or left
  unanswered, systemd doesn't restart it, so the dialog doesn't keep coming back; opening Tawam
  starts it again. To start over with a new identity (and pair again), delete `identity.json`.
- **Fallback**, when no Secret Service takes the key (none running, no answer in time, an error,
  or the user doesn't unlock it): the key is kept in `identity.json` in plain text, mode `0600`,
  readable only by the user, as ssh keys are, and `tawamd` logs a warning. Each start tries again
  to move it into the Secret Service, which replaces the file.
- Without `identity.json`, `tawamd` makes a new identity, replacing whatever the item held for
  that folder. A leftover `identity.json.tmp` from an interrupted write is deleted.

Why not keep the key inside the Keystore and sign there: rustls would have to call into the Keystore
for every handshake signature through JNI. Possible later; wrapping the key gets most of the benefit
for much less complexity.

Pairing secrets and SPAKE2 state live only in memory and are zeroized after use (`zeroize`).

The **outbox** (undelivered must-deliver messages, such as a typed reply) holds message contents
until they're acked or expire after 24 h: one file per peer, mode `0600`, in the same private
directory as the trusted peers, deleted on unpair. It's never written to the connection log.

## Desktop surface

- `tawamd` listens on UDP 47120 on all interfaces (needed for LAN). Before authentication it only
  speaks the QUIC/TLS handshake; nothing else is reachable.
- The D-Bus interface is on the **session bus**, so only the logged-in user's processes can use it.
  It never exposes key material. On macOS there is no session bus: `tawamd` serves the same
  interface on a Unix socket in a directory only this user can enter (mode 0700), and both ends
  check the peer's user ID. That still admits any other program running as this user, which can
  already read the clipboard and the files Tawam saves.
- Files from the phone go to `~/Downloads/Tawam/` (configurable), with names sanitized: no path
  separators, no `..`, no leading dots, length-limited, de-duplicated instead of overwritten.
- URLs are opened only for `http`, `https` and `mailto` schemes (`core/src/links.rs`), through
  the OpenURI portal or `xdg-open`; anything else is ignored.

## Privacy

- No accounts, no servers, no analytics for local use. Nothing leaves the LAN.
- Scanning the pairing QR code reads camera frames in Tawam's own Rust code (`rqrr`) on the phone,
  through AndroidX CameraX. No scanner SDK (Google's ML Kit and the like, which report usage to
  their vendor), no Google Play services; frames are never stored or sent. The camera is asked for
  only when the user taps "Scan QR code".
- `RECORD_AUDIO` is there for Android's playback capture, which sends what apps are playing along with
  the screen. Tawam never opens the microphone: its only `AudioRecord` is built with an
  `AudioPlaybackCaptureConfiguration`, which takes no input from it (`SoundCapture.kt`).
- Logs never contain message contents, notification text, clipboard data, file names or URLs —
  only types, sizes, timings and errors. The exported diagnostics bundle is human-readable so users
  can check before sharing it.
- Crash reporting, if added, is opt-in and goes through the same scrubbing.

## Engineering practices

- **Dependencies:** `cargo audit` checks for known advisories in CI.
  Prefer well-reviewed crates (`rustls`, `quinn`, `ring`/`aws-lc-rs`, `spake2`) over writing crypto.
- **No custom cryptography.** We only compose standard primitives: TLS 1.3, HMAC-SHA256, SPAKE2,
  BLAKE3 for file integrity.
- **Fuzzing** ([fuzz/](../fuzz/README.md), 30 s per target in CI on every PR): frame decoder and
  every protobuf message, the QR payload parser, code pairing against a hostile peer, peer
  certificates, typed input, and damaged files on disk. To add with their features: every message
  handler and the file name sanitizer.
- **`unsafe` Rust** only in the JNI shim and FFI glue, each block with a `// SAFETY:` comment.
- **External review:** none has been done yet. One is welcome, above all of pairing and the trust
  store; report findings as [SECURITY.md](../SECURITY.md) says (GitHub private vulnerability
  reporting).

## Open questions

- Should "confirm on desktop after pairing" be mandatory, or is QR possession enough? (Current
  answer: mandatory; it's one click and catches A3.)
- How long until an unpaired-but-offline phone's key is forgotten? (Current answer: immediately on
  unpair; there's no grace period.)
- Relay (v2) will need its own threat model: the relay must only ever see ciphertext, with the same
  end-to-end pinned TLS running through it.
