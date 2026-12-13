# WorkStash

A local-first Linux desktop workspace for notes, reusable prompt templates, AI skills, n8n workflows, CSV tables, Joplin exports, and project files. Built with Rust, `eframe`/`egui`, SQLite (WAL + FTS5), and desktop Secret Service (`oo7`).

| Light theme | Dark theme |
| :---: | :---: |
| ![WorkStash light theme](docs/screenshots/light.png) | ![WorkStash dark theme](docs/screenshots/dark.png) |

## Install & Update

Download `WorkStash-x86_64.AppImage` and `SHA256SUMS` from the [latest GitHub Release](https://github.com/skyarse/WorkStash/releases/latest):

```bash
sha256sum --check --ignore-missing SHA256SUMS
chmod +x WorkStash-x86_64.AppImage
./WorkStash-x86_64.AppImage
```

For desktop menu integration and automatic delta updates via `.zsync`, open the AppImage with **Gear Lever** (or any AppImageUpdate-compatible manager).

## Features

- **Workspace & navigation:** Organize materials into sections, **Favorites**, and unified editable `#tags` across all entry types. Press **`Ctrl+K`** for global quick jump (`Enter` to open, `Shift+Enter` to copy text) or **`Ctrl+F`** to search the catalog using SQLite FTS5 (`unicode61` + `trigram`, supporting Cyrillic and punctuation substrings).
- **Notes & prompt templates:** Inline Markdown editor with debounced draft recovery (`450 ms`), formatted/plain-text reader toggle, and automatic `{{variable}}` detection in prompts with a **Fill & copy** dialog and live preview.
- **AI skills:** Import skill folders containing `SKILL.md` (validated against symlinks and size/file-count limits), inspect parsed YAML frontmatter (`name`, `description`) and nested files in-app, and export skills back to any project directory with collision checks.
- **n8n workflows & data tables:** Connect over HTTPS with API keys stored in the desktop keyring, import offline JSON snapshots, index workflow credentials bidirectionally with **Access cards**, view change summaries and rollback previous revisions, and refresh a single entry or all entries from a server.
- **Joplin (`.jex`) & CSV/table viewer:** Native Rust `.jex` import preserving notebook hierarchy, tags, attachments, timestamps, and clickable in-app note links (`← Back` history). HTML notes open as private offline previews (`0700`/`0600`) with strict CSP. Built-in table viewer handles n8n snapshots and UTF-8 / Windows-1251 CSVs with row filtering and click-to-copy cells.
- **Secrets & privacy:** Passwords, tokens, and n8n API keys live in the desktop Secret Service (`oo7`), stay wrapped in `zeroize` memory, and copy on Wayland with `x-kde-passwordManagerHint=secret` and automatic 30-second clipboard clearing.
- **Hot backups & export:** Create a consistent `.tar.gz` library backup via SQLite `VACUUM INTO` without closing the app (desktop keyring secrets are not included in backups), or export individual entries (`.md`, `.json`, `.csv`).
- **Themes & languages:** Supports **System**, **Light**, and **Dark** themes and **System**, **English**, and **Russian** interface languages without restarting.

## Storage

WorkStash stores its SQLite catalog (`catalog.sqlite3`) and imported files inside a private `WorkStash.library` (`0700`) folder in the directory you choose. Workflow JSON and data table snapshots preserve their original contents — treat the library folder as private. Manually entered secrets and saved n8n API keys are stored separately in your desktop keyring, which should be backed up independently.

## License

GNU General Public License v3.0 only (`GPL-3.0-only`). See [LICENSE](LICENSE).
