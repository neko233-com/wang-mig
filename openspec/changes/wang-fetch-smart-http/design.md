## Context

The existing Git cache models a live Git checkout. A downloaded tree cannot safely masquerade as one. The language already supports ordinary path dependencies. A native client can work without a globally installed CLI.

## Goals / Non-Goals

Support public, pinned read-only Smart HTTP using a single shallow fetch. Do not implement arbitrary Git commands, authentication or push. Never execute anything from the response.

## Decisions

Resolve a selected ref, require the expected commit, and use a separately selected mirror only with the same pin. Refuse embedded credentials and redirects. Decode binary pkt-lines, PACK objects and delta references within explicit bounds. Match the selected commit and tree object identities before materializing. Use a fresh directory, not a mutable Git cache. The production view selects source and manifests and excludes tests, links, submodules and unrelated assets. The client is itself optional. Existing Git consumers remain valid.

## Risks / Trade-offs

A server may send blobs outside the package in a shallow snapshot. Keep transport, decompression, materialization and retained package contents distinct. A dedicated clean release tree avoids carrying unrelated history into the source archive. A hash pin is not publisher authentication.

## Native command and trust boundary

The entry is `tools/wang-fetch/src/main.wang`. `scripts/wang-fetch.ps1` builds one native executable or copies a binary with a separately supplied digest. The executable needs no checkout, compiler or PowerShell at runtime. The build selects `-WangExe`, `WANG_EXE` or the checkout Release, with no PATH lookup. The compiler embeds the standard library used by `import zlib;`. Its digest identifies that implementation in the single host-specific slot. The cache key also covers package inputs, script and build settings. Reuse requires a matching output digest.

The standard `wang get` command continues to invoke the manifest resolver. Its named Git cache expects a Git checkout and has no selectable downloader hook. WangFetch leaves that cache and `wang.lock` alone. Programs consume the projected package through an explicit path dependency. The local lock format is `wang-fetch/1`.

## Scheduling and verification

1. Validate a lock of 1–64 rows and at most 256 KiB before dispatch. An exact request includes URL, ref, commit, subdirectory and optional mirror. Deduplicate equivalent rows into numbered slots, retaining input order. The default is two workers with a range of one to four.
2. For a fresh destination, schedule one read-only shallow Git Smart HTTP v0 fetch per unique slot. The selected mirror is the sole endpoint and cannot downgrade HTTPS to HTTP. Validate the response media type and reject redirects. Process native transport initialization before starting workers and close it after all workers join.
3. Limit discovery to 1 MiB and the upload-pack response to 32 MiB. PACK decoding bounds the object count at 65,536, each object at 16 MiB, total decoder budget at 96 MiB and delta depth at 64. A prefix decoder verifies a single complete zlib stream without consuming the following object.
4. Project an accepted standalone manifest with a production `src/` entry, its reachable local imports, and root LICENSE or NOTICE files with no suffix, `.md` or `.txt`. Enforce 64 KiB for the manifest and 4 MiB per module within 32 MiB and 2,048 modules. Reject external dependencies, inline tests and development-only imports. Other repository blobs may have crossed the network.
5. Each worker writes only its staging slot. Publish the full directory by a single rename after all workers succeed. A failed cleanup reports `cleanupRequired`. Reuse and offline verification recheck index identity, inventory, file sizes, digests, object IDs, and the production import graph. These checks establish local consistency. Authenticate publishers and obtain pins separately.

On Windows the client calls WinHTTP. On macOS and Linux it uses system libcurl with a bounded memory stream. `verify` and matching local reuse skip network initialization. See [verification.md](verification.md) for tested hosts and remaining checks.

## Local read limits

`Requests.ReadDocument` reads the input lock and existing index with `fs.read_byte_buf_limited` before UTF-8 decoding. It accepts 2 through 262,144 bytes. `Verify.FileHex` calls `Sys.FsReadHexLimited` for files up to 1 MiB, including empty notices. Larger receipts, notices and sources use `Sys.FsReadBytes` after checking declared sizes and roles. The verifier rechecks size and type after the read. These larger reads require a stable private directory because path checks cannot bound a concurrent file replacement.
