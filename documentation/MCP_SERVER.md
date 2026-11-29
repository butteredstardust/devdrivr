# MCP Server

Use the local Model Context Protocol (MCP) server to let CLI agents use devdrivr data and workflows.

The MCP server uses these local-first settings:

- It binds to `127.0.0.1` only.
- It uses bearer-token authentication. HTTP requests with an Origin header must come from the configured loopback address or localhost on the MCP port.
- It is disabled by default on first run.
- It starts automatically when devdrivr starts if MCP is enabled.
- It reads and writes the same local SQLite database as the desktop app.
- It never sends data to a cloud service by itself.

## What Agents Can Access

The MCP server exposes devdrivr resources as tools:

| Resource         | What It Contains                                 | MCP Capabilities                             |
| ---------------- | ------------------------------------------------ | -------------------------------------------- |
| Notes            | User notes, content, color, pinned state, tags   | List, get, create, update, upsert, delete    |
| Note images      | Managed PNG, JPEG, GIF and WebP attachments      | Attach, upload, get, list, delete unused     |
| Snippets         | Saved code/text snippets, language, folder, tags | List, get, create, update, delete            |
| Prompt templates | Built-in and user prompt templates               | List, get, create, update, delete user-owned |
| API requests     | Saved API client requests and collections        | List, get, create, update, delete requests   |

Use the discovery tools to inspect and search available resources:

| Tool         | Purpose                                                      |
| ------------ | ------------------------------------------------------------ |
| `help`       | Topic-based Markdown help for agents and users               |
| `introspect` | Machine-readable schemas, permissions, and settings metadata |
| `search`     | Unified search across primary resources                      |
| `multi_get`  | Fetch multiple resources by ID in one call                   |
| `counts`     | Count primary resources without fetching records             |

Use the trash tools to undo a delete:

| Tool            | Purpose                                                        |
| --------------- | -------------------------------------------------------------- |
| `trash_list`    | List trashed notes, snippets and saved API requests            |
| `trash_restore` | Restore one trashed record. Needs the update permission for it |

Deleting a prompt template removes it outright, so prompt templates never enter Trash.

## Settings

Open **Settings > MCP** before you connect an MCP client.

| Setting                    | Description                                                      |
| -------------------------- | ---------------------------------------------------------------- |
| Enabled                    | Off by default; starts the MCP server automatically when enabled |
| Host                       | Local bind host. MVP supports `127.0.0.1` only                   |
| Port                       | Local MCP port. Default is `17347`; valid range is `1024-65535`  |
| API key                    | Bearer token required by MCP clients                             |
| Permissions                | Per-resource read/create/update/delete access                    |
| Expose API request secrets | Controls whether protected API request values are returned       |

Use the settings panel to check status, start, stop, restart, copy keys, and rotate keys.

## Connect a CLI Agent

Start the server and copy the MCP key from **Settings > MCP**. Then store the key in an environment variable:

```bash
export DEVDRIVR_MCP_KEY="copy-from-devdrivr-settings"
```

Codex CLI:

```bash
codex mcp add devdrivr --url http://127.0.0.1:17347/mcp --bearer-token-env-var DEVDRIVR_MCP_KEY
```

Claude Code:

```bash
claude mcp add --transport http devdrivr http://127.0.0.1:17347/mcp --header "Authorization: Bearer $DEVDRIVR_MCP_KEY"
```

After you connect, send this request to the agent:

```text
Use devdrivr MCP to search for notes about Rust.
```

## Permissions

MCP uses read-only access by default:

- `notes.read`
- `snippets.read`
- `promptTemplates.read`
- `apiRequests.read`

WARNING: Write permissions let an agent change local data. Enable only the action required for the task.

To allow an agent to create, update, or remove a resource:

1. Open **Settings > MCP > Permissions**.
2. Enable the exact create, update, or remove action needed.
3. Apply settings or restart MCP.
4. Restart the MCP client if it caches tool metadata.

Use the smallest permission set for the task. Replacing existing image bytes under a stable key requires `notes.update` on every note-image write path.

## Secret Handling

The server never returns the MCP API key through `help` or `introspect`.

Saved bearer tokens, basic-auth passwords, and protected header and query values are redacted by default. The auth object uses:

```json
{
  "__devdrivrRedacted": true,
  "token": "***REDACTED***"
}
```

Headers and URL query parameters use `***REDACTED***` as the value. When that value is sent back on an update, devdrivr keeps the saved value for the same header or parameter. Supply a new value to replace it. Search and list filters use the values visible to the caller.

Postman and OpenAPI API-key imports retain the header or parameter name as protected metadata. MCP writes can mark custom headers with `sensitive: true` and add query names with `sensitiveQueryParams`. Common credential names such as `Authorization`, `Cookie`, `X-API-Key`, and `access_token` are protected on older requests too. Request bodies and custom credentials previously saved without metadata remain ordinary request content.

## Useful Agent Workflows

Use this command to find related context:

```text
search({ "query": "react auth", "limit": 10 })
```

Use this command to search snippets with both `react` and `hooks` tags:

```text
search({ "types": ["snippets"], "tags": ["react", "hooks"] })
```

Use this command to read selected resources after a search:

```text
multi_get({
  "ids": [
    { "type": "notes", "id": "..." },
    { "type": "snippets", "id": "..." }
  ]
})
```

Use this command to request topic guidance:

```text
help({ "topic": "workflows" })
```

Use this command to request schemas and permissions:

```text
introspect()
```

## Limits

| Limit                       | Value        |
| --------------------------- | ------------ |
| Search/list default results | 50           |
| Search/list max results     | 500          |
| `multi_get` max IDs         | 100          |
| Request body                | 64 MiB       |
| Single ordinary text field  | 1 MiB        |
| Note image (decoded)        | 10 MiB       |
| Note upsert batch           | 100 items    |
| Items in one list field     | 1000         |
| Tool call duration          | 30 s         |
| MCP host                    | `127.0.0.1`  |
| Port range                  | `1024-65535` |
| Minimum API key length      | 32           |

## Concurrent edits

Every update and delete accepts an optional `expectedUpdatedAt`. Send the `updatedAt` you read.
The write is refused with a `CONFLICT` error when the record moved on. Omit the field to write
regardless, which is the previous behaviour.

The expectation is part of the write itself, not a check that runs before it. A record edited in
the desktop app between the read and the write therefore still refuses the write, rather than
losing the newer edit.

## Sync a folder of guides

For a one-off note, pass `content` and `assets` directly to `notes_create` or `notes_update`. On updates, send the `expectedUpdatedAt` returned by `notes_get` to protect concurrent edits. If the note write fails, the image imports are rolled back.

Assign each source guide a stable `externalKey` and send its Markdown and screenshot inputs in a single `notes_upsert` batch.

```json
{
  "items": [
    {
      "externalKey": "training/getting-started",
      "title": "Getting started",
      "folder": "Work/Guides",
      "tags": ["training"],
      "content": "# Getting started\n\n![Overview](screens/overview.png \"Overview\")\n\n*The workspace overview.*",
      "assets": [{ "ref": "screens/overview.png", "path": "C:/Guides/screens/overview.png" }]
    }
  ]
}
```

For each asset, provide either standard base64 `data` or an absolute `path` on the machine running devdrivr. Use `data` when the screenshot is on the client's machine only. The asset's `ref` must exactly match an inline Markdown image destination in the note. Note writes preserve the image's alt text and optional title while replacing every matching destination with a `devdrivr-asset:<uuid>` URL. Reuse the same `externalKey` and refs on each run. Results follow the input order. Each item returns `created`, `updated`, `unchanged`, or `error`. An image-only change returns `updated` and advances `updatedAt`. Repeating an identical upsert leaves the version unchanged.

A failed item includes a human-readable `error` string and an `errorDetails` object with a stable `code`, a `message`, and any field or retry information. The remaining items are still eligible to commit. Supply `expectedUpdatedAt` to protect against concurrent edits. On a `CONFLICT`, read the note again before retrying the failed item.

Automatic image keys belong to the note and image reference. If an older note uses a legacy image URL, an identical upload keeps the link. Changed bytes go into the note's own asset so other notes using that legacy URL keep their original image. An explicit asset `key` can still share an image across notes.

Use `notes_list({ "externalKey": "training/getting-started" })` to find the live note and its timestamp. External keys are unique among live notes and capped at 512 characters. Pass an empty `externalKey` to `notes_update` to clear it. Restoring a trashed note fails with a conflict if a live note now holds its key.

Pass either `folderId` or a slash-separated `folder` path to note writes and lists. A write can create missing segments with `notes.create`. A list filter requires an existing path. If two live sibling folders share a name in the path, use `folderId` to disambiguate.

Notes render CommonMark with GFM tables, strikethrough, autolinks, and task lists. Raw HTML is discarded and the rendered output is sanitized. To caption a screenshot, put an italic line below the image. Content is limited to 1 MiB, images to 10 MiB each after decoding, and upsert batches to 100 items within the 64 MiB HTTP request limit. Other text fields keep the 1 MiB limit.

| Tool                 | Arguments and behavior                                                                                                                                                                                            | Permission                                                                |
| -------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------- |
| `notes_upsert`       | `items` array with per-item results                                                                                                                                                                               | `notes.create` for creates, `notes.update` for existing notes             |
| `note_assets_get`    | `id` from a managed image URL or the asset list. Returns the original image as an MCP image content block.                                                                                                        | `notes.read`                                                              |
| `note_assets_upload` | `data` or `path`, optional `key` and `filename`. Returns `assetId`, `url`, `mimeType`, `size`, and `replaced`. Reuse a key of up to 512 characters to replace the same asset, even when its image format changes. | New image: `notes.create` or `notes.update`. Replacement: `notes.update`. |
| `note_assets_list`   | Optional `limit`, `cursor`, and `unreferencedOnly`. Returns a page of assets with `id`, `url`, `mimeType`, `size`, and `referencedBy` note IDs, including Trash.                                                  | `notes.read`                                                              |
| `note_assets_delete` | `id` of the asset. If any note or trashed note references it, the error includes the note IDs.                                                                                                                    | `notes.delete`                                                            |

## Read an image from a note

Call `notes_get` to read the Markdown. When an image destination is `devdrivr-asset:<uuid>`, pass the UUID as `id` to `note_assets_get`. This also works for images added in the desktop app. The result contains one image block with the MIME type and standard base64 bytes for an image of up to 10 MiB. An unknown ID returns a not-found error.

## Find tasks and favorite snippets

List high-priority, unfinished tasks due before today on the computer running devdrivr:

```text
notes_list({ "taskPriority": "high", "overdue": true, "limit": 25 })
```

Use `taskStatus`, `taskPriority`, and inclusive `taskDueFrom` and `taskDueThrough` dates in `YYYY-MM-DD` form. Combine them with folder, tag, or text filters. Due-date filters exclude notes without task status or a due date. `overdue: true` also excludes completed tasks and tasks due today. Compact results include `taskStatus`, `taskPriority`, and `taskDueDate` even when Markdown is omitted.

Set `favorite: true` or `favorite: false` in `snippets_create` or `snippets_update`. Use the same filter in `snippets_list` to find favorites or other snippets. Existing snippets with the legacy favorite tag still count as favorites.

## Notes on list responses

**Behavior change.** `notes_list` omits `content` by default and returns `contentLength` in UTF-8 bytes. Set `includeContent: true` or call `notes_get` or `multi_get` for full content. Optional `folderId`, `folder`, `tag`, and `externalKey` filters can be combined with `query` and pagination.

A list response carries `total`, `limit`, `hasMore` and `nextCursor` beside the records:

- `total` counts every record the filter matches, not the records on this page.
- `hasMore` is true when more pages follow.
- `nextCursor` is the token for the next page. It is null on the last page.
- A `limit` of zero or less is rejected.

Read the next page by passing `nextCursor` back as `cursor`. Treat the value as opaque:

```text
notes_list({ "query": "rust", "limit": 50 })
notes_list({ "query": "rust", "limit": 50, "cursor": "<nextCursor from the previous page>" })
```

Keep `query` and `limit` the same across the pages of one walk. A page is read from the database by
offset, so a write between two pages can repeat or skip one record.

The `query` of a list is a case-insensitive substring, applied by the database to the named fields
of the record:

| Tool                    | Fields searched                                                                                  |
| ----------------------- | ------------------------------------------------------------------------------------------------ |
| `notes_list`            | title, content, tags                                                                             |
| `snippets_list`         | title, description, content, language, tags, and the name, content and language of each fragment |
| `prompt_templates_list` | name, description, category, prompt, tags                                                        |
| `api_requests_list`     | name, method, url, body, headers                                                                 |
| `api_collections_list`  | name                                                                                             |
| `resource_folders_list` | name                                                                                             |

`search` applies the same field filter before it ranks results across resource types.

Case is ignored for ASCII letters only. A query that differs from the stored text in the case of a
non-ASCII letter does not match.

## Troubleshooting

| Symptom                      | Check                                                             |
| ---------------------------- | ----------------------------------------------------------------- |
| Client cannot connect        | Confirm devdrivr is running and MCP is enabled                    |
| Unauthorized                 | Re-copy the key from Settings > MCP and update `DEVDRIVR_MCP_KEY` |
| Permission denied            | Enable the specific resource action in Settings > MCP             |
| Port already in use          | Change the MCP port in Settings > MCP and restart                 |
| Missing data in results      | Check resource permissions and search filters                     |
| API credentials are redacted | Enable secret exposure only if the task requires it               |

For agent discovery, call:

```text
help({ "topic": "overview" })
```
