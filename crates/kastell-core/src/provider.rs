//! Mail providers that want something done before a mail program may sign
//! in, such as allowing IMAP in the web mail or creating an app password.
//!
//! The provider is told by its server, not by the address: that also covers
//! own domains hosted there and servers typed in by hand. What each one
//! needs comes from its own help pages, which [`Provider::help_url`] names.

use crate::account::EmailAddress;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Provider {
    /// Needs an app password, which needs two-step verification.
    Google,
    /// iCloud: needs an app-specific password.
    Apple,
    /// Needs an app password.
    Yahoo,
    /// Needs an app password.
    Aol,
    /// Needs an app password; the cheapest plan has no IMAP.
    Fastmail,
    /// IMAP is off until allowed in the web mail, and goes off again when
    /// unused. With two-factor authentication it needs an app password.
    Gmx,
    /// The international GMX, with its own servers and help pages.
    GmxCom,
    /// Like [`Provider::Gmx`].
    WebDe,
    /// IMAP is off until allowed in the web mail.
    Freenet,
    /// T-Online: a separate password for mail programs.
    Telekom,
    /// A separate password for mail, also for Arcor.
    Vodafone,
    /// Needs an app password once two-factor authentication is on.
    MailboxOrg,
    /// Only Microsoft's own sign-in works, never IMAP with a password.
    Microsoft,
    /// Has no public IMAP server, only Proton Mail Bridge on the computer.
    Proton,
    /// Has no IMAP at all.
    Tuta,
}

impl Provider {
    pub const ALL: [Provider; 15] = [
        Provider::Google,
        Provider::Apple,
        Provider::Yahoo,
        Provider::Aol,
        Provider::Fastmail,
        Provider::Gmx,
        Provider::GmxCom,
        Provider::WebDe,
        Provider::Freenet,
        Provider::Telekom,
        Provider::Vodafone,
        Provider::MailboxOrg,
        Provider::Microsoft,
        Provider::Proton,
        Provider::Tuta,
    ];

    /// The provider that runs this IMAP server, if it needs something.
    pub fn of_imap_host(host: &str) -> Option<Self> {
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        let within = |domain: &str| host == domain || host.strip_suffix(domain).is_some_and(|rest| rest.ends_with('.'));
        let provider = match host.as_str() {
            "imap.gmail.com" | "imap.googlemail.com" => Self::Google,
            "imap.fastmail.com" => Self::Fastmail,
            "imap.mailbox.org" => Self::MailboxOrg,
            "imap.web.de" => Self::WebDe,
            "mx.freenet.de" => Self::Freenet,
            "outlook.office365.com" | "imap-mail.outlook.com" => Self::Microsoft,
            _ if within("mail.me.com") => Self::Apple,
            _ if within("mail.yahoo.com") => Self::Yahoo,
            _ if within("aol.com") => Self::Aol,
            _ if within("gmx.net") => Self::Gmx,
            _ if within("gmx.com") => Self::GmxCom,
            _ if within("t-online.de") => Self::Telekom,
            _ if within("vodafonemail.de") => Self::Vodafone,
            _ => return None,
        };
        Some(provider)
    }

    /// The provider of an address that has no server to sign in to from
    /// outside, so that looking for one is in vain.
    pub fn without_server(email: &EmailAddress) -> Option<Self> {
        match email.domain() {
            "proton.me" | "protonmail.com" | "protonmail.ch" | "pm.me" => Some(Self::Proton),
            "tuta.com" | "tutanota.com" | "tutanota.de" | "tutamail.com" | "tuta.io" | "keemail.me" => Some(Self::Tuta),
            _ => None,
        }
    }

    /// The provider's name, as it writes it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Google => "Google",
            Self::Apple => "Apple",
            Self::Yahoo => "Yahoo",
            Self::Aol => "AOL",
            Self::Fastmail => "Fastmail",
            Self::Gmx | Self::GmxCom => "GMX",
            Self::WebDe => "WEB.DE",
            Self::Freenet => "freenet",
            Self::Telekom => "Telekom",
            Self::Vodafone => "Vodafone",
            Self::MailboxOrg => "mailbox.org",
            Self::Microsoft => "Microsoft",
            Self::Proton => "Proton Mail",
            Self::Tuta => "Tuta",
        }
    }

    /// The provider's own page on what to do. Microsoft needs none: Kastell
    /// offers its sign-in.
    pub fn help_url(self) -> Option<&'static str> {
        Some(match self {
            Self::Google => "https://support.google.com/accounts/answer/185833",
            Self::Apple => "https://support.apple.com/102654",
            Self::Yahoo => "https://help.yahoo.com/kb/SLN15241.html",
            Self::Aol => "https://help.aol.com/articles/Create-and-manage-app-password",
            Self::Fastmail => "https://www.fastmail.com/help/articles/360058752854/",
            Self::Gmx => "https://hilfe.gmx.net/pop-imap/einschalten.html",
            Self::GmxCom => "https://support.gmx.com/pop-imap/toggle.html",
            Self::WebDe => "https://hilfe.web.de/email/einstellungen/pop3-imap-einschalten.html",
            Self::Freenet => "https://kundenservice.freenet.de/faq/e-mail-client-mail/pop3-imap-und-smtp-aktivieren/",
            Self::Telekom => "https://www.telekom.de/passwort-anlegen",
            Self::Vodafone => "https://www.vodafone.de/hilfe/email/einrichten.html",
            Self::MailboxOrg => {
                "https://kb.mailbox.org/en/private/security-and-privacy/access-security-for-mailbox-2fa-app-passwords-and-e-mail-passwords/"
            }
            Self::Proton => "https://proton.me/support/imap-smtp-and-pop3-setup",
            Self::Tuta => "https://tuta.com/blog/tuta-add-on-in-thunderbird",
            Self::Microsoft => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mail_settings;

    fn email(address: &str) -> EmailAddress {
        EmailAddress::parse(address).unwrap()
    }

    #[test]
    fn the_built_in_servers_tell_their_provider() {
        for (address, provider) in [
            ("ada@gmail.com", Some(Provider::Google)),
            ("ada@icloud.com", Some(Provider::Apple)),
            ("ada@yahoo.de", Some(Provider::Yahoo)),
            ("ada@gmx.de", Some(Provider::Gmx)),
            ("ada@web.de", Some(Provider::WebDe)),
            ("ada@freenet.de", Some(Provider::Freenet)),
            ("ada@t-online.de", Some(Provider::Telekom)),
            ("ada@magenta.de", Some(Provider::Telekom)),
            ("ada@arcor.de", Some(Provider::Vodafone)),
            ("ada@vodafonemail.de", Some(Provider::Vodafone)),
            ("ada@mailbox.org", Some(Provider::MailboxOrg)),
            ("ada@hotmail.de", Some(Provider::Microsoft)),
            // The normal password is enough.
            ("ada@posteo.de", None),
        ] {
            let settings = mail_settings::known_provider(&email(address)).expect(address);
            assert_eq!(Provider::of_imap_host(settings.host()), provider, "{address}");
        }
        // An own domain hosted by Google.
        let hosted = mail_settings::google_hosted(&email("ada@example.org"));
        assert_eq!(Provider::of_imap_host(hosted.host()), Some(Provider::Google));
    }

    #[test]
    fn only_the_providers_own_hosts_count() {
        assert_eq!(Provider::of_imap_host("IMAP.GMX.NET."), Some(Provider::Gmx));
        assert_eq!(Provider::of_imap_host("imap.gmx.com"), Some(Provider::GmxCom));
        assert_eq!(Provider::of_imap_host("imap.aol.com"), Some(Provider::Aol));
        assert_eq!(Provider::of_imap_host("imap.fastmail.com"), Some(Provider::Fastmail));
        assert_eq!(Provider::of_imap_host("imap.notgmx.net"), None);
        assert_eq!(Provider::of_imap_host("imap.gmx.net.example.org"), None);
        assert_eq!(Provider::of_imap_host("mail.example.org"), None);
        assert_eq!(Provider::of_imap_host(""), None);
    }

    #[test]
    fn providers_without_a_server_are_known_by_address() {
        assert_eq!(Provider::without_server(&email("ada@proton.me")), Some(Provider::Proton));
        assert_eq!(Provider::without_server(&email("ada@Tutanota.de")), Some(Provider::Tuta));
        assert_eq!(Provider::without_server(&email("ada@gmx.de")), None);
    }

    #[test]
    fn help_pages_are_encrypted_links() {
        for provider in Provider::ALL {
            match provider.help_url() {
                Some(link) => assert_eq!(url::Url::parse(link).unwrap().scheme(), "https", "{provider:?}"),
                None => assert_eq!(provider, Provider::Microsoft),
            }
        }
    }
}
