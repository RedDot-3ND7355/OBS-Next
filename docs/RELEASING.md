# Releasing OBS Next

## Make a release

1. Bump `version` in `Cargo.toml` (for example `0.2.0`) and commit.
2. Tag the commit with that version and push the tag:
   ```
   git tag v0.2.0
   git push origin v0.2.0
   ```
   In GitKraken: right-click the commit → **Create tag here** → `v0.2.0`,
   then push it.
3. The **Release** workflow (`.github/workflows/release.yml`) then runs on
   GitHub. It:
   - builds the release version and runs the tests;
   - adds FFmpeg next to the app;
   - signs both programs, if signing is set up (below);
   - builds `OBS-Next-Setup-0.2.0.exe` with Inno Setup and signs it too;
   - publishes a GitHub release with the installer and notes written from
     the commits since the last release.
4. Edit the release notes on GitHub if you like. The app's update window
   shows them.

The tag must match the version in `Cargo.toml`, or the workflow stops.
That keeps the app from offering itself as an update forever.

## How updates reach people

Once a day (Settings → General → **Check for updates automatically**), or
from ⋮ → **Check for updates…**, OBS Next asks GitHub for the latest
release. If it's newer, an **Update x.y.z** button appears in the title bar.
**Download and install** then:

1. downloads the setup file;
2. runs it quietly;
3. closes OBS Next while the installer runs, and reopens it afterwards.

Settings, scenes and profiles are kept: they live in `%APPDATA%\OBS-Next`,
not in the install folder.

## Build the installer on your own PC

1. Install [Inno Setup 6](https://jrsoftware.org/isinfo.php).
2. Run `cargo build --release`.
3. Optional: put `ffmpeg.exe` in `dist\ffmpeg\` to include it.
4. Run `"C:\Program Files (x86)\Inno Setup 6\ISCC.exe" /DAppVersion=0.2.0 installer\obs-next.iss`.

The installer is written to `dist\`.

## Code signing (when you have a certificate)

Unsigned installers work, but Windows SmartScreen shows "Windows protected
your PC" until a download has built up reputation. To sign with a
certificate (`.pfx`):

1. Turn it into text:
   ```
   [Convert]::ToBase64String([IO.File]::ReadAllBytes("cert.pfx")) | Set-Clipboard
   ```
2. On GitHub, go to the repository → Settings → Secrets and variables →
   Actions, and add two secrets:
   - `SIGN_PFX_BASE64`: the text from step 1;
   - `SIGN_PFX_PASSWORD`: the certificate's password.

The next release signs both programs and the installer. With no secrets,
the signing steps are skipped.

## Crash reports

When OBS Next crashes, it writes a report to `%APPDATA%\OBS-Next\crashes\`.
At the next start it asks what to do. **Report on GitHub** opens a new
issue with the report filled in, which the person reads and submits
themselves. Nothing is sent on its own. All logs are under ⋮ →
**View logs…**.
