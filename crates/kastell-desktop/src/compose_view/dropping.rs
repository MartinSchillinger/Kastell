//! Files dragged from the file manager onto a message, and the images in
//! its text.
//!
//! An image can stand in the text or go along as a file, so Kastell asks.
//! All other files can only be attached. Images in the text are attachments
//! with a Content-ID that the text shows; see [`Attachment::cid`]. One that
//! is deleted from the text stays with the pane, for "Undo", but not with
//! the message.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use gpui_kit::component::ActiveTheme;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::{
    AnyElement, App, Context, FocusHandle, Focusable, FontWeight, Image, ImageFormat, IntoElement, ParentElement,
    Pixels, Point, Role, Styled, TestSupportExt, Window, div, prelude::*,
};
use kastell_core::compose::Attachment;
use kastell_core::html::content_id;
use kastell_core::richtext::Pos;

use super::{ComposeView, Status};
use crate::access_keys::AccessKeys;
use crate::commands::ClearSelection;
use crate::i18n::{t, t_args};
use crate::state::CoreTask;
use crate::text_size::sized;
use crate::toast;

/// The question what to do with dropped images.
pub(super) struct EmbedQuestion {
    images: Vec<PathBuf>,
    /// Where in the text they were dropped, if they were.
    at: Option<Pos>,
    /// The button Enter presses.
    embed: FocusHandle,
}

/// The answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropChoice {
    Embed,
    Attach,
    Cancel,
}

fn picture(media_type: &str, data: &[u8]) -> Option<Arc<Image>> {
    let format = ImageFormat::from_mime_type(&media_type.to_ascii_lowercase())?;
    Some(Arc::new(Image::from_bytes(format, data.to_vec())))
}

impl ComposeView {
    /// Takes files dropped at a point of the window: asks about images and
    /// attaches the others.
    pub fn drop_files(&mut self, paths: Vec<PathBuf>, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        if self.status != Status::Editing || paths.is_empty() {
            return;
        }
        let at = self.body.read(cx).place_at(at);
        // Until it is known what they are, the message must not go out.
        self.uploading += 1;
        cx.core_task_in(
            window,
            move |core| async move { core.sort_files(paths).await },
            move |this, files, window, cx| {
                this.uploading -= 1;
                for folder in &files.folders {
                    let name = folder.file_name().unwrap_or(folder.as_os_str()).to_string_lossy();
                    toast::error(t_args(cx, "compose-drop-folder", &[("name", &name)]), cx);
                }
                if this.leaving {
                    // Nobody is there to answer. Attached, nothing is lost.
                    this.attach([files.others, files.images].concat(), cx);
                    this.finish_leaving(cx);
                    return;
                }
                this.attach(files.others, cx);
                if !files.images.is_empty() {
                    let embed = cx.focus_handle();
                    window.focus(&embed, cx);
                    this.embed_question = Some(EmbedQuestion { images: files.images, at, embed });
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    /// Whether the pane asks what to do with dropped images.
    pub fn is_asking(&self) -> bool {
        self.embed_question.is_some()
    }

    pub fn answer_drop(&mut self, choice: DropChoice, window: &mut Window, cx: &mut Context<Self>) {
        let Some(question) = self.embed_question.take() else { return };
        window.focus(&self.body.focus_handle(cx), cx);
        match choice {
            DropChoice::Embed => self.embed(question.images, question.at, cx),
            DropChoice::Attach => self.attach(question.images, cx),
            DropChoice::Cancel => {}
        }
        cx.notify();
    }

    /// The pane is left with the question open: attached, nothing is lost.
    pub(super) fn attach_unanswered(&mut self, cx: &mut Context<Self>) {
        if let Some(question) = self.embed_question.take() {
            self.attach(question.images, cx);
        }
    }

    /// Puts images into the text, at the caret if not elsewhere.
    pub fn embed(&mut self, paths: Vec<PathBuf>, at: Option<Pos>, cx: &mut Context<Self>) {
        self.uploading += 1;
        cx.core_task(
            move |core| async move {
                let mut files = Vec::new();
                for path in paths {
                    files.push(core.embed_file(&path).await);
                }
                files
            },
            move |this, files, cx| {
                this.uploading -= 1;
                let mut images = Vec::new();
                for file in files {
                    match file {
                        Ok((attachment, image)) => {
                            let data = attachment.file.content().unwrap_or_default();
                            images.push((image, picture(&attachment.media_type, data)));
                            this.draft.attachments.push(attachment);
                        }
                        Err(error) => toast::failed("error-generic", &error, cx),
                    }
                }
                if !images.is_empty() {
                    this.body.update(cx, |body, cx| body.insert_images(at, images, cx));
                    this.attached(cx);
                }
                this.finish_leaving(cx);
                cx.notify();
            },
        );
        cx.notify();
    }

    /// The attachments the text can show, by their Content-IDs, for reading
    /// the HTML of a draft.
    pub(super) fn embeddable(attachments: &[Attachment]) -> HashMap<String, String> {
        attachments.iter().filter_map(|a| Some((content_id(a.cid.as_deref()?), a.cid.clone()?))).collect()
    }

    /// Shows the images in the text of a draft that was opened. From now on
    /// the attachments with a Content-ID are those in the text.
    pub(super) fn show_images(&mut self, cx: &mut Context<Self>) {
        let body = self.body.read(cx);
        let shown = body.document().image_cids();
        for attachment in &mut self.draft.attachments {
            if !attachment.cid.as_deref().is_some_and(|cid| shown.contains(cid)) {
                attachment.cid = None;
            }
        }
        for attachment in self.draft.attachments.clone() {
            let Some(cid) = attachment.cid.clone() else { continue };
            if let Some(data) = attachment.file.content() {
                self.show_image(cid, &attachment.media_type, data, cx);
                continue;
            }
            let account = self.account.clone();
            let media_type = attachment.media_type.clone();
            cx.core_task(
                move |core| async move {
                    let Attachment { blob_id, media_type, name, .. } = &attachment;
                    core.download_attachment(&account, blob_id, media_type, name).await
                },
                move |this, result, cx| match result {
                    Ok(data) => this.show_image(cid, &media_type, &data, cx),
                    // Its place in the text shows the name instead, and it
                    // is still a part of the message.
                    Err(error) => tracing::warn!(%error, "could not load an image of a draft"),
                },
            );
        }
    }

    fn show_image(&self, cid: String, media_type: &str, data: &[u8], cx: &mut Context<Self>) {
        if let Some(image) = picture(media_type, data) {
            self.body.update(cx, |body, cx| body.set_image(cid, image, cx));
        }
    }

    /// The attachments of the message: without the images that are no longer
    /// in its text.
    pub(super) fn current_attachments(&self, cx: &App) -> Vec<Attachment> {
        let shown = self.body.read(cx).document().image_cids();
        let stays = |a: &&Attachment| a.cid.as_deref().is_none_or(|cid| shown.contains(cid));
        self.draft.attachments.iter().filter(stays).cloned().collect()
    }

    pub(super) fn render_embed_question(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let question = self.embed_question.as_ref()?;
        let theme = cx.theme().clone();
        let count = question.images.len().to_string();
        let title = match question.images.as_slice() {
            [image] => {
                let name = image.file_name().unwrap_or_default().to_string_lossy();
                t_args(cx, "compose-drop-title", &[("name", &name)])
            }
            _ => t_args(cx, "compose-drop-title-many", &[("count", &count)]),
        };
        let answer = |id: &'static str, key: &str, choice: DropChoice, cx: &mut Context<Self>| {
            Button::new(id)
                .label(t(cx, key))
                .on_click(cx.listener(move |this, _, window, cx| this.answer_drop(choice, window, cx)))
        };
        let buttons = div()
            .flex()
            .flex_wrap()
            .justify_end()
            .gap_2()
            .child(
                answer("compose-drop-cancel", "dialog-cancel", DropChoice::Cancel, cx)
                    .ghost()
                    .access_key(t(cx, "dialog-cancel")),
            )
            .child(
                answer("compose-drop-attach", "compose-drop-attach", DropChoice::Attach, cx)
                    .access_key(t(cx, "compose-drop-attach")),
            )
            .child(
                answer("compose-drop-embed", "compose-drop-embed", DropChoice::Embed, cx)
                    .primary()
                    .track_focus(&question.embed)
                    .access_key(t(cx, "compose-drop-embed")),
            );
        Some(
            crate::modal::backdrop(cx)
                .child(
                    div()
                        .id("compose-drop-dialog")
                        .role(Role::Dialog)
                        .test_support()
                        .aria_label(title.clone())
                        .w(sized(460.))
                        .max_w_full()
                        .flex()
                        .flex_col()
                        .gap_4()
                        .p_6()
                        .rounded(theme.radius_lg)
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.background)
                        .shadow_lg()
                        .on_action(cx.listener(|this, _: &ClearSelection, window, cx| {
                            this.answer_drop(DropChoice::Cancel, window, cx);
                        }))
                        .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).line_clamp(3).child(title))
                        .child(div().text_sm().text_color(theme.muted_foreground).child(t_args(
                            cx,
                            "compose-drop-text",
                            &[("count", &count)],
                        )))
                        .child(buttons),
                )
                .into_any_element(),
        )
    }
}
