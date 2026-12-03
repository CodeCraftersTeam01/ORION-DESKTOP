# Orion Desktop

Lightweight, cross-platform native desktop client for **Orion AI** built with **Rust + Tauri v2**.

## Architecture

- **100% Rust Backend (`src-tauri/src/`)**:
  - `rpc_engine.rs` — Direct headless JSON-RPC pipe (`stdin`/`stdout`) to Orion Engine (no Node/Express HTTP server, no terminal window popup).
  - `sessions.rs` — Native JSONL & `~/.orion/sessions.json` store with `(mtime, size)` cache, lazy loading, and real-time `notify` file watcher.
  - `workspace.rs` — Workspace file explorer, File Viewer + `skill://` URI resolver, Git status/diff/commit, and streaming shell terminal.
  - `config_store.rs` — Native `~/.orion/` store for providers, models, skills, MCP servers, combos, cron, and jobs.
- **Tauri v2 Cross-Platform Frontend (`src/`)**:
  - Chat-first desktop UI, unified left-rail Settings hub, interactive Subagents panel, Side Question (`/btw`), mid-turn steering & queue, and 60–120fps optimized Max cosmic pixel wave.

## Development

```bash
npm install
npm run tauri -- dev
```

## Production Build

```bash
npm run tauri -- build
```

## Automated Cross-Platform Releases

Push a version tag (e.g. `git tag v1.0.0 && git push origin v1.0.0`) or trigger **Release — Cross-Platform Build** manually in GitHub Actions to build installers for:
- **macOS** (Apple Silicon `aarch64` & Intel `x86_64` `.dmg` / `.app`)
- **Windows** (`x64` `.msi` & `.exe` NSIS)
- **Linux** (`x86_64` `.AppImage` & `.deb`)
