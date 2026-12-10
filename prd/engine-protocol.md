# Engine protocol, version 1

The Mac app runs the Rust core as a helper process, the `bookworm` engine (research decision 28). This page is the contract between the two:

- the app's engine client (`agent/`, Swift);
- the engine's stdio host (`bookworm engine`, in `bookworm-cli`);
- the engine library (`bookworm-engine`), whose result types serialize to the shapes below.

The plugin link is a separate protocol, defined in `plugin/src/protocol.js` and served by `bookworm-link`.

## The process

- **Command:** `bookworm engine [--data-dir DIR]`.
- **Data folder:** `--data-dir`, else the `BOOKWORM_DATA_DIR` environment variable. Otherwise:
  - on macOS, `~/Library/Application Support/BookWorm`;
  - elsewhere, `$XDG_DATA_HOME/bookworm`, or `~/.local/share/bookworm`. This is for development and CI only.
- **Streams:**
  - standard input carries the app's requests;
  - standard output carries replies and events, one JSON object per line (UTF-8, ending in `\n`);
  - standard error carries log lines for people. The app may show or keep them, but never parses them.
- **One engine per data folder.** The engine holds an exclusive lock on `<data>/engine.lock`. A second engine sends a `fatal` event and exits with code 3.
- **Exit.** When standard input closes, the engine stops taking work, lets a snapshot in progress finish or abandons it, and exits with code 0. The store is crash-safe, so an abandoned snapshot leaves no trace.
- **Restarts.** If the engine exits unexpectedly, the app restarts it after 1, 2, 5, 10 and then 30 seconds. A run of at least 60 seconds resets that sequence.

## Messages

Request, from the app:

```json
{"id": "r1", "method": "snapshot", "params": {"label": "Sent to editor"}}
```

- `id` is a string the app chooses, unique within one engine process.
- `params` may be left out when a method takes none.

Reply, from the engine, exactly one per request:

```json
{"id": "r1", "result": { }}
{"id": "r1", "error": {"code": "not_found", "message": "No project with ID novel-3f2a1c"}}
```

Event, from the engine, unprompted:

```json
{"event": "snapshot.progress", "data": {"project": "novel-3f2a1c", "stage": "extract", "done": 2, "total": 5}}
```

Rules:

- Replies may arrive in any order. Long work, such as a snapshot, replies when it ends and reports progress in events.
- Both sides ignore fields they do not know, so either side can add fields within version 1.
- Field names are `camelCase`.
- Times are UTC, in RFC 3339 with a `Z`, as `2026-12-10T08:00:00Z`.
- Snapshot IDs and file IDs are the store's, as strings.
- Requests are handled one at a time, in order, except that a running snapshot does not block other requests. A `snapshot` sent while another runs is queued, not refused.

### Error codes

| Code | Meaning |
|---|---|
| `bad_request` | The line is not JSON, or the parameters are missing or of the wrong type |
| `unknown_method` | No such method |
| `not_found` | No such project, snapshot or file |
| `conflict` | The request clashes with the current state, as adding a folder that is already a project |
| `refused` | The request would break a rule, as restoring into a folder that is not empty (AG-4, RS-1) |
| `failed` | Anything else. `message` says what went wrong, in words the owner can read |

When a line cannot be parsed well enough to find its `id`, the engine sends a `warning` event instead of a reply.

## Data folder

```
<data>/
  engine.lock
  link.json                       plugin link: port, secret, staging folder (mode 0600)
  projects.json                   the project list
  projects/<project-id>/history/  the project's history repository (bookworm-store)
  staging/                        staged copies during a snapshot; emptied afterwards
  reports/<project-id>/           comparison reports, Markdown and JSON
```

The data folder and everything in it is readable by the owner only (NFR-7).

`projects.json`:

```json
{
  "format": "bookworm.projects/1",
  "projects": [
    {
      "id": "novel-3f2a1c",
      "name": "Novel",
      "folder": "/Users/me/Books/Novel",
      "created": "2026-12-10T09:12:00Z",
      "paused": false,
      "settings": { }
    }
  ]
}
```

- A project ID is a slug of the name, up to 40 characters of `a-z0-9-`, a hyphen, then 6 random hexadecimal digits. It never changes.
- `settings` holds `bookworm_project::Settings` as JSON (PR-7).
- The file is written to a temporary file and renamed into place, so a crash leaves either the old list or the new one.

## Shared shapes

`ProjectStatus`:

```json
{
  "id": "novel-3f2a1c",
  "name": "Novel",
  "folder": "/Users/me/Books/Novel",
  "paused": false,
  "lastSnapshot": {"id": "20261210T080000Z-a1b2c3", "time": "2026-12-10T08:00:00Z", "trigger": "daily", "label": null},
  "nextDue": "2026-12-11T07:00:00Z",
  "textPending": 0,
  "lastError": null,
  "settings": { },
  "remote": {
    "configured": true,
    "lastPush": "2026-12-10T08:00:04Z",
    "lastPushOk": true,
    "lastPushSucceeded": "2026-12-10T08:00:04Z",
    "lastPushError": null
  }
}
```

- `lastSnapshot` and `nextDue` are `null` when there is none. `nextDue` is `null` for a paused project.
- `settings` is the whole settings object, so the app can edit it and send it back with `projects.update`.
- `remote` is `null` when no remote is set.
  - `lastPush` is the time of the last push attempt, and `lastPushOk` is its outcome.
  - `lastPushSucceeded` is the time of the last push that worked. The app warns when it is more than 24 hours old (ST-6).
  - `lastPushError` is the last failed push's message.

`SnapshotResult`:

```json
{
  "project": "novel-3f2a1c",
  "snapshot": "20261210T080000Z-a1b2c3",
  "unchanged": false,
  "files": 12,
  "changed": 3,
  "textPending": 1,
  "pushed": true,
  "warnings": ["Chapters/ch09.indd is online only; it was skipped"],
  "error": null
}
```

- `snapshot` is `null` when nothing changed (`unchanged: true`) or the snapshot failed (`error` set).
- `pushed` is `null` when no remote is set, and `false` when the push failed. A failed push is retried at the next snapshot, even an unchanged one. It is not an error: the snapshot is safe locally (ST-6). On an unchanged snapshot whose remote is already up to date, `pushed` is `true`.

## Methods

| Method | Params | Result |
|---|---|---|
| `status` | — | `{engine, protocol, dataDir, plugin, projects: [ProjectStatus], busy}`. `plugin` is `null` when no plugin is connected, else `{transport: "websocket" or "http", plugin, indesign}`. `busy` is true while a snapshot runs or waits |
| `projects.list` | — | `{projects: [ProjectStatus]}` |
| `projects.add` | `{folder, name?, excludes?: [glob]}` | `{project: ProjectStatus, warnings: [string]}`. The folder must exist and be readable. `conflict` if it is already a project's folder. An overlap with another project's folder is a warning (PR-9). `name` defaults to the folder's name |
| `projects.update` | `{project, name?, paused?, settings?}` | `{project: ProjectStatus}`. `settings` replaces the whole settings object |
| `projects.remove` | `{project, deleteHistory: bool}` | `{}`. Without `deleteHistory: true` the project leaves the list but its history stays on disk (PR-4) |
| `snapshot` | `{projects?: [id], label?, note?}` | `{results: [SnapshotResult]}`. Without `projects`, every project that is not paused. Trigger `request` (SN-2) |
| `snapshots.list` | `{project, limit?}` | `{snapshots: [{id, time, trigger, label, note, files, changed, textPending}]}`, newest first. `limit` defaults to 50 |
| `labels.set` | `{project, snapshot, label?, note?}` | `{}`. Empty or missing text clears it (SN-8) |
| `compare` | `{project, old, new, ignorePunctuation?: bool}` | `{markdown: path, json: path, summary}`. `old` and `new` are snapshot IDs; `old` may be `"previous"` and `new` may be `"latest"`. `summary` is the sum of the changed files' summaries, as in `bookworm.diff/1`. Reports go to `<data>/reports/<project-id>/`, named `<old>_<new>.md` and `.json` (with `_no-punctuation` before the extension when punctuation is hidden); the same comparison overwrites them. The JSON is format `bookworm.compare/1`: the totals, then one `bookworm.diff/1` object per changed file |
| `restore` | `{project, snapshot, target, files?: [fileId]}` | `{restored: [{file, path, bytes}]}`. Without `files`, the whole snapshot. `target` must be absolute and either missing or an empty folder (RS-1), and outside every project folder and the data folder (`refused`). Files keep their paths relative to the project folder. If any file fails, everything already written is removed |
| `shutdown` | — | `{}`, after which the engine exits as when standard input closes |

## Events

| Event | Data |
|---|---|
| `ready` | `{engine, protocol: 1, dataDir}`. Sent once, first, before any reply |
| `plugin` | `{connected: bool, transport?, plugin?, indesign?}`. Sent on every connect and disconnect |
| `snapshot.started` | `{project, trigger}`, where `trigger` is `daily`, `request` or `catch-up` |
| `snapshot.progress` | `{project, stage, done?, total?, file?}`, where `stage` is `scan`, `stage`, `extract`, `commit` or `push` |
| `snapshot.finished` | `{result: SnapshotResult}`. Sent for every snapshot, scheduled or requested |
| `warning` | `{project?, message}` |
| `fatal` | `{message}`. The engine exits right after it |

## Behaviour behind the methods

**Schedule (SN-1, AG-5).**

- Each project that is not paused is due daily at its settings' snapshot time, in local time (default 08:00).
- The engine checks once a minute.
- At start and after a long gap between checks, as after sleep, a project whose last daily or catch-up snapshot is older than its most recent due time gets a catch-up snapshot.
- Snapshots run one at a time, from one queue.

**Snapshot pipeline (§12.2):**

1. Scan the folder.
2. Detect changes against the previous snapshot's file records, and take no snapshot when nothing changed.
3. Stage each changed file with its Document Fonts folder.
4. Extract text.
5. Commit.
6. Push when a remote is set.
7. Empty the staging folder.

**Text extraction:**

- **Plugin:** when the plugin is connected, the engine asks it to export each staged `.indd` or `.indt` (extractor `plugin`, with a page map).
- **Converter:** without the plugin, or when the plugin fails or does not answer within 10 minutes, the converter reads `.indd` and `.indt`, and `.idml` files are read directly (extractor `converter`).
- **Text pending:** when neither works, the file is stored as text pending (FU-8).
- Waiting up to 2 hours for a busy InDesign comes later.

**Never writing the owner's files (AG-4).**

- The engine reads project folders and writes only inside the data folder and into a restore target the owner chose.
- A restore target inside a project folder is refused.
