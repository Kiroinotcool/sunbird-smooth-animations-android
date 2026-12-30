# Smooth Animations for Android Sunbird

Reimagines Android Discord Phoenix (`arm64`) animations with Smooth v0.5.0 spring and easing physics via Sunbird's native plugin API.

## Install in Android Sunbird

1. Open **Discord (Sunbird)** -> **Settings** -> **Sunbird** -> **Plugin Catalog** -> **Install from a link**.
2. Paste:
   ```text
   https://raw.githubusercontent.com/Kiroinotcool/sunbird-smooth-animations-android/main/dist/smooth-animations-android.js
   ```
3. Tap **Install**, then tap **Allow Native Code** when prompted.
4. Check **Settings** -> **Sunbird** -> **Console** for `smooth-animations-android: hooked 3/3 motion entrypoints`.

## Rebuild Locally

Requires Rust (`aarch64-linux-android` target) and Android NDK (API 24+):

```powershell
.\install-android.ps1 -Url "https://raw.githubusercontent.com/Kiroinotcool/sunbird-smooth-animations-android/main/dist/<sha256>.so"
```
