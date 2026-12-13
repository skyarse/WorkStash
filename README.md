# WorkStash

Keep notes, prompts, AI skills, n8n workflows and project files together in a local desktop library. The development build targets Fedora KDE Plasma on x86_64 and uses a Russian interface.

## Try the development build

In the **Actions** tab, open a successful **Build AppImage** run on `dev`. Download the **WorkStash-x86_64-AppImage** artifact while signed in, extract `WorkStash-x86_64.AppImage`, mark it executable (`chmod +x WorkStash-x86_64.AppImage`) and run it directly (or integrate it via Gear Lever). There is no stable release yet.

Choose a directory on your disk. WorkStash creates a private `WorkStash.library` folder there and remembers its location. Create a section or use **Входящие** to collect materials for later sorting. New imports from **Все материалы** go to the inbox. Drop a file or folder into the window. Select an entry to read it, switch between formatted Markdown and raw selectable text, or locate the saved copy. Under **+ Добавить**, choose **Текстовая запись** for a note and tick **Промпт** for reusable prompt text. Access cards have their own editor. Editing happens inline inside the details panel with debounced draft recovery and an explicit **Сбросить черновик** option. Tabs filter the selected section by material type. **Настройки → Тема оформления** follows the desktop by default and remembers an explicit light or dark choice.

Open an item to read it, edit it, open its file, move it to another section, delete it or add it to **Избранное**. Use the sort menu to browse by last update, addition order or name. **Ctrl+F** focuses the catalog search. For several items, click **Выбрать**, tick individual rows or **Все в списке**, then move or delete the selection. Custom sections can be renamed or deleted (either moving their materials to **Входящие** or deleting them together).

## Imports and search

- File and folder imports validate size (up to 512 MiB / 10,000 files) and reject symlinks and special files before copying in the background, including a skill folder with its `SKILL.md`. The status bar shows progress for each batch.
- Search uses SQLite FTS5 across titles, types, notes, prompts, Joplin tags, workflow summaries and text previews. CSV, Markdown and plain-text previews include up to 64 KiB without splitting UTF-8 characters. Local single-workflow JSON exports up to 32 MiB get a structured workflow summary and indexed credential links. Other formats are kept as files.
- In **+ Добавить → Из n8n…**, enter your server's HTTPS address and API key (optionally saving a server profile with the API key stored in the desktop Secret Service). Choose workflows or data tables, load and filter the list and select an item to save an offline JSON snapshot. Table snapshots include metadata and rows; previous snapshots are cleaned up after an update commits. Saved n8n entries can be refreshed directly via **Обновить из n8n**. Table and CSV viewers load in the background, auto-detect `,`/`;`/tab delimiters and UTF-8 BOM, filter rows and copy clicked cells.
- Create a **Карточка доступа** entry using the credential name shown in a workflow to see indexed matches in both directions. To store a password or token, open that card and enter it in the separate secret field. WorkStash communicates asynchronously with the desktop Secret Service over D-Bus. Copying a secret marks it with `x-kde-passwordManagerHint=secret` on Wayland so KDE Klipper skips history, and automatically clears the clipboard after 30 seconds.

## Importing a Joplin library

In Joplin, export all notebooks together as one JEX archive. In WorkStash, select **+ Добавить → Из Joplin (.jex)…** or drop the file on the catalog. Notebooks become sections, nested notebook paths appear with **›**, tags are indexed for search, and notes and to-dos become editable Joplin entries imported natively in Rust without Python or Qt dependencies. Identical archives are skipped. A different export imports a separate collection, with numbered section names on collisions.

Joplin Markdown notes render directly inside the details pane with clickable in-app note links (`← Назад` history), tags, to-do badges, collapsible metadata fields and local attachment links. HTML-formatted notes can be opened via **Открыть HTML в браузере** as an offline preview with a strict Content-Security-Policy blocking remote requests. WorkStash keeps the original JEX and bundled attachments under the library's files directory and removes them if every note from that archive is deleted. Download attachments in Joplin and unlock protected notes before exporting them.

## Storage

The catalog uses SQLite in WAL mode with versioned migrations and stays on the selected disk alongside imported files. Workflow JSON and data table snapshots retain their original contents and may contain sensitive fields. Treat the library as private. Back up the whole library folder with the app closed. Manually entered secrets and saved n8n API keys are stored separately in your desktop keyring, which needs its own backup.

## License

GNU General Public License v3. See [LICENSE](LICENSE).
