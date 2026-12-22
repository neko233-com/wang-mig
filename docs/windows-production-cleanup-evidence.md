# Windows production compile cleanup evidence

The existing approved Windows owner still owns admission, compilation, and
cleanup. This read-only module compares its production compile evidence in
memory. It never starts or removes anything. It is not a grant, runner, or new
way to discover an owner.

In the already trusted owner session, pass the original raw setup and terminal
JSON bytes, the historical linked-artifact producer receipt, the owner
observation below, and their independently pinned uppercase nonzero SHA-256 values to ConvertTo-WangProductionCleanupEvidence (in
scripts/lib/windows-production-cleanup-evidence.psm1). Pin them from the actual
issuer, not by rehashing otherwise untrusted inputs. The JSON field names and
identities are case-sensitive; all three receipts must be strict UTF-8 without a
BOM. For example, inside that already admitted owner:

    ConvertTo-WangProductionCleanupEvidence -SetupBytes $setupBytes -SetupSha256 $setupSha256 -TerminalBytes $terminalBytes -TerminalSha256 $terminalSha256 -OwnerBytes $ownerBytes -OwnerSha256 $ownerSha256 -HistoricalArtifactBytes $artifactBytes -HistoricalArtifactSha256 $artifactSha256

READY_FOR_OWNER means the receipts agree. HOLD includes a fixed phase name
and prints no raw paths, process details, or logs. Neither is deletion approval.
The pinned historical receipt fixes each original path, full held identity,
size and digest. Stock is exactly the warm debug/wang.exe; each integration
role must match its independently approved path inside the known wang-cli build
subtree and embed that same stock path. Distinct directory and executable
fingerprints are allowed. Unknown layouts HOLD instead of guessing.

The fixed v1 scope is a detached Windows production metadata bank: a successful
stock CLI cargo check, exact retired Jobs (including only an independently
qualified CLI VCTIP tail, if present), and all three previous linked images held
unchanged. A failed or partial bank
falls outside this comparator; use the original owner procedure. The aggregate does not prove argv or chronology; the module does not load child
receipts. These remain the owner's responsibility.

## Owner observation v1

Mint the observation only in the same trusted custody flow as the final check.
It is not a user-input format. Supply these exact fields:

- schema: wang-windows-production-cleanup-observation/1; source, tree and
  official: the actual detached source, source tree, and unchanged original
  clean official commit. setup_sha256 and terminal_sha256 bind the two raw
  receipt files. historical_artifacts_sha256 binds the independently approved
  producer receipt that already established the linked roles. The terminal
  receipt holds phase-specific job and role digest pins.
- worktree_parent, receipt_parent, bank and warm_target: independently held
  canonical ordinary DOS paths. The first two parents and warm target must be
  disjoint; worktree and bank are exact direct children of their respective
  parents. ntfs_volume: the fixed drive's uppercase eight-hex volume serial.
- directory_ids: worktree, bank, tmp, empty_hooks, cli_receipts:
  original full uppercase 32-hex NTFS IDs, re-read under the owner. Directory
  and protected-file IDs use the respective existing owner formats; do not
  truncate or translate the directory IDs.
- absent_pids: the exact retired Cargo roots plus the qualified auxiliary, if
  present. terminal_roles: cli has job_sha, receipt_sha and terminal_class
  (natural, or qualified_owned_vctip_only for CLI).
  protected_images: stock, refactor_rename and internal_package_workspace
  each have the independently re-held sha, id and bytes from the previous
  linked images.
- boundary: true only for facts the current owner independently checked:
  same_fixed_ntfs_volume, ordinary_ancestors, exclusive_producer_lease_held,
  warm_lock_idle_held, physical_main_and_tracking_clean_exact,
  detached_stage_clean_including_ignored, registered_worktree_exact,
  tmp_and_hooks_empty, retirement_slot_absent and protected_images_read_held.

Immediately before any removal, the existing owner must re-prove live lease,
physical identity, clean detached registration and emptiness, and keep the
protection in force. Only that owner may use its established non-force worktree
retirement and by-ID empty-directory path. Leave the terminal/setup and role
receipts, linked images and warm metadata intact. Do not prune or sweep. On any
unknown, missing, occupied, changed or unheld target, keep it and record the
blocker instead of broadening scope.
