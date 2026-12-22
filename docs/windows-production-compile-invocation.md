# Windows production compile invocation template

The advisory planner suggests affected targets. This module prepares a separate,
fixed JSON request for the existing owner; it does not grant admission or invoke
that owner. Feed independently approved pins to
New-WangProductionCompileInvocation in
scripts/lib/windows-production-compile-invocation.psm1:

- Candidate, Tree, Base, BaseTree: exact lowercase Git IDs for the new source
  and its approved clean physical baseline.
- Scope: CLI. No inference from changed paths.
- RawDeltaSha256: exact reviewed raw delta record for that source and baseline.
- OwnerBindingSha256: the independently approved owner manifest, with explicit
  machine, clean physical checkout and tracking, held detached source, target
  root/volume and lock/producer-lease identities, toolchain and fixed profile.
- JobLiteralSha256, TailPolicySha256 and CaptureLiteralSha256: the approved exact
  components of the pre-exec Job owner, the known auxiliary retirement policy
  and the bounded dual-stream capture. These are independent content pins,
  not module paths or values auto-derived from arbitrary code.

Every SHA-256 input is uppercase and nonzero. The result contains JSON bytes
(no BOM or appended newline) and their SHA-256. Keep those bytes separate from
every code file and pass the digest independently: do not embed them inside a
PowerShell script, evaluate them, use them as stdin, or interpolate their
contents into a command. A dedicated reviewed owner may read and re-pin the
request as data. REVIEWED_OWNER_REQUIRED expressly remains a non-admission.

## Fixed owner mapping

The only permitted ordinal role sequence is CLI:

- cli: cargo check -p wang-cli --bin wang --locked --offline -j1 --message-format=json

The later owner must re-prove the held machine, source, warm target, exclusive
producer lease, original startup and role guards, exact tool role and bounded
suspended-before-execution enrollment before resuming. Any unknown, blocked or
failed condition stops that request. Exact retirement of evidence-owned scratch
remains a separate owner operation; no cache sweep, tests, product execution,
link, tool install, network, or ref changes belong to this request.

The earlier successful production bank has pinned native inputs and observed
role receipts, but no separately authenticated complete standalone owner
body. This template deliberately contains no shell launcher or fallback, and
cannot substitute for reviewing and admitting the complete owner. It removes
quoting and per-run command generation from the handoff; it does not automate
build execution until that separately vetted integration exists.
