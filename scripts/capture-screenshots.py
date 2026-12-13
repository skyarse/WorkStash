#!/usr/bin/env python3
"""Capture light and dark theme screenshots of WorkStash using fictional demo data under Xvfb."""
import ctypes
import os
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import time
from pathlib import Path


def seed_demo_library(lib_root: Path) -> None:
    (lib_root / "files").mkdir(parents=True, mode=0o700)
    db_path = lib_root / "catalog.sqlite3"
    con = sqlite3.connect(db_path)
    con.executescript(
        """
        PRAGMA foreign_keys = ON;
        CREATE TABLE sections(id INTEGER PRIMARY KEY, name TEXT UNIQUE NOT NULL);
        INSERT INTO sections VALUES (1, 'Inbox'), (2, 'AI Prompts'), (3, 'Automation'), (4, 'Projects');
        CREATE TABLE entries(
            id INTEGER PRIMARY KEY,
            section INTEGER NOT NULL REFERENCES sections(id),
            kind TEXT NOT NULL,
            title TEXT NOT NULL,
            body TEXT NOT NULL DEFAULT '',
            asset TEXT,
            source TEXT UNIQUE,
            token TEXT NOT NULL UNIQUE DEFAULT (lower(hex(randomblob(16)))),
            created_at INTEGER NOT NULL DEFAULT 0,
            updated_at INTEGER NOT NULL DEFAULT 0
        );
        CREATE TABLE drafts(slot TEXT PRIMARY KEY, section INTEGER NOT NULL, kind TEXT NOT NULL, title TEXT NOT NULL, body TEXT NOT NULL, tags TEXT NOT NULL DEFAULT '');
        CREATE TABLE favorites(entry INTEGER PRIMARY KEY REFERENCES entries(id) ON DELETE CASCADE);
        CREATE TABLE entry_tags(entry_id INTEGER NOT NULL REFERENCES entries(id) ON DELETE CASCADE, tag TEXT NOT NULL, PRIMARY KEY(entry_id, tag));
        CREATE TABLE joplin_imports(batch TEXT PRIMARY KEY, archive TEXT NOT NULL);
        CREATE TABLE joplin_items(batch TEXT NOT NULL REFERENCES joplin_imports(batch), item TEXT NOT NULL, kind INTEGER NOT NULL, title TEXT NOT NULL, props TEXT NOT NULL, asset TEXT, entry_id INTEGER REFERENCES entries(id) ON DELETE SET NULL, section_id INTEGER REFERENCES sections(id) ON DELETE SET NULL, PRIMARY KEY(batch, item));
        CREATE TABLE workflow_credentials(entry_id INTEGER NOT NULL REFERENCES entries(id) ON DELETE CASCADE, cred_name TEXT NOT NULL, cred_type TEXT NOT NULL, cred_id TEXT NOT NULL, PRIMARY KEY(entry_id, cred_name, cred_type, cred_id));
        CREATE TABLE n8n_profiles(id INTEGER PRIMARY KEY, name TEXT NOT NULL, base_url TEXT NOT NULL UNIQUE, credential_token TEXT);
        CREATE TABLE entry_revisions(id INTEGER PRIMARY KEY, entry_id INTEGER NOT NULL REFERENCES entries(id) ON DELETE CASCADE, title TEXT NOT NULL, body TEXT NOT NULL, asset TEXT NOT NULL, diff_summary TEXT NOT NULL DEFAULT '', created_at INTEGER NOT NULL);
        CREATE VIRTUAL TABLE entries_fts USING fts5(title, body, tags, tokenize='unicode61 remove_diacritics 0');
        CREATE VIRTUAL TABLE entries_fts_trigram USING fts5(title, body, tags, tokenize='trigram');
        """
    )

    now = 1765650000
    prompt_body = """## Release Notes Generator

Summarize changes for **{{project}}** `{{version}}` for a technical changelog.

### Guidelines
- Group changes under `Added`, `Changed`, and `Fixed`
- Keep each bullet concise and factual
- Highlight compatibility notes for **{{audience}}**

### Input diff
```
{{changes}}
```
"""
    note_body = """# Local Backup Checklist

- Verify `WorkStash.library` permissions (`0700`)
- Create a hot `.tar.gz` backup from **Settings**
- Keep desktop keyring backed up separately
"""
    wf_body = "Nodes (3)\nCron Trigger\nFetch Metrics\nPost Digest\n\nCredentials\nDigest API · httpHeaderAuth (14)"

    entries = [
        (1, 2, "prompt", "Release Notes Generator", prompt_body, None, None, now - 10, now),
        (2, 3, "workflow", "Weekly Digest Sync", wf_body, None, "https://n8n.example.org/api/v1/workflows/42", now - 200, now - 20),
        (3, 4, "note", "Local Backup Checklist", note_body, None, None, now - 300, now - 40),
        (4, 3, "credential", "Digest API", "Service account header token for the fictional digest demo endpoint.", None, None, now - 400, now - 60),
        (5, 2, "prompt", "SQL Query Reviewer", "Review this {{dialect}} query for index usage and locking risks:\n\n```sql\n{{query}}\n```", None, None, now - 500, now - 80),
        (6, 4, "document", "Architecture Overview.md", "# Architecture\n\nLocal-first SQLite catalog in WAL mode with FTS5 search.", None, None, now - 600, now - 100),
    ]
    for row in entries:
        con.execute(
            "INSERT INTO entries(id, section, kind, title, body, asset, source, created_at, updated_at) VALUES(?,?,?,?,?,?,?,?,?)",
            row,
        )
    con.execute("INSERT INTO favorites VALUES (1), (2)")
    tags = [
        (1, "ai"), (1, "prompts"), (1, "release"),
        (2, "n8n"), (2, "automation"),
        (3, "linux"), (3, "backup"),
        (4, "n8n"), (4, "access"),
        (5, "ai"), (5, "sql"),
        (6, "docs"),
    ]
    con.executemany("INSERT INTO entry_tags VALUES(?, ?)", tags)
    con.execute("INSERT INTO workflow_credentials VALUES(2, 'Digest API', 'httpHeaderAuth', '14')")
    con.execute("PRAGMA user_version = 4")
    con.commit()
    con.close()


def capture_theme(binary: Path, cfg_dir: Path, theme: str, out_file: Path, click_y: int) -> None:
    (cfg_dir / "workstash/theme").write_text(theme)
    env = os.environ.copy()
    env.pop("WAYLAND_DISPLAY", None)
    env["XDG_CONFIG_HOME"] = str(cfg_dir)
    env["APPIMAGE_EXTRACT_AND_RUN"] = "1"
    env["LIBGL_ALWAYS_SOFTWARE"] = "1"

    app = subprocess.Popen([str(binary)], env=env)
    try:
        win_id = None
        for _ in range(40):
            res = subprocess.run(["xwininfo", "-root", "-tree"], env=env, capture_output=True, text=True)
            for line in res.stdout.splitlines():
                if '"WorkStash"' in line:
                    win_id = line.strip().split()[0]
                    break
            if win_id:
                break
            time.sleep(0.25)
        if not win_id:
            raise RuntimeError("WorkStash window did not appear")
        time.sleep(1.5)
        x11 = ctypes.CDLL("libX11.so.6")
        xtst = ctypes.CDLL("libXtst.so.6")
        x11.XOpenDisplay.restype = ctypes.c_void_p
        dpy = x11.XOpenDisplay(env["DISPLAY"].encode())
        if dpy:
            xtst.XTestFakeMotionEvent(ctypes.c_void_p(dpy), -1, 390, click_y, 0)
            xtst.XTestFakeButtonEvent(ctypes.c_void_p(dpy), 1, 1, 0)
            xtst.XTestFakeButtonEvent(ctypes.c_void_p(dpy), 1, 0, 0)
            x11.XFlush(ctypes.c_void_p(dpy))
            time.sleep(1.0)
            x11.XCloseDisplay(ctypes.c_void_p(dpy))
        for _ in range(8):
            subprocess.run(["import", "-window", "root", str(out_file)], env=env, check=True)
            if out_file.stat().st_size > 15_000:
                return
            time.sleep(0.8)
        raise RuntimeError(f"Captured blank screenshot for {theme}: {out_file.stat().st_size} bytes")
    finally:
        app.kill()
        app.wait(timeout=5)
        time.sleep(0.6)


def main() -> None:
    binary = Path(sys.argv[1]).resolve()
    out_dir = Path(sys.argv[2]).resolve()
    theme = sys.argv[3] if len(sys.argv) > 3 else "all"
    out_dir.mkdir(parents=True, exist_ok=True)
    base = Path(tempfile.mkdtemp(prefix="ws-shot-"))
    try:
        lib_parent = base / "workspace"
        seed_demo_library(lib_parent / "WorkStash.library")
        cfg = base / "config"
        (cfg / "workstash").mkdir(parents=True)
        (cfg / "workstash/library").write_text(str(lib_parent))
        (cfg / "workstash/lang").write_text("en")
        if theme in ("all", "light"):
            capture_theme(binary, cfg, "light", out_dir / "light.png", 225)
        if theme in ("all", "dark"):
            capture_theme(binary, cfg, "dark", out_dir / "dark.png", 225)
    finally:
        shutil.rmtree(base, ignore_errors=True)


if __name__ == "__main__":
    main()
