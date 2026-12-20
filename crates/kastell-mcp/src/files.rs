//! File storage tools beyond reading: folders, uploads, renaming, moving
//! and deleting.

use base64::Engine as _;
use kastell_core::model::OnExists;

use super::*;

/// Largest file upload_file takes.
const UPLOAD_LIMIT: usize = 10 * 1024 * 1024;

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CreateFolderArgs {
    /// Account id or email address, from list_accounts.
    pub account: String,
    pub name: String,
    /// Parent folder (id or path); the top when empty.
    #[serde(default)]
    pub folder: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct UploadArgs {
    /// Account id or email address, from list_accounts.
    pub account: String,
    /// File name with extension, such as "notes.md".
    pub name: String,
    /// Folder (id or path); the top when empty.
    #[serde(default)]
    pub folder: Option<String>,
    /// The content as text. Give either text or base64.
    #[serde(default)]
    pub text: Option<String>,
    /// The content as base64, for files that are not text. At most 10 MB.
    #[serde(default)]
    pub base64: Option<String>,
    /// Replace a file of the same name. By default both are kept and the new
    /// one gets a free name.
    #[serde(default)]
    pub replace: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct RenameFileArgs {
    /// Account id or email address, from list_accounts.
    pub account: String,
    /// The file or folder: its id or path.
    pub file: String,
    pub name: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct MoveFilesArgs {
    /// Account id or email address, from list_accounts.
    pub account: String,
    /// Files or folders: ids or paths.
    pub files: Vec<String>,
    /// Target folder (id or path); the top when empty.
    #[serde(default)]
    pub folder: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct DeleteFilesArgs {
    /// Account id or email address, from list_accounts.
    pub account: String,
    /// Files or folders: ids or paths. Folders go with everything in them.
    pub files: Vec<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct FileChanged {
    pub file: FileInfo,
}

#[tool_router(router = file_router, vis = "pub(crate)")]
impl KastellMcp {
    #[tool(description = "Create a folder in the account's file storage. Needs draft access.")]
    async fn create_folder(&self, Parameters(args): Parameters<CreateFolderArgs>) -> Result<Json<FileChanged>, String> {
        let (account, _) = self.account(&args.account, Access::Draft)?;
        let name = file_name(&args.name)?;
        let files = self.files(&account).await?;
        let parent = folder(&files, &args.folder)?;
        let created = self.core.create_file_folder(&account, parent.as_deref(), name).await.map_err(error)?;
        self.changed(&account, &created.id)
    }

    #[tool(description = "Store a file in the account's file storage, from text or base64 (at most 10 MB). \
        Needs draft access.")]
    async fn upload_file(&self, Parameters(args): Parameters<UploadArgs>) -> Result<Json<FileChanged>, String> {
        let (account, _) = self.account(&args.account, Access::Draft)?;
        let name = file_name(&args.name)?;
        let data = match (&args.text, &args.base64) {
            (Some(text), None) => text.clone().into_bytes(),
            (None, Some(encoded)) => {
                let cleaned: String = encoded.chars().filter(|c| !c.is_whitespace()).collect();
                base64::engine::general_purpose::STANDARD
                    .decode(cleaned)
                    .map_err(|e| format!("The base64 content is not valid: {e}"))?
            }
            _ => return Err("Give the content either as text or as base64.".into()),
        };
        if data.len() > UPLOAD_LIMIT {
            return Err("The file is larger than 10 MB.".into());
        }
        let files = self.files(&account).await?;
        let parent = folder(&files, &args.folder)?;
        let on_exists = if args.replace { OnExists::Replace } else { OnExists::Rename };
        let stored = self.core.upload_file(&account, parent.as_deref(), name, data, on_exists).await.map_err(error)?;
        self.changed(&account, &stored.id)
    }

    #[tool(description = "Rename a file or folder of the account's file storage. Needs draft access.")]
    async fn rename_file(&self, Parameters(args): Parameters<RenameFileArgs>) -> Result<Json<FileChanged>, String> {
        let (account, _) = self.account(&args.account, Access::Draft)?;
        let name = file_name(&args.name)?;
        let files = self.files(&account).await?;
        let id = find_file(&files, &args.file)?.id.clone();
        self.core.rename_file(&account, &id, name).await.map_err(error)?;
        self.changed(&account, &id)
    }

    #[tool(description = "Move files and folders into another folder of the account's file storage. Needs \
        draft access.")]
    async fn move_files(&self, Parameters(args): Parameters<MoveFilesArgs>) -> Result<Json<Done>, String> {
        let (account, _) = self.account(&args.account, Access::Draft)?;
        let files = self.files(&account).await?;
        let ids = file_ids(&files, &args.files)?;
        let parent = folder(&files, &args.folder)?;
        if let Some(parent) = &parent
            && ids.iter().any(|id| id == parent || file_path(&files, parent).iter().any(|n| &n.id == id))
        {
            return Err("A folder cannot move into itself.".into());
        }
        self.core.move_files(&account, &ids, parent.as_deref()).await.map_err(error)?;
        Ok(Json(Done { result: format!("Moved {} item(s).", ids.len()) }))
    }

    #[tool(description = "Ask to delete files or folders (with everything in them) of the account's file \
        storage. Needs draft access. The user must confirm in the Kastell window; this waits up to five minutes.")]
    async fn delete_files(&self, Parameters(args): Parameters<DeleteFilesArgs>) -> Result<Json<Done>, String> {
        let (account, _) = self.account(&args.account, Access::Draft)?;
        let files = self.files(&account).await?;
        let ids = file_ids(&files, &args.files)?;
        let names = ids
            .iter()
            .filter_map(|id| files.iter().find(|f| &f.id == id))
            .map(|f| {
                let info = file_info(&files, f);
                if info.folder.is_empty() { info.name } else { format!("{}/{}", info.folder, info.name) }
            })
            .collect::<Vec<_>>();
        self.confirmed(&account, Action::DeleteFiles { names: names.clone() }).await?;
        self.core.delete_files(&account, &ids).await.map_err(error)?;
        Ok(Json(Done { result: format!("Deleted {}.", names.join(", ")) }))
    }
}

impl KastellMcp {
    fn changed(&self, account: &Account, id: &str) -> Result<Json<FileChanged>, String> {
        let files = self.core.cached_files(account.id).map_err(error)?;
        let file = files.iter().find(|f| f.id == id).ok_or("The file is not listed yet.")?;
        Ok(Json(FileChanged { file: file_info(&files, file) }))
    }
}

fn file_name(name: &str) -> Result<&str, String> {
    let name = name.trim();
    if name.is_empty() || name.contains('/') {
        return Err("Give a name without slashes.".into());
    }
    Ok(name)
}

/// A folder's id from an id or path; `None` for the top.
fn folder(files: &[FileNode], key: &Option<String>) -> Result<Option<String>, String> {
    let Some(key) = nonempty(key) else { return Ok(None) };
    let node = find_file(files, key)?;
    if !node.is_folder() {
        return Err(format!("{key} is a file, not a folder."));
    }
    Ok(Some(node.id.clone()))
}

fn file_ids(files: &[FileNode], keys: &[String]) -> Result<Vec<String>, String> {
    let keys: Vec<&str> = keys.iter().map(|k| k.trim()).filter(|k| !k.is_empty()).collect();
    if keys.is_empty() {
        return Err("Name at least one file or folder.".into());
    }
    let mut ids = Vec::new();
    for key in keys {
        let id = find_file(files, key)?.id.clone();
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    Ok(ids)
}
