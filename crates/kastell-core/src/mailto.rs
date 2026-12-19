//! `mailto:` links (RFC 6068), for Kastell as the system's mail program.

use percent_encoding::percent_decode_str;

use crate::model::Address;

/// What a `mailto:` link asks to write.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MailtoLink {
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub bcc: Vec<Address>,
    pub subject: String,
    pub body: String,
}

fn decode(text: &str) -> String {
    percent_decode_str(text).decode_utf8_lossy().into_owned()
}

/// "a@b.example, Ada <ada@example.org>" as addresses. Parts without an @
/// are dropped.
fn addresses(text: &str) -> Vec<Address> {
    text.split(',')
        .map(str::trim)
        .filter(|part| part.contains('@'))
        .map(|part| match (part.rfind('<'), part.ends_with('>')) {
            (Some(open), true) => {
                let name = part[..open].trim().trim_matches('"').trim();
                Address {
                    name: (!name.is_empty()).then(|| name.to_owned()),
                    email: part[open + 1..part.len() - 1].trim().to_owned(),
                }
            }
            _ => Address { name: None, email: part.to_owned() },
        })
        .collect()
}

impl MailtoLink {
    /// Reads a `mailto:` URL. Anything else is `None`.
    pub fn parse(url: &str) -> Option<Self> {
        let url = url.trim();
        let rest = url.get(..7).filter(|scheme| scheme.eq_ignore_ascii_case("mailto:")).map(|_| &url[7..])?;
        let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
        let mut link = MailtoLink { to: addresses(&decode(path)), ..Self::default() };
        for pair in query.split('&').filter(|p| !p.is_empty()) {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            // RFC 6068 keeps "+" as it is; only percent-encoding is decoded.
            let value = decode(value);
            match decode(key).to_ascii_lowercase().as_str() {
                "to" => link.to.extend(addresses(&value)),
                "cc" => link.cc.extend(addresses(&value)),
                "bcc" => link.bcc.extend(addresses(&value)),
                "subject" => link.subject = value,
                "body" => link.body = value.replace("\r\n", "\n"),
                _ => {}
            }
        }
        Some(link)
    }

    /// The first `mailto:` link among command-line arguments.
    pub fn from_args<I: IntoIterator<Item = String>>(args: I) -> Option<Self> {
        args.into_iter().find_map(|arg| Self::parse(&arg))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn address(email: &str) -> Address {
        Address { name: None, email: email.into() }
    }

    #[test]
    fn reads_recipients_subject_and_body() {
        let link = MailtoLink::parse(
            "mailto:ada@example.org,bob@example.org?cc=carol@example.org&Subject=Hallo%20Welt&body=Zeile%201%0D%0AZeile+2&x=y",
        )
        .unwrap();
        assert_eq!(link.to, vec![address("ada@example.org"), address("bob@example.org")]);
        assert_eq!(link.cc, vec![address("carol@example.org")]);
        assert_eq!(link.subject, "Hallo Welt");
        assert_eq!(link.body, "Zeile 1\nZeile+2");
    }

    #[test]
    fn decodes_names_and_umlauts() {
        let link =
            MailtoLink::parse("MAILTO:%22Ada%20L%C3%B6we%22%20%3Cada@example.org%3E?bcc=me@example.org").unwrap();
        assert_eq!(link.to, vec![Address { name: Some("Ada Löwe".into()), email: "ada@example.org".into() }]);
        assert_eq!(link.bcc, vec![address("me@example.org")]);
    }

    #[test]
    fn empty_links_and_other_schemes() {
        assert_eq!(MailtoLink::parse("mailto:"), Some(MailtoLink::default()));
        assert_eq!(MailtoLink::parse("mailto:?to=ada@example.org").unwrap().to, vec![address("ada@example.org")]);
        assert_eq!(MailtoLink::parse("https://example.org"), None);
        assert_eq!(MailtoLink::parse("mail"), None);
        let args = ["kastell".to_owned(), "--flag".to_owned(), "mailto:ada@example.org".to_owned()];
        assert_eq!(MailtoLink::from_args(args).unwrap().to, vec![address("ada@example.org")]);
    }
}
