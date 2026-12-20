//! The source of a message, as the reader shows it on request: its header
//! fields, its HTML as the sender wrote it, and the raw message.

use mail_parser::{HeaderForm, MessageParser, PartKind};

/// How much of the raw message is shown, in bytes. Larger messages (big
/// attachments) are cut at a line break below this.
pub const MAX_RAW_SHOWN: usize = 2 * 1024 * 1024;

/// One header field: its name as written and its value, unfolded, with
/// encoded words decoded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeaderField {
    pub name: String,
    pub value: String,
}

/// A message taken apart for display.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MessageSource {
    /// Every header field of the message, in order.
    pub headers: Vec<HeaderField>,
    /// The HTML parts, decoded, as the sender wrote them (not sanitised).
    pub html: Option<String>,
    /// The raw message (RFC 5322), lossy UTF-8, at most [`MAX_RAW_SHOWN`].
    pub raw: String,
    /// Whether [`Self::raw`] was cut.
    pub truncated: bool,
    /// The size of the raw message in bytes.
    pub size: usize,
}

impl MessageSource {
    pub fn parse(raw: &[u8]) -> Self {
        let (shown, truncated) = if raw.len() > MAX_RAW_SHOWN {
            let cut = raw[..MAX_RAW_SHOWN].iter().rposition(|&b| b == b'\n').map_or(MAX_RAW_SHOWN, |i| i + 1);
            (&raw[..cut], true)
        } else {
            (raw, false)
        };
        let mut source = MessageSource {
            raw: String::from_utf8_lossy(shown).into_owned(),
            truncated,
            size: raw.len(),
            ..Default::default()
        };
        let Some(message) = MessageParser::new().parse(raw) else { return source };
        source.headers = message
            .headers()
            .iter()
            .map(|header| HeaderField { name: header.raw_name().to_owned(), value: header_text(header.raw_value()) })
            .collect();
        let html: Vec<String> = message
            .html_body()
            .filter(|part| matches!(part.kind(), PartKind::Html))
            .filter_map(|part| part.text().map(|text| text.into_owned()))
            .collect();
        source.html = (!html.is_empty()).then(|| html.join("\n"));
        source
    }

    /// The values of the header fields with this name (case ignored).
    pub fn header<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> + 'a {
        self.headers.iter().filter(move |h| h.name.eq_ignore_ascii_case(name)).map(|h| h.value.as_str())
    }
}

/// A raw header value as text: unfolded, encoded words decoded.
fn header_text(raw: &[u8]) -> String {
    let parsed = HeaderForm::Text.parse(raw);
    if let Some(text) = parsed.value().as_text() {
        return text.trim().to_owned();
    }
    unfold(&String::from_utf8_lossy(raw))
}

fn unfold(value: &str) -> String {
    value.split(['\r', '\n']).map(str::trim).filter(|line| !line.is_empty()).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    const MESSAGE: &str = "Received: from mx.example (mx.example [192.0.2.1])\r\n\
        \tby mail.kastell.test with ESMTPS;\r\n\
        \tSun, 20 Dec 2026 10:00:00 +0000\r\n\
        Authentication-Results: mail.kastell.test; dkim=pass; spf=pass\r\n\
        From: =?UTF-8?Q?J=C3=BCrgen?= <juergen@example.com>\r\n\
        To: martin@kastell.test\r\n\
        Subject: =?UTF-8?B?R3LDvMOfZQ==?=\r\n\
        Message-ID: <abc@example.com>\r\n\
        MIME-Version: 1.0\r\n\
        Content-Type: multipart/alternative; boundary=\"b\"\r\n\
        \r\n\
        --b\r\n\
        Content-Type: text/plain; charset=utf-8\r\n\
        \r\n\
        Hallo\r\n\
        --b\r\n\
        Content-Type: text/html; charset=utf-8\r\n\
        Content-Transfer-Encoding: quoted-printable\r\n\
        \r\n\
        <p style=3D\"color:red\">Hallo</p>\r\n\
        --b--\r\n";

    #[test]
    fn lists_every_header_field_decoded_and_unfolded() {
        let source = MessageSource::parse(MESSAGE.as_bytes());
        let names: Vec<&str> = source.headers.iter().map(|h| h.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "Received",
                "Authentication-Results",
                "From",
                "To",
                "Subject",
                "Message-ID",
                "MIME-Version",
                "Content-Type"
            ]
        );
        assert_eq!(
            source.header("received").next(),
            Some(
                "from mx.example (mx.example [192.0.2.1]) by mail.kastell.test with ESMTPS; Sun, 20 Dec 2026 10:00:00 +0000"
            )
        );
        assert_eq!(source.header("Subject").next(), Some("Grüße"));
        assert_eq!(source.header("From").next(), Some("Jürgen <juergen@example.com>"));
        assert_eq!(source.header("Authentication-Results").next(), Some("mail.kastell.test; dkim=pass; spf=pass"));
    }

    #[test]
    fn keeps_the_html_as_written_and_the_raw_message() {
        let source = MessageSource::parse(MESSAGE.as_bytes());
        assert_eq!(source.html.as_deref().map(str::trim), Some("<p style=\"color:red\">Hallo</p>"));
        assert_eq!(source.raw, MESSAGE);
        assert!(!source.truncated);
        assert_eq!(source.size, MESSAGE.len());
    }

    #[test]
    fn a_text_message_has_no_html() {
        let source = MessageSource::parse(b"From: a@example.com\r\nSubject: Hi\r\n\r\nJust text\r\n");
        assert_eq!(source.html, None);
        assert_eq!(source.header("subject").next(), Some("Hi"));
    }

    #[test]
    fn cuts_huge_messages_at_a_line_break() {
        let mut raw = b"Subject: Big\r\n\r\n".to_vec();
        while raw.len() <= MAX_RAW_SHOWN + 100 {
            raw.extend_from_slice(b"QUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFB\r\n");
        }
        let source = MessageSource::parse(&raw);
        assert!(source.truncated);
        assert!(source.raw.len() <= MAX_RAW_SHOWN);
        assert!(source.raw.ends_with("\r\n"));
        assert_eq!(source.size, raw.len());
    }
}
