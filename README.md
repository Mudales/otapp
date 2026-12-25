# otapp
### Android app for OTP codes
Shows OTP codes like Google Authenticator. Written in Rust with [Tauri](https://tauri.app) 2: the logic,
secrets and app lock are in `src-tauri/src`, and `ui/` is a thin HTML/CSS/JS layer that only gets the current codes.

The previous Python/Flet version (up to 0.3.0) is still in `src/` and `tests/`. Installing 0.4.0 over it keeps
your accounts, theme and app lock, as long as both APKs are signed with the same key.

## Features
- Tap a code to copy it to the clipboard
- Light / dark theme switch in the top bar (remembered between launches)
- **App lock** (padlock in the top bar): unlock with fingerprint/face or the phone's PIN/pattern. Off by default; re-locks after 30s in the background
- **Swipe right** on a card for options (copy, rename, delete), **swipe left** to delete (long-press also opens options)
- Add accounts with the **+** button (bottom right):
  - **Camera scan** of a QR code
  - **QR from an image** / screenshot in the gallery
  - Pasting an `otpauth://totp/...` URI or a bare base32 secret
- **Google Authenticator export**: scan or paste the `otpauth-migration://` QR (Google Authenticator → Transfer accounts → Export). All accounts in it are imported; HOTP (counter-based) accounts are skipped.
- Supports custom digits / period / algorithm (SHA1, SHA256, SHA512)
- **Search** accounts by name or issuer
- **Reorder** by dragging the handle on a card (or "Move to top" in its options)
- **Next code preview** during the last 5 seconds of each period
- **Encrypted backup / restore** (⋮ menu): a password-protected `.otapp` file (scrypt + AES-256-GCM). Restoring only adds accounts you don't already have
- **Export** one account (swipe right → Export) or all of them (⋮ → Export all accounts), as QR codes, copied links or a text file:
  - **Standard**: `otpauth://` links, one per account, for any authenticator app
  - **Google Authenticator**: `otpauth-migration://`, up to 10 accounts per QR code (30-second codes with 6 or 8 digits only)

  Exports aren't encrypted. A text file from either format can be added back with ⋮ → Restore from file

On Android, everything is stored encrypted with a key held in the Android Keystore. On desktop (development) it's plain
files in the app's data directory. iOS isn't supported.

## Development
```bash
cargo install tauri-cli --version "^2" --locked
cd src-tauri
cargo test
cargo tauri dev      # desktop window; app lock is Android only
```

## Build APK
Needs JDK 17+, the Android SDK with NDK (`ANDROID_HOME` and `NDK_HOME` set) and the Rust Android targets:
```bash
rustup target add aarch64-linux-android armv7-linux-androideabi i686-linux-android x86_64-linux-android
./build.sh
# -> dist/otapp-<version>-universal.apk  (every phone)
# -> dist/otapp-<version>-arm64.apk      (modern 64-bit phones, smaller)
```
Install one on a USB-connected phone with `adb install -r dist/otapp-<version>-arm64.apk`.
The version is in `src-tauri/tauri.conf.json`. The Android project in `src-tauri/gen/android` is part of the source:
`SecureStorePlugin.kt` there holds the encrypted storage and the import from 0.3.0.

### CI builds and releases
`.github/workflows/build-apk.yml`:
- **Actions → Build APK → Run workflow** builds a test APK (download it from the run's artifacts).
- Pushing a tag `vX.Y.Z` that matches that version builds both APKs and, once the signing secrets below are set, publishes a GitHub Release with them attached.

**Signing:** add these repository secrets so every build is signed with the same key. Without them,
each build gets a throwaway debug key, and Android refuses to install it over the previous build
(you'd have to uninstall, which deletes your saved accounts).

| Secret | Value |
|---|---|
| `ANDROID_KEYSTORE_BASE64` | `base64 -i upload-keystore.jks` |
| `ANDROID_KEYSTORE_PASSWORD` | keystore password |
| `ANDROID_KEY_PASSWORD` | key password |
| `ANDROID_KEY_ALIAS` | key alias (e.g. `upload`) |

Create the keystore once with `keytool -genkey -v -keystore upload-keystore.jks -keyalg RSA -keysize 2048 -validity 10000 -alias upload` and keep it safe — losing it means users can't update in place.
