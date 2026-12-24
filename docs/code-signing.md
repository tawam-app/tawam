# Code signing policy

Status: **applying, not in effect.** Tawam is applying to SignPath Foundation for free code
signing of its Windows releases. Until a release says otherwise, the Windows installer and the
programs in it are **not** code-signed, and SmartScreen warns before running it.

Once the project is approved, Windows releases are signed as follows:

Free code signing provided by [SignPath.io](https://about.signpath.io), certificate by
[SignPath Foundation](https://signpath.org).

The certificate is issued to SignPath Foundation, so Windows shows it as the publisher.

## What gets signed

Only Windows files built from this repository, by the release workflow
(`.github/workflows/release.yml`) on GitHub-hosted runners, from a version tag:

- `tawam.exe`, the app
- `tawamd.exe`, the desktop daemon
- `tawam_bridge.dll`, the app's Rust library
- `tawam_camera.dll`, the Tawam camera (built here from [Softcam](https://github.com/tshino/softcam)'s
  source, MIT, under Tawam's name)
- `tawam-VERSION-windows-x64-setup.exe`, the installer

Files we don't build ourselves ship as their authors made them, without our signature:
`flutter_windows.dll` and Flutter plugin DLLs, for example.

Android builds are signed with Tawam's own key, on the maintainer's machine, never in CI. Linux
archives are not signed; check them against `SHA256SUMS`. Mac builds aren't released yet; when
they are, they'll be signed with the project's own Apple Developer ID and notarised by Apple,
not through SignPath. See [releasing.md](releasing.md).

## Team roles

- **Authors** may change the source without further review: the members of the
  [tawam-app organization](https://github.com/orgs/tawam-app/people).
- **Reviewers**: every pull request from someone outside the organization is reviewed by a
  member before it is merged.
- **Approvers** approve each signing request by hand, in SignPath, after checking that it comes
  from the release workflow for the expected tag: the organization's owners.

Every member uses multi-factor authentication on GitHub and on SignPath.

## Privacy policy

This program will not transfer any information to other networked systems unless specifically
requested by the user or the person installing or operating it.

Tawam talks only to the devices you pair it with, over your own network, encrypted end to end.
It has no account, no server, no analytics and no crash reporting. See [security.md](security.md).

## Reporting a problem

If you find a signed file that we didn't build, or one that behaves in a way this policy rules
out, report it privately as [SECURITY.md](../SECURITY.md) says. Reports of malware in signed
files can also go to SignPath at support@signpath.io.
