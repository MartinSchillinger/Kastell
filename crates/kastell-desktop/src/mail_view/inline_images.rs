//! Embedded images of HTML mails.
//!
//! An HTML mail can carry its images as parts of the message and point at
//! them with `cid:` URLs. They belong to the message, so they load without
//! asking, unlike remote images: once a conversation is open, its image
//! parts are downloaded like attachments and the reader shows them as
//! `data:` URLs.

use std::sync::Arc;

use gpui_kit::Context;
use kastell_core::account::Account;
use kastell_core::crypto::pgp_mime::Opened;
use kastell_core::html::{can_embed, content_id, data_url, inline_image_parts};
use kastell_core::model::Email;
use kastell_core::service::Kastell;

use super::{MailView, OpenThread};
use crate::state::CoreTask;

/// An embedded image on the server.
pub(super) struct ImagePart {
    /// Its [`content_id`].
    cid: String,
    blob: String,
    media_type: String,
    name: String,
}

/// The embedded images of some messages of a conversation that are not
/// loaded yet.
pub(super) fn missing(thread: &OpenThread, emails: &[Email]) -> Vec<ImagePart> {
    emails
        .iter()
        .flat_map(inline_image_parts)
        .filter_map(|part| {
            let cid = content_id(part.cid.as_deref()?);
            let name = part.name.clone().unwrap_or_else(|| cid.clone());
            Some(ImagePart { cid, blob: part.blob_id.clone()?, media_type: part.media_type.clone(), name })
        })
        .filter(|part| !thread.inline_images.contains_key(&part.cid))
        .collect()
}

/// The embedded images of a message that Kastell decrypted: no server has
/// them.
pub(super) fn opened(opened: &Opened) -> Vec<(String, String)> {
    opened
        .attachments
        .iter()
        .filter(|part| can_embed(&part.media_type, part.data.len() as u64))
        .filter_map(|part| Some((content_id(part.cid.as_deref()?), data_url(&part.media_type, &part.data))))
        .collect()
}

/// Downloads embedded images one after the other into `images`, as `data:`
/// URLs by their [`content_id`].
pub(super) async fn load(core: &Kastell, account: &Account, parts: Vec<ImagePart>, images: &mut Vec<(String, String)>) {
    for ImagePart { cid, blob, media_type, name } in parts {
        match core.download_attachment(account, &blob, &media_type, &name).await {
            Ok(bytes) => images.push((cid, data_url(&media_type, &bytes))),
            // The image stays a placeholder; the part is still an attachment.
            Err(error) => tracing::warn!(%error, "could not load an embedded image"),
        }
    }
}

impl MailView {
    /// Downloads the embedded images of the open conversation in the background.
    pub(super) fn load_inline_images(&mut self, cx: &mut Context<Self>) {
        let Some(thread) = &self.thread else { return };
        let parts = missing(thread, &thread.emails);
        if parts.is_empty() {
            return;
        }
        let key = thread.key.clone();
        let account = thread.account.clone();
        cx.core_task(
            move |core| async move {
                let mut images = Vec::new();
                load(&core, &account, parts, &mut images).await;
                images
            },
            move |this, images, cx| {
                let Some(thread) = this.thread.as_mut().filter(|t| t.key == key) else { return };
                if images.is_empty() {
                    return;
                }
                Arc::make_mut(&mut thread.inline_images).extend(images);
                cx.notify();
            },
        );
    }

    /// How many embedded images of the open conversation are loaded.
    pub fn inline_images_loaded(&self) -> usize {
        self.thread.as_ref().map_or(0, |t| t.inline_images.len())
    }
}
