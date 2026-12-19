//! Embedded images of HTML mails.
//!
//! An HTML mail can carry its images as parts of the message and point at
//! them with `cid:` URLs. They belong to the message, so they load without
//! asking, unlike remote images: once a conversation is open, its image
//! parts are downloaded like attachments and the reader shows them as
//! `data:` URLs.

use std::sync::Arc;

use gpui_kit::Context;
use kastell_core::html::{content_id, data_url, inline_image_parts};

use super::MailView;
use crate::state::AppState;

impl MailView {
    /// Downloads the embedded images of the open conversation in the background.
    pub(super) fn load_inline_images(&mut self, cx: &mut Context<Self>) {
        let Some(thread) = &self.thread else { return };
        let parts: Vec<(String, String, String, String)> = thread
            .emails
            .iter()
            .flat_map(inline_image_parts)
            .filter_map(|part| {
                let cid = content_id(part.cid.as_deref()?);
                let name = part.name.clone().unwrap_or_else(|| cid.clone());
                Some((cid, part.blob_id.clone()?, part.media_type.clone(), name))
            })
            .filter(|(cid, ..)| !thread.inline_images.contains_key(cid))
            .collect();
        if parts.is_empty() {
            return;
        }
        let thread_id = thread.thread_id.clone();
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let account = self.account.clone();
        let task = state.run(async move {
            let mut images = Vec::new();
            for (cid, blob, media_type, name) in parts {
                match core.download_attachment(&account, &blob, &media_type, &name).await {
                    Ok(bytes) => images.push((cid, data_url(&media_type, &bytes))),
                    // The image stays a placeholder; the part is still an attachment.
                    Err(error) => tracing::warn!(%error, "could not load an embedded image"),
                }
            }
            images
        });
        cx.spawn(async move |this, cx| {
            let images = task.await;
            this.update(cx, |this, cx| {
                let Some(thread) = this.thread.as_mut().filter(|t| t.thread_id == thread_id) else { return };
                if images.is_empty() {
                    return;
                }
                Arc::make_mut(&mut thread.inline_images).extend(images);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// How many embedded images of the open conversation are loaded.
    pub fn inline_images_loaded(&self) -> usize {
        self.thread.as_ref().map_or(0, |t| t.inline_images.len())
    }
}
