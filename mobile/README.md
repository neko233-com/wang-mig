# Mobile host bridges

These are the source bridges for embedding the Wang runtime in Android and iOS.
They expose path-based wang-host ABI 1. The app owns package integrity,
rollback storage, and the dedicated VM thread. See the
[distribution profiles](../docs/mobile-hot-update.md#distribution-profiles).

## Android

1. Build an Android archive with `wang build-lib --target android` (default `wanglib/2` includes the VM run payload; `--format 1` also works).
2. Build the host cdylib for the app ABI, e.g. `cargo ndk -t arm64-v8a build -p wang-host --release`.
3. Build `mobile/android/wang_host_jni.c` with the NDK and link `libwang_host.so`.
4. Add `mobile/android/WangHost.kt` to the app, then call `WangHost.run(path)`
   or `WangHost.runWatch(path)` from a background thread.
5. Put platform-tagged archives in app-private storage; reject `target != android`.

### Offline playground APK

`mobile/android/playground` is a standalone WebView shell around the same
`wang build --target wasm` playground used by the website. It serves
`index.html`, `wang_wasm.wasm` and the highlight assets from APK assets through
`WebViewClient.shouldInterceptRequest`, so it works offline and needs no
`INTERNET` permission.

```powershell
# JDK 17 + Android SDK 35 (platform + build-tools 35.0.0)
.\scripts\build-apk.ps1 -Jdk "C:\path\to\jdk-17"
# -> dist\wang-playground.apk (debug-signed, side-loadable)
```

If `target\debug\wang.exe` is missing, the script reuses the committed
`site\playground` bundle. `-SkipAssets` reuses an existing
`mobile\android\playground\assets\playground` tree.

## iOS

1. Build an iOS archive with `wang build-lib --target ios` (default `wanglib/2` includes the VM run payload; `--format 1` also works).
2. Build `wang-host` as a static library for `aarch64-apple-ios` and
   `aarch64-apple-ios-sim`.
3. Add `mobile/ios/WangHost.swift` and set
   `mobile/ios/WangHost-Bridging-Header.h` as the bridging header.
4. Link `libwang_host.a`; call `WangHost.run` / `WangHost.runWatch` from a
   dedicated queue.
5. For the default iOS App Store profile, ship feature-changing Wang code in the
   reviewed app bundle; do not include development reload in release.

## Boundary

The bridge exposes run/watch of a complete path-host archive, not arbitrary
function calls yet. Runnable `wanglib/2` packages embed the checked VM payload;
scalar-only `wanglib/2` export images without that payload are rejected with an
actionable error. A TypeScript-style `call(function, args)` surface needs value
marshalling and is not part of ABI 1. iOS/Android store policy still applies;
Wang does not bypass platform signing or JIT restrictions.
