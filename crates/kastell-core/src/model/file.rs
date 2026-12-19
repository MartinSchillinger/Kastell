//! Files and folders of an account's file storage (JMAP FileNode,
//! draft-ietf-jmap-filenode).

use serde::{Deserialize, Serialize};

/// What a node of the file storage is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum FileKind {
    #[default]
    File,
    Directory,
    /// A link to another node; Kastell shows it but does not follow it.
    SymLink,
}

/// A file or folder. Folders have no blob, size or media type.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileNode {
    pub id: String,
    /// The folder it is in; `None` at the top.
    #[serde(default)]
    pub parent_id: Option<String>,
    #[serde(rename = "@type", default)]
    pub kind: FileKind,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub blob_id: Option<String>,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub media_type: Option<String>,
    /// When the content last changed, as an RFC 3339 UTC date.
    #[serde(default)]
    pub modified: Option<String>,
}

impl FileNode {
    pub fn is_folder(&self) -> bool {
        self.kind == FileKind::Directory
    }

    /// The media type to download it as.
    pub fn media_type(&self) -> &str {
        self.media_type.as_deref().unwrap_or("application/octet-stream")
    }
}

/// What to do when a folder already holds a node of the same name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnExists {
    /// Fail with [`crate::Error::FileExists`].
    Fail,
    /// Keep both: the server gives the new one a free name, such as
    /// "Bericht (2).pdf".
    Rename,
    /// Replace the old one.
    Replace,
}

/// Sorts folders first, then by name, case ignored.
pub fn sort_files(files: &mut [FileNode]) {
    files.sort_by(|a, b| {
        b.is_folder().cmp(&a.is_folder()).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
}

/// The path of a node from the top, as folder names, the node itself last.
/// Stops at nodes it cannot find (or at a loop).
pub fn file_path<'a>(files: &'a [FileNode], id: &str) -> Vec<&'a FileNode> {
    let mut path = Vec::new();
    let mut next = Some(id);
    while let Some(id) = next {
        let Some(node) = files.iter().find(|f| f.id == id) else { break };
        if path.iter().any(|p: &&FileNode| p.id == node.id) {
            break;
        }
        path.push(node);
        next = node.parent_id.as_deref();
    }
    path.reverse();
    path
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: &str, parent: Option<&str>, kind: FileKind, name: &str) -> FileNode {
        FileNode { id: id.into(), parent_id: parent.map(Into::into), kind, name: name.into(), ..FileNode::default() }
    }

    #[test]
    fn reads_jmap_file_nodes() {
        let json = r#"{"id":"c","parentId":"b","@type":"File","blobId":"x","size":12,"name":"a.txt",
            "mediaType":"text/plain","modified":"2026-12-19T14:26:40Z","executable":false}"#;
        let file: FileNode = serde_json::from_str(json).unwrap();
        assert_eq!(file.kind, FileKind::File);
        assert_eq!(file.parent_id.as_deref(), Some("b"));
        assert_eq!(file.size, 12);
        let folder: FileNode =
            serde_json::from_str(r#"{"id":"b","parentId":null,"@type":"Directory","name":"P"}"#).unwrap();
        assert!(folder.is_folder());
        assert_eq!(folder.media_type(), "application/octet-stream");
    }

    #[test]
    fn sorts_folders_first_and_finds_paths() {
        let mut files = vec![
            node("1", None, FileKind::File, "b.txt"),
            node("2", None, FileKind::Directory, "Zeug"),
            node("3", Some("2"), FileKind::Directory, "Alt"),
            node("4", Some("3"), FileKind::File, "A.txt"),
        ];
        sort_files(&mut files);
        let names: Vec<_> = files.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["Alt", "Zeug", "A.txt", "b.txt"]);
        let path: Vec<_> = file_path(&files, "4").iter().map(|f| f.name.as_str()).collect();
        assert_eq!(path, ["Zeug", "Alt", "A.txt"]);
    }
}
