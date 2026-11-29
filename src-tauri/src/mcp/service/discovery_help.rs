use super::*;

pub(super) fn render_help(
    args: HelpArgs,
    settings: &McpSettings,
    tool_router: &ToolRouter<DevdrivrMcpService>,
) -> McpResult {
    let topic = normalize_help_topic(args.topic.as_deref())?;
    let content = match topic {
        "overview" => help_overview(settings),
        "tools" => help_tools_from_router(tool_router),
        "workflows" => help_workflows(),
        "permissions" => help_permissions(settings),
        "errors" => help_errors(),
        "schema" => help_schema(settings),
        "clients" => help_clients(settings),
        _ => return Err(unknown_help_topic(topic)),
    };
    help_response(topic, content)
}

pub(super) fn render_introspection(
    settings: McpSettings,
    tool_router: &ToolRouter<DevdrivrMcpService>,
) -> McpResult {
    let tools = tool_router.list_all();
    let mut groups = std::collections::BTreeMap::<&str, Vec<&str>>::new();
    let mut folders = Vec::new();
    for tool in &tools {
        let name = tool.name.as_ref();
        if name.starts_with("resource_folders_") {
            folders.push(name);
            continue;
        }
        let group = match name.split('_').next() {
            Some("note" | "notes") => "notes",
            Some("snippets") => "snippets",
            Some("prompt") => "promptTemplates",
            Some("api") => "apiRequests",
            Some("trash") => "trash",
            _ => "discovery",
        };
        groups.entry(group).or_default().push(name);
    }
    for group in ["notes", "snippets", "apiRequests"] {
        groups
            .entry(group)
            .or_default()
            .extend(folders.iter().copied());
    }
    to_json_text(json!({
        "resources": {
            "notes": {
                "description": "User notes with CommonMark and GFM content. notes_list omits content by default, returning contentLength in bytes. notes_get and multi_get return full content.",
                "fields": {
                    "id": "string",
                    "title": "string",
                    "externalKey": "string|null (unique among live notes, up to 512 characters)",
                    "content": "string (up to 1 MiB, managed images use devdrivr-asset:<uuid>)",
                    "contentLength": "number (UTF-8 bytes, in compact list results)",
                    "color": NOTE_COLORS.join("|"),
                    "pinned": "boolean",
                    "poppedOut": "boolean",
                    "windowBounds": "object|null",
                    "tags": "string[]",
                    "folderId": "string (defaults to notes-inbox)",
                    "folderPath": "string[] (computed from resource folder ancestry)",
                    "taskStatus": format!("{}|null", TASK_STATUSES.join("|")),
                    "taskPriority": format!("{}|null", TASK_PRIORITIES.join("|")),
                    "taskDueDate": "string|null (local YYYY-MM-DD date)",
                    "outgoingLinks": "{kind,id}[] (live stable targets)",
                    "backlinks": "{id,title}[] (live source notes)",
                    "createdAt": "number (Unix milliseconds)",
                    "updatedAt": "number (Unix milliseconds)"
                },
                "searchableFields": ["title", "content", "tags"],
                "dateFields": ["createdAt", "updatedAt"],
                "tags": true,
                "createRequired": [],
                "updateRequired": ["id"],
                "assetsInput": "Pass assets to notes_create, notes_update, or notes_upsert. Each ref matches an inline Markdown image destination.",
                "folderInput": "Pass folderId or a slash-separated folder path. Writes may create missing segments with notes.create.",
                "taskFilters": "Due date bounds are inclusive. overdue: true selects unfinished tasks due before today on the devdrivr computer.",
                "listFilters": ["query", "folderId", "folder", "tag", "externalKey", "includeContent", "taskStatus", "taskPriority", "taskDueFrom", "taskDueThrough", "overdue", "limit", "cursor"],
                "upsert": {
                    "maxItems": 100,
                    "requiredPerItem": ["externalKey"],
                    "statuses": ["created", "updated", "unchanged", "error"],
                    "errorDetails": "Per-item code, message, RPC code, and available retry or validation details.",
                    "optionalPerItem": ["title", "content", "color", "pinned", "tags", "folderId", "folder", "assets", "expectedUpdatedAt"],
                    "permissions": { "created": "notes.create", "updated": "notes.update", "unchanged": "notes.update" }
                },
                "example": {
                    "title": "Architecture notes",
                    "content": "Decision notes...",
                    "tags": ["architecture"]
                }
            },
            "noteAssets": {
                "description": "Managed PNG, JPEG, GIF and WebP assets (10 MiB decoded). Asset references include notes in Trash.",
                "urlScheme": "devdrivr-asset:<uuid>",
                "uploads": "Supply data (standard base64) or path (absolute server-local path), with an optional stable key and filename.",
                "get": "Pass an id to note_assets_get for one MCP image block with base64 bytes and MIME type.",
                "permissions": { "upload": "notes.create or notes.update", "replace": "notes.update", "get": "notes.read", "list": "notes.read", "delete": "notes.delete" }
            },
            "snippets": {
                "description": "Reusable code or text snippets with ordered fragments.",
                "fields": {
                    "id": "string",
                    "title": "string",
                    "content": "string",
                    "language": "string",
                    "description": "string (Markdown)",
                    "fragments": "{id,name,content,language,sortOrder,createdAt,updatedAt}[]",
                    "folder": "string",
                    "folderId": "string (defaults to snippets-inbox; legacy folder is accepted)",
                    "folderPath": "string[] (computed from resource folder ancestry)",
                    "tags": "string[]",
                    "favorite": "boolean",
                    "createdAt": "number (Unix milliseconds)",
                    "updatedAt": "number (Unix milliseconds)"
                },
                "listFilters": ["query", "favorite", "limit", "cursor"],
                "searchableFields": ["title", "description", "fragments.name", "fragments.content", "fragments.language", "tags"],
                "dateFields": ["createdAt", "updatedAt"],
                "tags": true,
                "createRequired": ["title"],
                "updateRequired": ["id"],
                "example": {
                    "title": "Fetch wrapper",
                    "description": "Fetch JSON with consistent error handling.",
                    "fragments": [{ "name": "client.ts", "content": "async function request() {}", "language": "typescript" }],
                    "tags": ["typescript"]
                }
            },
            "promptTemplates": {
                "description": "Built-in and user-owned prompt templates.",
                "fields": {
                    "id": "string",
                    "name": "string",
                    "description": "string",
                    "category": TEMPLATE_CATEGORIES.join("|"),
                    "tags": "string[]",
                    "prompt": "string",
                    "variables": "{ name, label, type: text|textarea|select, placeholder?, options?: string[], required? }[]",
                    "estimatedTokens": "number",
                    "optimizedFor": TEMPLATE_TARGETS.join("|"),
                    "author": "builtin|user",
                    "version": "string",
                    "tips": "string[]",
                    "createdAt": "number (Unix milliseconds)",
                    "updatedAt": "number (Unix milliseconds)"
                },
                "searchableFields": ["name", "description", "category", "prompt", "tags"],
                "dateFields": ["createdAt", "updatedAt"],
                "tags": true,
                "createRequired": ["name", "prompt"],
                "updateRequired": ["id"],
                "deleteConstraint": "Only user-owned templates can be deleted.",
                "example": {
                    "name": "Review PR",
                    "prompt": "Review this diff: {{diff}}",
                    "tags": ["code-review"]
                }
            },
            "apiRequests": {
                "description": "Saved API client requests. This MCP does not execute HTTP requests.",
                "fields": {
                    "id": "string",
                    "collectionId": "string|null",
                    "folderId": "string (compatibility alias for collectionId; defaults to api-requests-inbox)",
                    "folderPath": "string[] (computed from resource folder ancestry)",
                    "name": "string",
                    "method": "string",
                    "url": "string",
                    "sensitiveQueryParams": "string[] (names of query parameters with protected values)",
                    "headers": "{ key, value, enabled, sensitive? }[] (a flat header map is converted on write)",
                    "body": "string",
                    "bodyMode": "string",
                    "auth": "{ type: none } | { type: bearer, token } | { type: basic, username, password }",
                    "createdAt": "number (Unix milliseconds)",
                    "updatedAt": "number (Unix milliseconds)"
                },
                "searchableFields": ["name", "method", "url", "headers", "body"],
                "dateFields": ["createdAt", "updatedAt"],
                "tags": false,
                "createRequired": ["name", "method", "url"],
                "updateRequired": ["id"],
                "redaction": {
                    "authSecretsRedactedByDefault": !settings.api_requests_expose_secrets,
                    "redactedValue": REDACTED_AUTH_VALUE,
                    "marker": "__devdrivrRedacted",
                    "protectedFields": ["saved auth secrets", "credential headers", "credential query parameters"],
                    "searchesVisibleValues": true
                },
                "example": {
                    "name": "Get user",
                    "method": "GET",
                    "url": "https://api.example.test/users/123"
                }
            }
        },
        "supportingResources": {
            "apiCollections": {
                "description": "API request collection compatibility records for assigning saved requests.",
                "fields": {
                    "id": "string",
                    "name": "string",
                    "parentId": "string|null",
                    "sortOrder": "number",
                    "createdAt": "number (Unix milliseconds)",
                    "updatedAt": "number (Unix milliseconds)"
                },
                "tools": ["api_collections_list"]
            },
            "resourceFolders": {
                "description": "Typed hierarchical folders for notes, snippets, and API requests, with durable Trash actions.",
                "fields": {
                    "id": "string",
                    "name": "string",
                    "parentId": "string|null",
                    "kind": FOLDER_KINDS.join("|"),
                    "sortOrder": "number",
                    "defaultLanguage": "string|null",
                    "createdAt": "number (Unix milliseconds)",
                    "updatedAt": "number (Unix milliseconds)"
                },
                "tools": folders
            }
        },
        "tools": groups,
        "permissions": {
            "notes": settings.permissions.notes,
            "snippets": settings.permissions.snippets,
            "promptTemplates": settings.permissions.prompt_templates,
            "apiRequests": settings.permissions.api_requests,
        },
        "settings": {
            "host": {
                "type": "string",
                "current": settings.host,
                "constraint": "MVP binds to 127.0.0.1 only"
            },
            "port": {
                "type": "number",
                "current": settings.port,
                "constraint": "1024-65535"
            },
            "apiKey": {
                "type": "string",
                "description": "Bearer token required in Authorization header. The key is never returned by introspect."
            },
            "enabled": settings.enabled,
            "apiRequestsExposeSecrets": settings.api_requests_expose_secrets
        }
    }))
}

fn available_help_topics() -> Vec<&'static str> {
    HELP_TOPICS.to_vec()
}

fn help_payload(topic: &str, content: String) -> Value {
    json!({
        "topic": topic,
        "availableTopics": available_help_topics(),
        "content": content,
    })
}

fn help_response(topic: &str, content: String) -> McpResult {
    to_json_text(help_payload(topic, content))
}

fn mcp_url(settings: &McpSettings) -> String {
    format!("http://{}:{}/mcp", settings.host, settings.port)
}

fn help_overview(settings: &McpSettings) -> String {
    format!(
        r#"# devdrivr MCP Overview

devdrivr MCP lets CLI agents read and manage local devdrivr notes, snippets, prompt templates, and saved API client requests.

Server:
- URL: `{url}`
- Enabled in settings: `{enabled}`
- Authentication: `Authorization: Bearer $DEVDRIVR_MCP_KEY`

Primary resources:
- `notes`: markdown-compatible notes with tags, pinned state, and typed folders.
- `snippets`: reusable code or text snippets with language, typed folders, and legacy folder-name compatibility.
- `promptTemplates`: built-in and user prompt templates with variables and tips.
- `apiRequests`: saved API client requests. Requests are not executed by MCP.

Quick start:
- Search everything: `search({{"query":"react","limit":10}})`
- Search tagged snippets: `search({{"types":["snippets"],"tags":["react","hooks"]}})`
- Attach and read note images: `notes_create`, `notes_update`, and `note_assets_get`
- Sync Markdown and screenshots by stable identity: `notes_upsert`
- Inspect schemas: `introspect()`
- Count resources: `counts()`
- Fetch selected records: `multi_get({{"ids":[{{"type":"notes","id":"..."}}]}})`
- Browse folders: `resource_folders_list({{"kind":"notes"}})`
- Undo a delete: `trash_list({{}})` then `trash_restore({{"type":"notes","id":"..."}})`

Use `help({{"topic":"tools"}})` for the tool reference and `help({{"topic":"clients"}})` for CLI setup examples.
"#,
        url = mcp_url(settings),
        enabled = settings.enabled
    )
}

fn permission_for_tool(name: &str) -> &'static str {
    match name {
        "notes_upsert" => return "notes.create for new notes, notes.update for existing notes",
        "note_assets_upload" => {
            return "notes.create or notes.update for upload, notes.update for replacement"
        }
        "note_assets_get" | "note_assets_list" => return "notes.read",
        "note_assets_delete" => return "notes.delete",
        "search" | "multi_get" | "counts" | "trash_list" => return "resource-specific read",
        "trash_restore" => return "resource-specific update",
        _ => {}
    }
    let resource = if name.starts_with("resource_folders_") {
        return "kind-specific resource permission";
    } else if name.starts_with("notes_") {
        "notes"
    } else if name.starts_with("snippets_") {
        "snippets"
    } else if name.starts_with("prompt_templates_") {
        "promptTemplates"
    } else if name.starts_with("api_requests_") || name.starts_with("api_collections_") {
        "apiRequests"
    } else {
        return "none";
    };

    let action = if name.ends_with("_create") {
        "create"
    } else if name.ends_with("_update") {
        "update"
    } else if name.ends_with("_delete") {
        "delete"
    } else {
        "read"
    };

    match (resource, action) {
        ("notes", "read") => "notes.read",
        ("notes", "create") => "notes.create",
        ("notes", "update") => "notes.update",
        ("notes", "delete") => "notes.delete",
        ("snippets", "read") => "snippets.read",
        ("snippets", "create") => "snippets.create",
        ("snippets", "update") => "snippets.update",
        ("snippets", "delete") => "snippets.delete",
        ("promptTemplates", "read") => "promptTemplates.read",
        ("promptTemplates", "create") => "promptTemplates.create",
        ("promptTemplates", "update") => "promptTemplates.update",
        ("promptTemplates", "delete") => "promptTemplates.delete",
        ("apiRequests", "read") => "apiRequests.read",
        ("apiRequests", "create") => "apiRequests.create",
        ("apiRequests", "update") => "apiRequests.update",
        ("apiRequests", "delete") => "apiRequests.delete",
        _ => "none",
    }
}

fn tool_pitfall(name: &str) -> &'static str {
    match name {
        "search" => "Use `types` and `tags` to reduce result volume; `limit` defaults to 50 and is capped at 500.",
        "multi_get" => "Maximum 100 IDs per call; missing IDs are returned per item instead of failing the whole call.",
        "introspect" => "Use this for machine-readable schemas; use `help` for workflow guidance.",
        "counts" => "Counts only returns resources allowed by current read permissions unless a denied type is explicitly requested.",
        "help" => "The API key is never returned; copy it from Settings > MCP.",
        "prompt_templates_delete" => "Built-in templates cannot be deleted. Update a built-in to create a user-owned copy.",
        "trash_list" => "Prompt templates are deleted outright and never appear in Trash.",
        "trash_restore" => "Restoring requires update permission. A live note holding the same externalKey prevents the restore.",
        "notes_list" => "Pass includeContent: true for full Markdown. Use overdue: true for unfinished tasks due before today on the devdrivr computer.",
        "snippets_list" => "Pass favorite: true to list only favorites.",
        "notes_upsert" => "Use an exact inline image destination for each assets.ref and reuse externalKey on later syncs.",
        "note_assets_get" => "Pass the UUID after devdrivr-asset: in note Markdown to read the original image.",
        "note_assets_delete" => "A reference from either a live or trashed note prevents deletion.",
        "api_requests_list" | "api_requests_get" => {
            "Protected auth, header, and query values are redacted unless secret exposure is enabled."
        }
        "api_requests_create" | "api_requests_update" => {
            "This saves the request definition only; it does not execute the HTTP request."
        }
        "resource_folders_move" => "The parent must have the same kind and cannot be this folder or a descendant.",
        "resource_folders_update" => "Use resource_folders_trash to move a folder and its contents to Trash.",
        "resource_folders_permanent_delete" => "Only folders already in Trash can be permanently deleted.",
        _ => "Check required permissions and use IDs returned by search or list tools.",
    }
}

fn schema_parameter_summary(schema: &Value) -> String {
    let properties = schema
        .get("properties")
        .and_then(Value::as_object)
        .or_else(|| {
            schema
                .get("$defs")
                .and_then(Value::as_object)
                .and_then(|defs| {
                    defs.values()
                        .find_map(|def| def.get("properties")?.as_object())
                })
        });
    let Some(properties) = properties else {
        return "none".to_string();
    };
    let required = schema
        .get("required")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(Value::as_str).collect::<Vec<_>>())
        .unwrap_or_default();

    let mut fields = properties
        .keys()
        .map(|name| {
            if required.iter().any(|required| required == name) {
                format!("{name} (required)")
            } else {
                format!("{name} (optional)")
            }
        })
        .collect::<Vec<_>>();
    fields.sort();
    if fields.is_empty() {
        "none".to_string()
    } else {
        fields.join(", ")
    }
}

fn help_tools_from_router(tool_router: &ToolRouter<DevdrivrMcpService>) -> String {
    let mut content = String::from(
        "# devdrivr MCP Tool Reference\n\nUse `introspect()` for full machine-readable resource schemas. The list below is generated from the active MCP tool router.\n\n",
    );

    for tool in tool_router.list_all() {
        let name = tool.name.as_ref();
        let schema = tool.schema_as_json_value();
        let description = tool.description.as_deref().unwrap_or("No description.");
        content.push_str(&format!(
            "## `{name}`\n- Description: {description}\n- Parameters: {params}\n- Required permission: `{permission}`\n- Common pitfall: {pitfall}\n\n",
            params = schema_parameter_summary(&schema),
            permission = permission_for_tool(name),
            pitfall = tool_pitfall(name)
        ));
    }

    content
}

fn help_workflows() -> String {
    r#"# devdrivr MCP Workflows

## Find React snippets tagged hooks
1. Call `search({"types":["snippets"],"query":"react","tags":["hooks"],"limit":20})`.
2. Use `multi_get` for the IDs that need full content.
3. If no results appear, retry with fewer tags or use `snippets_list({"query":"react"})`.

## Gather context for an agent task
1. Call `counts()` to understand data volume.
2. Call `search({"query":"<topic>","limit":20})`.
3. Call `multi_get` for selected IDs.
4. Quote IDs in any proposed update so the user can review exact targets.

## Create or update resources
1. Confirm the matching create/update permission is enabled.
2. Use `*_create` for new records or `*_update` with an existing ID.
3. For prompt templates, updating a built-in creates a user copy.
4. For API requests, remember MCP saves definitions but does not execute HTTP calls.

## Organize resources with folders
1. Call `resource_folders_list({"kind":"notes"})` (or `snippets` / `apiRequests`) to get typed folder IDs.
2. Create folders with `resource_folders_create`, then pass their ID as `folderId` when creating or updating a resource.
3. Use `resource_folders_move` only with a parent of the same kind; cycles are rejected.
4. `folderPath` is returned as an ordered array of folder names. Snippet `folder` and API request `collectionId` remain compatibility aliases.

## Share prompt templates
1. Call `prompt_templates_list({"query":"<topic>"})`.
2. Call `prompt_templates_get` for selected IDs.
3. On the target machine, recreate user-owned templates with `prompt_templates_create`.

## Debug connection issues
1. Verify devdrivr is open and MCP is enabled in Settings > MCP.
2. Confirm the MCP URL and port shown by `help({"topic":"clients"})`.
3. Export `DEVDRIVR_MCP_KEY` from the key shown in Settings > MCP.
4. Restart the MCP client after changing permissions or the key.

### Sync a folder of guides

1. Assign each guide a stable `externalKey` and keep its source Markdown and screenshots together.
2. Call `notes_upsert` with up to 100 items. Include `folder: "Work/Guides"` and an `assets` entry with the exact image destination as `ref` and either base64 `data` or an absolute server-local `path`. Missing folders require `notes.create`.
3. Reuse the same keys and refs on later runs. Read each result's status and ID. To fetch a guide's current version or content, use `notes_list({ "externalKey": "guide-key" })` and `notes_get`.
4. For a one-off note, pass the same `assets` input to `notes_create` or `notes_update`. For a standalone image, call `note_assets_upload` and use the returned `devdrivr-asset:<uuid>` URL in Markdown. Replacing existing image bytes under a stable key requires `notes.update`.
5. To view an existing image, pass the UUID from the Markdown destination or `note_assets_list` to `note_assets_get`. The result contains one MCP image block, up to 10 MiB before base64 encoding. `note_assets_list` reports note references including Trash, and `note_assets_delete` requires the image to be unreferenced.

Notes render CommonMark with GFM tables, strikethrough, autolinks and task lists. Raw HTML is discarded and output is sanitized. Place an italic line below an image for a caption.
"#
    .to_string()
}

fn help_permissions(settings: &McpSettings) -> String {
    format!(
        r#"# devdrivr MCP Permissions

Default posture is read-only:
- `notes.read`
- `snippets.read`
- `promptTemplates.read`
- `apiRequests.read`

Current permissions:
```json
{permissions}
```

Write access:
1. Open devdrivr > Settings > MCP > Permissions.
2. Enable create, update, or delete for the resource type.
3. Apply settings or restart MCP.
4. Restart the MCP client if it caches tool context.

API request secrets:
- Saved auth and protected header and query values are redacted by default.
- Mark a custom header with `sensitive: true` or list custom query names in `sensitiveQueryParams`.
- Current `apiRequestsExposeSecrets`: `{expose_secrets}`.
- Redacted values use `{redacted}`. The auth object also includes `__devdrivrRedacted: true`.
- The MCP API key itself is never returned by help or introspection.
"#,
        permissions = serde_json::to_string_pretty(&settings.permissions)
            .unwrap_or_else(|_| "{}".to_string()),
        expose_secrets = settings.api_requests_expose_secrets,
        redacted = REDACTED_AUTH_VALUE
    )
}

fn help_errors() -> String {
    r#"# devdrivr MCP Error Reference

- `UNAUTHORIZED`: API key missing or incorrect. Copy the key from Settings > MCP and send `Authorization: Bearer $DEVDRIVR_MCP_KEY`.
- `PERMISSION_DENIED`: Current MCP permissions do not allow the action. Enable the permission in Settings > MCP > Permissions.
- `RESOURCE_NOT_FOUND`: The ID does not exist for that resource type. Use `search`, `multi_get`, or a list tool to find current IDs.
- `INVALID_ARGUMENT`: A parameter is invalid, such as an empty `types` array or invalid `limit`.
- `RESOURCE_LIMIT`: An argument is too large. Split the content or send fewer items per call.
- `CONFLICT`: The record changed since you read it. Read it again and retry against its `updatedAt`.
- `TIMEOUT`: The tool did not finish in time. Retry with a smaller `limit` or a narrower filter.
- `UNSUPPORTED_RESOURCE_TYPE`: Use one of `notes`, `snippets`, `promptTemplates`, or `apiRequests`.
- `BATCH_TOO_LARGE`: Split `multi_get` into batches of 100 IDs or fewer.
- `DATABASE_ERROR`: devdrivr could not read or write the local SQLite database. Restart devdrivr and check logs.
- `BUILTIN_TEMPLATE_DELETE_DENIED`: Built-in prompt templates cannot be deleted. Update one to create a user-owned copy.

Most MCP errors include structured `data.code` and `data.suggestions` so agents can explain the fix without guessing.
"#
    .to_string()
}

fn help_schema(settings: &McpSettings) -> String {
    format!(
        r#"# devdrivr MCP Schema and Limits

Use `introspect()` for complete resource fields, examples, permissions, and redaction metadata.

Primary resource types:
- Behavior change: `notes_list` omits `content` by default and returns `contentLength` in bytes. Use `includeContent: true`, `notes_get` or `multi_get` for full content. Filter by `folderId` or `folder` (path), `tag`, `externalKey` and `query`.
- `notes`: fields include `id`, `externalKey`, `title`, `content`, `color`, `pinned`, `folderId`, `folderPath`, `tags`, optional `taskStatus`, `taskPriority`, `taskDueDate`, `createdAt`, `updatedAt`.
- `snippets`: fields include `id`, `title`, Markdown `description`, ordered `fragments`, legacy primary `content`/`language`, `folderId`, `folderPath`, legacy `folder`, `tags`, `createdAt`, `updatedAt`.
- `promptTemplates`: fields include `id`, `name`, `prompt`, `variables`, `author`, `tags`, `estimatedTokens`, `createdAt`, `updatedAt`.
- `apiRequests`: fields include `id`, `folderId`, `folderPath`, legacy `collectionId`, `name`, `method`, `url`, `headers`, `body`, `bodyMode`, `auth`.

Limits:
- Search and list default to `{default_results}` results and cap at `{max_results}`.
- List responses carry `total`, `limit` and `hasMore`. Raise `limit` when `hasMore` is true.
- `multi_get` accepts at most `{max_multi_get}` IDs.
- A request body is capped at 64 MiB. A single text field is capped at 1 MiB, except for base64 image data in `note_assets_upload` and in `assets` on note writes (10 MiB decoded per image).
- A list field accepts at most `{max_items}` items. A tool call is cancelled after `{tool_timeout}`s.
- Update and delete accept `expectedUpdatedAt`. Send the `updatedAt` you read to be told about a
  concurrent edit instead of overwriting it.
- Supported port range in the UI: 1024-65535.
- Current endpoint: `{url}`.
- API request auth supports `none`, `bearer`, and `basic`.
- Prompt estimated tokens are approximately `ceil(chars / 4)`.
"#,
        default_results = DEFAULT_RESULT_LIMIT,
        max_results = MAX_RESULT_LIMIT,
        max_multi_get = MAX_MULTI_GET,
        max_items = MAX_ARRAY_ITEMS,
        tool_timeout = TOOL_TIMEOUT.as_secs(),
        url = mcp_url(settings)
    )
}

fn help_clients(settings: &McpSettings) -> String {
    format!(
        r#"# devdrivr MCP Client Setup

Set the API key from devdrivr Settings > MCP:
```bash
export DEVDRIVR_MCP_KEY="copy-from-devdrivr-settings"
```

Codex CLI:
```bash
codex mcp add devdrivr --url {url} --bearer-token-env-var DEVDRIVR_MCP_KEY
```

Claude Code:
```bash
claude mcp add --transport http devdrivr {url} --header "Authorization: Bearer $DEVDRIVR_MCP_KEY"
```

Verify connection:
```text
Ask your agent: "Use devdrivr MCP to search for notes about Rust."
```

Disconnect examples:
```bash
codex mcp remove devdrivr
claude mcp remove devdrivr
```

Do not paste the raw API key into prompts. Keep it in `DEVDRIVR_MCP_KEY` or your MCP client's secret storage.
"#,
        url = mcp_url(settings)
    )
}

#[cfg(test)]
mod tests {
    use crate::mcp::types::McpPermissions;

    use super::*;

    fn permissions(read: bool, create: bool, update: bool, delete: bool) -> ResourcePermissions {
        ResourcePermissions {
            read,
            create,
            update,
            delete,
        }
    }

    fn test_settings() -> McpSettings {
        McpSettings {
            enabled: true,
            host: "127.0.0.1".to_string(),
            port: 17347,
            api_key: "raw-test-api-key".to_string(),
            permissions: McpPermissions {
                notes: permissions(true, false, false, false),
                snippets: permissions(true, false, false, false),
                prompt_templates: permissions(true, false, false, false),
                api_requests: permissions(true, false, false, false),
            },
            api_requests_expose_secrets: false,
        }
    }

    #[test]
    fn help_topic_defaults_to_overview_and_rejects_unknown_topics() {
        assert_eq!(normalize_help_topic(None).unwrap(), "overview");
        assert_eq!(normalize_help_topic(Some(" Tools ")).unwrap(), "tools");

        let err = normalize_help_topic(Some("bookmarks")).expect_err("unknown topic should fail");
        let data = err.data.expect("error data");
        assert_eq!(data["code"], "INVALID_ARGUMENT");
        assert_eq!(data["argument"], "topic");
        assert!(data["suggestions"]
            .as_array()
            .is_some_and(|items| !items.is_empty()));
    }

    #[test]
    fn help_payload_includes_available_topics_and_content() {
        let payload = help_payload("overview", "content".to_string());

        assert_eq!(payload["topic"], "overview");
        assert_eq!(payload["content"], "content");
        assert_eq!(
            payload["availableTopics"].as_array().expect("topics").len(),
            HELP_TOPICS.len()
        );
    }

    #[test]
    fn help_tools_includes_registered_discovery_tools() {
        let content = help_tools_from_router(&DevdrivrMcpService::tool_router());

        assert!(content.contains("`help`"));
        assert!(content.contains("`search`"));
        assert!(content.contains("`multi_get`"));
        assert!(content.contains("`introspect`"));
        assert!(content.contains("`counts`"));
        assert!(content.contains("`resource_folders_list`"));
        assert!(content.contains("`resource_folders_move`"));
        assert!(content.contains("`resource_folders_trash`"));
        assert!(content.contains("`resource_folders_restore`"));
        assert!(content.contains("`resource_folders_permanent_delete`"));
        assert!(content.contains("`resource_folders_empty_trash`"));
    }

    #[test]
    fn introspection_lists_every_registered_tool() {
        let router = DevdrivrMcpService::tool_router();
        let result = render_introspection(test_settings(), &router).unwrap();
        let payload = result.structured_content.unwrap();
        let names = payload["tools"]
            .as_object()
            .unwrap()
            .values()
            .flat_map(|group| group.as_array().unwrap())
            .filter_map(Value::as_str)
            .collect::<std::collections::BTreeSet<_>>();
        let registered = router.list_all();
        let expected = registered.iter().map(|tool| tool.name.as_ref()).collect();
        assert_eq!(names, expected);
    }

    #[test]
    fn help_clients_uses_env_var_without_revealing_api_key() {
        let settings = test_settings();
        let content = help_clients(&settings);

        assert!(content.contains("DEVDRIVR_MCP_KEY"));
        assert!(content.contains("http://127.0.0.1:17347/mcp"));
        assert!(!content.contains(&settings.api_key));
    }

    #[test]
    fn help_errors_lists_current_structured_error_codes() {
        let content = help_errors();

        for code in [
            "UNAUTHORIZED",
            "PERMISSION_DENIED",
            "RESOURCE_NOT_FOUND",
            "INVALID_ARGUMENT",
            "UNSUPPORTED_RESOURCE_TYPE",
            "BATCH_TOO_LARGE",
            "DATABASE_ERROR",
            "BUILTIN_TEMPLATE_DELETE_DENIED",
        ] {
            assert!(content.contains(code), "missing {code}");
        }
    }

    #[test]
    fn help_topics_all_return_non_empty_content() {
        let settings = test_settings();
        let tools = DevdrivrMcpService::tool_router();

        for topic in HELP_TOPICS {
            let content = match topic {
                "overview" => help_overview(&settings),
                "tools" => help_tools_from_router(&tools),
                "workflows" => help_workflows(),
                "permissions" => help_permissions(&settings),
                "errors" => help_errors(),
                "schema" => help_schema(&settings),
                "clients" => help_clients(&settings),
                _ => unreachable!(),
            };
            assert!(!content.trim().is_empty(), "{topic} should not be empty");
        }
    }
}
