# WorkStash

A local-first Linux desktop workspace for notes, reusable prompt templates, AI skills, n8n workflows, CSV tables, Joplin exports, and project files. Built with Rust, `eframe`/`egui`, SQLite (WAL + FTS5), and desktop Secret Service (`oo7`).

| Light theme | Dark theme |
| :---: | :---: |
| ![WorkStash light theme](docs/screenshots/light.png) | ![WorkStash dark theme](docs/screenshots/dark.png) |

## Install & Update

### Flatpak (Skyarse Apps)

Recommended for automatic updates in Discover. Open [WorkStash.flatpakref](https://skyarse.github.io/flatpak-repo/WorkStash.flatpakref) (or add the [Skyarse Apps](https://skyarse.github.io/flatpak-repo/) repository) in Discover, or install from the terminal:

```bash
flatpak remote-add --user --if-not-exists flathub https://dl.flathub.org/repo/flathub.flatpakrepo
flatpak remote-add --user --if-not-exists skyarse https://skyarse.github.io/flatpak-repo/Skyarse.flatpakrepo
flatpak install --user skyarse io.github.skyarse.WorkStash//stable
```

Alternatively, download the standalone `WorkStash-<version>-x86_64.flatpak` bundle and `SHA256SUMS` from the [latest GitHub Release](https://github.com/skyarse/WorkStash/releases/latest):

```bash
sha256sum --check --ignore-missing SHA256SUMS
flatpak install --user WorkStash-<version>-x86_64.flatpak
flatpak run io.github.skyarse.WorkStash
```

### AppImage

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
- **Secrets & privacy:** System passwords, tokens, and saved n8n API keys live in the desktop Secret Service (`oo7`), stay wrapped in `zeroize` memory, and copy on Wayland with `x-kde-passwordManagerHint=secret` and automatic 30-second clipboard clearing.
- **Hot backups & export:** Create a consistent `.tar.gz` library backup via SQLite `VACUUM INTO` without closing the app (desktop keyring secrets are not included in backups), or export individual entries (`.md`, `.json`, `.csv`).
- **Themes & languages:** Supports **System**, **Light**, and **Dark** themes and **System**, **English**, and **Russian** interface languages without restarting.

## Workspace, Notes, Vault & Desktop Integration

### Data recovery fixes (unreleased)

**Before trying this build, close older WorkStash windows and keep a verified archive from your current version.** Opening a library upgrades its catalog to schema 11. To return to v0.3.1, restore the pre-upgrade archive into a separate directory with that version.

- Each library gets its own automatic backup history, even if another library used the same folder earlier that day. WorkStash keeps older archives outside the new cleanup schedule. You can still check them through **Settings → Verify a backup…**. Use **Manage libraries** to make an independent copy.
- **Save as a new entry** keeps the original attachments of an imported note after an editing conflict. If WorkStash cannot identify the original import, it keeps the draft open.
- Rolling back an n8n workflow or table skips a missing file. If the current JSON is damaged, WorkStash preserves the file separately. Use **Open folder** next to the damaged snapshot in the entry details to find it. A disk read error stops the rollback.
- Backup and restore checks validate the current and historical snapshots. WorkStash checks the catalog before upgrading it and rejects archives containing an unrelated SQLite database.

### Backup and data integrity improvements (v0.3.1)

**Before opening a library in v0.3.1, close older WorkStash windows and keep a verified backup.** Opening the library upgrades its catalog to schema 10. To go back to v0.3.0, use that version to restore the pre-upgrade archive in a separate directory. Keep a separate backup of your desktop keyring.

- WorkStash tests a manual backup before replacing an existing archive. Use **Settings → Verify a backup…** to check a trusted archive without changing your open library. The test needs free space for an extracted copy and checks whether the archive can be restored.
- If a library moves or disappears, reopen it before continuing. Automatic backups preserve the existing archives and retry after five minutes while the app is open and unlocked. Backup checks also require each imported skill to contain `SKILL.md`.
- Copies and restores made through this build can read the original system passwords on the same desktop. Saving a password or n8n key in a copy creates a separate keyring entry. Deleting a copied card or profile leaves the original secret intact. Earlier copies and folders duplicated outside WorkStash may still share writable secrets. Use **Manage libraries** to make a fresh copy.
- Each draft has one editor at a time. New notes and prompts share a draft. If another window changes an entry, use **Save as a new entry** to keep your edits separately. Closing a window preserves unrelated settings changed in other windows and waits for pending GitHub keyring operations.
- n8n refreshes ignore deleted entries. A successful download can replace a missing file without creating an unusable history entry. WorkStash validates the structure of a snapshot before restoring a revision.
- Reimporting a Joplin or Markdown export offers to restore missing notes. Code examples keep their literal links. Use double quotes around tags with spaces or separators, such as `"Home Lab"`. Imported card URLs are searchable, including cards from earlier versions.
- The CSV preview chooses one encoding for all rows. Use **UTF-8** or **Windows-1251** to override it. The preview reads up to 8 MiB of CSV and displays up to 10,000 rows, 1,024 columns and 250,000 cells. Larger files remain available for export.

### Project workspace

- Open **Projects** to create a project from a template or start blank. In **Materials**, search by title and check entries. A material can belong to multiple projects. Unchecking it removes that link only. Linked equipment appears in the overview. **Tasks** supports priorities and optional dates. **Feed** shows the last 500 events. Choose home widgets in Settings and press F1 for help.
- Set an owner/repository in the project overview. The **GitHub** tab reads up to 30 results per request, including builds, releases, code scanning alerts and links to artifacts. The browser handles downloads and may require sign-in. Use a read-only token for private repositories. Saving a token in the system keyring is optional. The 30-minute release and build check is opt-in per project. It compares the latest release and latest completed run with the previous check while the library is open and unlocked.
- **Settings → Scheduled n8n snapshots** checks imported workflows on selected saved servers every 30 minutes by default. Choose an interval and the number of previous versions to keep (default 30). Lowering the limit prunes history on the next change. Compare a revision to the current snapshot to see renamed nodes, changed fields and rewired outputs. Tray checks require both tray mode and explicit permission, and skip libraries with a master password.
- **Settings → Manage libraries** can schedule daily backups. WorkStash tests each new archive by restoring it in temporary storage and checking the database and referenced assets. Allow space for an extracted copy. Daily, weekly and monthly retention defaults are 7, 4 and 3. Periods can share one archive. Cleanup only covers automatic copies tracked by this installation for this library and folder. Manual and earlier untracked copies stay in place.
- **Settings → KDE integration** can enable a KRunner provider. Try `ws docker`, `ws prompt`, `ws github`, `ws n8n` or `ws new`. Restart KRunner if needed. While the window is open and unlocked, other session apps can query titles over D-Bus. Access cards and entry bodies are excluded. Avoid secrets in titles, project fields and workflow JSON.

### Organizing materials

- **Workspace** supports nested sections, colors and custom icons. Select a parent before creating a subsection. Drag a material or a selection onto a section to move it. Right-click a material to pin it or open a tab. Use **Links** to connect related materials. **Settings → Workspace → Apply workspace template** adds a starter tree for infrastructure, AI and automation. Existing materials stay in place.
- **Notes** have visual and Markdown editing modes, text styles, checklists, editable tables, syntax-highlighted code and clipboard images. Use `Ctrl+S` to save and `F11` to focus on a material. Use `Esc` to return to the catalog. WorkStash keeps the last 20 saved text revisions per note or prompt. Pasted images are stored locally and embedded into Markdown exports as PNG data URLs. Viewer support for embedded images and inline styles varies.
- **Import** accepts JEX archives, RAW directories, Markdown with optional YAML front matter, and HTML files or directories. Use the dedicated import options under **+ Add**. Select the export root so relative links and attachments can be resolved together. Review notebooks and text excerpts before importing. Joplin IDs identify JEX and RAW notes. Markdown and HTML use the export folder name and relative path. Matches are skipped by default. Opt in to replace matching text and tags, and resolve outstanding drafts first.
- **Formatting** depends on the source. Markdown preserves structure and the visual editor supports a subset of inline markup. Use source mode for advanced markup and notes over 512 KiB. HTML opens in the offline browser preview. Custom Joplin fonts, themes and CSS may render differently.
- **Quick jump** uses the catalog search row. Press `Ctrl+K` to search across sections, then use the arrow keys to select a result. Press `Enter` to open, `Shift+Enter` to copy text or a bookmark URL, or `Esc` to resume the previous filter. `Ctrl+F` searches the current view.
- **Recent** lists opened and copied items. **Trash** keeps files and linked secrets until you confirm permanent deletion. Restoring an item returns it to its original section or to Inbox if the section was removed.
- **Bookmarks and code snippets** support HTTP(S) links and syntax highlighting. **Access cards** support a login, URL, expiration date, multiple named secrets and a password generator. Save generated values explicitly with **Save secret**. URLs, logins, field names and notes are searchable or visible in the library. Keep sensitive values in the secret fields.
- **Settings** offers optional login startup, system tray and a desktop shortcut for quick jump while WorkStash is running. The shortcut requires the desktop GlobalShortcuts portal, which chooses the final binding (suggested `Ctrl+Alt+Space`). Closing the window keeps the app running only with an active tray. Use the tray menu to quit.

### Daily work

- **Home** shows recently used and pinned items, frequently used snippets, favorite prompts and access cards due within 14 days. Use **+ Add** for imports. `Ctrl+N` opens a separate quick note that saves to Inbox. Save or discard it before exiting.
- **Organization** includes materials from subsections. Drag sections onto a parent or onto Inbox to return them to the top level. Use their context menu to change the order. Drag a material onto another to switch to manual order. Reorder open tabs by dragging them. WorkStash remembers tabs, collapsed sections and manual order per library. Toggle the side panels with `Ctrl+F1` and `Ctrl+F2`.
- **Search** accepts filters such as `#linux type:prompt`, `type:password`, `type:workflow`, `section:Servers` and `is:favorite`. If there are no matches, search tries the other English or Russian keyboard layout and simple title typos.
- **Editing** includes a split Markdown preview, find and replace, templates, collapsible headings and a contents menu. Drop a PNG or JPEG onto an open note to append it. Adjust the image width in visual mode. Use `[[Exact title]]` for links to unique titles. Compare saved versions before restoring one. To make a PDF, export HTML and use `Ctrl+P` in your browser. The printable copy supports a subset of editor styles and local WorkStash images. It omits remote images, Joplin attachments and arbitrary HTML.
- **Prompts** support model tags, an approximate token count based on character length, default values like `{{language=Rust}}` and choices like `{{tone=brief|detailed}}`. Use **SKILL.md · GitHub** to review one public file from a GitHub file URL. The editor updates the library copy after confirmation. It does not fetch supporting scripts or run code.
- **Equipment** uses an access card with an address, SSH port, OS, purpose and status. Test the saved endpoint on demand or open SSH via Konsole. Credentials are never inserted into a shell command.
- **n8n** includes a searchable graph and parameter viewer for snapshots up to 2 MiB and 1,500 nodes. Review dependencies before sending a new workflow copy. The explicit HTTPS export sends nodes and connections including embedded data and credential references. The new copy uses default settings. Recheck credentials and table references on the destination. Existing workflows are left unchanged.
- **KDE integration** in Settings installs optional application shortcuts discoverable through KRunner and a local file menu in Dolphin. Reinstall them if the AppImage moves. The selection shortcut reads the Wayland primary selection into an unsaved note. The desktop must support primary selection. Choose `Ctrl+K`, `Ctrl+J` or `Ctrl+G` for in-app quick jump. Desktop notifications use `notify-send` when enabled.
- **Appearance** controls accent, text size, monospace text, compact spacing and a black background in dark mode. Module switches hide creation actions. Existing data remains accessible.

### Libraries and private values

On first launch with no saved library path, WorkStash creates a library under `$XDG_DATA_HOME/workstash` (normally `~/.local/share/workstash`). Switching libraries opens a different collection. In Settings you can name libraries, inspect their size, copy a library to a new directory or restore a trusted archive there. Both operations preserve the original. Daily backups run while the app is open and unlocked. Keep space available for full archives. Copies on the same desktop can still refer to the same keyring entries.

Use **Settings → Encrypted secrets** to create a vault. Save each value explicitly in the vault or the system keyring. The vault encrypts its own password and TOTP values with XChaCha20-Poly1305 and derives a key from the master password with Argon2id. Use a Base32 seed for six-digit SHA-1 codes with a 30-second period. `Ctrl+L` or the inactivity timeout locks the interface. **The catalog, login names, labels, notes, workflows and ordinary files are readable on disk.** The master password cannot be recovered. Back up the library and system keyring separately.

The vault imports login records from KeePassXC CSV and unencrypted Bitwarden CSV or JSON up to 16 MiB. Groups and folders become tags. Imports add new cards and skip records without a name or password. Protect the plaintext export. Use the duplicate check to identify reused vault passwords.

## Storage

WorkStash stores its SQLite catalog (`catalog.sqlite3`) and imported files inside a private `WorkStash.library` (`0700`) folder in the directory you choose. Workflow JSON and data table snapshots preserve their original contents — treat the library folder as private. System secrets and saved n8n profile keys live in your desktop keyring. Library backups include encrypted vault data. Back up the keyring independently.

## License

GNU General Public License v3.0 only (`GPL-3.0-only`). See [LICENSE](LICENSE).
