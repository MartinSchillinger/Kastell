//! Interoperability with OpenSSL's S/MIME tool: messages from Kastell must
//! open in OpenSSL and the other way round. Skipped when `openssl` is not
//! installed.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use kastell_core::crypto::pgp_mime::{self, Content, Envelope, Keys, Mailbox, Protection};
use kastell_core::crypto::smime::{SmimeCertificate, SmimeIdentity};

fn testdata(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src/crypto/testdata").join(name)
}

fn openssl(args: &[&str], input: &[u8]) -> (bool, Vec<u8>, String) {
    let mut child = Command::new("openssl")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("openssl starts");
    child.stdin.take().unwrap().write_all(input).unwrap();
    let output = child.wait_with_output().unwrap();
    (output.status.success(), output.stdout, String::from_utf8_lossy(&output.stderr).into_owned())
}

fn openssl_available() -> bool {
    // Windows runners may only have an MSYS openssl that misreads Windows
    // paths; the formats are the same on every platform anyway.
    if cfg!(windows) {
        return false;
    }
    Command::new("openssl").arg("version").output().is_ok_and(|output| output.status.success())
}

fn path(name: &str) -> String {
    testdata(name).to_string_lossy().into_owned()
}

fn identity(name: &str) -> SmimeIdentity {
    let password = std::fs::read_to_string(testdata(&format!("{name}.pw"))).unwrap();
    SmimeIdentity::from_pkcs12(&std::fs::read(testdata(&format!("{name}.p12"))).unwrap(), password.trim()).unwrap()
}

fn ca() -> SmimeCertificate {
    SmimeCertificate::parse_all(&std::fs::read(testdata("ca.pem")).unwrap()).unwrap().remove(0)
}

#[test]
fn openssl_reads_what_kastell_writes() {
    if !openssl_available() {
        eprintln!("openssl not installed, skipping");
        return;
    }
    let (alice, bob) = (identity("alice"), identity("bob"));
    let envelope = Envelope {
        from: Some(Mailbox::new(Some("Alice"), "alice@example.org")),
        to: vec![Mailbox::new(None, "bob@example.org")],
        subject: "Interop".into(),
        message_id: "smime-interop@example.org".into(),
        ..Envelope::default()
    };
    let content = Content { text: "Hallo aus Kastell\n".into(), ..Content::default() };

    let raw = pgp_mime::build(&envelope, &content, Protection::SmimeSign { identity: &alice }).unwrap();
    let (ok, out, err) = openssl(&["smime", "-verify", "-CAfile", &path("ca.pem")], &raw);
    assert!(ok, "{err}");
    assert!(String::from_utf8_lossy(&out).contains("Hallo aus Kastell"));

    let recipients = [&bob.certificate];
    let raw = pgp_mime::build(
        &envelope,
        &content,
        Protection::SmimeEncrypt { recipients: &recipients, signer: Some(&alice) },
    )
    .unwrap();
    let (ok, signed, err) =
        openssl(&["smime", "-decrypt", "-recip", &path("bob.pem"), "-inkey", &path("bob-key.pem")], &raw);
    assert!(ok, "{err}");
    let (ok, out, err) = openssl(&["smime", "-verify", "-CAfile", &path("ca.pem")], &signed);
    assert!(ok, "{err}");
    assert!(String::from_utf8_lossy(&out).contains("Hallo aus Kastell"));
}

#[test]
fn kastell_reads_what_openssl_writes() {
    if !openssl_available() {
        eprintln!("openssl not installed, skipping");
        return;
    }
    let body = b"Content-Type: text/plain; charset=utf-8\r\n\r\nHallo aus OpenSSL\r\n";
    let sign = |extra: &[&str], input: &[u8]| {
        let mut args = vec!["smime", "-sign", "-signer", &path("alice.pem"), "-inkey", &path("alice-key.pem")]
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        args.extend(extra.iter().map(|s| (*s).to_owned()));
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let (ok, out, err) = openssl(&args, input);
        assert!(ok, "{err}");
        out
    };
    let bob = identity("bob");
    let ca = ca();
    let keys = Keys { smime: &[&bob], trusted: &[&ca], ..Keys::default() };

    // Clear-signed (multipart/signed).
    let signed = sign(&["-from", "alice@example.org", "-subject", "Signiert"], body);
    let opened = pgp_mime::open_with(&signed, &keys).unwrap().expect("an S/MIME message");
    assert!(opened.signature.signed_by("alice@example.org"), "{:?}", opened.signature);
    assert_eq!(opened.text.as_deref(), Some("Hallo aus OpenSSL\n"));

    // Opaque signature (signed-data with the content inside).
    let opaque = sign(&["-nodetach", "-subject", "Opak"], body);
    let opened = pgp_mime::open_with(&opaque, &keys).unwrap().expect("an S/MIME message");
    assert!(opened.signature.signed_by("alice@example.org"), "{:?}", opened.signature);
    assert_eq!(opened.text.as_deref(), Some("Hallo aus OpenSSL\n"));

    // Signed, then encrypted to Bob, as Thunderbird and Outlook send it.
    let inner = sign(&[], body);
    let (ok, encrypted, err) =
        openssl(&["smime", "-encrypt", "-aes256", "-subject", "Geheim", &path("bob.pem")], &inner);
    assert!(ok, "{err}");
    let opened = pgp_mime::open_with(&encrypted, &keys).unwrap().expect("an S/MIME message");
    assert!(opened.encrypted);
    assert!(opened.signature.signed_by("alice@example.org"), "{:?}", opened.signature);
    assert_eq!(opened.text.as_deref(), Some("Hallo aus OpenSSL\n"));
}
