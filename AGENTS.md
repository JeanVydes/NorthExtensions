# NorthExtensions engineering instructions

Use English for source, comments, diagnostics, guides, commits and PRs. Keep this workspace independent; North, Norte SDK and RAEP never depend on it. Extensions consume only ordinary public APIs, without privileged identities, private imports, special protocol routes or ambient authority. Do not edit frozen Norte Code or the frozen North evidence PRs #43 and #45.

Separate application decisions from lifecycle. Extension behavior chooses inference inputs, continuation and tools. North preserves admission, receipts, cancellation, observation and settlement; Norte SDK owns native model types and continuity; RAEP owns wire dispatch. Use capability-specific typed interfaces with current grants checked at use. No universal context, invocation trait, registry, additional supervisor, loader, workflows, global event bus, or policy engine. Do not create a crate for a concept without an actual dependency boundary.

Use Rust 1.94 MSRV, validated newtypes and typed errors. No unsafe Rust, unbounded inputs, unchecked access, arbitrary task detachment or held locks over external awaits. No dynamic JSON in the domain; only the existing wire/SDK adapter may serialize representations required by upstream. Pin reviewed Git revisions and exact registry versions where provenance matters. Review lockfile changes and all build/dev/feature/kind edges. Keep the baseline strict lints, source bounds and cargo-deny checks. Never add a relaxed feature set or local patch to hide a failure.

Use small PRs reviewed by an independent engineer. Verify checks from exact commits before integration. Compare the configured human Git identity and selected GitHub account; do not add generated Co-authored-by trailers or fabricate authors. Do not release, stabilize the API or enable the extension by default. Never put tokens, provider payloads with private data, or local secrets files into source, diagnostics, artifacts, or CI.

## Provider neutrality is mandatory

Every extension must run against compatible host-selected bindings without
source changes. No concrete provider, wire, deployment, endpoint, credential
resolution, retry policy, client construction, provider catalog or direct SDK
inference in production extension code, dependencies or features. Use the
public scoped inference grant from North, not an SDK client. Keep settings,
deployment fingerprints and credential authority in trusted composition.
API-key references follow PROVIDERNAME_API_KEY without provider allowlists
or legacy aliases. Other authentication schemes retain native SDK contracts.

Keep concrete demonstrations in separate integration workspaces, outside
the production graph. Run scripts/verify.sh and independently review every
authority edge, including new build dependencies, macros and feature changes.
Do not relax the dependency gate to accommodate a fixture.

## Human review and implementation ownership

The repository owner must personally review and approve the exact candidate
before any merge. A new commit requires renewed human review. Independent
agent review and passing CI are required evidence, not substitutes for owner
approval. Record the reviewed revision and the owner's actual decision; never
infer approval from silence, previous automation or a green build.

## Reuse existing implementations

Before adding or changing a contract, mechanism, or adapter, inspect existing
implementations in Norte SDK (native types, tools, and adapters), RAEP
(identities, lifecycle, protocol, and recovery), ICR (provider knowledge),
North (supervision, authority, and storage), NorthExtensions (composable
behavior), and frozen Norte Code #39 at `5d6fb79a` (algorithms, security
invariants, tests, and known limitations).

In the PR, cite each applicable source by path or symbol and exact revision
or released version. Record whether you reused, adapted, or rejected it and
why. Briefly explain which sources do not apply. Reuse implementations by
dependency when their semantics fit; fix missing guarantees at the owning
boundary. Never modify a frozen reference.

Keep a single source of truth. Share a single
backend implementation per security role, not one per tool. Keep distinct
grants, scopes and revocation checks at each effect. Production extensions
must not contain demo behavior, sample tools, example settings or fixture
credentials; keep demonstrations in isolated integration fixtures.
