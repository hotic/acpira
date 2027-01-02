# Publishing Acpira

Publishing a stable GitHub Release triggers `.github/workflows/release.yml`. The `sidecar` job builds the Rust sidecar for six platforms on macOS, Linux (x64 and arm64) and Windows runners, signs the macOS engine with the Developer ID when `APPLE_CERTIFICATE` is set (`scripts/release/sign-mac.mjs`: macOS privacy grants such as App Management survive upgrades only across one stable signature) and the Windows engines with the Certum certificate when `CERTUM_OTP` is set (`scripts/release/sign-windows.mjs`), and checks each runner's own binary; the Rust tests run only in a manual dry run, since a published candidate is checked beforehand and Windows compatibility runs on every push. The `build` job checks the tag against `package.json`, runs the checks and the test suite against the shipped Linux sidecar, and packages eight per-platform VSIXes (darwin / linux / alpine / win32 × x64 / arm64, each with its binary). There is no universal VSIX: other platforms (`linux-armhf`, `web`) cannot install the extension. The paired-remote gateway is part of the engine binary, so every package carries it. The `build-idea` job builds the IntelliJ plugin at the same version (`apps/intellij/build.gradle.kts` reads `package.json`): tests, Plugin Verifier, the universal Marketplace zip and six per-platform zips, each with its sidecar binary. Separate jobs publish every VSIX to Visual Studio Marketplace and Open VSX, upload the universal zip to the JetBrains Marketplace, and attach the VSIXes to the `packages` Release (below). An engine connecting to an SSH host whose platform build it lacks downloads that platform's VSIX from there, checks it against its version's `SHA256SUMS` and takes `extension/bin/acpira` (`remote/fetch.rs`). The IntelliJ zips stay off GitHub (the plugin installs from the JetBrains Marketplace); the per-platform ones remain a workflow artifact.

Each version's Release lists only downloads: the dmg, the Windows zip, the Linux packages, the update manifest with its signature, and one `SHA256SUMS` (`release-sums`, written last, covering every file of the version on either Release). Everything fetched by programs (VSIXes, update packages, deltas) goes to `packages`, one prerelease shared by all versions (`scripts/release/packages-release.mjs`, which creates it on first use): a prerelease never becomes the latest Release, and the workflow skips prereleases, so creating it publishes nothing. `release-sums` then prunes files of versions outside the newest stable Releases from it; deltas reach back a few releases, and an older engine can no longer fetch an SSH helper.

## One-time credentials

Add these repository secrets under [Settings → Secrets and variables → Actions](https://github.com/hotic/acpira/settings/secrets/actions). Never commit tokens or paste them into issues, release notes, or workflow inputs.

| Secret | Source and required access |
| --- | --- |
| `VSCE_PAT` | Azure DevOps personal access token for the Microsoft account that owns the `hotic` Marketplace publisher; Marketplace → Manage permission, with the organization selection required by the [VS Code publishing documentation](https://code.visualstudio.com/api/working-with-extensions/publishing-extension). |
| `OVSX_PAT` | [Open VSX access token](https://open-vsx.org/user-settings/tokens) for the account that signed the publisher agreement and can publish under `hotic`. |
| `JETBRAINS_MARKETPLACE_TOKEN` | [JetBrains Marketplace permanent token](https://plugins.jetbrains.com/author/me/tokens) of the account that owns plugin `com.github.hotic.acpira`. |
| `VERCEL_DEPLOY_HOOK` | Deploy Hook URL of the acpira.com Vercel project (Settings → Git → Deploy Hooks, branch `main`). The `website` job calls it after `release-sums`, and the site's build picks up the newest stable Release that carries every installer. Optional: without it the site keeps its version until its next deploy. |

Tokens expire or can be revoked. Update the corresponding secret when rotating one. Microsoft currently documents retirement of global Azure DevOps PATs on December 1, 2026; migrate the Marketplace job to Microsoft Entra ID before that date. The current workflow uses PATs, not Entra ID or Open VSX trusted publishing.

The JetBrains Marketplace API requires an existing plugin listing. Subsequent releases upload only `acpira-<version>-universal.zip`, whose plugin version is the unsuffixed `X.Y.Z`. It carries all six sidecar binaries under `sidecar/bin/<os>-<arch>/`; only the backend selects and runs its matching one. The same artifact therefore works on a macOS Client connected to a Linux host.

OS/CPU dependencies inside optional content modules do not restrict compatibility of the whole plugin. Uploading six such versions would make them compete for installation. The six smaller platform archives stay workflow artifacts for manual installation; choose the host's archive for the backend and the client's archive for the frontend. The runtime-free base ZIP is a development artifact. See [Plugin Management in Split Mode](https://plugins.jetbrains.com/docs/intellij/plugin-management-in-split-mode.html).

A version still in review may not appear in the public listing and a repeated upload is refused as a duplicate. Read the job log before retrying. `scripts/release/verify-idea-packages.py` checks versions, module descriptors, binary consistency and permissions for every distribution before upload.

Creating the Open VSX namespace does not verify ownership. Follow [Namespace Access](https://github.com/eclipse-openvsx/openvsx/wiki/Namespace-Access) to claim exclusive publishing rights.

## Release an update

1. Run `pnpm version:set X.Y.Z` (it rewrites every manifest that carries the version and both `Cargo.lock` files, all pinned by `test/rustWorkspace.test.ts`), update `CHANGELOG.md`, then commit and push the release changes.
2. Create a GitHub Release whose tag exactly matches the manifest version, for example `v1.0.1` for version `1.0.1`. Select the commit containing the release changes. Publish it as a stable release.
3. Check the jobs in [Publish extension](https://github.com/hotic/acpira/actions/workflows/release.yml). Green build status alone does not confirm marketplace publication.
4. Confirm the version on [Visual Studio Marketplace](https://marketplace.visualstudio.com/items?itemName=hotic.acpira), [Open VSX](https://open-vsx.org/extension/hotic/acpira) and the [JetBrains Marketplace](https://plugins.jetbrains.com/plugin/com.github.hotic.acpira) (the unsuffixed `<version>` update). Cursor discovery can lag Open VSX publication because its marketplace proxy performs additional checks. Installed copies update according to each editor's automatic-update settings.

Drafts, standalone tag pushes, and prereleases do not publish to the marketplaces. Create the Release in the GitHub UI or using a personal `gh` login; a Release created by another workflow's default `GITHUB_TOKEN` does not trigger this workflow.

## Desktop app

The `desktop` job (macOS runner) builds the Tauri app with the release's `mac-arm64` sidecar, signs it with a Developer ID Application identity, notarizes and staples it (`apps/desktop/scripts/package.mjs`), checks it with `codesign --verify --deep --strict`, `spctl` and `stapler validate`, then packs it for the app's own updater with `acpira-update-pack` (`docs/dev/desktop.md` "Updates"): the full package, a delta from each of the last few stable releases that carry one (looked up on `packages`, then on the version's own Release), and its part of the manifest; the manifest points at `packages`. The `desktop-windows-build` job (Windows runner) starts with the sidecar jobs rather than after `build`, since the exe carries its own engine and the two Windows builds in a row were the whole critical path; it builds the portable `Acpira.exe` (`apps/desktop/scripts/package-windows.mjs`), Authenticode-signs it when `CERTUM_OTP` is set, checks the signature with `Get-AuthenticodeSignature` and packs it the same way. With publishing on, `desktop` attaches the dmg to the version's Release and its update packages to `packages`; the Windows files go up in `desktop-windows`, which waits for `build`. The `desktop-linux` job (Ubuntu 22.04 for a low glibc floor, no secrets) builds the x64 deb, rpm and AppImage (`apps/desktop/scripts/package-linux.mjs`) and attaches them; Linux has no in-app updates, so it adds nothing to the manifest. The release notes call the Linux packages a preview: they are smoke-tested only (`docs/dev/desktop.md`, Linux). The `desktop-update` job then merges the parts (`acpira-update-pack merge`) into `desktop-update.json` with the release body as its notes, signs it (Ed25519, `desktop-update.json.sig`) and attaches both last, so installed apps (which read `releases/latest/download/desktop-update.json`) never see an update whose files are missing. Without the Apple secrets the macOS job skips every step after its check and the manifest carries Windows alone; without `DESKTOP_UPDATE_KEY` no manifest is published. The extension and plugin releases never wait on these jobs; a latest Release without a manifest only makes installed apps' checks fail until the next one has it.

One-time setup, besides the secrets:

1. `cd rust && cargo run -p acpira-desktop --bin acpira-update-pack -- keygen`: the line on stdout is the secret seed (the `DESKTOP_UPDATE_KEY` secret, never in the repository or a log), the public key on stderr goes into `SIGNING_KEYS` in `rust/crates/acpira-shared/src/release.rs` (it also signs each release's `SHA256SUMS`). A rotation lists the new key beside the old one for at least one release before the old one is dropped.
2. Put the Developer ID team (the certificate's OU) into `update::TEAM_ID`. Until both constants are set a macOS build never checks for updates (its About page says so); a Windows build needs only the key.

Both constants are set. Keep a copy of the seed outside the repository, such as in the release machine's keychain. `APPLE_CERTIFICATE` holds the Developer ID identity alone; check it by importing it into an empty keychain, as the job does. The App Store Connect API key (`APPLE_API_KEY` / `APPLE_API_ISSUER` / `APPLE_API_KEY_P8`) uses the App Manager role.

| Secret | Source |
| --- | --- |
| `APPLE_CERTIFICATE` | The Developer ID Application certificate with its private key, exported from Keychain Access as `.p12`, base64-encoded. |
| `APPLE_CERTIFICATE_PASSWORD` | The `.p12` export password. |
| `APPLE_API_KEY` / `APPLE_API_ISSUER` | Key ID and Issuer ID of an App Store Connect API key (Users and Access → Integrations) for notarization. |
| `APPLE_API_KEY_P8` | The contents of that key's `AuthKey_<id>.p8`. |
| `DESKTOP_UPDATE_KEY` | The hex seed from `acpira-update-pack keygen`. |
| `CERTUM_EMAIL` | The Certum SimplySign account e-mail. |
| `CERTUM_OTP` | The SimplySign TOTP seed (base32, or the whole `otpauth://` URI from the activation QR code). Anyone holding it and the e-mail can sign as the publisher until the QR code is re-issued at Certum; rotate it there if it leaks. Without it the Windows binaries ship unsigned. |

A retry keeps the assets already attached, like the other jobs; a changed app needs a new version.

## Mirror

`dl.acpira.com` is a Cloudflare R2 bucket (`acpira-dl`, custom domain) holding what the apps fetch under GitHub's own paths, so replacing `https://github.com/hotic/acpira/` with `https://dl.acpira.com/` in any release URL names the same file. The desktop updater tries GitHub, then the mirror; an engine fetching an SSH helper tries GitHub, the mirror, then Open VSX (`rust/crates/acpira-shared/src/release.rs`). Nothing there is trusted on its own: `desktop-update.json` and `SHA256SUMS` are signed with `DESKTOP_UPDATE_KEY` (`release-sums` writes `SHA256SUMS.sig` with `acpira-update-pack sign`), and every other file is checked against a digest they list.

The `mirror` job runs after `release-sums` and `desktop-update` (`scripts/release/mirror-r2.mjs`): it copies the version's VSIXes, update packages and deltas from `packages`, then its `SHA256SUMS`, manifest and their signatures, then, when the version is the latest Release, the manifest to `releases/latest/download/`, and finally drops every version outside the newest stable Releases, as `release-sums` does. It never fails the release, and without its secrets it only notes the skip. Copying an earlier release is `node scripts/release/mirror-r2.mjs sync <tag>` with the same environment.

### Voice packs

The language packs of voice input (`docs/dev/voice.md`) belong to no version: they sit in a prerelease of their own, `voice-models-<n>`, and under the same path on the mirror, and pruning leaves both alone. `scripts/release/voice-models.mjs` takes every file from the model author's repository at the commit pinned in `rust/crates/acpira-voice/src/packs.rs` and checks it against the digest compiled there.

- The `mirror` job copies the set to the mirror when it is missing there, so a release that brings new packs needs no step of its own.
- `GH_REPO=hotic/acpira node scripts/release/voice-models.mjs publish` puts the set on GitHub, by hand, once per set. Until then the apps fall back from the mirror to the author's repository.
- New packs: update `REVISION`, the table and `RELEASE` (the next number) in `packs.rs`, then `voice-models.mjs check`. Files under a published number never change, since older versions keep fetching them.

| Secret | Source |
|---|---|
| `R2_ACCOUNT_ID` | The Cloudflare account ID (R2 → Overview); the S3 endpoint is `https://<id>.r2.cloudflarestorage.com`. |
| `R2_ACCESS_KEY_ID` / `R2_SECRET_ACCESS_KEY` | An R2 API token with Object Read & Write on bucket `acpira-dl` only (R2 → Manage API tokens). |

## Android app

The `android` job builds the Android app's release APK for arm64-v8a and x86_64 (`apps/android/scripts/build-net.sh`, then `:app:assembleRelease`), checks its signature with `apksigner` and attaches `Acpira-<version>-android.apk` to the version's Release; its hash joins `SHA256SUMS`. The app carries Acpira's version, derived in `apps/android/app/build.gradle.kts`. Without `ANDROID_KEYSTORE` the job builds nothing: an unsigned or debug-signed APK on the Release would leave its installs on a key no later build matches.

Android installs an update only when it is signed with the same key, so the release key is permanent: once an APK signed with it is out, losing it means no update can reach those installs, and a leaked copy lets anyone ship an update in its name. Keep two copies outside the repository. A Google Play listing would add Play App Signing on top; enrol with this key as the upload and app signing key so Play and GitHub installs update each other.

One-time setup: `keytool -genkeypair -storetype PKCS12 -keystore acpira-release.p12 -alias acpira -keyalg RSA -keysize 4096 -validity 36500 -dname "CN=Acpira"`. Gradle signs with the alias `acpira` and the one store password (a PKCS12 store has no separate key password). A local signed build sets `ACPIRA_ANDROID_KEYSTORE` (the file) and `ACPIRA_ANDROID_KEYSTORE_PASSWORD`; without them `assembleRelease` leaves the APK unsigned. The `bench` build stays debug-signed, so it does not install over a release APK (or the reverse) without an uninstall.

| Secret | Source |
| --- | --- |
| `ANDROID_KEYSTORE` | The PKCS12 keystore, base64-encoded (`base64 -i acpira-release.p12`). |
| `ANDROID_KEYSTORE_PASSWORD` | Its store password. |

## Validate or retry

IntelliJ release builds rerun Gradle tasks with the build cache disabled. Dependency downloads remain cached, but production and test classes are compiled together from the selected tag so inlined Kotlin constants cannot come from different builds.

Release builds and Windows compatibility checks pin one Rust toolchain. Update both workflow toolchain inputs together after validating a newer compiler and Clippy against all targets; do not use a moving stable toolchain for a release retry.

Use **Run workflow** with `ref: main` and publishing unchecked to run checks and download the resulting `extension-vsix`, `intellij-plugin` and desktop artifacts without publishing. This requires no marketplace secrets.

If one marketplace fails, fix its credential or the reported error and choose **Re-run failed jobs**. The marketplace jobs skip an already-published version, so it is not uploaded again. Existing GitHub Release assets are also retained. These retries do not replace an existing version; package changes require a new version and tag.

To publish an existing stable Release manually, use **Run workflow**, set `ref` to its exact tag, and check the publishing option. The Release must already exist and its tag must match the version at that commit. This also supports a Release created before the workflow was installed.
