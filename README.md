<div align="center">

# Bati

### A simple, private bridge between your computer and your phone.

Send files over the same Wi-Fi or hotspot. No account, cloud, or relay.

[Features](#what-bati-does) · [Get started](#get-started) · [Build for Android](#android-apk) · [Build desktop apps](#desktop-builds) · [Privacy](#privacy--safety)

</div>

---

## What Bati does

The desktop interface and phone page are available in **Persian, Arabic, and English**. Persian is the default, and the selected desktop language is carried into the QR link so the phone page opens in the same language.

- **Connects in seconds:** scan the QR code or open the private link on your phone.
- **Works both ways:** upload from your phone, browse folders, preview images, and download files.
- **Keeps you informed:** see live progress, transfer speed, and estimated time remaining.
- **Handles interruptions:** resume paused uploads after reconnecting.
- **Keeps traffic local:** the temporary server is available on your local network and protected by a random session token.
- **Stays lightweight:** file transfers stream in chunks; progress updates are throttled and recent history is bounded.

## Get started

### Requirements

- [Bun](https://bun.sh/)
- Stable Rust and Cargo
- On Linux, Tauri's WebKit/GTK packages and `zenity` (see [Linux dependencies](#linux-dependencies))

### Run in development

```sh
bun install
bun run tauri dev
```

Choose the folder to share and start sharing. Connect your phone to the same Wi-Fi or hotspot and scan the QR code. You can also type the displayed link into the phone's browser. The phone keeps every selected file in a queue and sends them in order.

## Android APK

The Android project is initialized by Tauri and can be built on a machine with Android Studio or the Android SDK, Android NDK, and Java 17 installed:

```sh
bun install
bun run tauri android init
bun run android:build
```

The default APK targets 64-bit ARM Android devices and is written under `src-tauri/gen/android/app/build/outputs/apk/`. To build for additional Android ABIs, use `bun run tauri android build --apk --target aarch64 armv7 i686 x86_64`. Install the APK, connect the phone to the same Wi-Fi as the computer, and use Bati's private app storage as the transfer folder. Android's system folder picker does not provide the filesystem paths the current desktop sharing backend requires.

For development on a connected device, run `bun run tauri android dev` after initializing the project.

## Desktop builds

### Linux (Debian / Ubuntu)

```sh
bun run tauri build --bundles deb
```

The Debian package is created in `src-tauri/target/release/bundle/deb/`.

### Windows and macOS

Build on the target operating system:

```sh
bun run tauri build
```

Tauri creates the platform's configured installer or app bundle. The application identifier is intentionally preserved to support existing installations and user data.

### Linux dependencies

On Ubuntu, install the native build packages and folder picker:

```sh
sudo apt update
sudo apt install build-essential curl wget file libxdo-dev libssl-dev libayatana-appindicator3-dev librsvg2-dev libwebkit2gtk-4.1-dev zenity
```

## Privacy & safety

Bati starts a temporary server only when you choose to share. It listens on the computer's private network interface, uses a random unguessable session token, and exposes files only inside the selected folder. On Android, the shared folder is Bati's private app storage. Stop sharing to close the session. No account, cloud storage, relay, or external transfer service is involved.

## Performance notes

Transfers are streamed rather than loaded into memory in full. The file queue has no item limit and runs two transfers at a time. Progress events are rate-limited, transfer history is capped at 100 records, and transfers with no progress for two minutes are stopped; incomplete uploads are removed. Connected phones and computers appear in the desktop app and can be disconnected individually.

## QR code troubleshooting

Keep the phone and computer on the same Wi-Fi or hotspot. If the camera does not recognize the code, increase screen brightness, move the phone slightly farther away, and make sure the full code and its white border are visible. You can always open the private link shown beside the QR code.

## Automated releases

Pushing a version tag such as `v1.0.1` starts the GitHub Actions release workflow. It builds a Linux `.deb`, a Windows NSIS `.exe` installer, and an ARM64 Android `.apk`, then attaches all three to one GitHub Release. Pull requests and pushes to `main` run the frontend tests, Rust tests, formatting check, and Clippy on Linux and Windows.

```sh
git tag v1.0.1
git push origin v1.0.1
```

The Windows installer is unsigned unless signing secrets are configured in the repository.

## Development checks

```sh
bun run build
bun run test:ui
cd src-tauri && cargo test
```

---

<div align="center">

Made for fast, easy file sharing on your own network.  
**Dedicated to Bati, the most special person in my life. ♡**

</div>
