# Contributing to Sen Desktop

Thank you for your interest in contributing to Sen Desktop! Sen Desktop
is MIT-licensed open source. Contributions from the community are
welcome: bug reports, fixes, documentation, tests, and new ideas.

## Code of Conduct

This project follows the [Code of Conduct](CODE_OF_CONDUCT.md). By
participating, you agree to follow it.

## How to contribute

1. **Fork** this repository and clone your fork.
2. **Find something to work on.** Issues labelled
   [`good first issue`](https://github.com/7enlabs/sen-desktop/labels/good%20first%20issue)
   are a good place to start. If you want to work on something bigger,
   open an issue first to discuss it.
3. **Create a branch** from the latest `main` in your fork.
4. **Make your change.** Keep the diff minimal and focused on one thing.
5. **Add or update tests** for behaviour changes. A bug fix must include
   a test that fails before the fix and passes after it.
6. **Sign off your commits** (Developer Certificate of Origin). Use
   `git commit -s` so each commit carries a `Signed-off-by` line. There
   is no CLA to sign.
7. **Push and open a pull request** against `main`. Write the PR in
   English (title, description, comments, commits).

## Pull request process

- Work on a branch; never push straight to a shared branch and never
  self-merge. Changes go through a pull request and a review.
- The reviewer verifies the change independently; the author never
  verifies their own work.
- Every PR description lists its claims per file path, so the reviewer
  can cross-check with `git diff --stat`.
- English only on GitHub: code comments, commit messages, PR
  descriptions, and docs in this repo are written in English.

## Tests

Core logic lives in `packages/core/src` and its tests in
`packages/core/tests/logic.test.ts`. Run them with:

```sh
node --test packages/core/tests/logic.test.ts
```

Add a test case for every new pure-logic rule, and keep the stub parts
out of the test scope until they are filled in.

## Rules that bind this project

- Pi SDK versions follow the latest upstream release (currently 1.5.0; Sen tracks newest Pi, same rule as the CLI line). Do not re-pin to an old version without a new decision.
- No credentials, keys, or tokens in code, docs, or messages.
- No paid-tier fallback: if no verified free path exists, stop and report.
- No fake content: stubs stay marked STUB, unmet conditions stay listed in
  `build-notes.md`, and test results are only reported when actually run.
- The `@sen/*` package scope is a proposal pending confirmation; do not
  publish under it until confirmation exists.
- Names (window title, productName, identifier) are temporary pre-release
  names until the name decision.

## Clean-room rule

Sen Desktop is built clean-room. Never copy code, prompts, or tool
descriptions from other agent tools — even from memory of leaked
sources. Only public binaries, SDK types, official docs, and
changelogs may be used as references.

## Reporting security issues

See [SECURITY.md](SECURITY.md).
Do **not** open public issues for vulnerabilities.

## Questions

If you are unsure about something, open an issue and ask. Maintainers
answer in English on GitHub.
