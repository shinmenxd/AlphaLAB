# Updates and release signing

## How self-update works

1. AlphaLAB checks the latest GitHub release (`shinmenxd/AlphaLAB`) when
   the update preference says to, or when you press **Check now**.
2. Pressing **Update and restart** (desktop app only) downloads the asset
   for your platform plus the release's `SHA256SUMS.txt`, verifies the
   SHA-256 checksum, and stages the verified file under the data
   directory (`updates/<version>/`). A checksum mismatch stages nothing.
3. The app restarts; on startup, before serving anything, the staged
   archive is re-verified, extracted, and swapped in. The previous binary
   is kept beside it as `alphalab.bak` (or `AlphaLAB.app.bak`), and a
   failed swap rolls back automatically. The new version then launches.
4. An update never interrupts running simulations: applying waits until
   the engine is idle.

Trust model, honestly: the asset and its checksum come from the same
GitHub release over HTTPS, so the checksum catches truncated or corrupted
downloads. It does not prove the release itself is genuine beyond GitHub
account security. The section below is what to add for signed artifacts.

## What the maintainer must set up (one-time)

### Android release signing

Without this, release APKs are debug-signed: they install, but Android
refuses to update them with a differently-signed build.

```bash
keytool -genkeypair -v -keystore alphalab-release.keystore \
  -alias alphalab -keyalg RSA -keysize 2048 -validity 10000
base64 -w0 alphalab-release.keystore   # value for the secret below
```

Keep the keystore file and passwords somewhere safe and backed up —
losing them means users must uninstall/reinstall to update. Then add
these GitHub Actions secrets to the repository (Settings → Secrets and
variables → Actions). Never commit the keystore or passwords.

| Secret | Value |
|---|---|
| `ANDROID_KEYSTORE_BASE64` | base64 of the keystore file |
| `ANDROID_KEYSTORE_PASSWORD` | keystore password |
| `ANDROID_KEY_ALIAS` | `alphalab` (or your alias) |
| `ANDROID_KEY_PASSWORD` | key password |

The release workflow decodes the keystore on the runner and
`android/app/build.gradle` picks it up from the environment. Local
release builds can use the same four `ANDROID_*` environment variables
(with `ANDROID_KEYSTORE_PATH` pointing at the file).

### Signed desktop update artifacts (optional, stronger)

To sign desktop updates cryptographically (Tauri updater signatures),
generate a keypair once and keep the private key only in CI secrets:

```bash
cargo tauri signer generate -w ~/.tauri/alphalab.key
```

Add `TAURI_SIGNING_PRIVATE_KEY` and `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`
as Actions secrets and put the printed public key in
`crates/alphalabs-desktop/tauri.conf.json` under `plugins.updater.pubkey`.
Until that is done, self-update relies on the checksum flow above and
says so.
