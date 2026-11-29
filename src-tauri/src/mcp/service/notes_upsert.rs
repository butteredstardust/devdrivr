use super::{note_assets::NoteImageSync, *};

const MAX_UPSERT_ITEMS: usize = 100;

#[tool_router(router = notes_upsert_router, vis = "pub(super)")]
impl DevdrivrMcpService {
    #[tool(
        description = "Create or update notes by externalKey and return a result per item, with structured errorDetails on failures. Assets replace matching inline Markdown image destinations. Notes render CommonMark with GFM tables, strikethrough, autolinks and task lists. Raw HTML is discarded and rendered output is sanitized. Use italic text below an image for captions. Use devdrivr-asset:<uuid> for managed images. Limits: 1 MiB Markdown content, 10 MiB per image and 100 items per upsert batch."
    )]
    pub(super) async fn notes_upsert(
        &self,
        Parameters(args): Parameters<NoteUpsertArgs>,
    ) -> McpResult {
        if args.items.is_empty() {
            return Err(invalid_argument(
                "items",
                "At least one upsert item is required",
                &["Send between 1 and 100 notes per call"],
            ));
        }
        if args.items.len() > MAX_UPSERT_ITEMS {
            return Err(batch_too_large("items", args.items.len(), MAX_UPSERT_ITEMS));
        }
        let mut results = Vec::with_capacity(args.items.len());
        for item in args.items {
            let external_key = item
                .get("externalKey")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let result = async {
                check_argument_budget(&item, 2, Some(&["assets", "data"]))?;
                let item = serde_json::from_value(item).map_err(|error| invalid_argument(
                    "items", format!("Invalid note upsert item: {error}"),
                    &["Provide a string externalKey and use the field types shown in the tool schema"]))?;
                self.upsert_note(item).await
            }.await;
            results.push(match result {
                Ok(result) => result,
                Err(error) => upsert_error_result(external_key, error),
            });
        }
        to_json_text(json!({ "results": results }))
    }
}

impl DevdrivrMcpService {
    async fn upsert_note(&self, item: NoteUpsertItem) -> Result<Value, McpError> {
        validate_sync_key("externalKey", &item.external_key)?;
        let mut transaction = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(db_error)?;
        let current = sqlx::query_as::<_, NoteRow>(
            "SELECT * FROM notes WHERE external_key = $1 AND deleted_at IS NULL",
        )
        .bind(&item.external_key)
        .fetch_optional(&mut *transaction)
        .await
        .map_err(db_error)?;
        let action = if current.is_some() {
            "update"
        } else {
            "create"
        };
        self.ensure_permission("notes", action).await?;
        if let Some(expected) = item.expected_updated_at {
            if let Some(row) = &current {
                check_expected_updated_at("notes", &row.id, Some(expected), row.updated_at)?;
            } else {
                return Err(McpError::invalid_request(
                    "No live note matches externalKey and expectedUpdatedAt",
                    Some(error_data(
                        "CONFLICT",
                        Some("notes"),
                        None,
                        None,
                        Some("expectedUpdatedAt"),
                        &["Check externalKey or omit expectedUpdatedAt to create the note"],
                    )),
                ));
            }
        }

        let color = item
            .color
            .as_deref()
            .map(validate_note_color)
            .transpose()?
            .or_else(|| current.as_ref().map(|row| row.color.clone()))
            .unwrap_or_else(|| "yellow".to_string());
        let (folder_id, created_folders) = self
            .resolve_note_folder(
                &mut transaction,
                item.folder_id,
                item.folder.as_deref(),
                true,
            )
            .await?;
        let title = item
            .title
            .or_else(|| current.as_ref().map(|row| row.title.clone()))
            .unwrap_or_default();
        let pinned = item
            .pinned
            .map(i64::from)
            .unwrap_or_else(|| current.as_ref().map_or(0, |row| row.pinned));
        let tags = item
            .tags
            .map(|tags| string_vec_to_db_json(Some(tags)))
            .or_else(|| {
                current
                    .as_ref()
                    .map_or_else(|| Some("[]".to_string()), |row| row.tags.clone())
            });
        let folder_id = folder_id.or_else(|| {
            current.as_ref().map_or_else(
                || Some("notes-inbox".to_string()),
                |row| row.folder_id.clone(),
            )
        });
        let mut content = item
            .content
            .or_else(|| current.as_ref().map(|row| row.content.clone()))
            .unwrap_or_default();

        let id = current
            .as_ref()
            .map_or_else(|| Uuid::new_v4().to_string(), |row| row.id.clone());
        let sync = NoteImageSync {
            note_id: &id,
            external_key: &item.external_key,
            previous_content: current.as_ref().map(|row| row.content.as_str()),
        };
        let asset_writes = self
            .attach_note_images(item.assets, Some(sync), &mut content)
            .await?;
        let images_changed = asset_writes
            .as_ref()
            .is_some_and(|writes| writes.has_changes());

        let (updated_at, status) = if let Some(row) = current {
            if !images_changed
                && title == row.title
                && content == row.content
                && color == row.color
                && pinned == row.pinned
                && tags == row.tags
                && folder_id == row.folder_id
            {
                (row.updated_at, "unchanged")
            } else {
                let updated_at = now_ms().max(row.updated_at + 1);
                sqlx::query(
                    "UPDATE notes SET title=$2, content=$3, color=$4, pinned=$5, tags=$6, folder_id=$7, updated_at=$8 WHERE id=$1",
                ).bind(&row.id).bind(title).bind(&content).bind(color).bind(pinned)
                    .bind(tags).bind(folder_id).bind(updated_at)
                    .execute(&mut *transaction).await.map_err(db_error)?;
                (updated_at, "updated")
            }
        } else {
            let now = now_ms();
            sqlx::query(
                "INSERT INTO notes (id, title, content, color, pinned, popped_out, tags, folder_id, created_at, updated_at, external_key) VALUES ($1, $2, $3, $4, $5, 0, $6, $7, $8, $8, $9)",
            ).bind(&id).bind(title).bind(&content).bind(color).bind(pinned)
                .bind(tags).bind(folder_id).bind(now).bind(&item.external_key)
                .execute(&mut *transaction).await.map_err(|error| note_key_write_error(error, Some(&item.external_key)))?;
            (now, "created")
        };
        if status != "unchanged" {
            Self::replace_note_links(&mut transaction, &id, &content).await?;
        }
        transaction.commit().await.map_err(db_error)?;
        if let Some(writes) = asset_writes {
            writes.commit();
        }
        self.emit_note_folders_created(created_folders);
        if status != "unchanged" {
            self.emit_changed("notes", action, Some(id.clone()));
        }
        Ok(json!({
            "externalKey": item.external_key, "status": status, "id": id, "updatedAt": updated_at,
        }))
    }
}

fn upsert_error_result(external_key: Option<String>, error: McpError) -> Value {
    let mut details = error
        .data
        .and_then(|data| data.as_object().cloned())
        .unwrap_or_default();
    let mut message = error.message.to_string();
    if let Some(hints) = details.get("suggestions").and_then(Value::as_array) {
        for hint in hints.iter().filter_map(Value::as_str) {
            message.push_str(". ");
            message.push_str(hint);
        }
    }
    details.entry("code").or_insert_with(|| json!("TOOL_ERROR"));
    details.insert("message".into(), json!(error.message));
    details.insert("rpcCode".into(), json!(error.code.0));
    json!({
        "externalKey": external_key,
        "status": "error",
        "error": message,
        "errorDetails": details,
    })
}
