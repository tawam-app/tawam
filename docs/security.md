# Security design

Status: **draft.** Review again before the first alpha and before v1.0.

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
| Screen and camera streams | Everything on screen; live video of the user |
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
  in pairing mode (time-limited, user-initiated).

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
- **Per-feature toggles per device**, so a work laptop can get notifications but not the clipboard.

### A5: other apps on the phone

- Exported Android components are minimal: the share target (requires the user to choose Tawam in
  the share sheet), the quick-settings tile, the notification listener (only the system can bind
  it) and the boot receiver. The service is not exported.
- Clipboard: copies marked as passwords are never synced automatically, on the desktop
  (`x-kde-passwordManagerHint`, set by KeePassXC and others) or on the phone (Android 13+
  `EXTRA_IS_SENSITIVE`); the user can still send one on purpose from the share sheet or the tile.
  Each direction can be turned off on each device, and logs record only sizes.
- Notifications are read only after the user grants notification access in Android's settings, and
  each app can be turned off in Tawam. Ongoing, local-only (apps asking to stay on the device) and
  secret-visibility notifications are never forwarded. Password managers, authenticators, banks
  and wallets are off until the user turns them on (a list of known apps plus words like "bank"
  in the package name; best effort). Notifications that look like one-time codes (4–8 digits
  next to a word like "code" or "verification") go with their text hidden, unless the user turns
  that off.
- Android 15+ redacts sensitive notification contents (one-time codes etc.) for listeners like
  Tawam; we don't ask to bypass that.
- The desktop can only dismiss, press a button on, or reply to notifications of apps the user still
  allows, and only to ones that are still on the phone. Logs record only that it happened.
- Files from the other device are taken only from a confirmed peer, only into the Tawam folder
  (`~/Downloads/Tawam`, `Download/Tawam`), with every name cleaned (no `..`, no absolute paths,
  no hidden files), never overwriting, and only after a BLAKE3 check of the whole file. Nothing
  received is opened or run without the user tapping Open. Receiving can be turned off on each
  device; logs record counts and sizes, never names.

## Keys and secrets at rest

| Platform | Private key | Trusted peers |
| --- | --- | --- |
| Android | Generated in Rust, then encrypted with an AES-256-GCM key that lives in the **Android Keystore** (non-exportable, StrongBox when available). Only the ciphertext is on disk, in app-private storage, excluded from cloud backup (`android:allowBackup="false"`, data extraction rules) | App-private storage, excluded from backup |
| Linux | **Secret Service** (GNOME Keyring / KWallet) via `oo7`, using the Secret portal under Flatpak. Fallback when no secret service exists: a file with mode `0600` in `$XDG_DATA_HOME/tawam/`, with a warning in diagnostics | `$XDG_DATA_HOME/tawam/peers.json`, mode `0600` |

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
  It never exposes key material.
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
- Logs never contain message contents, notification text, clipboard data, file names or URLs —
  only types, sizes, timings and errors. The exported diagnostics bundle is human-readable so users
  can check before sharing it.
- Crash reporting, if added, is opt-in and goes through the same scrubbing.

## Engineering practices

- **Dependencies:** `cargo-deny` (licenses, advisories, duplicate crates) and `cargo audit` in CI.
  Prefer well-reviewed crates (`rustls`, `quinn`, `ring`/`aws-lc-rs`, `spake2`) over writing crypto.
- **No custom cryptography.** We only compose standard primitives: TLS 1.3, HMAC-SHA256, SPAKE2,
  BLAKE3 for file integrity.
- **Fuzzing** ([fuzz/](../fuzz/README.md), 30 s per target in CI on every PR): frame decoder and
  every protobuf message, the QR payload parser, code pairing against a hostile peer, peer
  certificates, typed input, and damaged files on disk. To add with their features: every message
  handler and the file name sanitizer.
- **`unsafe` Rust** only in the JNI shim and FFI glue, each block with a `// SAFETY:` comment.
- **Android:** `FLAG_SECURE` on screens that show the pairing QR or device keys.
- **External review** before v1.0 if at all possible, focused on pairing and the trust store.

## Open questions

- Should "confirm on desktop after pairing" be mandatory, or is QR possession enough? (Current
  answer: mandatory; it's one click and catches A3.)
- How long until an unpaired-but-offline phone's key is forgotten? (Current answer: immediately on
  unpair; there's no grace period.)
- Relay (v2) will need its own threat model: the relay must only ever see ciphertext, with the same
  end-to-end pinned TLS running through it.
