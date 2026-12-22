# Mobile hot updates

The Wang VM loads target-tagged **WBC** (`WANGWBC1` / `wanglib/1`) containers
built by `wang build-lib`. This is the only released hot-update format; legacy
`WANGLIB\x01` source archives and `WANGLIB\x02` cold frames are rejected and
have been removed from the production path.

```powershell
wang build-lib . --target android -o build/android/game.wanglib
wang build-lib . --target ios     -o build/ios/game.wanglib
```

## WBC container contract

`wanglib/1` WBC headers carry a `target` field:

| target | consumer |
| --- | --- |
| `server` | server processes and `wang run` |
| `android` | Android host embedding the Wang VM |
| `ios` | iOS host embedding the Wang VM |

Unknown targets are rejected by `wang build-lib` and by `Lib2Image::decode`.
The WBC container validates magic, version, ABI, section hashes, whole-image
digest, image/program/stackmap/slab integrity before installation. Mobile
packages reject DLL bindings, `Ptr.*` and process exit at check/build time.
These checks are not a sandbox or a signature; downloaded hot updates must
additionally pass the signed WBC update envelope and anti-rollback gates in
`wang_core::hybrid::update` (feature `publisher-archives`; the host supplies
the trusted key, audience/channel and rollback store, and production trust
provider/signing acceptance remains separate evidence).

The container carries WBC bytecode and metadata, not source code and not
native machine code. The host interprets it with the same WBC runtime used by
the desktop CLI and Embed; replacement rebinds method slots to the new
generation and preserves compatible `hot var` values (same module/name/type;
WBC does not do source-VM field-level schema migration). Generic
`wang_host_run` / Embed currently decode any known target without a separate
host-role rejection; signed update admission does enforce exact host target.
Physical Android/iOS device admission and store-signing verification remain
separate evidence items.

## Host integration

The checked-in Android Kotlin/JNI and iOS Swift source under [mobile](../mobile/README.md)
calls the path-based `wang-host` ABI 1 (`wang_host_run` / `wang_host_run_watch`),
which accepts only `WANGWBC1` archives. It is not the handle-based
[Wang Embed](embedding.md) ABI and does not expose arbitrary function calls.
The mobile app owns the worker thread, packaging and lifecycle. The simulator /
emulator evidence scripts are documented in the change tasks; physical device
and Play signing acceptance still require dedicated devices and credentials.

## Distribution profiles

- For iOS App Store release, bundle feature-changing Wang code with the reviewed
  app and keep development reload out of the default release. Interpreted WBC
  and lack of private API access are not exemptions from
  [App Review Guideline 2.5.2](https://developer.apple.com/app-store/review/guidelines/#software-requirements).
- Google Play restricts native executable downloads. Its conditional interpreter
  treatment does not certify Wang or any application: review the actual indirect
  Android API bridge and allowed code/content against
  [Device and Network Abuse](https://support.google.com/googleplay/android-developer/answer/16559646).
- A signature or hash is an integrity check, not store approval. A content-only
  update should be verified not to introduce behavior via script or executable
  configuration. Keep archive validation, device runtime and distribution review
  as separate evidence.

## Boundaries

- `wang build-lib --target android|ios` tags and validates the WBC archive; the
  JNI and Objective-C host bridges are application code and are not generated.
- BlackEngine's existing Android and iOS player builds have **not** migrated
  to this VM host and do not run with the current toolchain. Migrate the
  consumer to a supported WBC/Embed or native boundary; do not use a retired
  exporter as a prerequisite. See the [dependency inventory](aot.md#consumers).
- The offline Wang Playground APK runs bundled WebAssembly in a WebView.
  It does not exercise the mobile VM host.
