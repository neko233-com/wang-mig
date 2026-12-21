## Why

The default `wanglib/2` mobile archive could not run through `wang_host_run`: complete applications use constructs that do not yet have scalar WBC lowering, and the path host only decoded `wanglib/1` source archives. iOS and Android emulator smoke therefore required an explicit format switch.

## What Changes

- Add an optional integrity-protected VM archive section to `wanglib/2`.
- The CLI embeds the checked target-matching VM archive when producing runnable packages.
- `wanglib` consumers transparently admit the embedded archive through the existing VM/native target policy; archive watch and C ABI paths therefore reuse the current install/reload implementation.
- Scalar-only `wanglib/2` images without a VM payload remain explicit export images and are rejected by the run ABI.
- Verify Tour on the iPhone 17 Pro simulator and an Android arm64 API 35 emulator, including an Android APK/JNI package.

## Impact

`wang-core` container/wanglib dispatch, `wang-cli` packaging/run path, mobile documentation and focused tests. No C ABI signature change.

The embedded payload is currently a checked VM source archive, so this is an execution-completeness bridge rather than the final minimized bytecode/native distribution format.
