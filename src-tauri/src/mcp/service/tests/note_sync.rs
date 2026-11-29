use super::*;
use base64::{engine::general_purpose::STANDARD, Engine};
use rmcp::{model::CallToolRequestParams, ServiceExt};
use std::{fs, path::PathBuf};

struct Files(PathBuf);

impl Files {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("devdrivr-note-sync-{}", Uuid::new_v4()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Files {
    fn drop(&mut self) {
        if let Ok(entries) = fs::read_dir(&self.0) {
            for entry in entries.flatten() {
                let _ = fs::remove_file(entry.path());
            }
        }
        let _ = fs::remove_dir(&self.0);
    }
}

const PNG: &[u8] = b"\x89PNG\r\n\x1a\nexample";
const GIF: &[u8] = b"GIF89aexample";

async fn service() -> DevdrivrMcpService {
    service_with(all_permissions(resource_permissions(
        true, true, true, true,
    )))
    .await
}

fn args<T: serde::de::DeserializeOwned>(value: Value) -> Parameters<T> {
    Parameters(serde_json::from_value(value).unwrap())
}

async fn upload(service: &DevdrivrMcpService, input: Value) -> Value {
    result_json(&service.note_assets_upload(args(input)).await.unwrap())
}

async fn upsert(service: &DevdrivrMcpService, items: Value) -> Value {
    result_json(
        &service
            .notes_upsert(args(json!({"items": items})))
            .await
            .unwrap(),
    )["results"]
        .clone()
}

#[tokio::test]
async fn creates_updates_and_reads_note_images_through_mcp() {
    let files = Files::new();
    let mut service = service().await;
    service.test_asset_directory = Some(files.0.clone());
    let (server_io, client_io) = tokio::io::duplex(4096);
    let (server, client) = tokio::join!(service.clone().serve(server_io), ().serve(client_io));
    let server = server.unwrap();
    let client = client.unwrap();
    let call = |name: &'static str, arguments: Value| {
        client.call_tool(
            CallToolRequestParams::new(name).with_arguments(arguments.as_object().unwrap().clone()),
        )
    };

    let tools = client.list_all_tools().await.unwrap();
    assert!(tools.iter().any(|tool| tool.name == "note_assets_get"));

    // A file imported by the desktop uses the same storage with a randomly assigned ID.
    let desktop_id = Uuid::new_v4().to_string();
    fs::write(files.0.join(format!("{desktop_id}.png")), PNG).unwrap();
    let image = call("note_assets_get", json!({"id": desktop_id}))
        .await
        .unwrap();
    assert_eq!(image.content[0].as_image().unwrap().mime_type, "image/png");
    assert_eq!(
        STANDARD
            .decode(&image.content[0].as_image().unwrap().data)
            .unwrap(),
        PNG
    );

    // Go beyond the ordinary 1 MiB argument limit to exercise the asset budget on the router.
    let mut large_gif = GIF.to_vec();
    large_gif.resize(crate::note_assets::MAX_ASSET_BYTES, 0);
    let created = result_json(
        &call(
            "notes_create",
            json!({
                "content": "![Screen](screen.gif \"Overview\")",
                "assets": [{"ref": "screen.gif", "data": STANDARD.encode(&large_gif)}]
            }),
        )
        .await
        .unwrap(),
    );
    let content = created["record"]["content"].as_str().unwrap();
    let image_id = content
        .strip_prefix("![Screen](devdrivr-asset:")
        .and_then(|value| value.strip_suffix(" \"Overview\")"))
        .unwrap();
    let image = call("note_assets_get", json!({"id": image_id}))
        .await
        .unwrap();
    let image = image.content[0].as_image().unwrap();
    assert_eq!(image.mime_type, "image/gif");
    assert_eq!(STANDARD.decode(&image.data).unwrap(), large_gif);

    let updated = result_json(
        &call(
            "notes_update",
            json!({
                "id": created["id"],
                "expectedUpdatedAt": created["record"]["updatedAt"],
                "content": "![Updated](updated.png)",
                "assets": [{"ref": "updated.png", "data": STANDARD.encode(PNG)}]
            }),
        )
        .await
        .unwrap(),
    );
    assert!(updated["record"]["content"]
        .as_str()
        .unwrap()
        .starts_with("![Updated](devdrivr-asset:"));

    client.cancel().await.unwrap();
    server.waiting().await.unwrap();
}

#[tokio::test]
async fn image_read_enforces_permission_valid_ids_and_size() {
    let files = Files::new();
    let mut service = service().await;
    service.test_asset_directory = Some(files.0.clone());
    let id = Uuid::new_v4().to_string();
    let get = |id: &str| service.note_assets_get(args(json!({"id": id})));

    assert_eq!(
        get("../screen.png").await.unwrap_err().data.unwrap()["code"],
        "INVALID_ARGUMENT"
    );
    assert_eq!(
        get(&id).await.unwrap_err().data.unwrap()["code"],
        "RESOURCE_NOT_FOUND"
    );

    let mut oversized = PNG.to_vec();
    oversized.resize(crate::note_assets::MAX_ASSET_BYTES + 1, 0);
    fs::write(files.0.join(format!("{id}.png")), oversized).unwrap();
    assert_eq!(
        get(&id).await.unwrap_err().data.unwrap()["code"],
        "ASSET_STORAGE_ERROR"
    );

    service.settings.write().await.permissions.notes.read = false;
    let denied = get(&id).await.unwrap_err().data.unwrap();
    assert_eq!(denied["code"], "PERMISSION_DENIED");
    assert_eq!(denied["action"], "read");
}

#[tokio::test]
async fn image_read_waits_for_pending_mcp_replacement() {
    use crate::note_assets::{AssetWrites, PreparedAsset};

    let files = Files::new();
    let mut service = service().await;
    service.test_asset_directory = Some(files.0.clone());
    let uploaded = upload(
        &service,
        json!({"data": STANDARD.encode(PNG), "key": "screen"}),
    )
    .await;
    let transaction = service.pool.begin_with("BEGIN IMMEDIATE").await.unwrap();
    let mut writes = AssetWrites::new(files.0.clone());
    writes
        .write(PreparedAsset::new(&files.0, GIF.to_vec(), Some("screen")).unwrap())
        .unwrap();

    let read = service.note_assets_get(args(json!({"id": uploaded["assetId"]})));
    tokio::pin!(read);
    assert!(tokio::time::timeout(Duration::from_millis(25), &mut read)
        .await
        .is_err());

    drop(writes);
    transaction.rollback().await.unwrap();
    let image = read.await.unwrap();
    assert_eq!(image.content[0].as_image().unwrap().mime_type, "image/png");
}

#[tokio::test]
async fn create_only_clients_can_retry_but_cannot_overwrite_keyed_images() {
    let files = Files::new();
    let mut service = service().await;
    service.test_asset_directory = Some(files.0.clone());
    service.settings.write().await.permissions.notes.update = false;
    let original = json!({"key": "shared", "data": STANDARD.encode(PNG)});
    let uploaded = upload(&service, original.clone()).await;
    assert_eq!(
        upload(&service, original).await["assetId"],
        uploaded["assetId"]
    );
    let attempted = json!({"key": "shared", "data": STANDARD.encode(GIF)});
    let denied = service
        .note_assets_upload(args(attempted.clone()))
        .await
        .unwrap_err()
        .data
        .unwrap();
    assert_eq!(denied["action"], "update");

    let mut asset = attempted;
    asset["ref"] = json!("screen.gif");
    let create = service.notes_create(args(
        json!({"content": "![Screen](screen.gif)", "assets": [asset.clone()]}),
    ));
    assert_eq!(create.await.unwrap_err().data.unwrap()["action"], "update");
    let result = upsert(
        &service,
        json!([{
            "externalKey": "new-note",
            "content": "![Screen](screen.gif)",
            "assets": [asset]
        }]),
    )
    .await;
    assert_eq!(result[0]["status"], "error");
    assert!(result[0]["error"]
        .as_str()
        .unwrap()
        .contains("notes.update"));
    assert_eq!(
        fs::read(
            files
                .0
                .join(format!("{}.png", uploaded["assetId"].as_str().unwrap()))
        )
        .unwrap(),
        PNG
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM notes")
            .fetch_one(&service.pool)
            .await
            .unwrap(),
        0
    );
}

#[tokio::test]
async fn failed_note_create_rolls_back_imported_assets() {
    let files = Files::new();
    let mut service = service().await;
    service.test_asset_directory = Some(files.0.clone());
    service
        .notes_create(args(json!({"externalKey": "already-used"})))
        .await
        .unwrap();
    let result = service
        .notes_create(args(json!({
            "externalKey": "already-used",
            "content": "![Screen](screen.png)",
            "assets": [{"ref": "screen.png", "data": STANDARD.encode(PNG)}]
        })))
        .await;
    assert!(result.is_err());
    assert_eq!(fs::read_dir(&files.0).unwrap().count(), 0);
}

#[tokio::test]
async fn uploads_validates_and_replaces_keyed_assets_by_data_and_path() {
    let mut service = service().await;
    let files = Files::new();
    service.test_asset_directory = Some(files.0.clone());
    {
        let mut settings = service.settings.write().await;
        settings.permissions.notes.create = false;
    }
    let first = upload(
        &service,
        json!({"data": STANDARD.encode(PNG), "key": "guide#image", "filename": "wrong.gif"}),
    )
    .await;
    let id = first["assetId"].as_str().unwrap();
    assert_eq!(Uuid::parse_str(id).unwrap().get_version_num(), 5);
    assert_eq!(first["url"], format!("devdrivr-asset:{id}"));
    assert_eq!(first["mimeType"], "image/png");
    assert_eq!(first["size"], PNG.len());
    assert_eq!(first["replaced"], false);

    let path = files.0.join("source.bin");
    fs::write(&path, GIF).unwrap();
    let second = upload(&service, json!({"path": path, "key": "guide#image"})).await;
    assert_eq!(second["assetId"], id);
    assert_eq!(second["replaced"], true);
    assert_eq!(second["mimeType"], "image/gif");
    assert!(!files.0.join(format!("{id}.png")).exists());
    assert_eq!(fs::read(files.0.join(format!("{id}.gif"))).unwrap(), GIF);
    let random = upload(&service, json!({"data": STANDARD.encode(PNG)})).await;
    assert_eq!(
        Uuid::parse_str(random["assetId"].as_str().unwrap())
            .unwrap()
            .get_version_num(),
        4
    );
    assert!(service
        .note_assets_upload(args(json!({"data": "aGVsbG8="})))
        .await
        .unwrap_err()
        .message
        .contains("Only PNG"));
    assert!(service
        .note_assets_upload(args(json!({"data": "", "path": path})))
        .await
        .unwrap_err()
        .message
        .contains("exactly one"));
    assert!(service
        .note_assets_upload(args(json!({"path": "relative.png"})))
        .await
        .unwrap_err()
        .message
        .contains("absolute"));
}

#[tokio::test]
async fn accepts_the_full_decoded_image_limit() {
    let mut service = service().await;
    let files = Files::new();
    service.test_asset_directory = Some(files.0.clone());
    let mut image = PNG.to_vec();
    image.resize(crate::note_assets::MAX_ASSET_BYTES, 0);
    let uploaded = upload(&service, json!({"data": STANDARD.encode(&image)})).await;
    assert_eq!(uploaded["size"], image.len());
    image.push(0);
    let error = service
        .note_assets_upload(args(json!({"data": STANDARD.encode(&image)})))
        .await
        .unwrap_err();
    assert!(error.message.contains("10 MiB"));
}

#[tokio::test]
async fn lists_references_and_refuses_to_delete_an_asset_in_trash() {
    let mut service = service().await;
    let files = Files::new();
    service.test_asset_directory = Some(files.0.clone());
    let image = upload(&service, json!({"data": STANDARD.encode(PNG)})).await;
    let orphan = upload(&service, json!({"data": STANDARD.encode(PNG)})).await;
    let note = result_json(
        &service
            .notes_create(args(json!({
                "content": format!("![image]({})", image["url"].as_str().unwrap())
            })))
            .await
            .unwrap(),
    );
    service
        .notes_delete(args(json!({"id": note["id"]})))
        .await
        .unwrap();

    let response = service.note_assets_list(args(json!({}))).await.unwrap();
    let listed = result_json(&response);
    let asset = listed["assets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|asset| asset["id"] == image["assetId"])
        .unwrap();
    assert_eq!(asset["referencedBy"], json!([note["id"]]));
    let unreferenced = result_json(
        &service
            .note_assets_list(args(json!({"unreferencedOnly": true})))
            .await
            .unwrap(),
    );
    assert_eq!(unreferenced["total"], 1);
    assert_eq!(unreferenced["assets"][0]["id"], orphan["assetId"]);
    let error = service
        .note_assets_delete(args(json!({"id": image["assetId"]})))
        .await
        .unwrap_err();
    assert!(error.message.contains(note["id"].as_str().unwrap()));
    let deleted = service
        .note_assets_delete(args(json!({"id": orphan["assetId"]})))
        .await
        .unwrap();
    assert_eq!(result_json(&deleted)["deleted"], true);
}

#[tokio::test]
async fn upsert_is_idempotent_and_rewrites_only_inline_image_destinations() {
    let mut service = service().await;
    let files = Files::new();
    service.test_asset_directory = Some(files.0.clone());
    let inputs = json!([{
        "externalKey": "guide",
        "title": "Guide",
        "folder": "Work/Guides",
        "tags": ["docs"],
        "content": "![img](screen.png) ![second [part]](<screen.png> \"Preview\") [link](screen.png) `![code](screen.png)` [[note:other|Other]]",
        "assets": [{"ref": "screen.png", "data": STANDARD.encode(PNG)}],
    }]);
    let created = upsert(&service, inputs.clone()).await;
    assert_eq!(created[0]["status"], "created", "{created}");
    let id = &created[0]["id"];
    let unchanged = upsert(&service, inputs).await;
    assert_eq!(unchanged[0]["status"], "unchanged", "{unchanged}");
    assert_eq!(unchanged[0]["id"], *id);
    assert_eq!(unchanged[0]["updatedAt"], created[0]["updatedAt"]);

    let updated = upsert(&service, json!([
        {"externalKey": "bad", "folder": "Failed/Nested", "content": "`![code](unused.png)`", "assets": [{"ref": "unused.png", "data": STANDARD.encode(PNG)}]},
        {"externalKey": 123},
        {"externalKey": "guide", "title": "Revised", "expectedUpdatedAt": created[0]["updatedAt"]},
        {"externalKey": "guide", "title": "Stale", "expectedUpdatedAt": created[0]["updatedAt"]},
    ])).await;
    assert_eq!(updated[0]["status"], "error");
    assert!(updated[0]["error"].as_str().unwrap().contains("unused.png"));
    assert_eq!(updated[0]["errorDetails"]["code"], "INVALID_ARGUMENT");
    assert_eq!(updated[0]["errorDetails"]["argument"], "assets.ref");
    assert_eq!(updated[1]["status"], "error");
    assert_eq!(updated[1]["errorDetails"]["argument"], "items");
    assert_eq!(updated[2]["status"], "updated", "{updated}");
    assert_eq!(updated[2]["id"], *id);
    assert!(updated[2]["updatedAt"].as_i64().unwrap() > created[0]["updatedAt"].as_i64().unwrap());
    assert!(updated[3]["error"]
        .as_str()
        .unwrap()
        .contains("not at the expected"));
    assert_eq!(updated[3]["errorDetails"]["code"], "CONFLICT");
    assert_eq!(
        updated[3]["errorDetails"]["expectedUpdatedAt"],
        created[0]["updatedAt"]
    );
    assert_eq!(
        updated[3]["errorDetails"]["actualUpdatedAt"],
        updated[2]["updatedAt"]
    );
    assert!(updated[3]["errorDetails"]["suggestions"].is_array());
    assert!(updated[3]["errorDetails"]["rpcCode"].is_i64());
    let failed_folder =
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM resource_folders WHERE name = 'Failed'")
            .fetch_one(&service.pool)
            .await
            .unwrap();
    assert_eq!(failed_folder, 0);

    let note = result_json(&service.notes_get(args(json!({"id": id}))).await.unwrap());
    assert_eq!(note["folderPath"], json!(["Work", "Guides"]));
    assert_eq!(note["tags"], json!(["docs"]));
    assert_eq!(note["title"], "Revised");
    let asset = result_json(&service.note_assets_list(args(json!({}))).await.unwrap());
    let url = asset["assets"][0]["url"].as_str().unwrap();
    assert_eq!(note["content"], format!(
        "![img]({url}) ![second [part]](<{url}> \"Preview\") [link](screen.png) `![code](screen.png)` [[note:other|Other]]"
    ));
    let linked = sqlx::query_scalar::<_, String>(
        "SELECT target_id FROM note_links WHERE source_note_id = $1",
    )
    .bind(id.as_str().unwrap())
    .fetch_one(&service.pool)
    .await
    .unwrap();
    assert_eq!(linked, "other");
}

async fn sync_note(service: &DevdrivrMcpService, result: &Value) -> Value {
    result_json(
        &service
            .notes_get(args(json!({"id": result["id"]})))
            .await
            .unwrap(),
    )
}

fn sync_item(external_key: &str, reference: &str, bytes: &[u8]) -> Value {
    json!({
        "externalKey": external_key,
        "content": format!("![image]({reference})"),
        "assets": [{"ref": reference, "data": STANDARD.encode(bytes)}]
    })
}

fn single_asset_id(note: &Value) -> &str {
    note["content"]
        .as_str()
        .unwrap()
        .strip_prefix("![image](devdrivr-asset:")
        .unwrap()
        .strip_suffix(')')
        .unwrap()
}

#[tokio::test]
async fn image_only_upsert_advances_version_and_identical_retry_is_unchanged() {
    let mut service = service().await;
    let files = Files::new();
    service.test_asset_directory = Some(files.0.clone());
    let first = upsert(&service, json!([sync_item("guide", "screen.png", PNG)])).await;
    let original = sync_note(&service, &first[0]).await;
    let mut replacement = sync_item("guide", "screen.png", GIF);
    replacement["expectedUpdatedAt"] = first[0]["updatedAt"].clone();

    let updated = upsert(&service, json!([replacement.clone()])).await;
    assert_eq!(updated[0]["status"], "updated");
    assert!(updated[0]["updatedAt"].as_i64() > first[0]["updatedAt"].as_i64());
    let current = sync_note(&service, &updated[0]).await;
    assert_eq!(current["content"], original["content"]);
    let id = single_asset_id(&current);
    assert_eq!(fs::read(files.0.join(format!("{id}.gif"))).unwrap(), GIF);
    assert!(!files.0.join(format!("{id}.png")).exists());

    let stale = upsert(&service, json!([replacement.clone()])).await;
    assert_eq!(stale[0]["errorDetails"]["code"], "CONFLICT");
    replacement["expectedUpdatedAt"] = updated[0]["updatedAt"].clone();
    let retried = upsert(&service, json!([replacement])).await;
    assert_eq!(retried[0]["status"], "unchanged");
    assert_eq!(retried[0]["updatedAt"], updated[0]["updatedAt"]);
}

#[tokio::test]
async fn retry_with_a_shared_explicit_key_compares_the_final_image_bytes() {
    let mut service = service().await;
    let files = Files::new();
    service.test_asset_directory = Some(files.0.clone());
    let input = json!([{
        "externalKey": "guide",
        "content": "![first](first.png) ![second](second.png)",
        "assets": [
            {"ref": "first.png", "key": "shared", "data": STANDARD.encode(PNG)},
            {"ref": "second.png", "key": "shared", "data": STANDARD.encode(GIF)},
        ]
    }]);
    let first = upsert(&service, input.clone()).await;
    assert_eq!(first[0]["status"], "created");
    let retry = upsert(&service, input).await;
    assert_eq!(retry[0]["status"], "unchanged");
    assert_eq!(retry[0]["updatedAt"], first[0]["updatedAt"]);
}

#[tokio::test]
async fn automatic_image_identity_isolated_from_other_notes_and_explicit_keys() {
    let mut service = service().await;
    let files = Files::new();
    service.test_asset_directory = Some(files.0.clone());
    let explicit = upload(
        &service,
        json!({"key": "a#b#c.png", "data": STANDARD.encode(PNG)}),
    )
    .await;
    let results = upsert(
        &service,
        json!([
            sync_item("a#b", "c.png", PNG),
            sync_item("a", "b#c.png", GIF),
        ]),
    )
    .await;
    let first = sync_note(&service, &results[0]).await;
    let second = sync_note(&service, &results[1]).await;
    assert_ne!(single_asset_id(&first), single_asset_id(&second));
    assert_ne!(
        single_asset_id(&first),
        explicit["assetId"].as_str().unwrap()
    );
    assert_ne!(
        single_asset_id(&second),
        explicit["assetId"].as_str().unwrap()
    );

    service
        .notes_delete(args(json!({"id": first["id"]})))
        .await
        .unwrap();
    let created = upsert(&service, json!([sync_item("a#b", "c.png", GIF)])).await;
    let recreated = sync_note(&service, &created[0]).await;
    assert_ne!(single_asset_id(&recreated), single_asset_id(&first));
    assert_eq!(
        fs::read(files.0.join(format!("{}.png", single_asset_id(&first)))).unwrap(),
        PNG
    );
}

#[tokio::test]
async fn legacy_shared_images_keep_their_link_until_their_bytes_change() {
    let mut service = service().await;
    let files = Files::new();
    service.test_asset_directory = Some(files.0.clone());
    let legacy = upload(
        &service,
        json!({"key": "guide#screen.png", "data": STANDARD.encode(PNG)}),
    )
    .await;
    let content = format!("![image]({})", legacy["url"].as_str().unwrap());
    let created = service
        .notes_create(args(json!({
            "externalKey": "guide", "content": content
        })))
        .await
        .unwrap();
    let original = result_json(&created);
    let sharer = result_json(
        &service
            .notes_create(args(json!({"content": content})))
            .await
            .unwrap(),
    );

    let same = upsert(&service, json!([sync_item("guide", "screen.png", PNG)])).await;
    assert_eq!(same[0]["status"], "unchanged");
    assert_eq!(same[0]["updatedAt"], original["record"]["updatedAt"]);

    let updated = upsert(&service, json!([sync_item("guide", "screen.png", GIF)])).await;
    assert_eq!(updated[0]["status"], "updated");
    let updated = sync_note(&service, &updated[0]).await;
    assert_ne!(
        single_asset_id(&updated),
        legacy["assetId"].as_str().unwrap()
    );
    assert_eq!(sync_note(&service, &sharer).await["content"], content);
    let legacy_id = legacy["assetId"].as_str().unwrap();
    assert_eq!(
        fs::read(files.0.join(format!("{legacy_id}.png"))).unwrap(),
        PNG
    );
}

#[tokio::test]
async fn a_failed_upsert_restores_replaced_files() {
    let mut service = service().await;
    let files = Files::new();
    service.test_asset_directory = Some(files.0.clone());
    let created = upsert(&service, json!([sync_item("guide", "first.png", PNG)])).await;
    let before = sync_note(&service, &created[0]).await;
    let result = upsert(
        &service,
        json!([{
            "externalKey": "guide",
            "content": "![image](first.png) ![second](second.png)",
            "assets": [
                {"ref": "first.png", "data": STANDARD.encode(GIF)},
                {"ref": "second.png", "data": "bad!"},
            ],
        }]),
    )
    .await;
    assert_eq!(result[0]["status"], "error");
    let id = single_asset_id(&before);
    assert_eq!(fs::read(files.0.join(format!("{id}.png"))).unwrap(), PNG);
    assert!(!files.0.join(format!("{id}.gif")).exists());
    assert_eq!(fs::read_dir(&files.0).unwrap().count(), 1);
    assert_eq!(sync_note(&service, &created[0]).await, before);
}

#[tokio::test]
async fn resolves_paths_and_filters_lean_lists() {
    let service = service().await;
    let saved = result_json(
        &service
            .notes_create(args(json!({
                "externalKey": "guide", "folder": "Work/Guides", "title": "start", "tags": ["docs"],
                "content": "café",
            })))
            .await
            .unwrap(),
    );
    service
        .notes_create(args(
            json!({"folder": "Work/Guides", "tags": ["docs-extra"]}),
        ))
        .await
        .unwrap();
    service
        .notes_create(args(json!({"tags": ["docs"]})))
        .await
        .unwrap();
    let response = result_json(
        &service
            .notes_list(args(
                json!({"folder": "Work/Guides", "tag": "docs", "query": "café"}),
            ))
            .await
            .unwrap(),
    );
    assert_eq!(response["total"], 1);
    let note = &response["notes"][0];
    assert_eq!(note["id"], saved["id"]);
    assert_eq!(note["externalKey"], "guide");
    assert_eq!(note["folderPath"], json!(["Work", "Guides"]));
    assert_eq!(note["contentLength"], 5);
    assert!(note.get("content").is_none());
    let response = result_json(
        &service
            .notes_list(args(json!({
                "folderId": note["folderId"], "externalKey": "guide", "includeContent": true,
            })))
            .await
            .unwrap(),
    );
    assert_eq!(response["total"], 1);
    assert_eq!(response["notes"][0]["content"], "café");
    assert!(service
        .notes_list(args(json!({"folder": "Missing"})))
        .await
        .unwrap_err()
        .message
        .contains("does not exist"));
    assert!(service
        .notes_list(args(
            json!({"folder": "Work", "folderId": note["folderId"]})
        ))
        .await
        .unwrap_err()
        .message
        .contains("mutually exclusive"));
    service
        .resource_folders_create(args(json!({"kind": "notes", "name": "Work"})))
        .await
        .unwrap();
    let error = service
        .notes_update(args(json!({"id": saved["id"], "folder": "Work/Guides"})))
        .await
        .unwrap_err();
    assert!(error.message.contains("ambiguous"));
}

#[tokio::test]
async fn enforces_unique_live_external_keys_and_refuses_conflicting_restores() {
    let service = service().await;
    let note = result_json(
        &service
            .notes_create(args(json!({"externalKey": "unique"})))
            .await
            .unwrap(),
    );
    assert_eq!(note["record"]["externalKey"], "unique");
    let duplicate = service
        .notes_create(args(json!({"externalKey": "unique"})))
        .await
        .unwrap_err();
    assert_eq!(duplicate.data.unwrap()["code"], "CONFLICT");
    service
        .notes_delete(args(json!({"id": note["id"]})))
        .await
        .unwrap();
    let replacement = upsert(&service, json!([{"externalKey": "unique"}])).await;
    let restore = json!({"type": "notes", "id": note["id"]});
    let error = service
        .trash_restore(args(restore.clone()))
        .await
        .unwrap_err();
    assert_eq!(error.data.unwrap()["code"], "CONFLICT");
    assert!(error.message.contains("held by a live note"));
    let clear = service
        .notes_update(args(json!({"id": replacement[0]["id"], "externalKey": ""})))
        .await
        .unwrap();
    assert!(result_json(&clear)["record"]["externalKey"].is_null());
    assert!(service.trash_restore(args(restore)).await.is_ok());
}

#[test]
fn only_asset_data_has_the_larger_text_budget() {
    let data = "A".repeat(MAX_TEXT_FIELD_BYTES + 1);
    assert!(check_argument_budget(
        &json!({"assets": [{"data": data}]}),
        2,
        Some(&["assets", "data"])
    )
    .is_ok());
    assert!(check_argument_budget(
        &json!({"assets": [{"path": data}]}),
        2,
        Some(&["assets", "data"])
    )
    .is_err());
    assert!(
        check_argument_budget(&json!({"content": data}), 2, Some(&["assets", "data"])).is_err()
    );
    assert!(check_argument_budget(&json!({"data": data}), 2, None).is_err());
}

#[tokio::test]
async fn backfills_a_key_on_an_existing_note_and_matches_folder_names_exactly() {
    let service = service().await;
    let name = "TWXLearning10.SN \u{2013} How it works";
    let folder = result_json(
        &service
            .resource_folders_create(args(json!({"kind": "notes", "name": name})))
            .await
            .unwrap(),
    );
    let folder_id = folder["id"].clone();
    let note = result_json(
        &service
            .notes_create(args(
                json!({"title": "Guide", "content": "Body", "folderId": folder_id}),
            ))
            .await
            .unwrap(),
    );
    let id = note["id"].clone();
    service
        .notes_update(args(
            json!({"id": id, "externalKey": "twxlearning10-howto/page"}),
        ))
        .await
        .unwrap();

    let same = upsert(&service, json!([{
        "externalKey": "twxlearning10-howto/page", "title": "Guide", "content": "Body", "folder": name,
    }]))
    .await;
    assert_eq!(same[0]["status"], "unchanged", "{same}");
    assert_eq!(same[0]["id"], id);

    let retagged = upsert(
        &service,
        json!([{
            "externalKey": "twxlearning10-howto/page", "tags": ["guide"],
        }]),
    )
    .await;
    assert_eq!(retagged[0]["status"], "updated", "{retagged}");
    assert_eq!(retagged[0]["id"], id);

    let folders = sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM resource_folders WHERE kind = 'notes' AND name LIKE 'TWXLearning10.SN%'",
    )
    .fetch_one(&service.pool)
    .await
    .unwrap();
    assert_eq!(folders, 1);
    let hyphen = upsert(
        &service,
        json!([{
            "externalKey": "other", "folder": "TWXLearning10.SN - How it works",
        }]),
    )
    .await;
    let note = result_json(
        &service
            .notes_get(args(json!({"id": hyphen[0]["id"]})))
            .await
            .unwrap(),
    );
    assert_ne!(note["folderId"], folder_id);
}
