`wang_host_run[_watch]` owns a source `LibPackage` plus whole-module reload semantics. The hybrid registry can decode scalar library images and call explicit exports, but it does not yet provide the full `main`/StdHost execution path required by the C run ABI.

The immediate boundary is therefore explicit rejection with a rebuild command, not a fake source fallback or an unverified entry execution path.

The typed-cold JSON executor historically used the same first eight bytes (`WANGLIB\x02`) as the final binary hybrid container. Its canonical body starts with `{`; binary hybrid bytes start with the little-endian WyABI version. This change only uses that distinction to preserve the existing typed-cold route while producing the new error for binary images. A separate internal magic cleanup remains a later wire-format task.
