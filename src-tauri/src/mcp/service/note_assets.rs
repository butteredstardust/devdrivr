use super::*;
use crate::note_assets::{self as storage, AssetWrites, PreparedAsset};
use base64::{engine::general_purpose::STANDARD, Engine};
use pulldown_cmark::{Event, LinkType, Options, Parser, Tag, TagEnd};
use rmcp::model::ContentBlock;
use std::{
    collections::{HashMap, HashSet},
    ops::Range,
    path::{Path, PathBuf},
};

const ASSET_SCHEME: &str = "devdrivr-asset:";
const ID_BYTES: usize = 36;

fn asset_url(id: &str) -> String {
    format!("{ASSET_SCHEME}{id}")
}

fn asset_error(field: &str, message: String) -> McpError {
    invalid_argument(
        field,
        message,
        &[
            "Use a PNG, JPEG, GIF, or WebP file of at most 10 MiB",
            "Supply standard base64 data or an absolute path on the devdrivr server",
        ],
    )
}

fn prepare_asset(
    directory: &Path,
    input: AssetInput,
    note_image: Option<(&str, &str)>,
) -> Result<PreparedAsset, McpError> {
    let AssetInput { data, path, key } = input;
    if let Some(key) = &key {
        validate_sync_key("key", key)?;
    }
    let (field, bytes) = match (data, path) {
        (Some(data), None) => {
            if data.len() > storage::MAX_ASSET_BYTES.div_ceil(3) * 4 {
                return Err(asset_error(
                    "data",
                    "Image exceeds the 10 MiB attachment limit".into(),
                ));
            }
            (
                "data",
                STANDARD.decode(data).map_err(|error| {
                    asset_error("data", format!("Invalid base64 image data: {error}"))
                })?,
            )
        }
        (None, Some(path)) => (
            "path",
            storage::read_local_image(Path::new(&path))
                .map_err(|error| asset_error("path", error))?,
        ),
        _ => {
            return Err(invalid_argument(
                "data",
                "Supply exactly one of data and path",
                &["Send base64 in data or an absolute file path in path"],
            ))
        }
    };
    let asset = match (key.as_deref(), note_image) {
        (None, Some((note_id, reference))) => {
            PreparedAsset::for_note_image(bytes, note_id, reference)
        }
        (key, _) => PreparedAsset::new(directory, bytes, key),
    };
    asset.map_err(|error| asset_error(field, error))
}

fn asset_storage_error(error: String) -> McpError {
    McpError::internal_error(
        error,
        Some(error_data(
            "ASSET_STORAGE_ERROR",
            Some("notes"),
            None,
            None,
            None,
            &["Check that devdrivr can read and write its note asset directory"],
        )),
    )
}

pub(super) struct NoteImageSync<'a> {
    pub(super) note_id: &'a str,
    pub(super) external_key: &'a str,
    pub(super) previous_content: Option<&'a str>,
}

#[tool_router(router = note_assets_router, vis = "pub(super)")]
impl DevdrivrMcpService {
    #[tool(
        description = "Upload a PNG, JPEG, GIF or WebP image from standard base64 data or an absolute server-local path. Pass a stable key to replace an existing image. Notes render CommonMark with GFM tables, strikethrough, autolinks and task lists. Raw HTML is discarded and rendered output is sanitized. Use italic text below an image for captions. Use devdrivr-asset:<uuid> for managed images. Limits: 1 MiB Markdown content, 10 MiB per image and 100 items per upsert batch."
    )]
    pub(super) async fn note_assets_upload(
        &self,
        Parameters(args): Parameters<AssetUploadArgs>,
    ) -> McpResult {
        let permissions = self.permissions_for("notes").await;
        if !permissions.create && !permissions.update {
            return Err(McpError::invalid_request(
                "Permission denied: asset upload requires notes.create or notes.update",
                Some(error_data("PERMISSION_DENIED", Some("notes"), None, None, None,
                    &["Enable either notes.create or notes.update in Settings > MCP > Permissions"])),
            ));
        }
        let directory = self.asset_dir()?;
        let asset = prepare_asset(&directory, args.asset, None)?;
        let transaction = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(db_error)?;
        let mut writes = AssetWrites::new(directory.clone());
        let (asset, replaced) = write_asset(&directory, &mut writes, asset, permissions.update)?;
        transaction.commit().await.map_err(db_error)?;
        writes.commit();
        to_json_text(json!({
            "assetId": asset.id, "url": asset_url(&asset.id), "mimeType": asset.mime_type,
            "size": asset.size, "replaced": replaced,
        }))
    }

    #[tool(
        description = "Read one managed note image by UUID. Returns an MCP image content block with its MIME type and original bytes, up to 10 MiB."
    )]
    pub(super) async fn note_assets_get(&self, Parameters(args): Parameters<IdArgs>) -> McpResult {
        self.ensure_permission("notes", "read").await?;
        validate_asset_id(&args.id)?;
        let directory = self.asset_dir()?;
        // Hold the single MCP database connection while reading so an in-progress asset
        // replacement cannot expose bytes that may still be rolled back.
        let connection = self.pool.acquire().await.map_err(db_error)?;
        let image = tokio::task::spawn_blocking(move || {
            let result = storage::read_asset_image(&directory, &args.id);
            drop(connection);
            result
                .map_err(asset_storage_error)?
                .map(|(mime_type, bytes)| ContentBlock::image(STANDARD.encode(bytes), mime_type))
                .ok_or_else(|| not_found("noteAssets", &args.id))
        })
        .await
        .map_err(|error| asset_storage_error(error.to_string()))??;
        Ok(CallToolResult::success(vec![image]))
    }

    #[tool(description = "List managed note images and note IDs that reference them, including trashed notes.", output_schema = list_page_schema("assets"))]
    pub(super) async fn note_assets_list(
        &self,
        Parameters(args): Parameters<AssetListArgs>,
    ) -> McpResult {
        self.ensure_permission("notes", "read").await?;
        let page = PageRequest::parse(args.limit, args.cursor.as_deref())?;
        let mut transaction = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(db_error)?;
        let rows = sqlx::query_as::<_, (String, String)>(
            "SELECT id, content FROM notes WHERE instr(content, $1) > 0 ORDER BY id",
        )
        .bind(ASSET_SCHEME)
        .fetch_all(&mut *transaction)
        .await
        .map_err(db_error)?;
        let mut references: HashMap<&str, Vec<&str>> = HashMap::new();
        for (id, content) in &rows {
            let mentioned = content
                .split(ASSET_SCHEME)
                .skip(1)
                .filter_map(|tail| tail.get(..ID_BYTES))
                .filter(|id| storage::validate_id(id).is_ok())
                .collect::<HashSet<_>>();
            for asset_id in mentioned {
                references.entry(asset_id).or_default().push(id);
            }
        }
        let excluded = if args.unreferenced_only.unwrap_or(false) {
            references.keys().copied().collect()
        } else {
            HashSet::new()
        };
        let assets =
            storage::list_assets(&self.asset_dir()?, &excluded).map_err(asset_storage_error)?;
        transaction.commit().await.map_err(db_error)?;
        let values = assets.into_iter().map(|asset| json!({
            "id": asset.id, "url": asset_url(&asset.id), "mimeType": asset.mime_type, "size": asset.size,
            "referencedBy": references.get(asset.id.as_str()).map(Vec::as_slice).unwrap_or_default(),
        })).collect();
        page_in_memory("assets", values, page)
    }

    #[tool(description = "Delete a managed image by ID if no live or trashed note references it.")]
    pub(super) async fn note_assets_delete(
        &self,
        Parameters(args): Parameters<IdArgs>,
    ) -> McpResult {
        self.ensure_permission("notes", "delete").await?;
        validate_asset_id(&args.id)?;
        let mut transaction = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(db_error)?;
        let references = sqlx::query_scalar::<_, String>(
            "SELECT id FROM notes WHERE instr(content, $1) > 0 ORDER BY id",
        )
        .bind(asset_url(&args.id))
        .fetch_all(&mut *transaction)
        .await
        .map_err(db_error)?;
        if !references.is_empty() {
            return Err(invalid_argument("id", format!("Asset is still referenced by notes: {}", references.join(", ")),
                &["Remove the asset URL from the listed notes or permanently delete them before retrying"]));
        }
        let deleted =
            storage::delete_asset(&self.asset_dir()?, &args.id).map_err(asset_storage_error)?;
        transaction.commit().await.map_err(db_error)?;
        to_json_text(json!({ "deleted": deleted }))
    }
}

fn validate_asset_id(id: &str) -> Result<(), McpError> {
    storage::validate_id(id).map(|_| ()).map_err(|error| {
        invalid_argument(
            "id",
            error,
            &["Use the UUID from a devdrivr-asset URL, note_assets_upload, or note_assets_list"],
        )
    })
}

impl DevdrivrMcpService {
    /// Call while holding the note write transaction so a failed note write restores its images.
    pub(super) async fn attach_note_images(
        &self,
        assets: Option<Vec<NoteAssetInput>>,
        sync: Option<NoteImageSync<'_>>,
        content: &mut String,
    ) -> Result<Option<AssetWrites>, McpError> {
        let Some(assets) = assets.filter(|assets| !assets.is_empty()) else {
            return Ok(None);
        };
        let directory = self.asset_dir()?;
        let allow_replacement = self.permissions_for("notes").await.update;
        let mut writes = AssetWrites::new(directory.clone());
        write_note_images(
            &directory,
            sync,
            assets,
            content,
            &mut writes,
            allow_replacement,
        )?;
        Ok(Some(writes))
    }

    fn asset_dir(&self) -> Result<PathBuf, McpError> {
        if let Some(app) = &self.app {
            return storage::asset_directory(app).map_err(asset_storage_error);
        }
        #[cfg(test)]
        if let Some(directory) = &self.test_asset_directory {
            return Ok(directory.clone());
        }
        Err(asset_storage_error(
            "No note asset directory is configured".into(),
        ))
    }
}

/// Call inside a BEGIN IMMEDIATE transaction, which serializes MCP asset writers.
fn write_asset(
    directory: &Path,
    writes: &mut AssetWrites,
    asset: PreparedAsset,
    allow_replacement: bool,
) -> Result<(storage::NoteAsset, bool), McpError> {
    if !allow_replacement && asset.would_replace(directory) {
        return Err(permission_denied("notes", "update"));
    }
    writes.write(asset).map_err(asset_storage_error)
}

fn write_note_images(
    directory: &Path,
    sync: Option<NoteImageSync<'_>>,
    assets: Vec<NoteAssetInput>,
    content: &mut String,
    writes: &mut AssetWrites,
    allow_replacement: bool,
) -> Result<(), McpError> {
    let mut targets = inline_image_targets(content);
    let previous_targets = sync
        .as_ref()
        .and_then(|sync| sync.previous_content)
        .map(inline_image_targets)
        .unwrap_or_default();
    let mut edits = Vec::new();
    for input in assets {
        let ranges = targets.remove(&input.reference).ok_or_else(|| invalid_argument(
            "assets.ref", format!("No unused inline Markdown image target matches '{}'", input.reference),
            &["Use each image target once in assets and match the destination in the note's Markdown exactly"],
        ))?;
        let reference = input.reference.as_str();
        let use_automatic_key = input.asset.key.is_none();
        let asset = prepare_asset(
            directory,
            input.asset,
            sync.as_ref().map(|sync| (sync.note_id, reference)),
        )?;
        let scoped_url = asset_url(&asset.id);
        // Keep an identical legacy attachment in place. Its ID may be shared, so any changed
        // bytes go into the note's own asset instead of overwriting the legacy file.
        let legacy_url = sync
            .as_ref()
            .filter(|_| use_automatic_key && !previous_targets.contains_key(&scoped_url))
            .and_then(|sync| {
                let id = storage::asset_id_for_key(&format!("{}#{reference}", sync.external_key));
                let url = asset_url(&id);
                (previous_targets.contains_key(&url) && asset.matches_existing(directory, &id))
                    .then_some(url)
            });
        let url = if let Some(url) = legacy_url {
            url
        } else {
            write_asset(directory, writes, asset, allow_replacement)?;
            scoped_url
        };
        edits.extend(ranges.into_iter().map(|range| (range, url.clone())));
    }
    edits.sort_unstable_by_key(|(range, _)| std::cmp::Reverse(range.start));
    for (range, replacement) in edits {
        content.replace_range(range, &replacement);
    }
    if content.len() > MAX_TEXT_FIELD_BYTES {
        return Err(resource_limit(
            "Rewritten Markdown exceeds the 1 MiB content limit",
            &["Shorten the note or split it across several notes"],
        ));
    }
    Ok(())
}

/// The parser identifies inline image nodes, so links, escaped syntax and code are left alone.
fn inline_image_targets(content: &str) -> HashMap<String, Vec<Range<usize>>> {
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let mut images = Vec::new();
    let mut targets = HashMap::<_, Vec<_>>::new();
    for (event, range) in Parser::new_ext(content, options).into_offset_iter() {
        match event {
            Event::Start(Tag::Image {
                link_type,
                dest_url,
                ..
            }) => {
                images.push((link_type, dest_url, range.start + 2));
            }
            Event::End(TagEnd::Image) => {
                if let Some((LinkType::Inline, destination, alt_end)) = images.pop() {
                    if let Some(target) = image_target_range(content, alt_end..range.end) {
                        targets
                            .entry(destination.into_string())
                            .or_default()
                            .push(target);
                    }
                }
                if let Some((_, _, alt_end)) = images.last_mut() {
                    *alt_end = (*alt_end).max(range.end);
                }
            }
            _ => {
                if let Some((_, _, alt_end)) = images.last_mut() {
                    *alt_end = (*alt_end).max(range.end);
                }
            }
        }
    }
    targets
}

fn image_target_range(content: &str, range: Range<usize>) -> Option<Range<usize>> {
    let tail = content.get(range.clone())?;
    let after_open = tail.find("](")? + 2;
    let destination = tail[after_open..].trim_start_matches(|c: char| c.is_ascii_whitespace());
    let start = range.end - destination.len();
    let angle = destination.starts_with('<');
    let offset = usize::from(angle);
    let mut escaped = false;
    let mut nested = 0;
    for (index, byte) in destination.bytes().enumerate().skip(offset) {
        if escaped {
            escaped = false;
            if byte.is_ascii_punctuation() {
                continue;
            }
        }
        match byte {
            b'\\' => escaped = true,
            b'>' if angle => return Some(start + 1..start + index),
            b'(' if !angle => nested += 1,
            b')' if !angle && nested == 0 => return Some(start..start + index),
            b')' if !angle => nested -= 1,
            byte if !angle && byte.is_ascii_whitespace() => return Some(start..start + index),
            _ => {}
        }
    }
    None
}
