# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project
uses [Semantic Versioning](https://semver.org/) starting at v0.1.0.

## [0.1.0] - 2026-11-22

First public release. GitHub Release `v0.1.0` ships 4 assets:

- `Sen.Desktop_0.1.0_amd64.AppImage` (83,945,976 B)
- `Sen.Desktop_0.1.0_amd64.deb` (5,261,618 B)
- `Sen.Desktop_0.1.0_x64-setup.exe` (3,418,252 B)
- `Sen.Desktop_0.1.0_x64_en-US.msi` (4,915,200 B)

### Added

- Tauri 2 desktop app: 1200x800 shell, live session over the zen CLI
  stream-json bridge, real @tauri-apps/api invoke bridge, Rust command handlers.
- Desktop chat + Telegram bridge + file memory (P0-1).
- Model router: BYOK + free/local routes, no paid route (P0-3).
- 3-tier tool approval gate + append-only activity log, default-deny (P0-2);
  tool execution not wired (`TOOL_EXECUTION_NOT_WIRED`).
- Morning brief + proactive inbox (P0-4).
- MCP client + SKILL.md registry (P0-5).
- Session end command, refuse tool calls on terminal sessions.
- Multiplatform release workflow (Linux + Windows), Vite bundler, pnpm workspace.

### Known issues (fixed on main after the tag)

- v0.1.0 failed to start with "Command plugin:event|listen not allowed by ACL"
  (no `capabilities/` directory); fixed in #123 (2026-11-23).
- Session calls failed with missing required key `sessionId` (frontend sent
  snake_case); fixed in #124 (2026-11-24).
- Security fixes #137 landed after the tag via #138 and #140 (2026-12-11).

## [Unreleased]

### Fixed

- Add default capability for core event listen/unlisten (#123)
- Fix Sen sessionId wire keys to camelCase for Tauri v2 commands (#124)
- Security: close CodeQL alerts with linear parsers and tag scan (#138, closes #137)
- Security: drop session id from delete_cli_session errors (#140)

### Changed

- Dependabot: bump typescript 7.0.2, @tauri-apps/api 2.13.0, @types/node 26.6.12,
  vite 8.4.2, tauri 2.13.0, uuid 1.29.3, cookie 0.18.3.
- Docs: contribution policy community-facing (#127); approvals.yml observe mode (#125).

### Known gaps

- Tool execution not wired (gate decides permission, backend returns
  `TOOL_EXECUTION_NOT_WIRED`).
- v0.1.1 not cut yet; release v0.1.0 assets predate #123/#124.
- Name unification: pending the 10/11 decision; names stay temporary.
- AppImage GLIBC/version compatibility on Ubuntu 24.04 not yet tested with log.
