use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::Mutex,
};
use tauri::{AppHandle, Manager, State};
use uuid::Uuid;

const ASSET_DIRECTORY: &str = "note-assets";
pub(crate) const MAX_ASSET_BYTES: usize = 10 * 1024 * 1024;
const EXTENSIONS: [&str; 4] = ["png", "jpg", "gif", "webp"];
// Stable namespace for MCP asset keys. Changing it would change existing asset URLs.
const ASSET_KEY_NAMESPACE: Uuid = Uuid::from_u128(0xf6ec624b_49ad_4fa5_8dfc_3709e8054de7);
const NOTE_IMAGE_NAMESPACE: Uuid = Uuid::from_u128(0x5a4ba445_bae3_4f19_9607_995945c19036);
const MAX_RESTORE_ASSETS: usize = 500;
const MAX_RESTORE_BYTES: usize = 100 * 1024 * 1024;

#[derive(Clone, Debug)]
struct ImageFormat {
    extension: &'static str,
    mime_type: &'static str,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NoteAsset {
    pub(crate) id: String,
    file_name: String,
    pub(crate) mime_type: String,
    pub(crate) size: usize,
    path: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NoteAssetBackup {
    id: String,
    file_name: String,
    mime_type: String,
    bytes: Vec<u8>,
}

#[derive(Default)]
pub struct PendingNoteAssetRestores(Mutex<HashMap<String, Vec<String>>>);

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NoteAssetRestore {
    restored_asset_ids: Vec<String>,
    restore_token: Option<String>,
}

fn image_format(bytes: &[u8]) -> Option<ImageFormat> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(ImageFormat {
            extension: "png",
            mime_type: "image/png",
        })
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        Some(ImageFormat {
            extension: "jpg",
            mime_type: "image/jpeg",
        })
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some(ImageFormat {
            extension: "gif",
            mime_type: "image/gif",
        })
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some(ImageFormat {
            extension: "webp",
            mime_type: "image/webp",
        })
    } else {
        None
    }
}

fn validate_bytes(bytes: &[u8]) -> Result<ImageFormat, String> {
    if bytes.is_empty() {
        return Err("Image is empty".into());
    }
    if bytes.len() > MAX_ASSET_BYTES {
        return Err("Image exceeds the 10 MiB attachment limit".into());
    }
    image_format(bytes).ok_or_else(|| "Only PNG, JPEG, GIF, and WebP images are supported".into())
}

pub(crate) fn validate_id(id: &str) -> Result<Uuid, String> {
    let parsed = Uuid::parse_str(id).map_err(|_| "Invalid note asset ID".to_string())?;
    if parsed.to_string() != id {
        return Err("Invalid note asset ID".into());
    }
    Ok(parsed)
}

pub(crate) fn asset_directory(app: &AppHandle) -> Result<PathBuf, String> {
    app.path()
        .app_data_dir()
        .map(|path| path.join(ASSET_DIRECTORY))
        .map_err(|error| format!("Unable to resolve the note asset directory: {error}"))
}

fn path_for(directory: &Path, id: &str, extension: &str) -> Result<PathBuf, String> {
    validate_id(id)?;
    if !matches!(extension, "png" | "jpg" | "gif" | "webp") {
        return Err("Invalid note asset extension".into());
    }
    Ok(directory.join(format!("{id}.{extension}")))
}

struct LoadedAsset {
    path: PathBuf,
    format: ImageFormat,
    bytes: Vec<u8>,
}

fn load_asset(directory: &Path, id: &str) -> Result<Option<LoadedAsset>, String> {
    validate_id(id)?;
    for extension in EXTENSIONS {
        let path = path_for(directory, id, extension)?;
        if !path.is_file() {
            continue;
        }
        let file = match fs::File::open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(format!("Unable to open note asset: {error}")),
        };
        let mut bytes = Vec::new();
        file.take(MAX_ASSET_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| format!("Unable to read note asset: {error}"))?;
        let format = validate_bytes(&bytes)?;
        if format.extension != extension {
            return Err("Stored note asset type does not match its filename".into());
        }
        return Ok(Some(LoadedAsset {
            path,
            format,
            bytes,
        }));
    }
    Ok(None)
}

fn find_asset(directory: &Path, id: &str) -> Result<(PathBuf, ImageFormat), String> {
    load_asset(directory, id)?
        .map(|asset| (asset.path, asset.format))
        .ok_or_else(|| "Note asset is missing".into())
}

pub(crate) fn read_asset_image(
    directory: &Path,
    id: &str,
) -> Result<Option<(&'static str, Vec<u8>)>, String> {
    Ok(load_asset(directory, id)?.map(|asset| (asset.format.mime_type, asset.bytes)))
}

fn unique_asset_id(directory: &Path) -> Result<String, String> {
    for _ in 0..8 {
        let id = Uuid::new_v4().to_string();
        if EXTENSIONS
            .iter()
            .all(|extension| !directory.join(format!("{id}.{extension}")).exists())
        {
            return Ok(id);
        }
    }
    Err("Unable to allocate a unique note asset ID".into())
}

fn write_new_asset(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| "Invalid note asset destination".to_string())?;
    fs::create_dir_all(parent)
        .map_err(|error| format!("Unable to create the note asset directory: {error}"))?;
    let temporary = parent.join(format!(".{}.tmp", Uuid::new_v4()));
    if let Err(error) = fs::write(&temporary, bytes) {
        let _ = fs::remove_file(&temporary);
        return Err(format!("Unable to write note asset: {error}"));
    }
    if let Err(error) = fs::rename(&temporary, path) {
        let _ = fs::remove_file(&temporary);
        return Err(format!("Unable to finalize note asset: {error}"));
    }
    Ok(())
}

fn to_asset(id: &str, path: PathBuf, format: ImageFormat) -> Result<NoteAsset, String> {
    let size = fs::metadata(&path)
        .map_err(|error| format!("Unable to inspect note asset: {error}"))?
        .len() as usize;
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| "Invalid note asset filename".to_string())?
        .to_string();
    Ok(NoteAsset {
        id: id.to_string(),
        file_name,
        mime_type: format.mime_type.to_string(),
        size,
        path: path.to_string_lossy().into_owned(),
    })
}

pub(crate) struct PreparedAsset {
    pub(crate) id: String,
    bytes: Vec<u8>,
    format: ImageFormat,
}

impl PreparedAsset {
    pub(crate) fn new(directory: &Path, bytes: Vec<u8>, key: Option<&str>) -> Result<Self, String> {
        let format = validate_bytes(&bytes)?;
        let id = match key {
            Some(key) => asset_id_for_key(key),
            None => unique_asset_id(directory)?,
        };
        Ok(Self { id, bytes, format })
    }

    pub(crate) fn for_note_image(
        bytes: Vec<u8>,
        note_id: &str,
        reference: &str,
    ) -> Result<Self, String> {
        let format = validate_bytes(&bytes)?;
        // Length-prefix the first field so separators in either value cannot alias another pair.
        let identity = format!("{}:{note_id}{reference}", note_id.len());
        let id = Uuid::new_v5(&NOTE_IMAGE_NAMESPACE, identity.as_bytes()).to_string();
        Ok(Self { id, bytes, format })
    }

    pub(crate) fn matches_existing(&self, directory: &Path, id: &str) -> bool {
        EXTENSIONS
            .iter()
            .map(|extension| directory.join(format!("{id}.{extension}")))
            .find(|path| path.is_file())
            .is_some_and(|path| {
                path.extension()
                    .is_some_and(|extension| extension == self.format.extension)
                    && has_same_bytes(&path, &self.bytes)
            })
    }

    pub(crate) fn would_replace(&self, directory: &Path) -> bool {
        EXTENSIONS.iter().any(|extension| {
            let path = directory.join(format!("{}.{extension}", self.id));
            path.is_file()
                && (*extension != self.format.extension || !has_same_bytes(&path, &self.bytes))
        })
    }
}

pub(crate) fn asset_id_for_key(key: &str) -> String {
    Uuid::new_v5(&ASSET_KEY_NAMESPACE, key.as_bytes()).to_string()
}

fn has_same_bytes(path: &Path, expected: &[u8]) -> bool {
    let mut bytes = Vec::new();
    fs::File::open(path)
        .and_then(|file| file.take(expected.len() as u64 + 1).read_to_end(&mut bytes))
        .is_ok_and(|_| bytes == expected)
}

pub(crate) fn read_local_image(path: &Path) -> Result<Vec<u8>, String> {
    if !path.is_absolute() || !path.is_file() {
        return Err("Path must be an absolute path to an existing local image file".into());
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .and_then(|file| {
            file.take(MAX_ASSET_BYTES as u64 + 1)
                .read_to_end(&mut bytes)
        })
        .map_err(|error| format!("Unable to read image: {error}"))?;
    Ok(bytes)
}

/// Keep the original files until the caller has committed its note transaction.
pub(crate) struct AssetWrites {
    directory: PathBuf,
    backups: HashMap<String, Vec<(PathBuf, PathBuf)>>,
    restored_originals: HashSet<String>,
    committed: bool,
}

impl AssetWrites {
    pub(crate) fn new(directory: PathBuf) -> Self {
        Self {
            directory,
            backups: HashMap::new(),
            restored_originals: HashSet::new(),
            committed: false,
        }
    }

    pub(crate) fn write(&mut self, asset: PreparedAsset) -> Result<(NoteAsset, bool), String> {
        let path = path_for(&self.directory, &asset.id, asset.format.extension)?;
        let existing = EXTENSIONS
            .iter()
            .map(|extension| self.directory.join(format!("{}.{extension}", asset.id)))
            .filter(|path| path.is_file())
            .collect::<Vec<_>>();
        let replaced = !existing.is_empty();
        if existing.as_slice() == [path.clone()] && has_same_bytes(&path, &asset.bytes) {
            return Ok((to_asset(&asset.id, path, asset.format)?, replaced));
        }
        if let Some(backups) = self.backups.get(&asset.id) {
            // Several Markdown references can share a key. Compare against the original file
            // when a later reference rewrites the first one's bytes within the same item.
            if matches!(backups.as_slice(), [(original, backup)]
                if *original == path && has_same_bytes(backup, &asset.bytes))
            {
                self.restored_originals.insert(asset.id.clone());
            } else {
                self.restored_originals.remove(&asset.id);
            }
        } else {
            let mut backups = Vec::new();
            for original in &existing {
                let backup = self.directory.join(format!(".{}.bak", Uuid::new_v4()));
                if let Err(error) = fs::copy(original, &backup) {
                    let _ = fs::remove_file(&backup);
                    for (_, previous) in backups {
                        let _ = fs::remove_file(previous);
                    }
                    return Err(format!("Unable to back up previous note asset: {error}"));
                }
                backups.push((original.clone(), backup));
            }
            self.backups.insert(asset.id.clone(), backups);
        }
        write_new_asset(&path, &asset.bytes)?;
        for other in existing.iter().filter(|other| **other != path) {
            fs::remove_file(other)
                .map_err(|error| format!("Unable to remove previous note asset format: {error}"))?;
        }
        Ok((to_asset(&asset.id, path, asset.format)?, replaced))
    }

    pub(crate) fn has_changes(&self) -> bool {
        self.backups.len() != self.restored_originals.len()
    }

    pub(crate) fn commit(mut self) {
        self.committed = true;
    }
}

impl Drop for AssetWrites {
    fn drop(&mut self) {
        for (id, backups) in &self.backups {
            if !self.committed {
                for extension in EXTENSIONS {
                    let path = self.directory.join(format!("{id}.{extension}"));
                    if path.is_file() && !backups.iter().any(|(original, _)| *original == path) {
                        if let Err(error) = fs::remove_file(&path) {
                            eprintln!("Unable to roll back note asset {}: {error}", path.display());
                        }
                    }
                }
            }
            for (original, backup) in backups {
                let result = if self.committed {
                    fs::remove_file(backup)
                } else {
                    fs::rename(backup, original)
                };
                if let Err(error) = result {
                    eprintln!(
                        "Unable to finalize note asset backup {}: {error}",
                        backup.display()
                    );
                }
            }
        }
    }
}

#[tauri::command]
pub fn note_asset_import(app: AppHandle, bytes: Vec<u8>) -> Result<NoteAsset, String> {
    let directory = asset_directory(&app)?;
    let prepared = PreparedAsset::new(&directory, bytes, None)?;
    let mut writes = AssetWrites::new(directory);
    let (asset, _) = writes.write(prepared)?;
    writes.commit();
    Ok(asset)
}

#[tauri::command]
pub fn note_asset_resolve(app: AppHandle, id: String) -> Result<NoteAsset, String> {
    let directory = asset_directory(&app)?;
    let (path, format) = find_asset(&directory, &id)?;
    to_asset(&id, path, format)
}

#[tauri::command]
pub fn note_assets_find_orphans(
    app: AppHandle,
    referenced_ids: Vec<String>,
) -> Result<Vec<NoteAsset>, String> {
    let referenced = referenced_ids
        .iter()
        .map(|id| validate_id(id).map(|_| id.as_str()))
        .collect::<Result<HashSet<_>, _>>()?;
    list_assets(&asset_directory(&app)?, &referenced)
}

pub(crate) fn list_assets(
    directory: &Path,
    excluded: &HashSet<&str>,
) -> Result<Vec<NoteAsset>, String> {
    if !directory.exists() {
        return Ok(Vec::new());
    }
    let mut assets = Vec::new();
    for entry in fs::read_dir(directory)
        .map_err(|error| format!("Unable to inspect note assets: {error}"))?
    {
        let path = entry
            .map_err(|error| format!("Unable to inspect note asset: {error}"))?
            .path();
        let Some(stem) = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .map(str::to_string)
        else {
            continue;
        };
        if excluded.contains(stem.as_str()) || validate_id(&stem).is_err() {
            continue;
        }
        let extension = path
            .extension()
            .and_then(|extension| extension.to_str())
            .unwrap_or("");
        if !EXTENSIONS.contains(&extension) || !path.is_file() {
            continue;
        }
        let mut signature = Vec::with_capacity(12);
        fs::File::open(&path)
            .and_then(|file| file.take(12).read_to_end(&mut signature))
            .map_err(|error| format!("Unable to read note asset: {error}"))?;
        let format = validate_bytes(&signature)?;
        if format.extension == extension {
            let asset = to_asset(&stem, path, format)?;
            if asset.size > MAX_ASSET_BYTES {
                return Err("Image exceeds the 10 MiB attachment limit".into());
            }
            assets.push(asset);
        }
    }
    assets.sort_by(|left, right| left.id.cmp(&right.id));
    assets.dedup_by(|left, right| left.id == right.id);
    Ok(assets)
}

#[tauri::command]
pub fn note_assets_delete_orphans(
    app: AppHandle,
    ids: Vec<String>,
    referenced_ids: Vec<String>,
) -> Result<usize, String> {
    let referenced = referenced_ids
        .into_iter()
        .map(|id| validate_id(&id).map(|_| id))
        .collect::<Result<HashSet<_>, _>>()?;
    let directory = asset_directory(&app)?;
    for id in &ids {
        validate_id(id)?;
        if referenced.contains(id) {
            return Err("A selected asset is still referenced by a note".into());
        }
    }
    let mut deleted = 0;
    for id in ids {
        deleted += usize::from(delete_asset(&directory, &id)?);
    }
    Ok(deleted)
}

pub(crate) fn delete_asset(directory: &Path, id: &str) -> Result<bool, String> {
    validate_id(id)?;
    let mut deleted = false;
    for extension in EXTENSIONS {
        let path = path_for(directory, id, extension)?;
        match fs::remove_file(path) {
            Ok(()) => deleted = true,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("Unable to delete unused note asset: {error}")),
        }
    }
    Ok(deleted)
}

#[tauri::command]
pub fn note_assets_export(
    app: AppHandle,
    ids: Vec<String>,
) -> Result<Vec<NoteAssetBackup>, String> {
    if ids.len() > MAX_RESTORE_ASSETS {
        return Err("Too many note assets to export".into());
    }
    let directory = asset_directory(&app)?;
    let mut unique = HashSet::new();
    let mut assets = Vec::new();
    let mut total_size = 0usize;
    for id in ids {
        validate_id(&id)?;
        if !unique.insert(id.clone()) {
            continue;
        }
        let (path, format) = find_asset(&directory, &id)?;
        let bytes =
            fs::read(&path).map_err(|error| format!("Unable to read note asset: {error}"))?;
        total_size = total_size
            .checked_add(bytes.len())
            .ok_or_else(|| "Note assets are too large to export".to_string())?;
        if total_size > MAX_RESTORE_BYTES {
            return Err("Note assets exceed the 100 MiB backup limit".into());
        }
        let file_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| "Invalid note asset filename".to_string())?
            .to_string();
        assets.push(NoteAssetBackup {
            id,
            file_name,
            mime_type: format.mime_type.to_string(),
            bytes,
        });
    }
    Ok(assets)
}

#[tauri::command]
pub fn note_assets_restore(
    app: AppHandle,
    pending: State<'_, PendingNoteAssetRestores>,
    assets: Vec<NoteAssetBackup>,
) -> Result<NoteAssetRestore, String> {
    if assets.len() > MAX_RESTORE_ASSETS {
        return Err("Backup contains too many note assets".into());
    }
    let directory = asset_directory(&app)?;
    let mut validated = Vec::with_capacity(assets.len());
    let mut total_size = 0usize;
    let mut unique = HashSet::new();
    for asset in assets {
        validate_id(&asset.id)?;
        if !unique.insert(asset.id.clone()) {
            return Err("Backup contains duplicate note asset IDs".into());
        }
        let format = validate_bytes(&asset.bytes)?;
        if asset.mime_type != format.mime_type
            || asset.file_name != format!("{}.{}", asset.id, format.extension)
        {
            return Err("Backup note asset metadata does not match its contents".into());
        }
        total_size = total_size
            .checked_add(asset.bytes.len())
            .ok_or_else(|| "Backup note assets are too large".to_string())?;
        if total_size > MAX_RESTORE_BYTES {
            return Err("Backup note assets exceed the 100 MiB restore limit".into());
        }
        let path = path_for(&directory, &asset.id, format.extension)?;
        match find_asset(&directory, &asset.id) {
            Ok((existing_path, existing_format)) => {
                let existing = fs::read(existing_path)
                    .map_err(|error| format!("Unable to read existing note asset: {error}"))?;
                if existing != asset.bytes || existing_format.extension != format.extension {
                    return Err("A restored asset conflicts with an existing asset".into());
                }
            }
            Err(error) if error == "Note asset is missing" => {}
            Err(error) => return Err(error),
        }
        validated.push((asset.id, path, asset.bytes));
    }
    let restored_asset_ids = write_restored_assets(validated)?;
    let restore_token = if restored_asset_ids.is_empty() {
        None
    } else {
        let token = Uuid::new_v4().to_string();
        pending
            .0
            .lock()
            .map_err(|_| "Unable to track restored note assets".to_string())?
            .insert(token.clone(), restored_asset_ids.clone());
        Some(token)
    };
    Ok(NoteAssetRestore {
        restored_asset_ids,
        restore_token,
    })
}

fn write_restored_assets(
    validated: Vec<(String, PathBuf, Vec<u8>)>,
) -> Result<Vec<String>, String> {
    let mut restored_paths = Vec::new();
    let mut restored_ids = Vec::new();
    for (id, path, bytes) in validated {
        if path.exists() {
            continue;
        }
        if let Err(error) = write_new_asset(&path, &bytes) {
            for restored_path in restored_paths {
                let _ = fs::remove_file(restored_path);
            }
            return Err(error);
        }
        restored_paths.push(path);
        restored_ids.push(id);
    }
    Ok(restored_ids)
}

#[tauri::command]
pub fn note_assets_rollback_restore(
    app: AppHandle,
    pending: State<'_, PendingNoteAssetRestores>,
    restore_token: String,
) -> Result<usize, String> {
    let directory = asset_directory(&app)?;
    let mut restores = pending
        .0
        .lock()
        .map_err(|_| "Unable to access restored note assets".to_string())?;
    let ids = restores
        .get(&restore_token)
        .cloned()
        .ok_or_else(|| "Unknown note asset restore token".to_string())?;
    let deleted = rollback_asset_ids(&directory, ids)?;
    restores.remove(&restore_token);
    Ok(deleted)
}

#[tauri::command]
pub fn note_assets_finalize_restore(
    pending: State<'_, PendingNoteAssetRestores>,
    restore_token: String,
) -> Result<(), String> {
    let removed = pending
        .0
        .lock()
        .map_err(|_| "Unable to access restored note assets".to_string())?
        .remove(&restore_token);
    if removed.is_none() {
        return Err("Unknown note asset restore token".into());
    }
    Ok(())
}

fn rollback_asset_ids(directory: &Path, ids: Vec<String>) -> Result<usize, String> {
    if ids.len() > MAX_RESTORE_ASSETS {
        return Err("Too many note assets to roll back".into());
    }
    let mut paths = Vec::with_capacity(ids.len());
    for id in ids {
        validate_id(&id)?;
        match find_asset(directory, &id) {
            Ok((path, _)) => paths.push(path),
            Err(error) if error == "Note asset is missing" => {}
            Err(error) => return Err(error),
        }
    }
    for path in &paths {
        fs::remove_file(path)
            .map_err(|error| format!("Unable to roll back restored note asset: {error}"))?;
    }
    Ok(paths.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_supported_raster_signatures() {
        assert_eq!(
            image_format(b"\x89PNG\r\n\x1a\nrest").unwrap().extension,
            "png"
        );
        assert_eq!(image_format(b"\xff\xd8\xffrest").unwrap().extension, "jpg");
        assert_eq!(image_format(b"GIF89arest").unwrap().extension, "gif");
        assert_eq!(image_format(b"RIFF0000WEBPrest").unwrap().extension, "webp");
        assert!(image_format(b"<svg></svg>").is_none());
    }

    #[test]
    fn enforces_attachment_size_and_rejects_empty_files() {
        assert_eq!(validate_bytes(&[]).unwrap_err(), "Image is empty");
        let oversized = vec![0; MAX_ASSET_BYTES + 1];
        assert_eq!(
            validate_bytes(&oversized).unwrap_err(),
            "Image exceeds the 10 MiB attachment limit"
        );
    }

    #[test]
    fn rejects_paths_and_non_canonical_ids() {
        assert!(validate_id("../../secret").is_err());
        assert!(validate_id("550E8400-E29B-41D4-A716-446655440000").is_err());
        assert!(validate_id("550e8400-e29b-41d4-a716-446655440000").is_ok());
    }

    #[test]
    fn path_is_derived_from_validated_id_and_type() {
        let directory = Path::new("/managed/note-assets");
        let path = path_for(directory, "550e8400-e29b-41d4-a716-446655440000", "png").unwrap();
        assert_eq!(
            path,
            directory.join("550e8400-e29b-41d4-a716-446655440000.png")
        );
        assert!(path_for(directory, "../../secret", "png").is_err());
        assert!(path_for(directory, "550e8400-e29b-41d4-a716-446655440000", "../png").is_err());
    }

    #[test]
    fn a_partial_restore_removes_files_written_by_that_attempt() {
        let directory = std::env::temp_dir().join(format!("devdrivr-restore-{}", Uuid::new_v4()));
        fs::create_dir_all(&directory).unwrap();
        let first = directory.join("first.png");
        let blocked_parent = directory.join("blocked");
        fs::write(&blocked_parent, b"not a directory").unwrap();

        let error = write_restored_assets(vec![
            ("first".into(), first.clone(), b"first".to_vec()),
            (
                "second".into(),
                blocked_parent.join("second.png"),
                b"second".to_vec(),
            ),
        ])
        .unwrap_err();

        assert!(error.contains("Unable to create"));
        assert!(!first.exists());
        fs::remove_file(blocked_parent).unwrap();
        fs::remove_dir(directory).unwrap();
    }

    #[test]
    fn rollback_validates_all_ids_before_removing_existing_assets() {
        let directory = std::env::temp_dir().join(format!("devdrivr-rollback-{}", Uuid::new_v4()));
        fs::create_dir_all(&directory).unwrap();
        let id = "550e8400-e29b-41d4-a716-446655440000";
        let path = directory.join(format!("{id}.png"));
        fs::write(&path, b"\x89PNG\r\n\x1a\nrest").unwrap();

        assert!(rollback_asset_ids(&directory, vec![id.into(), "../../bad".into()]).is_err());
        assert!(path.exists());
        assert_eq!(rollback_asset_ids(&directory, vec![id.into()]).unwrap(), 1);
        assert!(!path.exists());
        fs::remove_dir(directory).unwrap();
    }
}
