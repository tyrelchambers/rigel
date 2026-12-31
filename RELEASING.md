# Releasing the Rigel desktop app

The desktop app is native Rust (`apps/gpui`). You bump the version and push a
`native-v` tag; GitHub Actions builds macOS, Windows and Linux packages and puts
them on one **draft** Release; you look it over and click Publish.

## The moving parts

- **`.github/workflows/native-release.yml`** — builds on each OS's own runner:
  - macOS: `Rigel.app` in a `.dmg` (Apple Silicon), signed and notarized with the
    Developer ID from 1Password.
  - Linux: a `.tar.gz` and an `.AppImage` (x64).
  - Windows: a `.zip` with `rigel-gpui.exe` (x64).

  It also attaches `SHA256SUMS`, which the in-app updater checks downloads against.
- **`apps/gpui/Cargo.toml`** — `version` must match the tag, or the workflow
  fails fast.

## Cutting a release

1. Bump `version` in `apps/gpui/Cargo.toml` (and `Cargo.lock`, via
   `cargo update -p rigel-gpui`), and merge to `master`.
2. Tag and push:
   ```sh
   git tag native-vX.Y.Z
   git push origin native-vX.Y.Z
   ```
   Pull requests don't build the app, and master is only tested on Linux. To try
   macOS and Windows before tagging, run the release workflow by hand on `master`.
3. Watch **Actions → Release Rigel native (GPUI)** (about 25 minutes; Windows is
   the slowest).
4. Review the draft release and click **Publish**. The marketing download page
   rebuilds on publish and links the newest `native-v` release.

Native releases are not marked "latest" on GitHub: the retired Electron app's
update check reads `/releases/latest`, which stays on its final release
(v0.17.0) and sends those users to the download page.

## If macOS notarizing fails

A `notarytool` 403 usually means the Apple Developer agreement needs to be
re-accepted. Accept it at developer.apple.com, then re-run the failed job; no
re-tag is needed.

## Testing the pipeline without publishing

Run **Actions → Release Rigel native (GPUI) → Run workflow**. Manual runs build
unsigned packages and upload them as workflow artifacts, without a release.

## Building locally

```sh
cd apps/gpui
cargo build --release
```

## Versioned images

`release-images.yml` builds the `:X.Y.Z` / `:X.Y` / `:stable` images for the
in-cluster assistant, marketing site and API. It runs when a `vX.Y.Z` release is
published, or by hand: **Actions → Release versioned images → Run workflow**.
`native-v` releases don't trigger it.
