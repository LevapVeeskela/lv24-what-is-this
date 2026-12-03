# Release signing and the updater

The updater trusts exactly one thing: a `release.json` whose detached Ed25519
signature verifies against a public key compiled into the binary. Everything
else — the GitHub API response, asset URLs, `checksums.txt`, the MSIX
certificate — is untrusted input.

## Trust root: `TRUSTED_RELEASE_KEYS`

`crates/wit-update/src/manifest.rs`:

```rust
pub const TRUSTED_RELEASE_KEYS: &[&str] = &["<base64 public key>"];
```

The shipped build embeds the owner's release public key. An empty list is a
safe refusal mode (every `what-is-this update` and background check exits with
`update: this build has no trusted release keys; reinstall from a signed
release`), but a published build must not ship empty. The private seed stays
offline; only the public half is compiled in.

To rotate, add the new public key, ship a release signed with it, and remove
the old key only after every supported build embeds the new one. Installed
builds only accept releases signed by a key they already embed.

## Generate the key (offline)

```sh
cargo run -p wit-release-tools -- keygen --out ~/release-signing.key
```

- The tool refuses to overwrite an existing file and refuses to write inside a
  git work tree (it walks up looking for `.git`) unless `--force` is passed.
- The file contains the base64 32-byte Ed25519 seed. On Unix it is written
  with mode `0600`.
- Keep it in a password manager or hardware-backed store. **Never commit it**
  and never keep a copy inside this repository.
- The command prints the base64 public key and the exact
  `TRUSTED_RELEASE_KEYS` line to paste.

## Sign a release

```sh
# Build the manifest from the uploaded assets (the workflow does this before
# upload from predictable URLs; see below).
cargo run -p wit-release-tools -- manifest \
  --version 0.1.1 --channel stable --min-config-version 1 \
  --asset "cli,windows,x86_64,what-is-this-windows-x86_64.zip,https://github.com/<owner>/<repo>/releases/download/v0.1.1/what-is-this-windows-x86_64.zip,<sha256>" \
  --asset "cli,linux,x86_64,what-is-this-linux-x86_64.zip,https://github.com/<owner>/<repo>/releases/download/v0.1.1/what-is-this-linux-x86_64.zip,<sha256>" \
  --asset "gui,windows,x86_64,what-is-this-windows-x86_64-gui.zip,https://github.com/<owner>/<repo>/releases/download/v0.1.1/what-is-this-windows-x86_64-gui.zip,<sha256>" \
  --out release.json

cargo run -p wit-release-tools -- sign --key ~/release-signing.key --manifest release.json
# -> release.json.sig
```

Each `--asset` is `kind,os,arch,name,url,sha256`. The kinds are:

- `cli` — `what-is-this.exe` and `what-is-this-mcp.exe` for a CLI-only install.
- `gui` — the flat Windows desktop bundle: `WhatIsThis.exe`,
  `WhatIsThis.Menu.dll`, `what-is-this.exe`, `what-is-this-mcp.exe`,
  `wit-menu-open.exe` and `wit-update-helper.exe` (the required sixth file;
  `GUI_ASSET_FILES`). The updater selects `gui` with
  `Updater::with_asset_kind` and `AssetKind::Gui` for the desktop app; a
  CLI-only install selects `cli`.
- `msix` — the signed sparse identity package, Windows only and absent until a
  code-signing certificate exists (see below).

`sign` validates the manifest before signing and signs the **exact bytes** of
`release.json` prefixed with:

```
lv24-what-is-this release manifest v1\n
```

The prefix domain-separates release manifests so the key cannot be used to
sign anything else that would verify as a manifest.

Verify locally with the public key(s):

```sh
cargo run -p wit-release-tools -- verify \
  --manifest release.json --signature release.json.sig \
  --key <base64-public-key>
```

## GitHub Actions

`.github/workflows/release.yml` runs on `v*` tags and:

1. checks that the tag (without the leading `v`) equals the workspace version
   in `Cargo.toml` and the desktop version in
   `apps/desktop/src-tauri/tauri.conf.json`; a mismatch fails the job before
   anything is built, so a mistagged release cannot ship a binary that reports a
   different version (which would make every installed client see the same
   "update" forever),
2. builds `what-is-this` and `what-is-this-mcp` on `windows-latest` and
   `ubuntu-latest`, and the Windows desktop bundle on `windows-latest`
   (`pnpm --filter what-is-this-desktop bundle:windows`; free runners only, macOS
   is deferred to phase 2),
3. packages the CLI archives and the flat
   `what-is-this-windows-x86_64-gui.zip`,
4. writes `checksums.txt`,
5. generates `release.json` with the `cli` and `gui` assets from the
   predictable download URLs (`.../releases/download/<tag>/<asset>`), before
   the assets are uploaded,
6. signs it with `WIT_RELEASE_SIGNING_KEY` (the base64 seed, stored as a
   repository secret and passed through `--key-env`, never written to disk),
7. publishes the release with `gh release create` (prerelease when the tag
   contains `-`).

The owner should enable the repository's **immutable releases** setting once:
published assets then cannot be replaced, which is what makes a pinned tag
meaningful.

There is no MSIX asset yet: publishing a signed sparse package requires a
code-signing certificate. The manifest schema already carries the `msix` kind,
but the updater does not require it: a missing MSIX is ignored, never a
failure.

## What the updater enforces at runtime

- HTTPS only (plain HTTP is accepted for loopback hosts so tests can use a
  local mock server). `ReleaseManifest::validate()` runs the same rule, so
  `wit-release-tools manifest` cannot emit an asset list the updater would
  refuse at download time.
- Manifest ≤ 1 MiB, signature ≤ 4 KiB, release list ≤ 8 MiB, artifact
  ≤ 256 MiB, unpacked archive ≤ 512 MiB and ≤ 256 flat entries.
- Release tag == manifest version; manifest channel == GitHub prerelease flag;
  release selection by semantic version, never upload time.
- `stable` refuses prereleases; `beta` accepts both.
- The updater selects one asset kind for the running build: `gui` for the
  desktop app (`Updater::with_asset_kind` with `AssetKind::Gui`) and `cli` for
  a CLI-only install. A release that has no asset of the selected kind for this
  platform is a hard error, not "up to date".
- `min_config_version` names the config schema the release expects. It is a
  hard gate: a release whose minimum is newer than the schema this build
  supports is refused before it is downloaded or staged (`update --yes` exits
  `3`; the GUI refuses at staging with a message naming both versions). The
  updater never rewrites `config.toml`; bump `min_config_version` only when an
  older build genuinely cannot read the new schema.
- A repository with no releases, or whose releases are all at or below the
  running version, is reported as **up to date** (exit 0). A release newer than
  the running build that cannot be verified — no `release.json`, unsigned,
  unknown key, tampered body, missing the selected asset kind for this platform
  — is a hard error even when an older valid release exists, so a newer broken
  release is never reported as "up to date". A valid older release that is still
  newer than the running build is offered as the update.
- SHA-256 from the signed manifest is checked when the archive is staged and
  **again immediately before the archive is unpacked**, i.e. at apply time; a
  mismatch refuses the staged file and nothing is installed.
- Archive entries must be flat safe file names; nested or traversal entries
  reject the archive.
- Apply and rollback are serialised by `apply.lock` next to the installed
  binaries (not in the staging directory, so two updaters with different
  `WIT_UPDATE_DIR` values still share it): a second `update --yes` or
  `update --rollback` while an apply is running is refused instead of renaming
  files concurrently. A lock older than 6 hours is treated as abandoned and
  taken over once; the owner is re-read after creation and before a takeover,
  and the takeover is an atomic rename.
- Apply renames the current file to `<name>.previous` and moves the new file
  into place. A pre-existing older `.previous` is kept aside until the whole
  apply succeeds. If any file fails, the files already replaced are restored,
  the files this apply created are removed and the older backups are put back,
  so the directory equals its pre-apply state. If something cannot be restored,
  the error returns the exact file names and where the copies were kept; the
  pre-apply copy at `<name>.previous` is never overwritten by an older backup.
- On Windows a running image can be renamed but not overwritten. When a file is
  held by a long-lived process (an MCP server, the Explorer surrogate or the GUI
  itself), the detached `wit-update-helper.exe` retries the replacement for up
  to 120 s. For a desktop install the app stages the archive and exits; the
  helper retries the apply while that process exits, then applies the bundle,
  refreshes the registry fallback (`menu install --no-top-level`) and relaunches
  `WhatIsThis.exe` on success. If the retry window expires, the apply is rolled
  back: the current build stays in place, no file from the new release is left
  installed, and the `.previous` copies remain for `update --rollback`. The
  helper logs progress and failures to `apply.log` next to the installed
  binaries and does not relaunch after a timeout or fatal error. The helper
  ships in the desktop bundle and is the required sixth file in the `gui`
  archive (`GUI_ASSET_FILES`).
- The helper is the desktop path. `what-is-this update --yes` still applies the
  `cli` asset in-process: a file held by an MCP server fails that apply (the
  current build is restored), so a desktop install should use the app banner.
- On Unix the executable bit recorded in the zip (`unix_mode`) is preserved
  while unpacking, and `fs::copy` propagates it to the installed file, so an
  updated binary stays executable. Archives without Unix metadata keep the
  process default mode.
- `update --rollback` restores the `.previous` copies and keeps them for
  retries. It restores binaries only; a signed MSIX is neither rolled back nor
  re-registered (see below).
- The CLI resolves a GitHub token from `WIT_GITHUB_TOKEN`, `GITHUB_TOKEN`,
  `GH_TOKEN`, then the `github/token` keychain entry; the desktop app reads only
  `WIT_GITHUB_TOKEN`. It is attached **only** to GitHub API requests, and only
  when the request targets the configured API origin
  (`WIT_UPDATE_API_BASE`, default `https://api.github.com`); a mismatched
  origin is refused before the request is sent. Manifest, signature and archive
  downloads are always unauthenticated, so a `browser_download_url` chosen by
  an untrusted response can never receive the token. A cross-host redirect of
  an API request cannot forward it either: `reqwest` strips sensitive headers
  when the host changes (covered by a test).

## Environment seams

| Variable | Meaning |
| --- | --- |
| `WIT_UPDATE_DIR` | Override the staging directory (default: `%LOCALAPPDATA%\LV24\WhatIsThis\updates`, `~/Library/Caches/by.lv24.what-is-this/updates`, `$XDG_CACHE_HOME/what-is-this/updates`). |
| `WIT_NO_UPDATE` | Truthy (`1`, `true`, `yes`, `on`) disables the CLI daily check and the desktop launch check; an explicit `update` still runs. |
| `WIT_UPDATE_REPO` | Override `owner/name` for releases (test/maintainer seam). |
| `WIT_UPDATE_API_BASE` | Override the GitHub API root (test seam; plain HTTP only for loopback). |
| `WIT_GITHUB_TOKEN` / `GITHUB_TOKEN` / `GH_TOKEN` | API token, in that order of precedence for the CLI; the desktop app reads `WIT_GITHUB_TOKEN` only. |

## Not implemented yet

- Crash or power-loss recovery: the rollback above covers an **error return**,
  not a process killed mid-apply. A hard kill can still leave
  `<name>.previous`, a hidden `.<name>.previous-<pid>` backup and a missing or
  mixed file; startup recovery is not implemented. `update --rollback` restores
  the `.previous` copies.
- MSIX publishing and re-registration (`Add-AppxPackage -ExternalLocation`)
  after an update. A signed sparse package needs a code-signing certificate, so
  the manifest carries no `msix` asset in this build and the updater never
  re-registers the package; the binaries and the registry fallback stay current.
  This is an owner/certificate step, not an updater bug.

## Final acceptance gates

The release workflow verifies the generated signature against
`TrustedKeys::embedded()` before any publication:

    cargo run --locked -p wit-release-tools -- verify --embedded --manifest dist/release.json --signature dist/release.json.sig

This refuses a valid signature made by a different key as well as an
invalid or changed manifest. The explicit `--key` mode is still available
for offline inspection; it cannot be combined with `--embedded`.

The installer acceptance workflow runs independently of release tags,
without signing secrets, on a fresh GitHub-hosted Windows runner.
`packaging/windows/nsis/smoke-install.ps1` refuses a real user's host
and any pre-existing application or menu registration. It installs
into a unique scratch directory, invokes the read-only verification
script, compares all six PE payloads with the build, then uninstalls
and checks for residual payloads and registrations. The release workflow
runs the same gate before packaging its GUI archive.

For an actual binary update/rollback smoke, specify read-only source
directories for two different complete six-file GUI payloads:

    $env:WIT_TEST_OLD_RELEASE = "<absolute old release directory>"
    $env:WIT_TEST_NEW_RELEASE = "<absolute new release directory>"
    cargo test -p wit-update --test helper live_release_payload_apply_and_rollback -- --ignored --nocapture

The test copies binaries to a new temporary install, rejects an incorrect
SHA-256, runs the new release's detached helper with the correct digest
and with menu registration explicitly disabled, compares the six files
and their backups, runs the copied CLI, restores all six originals, and
checks preservation of an unrelated marker. It neither updates the
installed product nor tests the GitHub download/signing service.

On December 3, 2026, the local Windows run passed with the installed
0.1.1 payload as read-only source and the freshly built 0.1.2 payload.
Clean NSIS install/uninstall requires the separate hosted runner;
local syntax checking is not evidence that the installer ran.


## Manual NSIS attachment

The release workflow now retains the exact clean-runner-verified NSIS executable as `what-is-this-windows-x86_64-setup.exe` and includes its digest in `checksums.txt`. The signed v1 updater manifest still lists the compatible zip assets only. The EXE is not an Authenticode-signed binary and its standalone checksum is not authenticated by that manifest. The published tag must match all three product version declarations (Cargo, desktop package and Tauri).

## Manual signing preflight (no publication)

Run the **release signing preflight** workflow on master to verify the
configured Actions secret against the updater's embedded trust root.
It builds the tool before exposing the secret to the signing step, signs
a synthetic version 0.0.0 manifest with a reserved invalid URL, verifies
it, and deletes the temporary files. No tag, release, downloadable
signature or write permission is required. A successful preflight
confirms key consistency only; actual release assets must still be
signed and verified by the release workflow.
