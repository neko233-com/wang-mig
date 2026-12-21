## 1. Implementation

- [x] Add optional VM archive section to the `wanglib/2` container.
- [x] Embed a target-matching checked VM archive from `wang build-lib`.
- [x] Dispatch hybrid archives through existing consumer/VM admission.
- [x] Route the CLI one-shot hybrid path around the typed-cold JSON prefix collision.
- [x] Keep scalar-only hybrid images rejected by the run ABI.

## 2. Tests and docs

- [x] Container VM section roundtrip test.
- [x] Archive dispatch and C ABI regression tests.
- [x] Update mobile/README, mobile hot-update docs and bilingual README commands.

## 3. Emulator evidence

- [x] `aarch64-apple-ios-sim` static `wang-host` build.
- [x] iPhone 17 Pro simulator app: format2 Tour output and `wang_host_run exit=0`.
- [x] `aarch64-linux-android` `wang-host` build.
- [x] Android arm64 API 35 emulator native C ABI run: Tour output and exit 0.
- [x] Android debug APK/JNI package install/launch: `wang_host_run exit=0`.
