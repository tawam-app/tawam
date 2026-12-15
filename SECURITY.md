# Security policy

Tawam handles notifications, clipboard contents, files and your screen, so security
reports are taken seriously.

## Reporting a vulnerability

Please **do not open a public issue**. Use GitHub's private vulnerability reporting
("Security" tab → "Report a vulnerability") on this repository.

Include what you found, how to reproduce it, and the impact you expect. You'll get an
acknowledgement within 7 days.

## Supported versions

Security fixes go into the latest release. Please check that the problem is still there in it
(or on `main`) before reporting.

## Signed releases

The Android APK on GitHub Releases is signed with Tawam's own key, on the maintainer's machine.
Windows releases aren't code-signed yet; signing through SignPath Foundation is being applied
for. Who signs what, and how, is in the [code signing policy](docs/code-signing.md).
