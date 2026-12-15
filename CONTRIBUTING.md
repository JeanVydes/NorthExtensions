# Contributing

Keep changes reviewable and trace each North dependency change to a limitation observed in a real consumer. Review Git pins, lockfiles, exact CI, attribution, and the capability boundary independently. New code must pass the workspace's formatting, MSRV compilation, strict Clippy, tests, Rustdoc, dependency/license/advisory and source-size gates. Preserve useful negative cases for binding, revocation, cancellation and no duplicate effects.

The development and verification entry point is `sh scripts/verify.sh` once the first workspace revision is present. Before the first hosted build, the CI operator must provide a repository-scoped read credential for the private pinned North source. This credential is not the model-provider credential. CI must fail visibly when a required dependency cannot be fetched; never substitute a vendor snapshot or make North public.

Keep real-model verification explicit and opt-in. Use only the permitted provider, a synthetic prompt, an isolated host, a finite request budget and one short timeout. Record the exact source revisions and resulting lifecycle, not bearer tokens, headers, raw model context or private inputs. An interrupted request is not evidence it was never sent.
