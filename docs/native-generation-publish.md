# Publish a new native generation directory

On Windows x64 MSVC, use a plain local package and the default native self-linker. For Console/server or GUI/App output, choose a new direct child for each revision:

```powershell
# Default Console/server:
wang build-bin . --publish-new --no-plugins -o release-v1

# GUI/App, after changing the source, publish each revision to a new leaf:
wang build-bin . --mode app --publish-new --no-plugins -o app-v1
wang build-bin . --mode app --publish-new --no-plugins -o app-v2
```

The output is a new single directory name under that explicit package, not an absolute target, existing directory, or nested path. The opt-in uses the local package fence, refuses lifecycle hooks and foreign roots, and never uses a package fetch or a native object cache. It builds into a verified private sibling and commits exactly the native PE, the COFF object, and `wang.pack.json` in one same-volume directory rename. The rename cannot replace an existing destination. Prior generations are not opened for writing; there is no activation step. To roll back a new GUI/App deployment, choose the previous generation's existing executable rather than publishing over it. The App path requires a package directory, verifies the staged AMD64 PE32+ GUI subsystem before the rename, and records `mode: app` and `target: bin-aot`. It does not produce an App archive (WBC or legacy source), bundle a window framework, or implement live code replacement. The ordinary build and incremental/session behavior are unchanged.

Each ordinary generation's `wang.pack.json` records lowercase SHA-256 digests for the complete PE and COFF files at `retention.image.sha256` and `retention.object.sha256`. To check a copied generation, hash each named file and compare it with a trusted copy of the report; this detects a mix-up even when file sizes agree. The digests do not sign the report, identify a trusted publisher, or authorize launching the files.

For a reported failure, use the typed error to distinguish an occupied name from a failed preparation or directory commit. The tool only attempts to remove expected files in its original identified stage, and reports leftovers rather than recursing into an unexpected directory. Use a caller-owned local tree; concurrent external changes to the tree, process termination, filesystem failure/recovery, activation, and cross-volume upgrades are outside this protocol. This is publication of a complete new directory, not an atomic replacement of a live release or a claim of disk crash durability.
