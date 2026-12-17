app-title = Kastell

sidebar-add-account = Konto hinzufügen
sidebar-unread = { $count } ungelesen

empty-title = Willkommen bei Kastell
empty-body = Füge dein erstes Konto hinzu, um loszulegen.
content-placeholder = Wähle links ein Postfach aus.

add-account-title = Konto hinzufügen
add-account-email-label = E-Mail-Adresse
add-account-email-placeholder = name@beispiel.de
add-account-continue = Weiter
add-account-cancel = Abbrechen
add-account-back = Zurück
add-account-searching = Suche den Server für { $domain } …
add-account-found = Server gefunden: { $host }
add-account-oauth-button = Im Browser anmelden
add-account-oauth-hint = Kastell öffnet deinen Browser. Dein Passwort gibst du dort direkt beim Server ein.
add-account-oauth-waiting = Warte auf die Anmeldung im Browser …
add-account-use-password = Stattdessen Passwort verwenden
add-account-username-label = Benutzername
add-account-password-label = Passwort oder App-Passwort
add-account-sign-in = Anmelden
add-account-signing-in = Melde an …
add-account-manual-hint = Der Server konnte nicht automatisch gefunden werden. Gib die Adresse deines Servers ein.
add-account-server-label = Serveradresse
add-account-server-placeholder = mail.beispiel.de
add-account-check-server = Server prüfen

error-invalid-email = Das ist keine gültige E-Mail-Adresse.
error-invalid-server = Das ist keine gültige Serveradresse.
error-server-not-found = Für { $domain } wurde kein JMAP-Server gefunden.
error-unauthorized = Anmeldung fehlgeschlagen. Bitte prüfe Benutzername und Passwort.
error-generic = Etwas ist schiefgelaufen: { $details }

list-loading = Lade Nachrichten …
list-empty = Keine Nachrichten in diesem Ordner.
list-no-subject = (Kein Betreff)
list-thread-count = { $count } Nachrichten

reader-empty = Wähle eine Nachricht aus.
reader-from = Von
reader-to = An
reader-cc = Kopie
reader-attachments = Anhänge
reader-images-blocked = { $count } externe Bilder wurden blockiert, um dich vor Tracking zu schützen.
reader-load-images = Bilder laden

error-load = Konnte nicht geladen werden: { $details }

sidebar-compose = Neue Nachricht

reader-reply = Antworten
reader-reply-all = Allen antworten
reader-forward = Weiterleiten
reader-edit-draft = Entwurf bearbeiten

compose-title = Neue Nachricht
compose-from = Von
compose-to = An
compose-cc = Kopie
compose-bcc = Blindkopie
compose-show-cc = Kopie/Blindkopie
compose-subject = Betreff
compose-body = Nachricht
compose-attach = Datei anhängen
compose-attaching = Lade Anhang hoch …
compose-remove-attachment = { $name } entfernen
compose-send = Senden
compose-sending = Sende …
compose-discard = Verwerfen
compose-close = Schließen
compose-loading = Lade Absender …
compose-saving = Speichere Entwurf …
compose-saved = Entwurf gespeichert
compose-reply-header = Am { $date } schrieb { $name }:
compose-forward-header = ---------- Weitergeleitete Nachricht ----------
error-no-recipients = Bitte gib mindestens einen Empfänger an.
error-no-identity = Für dieses Konto ist keine Absenderadresse eingerichtet.
error-invalid-recipients = Diese Adressen sind ungültig: { $addresses }
error-send = Senden fehlgeschlagen, die Nachricht liegt in den Entwürfen: { $details }

undo-sending = Nachricht wird gesendet …
undo-send = Rückgängig
undo-canceled = Senden abgebrochen. Die Nachricht liegt wieder in den Entwürfen.
undo-too-late = Zu spät, die Nachricht wurde schon gesendet.

sidebar-settings = Einstellungen für { $account }
settings-title = Einstellungen für { $account }
settings-identities = Absender und Signaturen
settings-identities-hint = Name und Signatur werden in neuen Nachrichten verwendet. Welche Adressen erlaubt sind, legt dein Server fest.
settings-name = Name
settings-signature = Signatur
settings-save = Speichern
settings-saved = Gespeichert
settings-delete-identity = Absender löschen
settings-new-identity = Weitere Absenderadresse
settings-add-identity = Hinzufügen
settings-remove-account = Konto aus Kastell entfernen
settings-remove-confirm-text = Das Konto und seine lokalen Daten werden entfernt. Auf dem Server bleibt alles erhalten.
settings-remove-confirm = Entfernen

search-label = Suchen
search-placeholder = Alle Nachrichten durchsuchen …
search-clear = Suche beenden
search-empty = Keine Treffer.
action-archive = Archivieren
action-delete = Löschen
action-unread = Als ungelesen markieren
action-flag = Markieren
action-unflag = Markierung entfernen
action-move = Verschieben nach …

mcp-title = KI-Assistenten (MCP)
mcp-intro = KI-Assistenten wie Claude können über das Programm kastell-mcp auf dieses Konto zugreifen. Senden und Löschen musst du hier in Kastell jedes Mal bestätigen.
mcp-access-off = Aus
mcp-access-off-hint = Assistenten sehen dieses Konto nicht.
mcp-access-read = Nur lesen
mcp-access-read-hint = Assistenten dürfen Ordner und Nachrichten lesen und suchen.
mcp-access-draft = Entwürfe
mcp-access-draft-hint = Assistenten dürfen außerdem Entwürfe anlegen und um Senden oder Löschen bitten. Das passiert erst, wenn du zustimmst.
mcp-setup-hint = So richtest du Claude Desktop ein: Füge diesen Eintrag in die Datei claude_desktop_config.json ein und starte Claude neu.
mcp-copy = Kopieren
mcp-copied = Kopiert
mcp-request-send = Ein KI-Assistent möchte „{ $subject }“ an { $recipients } senden ({ $account }).
mcp-request-delete = Ein KI-Assistent möchte „{ $subject }“ löschen ({ $account }).
mcp-request-more = und { $count } weitere
mcp-approve = Erlauben
mcp-deny = Ablehnen

update-available = Kastell { $version } ist verfügbar.
update-install = Jetzt aktualisieren
update-download = Zur Download-Seite
update-later = Später
update-installing = Kastell { $version } wird geladen und installiert …
update-failed = Das Update hat nicht geklappt: { $details }
update-retry = Erneut versuchen

sidebar-folders = Ordner
sidebar-switch-account = Konto wechseln
appearance-label = Darstellung
appearance-system = Wie das System
appearance-light = Hell
appearance-dark = Dunkel
reader-toolbar = Aktionen für die Unterhaltung
search-results = Suchergebnisse
sidebar-accounts = Konten
nav-label = Bereiche
nav-mail = E-Mail
