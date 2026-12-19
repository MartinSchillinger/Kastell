use super::*;
use kastell_core::account::Account;
use kastell_core::compose::{Attachment, Draft};
use kastell_core::model::{Address, FileKind, OnExists};

fn tag() -> String {
    format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos())
}

async fn signed_in(server: &Server) -> (Kastell, Account) {
    let kastell = Kastell::new(http_client(), Store::open_in_memory().unwrap(), Arc::new(MemoryStore::default()));
    let email = EmailAddress::parse(&server.email).unwrap();
    let account = kastell
        .add_password_account(email, server.session_url.clone(), server.email.clone(), server.password.clone())
        .await
        .unwrap();
    (kastell, account)
}

/// Folders and files on the server: create, upload, name clashes,
/// rename, move, search the content, download, delete.
#[tokio::test]
async fn keeps_files_and_folders_on_the_server() {
    let Some(server) = server() else { return };
    let (kastell, account) = signed_in(&server).await;
    assert!(kastell.has_files(&account).await.unwrap(), "Stalwart has file storage");
    kastell.sync_files(&account).await.unwrap();

    let tag = tag();
    let folder = kastell.create_file_folder(&account, None, &format!("Ablage {tag}")).await.unwrap();
    assert_eq!(folder.kind, FileKind::Directory);
    let text = format!("Inhalt {tag}");
    let file = kastell
        .upload_file(&account, Some(&folder.id), "notiz.txt", text.clone().into_bytes(), OnExists::Fail)
        .await
        .unwrap();
    assert_eq!(file.parent_id.as_deref(), Some(folder.id.as_str()));
    assert_eq!(file.size, text.len() as u64);
    assert_eq!(file.media_type.as_deref(), Some("text/plain"));
    let cached = kastell.cached_files(account.id).unwrap();
    assert!(cached.iter().any(|f| f.id == file.id && f.name == "notiz.txt"), "cached after the upload");

    // The same name again: refused, or stored next to it.
    let clash = kastell.upload_file(&account, Some(&folder.id), "notiz.txt", b"x".to_vec(), OnExists::Fail).await;
    assert!(matches!(clash, Err(kastell_core::Error::FileExists { .. })), "{clash:?}");
    let second =
        kastell.upload_file(&account, Some(&folder.id), "notiz.txt", b"x".to_vec(), OnExists::Rename).await.unwrap();
    assert_ne!(second.name, "notiz.txt");

    // Rename and move.
    kastell.rename_file(&account, &second.id, "zweite.txt").await.unwrap();
    let inner = kastell.create_file_folder(&account, Some(&folder.id), "Innen").await.unwrap();
    kastell.move_files(&account, std::slice::from_ref(&second.id), Some(&inner.id)).await.unwrap();
    let moved = kastell.cached_files(account.id).unwrap().into_iter().find(|f| f.id == second.id).unwrap();
    assert_eq!((moved.name.as_str(), moved.parent_id.as_deref()), ("zweite.txt", Some(inner.id.as_str())));

    // The server searches the content too; indexing may take a moment.
    let mut found = Vec::new();
    for _ in 0..40 {
        found = kastell.search_files(&account, &tag, 20).await.unwrap();
        if found.iter().any(|f| f.id == file.id) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
    assert!(found.iter().any(|f| f.id == file.id), "{found:?}");

    // Download, in one go and to a file.
    assert_eq!(kastell.file_content(&account, &file).await.unwrap(), text.as_bytes());
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("notiz.txt");
    kastell.download_file(&account, &file, &path).await.unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    // A broken-off download is continued where it stopped.
    std::fs::write(dir.path().join("weiter.txt.part"), &text.as_bytes()[..4]).unwrap();
    kastell.download_file(&account, &file, &dir.path().join("weiter.txt")).await.unwrap();
    assert_eq!(std::fs::read_to_string(dir.path().join("weiter.txt")).unwrap(), text);

    // Changes made elsewhere arrive with the next sync.
    let other = Kastell::new(http_client(), Store::open_in_memory().unwrap(), Arc::new(MemoryStore::default()));
    let elsewhere = other
        .add_password_account(
            EmailAddress::parse(&server.email).unwrap(),
            server.session_url.clone(),
            server.email.clone(),
            server.password.clone(),
        )
        .await
        .unwrap();
    other.create_file_folder(&elsewhere, Some(&folder.id), "Von woanders").await.unwrap();
    assert!(kastell.sync_files(&account).await.unwrap());
    assert!(kastell.cached_files(account.id).unwrap().iter().any(|f| f.name == "Von woanders"));

    // Deleting a folder takes everything in it.
    kastell.delete_files(&account, std::slice::from_ref(&folder.id)).await.unwrap();
    let left = kastell.cached_files(account.id).unwrap();
    assert!(!left.iter().any(|f| [&folder.id, &file.id, &second.id, &inner.id].contains(&&f.id)), "{left:?}");
}

/// Attachments go into the file storage without a download, and files
/// go out as attachments without an upload.
#[tokio::test]
async fn moves_attachments_between_mail_and_files() {
    let Some(server) = server() else { return };
    let (kastell, account) = signed_in(&server).await;
    let tag = tag();
    let identity = kastell.identities(&account).await.unwrap().into_iter().find(|i| i.email == server.email).unwrap();

    // A file of the storage as an attachment.
    let folder = kastell.create_file_folder(&account, None, &format!("Mail {tag}")).await.unwrap();
    let text = format!("Dateiinhalt {tag}");
    let file = kastell
        .upload_file(&account, Some(&folder.id), "bericht.txt", text.clone().into_bytes(), OnExists::Fail)
        .await
        .unwrap();
    let mut draft = Draft::new(&identity);
    draft.to = vec![Address { name: None, email: server.email.clone() }];
    draft.subject = format!("Aus Dateien {tag}");
    draft.attachments.push(kastell.file_as_attachment(&file).unwrap());
    kastell.send(&account, &draft, 0).await.unwrap();

    let inbox = kastell.mailbox_with_role(&account, MailboxRole::Inbox).await.unwrap();
    let mut received = None;
    for _ in 0..40 {
        let listing = kastell.sync_listing(&account, &inbox, 100).await.unwrap();
        received = listing.into_iter().find(|e| e.email.subject == Some(draft.subject.clone())).map(|e| e.email);
        if received.is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
    let received = received.expect("the mail arrived");
    let thread = kastell.open_thread(&account, &received.thread_id).await.unwrap();
    let message = thread.iter().find(|e| e.is_in(&inbox)).unwrap();
    let part = message.attachments.first().expect("the file came along");
    assert_eq!(part.name.as_deref(), Some("bericht.txt"));

    // And back into the storage, as a new file.
    let attachment = Attachment {
        blob_id: part.blob_id.clone().unwrap(),
        name: part.name.clone().unwrap(),
        media_type: part.media_type.clone(),
        size: part.size,
    };
    let saved = kastell.save_attachment_to_files(&account, &attachment, Some(&folder.id)).await.unwrap();
    assert_ne!(saved.id, file.id);
    assert_ne!(saved.name, "bericht.txt", "the name was taken, so it got another");
    assert_eq!(kastell.file_content(&account, &saved).await.unwrap(), text.as_bytes());
    kastell.delete_files(&account, std::slice::from_ref(&folder.id)).await.unwrap();
}
