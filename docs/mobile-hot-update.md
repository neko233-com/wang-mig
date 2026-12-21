# Mobile hot updates

The Wang VM can load platform-tagged interpreted source archives for development
or an explicitly approved host profile. This is a language and packaging
capability, not a recommendation to ship downloaded feature code. Mobile
release defaults and real-device verification are tracked separately.

```powershell
wang build-lib . --target android -o build/android/game.wanglib
wang build-lib . --target ios     -o build/ios/game.wanglib
```

The default `wanglib/2` mobile archive carries both the hybrid scalar image and
an embedded checked VM archive. The path-based `wang_host_run` /
`wang_host_run_watch` ABI validates the outer container and executes the
embedded VM payload, so complete applications such as `Tour.wang` do not need
to wait for every language construct to receive native WBC lowering. A `wanglib/2`
image without that payload remains a scalar export image and is rejected by the
run ABI with an actionable error. Explicit `--format 1` archives remain supported
for the same source-archive host path.

## Archive contract

`wanglib/1` headers carry a `target` field:

| target | consumer |
| --- | --- |
| `server` | server processes and `wang run` |
| `android` | Android host embedding the Wang VM |
| `ios` | iOS host embedding the Wang VM |

Old archives without `target` deserialize as `server`. Unknown targets are
rejected by `wang build-lib`. The target-aware reader `open_bytes_for` checks the header
before compiling source; on Android and iOS the platform also constrains the
generic reader. The desktop `wang_host_run[_watch]` entry accepts server
archives. The desktop CLI can still read known targets for development;
`app` is an internal VM bundle mode. Mobile packages reject DLL bindings,
`Ptr.*` and process exit. These checks are not a sandbox or a signature.
The watcher reports queued candidates, not successful migration, and joins
before returning to the host. The shared `ArchiveTarget` and `ArchiveConsumer` policy keeps the ABI-2 wire
and pack manifest values unchanged. Desktop Embed intentionally uses the same
general reader as desktop CLI inspection; the desktop native plugin is stricter
and accepts only `server`. Physical Android and iOS requirements apply before
an explicit Rust caller's requested target. Native compiler triples are not
archive deployments. This policy has focused Windows evidence; the other host
roles were tested as policy cases, not on their devices.

The archive is source plus metadata. It is not native machine code and does not
require JIT permissions. The host loads it with the same VM used by the
interpreter; replacement unloads the old module functions and installs the new
ones. `hot var` values survive when their types match.

## Host integration

The checked-in Android Kotlin/JNI and iOS Swift source under [mobile](../mobile/README.md)
calls the path-based `wang-host` ABI 1 (`wang_host_run` / `wang_host_run_watch`).
It is not the handle-based [Wang Embed](embedding.md) ABI and does not expose
arbitrary function calls. The mobile app owns the worker thread, packaging and
lifecycle. No built device host or SDK consumer is established by this source.

When mobile tests begin, separately record the exact SDK and device, linked
host library and ABI, bundled input, call result, rejection behavior and
shutdown. Archive target validation on Windows is a different result.

## Distribution profiles

- For iOS App Store release, bundle feature-changing Wang code with the reviewed
  app and keep development reload out of the default release. Interpreted source
  and lack of private API access are not exemptions from
  [App Review Guideline 2.5.2](https://developer.apple.com/app-store/review/guidelines/#software-requirements).
- Google Play restricts native executable downloads. Its conditional interpreter
  treatment does not certify Wang or any application: review the actual indirect
  Android API bridge and allowed code/content against
  [Device and Network Abuse](https://support.google.com/googleplay/android-developer/answer/16559646).
- A signature or hash is an integrity check, not store approval. A content-only
  update should be verified not to introduce behavior via script or executable
  configuration. Keep archive validation, device runtime and distribution review
  as separate evidence. Only the first has focused Windows evidence here.

## Boundaries

- `wang build-lib --target android|ios` tags and validates the archive; the JNI
  and Objective-C host bridges are application code and are not generated yet.
- BlackEngine's existing Android and iOS player builds have **not** migrated
  to this VM host and do not run with the current toolchain. Migrate the
  consumer to a supported source archive/Embed or native boundary; do not
  use a retired exporter as a prerequisite. See the [dependency inventory](aot.md#consumers).
- The offline Wang Playground APK runs bundled WebAssembly in a WebView.
  It does not exercise the mobile VM host.
