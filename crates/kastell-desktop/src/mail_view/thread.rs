//! The open conversation: its toolbar, messages, attachments,
//! invitations and protected content.
//!
//! What a message needs beyond its text is fetched when the conversation
//! opens (decrypting, invitations) or when the user asks for it (attachments),
//! and is kept by the id of the message. A result that arrives after the user
//! went on to another conversation is dropped. The texts themselves are
//! prepared in [`crate::reader`].

use kastell_core::crypto::SignatureStatus;

use super::*;
use crate::state::CoreTask;
use crate::text_size::sized;
use crate::{incoming, remote_images};
use gpui_kit::px;

/// How a message is protected, in words.
pub(super) fn protection_text(protected: &Protected, cx: &App) -> SharedString {
    match protected {
        Protected::Opening => t(cx, "crypto-opening"),
        Protected::Failed(details) => t_args(cx, "crypto-failed", &[("details", details)]),
        Protected::Opened(opened) => {
            let (key, signer) = reader::protection_text(opened);
            t_args(cx, key, &[("signer", &signer)])
        }
    }
}

impl MailView {
    pub(super) fn render_toolbar(&self, thread: &OpenThread, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let flagged = thread.emails.iter().any(Email::is_flagged);
        let tool = |id: &'static str, icon: IconName, label: SharedString| {
            Button::new(id).ghost().icon(Icon::new(icon)).accessibility_label(label.clone()).tooltip(label)
        };
        let threads = std::slice::from_ref(&thread.key);
        let archive = self.can_archive(threads).then(|| {
            tool("thread-archive", IconName::Archive, t(cx, "action-archive"))
                .on_click(cx.listener(|this, _, _, cx| this.archive_open_thread(cx)))
                .access_key(t(cx, "action-archive"))
        });
        let snooze = self.can_snooze(threads).then(|| {
            let threads = threads.to_vec();
            tool("thread-snooze", IconName::Clock, t(cx, self.snooze_label()))
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(MailViewEvent::Snooze(threads.clone()))))
                .access_key(t(cx, self.snooze_label()))
        });
        let in_junk = self.is_open_thread_junk();
        let junk = tool(
            if in_junk { "thread-not-junk" } else { "thread-junk" },
            if in_junk { IconName::ShieldCheck } else { IconName::ShieldAlert },
            t(cx, if in_junk { "action-not-junk" } else { "action-junk" }),
        )
        .on_click(cx.listener(|this, _, _, cx| this.toggle_open_thread_junk(cx)))
        .access_key(t(cx, if in_junk { "action-not-junk" } else { "action-junk" }));
        let flag_label = t(cx, if flagged { "action-unflag" } else { "action-flag" });
        let flag = Button::new("thread-flag")
            .ghost()
            .icon(
                Icon::new(if flagged { IconName::StarFill } else { IconName::Star })
                    .when(flagged, |icon| icon.text_color(theme.warning)),
            )
            .accessibility_label(flag_label.clone())
            .tooltip(flag_label.clone())
            .toggled(flagged)
            .on_click(cx.listener(move |this, _, _, cx| this.set_open_thread_keyword(keyword::FLAGGED, !flagged, cx)))
            .access_key(flag_label);
        let separator = || div().w(px(1.)).h(sized(20.)).mx_1().bg(theme.border);
        let row = div()
            .id("thread-toolbar")
            .role(Role::Toolbar)
            .test_support()
            .aria_label(t(cx, "reader-toolbar"))
            .flex()
            .items_center()
            .gap_1()
            .h(super::bar::BAR_HEIGHT)
            .flex_none()
            .px_4()
            .border_b_1()
            .border_color(theme.border)
            .child(
                tool("thread-reply", IconName::Reply, t(cx, "reader-reply"))
                    .on_click(cx.listener(|this, _, _, cx| this.reply(false, cx)))
                    .access_key(t(cx, "reader-reply")),
            )
            .child(
                tool("thread-reply-all", IconName::ReplyAll, t(cx, "reader-reply-all"))
                    .on_click(cx.listener(|this, _, _, cx| this.reply(true, cx)))
                    .access_key(t(cx, "reader-reply-all")),
            )
            .child(
                tool("thread-forward", IconName::Forward, t(cx, "reader-forward"))
                    .on_click(cx.listener(|this, _, _, cx| this.forward(cx)))
                    .access_key(t(cx, "reader-forward")),
            )
            .child(separator())
            .child(flag)
            .child(separator())
            .children(snooze)
            .children(archive)
            .child(
                tool("thread-move", IconName::FolderInput, t(cx, "action-move"))
                    .toggled(self.choosing_folder)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.choosing_folder = !this.choosing_folder;
                        cx.notify();
                    }))
                    .access_key(t(cx, "action-move")),
            )
            .child(
                tool("thread-unread", IconName::MailOpen, t(cx, "action-unread"))
                    .on_click(cx.listener(|this, _, _, cx| this.set_open_thread_keyword(keyword::SEEN, false, cx)))
                    .access_key(t(cx, "action-unread")),
            )
            .child(junk)
            .child(
                tool("thread-print", IconName::Printer, t(cx, "print"))
                    .on_click(cx.listener(|this, _, _, cx| this.print(cx)))
                    .access_key(t(cx, "print")),
            )
            .child(
                tool("thread-delete", IconName::Trash, t(cx, "action-delete"))
                    .on_click(cx.listener(|this, _, _, cx| this.delete_open_thread(cx)))
                    .access_key(t(cx, "action-delete")),
            );
        let folders = self.choosing_folder.then(|| {
            let mut folders = div()
                .id("move-targets")
                .role(Role::List)
                .test_support()
                .aria_label(t(cx, "action-move"))
                .flex()
                .flex_wrap()
                .gap_1()
                .px_4()
                .py_2()
                .border_b_1()
                .border_color(theme.border)
                .bg(theme.muted);
            for choice in self.move_choices(threads, cx) {
                let threads = threads.to_vec();
                folders = folders.child(
                    Button::new(SharedString::from(format!("move-to-{}", choice.id)))
                        .ghost()
                        .small()
                        .icon(Icon::new(crate::main_window::mailbox_icon(choice.role)))
                        .label(choice.name.clone())
                        .on_click(cx.listener(move |this, _, _, cx| this.move_to(&threads, &choice.to, cx)))
                        .access_key(choice.name),
                );
            }
            folders
        });
        div().flex().flex_col().flex_none().child(row).children(folders).into_any_element()
    }

    /// An attachment of the open conversation: message, then attachment index.
    pub(super) fn attachment(&self, message: usize, index: usize) -> Option<kastell_core::model::BodyPart> {
        let thread = self.thread.as_ref()?;
        thread.shown_email(thread.emails.get(message)?).attachments.get(index).cloned()
    }

    /// The bytes of an attachment of an opened (decrypted) message.
    pub(super) fn opened_attachment(&self, message: usize, index: usize) -> Option<Vec<u8>> {
        let thread = self.thread.as_ref()?;
        match thread.protected.get(&thread.emails.get(message)?.id)? {
            Protected::Opened(opened) => Some(opened.attachments.get(index)?.data.clone()),
            _ => None,
        }
    }

    /// Shows how a message of the open conversation is protected, and what
    /// was in it.
    pub fn set_protection(&mut self, email_id: &str, state: Protected, cx: &mut Context<Self>) {
        if let Some(thread) = &mut self.thread {
            if let Protected::Opened(opened) = &state {
                let images = super::inline_images::opened(opened);
                if !images.is_empty() {
                    Arc::make_mut(&mut thread.inline_images).extend(images);
                }
            }
            thread.protected.insert(email_id.to_owned(), state);
            cx.notify();
        }
    }

    /// Decrypts and checks the signed or encrypted messages of the open
    /// conversation in the background.
    pub(super) fn open_protected(&mut self, cx: &mut Context<Self>) {
        let Some(thread) = &mut self.thread else { return };
        let state = cx.global::<AppState>().clone();
        for email in thread.emails.iter().filter(|email| kastell_core::crypto::looks_protected(email)) {
            thread.protected.insert(email.id.clone(), Protected::Opening);
            let core = state.core.clone();
            let account = thread.account.clone();
            let (email, key) = (email.clone(), thread.key.clone());
            let id = email.id.clone();
            let task = state.run_try(async move { core.open_protected(&account, &email).await });
            cx.spawn(async move |this, cx| {
                let result = task.await;
                this.update(cx, |this, cx| {
                    let Some(thread) = this.thread.as_mut().filter(|t| t.key == key) else { return };
                    let state = match result {
                        Ok(Some(opened)) => Protected::Opened(opened),
                        Ok(None) => {
                            thread.protected.remove(&id);
                            cx.notify();
                            return;
                        }
                        Err(error) => Protected::Failed(error.to_string()),
                    };
                    this.set_protection(&id, state, cx);
                })
                .ok();
            })
            .detach();
        }
    }

    /// Reads the meeting invitations of the open conversation in the background.
    pub(super) fn read_invitations(&mut self, cx: &mut Context<Self>) {
        let Some(thread) = &self.thread else { return };
        let state = cx.global::<AppState>().clone();
        for email in thread.emails.iter().filter(|email| kastell_core::model::invitation_part(email).is_some()) {
            let core = state.core.clone();
            let account = thread.account.clone();
            let (email, key) = (email.clone(), thread.key.clone());
            let task = state.run_try(async move { core.invitation(&account, &email).await.map(|i| (email.id, i)) });
            cx.spawn(async move |this, cx| {
                let result = task.await;
                this.update(cx, |this, cx| {
                    let Some(thread) = this.thread.as_mut().filter(|t| t.key == key) else { return };
                    match result {
                        Ok((id, Some(invitation))) => {
                            thread.invitations.insert(id, invitation);
                        }
                        Ok((_, None)) => {}
                        // Without the card the attachment is still there.
                        Err(error) => tracing::warn!(%error, "could not read an invitation"),
                    }
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
    }

    /// The meeting invitation in a message of the open conversation.
    pub fn invitation(&self, message: usize) -> Option<&Invitation> {
        let thread = self.thread.as_ref()?;
        thread.invitations.get(&thread.emails.get(message)?.id)
    }

    /// Whether an answer to an invitation is on its way.
    pub fn is_answering(&self) -> bool {
        self.thread.as_ref().is_some_and(|t| t.answering.is_some())
    }

    /// Answers the invitation in a message (`None` removes a cancelled
    /// meeting from the calendar).
    pub fn answer_invitation(&mut self, message: usize, reply: Option<Reply>, cx: &mut Context<Self>) {
        let Some(thread) = &mut self.thread else { return };
        if thread.answering.is_some() {
            return;
        }
        let Some(email) = thread.emails.get(message) else { return };
        let Some(invitation) = thread.invitations.get(&email.id).cloned() else { return };
        let (id, key) = (email.id.clone(), thread.key.clone());
        thread.answering = Some(id.clone());
        let account = thread.account.clone();
        let of = account.id;
        cx.core_task(
            move |core| async move {
                match reply {
                    Some(reply) => core.answer_invitation(&account, &invitation, reply).await,
                    None => core.remove_cancelled_meeting(&account, &invitation).await,
                }
            },
            move |this, result, cx| {
                let Some(thread) = this.thread.as_mut().filter(|t| t.key == key) else { return };
                thread.answering = None;
                match result {
                    Ok(invitation) => {
                        thread.invitations.insert(id, invitation);
                        this.error = None;
                        cx.emit(MailViewEvent::CalendarChanged(of));
                    }
                    Err(error) => toast::core_error("answer invitation", &error, cx),
                }
                cx.notify();
            },
        );
    }

    /// How a message is protected, for the line above its text.
    pub fn protection(&self, message: usize) -> Option<&Protected> {
        let thread = self.thread.as_ref()?;
        thread.protected.get(&thread.emails.get(message)?.id)
    }

    /// Downloads an attachment and hands the bytes to `done` on the UI thread.
    pub(super) fn download_attachment(
        &mut self,
        message: usize,
        index: usize,
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, String, Vec<u8>, &mut Context<Self>) + 'static,
    ) {
        let Some(part) = self.attachment(message, index) else { return };
        let name = attachment_file_name(&part);
        if let Some(bytes) = self.opened_attachment(message, index) {
            done(self, name, bytes, cx);
            return;
        }
        let Some(blob) = part.blob_id.clone() else { return };
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let Some(account) = self.thread.as_ref().map(|thread| thread.account.clone()) else { return };
        let (media_type, download_name) = (part.media_type.clone(), name.clone());
        let task =
            state.run_try(async move { core.download_attachment(&account, &blob, &media_type, &download_name).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Ok(bytes) => done(this, name, bytes, cx),
                Err(error) => {
                    toast::core_error("download attachment", &error, cx);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// How an attachment is remembered: by the id of its message, since the
    /// position changes when new messages come in.
    fn attachment_id(&self, message: usize, index: usize) -> Option<(String, usize)> {
        Some((self.thread.as_ref()?.emails.get(message)?.id.clone(), index))
    }

    /// The attachment of a message that waits for the user to confirm that
    /// it may be opened.
    pub fn risky_attachment(&self, message: usize) -> Option<usize> {
        let (id, index) = self.risky_attachment.as_ref()?;
        (self.thread.as_ref()?.emails.get(message)?.id == *id).then_some(*index)
    }

    /// Opens an attachment, or asks first if that could start a program.
    pub fn open_attachment(&mut self, message: usize, index: usize, cx: &mut Context<Self>) {
        let Some(part) = self.attachment(message, index) else { return };
        if incoming::program_type(&attachment_file_name(&part)).is_some() {
            self.risky_attachment = self.attachment_id(message, index);
            cx.notify();
        } else {
            self.open_attachment_now(message, index, cx);
        }
    }

    /// Leaves an attachment that could start a program closed.
    pub fn dismiss_risky_attachment(&mut self, cx: &mut Context<Self>) {
        self.risky_attachment = None;
        cx.notify();
    }

    /// Opens an attachment in the app the system uses for its type (see
    /// [`open_files`]).
    pub fn open_attachment_now(&mut self, message: usize, index: usize, cx: &mut Context<Self>) {
        self.risky_attachment = None;
        self.download_attachment(message, index, cx, move |this, name, bytes, cx| {
            match open_files::write(&name, &bytes, cx) {
                Ok(path) => {
                    cx.open_with_system(&path);
                    this.last_attachment = Some(path);
                }
                Err(error) => toast::error(t_args(cx, "error-generic", &[("details", &error.to_string())]), cx),
            }
            cx.notify();
        });
    }

    /// Asks where to save an attachment, then saves it there.
    pub fn save_attachment(&mut self, message: usize, index: usize, cx: &mut Context<Self>) {
        let Some(part) = self.attachment(message, index) else { return };
        let folder = dirs::download_dir().or_else(dirs::home_dir).unwrap_or_else(std::env::temp_dir);
        let chosen = cx.prompt_for_new_path(&folder, Some(&attachment_file_name(&part)));
        cx.spawn(async move |this, cx| {
            let Some(path) = toast::chosen(chosen, cx).await else { return };
            this.update(cx, |this, cx| this.save_attachment_to(message, index, path, cx)).ok();
        })
        .detach();
    }

    /// Saves an attachment to the given file.
    pub fn save_attachment_to(
        &mut self,
        message: usize,
        index: usize,
        path: std::path::PathBuf,
        cx: &mut Context<Self>,
    ) {
        self.download_attachment(message, index, cx, move |this, _, bytes, cx| {
            match std::fs::write(&path, bytes) {
                Ok(()) => {
                    incoming::mark_from_internet(&path);
                    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    toast::success(t_args(cx, "toast-attachment-saved", &[("name", &name)]), cx);
                    this.last_attachment = Some(path);
                }
                Err(error) => toast::error(t_args(cx, "error-generic", &[("details", &error.to_string())]), cx),
            }
            cx.notify();
        });
    }

    /// Shows "Save to files" on attachments when the account keeps files
    /// on the server.
    pub fn set_files(&mut self, account: AccountId, files: bool, cx: &mut Context<Self>) {
        if let Some(folder) = self.folder_mut(account).filter(|folder| folder.files != files) {
            folder.files = files;
            cx.notify();
        }
    }

    /// Whether attachments of this account can be saved to its files.
    pub fn has_files(&self, account: AccountId) -> bool {
        self.folder(account).is_some_and(|folder| folder.files)
    }

    /// Stores an attachment in a folder of the account's file storage.
    /// Attachments on the server are copied there without a download;
    /// those of a decrypted message are uploaded.
    pub fn save_attachment_to_files(
        &mut self,
        message: usize,
        index: usize,
        parent: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(part) = self.attachment(message, index) else { return };
        let name = attachment_file_name(&part);
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let Some(account) = self.thread.as_ref().map(|thread| thread.account.clone()) else { return };
        let opened = self.opened_attachment(message, index);
        if opened.is_none() && part.blob_id.is_none() {
            return;
        }
        let blob_id = part.blob_id.clone().unwrap_or_default();
        let attachment = kastell_core::compose::Attachment::new(blob_id, name, &part.media_type, part.size);
        let task = state.run_try(async move {
            match opened {
                Some(bytes) => {
                    let on_exists = kastell_core::model::OnExists::Rename;
                    core.upload_file(&account, parent.as_deref(), &attachment.name, bytes, on_exists).await
                }
                None => core.save_attachment_to_files(&account, &attachment, parent.as_deref()).await,
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |_, cx| match result {
                Ok(file) => toast::success(t_args(cx, "toast-attachment-saved-files", &[("name", &file.name)]), cx),
                Err(error) => toast::failed("files-error", &error, cx),
            })
            .ok();
        })
        .detach();
    }

    /// Where the last opened or saved attachment was written.
    pub fn last_attachment(&self) -> Option<&std::path::Path> {
        self.last_attachment.as_deref()
    }

    /// Copies the one-time code of the open conversation, the newest if it
    /// has several.
    pub fn copy_code(&mut self, cx: &mut Context<Self>) {
        let shown = self.thread.as_ref().map(OpenThread::shown).unwrap_or_default();
        match shown.iter().rev().find_map(reader::security_code) {
            Some(code) => incoming::copy_code(&code, cx),
            None => toast::info(t(cx, "code-none"), cx),
        }
    }

    /// Loads the images from the internet for this conversation, until it is
    /// closed. Senders that may always load them are in `remote_images.rs`.
    pub fn load_remote_images(&mut self, cx: &mut Context<Self>) {
        if let Some(thread) = &mut self.thread {
            thread.remote_images = RemoteImages::Allow;
            cx.notify();
        }
    }

    pub(super) fn render_actions(email: &Email, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let compose = |mode: ComposeMode| cx.listener(move |this, _, _, cx| this.compose(mode.clone(), cx));
        let boxed = Box::new(email.clone());
        let mut row = div().flex().flex_wrap().gap_2();
        if email.has_keyword(kastell_core::model::keyword::DRAFT) {
            row = row.child(
                Button::new(SharedString::from(format!("edit-draft-{index}")))
                    .outline()
                    .small()
                    .icon(Icon::new(IconName::SquarePen))
                    .label(t(cx, "reader-edit-draft"))
                    .on_click(compose(ComposeMode::SavedDraft(boxed, Vec::new())))
                    .access_key(t(cx, "reader-edit-draft")),
            );
            return row.into_any_element();
        }
        row.child(
            Button::new(SharedString::from(format!("reply-{index}")))
                .outline()
                .small()
                .icon(Icon::new(IconName::Reply))
                .label(t(cx, "reader-reply"))
                .on_click(compose(ComposeMode::Reply { original: boxed.clone(), all: false }))
                .access_key(t(cx, "reader-reply")),
        )
        .child(
            Button::new(SharedString::from(format!("reply-all-{index}")))
                .outline()
                .small()
                .icon(Icon::new(IconName::ReplyAll))
                .label(t(cx, "reader-reply-all"))
                .on_click(compose(ComposeMode::Reply { original: boxed.clone(), all: true }))
                .access_key(t(cx, "reader-reply-all")),
        )
        .child(
            Button::new(SharedString::from(format!("forward-{index}")))
                .outline()
                .small()
                .icon(Icon::new(IconName::Forward))
                .label(t(cx, "reader-forward"))
                .on_click(compose(ComposeMode::Forward(boxed, Vec::new())))
                .access_key(t(cx, "reader-forward")),
        )
        .into_any_element()
    }

    pub(super) fn render_attachments(
        view: &MessageView,
        index: usize,
        files: bool,
        risky: Option<usize>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if view.attachments.is_empty() {
            return None;
        }
        let theme = cx.theme().clone();
        let language = cx.global::<I18n>().language();
        let (open_label, save_label) = (t(cx, "attachment-open"), t(cx, "attachment-save"));
        let files_label = t(cx, "attachment-save-files");
        let cards: Vec<_> = view
            .attachments
            .iter()
            .enumerate()
            .map(|(i, attachment)| {
                let icon = if attachment.media_type.starts_with("text/") || attachment.media_type == "application/pdf" {
                    IconName::FileText
                } else {
                    IconName::File
                };
                let size = (attachment.size > 0).then(|| format::file_size(attachment.size, language));
                div()
                    .id(SharedString::from(format!("attachment-{index}-{i}")))
                    .role(Role::ListItem)
                    .test_support()
                    .aria_label(SharedString::from(attachment.name.clone()))
                    .flex()
                    .items_center()
                    .gap_3()
                    .w(sized(300.))
                    .p_3()
                    .rounded(theme.radius_lg)
                    .border_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .size(sized(36.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(theme.radius)
                            .bg(theme.secondary)
                            .child(Icon::new(icon).small().text_color(theme.muted_foreground)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .min_w_0()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM)
                                    .truncate()
                                    .child(attachment.name.clone()),
                            )
                            .flex_1()
                            .children(
                                size.map(|size| div().text_smallest(cx).text_color(theme.muted_foreground).child(size)),
                            ),
                    )
                    .child(
                        Button::new(SharedString::from(format!("attachment-open-{index}-{i}")))
                            .ghost()
                            .small()
                            .icon(Icon::new(IconName::ExternalLink))
                            .accessibility_label(open_label.clone())
                            .tooltip(open_label.clone())
                            .on_click(cx.listener(move |this, _, _, cx| this.open_attachment(index, i, cx)))
                            .access_key(open_label.clone())
                            .minor(),
                    )
                    .child(
                        Button::new(SharedString::from(format!("attachment-save-{index}-{i}")))
                            .ghost()
                            .small()
                            .icon(Icon::new(IconName::Download))
                            .accessibility_label(save_label.clone())
                            .tooltip(save_label.clone())
                            .on_click(cx.listener(move |this, _, _, cx| this.save_attachment(index, i, cx)))
                            .access_key(save_label.clone())
                            .minor(),
                    )
                    .children(files.then(|| {
                        Button::new(SharedString::from(format!("attachment-files-{index}-{i}")))
                            .ghost()
                            .small()
                            .icon(Icon::new(IconName::FolderOpen))
                            .accessibility_label(files_label.clone())
                            .tooltip(files_label.clone())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let Some(thread) = &this.thread else { return };
                                let account = thread.account.clone();
                                cx.emit(MailViewEvent::SaveToFiles { account, message: index, index: i })
                            }))
                            .access_key(files_label.clone())
                            .minor()
                    }))
            })
            .collect();
        let warning = risky.and_then(|i| Some((i, &view.attachments.get(i)?.name))).map(|(i, name)| {
            let kind = incoming::program_type(name).unwrap_or_default();
            let text = t_args(cx, "attachment-risky", &[("name", name), ("type", &kind)]);
            div()
                .id(SharedString::from(format!("attachment-risky-{index}")))
                .role(Role::Alert)
                .test_support()
                .aria_label(text.clone())
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .rounded(theme.radius)
                .border_1()
                .border_color(theme.danger)
                .text_sm()
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(Icon::new(IconName::ShieldAlert).small().text_color(theme.danger))
                        .child(div().flex_1().min_w_0().child(text)),
                )
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            Button::new(SharedString::from(format!("attachment-risky-cancel-{index}")))
                                .small()
                                .label(t(cx, "attachment-risky-cancel"))
                                .on_click(cx.listener(|this, _, _, cx| this.dismiss_risky_attachment(cx)))
                                .access_key(t(cx, "attachment-risky-cancel")),
                        )
                        .child(
                            Button::new(SharedString::from(format!("attachment-risky-open-{index}")))
                                .small()
                                .danger()
                                .label(t(cx, "attachment-risky-open"))
                                .on_click(cx.listener(move |this, _, _, cx| this.open_attachment_now(index, i, cx)))
                                .access_key(t(cx, "attachment-risky-open")),
                        ),
                )
        });
        Some(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .pt_4()
                .border_t_1()
                .border_color(theme.border)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .text_smallest(cx)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.muted_foreground)
                        .child(Icon::new(IconName::Paperclip).xsmall())
                        .child(SharedString::from(t(cx, "reader-attachments").to_uppercase())),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("attachments-{index}")))
                        .role(Role::List)
                        .test_support()
                        .aria_label(t(cx, "reader-attachments"))
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .children(cards),
                )
                .children(warning)
                .into_any_element(),
        )
    }

    /// The line that says whether a message is encrypted and who signed it.
    pub(super) fn render_protection(protected: &Protected, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let text = protection_text(protected, cx);
        let (icon, color) = match protected {
            Protected::Opening => (IconName::Lock, theme.muted_foreground),
            Protected::Failed(_) => (IconName::ShieldAlert, theme.danger),
            Protected::Opened(opened) => {
                let (color, safe) = match opened.signature {
                    SignatureStatus::Bad | SignatureStatus::RevokedKey { .. } => (theme.danger, false),
                    SignatureStatus::UnknownKey { .. }
                    | SignatureStatus::Untrusted { .. }
                    | SignatureStatus::OtherSigner { .. }
                    | SignatureStatus::ChangedKey { .. } => (theme.warning, false),
                    // Nothing wrong, but nothing proven either.
                    SignatureStatus::Unverified { .. } => (theme.muted_foreground, true),
                    SignatureStatus::Unsigned if !opened.encrypted => (theme.muted_foreground, false),
                    SignatureStatus::Unsigned | SignatureStatus::Valid { .. } => (theme.success, true),
                };
                let icon = match (opened.encrypted, safe) {
                    (true, _) => IconName::Lock,
                    (false, true) => IconName::ShieldCheck,
                    (false, false) => IconName::ShieldAlert,
                };
                (icon, color)
            }
        };
        div()
            .id(SharedString::from(format!("protection-{index}")))
            .role(Role::Status)
            .test_support()
            .aria_label(text.clone())
            .flex()
            .items_center()
            .gap_2()
            .text_sm()
            .text_color(color)
            .child(Icon::new(icon).small())
            .child(div().min_w_0().child(text))
            .into_any_element()
    }

    /// The card of a meeting invitation, with the buttons to answer it.
    pub(super) fn render_invitation(
        invitation: &Invitation,
        index: usize,
        answering: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let language = cx.global::<I18n>().language().to_owned();
        let event = invitation.existing.as_ref().unwrap_or(&invitation.event);
        let when = reader::meeting_time(event, &language, &TimeZone::system());
        let location = event.location();
        let organizer = invitation
            .organizer()
            .map(|(name, email)| if name.is_empty() { email } else { format!("{name} <{email}>") })
            .unwrap_or_default();
        let status = t(cx, reader::invitation_status_key(invitation));
        let reply = invitation.reply();
        let answer = |id: &str, key: &str, icon: IconName, choice: Reply, cx: &mut Context<Self>| {
            Button::new(SharedString::from(format!("{id}-{index}")))
                .small()
                .outline()
                .icon(icon)
                .label(t(cx, key))
                .toggled(reply == Some(choice))
                .disabled(answering)
                .on_click(cx.listener(move |this, _, _, cx| this.answer_invitation(index, Some(choice), cx)))
                .access_key(t(cx, key))
                .available(!answering)
        };
        let mut buttons = Vec::new();
        if invitation.is_open() {
            buttons.push(answer("invitation-accept", "invitation-accept", IconName::Check, Reply::Accepted, cx));
            buttons.push(answer("invitation-tentative", "invitation-maybe", IconName::Info, Reply::Tentative, cx));
            buttons.push(answer("invitation-decline", "invitation-decline", IconName::Close, Reply::Declined, cx));
        }
        if invitation.method == Method::Cancel && invitation.existing.is_some() {
            buttons.push(
                Button::new(SharedString::from(format!("invitation-remove-{index}")))
                    .small()
                    .outline()
                    .icon(IconName::Trash)
                    .label(t(cx, "invitation-remove"))
                    .disabled(answering)
                    .on_click(cx.listener(move |this, _, _, cx| this.answer_invitation(index, None, cx)))
                    .access_key(t(cx, "invitation-remove"))
                    .available(!answering),
            );
        }
        let line = |label: SharedString, value: String| {
            (!value.is_empty()).then(|| {
                div()
                    .flex()
                    .gap_2()
                    .text_sm()
                    .child(div().w(sized(90.)).flex_none().text_color(theme.muted_foreground).child(label))
                    .child(div().min_w_0().child(value))
            })
        };
        div()
            .id(SharedString::from(format!("invitation-{index}")))
            .role(Role::Group)
            .test_support()
            .aria_label(SharedString::from(format!("{}: {}", t(cx, "invitation-title"), event.title())))
            .flex()
            .flex_col()
            .gap_2()
            .p_4()
            .rounded_lg()
            .border_1()
            .border_color(theme.border)
            .bg(theme.secondary)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(Icon::new(IconName::Calendar).text_color(theme.primary))
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(event.title())),
            )
            .children(line(t(cx, "invitation-when"), when))
            .children(line(t(cx, "invitation-where"), location))
            .children(line(t(cx, "invitation-organizer"), organizer))
            .child(
                div()
                    .id(SharedString::from(format!("invitation-status-{index}")))
                    .role(Role::Status)
                    .test_support()
                    .aria_label(status.clone())
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(status),
            )
            .when(!buttons.is_empty(), |el| el.child(div().flex().flex_wrap().gap_2().children(buttons)))
            .into_any_element()
    }

    pub(super) fn render_message(
        view: MessageView,
        email: &Email,
        contact: Option<Contact>,
        parts: MessageParts,
        index: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let actions = Self::render_actions(email, index, cx);
        let MessageParts { protection, invitation, receipt, attachments, body, details } = parts;
        let details_open = details.is_some();
        let theme = cx.theme().clone();
        let language = cx.global::<I18n>().language();
        let (sender, sender_email) =
            email.sender().map(|a| (a.display().to_owned(), a.email.clone())).unwrap_or_default();
        let recipients = |label: SharedString, value: &str| {
            (!value.is_empty()).then(|| {
                div()
                    .flex()
                    .gap_1()
                    .text_sm()
                    .min_w_0()
                    .child(div().flex_none().text_color(theme.muted_foreground).child(format!("{label}:")))
                    .child(div().min_w_0().truncate().child(value.to_owned()))
            })
        };
        let address = (!sender_email.is_empty() && sender_email != sender)
            .then(|| div().text_sm().text_color(theme.muted_foreground).truncate().child(format!("<{sender_email}>")));
        let body = match (&view.body, body) {
            (Body::Html(_), Some(state)) => super::links::with_link_menu(TextView::new(&state).selectable(true), cx),
            (Body::Html(html), None) => {
                let text = TextView::html(SharedString::from(format!("body-{}", view.id)), html.html.clone());
                super::links::with_link_menu(text.selectable(true), cx)
            }
            (Body::Preview(text), _) => div().child(text.clone()).into_any_element(),
        };
        let details_label = t(cx, if details_open { "details-hide" } else { "details-show" });
        let details_name = details_label.clone();
        let details_link = div()
            .id(SharedString::from(format!("details-toggle-{index}")))
            .role(Role::Button)
            .test_support()
            .pressable(cx)
            .aria_label(details_label.clone())
            .aria_expanded(details_open)
            .flex_none()
            .text_smallest(cx)
            .text_color(theme.link)
            .cursor_pointer()
            .hover(|el| el.underline())
            .child(details_label)
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_details(index, cx)))
            .access_key(details_name)
            .minor();
        let view_entity = cx.entity().downgrade();
        div()
            .id(SharedString::from(format!("message-{index}")))
            .role(Role::Group)
            .test_support()
            .aria_label(t_args(cx, "message-label", &[("sender", &view.from)]))
            .flex()
            .flex_col()
            .gap_4()
            .p_5()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .child(
                div()
                    .id(SharedString::from(format!("message-header-{index}")))
                    .role(Role::Group)
                    .test_support()
                    .aria_label(SharedString::from(view.from.clone()))
                    .flex()
                    .items_start()
                    .gap_3()
                    .pb_4()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(avatar(&sender, &sender_email, sized(40.), cx))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(
                                div()
                                    .flex()
                                    .items_baseline()
                                    .gap_2()
                                    .min_w_0()
                                    .child({
                                        let hint = t(
                                            cx,
                                            if contact.is_some() {
                                                "sender-open-contact"
                                            } else {
                                                "sender-create-contact"
                                            },
                                        );
                                        let (name, address) = (sender.clone(), sender_email.clone());
                                        let target = email.sender().cloned();
                                        div()
                                            .id(SharedString::from(format!("sender-{index}")))
                                            .role(Role::Link)
                                            .test_support()
                                            .pressable(cx)
                                            .aria_label(SharedString::from(sender.clone()))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            // Where room is short, the address gives way first.
                                            .flex_shrink_0()
                                            .max_w_full()
                                            .truncate()
                                            .cursor_pointer()
                                            .hover(|el| el.underline())
                                            .child(sender)
                                            .tooltip(move |window, cx| {
                                                sender_tooltip(
                                                    contact.as_ref(),
                                                    &name,
                                                    &address,
                                                    Some(hint.clone()),
                                                    window,
                                                    cx,
                                                )
                                            })
                                            .when_some(target, |el, target| {
                                                el.on_click(cx.listener(move |this, _, _, cx| {
                                                    let Some(thread) = &this.thread else { return };
                                                    let account = thread.account.id;
                                                    cx.emit(MailViewEvent::ShowContact(account, target.clone()))
                                                }))
                                            })
                                    })
                                    .children(address),
                            )
                            .children(recipients(t(cx, "reader-to"), &view.to))
                            .children(recipients(t(cx, "reader-cc"), &view.cc)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .flex_col()
                            .items_end()
                            .gap_1()
                            .child(div().text_smallest(cx).text_color(theme.muted_foreground).child(format::long_date(
                                &view.received_at,
                                language,
                                &TimeZone::system(),
                            )))
                            .child(details_link),
                    ),
            )
            .children(details)
            .children(receipt)
            .children(protection)
            .children(invitation)
            .child(body)
            .children(attachments)
            .child(actions)
            .context_menu(move |menu, window, cx| super::source::message_menu(menu, &view_entity, index, window, cx))
            .into_any_element()
    }

    pub(super) fn render_reader(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if !self.checked.is_empty() {
            return self.render_selection(cx);
        }
        if self.opening.is_some() {
            return loading::reader(t(cx, "reader-loading"), cx);
        }
        let theme = cx.theme().clone();
        if self.thread.is_none() {
            self.bodies.clear();
            self.prepared.clear();
            return div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_3()
                .text_color(theme.muted_foreground)
                .child(Icon::new(IconName::Mail).large())
                .child(t(cx, "reader-empty"))
                .into_any_element();
        };
        let thread = self.thread.as_ref().expect("checked above");
        let shown = thread.shown();
        let link_color = format!("#{:06x}", u32::from(theme.link.to_rgb()) >> 8);
        let views: Vec<MessageView> = shown
            .iter()
            .map(|email| self.prepared.view(email, thread.remote_images, &thread.inline_images, &link_color))
            .collect();
        for view in &views {
            remote_images::permit(view.remote_images(), cx);
        }
        self.bodies.retain(|id, _| views.iter().any(|v| &v.id == id));
        self.prepared.keep_only(&views);
        let bodies: Vec<Option<Entity<TextViewState>>> = views
            .iter()
            .map(|view| match &view.body {
                Body::Html(html) => Some(self.body_state(&view.id, &html.html, cx)),
                Body::Preview(_) => None,
            })
            .collect();
        let details: Vec<Option<AnyElement>> = shown
            .iter()
            .enumerate()
            .map(|(i, email)| self.shows_details(i).then(|| self.render_details(email, i, cx)))
            .collect();
        let thread = self.thread.as_ref().expect("checked above");
        let blocked = |decrypted: bool| -> usize {
            let messages =
                views.iter().zip(&shown).filter(|(_, email)| email.has_keyword(reader::DECRYPTED) == decrypted);
            messages.map(|(view, _)| view.blocked_images()).sum()
        };
        let banner = |id: &'static str, key: &str, count: usize| {
            let text = t_args(cx, key, &[("count", &count.to_string())]);
            div()
                .id(id)
                .role(Role::Status)
                .test_support()
                .aria_label(text.clone())
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .px_3()
                .py_2()
                .rounded(theme.radius)
                .bg(theme.info)
                .text_color(theme.info_foreground)
                .text_sm()
                .child(div().flex_1().min_w_0().child(text))
        };
        let (blocked, blocked_for_good) = (blocked(false), blocked(true));
        let refused =
            (blocked_for_good > 0).then(|| banner("images-refused", "reader-images-refused", blocked_for_good));
        let banner = (blocked > 0).then(|| banner("images-blocked", "reader-images-blocked", blocked)).map(|banner| {
            banner.child(
                Button::new("load-images")
                    .small()
                    .label(t(cx, "reader-load-images"))
                    .on_click(cx.listener(|this, _, _, cx| this.load_remote_images(cx)))
                    .access_key(t(cx, "reader-load-images")),
            )
        });
        let subject = reader::thread_subject(&shown);
        let toolbar = self.render_toolbar(thread, cx);
        let protections: Vec<Option<Protected>> =
            thread.emails.iter().map(|e| thread.protected.get(&e.id).cloned()).collect();
        let invitations: Vec<Option<Invitation>> =
            thread.emails.iter().map(|e| thread.invitations.get(&e.id).cloned()).collect();
        let receipts: Vec<Option<Receipt>> =
            thread.emails.iter().map(|e| thread.receipts.get(&e.id).cloned()).collect();
        let waits_unread = thread.account.graph_api().is_some();
        let answering = thread.answering.is_some();
        let account = self.folder(thread.account.id);
        let files = account.is_some_and(|folder| folder.files);
        let contacts = account.map(|folder| folder.contacts.as_slice()).unwrap_or_default();
        let risky: Vec<Option<usize>> = (0..views.len()).map(|i| self.risky_attachment(i)).collect();
        let emails = shown;
        let mut bodies = bodies.into_iter();
        let mut details = details.into_iter();
        let messages: Vec<AnyElement> = views
            .into_iter()
            .zip(&emails)
            .enumerate()
            .map(|(i, (view, email))| {
                let (body, details) = (bodies.next().flatten(), details.next().flatten());
                let contact = contact_for(contacts, email.sender().map(|a| a.email.as_str()).unwrap_or("")).cloned();
                let protection = protections[i].as_ref().map(|p| Self::render_protection(p, i, cx));
                let invitation = invitations[i].as_ref().map(|inv| Self::render_invitation(inv, i, answering, cx));
                let receipt = receipts[i].as_ref().map(|r| Self::render_receipt(r, email, waits_unread, i, cx));
                let attachments = Self::render_attachments(&view, i, files, risky[i], cx);
                let parts = MessageParts { protection, invitation, receipt, attachments, body, details };
                Self::render_message(view, email, contact, parts, i, cx)
            })
            .collect();
        div()
            .id("reader")
            .role(Role::Article)
            .test_support()
            .aria_label(SharedString::from(subject.clone()))
            .size_full()
            .flex()
            .flex_col()
            .child(toolbar)
            .child(
                div().id("reader-scroll").flex_1().min_h_0().overflow_y_scrollbar().child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_4()
                        .px_8()
                        .py_6()
                        .child(div().text_2xl().font_weight(FontWeight::BOLD).child(subject))
                        .children(banner)
                        .children(refused)
                        .children(messages),
                ),
            )
            .into_any_element()
    }
}
