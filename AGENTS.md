# Agent notes

CI is the only packaging path. Do not bundle this app locally, and do not upload workflow artifacts. A tag `v*` attaches the Linux AppImage and the Windows zip to the GitHub Release. `workflow_dispatch` only checks that the tree compiles.

The Windows file is `src-tauri/target/release/tqt-deploy-firmware-app.exe`. The zip step names that exact file. If the cargo package name changes, change the zip step in the same commit.

Linux CI needs `libudev-dev` and `pkg-config` because the app lists serial ports. Do not drop those packages.

Do not commit `config.json`. The patched sketch contains the WiFi password and lives in the app data directory.

Flash goes through `arduino-cli upload`. Do not switch it back to a hand-written esptool offset map. Do not set `ARDUINO_DIRECTORIES_DATA` to a repo-local directory. Delete `build/bin` before compile so a stale image is not flashed.

On open, the app downloads pinned arduino-cli 1.5.1 into the app data directory when none is present, then installs the ESP32 core and the sketch libraries. It checks the published SHA256 before extracting. It does not install a USB driver and does not add the user to `uucp`.

A green compile is not a flash. Do not say the board ran unless serial output was read.
