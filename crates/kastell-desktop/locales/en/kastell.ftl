app-title = Kastell

sidebar-add-account = Add account
sidebar-unread = { $count } unread

empty-title = Welcome to Kastell
empty-body = Add your first account to get started.
content-placeholder = Select a mailbox on the left.

add-account-title = Add account
add-account-email-label = Email address
add-account-email-placeholder = name@example.com
add-account-continue = Continue
add-account-cancel = Cancel
add-account-back = Back
add-account-searching = Looking for the server for { $domain } …
add-account-found = Server found: { $host }
add-account-oauth-button = Sign in with browser
add-account-oauth-hint = Kastell opens your browser. You enter your password directly with your server.
add-account-oauth-waiting = Waiting for sign-in in the browser …
add-account-use-password = Use a password instead
add-account-username-label = Username
add-account-password-label = Password or app password
add-account-sign-in = Sign in
add-account-signing-in = Signing in …
add-account-manual-hint = The server could not be found automatically. Enter the address of your server.
add-account-server-label = Server address
add-account-server-placeholder = mail.example.com
add-account-check-server = Check server

error-invalid-email = That is not a valid email address.
error-invalid-server = That is not a valid server address.
error-server-not-found = No JMAP server was found for { $domain }.
error-unauthorized = Sign-in failed. Please check username and password.
error-generic = Something went wrong: { $details }

list-loading = Loading messages …
list-empty = No messages in this folder.
list-no-subject = (No subject)
list-thread-count = { $count } messages

reader-empty = Select a message.
reader-from = From
reader-to = To
reader-cc = Cc
reader-attachments = Attachments
reader-images-blocked = { $count } remote images were blocked to protect you from tracking.
reader-load-images = Load images

error-load = Could not be loaded: { $details }

sidebar-compose = New message

reader-reply = Reply
reader-reply-all = Reply all
reader-forward = Forward
reader-edit-draft = Edit draft

compose-title = New message
compose-from = From
compose-to = To
compose-cc = Cc
compose-bcc = Bcc
compose-show-cc = Cc/Bcc
compose-subject = Subject
compose-body = Message
compose-attach = Attach file
compose-attaching = Uploading attachment …
compose-remove-attachment = Remove { $name }
compose-send = Send
compose-sending = Sending …
compose-discard = Discard
compose-close = Close
compose-loading = Loading senders …
compose-saving = Saving draft …
compose-saved = Draft saved
compose-reply-header = On { $date }, { $name } wrote:
compose-forward-header = ---------- Forwarded message ----------
error-no-recipients = Please enter at least one recipient.
error-no-identity = This account has no sender address set up.
error-invalid-recipients = These addresses are not valid: { $addresses }
error-send = Sending failed, the message is in your drafts: { $details }

undo-sending = Sending message …
undo-send = Undo
undo-canceled = Sending cancelled. The message is back in your drafts.
undo-too-late = Too late, the message has already been sent.

sidebar-settings = Settings for { $account }
settings-title = Settings for { $account }
settings-identities = Senders and signatures
settings-identities-hint = Name and signature are used in new messages. Your server decides which addresses are allowed.
settings-name = Name
settings-signature = Signature
settings-save = Save
settings-saved = Saved
settings-delete-identity = Delete sender
settings-new-identity = Another sender address
settings-add-identity = Add
settings-remove-account = Remove account from Kastell
settings-remove-confirm-text = The account and its local data are removed. Everything stays on the server.
settings-remove-confirm = Remove

search-label = Search
search-placeholder = Search all messages …
search-clear = End search
search-empty = No results.
action-archive = Archive
action-delete = Delete
action-unread = Mark as unread
action-flag = Flag
action-unflag = Remove flag
action-move = Move to …

mcp-title = AI assistants (MCP)
mcp-intro = AI assistants such as Claude can use this account through the kastell-mcp program. You confirm every send and delete here in Kastell.
mcp-access-off = Off
mcp-access-off-hint = Assistants do not see this account.
mcp-access-read = Read only
mcp-access-read-hint = Assistants may read and search mailboxes and messages.
mcp-access-draft = Drafts
mcp-access-draft-hint = Assistants may also write drafts and ask to send or delete. Nothing happens until you agree.
mcp-setup-hint = To set up Claude Desktop, add this entry to its claude_desktop_config.json file and restart Claude.
mcp-copy = Copy
mcp-copied = Copied
mcp-request-send = An AI assistant wants to send “{ $subject }” to { $recipients } ({ $account }).
mcp-request-delete = An AI assistant wants to delete “{ $subject }” ({ $account }).
mcp-request-more = and { $count } more
mcp-approve = Allow
mcp-deny = Decline

update-available = Kastell { $version } is available.
update-install = Update now
update-download = Go to download page
update-later = Later
update-installing = Downloading and installing Kastell { $version } …
update-failed = The update did not work: { $details }
update-retry = Try again

sidebar-folders = Folders
sidebar-switch-account = Switch account
appearance-label = Appearance
appearance-system = Match the system
appearance-light = Light
appearance-dark = Dark
reader-toolbar = Conversation actions
search-results = Search results
sidebar-accounts = Accounts
nav-label = Sections
nav-mail = Mail
