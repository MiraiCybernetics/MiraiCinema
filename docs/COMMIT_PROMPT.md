# Commit Prompt

This document defines the commit style and handoff checklist for MiraiCinema. Use it when a developer or coding agent prepares changes for this repository.

## Local Git Identity

Codex-assisted commits in this repository must include `codex` in the local Git user name.

```powershell
git config --local user.name "AlexEisie codex"
git config --local user.email "1987460907@qq.com"
```

Human developers may use their own name, but should keep the same marker when committing Codex-assisted work:

```powershell
git config --local user.name "<Your Name> codex"
git config --local user.email "<your-email>"
```

Check the active repository identity before committing:

```powershell
git config --local --get user.name
git config --local --get user.email
```

## Commit Subject

Use this format:

```text
<Tag>: <short imperative summary>
```

Allowed tags:

- `Add:` new feature, file, capability, or workflow.
- `Fix:` bug fix, broken behavior, incorrect docs, failing build, or regression.
- `Del:` deletion of obsolete files, dead code, or removed behavior.
- `Update:` small behavior or content change that is not a bug fix.
- `Refactor:` internal code restructuring without intended behavior changes.
- `Docs:` documentation-only change.
- `Test:` test-only change.
- `Build:` build, packaging, dependency, or toolchain change.
- `Chore:` repository maintenance without app behavior changes.

Examples:

```text
Add: Wire playback through rclone stream
Fix: Preserve metadata during desktop scan
Docs: Document Codex commit workflow
Build: Move Rust target cache to D drive
```

Keep the subject under 72 characters when practical. Do not end it with a period.

## Commit Body

Use a body when the change is not obvious from the subject. Keep it factual and concise.

```text
Why:
- State the user-facing problem or maintenance need.

Changed:
- List the concrete files or behavior changed.

Verified:
- List commands or manual checks that passed.

Notes:
- Mention limitations, skipped checks, or follow-up work.
```

## Required Workflow

Before editing:

1. Read `AGENTS.md`.
2. Check `git status --short --branch --ignored`.
3. Avoid modifying unrelated dirty files.
4. Prefer focused changes that directly trace to the request.

Before committing:

1. Review `git diff --stat`.
2. Run `git diff --check`.
3. Run checks appropriate for touched files.
4. Confirm ignored runtime artifacts are not staged.
5. Commit every completed change set.

## Project Checks

Use debug builds by default. Build release only when explicitly requested.

Recommended checks for app or bridge changes:

```powershell
powershell -ExecutionPolicy Bypass -File .\scripts\build-rclone-bridge.ps1
cargo check --manifest-path .\src-tauri\Cargo.toml
node --check .\src\main.js
cargo tauri build --debug --no-bundle
git diff --check
```

For documentation-only changes, at minimum run:

```powershell
git diff --check
```

## Do Not Commit

These paths are local runtime or build artifacts and should stay ignored:

```text
.env
data/
dist/
mpv-dev-*/
native/rclone-bridge/build/
src-tauri/gen/
```

## Handoff Prompt

Use this prompt when asking another developer or agent to continue work:

```text
Read AGENTS.md and docs/COMMIT_PROMPT.md first.

Continue MiraiCinema from the current git state. Keep changes surgical, use debug builds unless release is explicitly requested, and commit every completed change set.

Commit requirements:
- Configure this repository's local Git user name to include "codex" for Codex-assisted commits.
- Use commit subjects in the form "<Tag>: <short imperative summary>".
- Use Add/Fix/Del/Update/Refactor/Docs/Test/Build/Chore as tags.
- Do not stage ignored runtime artifacts or unrelated local changes.

Verification:
- Run checks appropriate for touched files.
- For Tauri/Rust/Go/frontend changes, prefer:
  powershell -ExecutionPolicy Bypass -File .\scripts\build-rclone-bridge.ps1
  cargo check --manifest-path .\src-tauri\Cargo.toml
  node --check .\src\main.js
  cargo tauri build --debug --no-bundle
  git diff --check

Report the commit hash, checks run, and any limitations.
```
