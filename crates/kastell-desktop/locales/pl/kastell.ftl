app-title = Kastell

sidebar-add-account = Dodaj konto
sidebar-unread = { $count ->
    [one] { $count } nieprzeczytana
    [few] { $count } nieprzeczytane
   *[many] { $count } nieprzeczytanych
}

empty-title = Witaj w Kastell
empty-body = Aby zacząć, dodaj pierwsze konto.
content-placeholder = Wybierz folder po lewej stronie.

add-account-title = Dodaj konto
add-account-email-label = Adres e-mail
add-account-email-placeholder = nazwa@example.pl
add-account-continue = Dalej
add-account-cancel = Anuluj
add-account-back = Wstecz
add-account-searching = Szukanie serwera dla { $domain }…
add-account-oauth-button = Zaloguj się w przeglądarce
add-account-oauth-hint = Kastell otworzy przeglądarkę. Hasło wpisujesz bezpośrednio na swoim serwerze.
add-account-oauth-waiting = Oczekiwanie na zalogowanie w przeglądarce…
microsoft-sign-in-hint = Kastell otworzy przeglądarkę. Zaloguj się tam do Microsoft i zezwól Kastell na dostęp do poczty, kalendarzy, kontaktów i autoodpowiedzi. Kastell nigdy nie widzi Twojego hasła.
microsoft-sign-in-button = Zaloguj się przez Microsoft
microsoft-admin-hint = W przypadku kont służbowych dział IT Twojej firmy może najpierw musieć zezwolić na Kastell. Kastell pokaże wtedy link, który możesz mu przekazać.
microsoft-waiting = Oczekiwanie na zalogowanie do Microsoft w przeglądarce…
microsoft-copy-admin-link = Kopiuj link dla działu IT
error-admin-consent = Twoja organizacja dopuszcza nowe aplikacje dopiero po zgodzie działu IT. Wyślij ten link administratorom; gdy zezwolą tam na Kastell, możesz się zalogować.
error-microsoft-unavailable = Ta wersja Kastell nie obsługuje logowania do Microsoft. Pobierz aktualną wersję z GitHuba.
add-account-use-password = Użyj hasła
add-account-username-label = Nazwa użytkownika
add-account-password-label = Hasło lub hasło aplikacji
add-account-sign-in = Zaloguj się
add-account-signing-in = Logowanie…
add-account-manual-hint = Nie udało się automatycznie znaleźć serwera. Wpisz adres swojego serwera JMAP albo podaj serwery IMAP.
add-account-server-label = Adres serwera
add-account-server-placeholder = mail.example.pl
add-account-check-server = Sprawdź serwer
add-account-imap-button = Podaj serwery IMAP
add-account-imap-hint = Podaj serwery poczty przychodzącej (IMAP) i wychodzącej (SMTP). Bez podanego portu Kastell użyje typowego dla wybranego zabezpieczenia.
add-account-imap-label = Serwer IMAP
add-account-smtp-label = Serwer SMTP
add-account-imap-placeholder = imap.example.pl
add-account-smtp-placeholder = smtp.example.pl
provider-refused = Logowanie odrzucone przez { $provider }. Sprawdź nazwę użytkownika i hasło, a także to:
provider-help = Otwórz stronę pomocy ({ $provider })
provider-google = Google przyjmuje tu tylko hasło do aplikacji, a nie zwykłe hasło. Możesz je utworzyć po włączeniu weryfikacji dwuetapowej na koncie Google.
provider-apple = Apple przyjmuje tu tylko hasło aplikacji, a nie hasło konta Apple. Utwórz je na account.apple.com w sekcji „Logowanie się i bezpieczeństwo”.
provider-yahoo = Yahoo przyjmuje tu tylko hasło aplikacji, a nie zwykłe hasło. Utwórz je w ustawieniach zabezpieczeń konta Yahoo.
provider-aol = AOL przyjmuje tu tylko hasło aplikacji, a nie zwykłe hasło. Utwórz je w ustawieniach zabezpieczeń konta AOL.
provider-fastmail = Fastmail wymaga osobnego hasła aplikacji dla każdego programu. Utwórz je w ustawieniach w sekcji „Privacy & Security”. Plan Basic nie obejmuje IMAP.
provider-gmx = GMX dopuszcza programy pocztowe dopiero po włączeniu dostępu w skrzynce: ustawienia poczty, a następnie „POP3/IMAP”. Po dłuższej przerwie GMX ponownie go wyłącza. Jeśli używasz uwierzytelniania dwuskładnikowego, potrzebujesz tu też hasła aplikacji.
provider-web-de = WEB.DE dopuszcza programy pocztowe dopiero po włączeniu dostępu w skrzynce: ustawienia poczty, a następnie „POP3/IMAP”. Po dłuższej przerwie WEB.DE ponownie go wyłącza. Jeśli używasz uwierzytelniania dwuskładnikowego, potrzebujesz tu też hasła aplikacji.
provider-freenet = freenet dopuszcza programy pocztowe dopiero po włączeniu dostępu w skrzynce: ustawienia („Einstellungen”), a następnie „POP3/IMAP/SMTP” i „Einrichtung POP3/IMAP”.
provider-telekom = Telekom ma osobne hasło dla programów pocztowych, inne niż hasło logowania Telekom. Ustaw „Passwort für E-Mail-Programme” w ustawieniach E-Mail Center. Po ataku na skrzynkę trzeba je tam zmienić, aby programy pocztowe znów działały.
provider-vodafone = Vodafone ma osobne hasło do poczty, inne niż hasło MeinVodafone. Wpisz hasło, którym logujesz się na mail.vodafone.de. Dotyczy to także adresów Arcor.
provider-mailbox-org = Jeśli w mailbox.org włączono uwierzytelnianie dwuskładnikowe, potrzebujesz tu hasła aplikacji zamiast zwykłego hasła.
provider-microsoft = Konta Microsoft można połączyć tylko przez zalogowanie do Microsoft. Wróć i wybierz „Microsoft 365 i Outlook.com”.
provider-proton = Proton Mail dopuszcza programy pocztowe tylko przez Proton Mail Bridge na Twoim komputerze, który wymaga płatnego planu. Jeśli już działa, podaj jego serwery IMAP. Nie zostało to jeszcze sprawdzone z Kastell.
provider-tuta = Ze względu na swoje szyfrowanie Tuta nie dopuszcza innych programów pocztowych. Dlatego Kastell nie może skonfigurować tego adresu.
add-account-found-jmap = Znaleziono JMAP na { $host }
add-account-found-imap = Znaleziono IMAP i SMTP na { $host }
add-account-port-label = Port
add-account-edit-servers = Zmień serwery
account-kind-label = Rodzaj konta
account-kind-automatic = Wykryj automatycznie
account-kind-automatic-hint = Kastell sprawdzi, jakie usługi oferuje Twój adres, i zaproponuje najlepszą.
account-kind-jmap = JMAP (np. Stalwart, Fastmail)
account-kind-jmap-hint = Poczta, kalendarze, kontakty, filtry i autoodpowiedź; zmiany docierają od razu przez push.
account-kind-imap = IMAP i SMTP
account-kind-imap-hint = Poczta u prawie każdego dostawcy. Kalendarze, kontakty i filtry, jeśli dostawca oferuje CalDAV, CardDAV lub Sieve.
account-kind-google = Google
account-kind-google-hint = Poczta przez IMAP z hasłem do aplikacji, potem kalendarze i kontakty po zalogowaniu do Google.
account-kind-microsoft = Microsoft 365 i Outlook.com
account-kind-microsoft-hint = Poczta, kalendarze, kontakty i autoodpowiedź przez Microsoft Graph, po zalogowaniu do Microsoft.
account-kind-advanced = Zaawansowane
account-kind-dav = Tylko kalendarze i kontakty (CalDAV/CardDAV)
account-kind-dav-hint = Kalendarze i książki adresowe bez poczty, na przykład z Nextcloud lub drugiego serwera kalendarzy.
add-account-dav-hint = Kastell wpisał to, co znalazł dla tego adresu. Zostaw pole puste, jeśli chcesz tylko kalendarze albo tylko kontakty. W Nextcloud oba adresy to …/remote.php/dav.
add-account-dav-placeholder = https://cloud.example.pl/remote.php/dav
offer-choose = Ten adres można połączyć na kilka sposobów. Wybierz, jak Kastell ma się łączyć.
offer-provider = Dostawca: { $name }
offer-host = Serwer: { $host }
offer-recommended = Zalecane
offer-jmap = JMAP
offer-jmap-hint = Nowoczesny protokół: wszystko przez jedno połączenie, zmiany od razu.
offer-imap = IMAP i SMTP
offer-imap-hint = Klasyczny protokół. Skrzynka odbiorcza aktualizuje się od razu, inne foldery w wybranym odstępie.
offer-microsoft = Microsoft 365 / Outlook.com
offer-microsoft-hint = Po zalogowaniu do Microsoft (Graph): poczta, kalendarze i kontakty.
offer-pop3 = POP3
offer-pop3-hint = Kastell nie obsługuje POP3.
feature-mail = Poczta
feature-push = Zmiany od razu
feature-calendars = Kalendarze
feature-contacts = Kontakty
feature-filters = Filtry
feature-undo-send = Cofanie wysłania na serwerze
probe-provider-config = Konfiguracja dostawcy
probe-jmap = JMAP
probe-imap = IMAP i SMTP
probe-dns = DNS (kalendarze, kontakty, filtry)
probe-running = szukanie…
probe-found = znaleziono
probe-none = nic
summary-ready = Połączono { $account }.
summary-checking = Sprawdzanie możliwości konta…
summary-name-label = Nazwa konta
summary-finish = Gotowe
sync-interval-label = Sprawdzaj wszystkie foldery
sync-interval-hint = Nowa poczta w skrzynce odbiorczej dociera od razu przez push. Pozostałe foldery Kastell pobiera w tym odstępie.
sync-manual = Tylko ręcznie
connection-title = Połączenie
connection-protocol = Protokół: { $name }
connection-protocol-label = Protokół
connection-switch-hint = Po zapisaniu konto przejdzie na ten protokół. Kastell ponownie wczyta z serwera foldery, pocztę, kalendarze i kontakty; to, co było tylko na tym urządzeniu (indeks wyszukiwania, ulubione foldery), zacznie się od nowa.
connection-switch-searching = Szukanie serwerów dla tego protokołu…
connection-switched = Zapisano. Konto używa teraz nowego protokołu i wczytuje się od nowa.
connection-servers = Serwery
connection-servers-hint = To, co Kastell znalazł przy dodawaniu konta. Tutaj możesz to zmienić ręcznie.
connection-session-url = Adres JMAP
connection-sign-in = Logowanie
connection-password-unchanged = bez zmian
connection-smtp-own = SMTP z osobnym logowaniem
connection-smtp-username = Nazwa użytkownika SMTP
connection-smtp-password = Hasło SMTP
connection-extra = Inne usługi
connection-extra-hint = Zostaw puste, aby Kastell poszukał sam: Sieve na porcie 4190 serwera IMAP, kalendarze i kontakty w domenie adresu.
connection-sieve = Serwer filtrów (ManageSieve)
connection-caldav = Kalendarze (CalDAV)
connection-carddav = Kontakty (CardDAV)
connection-sync = Synchronizacja
connection-push-jmap = Odbieraj zmiany od razu przez push
connection-push-imap = Aktualizuj skrzynkę odbiorczą od razu (IDLE)
connection-push-graph = Szukaj nowej poczty co 30 sekund (Microsoft nie oferuje push aplikacjom komputerowym)
connection-save = Sprawdź i zapisz
connection-save-anyway = Zapisz mimo to
connection-checking = Sprawdzanie połączenia…
connection-failed = Połączenie nie zadziałało: { $details }
sync-minutes = { $count ->
    [one] co minutę
    [few] co { $count } minuty
   *[many] co { $count } minut
}

error-invalid-email = To nie jest prawidłowy adres e-mail.
error-invalid-server = To nie jest prawidłowy adres serwera.
error-server-not-found = Nie znaleziono serwera poczty dla { $domain }.
error-unauthorized = Logowanie nie powiodło się. Sprawdź nazwę użytkownika i hasło.
error-generic = Coś poszło nie tak: { $details }
error-second-factor = Serwer prosi też o kod jednorazowy (uwierzytelnianie dwuskładnikowe). Utwórz hasło aplikacji w interfejsie internetowym serwera i zaloguj się nim.
error-account = { $account }: { $details }
error-offline = Nie można połączyć się z serwerem. Sprawdź połączenie z internetem.
error-database-too-new = Twoje dane zostały już otwarte w nowszej wersji Kastell. Aby ich nie uszkodzić, ta starsza wersja ich nie zmienia. Zainstaluj najnowszą wersję Kastell.
startup-error-title = Nie można uruchomić Kastell
startup-error-download = Przejdź do strony pobierania
startup-error-quit = Zakończ
error-changed-elsewhere = W międzyczasie zmieniono to lub usunięto na innym urządzeniu. Nic nie zostało nadpisane, a Kastell wczytał aktualną wersję. Sprawdź ją i spróbuj ponownie.
error-unreadable-rules = Nie można odczytać filtrów ani autoodpowiedzi na serwerze, być może pochodzą z nowszej wersji Kastell. Aby nic nie zginęło, nie możesz ich tutaj zmienić.
error-not-in-inbox = Wiadomości nie ma już w skrzynce odbiorczej. Nic nie zostało zmienione.
error-partly-done = Zmieniono tylko { $done } z { $total }. Reszta pozostała bez zmian; spróbuj z nią ponownie. { $details }
error-folder-recreated = W międzyczasie folder został utworzony na serwerze od nowa. Nic nie zostało zmienione, a Kastell wczytał go ponownie. Spróbuj jeszcze raz.
error-message-gone = Ta wiadomość już nie istnieje.
error-forbidden = Serwer na to nie pozwala.
error-too-many-requests = Serwer spowalnia Kastell z powodu zbyt wielu żądań. Spróbuj ponownie za kilka minut.
error-server-trouble = Serwer ma teraz problem (błąd { $number }). Spróbuj ponownie później.
error-disk-full = Pamięć tego urządzenia jest pełna. Zwolnij trochę miejsca i spróbuj ponownie.
error-database-busy = Inny program używa teraz danych Kastell. Spróbuj ponownie za chwilę.
error-database-damaged = Baza danych Kastell na tym urządzeniu jest uszkodzona. Nie dotyczy to danych na serwerze.
error-stored = Nie udało się odczytać części zapisanych danych, więc może tu czegoś brakować. { $details }
error-crashed = W programie Kastell wystąpił błąd wewnętrzny. Raport o błędzie możesz wyeksportować w menu Ustawienia › O programie Kastell.
task-crashed = W programie Kastell wystąpił błąd wewnętrzny i jedno z zadań nie zostało ukończone. Uruchom Kastell ponownie, jeśli coś się zawiesiło. Raport o błędzie możesz wyeksportować w menu Ustawienia › O programie Kastell.
file-dialog-failed = Kastell nie mógł otworzyć okna wyboru plików: { $details }
account-error-remove = Konto nie zostało usunięte: { $details }
account-secrets-left = Konto zostało usunięte, ale jego danych logowania nie udało się usunąć z pęku kluczy. Kastell spróbuje ponownie przy następnym uruchomieniu: { $details }
account-error-save = Nie udało się zapisać ustawień nowego konta: { $details }
not-allowed-own-app-password = Kastell sam loguje się tym hasłem aplikacji, więc nie można go tutaj usunąć.
not-allowed-system-folder = Folderów takich jak skrzynka odbiorcza i kosz nie można zmieniać, usuwać ani przenosić do innych folderów.
not-allowed-subfolders = Folder ma jeszcze podfoldery. Najpierw je usuń.
not-allowed-folder-into-itself = Folderu nie można przenieść do niego samego.
not-allowed-folder-into-trash = Folderów nie przenosi się do kosza ani spamu, ponieważ serwer sam robi tam porządki. Aby usunąć folder, użyj polecenia „Usuń folder” w jego menu.
not-allowed-folder-name-taken = Folder o tej nazwie już istnieje.
not-allowed-move-folder-here = Nie możesz przenieść tam tego folderu.
not-allowed-own-address = Własnego adresu konta nie można usunąć.
not-allowed-foreign-folder = Folder należy do kogoś innego. Może go udostępniać tylko właściciel.
not-allowed-no-calendar = To konto nie ma kalendarza, w którym możesz zapisywać.
not-allowed-no-address-book = To konto nie ma książki adresowej, w której możesz zapisywać.
not-allowed-not-invited = Zaproszenie nie jest skierowane na adres tego konta.
unreadable-on-server = Części zapisanych danych nie można odczytać i chwilowo ich brakuje: { $names }. Kastell wczytuje je ponownie z serwera.
unreadable-only-here = Części danych na tym urządzeniu nie można odczytać, więc nie są pokazywane: { $names }. Nie zostały usunięte. Być może odczyta je najnowsza wersja Kastell.
data-accounts = konta
data-drafts = wersje robocze
data-requests = prośby asystentów AI
data-certificates = certyfikaty
data-folders = foldery
data-messages = wiadomości
data-contacts = kontakty
data-calendars = kalendarze i wydarzenia
data-files = pliki
data-snoozed = odłożone e-maile
setting-saved = Zapisano ustawienia.
setting-undone = Cofnięto zmianę.
setting-undo-changed = W międzyczasie to ustawienie zmieniono ponownie. Pozostaje bez zmian.
setting-undoing = Cofanie…
setting-undo-failed = Nie udało się cofnąć zmiany, spróbuj ponownie: { $details }
settings-unsaved = Jeszcze nie zapisano
settings-nav-unsaved = { $name }, niezapisane
settings-left-unsaved = Jeszcze nie zapisano: { $names }. Wpisane dane pozostaną do zamknięcia programu Kastell.
settings-go-back = Wróć
settings-not-saved = To ustawienie działa tylko do zamknięcia programu, nie udało się go zapisać: { $details }
settings-damaged = Twoje ustawienia były uszkodzone, więc znów obowiązują domyślne. Nie dotyczy to kont ani wiadomości. Stary plik nadal znajduje się w folderze danych jako { $file }.
settings-unreadable = Nie udało się odczytać ustawień, więc na razie obowiązują domyślne. Nie dotyczy to kont ani wiadomości. { $details }

list-loading = Wczytywanie wiadomości…
list-older = Wczytaj starsze wiadomości
list-older-loading = Wczytywanie starszych wiadomości…
list-empty = Brak wiadomości w tym folderze.
list-no-subject = (Bez tematu)
list-thread-count = { $count ->
    [one] { $count } wiadomość
    [few] { $count } wiadomości
   *[many] { $count } wiadomości
}

reader-empty = Wybierz wiadomość.
reader-loading = Wczytywanie wiadomości…
reader-from = Od
reader-to = Do
reader-cc = DW
reader-attachments = Załączniki
reader-images-blocked = { $count ->
    [one] Zablokowano { $count } obraz zdalny, aby chronić Cię przed śledzeniem.
    [few] Zablokowano { $count } obrazy zdalne, aby chronić Cię przed śledzeniem.
   *[many] Zablokowano { $count } obrazów zdalnych, aby chronić Cię przed śledzeniem.
}
reader-images-refused = { $count ->
    [one] Nie wczytano { $count } obrazu zdalnego: w zaszyfrowanej wiadomości mógłby zdradzić jej treść.
    [few] Nie wczytano { $count } obrazów zdalnych: w zaszyfrowanej wiadomości mogłyby zdradzić jej treść.
   *[many] Nie wczytano { $count } obrazów zdalnych: w zaszyfrowanej wiadomości mogłyby zdradzić jej treść.
}
reader-load-images = Wczytaj obrazy

error-load = Nie udało się wczytać: { $details }

sidebar-compose = Nowa wiadomość
sidebar-new = Nowe
sidebar-new-menu = Nowa wiadomość, kontakt lub wydarzenie

reader-reply = Odpowiedz
reader-reply-all = Odpowiedz wszystkim
reader-forward = Przekaż dalej
reader-edit-draft = Edytuj wersję roboczą

message-label = Wiadomość od: { $sender }
message-menu = Działania na wiadomości
menu-copy = Kopiuj
menu-select-all = Zaznacz wszystko
menu-source = Pokaż źródło
menu-browser = Otwórz w przeglądarce
code-copy = Kopiuj kod bezpieczeństwa
code-none = W otwartej wiadomości nie znaleziono kodu bezpieczeństwa.

print = Drukuj
print-none = Tutaj nie ma nic do wydrukowania. Możesz drukować wiadomości, kalendarz i kontakty.
print-mail-none = Najpierw otwórz konwersację, którą chcesz wydrukować.
print-contacts-none = Najpierw wybierz kontakt.
print-still-opening = Wiadomość jest jeszcze odszyfrowywana. Spróbuj ponownie za chwilę.
print-preparing = Przygotowywanie stron…
print-failed = Drukowanie nie powiodło się: { $details }
print-not-fetched = Kastell drukuje przez przeglądarkę, ale ta nie odpowiedziała. Sprawdź, czy w ustawieniach systemu wybrano domyślną przeglądarkę, i spróbuj ponownie.
print-title-protected = Zaszyfrowana wiadomość
print-date = Data

link-menu = Działania na linku
link-open = Otwórz w przeglądarce
link-copy = Kopiuj link
link-copy-address = Kopiuj adres linku
link-write = Napisz e-mail
link-copy-email = Kopiuj adres e-mail
link-call = Zadzwoń
link-copy-phone = Kopiuj numer telefonu

details-show = Szczegóły
details-hide = Ukryj szczegóły
details-title = Szczegóły wiadomości
details-reply-to = Odpowiedź do
details-bcc = UDW
details-sent = Wysłano
details-received = Odebrano
details-message-id = Identyfikator wiadomości
details-in-reply-to = W odpowiedzi na
details-references = Odwołania
details-size = Rozmiar
details-folders = Foldery
details-advanced = Szczegóły zaawansowane
details-keywords = Oznaczenia
details-headers = Wszystkie nagłówki

source-title = Źródło: { $subject }
source-html = HTML
source-raw = Oryginał
source-text = Źródło wiadomości
source-loading = Wczytywanie źródła…
source-failed = Nie udało się wczytać źródła: { $details }
source-no-html = Ta wiadomość nie ma części HTML. „Oryginał” pokazuje całą wiadomość.
source-truncated = Skrócono, cała wiadomość ma { $size }.
dialog-close = Zamknij

compose-title = Nowa wiadomość
compose-from = Od
compose-to = Do
compose-cc = DW
compose-bcc = UDW
compose-recipient-known = { $name }, w Twoich kontaktach
compose-recipient-unknown = { $name }, spoza Twoich kontaktów
compose-remove-recipient = Usuń { $name }
compose-show-cc = DW/UDW
compose-subject = Temat
compose-body = Wiadomość
compose-actions = Działania dla wiadomości
compose-attach = Załącz plik
compose-attachments = Załączniki
compose-attaching = Przesyłanie załącznika…
compose-remove-attachment = Usuń { $name }
compose-drop-title = Dodaj „{ $name }”
compose-drop-title-many = { $count ->
    [one] Dodaj { $count } obraz
    [few] Dodaj { $count } obrazy
   *[many] Dodaj { $count } obrazów
}
compose-drop-text = { $count ->
    [one] Czy obraz ma być widoczny w tekście, czy wysłany jako plik?
    [few] Czy obrazy mają być widoczne w tekście, czy wysłane jako pliki?
   *[many] Czy obrazy mają być widoczne w tekście, czy wysłane jako pliki?
}
compose-drop-embed = Wstaw w tekst
compose-drop-attach = Załącz
compose-drop-folder = „{ $name }” to folder. Załączać można tylko pojedyncze pliki.
compose-send = Wyślij
compose-sending = Wysyłanie…
compose-discard = Odrzuć
compose-close = Zamknij
compose-loading = Wczytywanie nadawców…
compose-saving = Zapisywanie wersji roboczej…
compose-saved = Zapisano wersję roboczą
draft-still-encrypted = Ta wersja robocza jest zaszyfrowana i jeszcze nieotwarta. Pozostaje bez zmian.
compose-only-here = Wersja robocza zapisana tylko na tym urządzeniu
draft-error-save = Nie udało się zapisać wersji roboczej: { $details }
draft-error-discard = Nie udało się usunąć wersji roboczej z serwera: { $details }
drafts-only-here = { $count ->
    [one] Jedna wersja robocza jest zapisana tylko na tym urządzeniu. Kastell prześle ją, gdy tylko serwer będzie dostępny.
    [few] { $count } wersje robocze są zapisane tylko na tym urządzeniu. Kastell prześle je, gdy tylko serwer będzie dostępny.
   *[many] { $count } wersji roboczych jest zapisanych tylko na tym urządzeniu. Kastell prześle je, gdy tylko serwer będzie dostępny.
}
drafts-open = Otwórz
compose-reply-header = Dnia { $date } { $name } napisał(a):
compose-forward-header = ---------- Przekazana wiadomość ----------
error-no-recipients = Podaj co najmniej jednego odbiorcę.
error-no-identity = To konto nie ma skonfigurowanego adresu nadawcy.
error-invalid-recipients = Te adresy są nieprawidłowe: { $addresses }
error-send = Wysyłanie nie powiodło się, wiadomość jest w wersjach roboczych: { $details }

undo-sending = Wysyłanie wiadomości…
undo-send = Cofnij
undo-too-late = Za późno, wiadomość została już wysłana.
deleted-notice = { $count ->
    [one] Usunięto e-mail.
    [few] Usunięto { $count } e-maile.
   *[many] Usunięto { $count } e-maili.
}
deleted-for-good = { $count ->
    [one] Trwale usunięto e-mail.
    [few] Trwale usunięto { $count } e-maile.
   *[many] Trwale usunięto { $count } e-maili.
}
delete-for-good = Usuń trwale
delete-for-good-subject = Trwale usunąć „{ $subject }”?
delete-for-good-count = { $count ->
    [one] Trwale usunąć { $count } konwersację?
    [few] Trwale usunąć { $count } konwersacje?
   *[many] Trwale usunąć { $count } konwersacji?
}
delete-for-good-text = Tego nie można cofnąć.
delete-for-good-others = Tego nie można cofnąć. Pozostałe trafią do kosza.
undo-delete = Cofnij
restoring-deleted = Przywracanie…
deleted-restored = { $count ->
    [one] Przywrócono e-mail.
    [few] Przywrócono { $count } e-maile.
   *[many] Przywrócono { $count } e-maili.
}
restore-failed = Nie udało się przywrócić usuniętych e-maili: { $details }
restore-missing = { $count ->
    [one] Nie udało się przywrócić jednego usuniętego e-maila, ponieważ Kastell nie znajduje go już w koszu.
    [few] Nie udało się przywrócić { $count } usuniętych e-maili, ponieważ Kastell nie znajduje ich już w koszu.
   *[many] Nie udało się przywrócić { $count } usuniętych e-maili, ponieważ Kastell nie znajduje ich już w koszu.
}
unsent-title = Nie wysłano wiadomości
unsent-delayed = Wiadomość „{ $subject }” nie została jeszcze wysłana, ponieważ nie można połączyć się z serwerem. Kastell wyśle ją, gdy tylko serwer znów odpowie.
unsent-failed = Wiadomość „{ $subject }” nie została wysłana i jest w wersjach roboczych. { $details }
unsent-unclear = Połączenie zostało przerwane podczas wysyłania „{ $subject }”. Nie wiadomo, czy wiadomość dotarła. Nadal jest w wersjach roboczych; przed ponownym wysłaniem najlepiej zapytaj odbiorcę.
quit-finishing = Kastell jeszcze wysyła i zapisuje, potem zakończy działanie.

settings-title = Ustawienia konta { $account }
settings-identities = Nadawcy i podpisy
settings-identities-hint = Nazwa i podpis są używane w nowych wiadomościach. O dozwolonych adresach decyduje Twój serwer.
settings-identities-hint-local = Twój serwer IMAP nie przechowuje nadawców, więc Kastell zapisuje ich na tym urządzeniu. To serwer poczty wychodzącej decyduje, czy przyjmie inny adres jako nadawcę.
settings-name = Nazwa
settings-reply-to = Odpowiedź do
settings-signature = Podpis
settings-save = Zapisz
settings-delete-identity = Usuń nadawcę
settings-identity-deleted = Usunięto nadawcę.
settings-new-identity = Kolejny adres nadawcy
settings-add-identity = Dodaj
settings-remove-account = Usuń konto z Kastell
settings-remove-confirm-text = Konto i jego dane lokalne zostaną usunięte. Na serwerze wszystko pozostanie.
settings-remove-confirm = Usuń

search-label = Szukaj
search-placeholder = Szukaj we wszystkich wiadomościach…
search-clear = Zakończ wyszukiwanie
search-empty = Brak wyników.
search-elsewhere = Wyniki na innych kontach
search-elsewhere-account = { $account }: { $count ->
    [one] { $count } konwersacja
    [few] { $count } konwersacje
   *[many] { $count } konwersacji
}
action-archive = Archiwizuj
action-delete = Usuń
action-unread = Oznacz jako nieprzeczytane
action-flag = Oflaguj
action-unflag = Usuń flagę
action-pin = Przypnij
action-unpin = Odepnij
action-move = Przenieś do…
action-junk = Zgłoś spam
action-not-junk = To nie spam

mcp-title = Asystenci AI (MCP)
mcp-intro = Asystenci AI, tacy jak Claude, mogą korzystać z tego konta przez program kastell-mcp. Wysyłanie, usuwanie i inne istotne zmiany potwierdzasz tutaj, w Kastell.
mcp-access-off = Wyłączony
mcp-access-off-hint = Asystenci nie widzą tego konta.
mcp-access-read = Tylko odczyt
mcp-access-read-hint = Asystenci mogą czytać i przeszukiwać wiadomości, wydarzenia, kontakty i pliki.
mcp-access-draft = Wersje robocze i zmiany
mcp-access-draft-hint = Asystenci mogą też pisać i przekazywać wersje robocze, oznaczać, przenosić i porządkować wiadomości, zarządzać folderami, kontaktami i plikami oraz prosić o wysłanie lub usunięcie, o zaplanowanie wydarzeń lub odpowiedź na nie, a także o zmianę autoodpowiedzi lub filtrów. Wysyłanie, usuwanie i te zmiany następują dopiero po Twojej zgodzie tutaj.
mcp-setup-hint = Aby skonfigurować Claude Desktop, dodaj ten wpis do jego pliku claude_desktop_config.json i uruchom Claude ponownie.
mcp-copy = Kopiuj
mcp-copied = Skopiowano
mcp-request-send = Asystent AI chce wysłać „{ $subject }” do: { $recipients } ({ $account }).
mcp-request-attachments = Załączniki: { $names }
mcp-request-text-empty = Wiadomość nie ma treści.
mcp-request-text-unknown = Treść tej wiadomości nie jest tu znana. Przed wyrażeniem zgody przeczytaj wersję roboczą.
mcp-request-text-cut = Treść jest dłuższa niż pokazana tutaj. Przed wyrażeniem zgody przeczytaj wersję roboczą.
mcp-request-delete = Asystent AI chce usunąć „{ $subject }” ({ $account }).
mcp-request-create-event = Asystent AI chce dodać wydarzenie „{ $subject }” w dniu { $date } do kalendarza „{ $name }” ({ $account }).
mcp-request-delete-event = Asystent AI chce usunąć wydarzenie „{ $subject }” z dnia { $date } ({ $account }).
mcp-request-update-event = Asystent AI chce zmienić wydarzenie „{ $subject }”, po zmianie w dniu { $date } ({ $account }).
mcp-request-move-event = Asystent AI chce przenieść wydarzenie „{ $subject }” do kalendarza „{ $name }” ({ $target }) ({ $account }).
mcp-request-answer-invitation = Asystent AI chce odpowiedzieć na zaproszenie „{ $subject }”: { $answer } ({ $account }).
mcp-answer-accepted = przyjmij
mcp-answer-tentative = może
mcp-answer-declined = odrzuć
mcp-request-delete-mailbox = Asystent AI chce usunąć folder „{ $name }”. Jego wiadomości trafią do kosza ({ $account }).
mcp-request-discard-draft = Asystent AI chce odrzucić wersję roboczą „{ $subject }” ({ $account }).
mcp-request-delete-contact = Asystent AI chce usunąć kontakt „{ $name }” ({ $account }).
mcp-request-vacation-on = Asystent AI chce włączyć autoodpowiedź „{ $subject }” ({ $account }).
mcp-request-vacation-off = Asystent AI chce wyłączyć autoodpowiedź ({ $account }).
mcp-request-filters = { $count ->
    [one] Asystent AI chce zastąpić Twoje reguły filtrów { $count } regułą ({ $account }).
    [few] Asystent AI chce zastąpić Twoje reguły filtrów { $count } regułami ({ $account }).
   *[many] Asystent AI chce zastąpić Twoje reguły filtrów { $count } regułami ({ $account }).
}
mcp-request-delete-files = Asystent AI chce usunąć z Twoich plików: { $names } ({ $account }).
mcp-request-more = i jeszcze { $count }
mcp-approve = Zezwól
mcp-deny = Odmów

update-available = Dostępny jest Kastell { $version }.
update-install = Aktualizuj teraz
update-download = Przejdź do strony pobierania
update-later = Później
update-installing = Pobieranie i instalowanie Kastell { $version }…
update-failed = Aktualizacja nie powiodła się: { $details }
update-retry = Spróbuj ponownie

sidebar-folders-of = Foldery konta { $account }
sidebar-all-inboxes = Wszystkie odebrane
sidebar-favorites = Ulubione
sidebar-favorites-empty = Najedź na folder i kliknij jego gwiazdkę, aby pokazać go tutaj.
sidebar-favorite-add = Dodaj { $folder } do ulubionych
sidebar-favorite-remove = Usuń { $folder } z ulubionych
sidebar-favorite-label = { $folder } ({ $account })
sidebar-subfolders-show = Pokaż podfoldery: { $folder }
sidebar-subfolders-hide = Ukryj podfoldery: { $folder }
sidebar-hidden-folders = { $count ->
    [one] { $count } ukryty folder
    [few] { $count } ukryte foldery
   *[many] { $count } ukrytych folderów
}
sidebar-hidden-folders-short = { $count ->
    [one] { $count } ukryty
    [few] { $count } ukryte
   *[many] { $count } ukrytych
}
sidebar-hidden-folders-of = Ukryte foldery konta { $account }
sidebar-folder-unhide = Pokaż ponownie: { $folder }
appearance-label = Wygląd
appearance-system = Jak w systemie
appearance-light = Jasny
appearance-dark = Ciemny
reader-toolbar = Działania na konwersacji
search-results = Wyniki wyszukiwania
sidebar-accounts = Konta
account-menu = Działania na koncie
account-move-failed = Konto nie zostało przeniesione. { $details }
nav-label = Sekcje
nav-search = Szukaj
# The letter that reaches each of these after Alt; every one only once.
nav-search-key = S
nav-mail-key = P
nav-contacts-key = T
nav-calendar-key = K
nav-files-key = L
nav-settings-key = W
everywhere-title = Szukaj wszędzie
everywhere-placeholder = Szukaj wszędzie…
everywhere-kinds = Rodzaj wyników
everywhere-all = Wszystko
everywhere-mail = Poczta
everywhere-contacts = Kontakty
everywhere-events = Wydarzenia
everywhere-files = Pliki
everywhere-account = Przeszukiwane konto: { $account }
everywhere-accounts = Konta
everywhere-all-accounts = Wszystkie konta
everywhere-show-all = Pokaż wszystko
everywhere-show-all-of = Pokaż wszystko: { $kind }
everywhere-hint = Wpisz, czego szukasz: nazwę, słowo lub jego część.
everywhere-searching = Wyszukiwanie…
everywhere-servers = Wyszukiwanie na serwerze…
everywhere-empty-in = Brak wyników na koncie „{ $account }”.
everywhere-widen = Szukaj na wszystkich kontach
everywhere-other-kinds = Pokaż wszystkie rodzaje
everywhere-limit = Liczba wyników jest tu ograniczona do { $count }. Kolejne słowo zawęzi wyszukiwanie.
everywhere-incomplete = { $account }: może brakować wyników z serwera. { $details }
everywhere-keys = Strzałki: wybór · Enter: otwórz · Esc: zamknij
everywhere-close = Zamknij wyszukiwanie
everywhere-gone = Tego wyniku już nie ma.
everywhere-contact-open = Najpierw zapisz lub zamknij kontakt, który edytujesz.
everywhere-event-open = Najpierw zapisz lub zamknij wydarzenie, które edytujesz.
nav-open = Rozwiń menu
nav-close = Zwiń menu
nav-close-short = Zwiń
nav-mail = Poczta

nav-contacts = Kontakty
nav-files = Pliki
files-title = Pliki
files-search = Szukaj plików
files-search-placeholder = Nazwa lub treść, Enter wyszukuje
files-new-folder = Nowy folder
files-upload = Prześlij
files-all = Wszystkie pliki
files-folders = Foldery
files-results = Wyniki wyszukiwania
files-content = Zawartość folderu
files-no-results = Żaden plik nie pasuje do wyszukiwania.
files-loading = Wczytywanie plików…
files-empty = Ten folder jest pusty. Upuść tu pliki lub je prześlij.
files-actions = Działania na zaznaczeniu
files-open = Otwórz
files-save = Zapisz jako…
files-rename = Zmień nazwę
files-delete = Usuń
files-folder-name = Nazwa folderu
files-new-name = Nowa nazwa
files-create = Utwórz
files-delete-folder = Usunąć folder „{ $name }” i całą jego zawartość?
files-delete-file = Usunąć „{ $name }”?
files-clash = W tym folderze jest już „{ $name }”.
files-replace = Zastąp
files-keep-both = Zachowaj oba
files-error = Pliki: { $details }
files-uploaded-one = Przesłano plik.
files-uploaded = Przesłano pliki.
files-deleted = Usunięto.
files-saved = Zapisano: { $name }
file-picker-attach = Załącz z plików
file-picker-attach-confirm = Załącz
file-picker-save = Zapisz w plikach
file-picker-save-confirm = Zapisz tutaj
file-picker-no-folders = Nie ma tu podfolderów. Zapisz tutaj lub wróć.
compose-attach-files = Z plików
compose-attach-files-hint = Załącz plik ze swojego miejsca na serwerze
attachment-save-files = Zapisz w plikach
toast-attachment-saved-files = Zapisano w plikach: { $name }
contacts-new = Nowy
contacts-new-title = Nowy kontakt
contacts-edit = Edytuj
contacts-edit-title = Edytuj kontakt
contacts-accounts = Konto
contacts-search = Szukaj kontaktów
contacts-search-placeholder = Nazwisko, firma lub adres…
contacts-loading = Wczytywanie kontaktów…
contacts-empty = Nie ma jeszcze kontaktów.
contacts-pick = Wybierz kontakt.
contacts-no-name = (Bez nazwy)
contacts-given = Imię
contacts-surname = Nazwisko
contacts-organization = Firma
contacts-emails = Adresy e-mail
contacts-email = Adres e-mail
contacts-phones = Numery telefonu
contacts-phone = Numer telefonu
contacts-note = Notatka
contacts-add-email = Dodaj adres
contacts-add-phone = Dodaj numer
contacts-remove-field = Usuń
contacts-label-home = Dom
contacts-label-work = Praca
contacts-label-mobile = Komórka
contacts-label-other = Inne
contacts-write = Napisz
contacts-saving = Zapisywanie…
contacts-delete = Usuń kontakt
contacts-delete-confirm-text = Usunąć kontakt także z serwera?
contacts-share-book = Udostępnij książkę adresową
contacts-share-book-name = Udostępnij „{ $name }”
contacts-share-next-book = Następna książka adresowa
contacts-shared-by = Z książki adresowej: { $name }
contacts-shared-by-read-only = Z książki adresowej: { $name }, tylko do odczytu
contacts-error-empty = Podaj co najmniej nazwę, adres lub numer.
contacts-error-save = Zapisywanie nie powiodło się: { $details }
contacts-error-delete = Usuwanie nie powiodło się: { $details }
contacts-choose = Zaznacz { $name }
contacts-deleting = Usuwanie…
contacts-selection-count = { $count ->
    [one] Zaznaczono { $count } kontakt
    [few] Zaznaczono { $count } kontakty
   *[many] Zaznaczono { $count } kontaktów
}
contacts-selection-more = { $name } i jeszcze { $count }
contacts-selection-write = Napisz do wszystkich
contacts-selection-all = Zaznacz wszystko
contacts-selection-delete = Usuń kontakty
contacts-selection-delete-confirm = { $count ->
    [one] Usunąć { $count } kontakt także z serwera?
    [few] Usunąć { $count } kontakty także z serwera?
   *[many] Usunąć { $count } kontaktów także z serwera?
}
contacts-delete-question = Usunąć „{ $name }” także z serwera?
contacts-menu = Działania na kontakcie
contacts-menu-several = Działania na zaznaczonych kontaktach
contacts-menu-write = Napisz wiadomość
contacts-menu-copy-email = Kopiuj adres e-mail
contacts-menu-copy-emails = Kopiuj adresy e-mail
contacts-menu-copy-phone = Kopiuj numer telefonu
compose-suggestions = Podpowiedzi z Twoich kontaktów

nav-calendar = Kalendarz
calendar-mon = Pon
calendar-tue = Wt
calendar-wed = Śr
calendar-thu = Czw
calendar-fri = Pt
calendar-sat = Sob
calendar-sun = Ndz
calendar-prev = Poprzedni tydzień
calendar-next = Następny tydzień
calendar-today = Dzisiaj
calendar-new = Nowe wydarzenie
calendar-new-title = Nowe wydarzenie
calendar-edit-title = Edytuj wydarzenie
calendar-loading = Wczytywanie wydarzeń…
calendar-all-day = Cały dzień
calendar-continues = Ciąg dalszy
calendar-no-title = (Bez tytułu)
calendar-event-title = Tytuł
calendar-start = Początek
calendar-end = Koniec
calendar-time = Godzina
calendar-repeat = Powtarzanie
calendar-repeat-never = Nigdy
calendar-repeat-daily = Codziennie
calendar-repeat-weekly = Co tydzień
calendar-repeat-monthly = Co miesiąc
calendar-repeat-yearly = Co rok
calendar-repeat-custom = Własna reguła
calendar-calendar = Kalendarz
calendar-calendar-menu = Wybierz kalendarz
calendar-location = Miejsce
calendar-description = Opis
calendar-delete = Usuń wydarzenie
calendar-delete-confirm-text = Usunąć wydarzenie (wszystkie powtórzenia serii) także z serwera?
calendar-error-title = Wpisz tytuł.
calendar-error-date = Wpisz pełną datę (DD.MM.RRRR) i godzinę (GG:MM).
calendar-error-order = Koniec musi być po początku.
calendar-error-save = Zapisywanie nie powiodło się: { $details }
calendar-error-delete = Usuwanie nie powiodło się: { $details }
calendar-moved = Przeniesiono wydarzenie
calendar-move-hint = Zapisanie przeniesie wydarzenie do tego kalendarza.
calendar-move-participants = Zapisanie przeniesie wydarzenie do tego kalendarza. Uczestnicy nie zostaną przeniesieni, więc nikt nie dostanie nowego zaproszenia.
calendar-error-move = Nie udało się przenieść wydarzenia: { $details }
calendar-error-move-delete = Wydarzenie jest już w nowym kalendarzu, ale nie udało się go usunąć ze starego i nadal tam jest: { $details }
calendar-mode-day = Dzień
calendar-mode-week = Tydzień
calendar-mode-month = Miesiąc
calendar-mode-year = Rok
calendar-prev-day = Poprzedni dzień
calendar-next-day = Następny dzień
calendar-prev-month = Poprzedni miesiąc
calendar-next-month = Następny miesiąc
calendar-prev-year = Poprzedni rok
calendar-next-year = Następny rok
calendar-monday = Poniedziałek
calendar-tuesday = Wtorek
calendar-wednesday = Środa
calendar-thursday = Czwartek
calendar-friday = Piątek
calendar-saturday = Sobota
calendar-sunday = Niedziela
calendar-month-1 = Styczeń
calendar-month-2 = Luty
calendar-month-3 = Marzec
calendar-month-4 = Kwiecień
calendar-month-5 = Maj
calendar-month-6 = Czerwiec
calendar-month-7 = Lipiec
calendar-month-8 = Sierpień
calendar-month-9 = Wrzesień
calendar-month-10 = Październik
calendar-month-11 = Listopad
calendar-month-12 = Grudzień
calendar-month-year = { $month } { $year }
calendar-week-number = Tydz. { $number }
calendar-more = +{ $count } więcej
calendar-jump = Przejdź do daty
calendar-jump-placeholder = DD.MM.RRRR
calendar-error-jump = Wpisz datę w formacie DD.MM.RRRR.
calendar-list = Kalendarze
calendar-toggle-account = Pokaż lub ukryj wszystkie kalendarze konta { $account }
calendar-create = Dodaj kalendarz
calendar-create-placeholder = Nazwa kalendarza
calendar-create-save = Dodaj
calendar-default = domyślny
calendar-manage = Zarządzaj kalendarzem „{ $name }”
calendar-color = Kolor
calendar-name = Nazwa
calendar-set-default = Ustaw jako domyślny
calendar-activate = Włącz
calendar-deactivate = Wyłącz
calendar-move-up = Przenieś w górę
calendar-move-down = Przenieś w dół
calendar-delete-calendar = Usuń kalendarz
calendar-delete-calendar-text = Usunąć kalendarz i wszystkie jego wydarzenia także z serwera?
calendar-error-name = Wpisz nazwę.
calendar-error-manage = Zmiana nie powiodła się: { $details }
calendar-shared-by = Udostępnia: { $name }
calendar-read-only = Ten kalendarz możesz tylko przeglądać.
calendar-share = Udostępnij osobie
calendar-share-placeholder = Adres na tym serwerze
calendar-share-add-read = Udostępnij do wglądu
calendar-share-add-write = Udostępnij do edycji
calendar-share-read = Może przeglądać
calendar-share-write = Może edytować
calendar-share-change = Zmień uprawnienia: { $name }
calendar-share-remove = Zakończ udostępnianie: { $name }
calendar-error-share-address = Wpisz adres e-mail.
calendar-error-share-unknown = Nikt na tym serwerze nie ma takiego adresu.
calendar-error-share-forbidden = Serwer nie pozwala wyszukiwać osób. W Stalwart administrator musi zezwolić na zapytania do katalogu w ustawieniach udostępniania (allowDirectoryQueries).
calendar-color-blue = Niebieski
calendar-color-teal = Morski
calendar-color-green = Zielony
calendar-color-gold = Złoty
calendar-color-orange = Pomarańczowy
calendar-color-red = Czerwony
calendar-color-pink = Różowy
calendar-color-slate = Grafitowy
settings-heading = Ustawienia
settings-general = Ogólne
settings-account = Konto
settings-details = Szczegóły konta
settings-account-name-hint = Nazwa konta w Kastell, na przykład na pasku bocznym. Odbiorcy jej nie widzą. Jeśli zostawisz ją pustą, konto będzie się nazywać „{ $name }”.
connection-kind-jmap = JMAP
connection-kind-imap = IMAP
connection-kind-gmail = Gmail
connection-kind-exchange = Microsoft Exchange
connection-kind-dav = CalDAV i CardDAV
connection-kind-shared = Udostępnione foldery
settings-address = Adres
settings-server = Serwer
settings-sign-in = Logowanie
settings-auth-password = Hasło
settings-auth-oauth = OAuth (logowanie w przeglądarce)
google-dav-title = Kalendarze i kontakty Google
google-dav-description = Google udostępnia kalendarze i kontakty dopiero po osobnym zalogowaniu w przeglądarce. Hasło do aplikacji działa tylko dla poczty.
google-dav-not-connected = Nie połączono. Kalendarzy i kontaktów tego konta brakuje w Kastell.
google-dav-connected = Połączono. Kalendarze i kontakty są synchronizowane.
google-dav-waiting = Zaloguj się do Google w przeglądarce…
google-dav-unavailable = Ta wersja Kastell nie ma dostępu do Google.
google-dav-connect = Połącz z Google
google-dav-disconnect = Rozłącz
error-dav-unauthorized = Logowanie do Google dla kalendarzy i kontaktów wygasło. Połącz konto ponownie w jego ustawieniach.
settings-remove-title = Usuń konto
settings-remove-hint = Usuwa z Kastell konto i jego dane lokalne. Na serwerze wszystko pozostanie.
appearance-hint = Wygląd Kastell. Wybór dotyczy wszystkich kont.
appearance-system-hint = Jasny lub ciemny, zgodnie z ustawieniem systemu operacyjnego.
appearance-light-hint = Zawsze jasne tło i ciemny tekst.
appearance-dark-hint = Zawsze ciemne tło i jasny tekst.
settings-identities-card = Twoje adresy nadawcy
mcp-card = Dostęp dla asystentów
appearance-card = Jasny lub ciemny
text-size-card = Rozmiar tekstu
text-size-hint = Dotyczy całego Kastell, także otwartych e-maili. Przyciski i odstępy zmieniają się razem z nim.
text-size-small = Mały
text-size-small-hint = Pokazuje więcej naraz.
text-size-medium = Średni
text-size-medium-hint = Zwykły rozmiar.
text-size-large = Duży
text-size-large-hint = Łatwiejszy do czytania, zajmuje więcej miejsca.
quick-actions-card = Szybkie działania na liście wiadomości
quick-actions-hint = Pokazuje te przyciski zamiast godziny, gdy mysz jest nad wiadomością.
event-dialog-card = Okno wydarzenia
event-dialog-hint = Wygląd okna, w którym tworzysz i edytujesz wydarzenia.
event-dialog-tinted = Całe okno w kolorze kalendarza
quick-action-read = Przeczytane / nieprzeczytane
quick-actions-label = Szybkie działania

rules-loading = Wczytywanie z serwera…
rules-changed-elsewhere = W międzyczasie zmieniono to na innym urządzeniu lub w innym programie. Nic nie zostało nadpisane, a wpisane przez ciebie dane są nadal tutaj. Wczytaj wersję z serwera, aby ją zobaczyć. Zastąpi ona wpisane dane.
rules-load-current = Wczytaj wersję z serwera
vacation-title = Autoodpowiedź
vacation-description = Automatycznie odpowiada na przychodzące e-maile podczas Twojej nieobecności. Odpowiedź wysyła serwer, także gdy Kastell jest zamknięty.
vacation-unsupported = Twój serwer nie oferuje autoodpowiedzi przez JMAP.
vacation-enabled = Włącz autoodpowiedź
vacation-from = Pierwszy dzień
vacation-to = Ostatni dzień
vacation-date-placeholder = DD.MM.RRRR, puste = od razu lub bez końca
vacation-subject = Temat
vacation-body = Treść
vacation-error-date = Wpisz dni w formacie DD.MM.RRRR lub zostaw je puste.
vacation-error-order = Ostatni dzień musi być po pierwszym.
vacation-error-body = Wpisz treść odpowiedzi.
vacation-switched-off = Skrypt filtrów „{ $name }” jest teraz wyłączony, ponieważ nie może działać razem z automatyczną odpowiedzią. Kastell nie włączy go ponownie sam.
filters-title = Filtry
filters-description = Serwer porządkuje nową pocztę według tych reguł, zanim trafi ona do skrzynki odbiorczej.
filters-unsupported = Twój serwer nie oferuje filtrów (Sieve) przez JMAP.
filters-empty = Nie ma jeszcze filtrów.
filters-other-active = Aktywny jest teraz skrypt filtrów „{ $name }” innego programu. Zapisanie tutaj zastąpi go tymi filtrami.
filters-rule = Reguła { $number }
filters-if = Jeśli
filters-contains = zawiera
filters-field-from = Nadawca
filters-field-to = Odbiorca
filters-field-subject = Temat
filters-value = Szukany tekst
filters-value-placeholder = np. newsletter@
filters-remove = Usuń regułę
filters-no-move = Nie przenoś
filters-move-to = Przenieś do „{ $folder }”
filters-choose-folder = Wybierz folder
filters-mark-read = Oznacz jako przeczytane
filters-flag = Oznacz gwiazdką
filters-add = Dodaj regułę
filters-error-action = Każda reguła wymaga działania: przeniesienia, oznaczenia jako przeczytane lub oznaczenia gwiazdką.

notify-new = Nowa wiadomość
notify-many = { $count ->
    [one] { $count } nowa wiadomość
    [few] { $count } nowe wiadomości
   *[many] { $count } nowych wiadomości
}
notify-test-title = Kastell może pokazywać powiadomienia
notify-test-body = Tak wygląda powiadomienie o nowej poczcie.
notify-test-pressed = Przycisk „{ $action }” działa. W teście niczego nie zmienia.
notify-action-read = Przeczytane
notify-action-junk = Spam
notify-failed = Działanie „{ $action }” nie powiodło się.
notify-background-failed = Kastell nie może teraz powiadamiać o nowych wiadomościach
notify-actions-card = Przyciski w powiadomieniach
notify-actions-hint = { $count ->
    [one] Do wyboru { $count } działanie dostępne bezpośrednio w powiadomieniu o nowej wiadomości. Dotyczy tylko tej jednej wiadomości.
    [few] Do { $count } działań dostępnych bezpośrednio w powiadomieniu o nowej wiadomości. Dotyczą tylko tej jednej wiadomości.
   *[many] Do { $count } działań dostępnych bezpośrednio w powiadomieniu o nowej wiadomości. Dotyczą tylko tej jednej wiadomości.
}
notify-actions-not-here = Powiadomienia Twojego środowiska nie pokazują przycisków. Wybór zacznie działać, gdy będą to potrafiły.

language-title = Język
language-card = Język Kastell
language-hint = Działa od razu i dla wszystkich kont. Twoje wiadomości i nazwy Twoich własnych folderów pozostają bez zmian.
language-system = System ({ $name })
language-system-hint = Jak w systemie operacyjnym. Jeśli Kastell nie jest jeszcze dostępny w jego języku, pojawia się po angielsku.

window-settings-title = Okno i powiadomienia
close-title = Zamknąć Kastell?
close-text = W obszarze powiadomień Kastell działa dalej i powiadamia o nowej poczcie. Zakończ zamyka Kastell całkowicie.
close-remember = Zapamiętaj odpowiedź
close-remember-hint = Możesz to zmienić w każdej chwili w menu Ustawienia › Okno i powiadomienia.
close-tray = Zostaw w obszarze powiadomień
close-quit = Zakończ
close-ask = Pytaj za każdym razem
close-ask-hint = Przy zamykaniu okna Kastell pyta, co zrobić.
close-tray-hint = Kastell działa dalej w obszarze powiadomień i powiadamia o nowej poczcie.
close-quit-hint = Kastell kończy działanie całkowicie. Nie powiadamia o nowej poczcie.
close-card = Przy zamykaniu okna
close-card-hint = Co się dzieje, gdy zamykasz okno Kastell.
close-no-tray = To środowisko nie ma obszaru powiadomień: zamknięcie okna kończy Kastell.
notify-card = Powiadomienia
notify-card-hint = Kastell powiadamia o nowej poczcie w skrzynce odbiorczej, gdy jego okno nie jest na pierwszym planie. Jeśli test się nie pojawia, powiadomienia Kastell są wyłączone w systemie (w Windows: Ustawienia › System › Powiadomienia).
notify-test = Wyślij powiadomienie testowe

autostart-card = Przy uruchamianiu systemu
autostart-hint = Kastell może uruchamiać się sam, gdy tylko zalogujesz się do komputera.
autostart-switch = Uruchamiaj Kastell razem z systemem
autostart-options = Co pojawia się przy uruchamianiu systemu
autostart-window = Otwórz okno
autostart-window-hint = Widzisz swoją pocztę zaraz po zalogowaniu.
autostart-tray = Tylko w obszarze powiadomień
autostart-tray-hint = Kastell działa w tle i powiadamia o nowej poczcie. Okno otworzysz jego ikoną.
autostart-no-tray = To środowisko nie ma obszaru powiadomień: Kastell otwiera okno przy uruchamianiu systemu.
autostart-macos-hint = Jeśli Kastell mimo to się nie uruchamia, zezwól na to w Ustawieniach systemowych, w sekcji Ogólne › Rzeczy otwierane podczas logowania.
autostart-unknown = Nie udało się sprawdzić, czy Kastell uruchamia się razem z systemem: { $details }
autostart-failed = Nie udało się zmienić uruchamiania razem z systemem: { $details }
autostart-not-installed = Kastell działa teraz z miejsca, w którym komputer później go nie znajdzie. Przenieś go do folderu „Aplikacje”, otwórz go tam i spróbuj ponownie.

default-mail-title = Program domyślny
default-mail-card = Domyślny program pocztowy
default-mail-hint = Gdy klikniesz adres e-mail w przeglądarce lub innym programie, program domyślny otworzy nową wiadomość.
default-mail-set = Ustaw Kastell jako domyślny program pocztowy
default-mail-is-kastell = Kastell jest Twoim domyślnym programem pocztowym.
default-mail-is-other = Obecnie domyślnym programem pocztowym jest inny program.
default-mail-windows-hint = Windows nie pozwala żadnemu programowi zmienić tego samodzielnie. Kastell otworzy więc ustawienia Windows, w których wybierzesz Kastell dla „MAILTO”.
default-mail-choose = Wybierz Kastell dla „MAILTO” w ustawieniach Windows.
default-mail-done = Kastell jest teraz Twoim domyślnym programem pocztowym.
default-mail-unchanged = System nie przyjął zmiany. Możesz wybrać Kastell jako domyślny program pocztowy w ustawieniach systemu.
default-mail-not-installed = Kastell nie jest w pełni zainstalowany na tym komputerze, więc nie może zostać programem domyślnym. Zainstaluj go ze strony pobierania i spróbuj ponownie.
default-mail-failed = Nie udało się ustawić Kastell jako programu domyślnego: { $details }

sender-open-contact = Kliknij, aby otworzyć kontakt
sender-create-contact = Brak w Twoich kontaktach. Kliknij, aby dodać

cmd-palette = Polecenia
cmd-placeholder = Szukaj poleceń…
cmd-go = Przejdź do
cmd-create = Utwórz
cmd-new-message = Nowa wiadomość
cmd-toggle-flag = Dodaj lub usuń gwiazdkę
cmd-next = Następna konwersacja
cmd-previous = Poprzednia konwersacja
cmd-search = Szukaj w poczcie
cmd-refresh = Synchronizuj teraz
cmd-settings = Ustawienia
cmd-toggle-navigation = Rozwiń lub zwiń menu po lewej
cmd-calendar-prev = Kalendarz: poprzednia strona
cmd-calendar-next = Kalendarz: następna strona
cmd-calendar-today = Kalendarz: dzisiaj
cmd-calendar-day = Kalendarz: widok dnia
cmd-calendar-week = Kalendarz: widok tygodnia
cmd-calendar-month = Kalendarz: widok miesiąca
cmd-calendar-year = Kalendarz: widok roku
cmd-write = Pisanie
cmd-window = Okno i program
cmd-undo-delete = Cofnij ostatnie działanie (usunięcie, odłożenie, ustawienie)
cmd-junk = Zgłoś spam
cmd-submit = Wyślij lub zapisz
cmd-save-draft = Zapisz wersję roboczą
cmd-close = Zamknij to, co jest na wierzchu
cmd-quit = Zakończ Kastell

move-placeholder = Szukaj folderów…

leave-draft-title = Zachować wersję roboczą?
leave-draft-text = Ta wiadomość nie została jeszcze wysłana. Jako wersję roboczą możesz dokończyć ją później.
leave-form-title = Odrzucić zmiany?
leave-contact-text = Zmiany w kontakcie nie są jeszcze zapisane.
leave-event-text = Zmiany w wydarzeniu nie są jeszcze zapisane.
leave-settings-text = Zmiany w ustawieniach nie są jeszcze zapisane.
leave-go-on = Edytuj dalej
leave-keep = Zachowaj wersję roboczą

shortcuts-title = Skróty klawiszowe
shortcuts-access-keys = Przytrzymaj klawisz { $keys }, aby zobaczyć na przyciskach i wierszach klawisze, które je uruchamiają.
shortcuts-card = Klawisze poleceń
shortcuts-hint = Przypisz każdemu poleceniu klawisze, których zwykle używasz. W polach tekstowych klawisze takie jak Delete i Ctrl+Z zachowują swoje zwykłe znaczenie.
shortcuts-command = { $command }: { $keys }
shortcuts-command-none = { $command }: brak skrótu
shortcuts-add = Dodaj skrót dla „{ $command }”
shortcuts-remove = Usuń { $keys } z „{ $command }”
shortcuts-reset = Przywróć domyślny skrót dla „{ $command }”
shortcuts-press = Naciśnij wybrane klawisze. Esc anuluje.
shortcuts-refused = { $keys } nie może być skrótem, ponieważ te klawisze służą do pisania lub poruszania się. Użyj ich razem z Ctrl lub Alt.
shortcuts-taken = { $keys } należy już do „{ $command }”.
shortcuts-take = Użyj tutaj
shortcuts-reset-all = Przywróć wszystkie
shortcuts-reset-all-question = Przywrócić wszystkie domyślne skróty klawiszowe?
shortcuts-change = Zmień skróty

list-filter = Szybki filtr
list-filter-all = Wszystkie
list-filter-unread = Nieprzeczytane
list-filter-flagged = Oflagowane
list-empty-unread = Brak nieprzeczytanych wiadomości.
list-empty-flagged = Brak oflagowanych wiadomości.
list-pinned = Przypięte
# The date of a message: the last days by name.
list-yesterday = Wczoraj
list-mon = Pon.
list-tue = Wt.
list-wed = Śr.
list-thu = Czw.
list-fri = Pt.
list-sat = Sob.
list-sun = Niedz.
# Headings between the messages. Older months are called "November 2026".
list-group-future = W przyszłości
list-group-today = Dzisiaj
list-group-this-week = W tym tygodniu
list-group-last-week = W zeszłym tygodniu
list-group-this-month = W tym miesiącu
list-unread = Nieprzeczytane
resize-sidebar = Zmień szerokość paska bocznego
resize-list = Zmień szerokość listy
list-view = Widok
list-density = Gęstość
list-density-compact = Zwarta
list-density-medium = Średnia
list-density-informative = Szczegółowa
list-conversations = Konwersacje
list-grouped = Grupowane
list-single = Pojedynczo

about-title = O programie Kastell
about-card = Wersja i aktualizacje
about-hint = Kastell sam regularnie szuka aktualizacji. Tutaj możesz sprawdzić od razu.
about-version = Kastell { $version }
about-check = Szukaj aktualizacji
about-checking = Szukanie aktualizacji…
about-up-to-date = Kastell jest aktualny.
about-check-failed = Szukanie aktualizacji nie powiodło się: { $details }
about-no-updates = Ta wersja Kastell nie otrzymuje aktualizacji.
log-card = Dziennik błędów
log-hint = Kastell zapisuje, co się dzieje i co idzie nie tak. Hasła i tokeny nigdy tam nie trafiają. Przechowywane są pliki z ostatnich siedmiu dni. Raport o błędzie łączy raporty o awariach i koniec dziennika w jeden plik, który możesz dołączyć do zgłoszenia.
log-verbose = Szczegółowy dziennik (do szukania błędów)
log-open-folder = Otwórz folder dziennika
log-folder = Folder: { $path }
log-open-failed = Nie udało się otworzyć folderu dziennika: { $details }
log-export = Eksportuj raport o błędzie
log-exported = Zapisano raport o błędzie: { $name }
log-export-failed = Nie udało się zapisać raportu o błędzie: { $details }
crash-last-time = Ostatnio Kastell nieoczekiwanie zakończył działanie. Raport o błędzie możesz wyeksportować w menu Ustawienia › O programie Kastell.
toast-saved = Zapisano.
toast-code-copied = Skopiowano kod bezpieczeństwa.
toast-attachment-saved = Zapisano załącznik: { $name }

tray-open = Otwórz Kastell
tray-compose = Nowa wiadomość
tray-quit = Zakończ Kastell
tray-unread = Kastell – nieprzeczytane: { $count }

attachment-open = Otwórz
attachment-save = Zapisz jako…
attachment-risky = „{ $name }” to plik „.{ $type }”. Może uruchomić program i zaszkodzić komputerowi. Otwórz go tylko wtedy, gdy się go spodziewasz i ufasz nadawcy.
attachment-risky-open = Otwórz mimo to
attachment-risky-cancel = Nie otwieraj

selection-count = { $count ->
    [one] Zaznaczono { $count } konwersację
    [few] Zaznaczono { $count } konwersacje
   *[many] Zaznaczono { $count } konwersacji
}
selection-read = Oznacz jako przeczytane
selection-move = Przenieś do
selection-clear = Wyczyść zaznaczenie
selection-all = Zaznacz wszystko
selection-choose = Zaznacz
selection-actions = Działania na zaznaczeniu

list-menu = Działania na konwersacji
folder-menu = Działania na folderze
# Standard folders, whatever the server calls them.
folder-name-inbox = Odebrane
folder-name-drafts = Wersje robocze
folder-name-sent = Wysłane
folder-name-trash = Kosz
folder-name-junk = Spam
folder-name-archive = Archiwum
folder-name-important = Ważne
folder-name-all = Wszystkie wiadomości
folder-name-flagged = Oflagowane
folder-name-templates = Szablony
folder-new = Nowy folder
folder-new-sub = Nowy podfolder
folder-create = Utwórz
folder-name = Nazwa folderu
folder-name-missing = Wpisz nazwę.
folder-rename = Zmień nazwę
folder-rename-confirm = Zmień nazwę
folder-favorite-add = Dodaj do ulubionych
folder-favorite-remove = Usuń z ulubionych
folder-hide = Ukryj folder
folder-unhide = Pokaż folder ponownie
folder-move-up = Przenieś w górę
folder-move-down = Przenieś w dół
folder-move-into = Przenieś do folderu
folder-move-top = Najwyższy poziom
folder-move-failed = Folder nie został przeniesiony. { $details }
folder-rules-failed = Folder ma teraz nowe miejsce lub nazwę, ale nie udało się dostosować reguł filtrów. Wybierz w nich ten folder ponownie. { $details }
folder-mark-read = Oznacz wszystko jako przeczytane
folder-delete = Usuń folder
folder-delete-hint = Folder „{ $name }” zostanie usunięty. Jego wiadomości trafią do kosza.
dialog-cancel = Anuluj

## Encryption (OpenPGP)
crypto-title = Szyfrowanie
crypto-key-card = Twój klucz
crypto-key-intro = Twój klucz OpenPGP podpisuje Twoje wiadomości i otwiera zaszyfrowaną pocztę. Tajna część pozostaje na tym urządzeniu, chroniona hasłem w systemowym pęku kluczy.
crypto-no-key = To konto nie ma jeszcze klucza. Utwórz nowy lub zaimportuj kopię zapasową, na przykład z Thunderbirda lub GnuPG.
crypto-create-key = Utwórz klucz
crypto-import-key = Importuj kopię zapasową
crypto-import-passphrase = Hasło kopii zapasowej
crypto-export-public = Zapisz klucz publiczny
crypto-export-backup = Zapisz kopię zapasową
crypto-backup-passphrase = Hasło dla kopii zapasowej
crypto-remove-key = Usuń klucz
crypto-remove-confirm = Na pewno usunąć? Potem nie będzie można czytać zaszyfrowanych wiadomości.
crypto-key-created = Utworzono klucz.
crypto-key-imported = Zaimportowano klucz.
crypto-exported = Zapisano w { $path }.
crypto-removed = Usunięto.
crypto-choose-file = Wybierz plik klucza
crypto-certificates-card = Klucze publiczne
crypto-certificates-intro = Kastell szyfruje dla tych kluczy i sprawdza nimi podpisy.
crypto-no-certificates = Nie ma jeszcze kluczy publicznych innych osób.
crypto-import-certificates = Importuj klucze
crypto-certificates-imported = Zaimportowane klucze: { $count }
crypto-remove-certificate = Usuń klucz
crypto-opening = Odszyfrowywanie…
crypto-failed = Nie udało się otworzyć wiadomości: { $details }
crypto-encrypted = Zaszyfrowana
crypto-encrypted-signed = Zaszyfrowana i podpisana przez { $signer }
crypto-signed = Podpisana przez { $signer }
crypto-encrypted-unknown-signer = Zaszyfrowana. Podpisana nieznanym kluczem ({ $signer })
crypto-unknown-signer = Podpisana nieznanym kluczem ({ $signer })
crypto-unverified-signer = Podpisana przez { $signer }. Klucz przyszedł e-mailem i nie jest zweryfikowany
crypto-encrypted-unverified-signer = Zaszyfrowana. Podpisana przez { $signer }. Klucz przyszedł e-mailem i nie jest zweryfikowany
crypto-changed-key = Podpisana innym kluczem niż ten, który Kastell zna dla { $signer }. W razie wątpliwości zapytaj tę osobę. Jeśli nowy klucz jest prawdziwy, usuń stary w ustawieniach w sekcji „Szyfrowanie”.
crypto-encrypted-changed-key = Zaszyfrowana. Podpisana innym kluczem niż ten, który Kastell zna dla { $signer }. W razie wątpliwości zapytaj tę osobę. Jeśli nowy klucz jest prawdziwy, usuń stary w ustawieniach w sekcji „Szyfrowanie”.
crypto-revoked-key = Podpisana unieważnionym kluczem { $signer }. Wiadomość może pochodzić od kogoś innego.
crypto-encrypted-revoked-key = Zaszyfrowana. Podpisana unieważnionym kluczem { $signer }. Wiadomość może pochodzić od kogoś innego.
crypto-other-signer = Uwaga: podpisana przez { $signer }, a nie przez pokazanego nadawcę
crypto-encrypted-other-signer = Zaszyfrowana. Uwaga: podpisana przez { $signer }, a nie przez pokazanego nadawcę
crypto-untrusted-signer = Podpisana przez { $signer }, ale certyfikat nie jest zaufany (nieznany urząd, wygasł lub nie jest przeznaczony do poczty)
crypto-encrypted-untrusted-signer = Zaszyfrowana. Podpisana przez { $signer }, ale certyfikat nie jest zaufany
crypto-bad-signature = Podpis jest nieprawidłowy. Wiadomość mogła zostać zmieniona.
crypto-unsigned = Niepodpisana
compose-keys-unread = Kastell nie mógł odczytać kluczy tego konta, dlatego nie wysyła wiadomości. Spróbuj ponownie: { $details }
crypto-missing-keys = Brak klucza publicznego dla tych odbiorców: { $addresses }
compose-sign = Podpisz
compose-sign-hint = Podpisz swoim kluczem OpenPGP
compose-encrypt = Zaszyfruj
compose-encrypt-hint = Zaszyfruj za pomocą OpenPGP dla wszystkich odbiorców
compose-no-key = Najpierw utwórz klucz w sekcji Szyfrowanie w ustawieniach konta.
compose-find-keys = Znajdź klucze
compose-find-keys-hint = Pyta domeny odbiorców o ich klucze publiczne (Web Key Directory).
crypto-keys-not-found = Nie znaleziono klucza dla: { $addresses }. Zaimportuj klucz w ustawieniach.
crypto-source = Źródło: { $source }
crypto-source-own = własny klucz
crypto-source-import = zaimportowany
crypto-source-contact = z kontaktów
crypto-source-autocrypt = dołączony przez Autocrypt
crypto-source-wkd = Web Key Directory
crypto-source-message = z wiadomości

## Meeting invitations
invitation-title = Zaproszenie
invitation-when = Kiedy
invitation-where = Gdzie
invitation-organizer = Od
invitation-open = Jeszcze bez odpowiedzi.
invitation-accepted = Zaproszenie przyjęte.
invitation-tentative = Twoja odpowiedź: może.
invitation-declined = Zaproszenie odrzucone.
invitation-cancelled = Spotkanie zostało odwołane.
invitation-update = Odpowiedź dotycząca spotkania.
invitation-not-for-me = Zaproszenie nie jest dla tego konta.
invitation-accept = Przyjmij
invitation-maybe = Może
invitation-decline = Odrzuć
invitation-remove = Usuń z kalendarza

## S/MIME
smime-card = Certyfikat S/MIME
smime-intro = Certyfikatem S/MIME z urzędu certyfikacji podpisujesz i odszyfrowujesz wiadomości. Zaimportuj go jako plik .p12 lub .pfx. Klucz prywatny pozostaje na tym urządzeniu.
smime-none = To konto nie ma jeszcze skonfigurowanego certyfikatu S/MIME.
smime-password = Hasło pliku .p12
smime-import = Importuj plik .p12…
smime-imported = Zaimportowano certyfikat S/MIME.
smime-remove = Usuń certyfikat
smime-details = Wystawca: { $issuer }, ważny do { $expires }
smime-certificates-card = Certyfikaty S/MIME innych osób
smime-certificates-intro = Certyfikaty Twoich kontaktów przychodzą z ich podpisanymi wiadomościami. Możesz też importować certyfikaty. Zaimportowane urzędy certyfikacji (na przykład Twojej firmy) są odtąd zaufane.
smime-import-certificates = Importuj certyfikaty…
smime-trusted-ca = Zaufany urząd: { $name }
smime-issuer = Wystawca: { $issuer }
compose-smime = S/MIME
compose-smime-hint = Podpisz i zaszyfruj za pomocą S/MIME zamiast OpenPGP
storage-card = Miejsce na serwerze
storage-unlimited = Serwer nie ustala limitu dla tego konta.
storage-used = Zajęte: { $used }
storage-used-of = Zajęte: { $used } z { $limit } ({ $percent }%)
storage-nearly-full = Miejsce jest prawie pełne. Usuń stare wiadomości lub duże załączniki, w przeciwnym razie serwer wkrótce przestanie przyjmować nową pocztę.
storage-encryption-card = Szyfruj pocztę przechowywaną na serwerze
storage-intro = Serwer szyfruje każdą nową przychodzącą wiadomość Twoim kluczem publicznym, zanim ją zapisze. Kto zdobędzie dane serwera, nie będzie mógł ich odczytać. Kastell odszyfrowuje je Twoim kluczem tajnym, gdy je czytasz.
storage-caveats = Zanim to włączysz: zrób kopię zapasową klucza. Bez niego te wiadomości przepadną na zawsze. Wyszukiwanie na serwerze nie znajdzie już treści zaszyfrowanych wiadomości, a inne programy potrzebują Twojego klucza, aby je odczytać. Wersje robocze i kopia w folderze Wysłane poczty wysłanej przez Kastell pozostają niezaszyfrowane: serwer je pomija.
storage-needs-key = Najpierw utwórz lub zaimportuj powyżej klucz OpenPGP albo certyfikat S/MIME.
storage-enable-openpgp = Szyfruj moim kluczem OpenPGP
storage-enable-smime = Szyfruj moim certyfikatem S/MIME
storage-confirm-text = Czy masz kopię zapasową klucza? Bez niego nikt już nie odczyta tych wiadomości, nawet Kastell.
storage-confirm = Tak, szyfruj
storage-on = Włączone. Nowe wiadomości są szyfrowane za pomocą { $key }, odcisk { $fingerprint }.
storage-foreign-key = Kastell nie ma tego klucza. Odczyta zaszyfrowane wiadomości, gdy zaimportujesz tu klucz tajny.
storage-off-hint = Po wyłączeniu już zaszyfrowane wiadomości pozostają zaszyfrowane.
storage-disable = Wyłącz
storage-enabled = Od teraz serwer przechowuje nowe wiadomości w postaci zaszyfrowanej.
storage-disabled = Serwer znów przechowuje nowe wiadomości bez szyfrowania.
storage-mail-and-files = Liczy pocztę i pliki razem.
storage-sidebar = Zajęte { $percent }% miejsca
storage-toast = { $account }: miejsce jest zajęte w { $percent }%. Usuń stare wiadomości lub duże załączniki, w przeciwnym razie serwer wkrótce przestanie przyjmować nową pocztę.
storage-turned-off = Serwer znów przechowuje nowe wiadomości bez szyfrowania, choć Kastell je włączył. Robią tak niektóre aktualizacje serwera (na przykład Stalwart 1.0.2).
storage-turned-off-toast = { $account }: serwer znów przechowuje nowe wiadomości bez szyfrowania. Możesz włączyć je ponownie w menu Ustawienia konta → Szyfrowanie.
storage-restore = Włącz ponownie
storage-leave-off = Zostaw wyłączone
storage-suggest = Twój klucz jest gotowy. Czy serwer ma nim szyfrować także przechowywaną pocztę? Ustawisz to poniżej.
security-storage-on = Przechowywana poczta jest zaszyfrowana na serwerze.
security-storage-off = Przechowywana poczta nie jest zaszyfrowana na serwerze.
security-storage-turned-off = Serwer przestał szyfrować przechowywaną pocztę.
security-storage-open = Ustawienia szyfrowania
calendar-mine = Moje kalendarze
calendar-show-all = Wszystkie
calendar-show-all-hint = Pokaż wszystkie kalendarze
calendar-agenda = Plan dnia
calendar-agenda-of = Wydarzenia w dniu { $date }
calendar-agenda-empty = Nic nie zaplanowano na ten dzień.
calendar-agenda-open-day = Otwórz w widoku dnia
calendar-duration-minutes = { $count } min
calendar-duration-hours = { $count } godz.
calendar-editor-close = Zamknij

## Account security
security-title = Bezpieczeństwo
security-sign-in = Logowanie Kastell
security-sign-in-hint = Kastell loguje się do Twojego serwera tym hasłem. Jeśli logowanie dwuskładnikowe włączono gdzie indziej, wpisz tu hasło aplikacji.
security-sign-in-password = Kastell loguje się hasłem Twojego konta.
security-sign-in-app = Kastell loguje się własnym hasłem aplikacji.
security-replace-label = Nowe hasło lub hasło aplikacji
security-replace = Użyj
security-password-replaced = Kastell używa nowego hasła.
security-unsupported = Twój serwer tego nie oferuje. Kastell zarządza hasłami aplikacji i logowaniem dwuskładnikowym w Stalwart 1.0 lub nowszym.
security-two-factor = Logowanie dwuskładnikowe
security-two-factor-hint = Gdy logujesz się w przeglądarce, serwer prosi też o kod z aplikacji uwierzytelniającej. Programy pocztowe logują się wtedy hasłami aplikacji.
security-two-factor-off = Logowanie dwuskładnikowe jest wyłączone.
security-two-factor-on = Logowanie dwuskładnikowe jest włączone.
security-two-factor-setup = Skonfiguruj
security-two-factor-scan = Zeskanuj kod QR aplikacją uwierzytelniającą (na przykład Aegis, 2FAS lub Google Authenticator) i wpisz kod, który pokaże.
security-two-factor-qr = Kod QR dla aplikacji uwierzytelniającej
security-two-factor-manual = Lub wpisz klucz ręcznie:
security-two-factor-app-password = Potem serwer nie przyjmie już samego hasła, więc Kastell najpierw utworzy własne hasło aplikacji i zaloguje się nim.
security-current-password = Hasło konta
security-code = Kod z aplikacji
security-two-factor-enable = Włącz
security-two-factor-disable = Wyłącz
security-two-factor-enabled = Logowanie dwuskładnikowe jest włączone.
security-two-factor-disabled = Logowanie dwuskładnikowe jest wyłączone.
security-wrong-code = Kod się nie zgadza. Sprawdź godzinę w telefonie i spróbuj następnego kodu. ({ $details })
security-failed = Nie powiodło się: { $details }
security-app = Hasła aplikacji
security-app-hint = Dla programów, które nie obsługują logowania dwuskładnikowego, na przykład aplikacji pocztowych w telefonie. Każdy program dostaje własne hasło, które możesz osobno unieważnić.
security-app-none = Nie ma jeszcze haseł aplikacji.
security-app-created-at = utworzono { $date }
security-app-own = używane przez Kastell
security-app-delete = Unieważnij
security-app-description = Do czego służy to hasło aplikacji?
security-app-description-hint = na przykład „Telefon”
security-app-description-missing = Podaj, do czego służy hasło aplikacji.
security-app-create = Utwórz
security-app-created = Utworzono hasło aplikacji.
security-app-deleted = Unieważniono hasło aplikacji.
security-app-new = Hasło aplikacji dla „{ $name }”. Skopiuj je teraz, pokazujemy je tylko ten jeden raz.
security-app-copy = Kopiuj
security-app-copied = Skopiowano
security-app-done = Gotowe

shared-account-label = Udostępnia: { $owner }
shared-owner = Udostępnia
shared-account-hint = Ktoś inny udostępnia Ci te foldery. Kastell pokazuje je, dopóki trwa udostępnianie, a wiadomości pisane z nich wychodzą z Twojego własnego konta.
folder-share = Udostępnij…
folder-share-title = Udostępnij „{ $name }”
folder-share-hint = Inne konta na tym serwerze zobaczą wtedy folder w swoim programie pocztowym. Kto może edytować, może też dodawać, przenosić i usuwać wiadomości.
folder-share-none = Jeszcze nikomu nie udostępniono.
folder-share-read = Może czytać
folder-share-write = Może edytować
folder-share-add-read = Udostępnij do odczytu
folder-share-add-write = Udostępnij do edycji
folder-share-done = Gotowe
error-insecure = Kastell wysyła hasła tylko w postaci zaszyfrowanej. Z { $host } można połączyć się tylko bez szyfrowania (http); wpisz adres https serwera.
themes-title = Motywy
themes-hint = Kolory dla całego Kastell, jak motywy w edytorze kodu. Wybierz jeden motyw dla trybu jasnego i jeden dla ciemnego; o tym, który tryb obowiązuje, decyduje wygląd.
theme-dark-card = Tryb ciemny
theme-dark-hint = Kastell pokazuje ten motyw, gdy jest ciemny.
theme-light-card = Tryb jasny
theme-light-hint = Kastell pokazuje ten motyw, gdy jest jasny.
theme-built-in = Wbudowany
theme-own = Własny motyw
theme-customize = Dostosuj kopię
theme-edit = Edytuj
theme-export = Eksportuj
theme-remove = Usuń
theme-remove-confirm = Na pewno usunąć?
theme-copy-name = { $name } (własny)
theme-shows-when-dark = { $name } to teraz motyw trybu ciemnego. Pojawi się, gdy tylko Kastell będzie ciemny.
theme-shows-when-light = { $name } to teraz motyw trybu jasnego. Pojawi się, gdy tylko Kastell będzie jasny.
theme-files-card = Pliki motywów
theme-files-hint = Motywy to pliki JSON w formacie Zed i GPUI. Zaimportowane i dostosowane motywy są przechowywane jako osobne pliki w folderze motywów.
theme-import = Importuj motyw…
theme-open-folder = Otwórz folder motywów
theme-imported = Zaimportowano: { $names }
theme-exported = Zapisano motyw w { $path }
theme-reloaded = Ponownie wczytano motyw z pliku.
theme-open-failed = Nie udało się otworzyć: { $details }
theme-editor-title = Edytuj { $name }
theme-editor-hint = Każda zmiana jest widoczna i zapisywana od razu.
theme-editor-done = Gotowe
theme-editor-general = Ogólne
theme-name = Nazwa
theme-mode = Tryb
theme-group-base = Kolory podstawowe
theme-group-sidebar = Pasek boczny
theme-group-list = Lista wiadomości
theme-group-status = Komunikaty i flagi
theme-group-avatars = Kolory obrazów nadawców
theme-file-card = Plik JSON
theme-file-hint = Więcej kolorów, rozmiar tekstu i narożniki ustawisz bezpośrednio w pliku: { $path }
theme-file-hint-memory = Więcej kolorów, rozmiar tekstu i narożniki są w wyeksportowanym pliku.
theme-open-file = Otwórz plik
theme-reload = Wczytaj ponownie
theme-color-background = Tło
theme-color-foreground = Tekst
theme-color-muted-foreground = Przygaszony tekst
theme-color-border = Linie
theme-color-primary-background = Kolor główny
theme-color-primary-foreground = Tekst na kolorze głównym
theme-color-accent-background = Wyróżnienie
theme-color-accent-foreground = Tekst na wyróżnieniu
theme-color-selection-background = Zaznaczenie tekstu
theme-color-link = Linki
theme-color-sidebar-background = Tło
theme-color-sidebar-foreground = Tekst
theme-color-sidebar-accent-background = Wybrany folder
theme-color-sidebar-accent-foreground = Tekst wybranego folderu
theme-color-sidebar-border = Linia podziału
theme-color-title_bar-background = Pasek tytułu okna
theme-color-list-hover-background = Wiersz pod wskaźnikiem
theme-color-list-active-background = Wybrana wiadomość
theme-color-list-active-border = Pasek wybranej wiadomości
theme-color-warning-background = Flagi
theme-color-danger-background = Błędy i usuwanie
theme-color-success-background = Powodzenie
theme-color-info-background = Komunikaty
theme-color-chart-1 = Kolor nadawcy 1
theme-color-chart-2 = Kolor nadawcy 2
theme-color-chart-3 = Kolor nadawcy 3
theme-color-chart-4 = Kolor nadawcy 4
theme-color-chart-5 = Kolor nadawcy 5
theme-error-io = Nie udało się odczytać lub zapisać pliku: { $details }
theme-error-json = To nie jest prawidłowy plik motywu: { $details }
theme-error-empty = Plik nie zawiera motywu.
theme-error-no-name = Motyw musi mieć nazwę.
theme-error-color = W motywie { $theme } wartość { $key } = „{ $value }” nie jest kolorem.
theme-error-built-in = Wbudowane motywy pozostają bez zmian. Dostosuj kopię.
theme-error-unknown = Ten motyw już nie istnieje.

sync-now = Synchronizuj teraz
sync-running = Synchronizowanie…
sync-failed = Synchronizacja nie powiodła się: { $details }
sync-last = { $count ->
    [0] Ostatnia synchronizacja: przed chwilą
    [one] Ostatnia synchronizacja: { $count } minutę temu
    [few] Ostatnia synchronizacja: { $count } minuty temu
   *[many] Ostatnia synchronizacja: { $count } minut temu
}
mail-bar = Pasek działań

# WYSIWYG editor
rich-toolbar = Formatowanie
rich-bold = Pogrubienie
rich-italic = Kursywa
rich-underline = Podkreślenie
rich-strike = Przekreślenie
rich-heading = Nagłówek
rich-normal = Zwykły tekst
rich-heading-1 = Nagłówek 1
rich-heading-2 = Nagłówek 2
rich-heading-3 = Nagłówek 3
rich-bullets = Lista punktowana
rich-numbers = Lista numerowana
rich-quote = Cytat
rich-link = Link
rich-link-url = Adres linku
rich-link-apply = Zastosuj
rich-link-remove = Usuń link
rich-link-cancel = Anuluj
rich-clear = Wyczyść formatowanie
rich-plain-caldav = To konto przechowuje opisy wydarzeń tylko jako zwykły tekst (CalDAV).
rich-plain-sieve = To konto przechowuje autoodpowiedź tylko jako zwykły tekst (Sieve).

# Snoozing messages
action-snooze = Odłóż…
snooze-change = Zmień termin…
snooze-return-now = Przywróć teraz
snooze-title = Odłóż do…
snooze-change-title = Nowy termin
snooze-this-evening = Dziś wieczorem
snooze-tomorrow = Jutro
snooze-weekend = W weekend
snooze-next-week = W przyszłym tygodniu
snooze-date = Własna data
snooze-confirm = Odłóż
snooze-hint = Na serwerze wiadomość pozostaje w skrzynce odbiorczej, więc inne programy nadal ją pokazują. W Kastell wraca o wybranej porze, a jeśli Kastell wtedy nie działa, przy następnym uruchomieniu. Nowa odpowiedź przywraca ją wcześniej.
snooze-error-past = Ten termin już minął.
snooze-only-inbox = Odłożyć można tylko wiadomości ze skrzynki odbiorczej.
snooze-failed = Nie udało się zapisać odłożenia: { $details }
snooze-undo-failed = Nie udało się przywrócić wiadomości: { $details }
snooze-returned = Znów w skrzynce odbiorczej: { $subject }
snooze-returned-now = Znów w skrzynce odbiorczej.
sidebar-snoozed = Odłożone
snoozed-count = { $count ->
    [one] { $count } odłożona
    [few] { $count } odłożone
   *[many] { $count } odłożonych
}
snoozed-notice = Odłożono do: { $time }
snoozed-empty = Nic nie jest odłożone.
snoozed-hint = Wracają do skrzynki odbiorczej o podanej porze albo przy następnym uruchomieniu Kastell.
list-snoozed = Wraca: { $time }
list-returned = Odłożona do: { $time }
notify-returned = Wraca: { $sender }
notify-returned-many = { $count ->
    [one] Wróciła odłożona wiadomość
    [few] Wróciły { $count } odłożone wiadomości
   *[many] Wróciło { $count } odłożonych wiadomości
}
notify-returned-many-body = Są na górze skrzynki odbiorczej.

# Read receipts
receipt-question = { $name } prosi o potwierdzenie przeczytania.
receipt-elsewhere = Zostanie wysłane na adres { $addresses }.
receipt-waits = Wiadomość pozostanie nieprzeczytana, dopóki nie odpowiesz.
receipt-send = Wyślij
receipt-decline = Nie wysyłaj
receipt-sending = Wysyłanie potwierdzenia przeczytania …
receipt-sent = Potwierdzenie przeczytania wysłane.
receipt-failed = To się nie udało. Potwierdzenie przeczytania nadal czeka.
receipt-read-elsewhere = W międzyczasie wiadomość przeczytano w innym programie. Kastell nie wysłał potwierdzenia przeczytania.
receipt-subject = Przeczytano: { $subject }
receipt-text = Potwierdzenie przeczytania wiadomości „{ $subject }” z { $date }.
receipt-text-meaning = Oznacza, że wiadomość została wyświetlona, a nie że została przeczytana lub zrozumiana.
compose-receipt = Potwierdzenie przeczytania
compose-receipt-hint = Prosi odbiorców o potwierdzenie przeczytania. Sami decydują, czy je wyślą.
receipts-title = Potwierdzenia przeczytania
receipts-intro = Co się dzieje, gdy wiadomość na to konto prosi o potwierdzenie przeczytania.
receipts-send = Wysyłaj
receipts-send-hint = Kastell wysyła potwierdzenie, gdy tylko otworzysz wiadomość. Mimo to zapyta, jeśli miałoby trafić na inny adres niż adres nadawcy.
receipts-ask = Pytaj
receipts-ask-hint = Kastell pyta cię przy każdej takiej wiadomości.
receipts-never = Nie wysyłaj
receipts-never-hint = Kastell nigdy nie wysyła potwierdzeń przeczytania i nie pyta.
