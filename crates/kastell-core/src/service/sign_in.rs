//! Keeping OAuth sign-ins fresh.
//!
//! Mail, calendars and contacts share one sign-in, and the app and
//! `kastell-mcp` share the keychain it is in. Many servers replace the
//! refresh token every time it is used and take a second use of the old one
//! for a theft, so a sign-in is renewed by one caller at a time, in this
//! program and across programs, and the others use what it got.

use std::collections::HashMap;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, UNIX_EPOCH};

use super::*;

/// How long to wait for another program that renews the same sign-in.
/// Longer than one renewal normally takes; whoever waited this long goes on alone.
const OTHER_PROGRAM_WAIT: Duration = Duration::from_secs(70);

/// How often to look whether the other program is done.
const OTHER_PROGRAM_POLL: Duration = Duration::from_millis(50);

/// How long another program may take to store what it got. Only matters for
/// Kastell before 0.11.5, which renews without telling anyone.
const STORED_LATER: Duration = Duration::from_secs(2);

/// Which sign-in: whose, and for what.
type Key = (AccountId, SecretKind);

/// An access token and when it runs out.
pub(crate) type AccessToken = (String, Option<SystemTime>);

/// Renews OAuth sign-ins, each by one caller at a time.
pub(crate) struct SignIns {
    http: HttpClient,
    secrets: Arc<dyn SecretStore>,
    /// Where the lock files are that other programs see. `None` for a
    /// database in memory, which no other program uses.
    locks: Option<PathBuf>,
    slots: Mutex<HashMap<Key, Arc<tokio::sync::Mutex<Slot>>>>,
}

/// What is known about a sign-in besides what the keychain holds.
#[derive(Default)]
struct Slot {
    unsaved: Option<Unsaved>,
}

/// Renewed tokens the keychain did not take. The server no longer accepts
/// the ones it still holds, so these are kept until saving works.
struct Unsaved {
    /// What the keychain held when they were renewed.
    instead_of: Tokens,
    tokens: Tokens,
}

impl SignIns {
    /// `database` is the file whose accounts these sign-ins belong to.
    pub(crate) fn new(http: HttpClient, secrets: Arc<dyn SecretStore>, database: Option<&Path>) -> Self {
        let locks = database.and_then(Path::parent).map(|dir| dir.join("sign-in-locks"));
        Self { http, secrets, locks, slots: Mutex::default() }
    }

    /// How an account signs in to its server now and, for OAuth, until when
    /// that works.
    pub(crate) async fn credentials(self: &Arc<Self>, account: &Account) -> Result<(Credentials, Option<SystemTime>)> {
        let owner = account.sign_in_account();
        match &account.auth {
            AuthMethod::Password { username } => {
                let password = self.secrets.get(owner, SecretKind::Password)?.ok_or(Error::Unauthorized)?;
                Ok((Credentials::Basic { username: username.clone(), password }, None))
            }
            AuthMethod::OAuth { .. } => {
                let (token, expires) = self.token(owner, &account.auth, SecretKind::OAuthTokens).await?;
                Ok((Credentials::Bearer(token), expires))
            }
        }
    }

    /// A bearer token from the keychain entry `kind`, renewed and stored
    /// again shortly before it expires.
    pub(crate) async fn token(
        self: &Arc<Self>,
        owner: AccountId,
        auth: &AuthMethod,
        kind: SecretKind,
    ) -> Result<AccessToken> {
        if !matches!(auth, AuthMethod::OAuth { .. }) {
            return Err(Error::Unauthorized);
        }
        let key = (owner, kind);
        let slot = self.slots.lock().expect("sign-in slots").entry(key).or_default().clone();
        let mut slot = slot.lock_owned().await;
        // An error shows up again below, unless another program was just
        // writing: it stores long tokens in several parts.
        if slot.unsaved.is_none()
            && let Ok(Some(tokens)) = self.stored(key)
            && !tokens.needs_refresh(SystemTime::now())
        {
            return Ok(access_token(tokens));
        }
        // On its own task, so that a caller who gives up does not lose a
        // refresh token the server has already replaced.
        let (this, auth) = (self.clone(), auth.clone());
        let renewal = tokio::spawn(async move { this.renew(key, &auth, &mut slot).await });
        renewal.await.map_err(|error| Error::OAuth(format!("renewing the sign-in failed: {error}")))?
    }

    /// Forgets what belongs to a removed account.
    pub(crate) fn forget(&self, owner: AccountId) {
        for kind in [SecretKind::OAuthTokens, SecretKind::DavOAuthTokens] {
            self.slots.lock().expect("sign-in slots").remove(&(owner, kind));
            if let Some(path) = self.lock_path((owner, kind)) {
                // An empty file; it does no harm if it stays.
                std::fs::remove_file(path).ok();
            }
        }
    }

    async fn renew(&self, key: Key, auth: &AuthMethod, slot: &mut Slot) -> Result<AccessToken> {
        let _turn = self.wait_for_other_programs(key).await;
        // Another program may have renewed it in the meantime.
        let stored = self.stored(key)?.ok_or(Error::Unauthorized)?;
        let mut tokens = match slot.unsaved.take() {
            Some(unsaved) if unsaved.instead_of == stored => self.save(key, slot, stored, unsaved.tokens)?,
            _ => stored,
        };
        if !tokens.needs_refresh(SystemTime::now()) {
            return Ok(access_token(tokens));
        }
        let renewed = match self.ask_server(auth, &tokens).await {
            Err(Error::Unauthorized) => {
                // Someone else may have used the refresh token first: the
                // keychain has theirs now, or soon.
                let Some(newer) = self.stored_by_others(key, &tokens).await? else { return Err(Error::Unauthorized) };
                if !newer.needs_refresh(SystemTime::now()) {
                    return Ok(access_token(newer));
                }
                tokens = newer;
                self.ask_server(auth, &tokens).await?
            }
            other => other?,
        };
        Ok(access_token(self.save(key, slot, tokens, renewed)?))
    }

    /// Stores renewed tokens, unless the user signed in again or removed the
    /// account while the server answered. Returns the tokens to use.
    fn save(&self, key: Key, slot: &mut Slot, instead_of: Tokens, tokens: Tokens) -> Result<Tokens> {
        let saved = match self.stored(key) {
            Ok(Some(stored)) if stored == instead_of => serde_json::to_string(&tokens)
                .map_err(Error::from)
                .and_then(|text| self.secrets.set(key.0, key.1, &text)),
            Ok(Some(newer)) => return Ok(newer),
            Ok(None) => return Err(Error::Unauthorized),
            Err(error) => Err(error),
        };
        match saved {
            Ok(()) => Ok(tokens),
            Err(error) => {
                slot.unsaved = Some(Unsaved { instead_of, tokens });
                Err(error)
            }
        }
    }

    async fn ask_server(&self, auth: &AuthMethod, tokens: &Tokens) -> Result<Tokens> {
        let AuthMethod::OAuth { client_id, token_endpoint, client_secret, .. } = auth else {
            return Err(Error::Unauthorized);
        };
        let refresh_token = tokens.refresh_token.as_deref().ok_or(Error::Unauthorized)?;
        match oauth::refresh(&self.http, token_endpoint, client_id, client_secret.as_deref(), refresh_token).await {
            // A refresh token that was used, revoked or ran out.
            Err(Error::OAuth(message)) if message.starts_with("invalid_grant") => Err(Error::Unauthorized),
            other => other,
        }
    }

    fn stored(&self, key: Key) -> Result<Option<Tokens>> {
        let Some(stored) = self.secrets.get(key.0, key.1)? else { return Ok(None) };
        Ok(Some(serde_json::from_str(&stored)?))
    }

    /// The tokens in the keychain once they are others than `refused`.
    async fn stored_by_others(&self, key: Key, refused: &Tokens) -> Result<Option<Tokens>> {
        let started = Instant::now();
        loop {
            let stored = self.stored(key)?;
            if stored.as_ref().is_none_or(|stored| stored.refresh_token != refused.refresh_token) {
                return Ok(stored);
            }
            if started.elapsed() >= STORED_LATER {
                return Ok(None);
            }
            tokio::time::sleep(OTHER_PROGRAM_POLL).await;
        }
    }

    fn lock_path(&self, (owner, kind): Key) -> Option<PathBuf> {
        Some(self.locks.as_ref()?.join(format!("{owner}-{}", kind.key())))
    }

    /// Waits until no other program renews this sign-in; none starts while
    /// the returned file is open. `None` where that does not work: then
    /// [`Self::stored_by_others`] has to do.
    async fn wait_for_other_programs(&self, key: Key) -> Option<File> {
        let path = self.lock_path(key)?;
        let open = || {
            path.parent().map_or(Ok(()), std::fs::create_dir_all)?;
            File::options().create(true).write(true).truncate(false).open(&path)
        };
        let started = Instant::now();
        let file = match open() {
            Ok(file) => file,
            Err(error) => {
                tracing::warn!(%error, "no lock file for renewing a sign-in");
                return None;
            }
        };
        loop {
            match file.try_lock() {
                Ok(()) => return Some(file),
                Err(std::fs::TryLockError::WouldBlock) if started.elapsed() < OTHER_PROGRAM_WAIT => {
                    tokio::time::sleep(OTHER_PROGRAM_POLL).await;
                }
                Err(error) => {
                    tracing::warn!(%error, "could not lock the renewal of a sign-in");
                    return None;
                }
            }
        }
    }
}

fn access_token(tokens: Tokens) -> AccessToken {
    let expires = tokens.expires_at.map(|secs| UNIX_EPOCH + Duration::from_secs(secs));
    (tokens.access_token, expires)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use serde_json::json;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

    use super::*;
    use crate::secrets::MemoryStore;

    /// A server that replaces the refresh token with every use and, as
    /// RFC 9700 recommends, ends the sign-in when an old one comes back.
    struct Rotating {
        generation: AtomicUsize,
        ended: AtomicBool,
        delay: Duration,
    }

    struct Answers(Arc<Rotating>);

    impl Respond for Answers {
        fn respond(&self, request: &Request) -> ResponseTemplate {
            let server = &self.0;
            let generation = server.generation.load(Ordering::SeqCst);
            let current = format!("refresh_token=rt-{generation}&");
            if server.ended.load(Ordering::SeqCst) || !String::from_utf8_lossy(&request.body).contains(&current) {
                server.ended.store(true, Ordering::SeqCst);
                return refused();
            }
            server.generation.store(generation + 1, Ordering::SeqCst);
            renewed(generation + 1).set_delay(server.delay)
        }
    }

    fn renewed(generation: usize) -> ResponseTemplate {
        ResponseTemplate::new(200).set_body_json(json!({
            "access_token": format!("at-{generation}"), "refresh_token": format!("rt-{generation}"), "expires_in": 3600
        }))
    }

    fn refused() -> ResponseTemplate {
        ResponseTemplate::new(400).set_body_json(json!({"error": "invalid_grant"}))
    }

    async fn token_server(answers: impl Respond + 'static) -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("POST")).and(path("/token")).respond_with(answers).mount(&server).await;
        server
    }

    async fn rotating() -> (MockServer, Arc<Rotating>) {
        let state = Arc::new(Rotating {
            generation: AtomicUsize::new(1),
            ended: AtomicBool::new(false),
            delay: Duration::from_millis(200),
        });
        (token_server(Answers(state.clone())).await, state)
    }

    fn account_at(server: &MockServer) -> Account {
        let base = Url::parse(&server.uri()).unwrap();
        Account::jmap(
            EmailAddress::parse("martin@example.org").unwrap(),
            base.join("/session").unwrap(),
            AuthMethod::OAuth {
                client_id: "kastell".into(),
                token_endpoint: base.join("/token").unwrap(),
                revocation_endpoint: None,
                client_secret: None,
            },
        )
    }

    fn tokens(generation: usize, expires_at: u64) -> Tokens {
        Tokens {
            access_token: format!("at-{generation}"),
            refresh_token: Some(format!("rt-{generation}")),
            expires_at: Some(expires_at),
        }
    }

    const EXPIRED: u64 = 1;
    const FAR_AHEAD: u64 = 99_999_999_999;

    fn put(secrets: &dyn SecretStore, account: &Account, tokens: &Tokens) {
        secrets.set(account.id, SecretKind::OAuthTokens, &serde_json::to_string(tokens).unwrap()).unwrap();
    }

    fn stored(secrets: &dyn SecretStore, account: &Account) -> Option<Tokens> {
        let text = secrets.get(account.id, SecretKind::OAuthTokens).unwrap()?;
        Some(serde_json::from_str(&text).unwrap())
    }

    fn sign_ins(secrets: Arc<dyn SecretStore>) -> Arc<SignIns> {
        Arc::new(SignIns::new(reqwest::Client::new().into(), secrets, None))
    }

    async fn token(sign_ins: &Arc<SignIns>, account: &Account) -> Result<String> {
        match sign_ins.credentials(account).await?.0 {
            Credentials::Bearer(token) => Ok(token),
            Credentials::Basic { .. } => panic!("an OAuth account"),
        }
    }

    #[tokio::test]
    async fn mail_calendar_and_contacts_share_one_renewal() {
        let (server, state) = rotating().await;
        let account = account_at(&server);
        let secrets = Arc::new(MemoryStore::default());
        put(&*secrets, &account, &tokens(1, EXPIRED));
        let sign_ins = sign_ins(secrets.clone());
        let (mail, calendar, contacts) =
            tokio::join!(token(&sign_ins, &account), token(&sign_ins, &account), token(&sign_ins, &account));
        assert_eq!([mail.unwrap(), calendar.unwrap(), contacts.unwrap()], ["at-2", "at-2", "at-2"]);
        assert_eq!(state.generation.load(Ordering::SeqCst), 2, "renewed once");
        assert_eq!(stored(&*secrets, &account).unwrap().refresh_token.as_deref(), Some("rt-2"));
    }

    #[tokio::test]
    async fn the_app_and_the_mcp_server_share_one_renewal() {
        let (server, state) = rotating().await;
        let account = account_at(&server);
        let secrets = Arc::new(MemoryStore::default());
        put(&*secrets, &account, &tokens(1, EXPIRED));
        let dir = tempfile::tempdir().unwrap();
        let program = || {
            let store = Store::open(&dir.path().join("kastell.db")).unwrap();
            Kastell::new(reqwest::Client::new(), store, secrets.clone())
        };
        let (app, mcp) = (program(), program());
        app.store().save_account(&account).unwrap();
        let (one, two) = tokio::join!(token(&app.sign_ins, &account), token(&mcp.sign_ins, &account));
        assert_eq!([one.unwrap(), two.unwrap()], ["at-2", "at-2"]);
        assert_eq!(state.generation.load(Ordering::SeqCst), 2, "renewed once");

        app.remove_account(account.id).unwrap();
        assert_eq!(std::fs::read_dir(dir.path().join("sign-in-locks")).unwrap().count(), 0, "no files stay behind");
    }

    #[tokio::test]
    async fn an_older_program_that_was_quicker_does_not_end_the_sign_in() {
        // It stores its tokens a moment after the server refused ours.
        let secrets = Arc::new(MemoryStore::default());
        let server = token_server(move |_: &Request| refused()).await;
        let account = account_at(&server);
        put(&*secrets, &account, &tokens(1, EXPIRED));
        let sign_ins = sign_ins(secrets.clone());
        let other = async {
            tokio::time::sleep(Duration::from_millis(500)).await;
            put(&*secrets, &account, &tokens(2, FAR_AHEAD));
        };
        let (got, ()) = tokio::join!(token(&sign_ins, &account), other);
        assert_eq!(got.unwrap(), "at-2");
    }

    #[tokio::test]
    async fn a_revoked_sign_in_asks_to_sign_in_again() {
        let server = token_server(|_: &Request| refused()).await;
        let account = account_at(&server);
        let secrets = Arc::new(MemoryStore::default());
        put(&*secrets, &account, &tokens(1, EXPIRED));
        assert!(matches!(token(&sign_ins(secrets), &account).await, Err(Error::Unauthorized)));
    }

    #[tokio::test]
    async fn an_unreachable_server_does_not_end_the_sign_in() {
        let server = token_server(|_: &Request| ResponseTemplate::new(503)).await;
        let account = account_at(&server);
        let secrets = Arc::new(MemoryStore::default());
        put(&*secrets, &account, &tokens(1, EXPIRED));
        assert!(matches!(token(&sign_ins(secrets.clone()), &account).await, Err(Error::OAuth(_))));
        assert_eq!(stored(&*secrets, &account), Some(tokens(1, EXPIRED)));
    }

    #[tokio::test]
    async fn a_caller_that_gives_up_does_not_lose_the_new_tokens() {
        let (server, _) = rotating().await;
        let account = account_at(&server);
        let secrets = Arc::new(MemoryStore::default());
        put(&*secrets, &account, &tokens(1, EXPIRED));
        let sign_ins = sign_ins(secrets.clone());
        let given_up = tokio::time::timeout(Duration::from_millis(100), token(&sign_ins, &account)).await;
        assert!(given_up.is_err());
        assert_eq!(token(&sign_ins, &account).await.unwrap(), "at-2");
    }

    #[tokio::test]
    async fn signing_in_again_or_removing_the_account_wins_over_a_renewal() {
        for signed_in_again in [true, false] {
            let (server, _) = rotating().await;
            let account = account_at(&server);
            let secrets = Arc::new(MemoryStore::default());
            put(&*secrets, &account, &tokens(1, EXPIRED));
            let sign_ins = sign_ins(secrets.clone());
            let meanwhile = async {
                tokio::time::sleep(Duration::from_millis(100)).await;
                match signed_in_again {
                    true => put(&*secrets, &account, &tokens(9, FAR_AHEAD)),
                    false => {
                        secrets.delete_all(account.id).unwrap();
                        sign_ins.forget(account.id);
                    }
                }
            };
            let (got, ()) = tokio::join!(token(&sign_ins, &account), meanwhile);
            if signed_in_again {
                assert_eq!(got.unwrap(), "at-9");
                assert_eq!(stored(&*secrets, &account), Some(tokens(9, FAR_AHEAD)));
            } else {
                assert!(matches!(got, Err(Error::Unauthorized)));
                assert_eq!(stored(&*secrets, &account), None, "nothing is written back");
            }
        }
    }

    /// A keychain that can be read but, while `locked`, not written.
    #[derive(Default)]
    struct Stubborn {
        inner: MemoryStore,
        locked: AtomicBool,
    }

    impl SecretStore for Stubborn {
        fn get(&self, account: AccountId, kind: SecretKind) -> Result<Option<String>> {
            self.inner.get(account, kind)
        }
        fn set(&self, account: AccountId, kind: SecretKind, secret: &str) -> Result<()> {
            if self.locked.load(Ordering::SeqCst) {
                return Err(Error::Secrets("locked".into()));
            }
            self.inner.set(account, kind, secret)
        }
        fn delete(&self, account: AccountId, kind: SecretKind) -> Result<()> {
            self.inner.delete(account, kind)
        }
    }

    #[tokio::test]
    async fn tokens_the_keychain_refused_are_saved_later() {
        let (server, state) = rotating().await;
        let account = account_at(&server);
        let secrets = Arc::new(Stubborn::default());
        put(&*secrets, &account, &tokens(1, EXPIRED));
        secrets.locked.store(true, Ordering::SeqCst);
        let sign_ins = sign_ins(secrets.clone());
        assert!(matches!(token(&sign_ins, &account).await, Err(Error::Secrets(_))), "the user hears about it");
        secrets.locked.store(false, Ordering::SeqCst);
        assert_eq!(token(&sign_ins, &account).await.unwrap(), "at-2");
        assert_eq!(state.generation.load(Ordering::SeqCst), 2, "the server was not asked again");
        assert_eq!(stored(&*secrets, &account).unwrap().refresh_token.as_deref(), Some("rt-2"));
    }

    #[tokio::test]
    async fn shared_folders_use_the_sign_in_of_the_account() {
        let secrets = Arc::new(MemoryStore::default());
        let account = Account::jmap(
            EmailAddress::parse("martin@example.org").unwrap(),
            Url::parse("https://example.org/session").unwrap(),
            AuthMethod::Password { username: "martin".into() },
        );
        let mut shared = Account::new(account.email.clone(), account.server.clone(), account.auth.clone());
        shared.shared =
            Some(crate::account::SharedMail { parent: account.id, account_id: "b".into(), owner: "Bea".into() });
        let sign_ins = sign_ins(secrets.clone());
        assert!(matches!(sign_ins.credentials(&shared).await, Err(Error::Unauthorized)), "no password yet");
        secrets.set(account.id, SecretKind::Password, "geheim").unwrap();
        for account in [&account, &shared] {
            let (credentials, expires) = sign_ins.credentials(account).await.unwrap();
            let Credentials::Basic { username, password } = credentials else { panic!("a password account") };
            assert_eq!((username.as_str(), password.as_str(), expires), ("martin", "geheim", None));
        }
    }
}
