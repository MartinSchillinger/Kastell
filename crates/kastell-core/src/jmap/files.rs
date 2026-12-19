//! The account's file storage on the server: JMAP FileNode
//! (`urn:ietf:params:jmap:filenode`, draft-ietf-jmap-filenode), which
//! Stalwart offers to every account. Folders and files are nodes; a file's
//! content is a blob, uploaded and downloaded like attachments.

use std::path::Path;

use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;

use super::client::{GetResponse, check_set_errors, response_args, send_with_retry};
use super::{JmapClient, MethodCall, capability};
use crate::model::{FileNode, OnExists};
use crate::{Error, Result};

const USING: &[&str] = &[capability::CORE, capability::FILENODE];

/// The properties Kastell keeps of a node.
const PROPERTIES: &[&str] = &["id", "parentId", "@type", "name", "blobId", "size", "mediaType", "modified"];

/// What changed in the file storage since a state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileChanges {
    pub new_state: String,
    pub has_more: bool,
    /// Created and updated nodes.
    pub changed: Vec<FileNode>,
    pub destroyed: Vec<String>,
}

impl JmapClient {
    /// Whether the server has file storage for the account.
    pub fn has_files(&self) -> bool {
        self.shared_owner.is_none() && self.session().primary_account(capability::FILENODE).is_some()
    }

    fn files_account(&self) -> Result<String> {
        if self.shared_owner.is_some() {
            return Err(Error::MissingCapability(capability::FILENODE.into()));
        }
        self.session()
            .primary_account(capability::FILENODE)
            .map(str::to_owned)
            .ok_or_else(|| Error::MissingCapability(capability::FILENODE.into()))
    }

    /// Every node of the storage, and the state to ask for changes from.
    pub async fn all_files(&self) -> Result<(Vec<FileNode>, String)> {
        let account = self.files_account()?;
        let call = MethodCall(
            "FileNode/get".into(),
            json!({"accountId": account, "ids": null, "properties": PROPERTIES}),
            "g".into(),
        );
        let responses = self.call(USING, &[call]).await?;
        let got: GetResponse<FileNode> = serde_json::from_value(response_args(&responses, "g")?.clone())?;
        Ok((got.list, got.state))
    }

    /// What changed since `state`, at most `max` nodes at a time.
    pub async fn file_changes(&self, state: &str, max: u64) -> Result<FileChanges> {
        let account = self.files_account()?;
        let get = |path: &str, id: &str| {
            MethodCall(
                "FileNode/get".into(),
                json!({
                    "accountId": account,
                    "#ids": {"resultOf": "c", "name": "FileNode/changes", "path": path},
                    "properties": PROPERTIES
                }),
                id.into(),
            )
        };
        let calls = [
            MethodCall(
                "FileNode/changes".into(),
                json!({"accountId": account, "sinceState": state, "maxChanges": max}),
                "c".into(),
            ),
            get("/created", "n"),
            get("/updated", "u"),
        ];
        let responses = self.call(USING, &calls).await?;
        let changes = response_args(&responses, "c")?;
        let created: GetResponse<FileNode> = serde_json::from_value(response_args(&responses, "n")?.clone())?;
        let updated: GetResponse<FileNode> = serde_json::from_value(response_args(&responses, "u")?.clone())?;
        Ok(FileChanges {
            new_state: changes["newState"].as_str().unwrap_or_default().to_owned(),
            has_more: changes["hasMoreChanges"].as_bool().unwrap_or(false),
            changed: created.list.into_iter().chain(updated.list).collect(),
            destroyed: serde_json::from_value(changes["destroyed"].clone()).unwrap_or_default(),
        })
    }

    /// Nodes by id. Missing ones are left out.
    pub async fn files(&self, ids: &[String]) -> Result<Vec<FileNode>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let account = self.files_account()?;
        let call = MethodCall(
            "FileNode/get".into(),
            json!({"accountId": account, "ids": ids, "properties": PROPERTIES}),
            "g".into(),
        );
        let responses = self.call(USING, &[call]).await?;
        let got: GetResponse<FileNode> = serde_json::from_value(response_args(&responses, "g")?.clone())?;
        Ok(got.list)
    }

    /// Creates a folder in `parent` (`None` at the top).
    pub async fn create_folder(&self, parent: Option<&str>, name: &str) -> Result<FileNode> {
        self.create_node(json!({"@type": "Directory", "parentId": parent, "name": name}), OnExists::Fail).await
    }

    /// Creates a file from an uploaded blob.
    pub async fn create_file(
        &self,
        parent: Option<&str>,
        name: &str,
        blob_id: &str,
        media_type: &str,
        on_exists: OnExists,
    ) -> Result<FileNode> {
        let node = json!({
            "@type": "File", "parentId": parent, "name": name, "blobId": blob_id, "mediaType": media_type
        });
        self.create_node(node, on_exists).await
    }

    async fn create_node(&self, mut node: Value, on_exists: OnExists) -> Result<FileNode> {
        let account = self.files_account()?;
        let name = node["name"].as_str().unwrap_or_default().to_owned();
        let mut args = json!({"accountId": account, "create": {"n": node.clone()}});
        match on_exists {
            OnExists::Fail => {}
            OnExists::Rename => args["onExists"] = json!("rename"),
            OnExists::Replace => args["onExists"] = json!("replace"),
        }
        let responses = self.call(USING, &[MethodCall("FileNode/set".into(), args, "s".into())]).await?;
        let result = response_args(&responses, "s")?;
        file_set_error(result, "notCreated", &name)?;
        let created = &result["created"]["n"];
        // The server answers with what it set or changed; the rest is ours.
        let object = node.as_object_mut().expect("a node is an object");
        if let Some(answer) = created.as_object() {
            for (key, value) in answer {
                object.insert(key.clone(), value.clone());
            }
        }
        Ok(serde_json::from_value(node)?)
    }

    /// Renames a node and/or moves it to another folder (`Some(None)` for
    /// the top).
    pub async fn update_file(&self, id: &str, name: Option<&str>, parent: Option<Option<&str>>) -> Result<()> {
        let account = self.files_account()?;
        let mut patch = serde_json::Map::new();
        if let Some(name) = name {
            patch.insert("name".into(), json!(name));
        }
        if let Some(parent) = parent {
            patch.insert("parentId".into(), json!(parent));
        }
        let args = json!({"accountId": account, "update": {id: patch}});
        let responses = self.call(USING, &[MethodCall("FileNode/set".into(), args, "s".into())]).await?;
        file_set_error(response_args(&responses, "s")?, "notUpdated", name.unwrap_or_default())
    }

    /// Deletes nodes, folders with everything in them.
    pub async fn delete_files(&self, ids: &[String]) -> Result<()> {
        let account = self.files_account()?;
        let args = json!({"accountId": account, "destroy": ids, "onDestroyRemoveChildren": true});
        let responses = self.call(USING, &[MethodCall("FileNode/set".into(), args, "s".into())]).await?;
        check_set_errors(response_args(&responses, "s")?, "notDestroyed")
    }

    /// The ids of nodes whose name or content contains `text`, as the
    /// server searches them.
    pub async fn search_files(&self, text: &str, limit: usize) -> Result<Vec<String>> {
        let account = self.files_account()?;
        let call = MethodCall(
            "FileNode/query".into(),
            json!({"accountId": account, "filter": {"text": text}, "limit": limit}),
            "q".into(),
        );
        let responses = self.call(USING, &[call]).await?;
        Ok(serde_json::from_value(response_args(&responses, "q")?["ids"].clone())?)
    }

    /// Uploads content for a file.
    pub async fn upload_file_content(&self, data: Vec<u8>, media_type: &str) -> Result<crate::model::UploadedBlob> {
        let account = self.files_account()?;
        self.upload_to(&account, data, media_type).await
    }

    /// The content of a file.
    pub async fn file_content(&self, file: &FileNode) -> Result<Vec<u8>> {
        let account = self.files_account()?;
        let blob = file.blob_id.as_deref().ok_or_else(|| Error::Jmap {
            kind: "notFound".into(),
            description: format!("{} has no content", file.name),
        })?;
        let url = self.download_url(&account, blob, file.media_type(), &file.name)?;
        let response = send_with_retry(|| self.credentials().apply(self.http().get(url.clone()))).await?;
        check_download(&response, &url)?;
        Ok(response.bytes().await?.to_vec())
    }

    /// Writes the content of a file to `path`, piece by piece. A partly
    /// downloaded `<path>.part` from an earlier try is continued with an
    /// HTTP Range request where the server allows it.
    pub async fn download_file(&self, file: &FileNode, path: &Path) -> Result<()> {
        let account = self.files_account()?;
        let blob = file.blob_id.as_deref().ok_or_else(|| Error::Jmap {
            kind: "notFound".into(),
            description: format!("{} has no content", file.name),
        })?;
        let url = self.download_url(&account, blob, file.media_type(), &file.name)?;
        let mut part = path.as_os_str().to_owned();
        part.push(".part");
        let part = std::path::PathBuf::from(part);
        let have = tokio::fs::metadata(&part).await.map(|m| m.len()).unwrap_or(0);
        let resume = have > 0 && have < file.size;
        let response = send_with_retry(|| {
            let request = self.http().get(url.clone());
            let request = if resume { request.header("Range", format!("bytes={have}-")) } else { request };
            self.credentials().apply(request)
        })
        .await?;
        check_download(&response, &url)?;
        let partial = response.status() == reqwest::StatusCode::PARTIAL_CONTENT;
        let mut out = if resume && partial {
            tokio::fs::OpenOptions::new().append(true).open(&part).await?
        } else {
            tokio::fs::File::create(&part).await?
        };
        let mut response = response;
        while let Some(chunk) = response.chunk().await? {
            out.write_all(&chunk).await?;
        }
        out.flush().await?;
        drop(out);
        tokio::fs::rename(&part, path).await?;
        Ok(())
    }
}

fn check_download(response: &reqwest::Response, url: &url::Url) -> Result<()> {
    let status = response.status();
    if status == reqwest::StatusCode::UNAUTHORIZED {
        return Err(Error::Unauthorized);
    }
    if !status.is_success() {
        return Err(Error::from_status(status.as_u16(), url.to_string()));
    }
    Ok(())
}

/// Turns the server's "alreadyExists" into [`Error::FileExists`].
fn file_set_error(result: &Value, field: &str, name: &str) -> Result<()> {
    if let Some(error) = result[field].as_object().and_then(|m| m.values().next())
        && error["type"] == "alreadyExists"
    {
        return Err(Error::FileExists {
            name: name.to_owned(),
            existing_id: error["existingId"].as_str().unwrap_or_default().to_owned(),
        });
    }
    check_set_errors(result, field)
}
