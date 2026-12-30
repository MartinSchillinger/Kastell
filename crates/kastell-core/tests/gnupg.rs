//! Interoperability with GnuPG: messages and keys from Kastell must work in
//! GnuPG and the other way round. Skipped when `gpg` is not installed.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use kastell_core::crypto::SignatureStatus;
use kastell_core::crypto::openpgp::{self, Certificate, SecretKey};
use kastell_core::crypto::pgp_mime::{self, Content, Envelope, Mailbox, Protection};

fn gpg(home: &Path, args: &[&str], input: &[u8]) -> (bool, Vec<u8>, String) {
    let mut child = Command::new("gpg")
        .arg("--homedir")
        .arg(home)
        .args(["--batch", "--yes", "--pinentry-mode", "loopback", "--trust-model", "always"])
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("gpg starts");
    child.stdin.take().unwrap().write_all(input).unwrap();
    let output = child.wait_with_output().unwrap();
    (output.status.success(), output.stdout, String::from_utf8_lossy(&output.stderr).into_owned())
}

fn gpg_available() -> bool {
    // The gpg of Git for Windows is an MSYS program that does not understand
    // Windows paths; the formats are the same on every platform anyway.
    if cfg!(windows) {
        return false;
    }
    Command::new("gpg").arg("--version").output().is_ok_and(|output| output.status.success())
}

/// The armored OpenPGP message inside a PGP/MIME message.
fn payload(raw: &[u8]) -> String {
    let text = String::from_utf8_lossy(raw);
    let start = text.find("-----BEGIN PGP MESSAGE-----").unwrap();
    let end = text.find("-----END PGP MESSAGE-----").unwrap() + "-----END PGP MESSAGE-----".len();
    text[start..end].to_owned()
}

#[test]
fn gnupg_reads_what_kastell_writes() {
    if !gpg_available() {
        eprintln!("gpg not installed, skipping");
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let alice = SecretKey::generate("Alice", "alice@example.org", "pw-a").unwrap();
    let (ok, _, err) = gpg(home.path(), &["--passphrase", "pw-a", "--import"], alice.armored().unwrap().as_bytes());
    assert!(ok, "{err}");

    let envelope = Envelope {
        from: Some(Mailbox::new(Some("Alice"), "alice@example.org")),
        to: vec![Mailbox::new(None, "alice@example.org")],
        subject: "Interop".into(),
        message_id: "interop@example.org".into(),
        ..Envelope::default()
    };
    let content = Content { text: "Grüße an GnuPG".into(), ..Content::default() };
    let cert = alice.certificate();
    let raw = pgp_mime::build(
        &envelope,
        &content,
        Protection::Encrypt { recipients: &[&cert], signer: Some((&alice, "pw-a")) },
    )
    .unwrap();
    let (ok, plain, err) = gpg(home.path(), &["--passphrase", "pw-a", "--decrypt"], payload(&raw).as_bytes());
    assert!(ok, "{err}");
    assert!(err.contains("Good signature"), "{err}");
    let plain = String::from_utf8(plain).unwrap();
    assert!(plain.contains("protected-headers=\"v1\""), "{plain}");
    assert!(plain.contains("Subject: Interop"), "{plain}");

    // A detached signature as in multipart/signed.
    let signature = alice.sign_detached(b"signed text\r\n", "pw-a").unwrap();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("data"), b"signed text\r\n").unwrap();
    std::fs::write(dir.path().join("data.asc"), signature).unwrap();
    let (ok, _, err) = gpg(
        home.path(),
        &["--verify", dir.path().join("data.asc").to_str().unwrap(), dir.path().join("data").to_str().unwrap()],
        b"",
    );
    assert!(ok && err.contains("Good signature"), "{err}");
}

#[test]
fn kastell_reads_what_gnupg_writes() {
    exchanges_with_gnupg("ed25519", "cv25519");
}

/// Kastell creates Curve25519 keys; the others only come in by import.
#[test]
fn imported_rsa_keys_work() {
    exchanges_with_gnupg("rsa2048", "rsa2048");
}

#[test]
fn imported_nist_keys_work() {
    exchanges_with_gnupg("nistp256", "nistp256");
}

/// Exchanges mail with a GnuPG user whose key uses these algorithms.
fn exchanges_with_gnupg(sign: &str, encrypt: &str) {
    if !gpg_available() {
        eprintln!("gpg not installed, skipping");
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let (ok, _, err) = gpg(
        home.path(),
        &["--passphrase", "pw-g", "--quick-gen-key", "Gina <gina@example.org>", sign, "sign", "never"],
        b"",
    );
    assert!(ok, "{err}");
    let (_, list, _) = gpg(home.path(), &["--with-colons", "--list-keys", "gina@example.org"], b"");
    let fingerprint = String::from_utf8(list)
        .unwrap()
        .lines()
        .find(|line| line.starts_with("fpr:"))
        .and_then(|line| line.split(':').nth(9).map(str::to_owned))
        .unwrap();
    let (ok, _, err) =
        gpg(home.path(), &["--passphrase", "pw-g", "--quick-add-key", &fingerprint, encrypt, "encr", "never"], b"");
    assert!(ok, "{err}");

    // Gina's keys, exported from GnuPG, work in Kastell.
    let (_, public, _) = gpg(home.path(), &["--armor", "--export", "gina@example.org"], b"");
    let gina_cert = Certificate::parse(&public).unwrap();
    assert_eq!(gina_cert.fingerprint(), fingerprint);
    assert!(gina_cert.can_encrypt());
    assert_eq!(gina_cert.emails(), ["gina@example.org"]);
    let (_, secret, _) =
        gpg(home.path(), &["--passphrase", "pw-g", "--armor", "--export-secret-keys", "gina@example.org"], b"");
    let gina = SecretKey::parse(&secret).unwrap();
    assert!(gina.unlocks_with("pw-g"));

    // GnuPG encrypts and signs for Kastell's Alice.
    let alice = SecretKey::generate("Alice", "alice@example.org", "pw-a").unwrap();
    let (ok, _, err) = gpg(home.path(), &["--import"], alice.certificate().armored().unwrap().as_bytes());
    assert!(ok, "{err}");
    let (ok, message, err) = gpg(
        home.path(),
        &[
            "--passphrase",
            "pw-g",
            "--armor",
            "--local-user",
            "gina@example.org",
            "--recipient",
            "alice@example.org",
            "--sign",
            "--encrypt",
        ],
        b"Hallo Alice",
    );
    assert!(ok, "{err}");
    let read = openpgp::decrypt(&message, &[(&alice, "pw-a")], &[&gina_cert]).unwrap();
    assert_eq!(read.data, b"Hallo Alice");
    assert!(read.signature.signed_by("gina@example.org"), "{:?}", read.signature);

    // A detached signature from GnuPG (signing subkey or primary key).
    let (ok, signature, err) = gpg(home.path(), &["--passphrase", "pw-g", "--armor", "--detach-sign"], b"Content\r\n");
    assert!(ok, "{err}");
    assert!(openpgp::verify_detached(b"Content\r\n", &signature, &[&gina_cert]).signed_by("gina@example.org"));
    assert_eq!(openpgp::verify_detached(b"Changed\r\n", &signature, &[&gina_cert]), SignatureStatus::Bad);

    // And Kastell encrypts back to Gina.
    let reply = openpgp::encrypt(b"Hallo Gina", &[&gina_cert], Some((&alice, "pw-a"))).unwrap();
    let (ok, plain, err) = gpg(home.path(), &["--passphrase", "pw-g", "--decrypt"], reply.as_bytes());
    assert!(ok, "{err}");
    assert_eq!(plain, b"Hallo Gina");

    // Kastell reads and signs with Gina's imported key as well.
    let read = openpgp::decrypt(reply.as_bytes(), &[(&gina, "pw-g")], &[&alice.certificate()]).unwrap();
    assert_eq!(read.data, b"Hallo Gina");
    assert!(read.signature.signed_by("alice@example.org"), "{:?}", read.signature);
    let signature = gina.sign_detached(b"Content\r\n", "pw-g").unwrap();
    assert!(
        openpgp::verify_detached(b"Content\r\n", signature.as_bytes(), &[&gina_cert]).signed_by("gina@example.org")
    );
}
