//! Finds the one-time code a message was sent for ("Your verification code
//! is 123456") and makes it a link that copies it.
//!
//! Order numbers, amounts, dates and vouchers look much like codes, so a
//! number alone is never enough: the text around it has to speak of a code.
//! A missed code only costs the user the usual selecting and copying, while
//! a wrong one copies something they did not want, so doubtful cases are
//! left alone.

use std::ops::Range;

use super::layout::{self, BLOCK, Element, Node};

/// The links [`mark`] adds. No message can bring its own, as the sanitiser
/// only keeps links that [`safe_link`](super::safe_link) accepts.
const COPY_LINK: &str = "kastell-copy:";

/// Names of one-time codes, in lower case and with spaces for hyphens, in
/// the languages Kastell itself speaks. Some services leave out accents.
const CODE_NAMES: &[&str] = &[
    // German
    "sicherheitscode",
    "sicherheits code",
    "bestätigungscode",
    "bestätigungs code",
    "verifizierungscode",
    "verifizierungs code",
    "verifikationscode",
    "prüfcode",
    "anmeldecode",
    "anmelde code",
    "logincode",
    "einmalcode",
    "einmal code",
    "einmalpasswort",
    "einmal passwort",
    "einmalkennwort",
    "einmalpin",
    "zugangscode",
    "zugriffscode",
    "freischaltcode",
    "aktivierungscode",
    "authentifizierungscode",
    "authentisierungscode",
    "freigabecode",
    "faktor code",
    // English
    "security code",
    "verification code",
    "confirmation code",
    "one time code",
    "one time password",
    "one time passcode",
    "one time pin",
    "single use code",
    "sign in code",
    "signin code",
    "login code",
    "log in code",
    "access code",
    "activation code",
    "authentication code",
    "authorization code",
    "factor code",
    "2fa code",
    "passcode",
    // Spanish
    "código de verificación",
    "código de seguridad",
    "código de confirmación",
    "código de acceso",
    "código de inicio de sesión",
    "código de autenticación",
    "código de activación",
    "código de autorización",
    "código de un solo uso",
    "código único",
    "codigo de verificacion",
    "codigo de seguridad",
    "codigo de confirmacion",
    "codigo de acceso",
    "contraseña de un solo uso",
    "clave de un solo uso",
    // French
    "code de vérification",
    "code de sécurité",
    "code de confirmation",
    "code de connexion",
    "code de validation",
    "code d'accès",
    "code d’accès",
    "code d'activation",
    "code d’activation",
    "code d'authentification",
    "code d’authentification",
    "code à usage unique",
    "code unique",
    "code temporaire",
    "code de verification",
    "code de securite",
    "mot de passe à usage unique",
    "mot de passe unique",
    // Italian
    "codice di verifica",
    "codice di sicurezza",
    "codice di conferma",
    "codice di accesso",
    "codice d'accesso",
    "codice d’accesso",
    "codice di autenticazione",
    "codice di attivazione",
    "codice di autorizzazione",
    "codice monouso",
    "codice temporaneo",
    "codice otp",
    "password monouso",
    "pin monouso",
    // Polish
    "kod weryfikacyjny",
    "kodu weryfikacyjnego",
    "kod bezpieczeństwa",
    "kodu bezpieczeństwa",
    "kod potwierdzający",
    "kod potwierdzenia",
    "kod dostępu",
    "kod logowania",
    "kod do logowania",
    "kod jednorazowy",
    "jednorazowy kod",
    "kodu jednorazowego",
    "kod autoryzacyjny",
    "kod uwierzytelniający",
    "kod aktywacyjny",
    "hasło jednorazowe",
    "jednorazowe hasło",
    // Portuguese
    "código de verificação",
    "código de segurança",
    "código de confirmação",
    "código de acesso",
    "código de login",
    "código de autenticação",
    "código de ativação",
    "código de autorização",
    "código de uso único",
    "codigo de verificacao",
    "codigo de seguranca",
    "codigo de confirmacao",
    "codigo de acesso",
    "senha de uso único",
    "senha única",
];

/// Short names, which only count as whole words.
const CODE_WORDS: &[&str] = &["otp", "tan", "mtan"];

/// Just "code", which may mean anything.
const ANY_CODE: &[&str] = &["code", "código", "codigo", "codice", "kod", "kodu", "kodem"];

/// Lines with one of these speak of another kind of code or number.
const OTHER_CODES: &[&str] = &[
    "gutschein",
    "rabatt",
    "voucher",
    "discount",
    "promo",
    "coupon",
    "aktionscode",
    "geschenk",
    "gift",
    "postal",
    "zip code",
    "country code",
    "error code",
    "fehlercode",
    "qr code",
    "tracking",
    "sendung",
    "booking",
    "buchung",
    "referral",
    "checkout",
    // Spanish and Portuguese
    "descuento",
    "desconto",
    "cupón",
    "cupom",
    "regalo",
    "vale presente",
    "cartão presente",
    "código de error",
    "código de erro",
    "código de barras",
    "código de cliente",
    "código do cliente",
    "código fiscal",
    "seguimiento",
    "rastreo",
    "rastreamento",
    "rastreio",
    "reserva",
    // French
    "réduction",
    "remise",
    "cadeau",
    "code d'erreur",
    "code d’erreur",
    "code erreur",
    "code barres",
    "code client",
    "suivi",
    "réservation",
    // Italian
    "sconto",
    "buono",
    "omaggio",
    "codice errore",
    "codice di errore",
    "codice a barre",
    "codice cliente",
    "codice fiscale",
    "tracciamento",
    "spedizione",
    "prenotazione",
    "codice qr",
    // Polish
    "rabat",
    "zniżk",
    "kupon",
    "podarunk",
    "kod błędu",
    "kod kreskowy",
    "kod klienta",
    "kod qr",
    "pocztow",
    "przesyłk",
    "rezerwac",
];

/// Words right before a number that is no code.
const OTHER_NUMBERS: &[&str] = &[
    "nr",
    "no",
    "nummer",
    "number",
    "id",
    "order",
    "bestellung",
    "ticket",
    "invoice",
    "rechnung",
    "konto",
    "account",
    "case",
    "vorgang",
    "ref",
    "reference",
    "referenz",
    "plz",
    "tel",
    "telefon",
    "phone",
    "call",
    "fax",
    "ending",
    "in",
    "auf",
    "endet",
    "seit",
    "since",
    "ab",
    "from",
    "número",
    "numéro",
    "numero",
    "numer",
    "núm",
    "n",
    "nº",
    "pedido",
    "commande",
    "ordine",
    "zamówienie",
    "zamówienia",
    "factura",
    "facture",
    "fattura",
    "fatura",
    "faktura",
    "cuenta",
    "compte",
    "conto",
    "conta",
    "konta",
    "caso",
    "dossier",
    "pratica",
    "teléfono",
    "téléphone",
    "telefono",
    "telefone",
    "referencia",
    "référence",
    "riferimento",
    "referência",
    "en",
    "em",
    "w",
    "dans",
    "desde",
    "depuis",
    "dal",
    "od",
    "r",
];

/// Words right after a number that measures something.
const UNITS: &[&str] = &[
    "minuten", "min", "minutes", "sekunden", "sek", "seconds", "sec", "stunden", "hours", "tage", "tagen", "days",
    "eur", "euro", "usd", "chf", "dollar", "punkte", "points", "uhr", "km", "mb", "gb", "%", "€", "$", "minutos",
    "segundos", "horas", "días", "dias", "euros", "puntos", "pontos", "reais", "secondes", "heures", "jours", "minuti",
    "secondi", "ore", "giorni", "punti", "minut", "minuty", "sekund", "sekundy", "godzin", "godziny", "dni", "zł",
    "pln", "brl", "punktów",
];

/// Words that lead straight to a code: "your code is …".
const LEADS: &[&str] = &[
    "ist",
    "lautet",
    "is",
    "code",
    "ein",
    "enter",
    "use",
    "es",
    "est",
    "è",
    "é",
    "jest",
    "código",
    "codigo",
    "codice",
    "kod",
    "usa",
    "utilisez",
    "saisissez",
    "introduce",
    "ingresa",
    "inserisci",
    "digite",
    "insira",
    "wpisz",
    "podaj",
];

/// Words that lead from a code to its name: "123456 is your code".
const FOLLOWS: &[&str] = &["is", "ist", "as", "als", "es", "est", "è", "é", "jest", "como", "comme", "come", "jako"];

/// How far, in bytes, a code may be from its name on the same line.
const NEAR: usize = 80;
/// How many lines above a code standing alone may name it.
const LINES_ABOVE: usize = 3;

/// The code a [`mark`]ed link copies when it is clicked.
pub fn copied_code(link: &str) -> Option<&str> {
    link.strip_prefix(COPY_LINK)
}

/// A one-time code in a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkedCode {
    /// The code as it should be pasted, without spaces.
    pub code: String,
    /// The message with every mention of the code as a link that
    /// [`copied_code`] understands.
    pub html: String,
}

/// Looks for a one-time code in sanitised HTML. `icon` is HTML that follows
/// the code inside its link, to show that it can be copied.
pub fn mark(html: &str, subject: &str, icon: &str) -> Option<MarkedCode> {
    // Most messages have no code: tell those apart without reading them as
    // HTML, since this runs whenever a message is drawn.
    if !mentions_code(subject) && !mentions_code(html) {
        return None;
    }
    let mut nodes = layout::parse(html);
    let mut reader = LineReader::default();
    reader.read(&nodes, false, false);
    let lines = reader.finish();
    let code = find(&lines, subject)?;
    let mut ranges: Vec<(usize, Range<usize>, bool)> = Vec::new();
    for line in &lines {
        for candidate in candidates(&line.text).into_iter().filter(|c| c.code == code) {
            ranges.extend(line.pieces_of(&candidate.range));
        }
    }
    let mut next = 0;
    link_ranges(&mut nodes, &ranges, &mut next, &format!("{COPY_LINK}{code}"), icon);
    let mut out = String::with_capacity(html.len());
    layout::write_nodes(&nodes, &mut out);
    Some(MarkedCode { code, html: out })
}

fn mentions_code(text: &str) -> bool {
    // Parts without accents, which may be written as entities.
    const HINTS: &[&str] = &[
        "code",
        "tan",
        "otp",
        "passwor",
        "kennwort",
        "einmalpin",
        "time pin",
        "time-pin",
        "codi",
        "digo",
        "kod",
        "solo uso",
        "mot de passe",
        "monouso",
        "jednorazow",
        "senha",
    ];
    let bytes = text.as_bytes();
    HINTS.iter().any(|hint| bytes.windows(hint.len()).any(|window| window.eq_ignore_ascii_case(hint.as_bytes())))
}

/// One line of the message as the reader shows it.
#[derive(Debug, Default)]
struct Line {
    text: String,
    pieces: Vec<Piece>,
}

/// The part of a line that comes from one text node.
#[derive(Debug)]
struct Piece {
    /// Which text node, counted from the start of the message.
    node: usize,
    /// Where it stands in the line.
    range: Range<usize>,
    /// Where the piece starts in its text node.
    offset: usize,
    /// Already part of a link of the message.
    linked: bool,
}

impl Line {
    /// Where a part of the line stands in the text nodes: node, range, and
    /// whether it is the last piece.
    fn pieces_of(&self, wanted: &Range<usize>) -> Vec<(usize, Range<usize>, bool)> {
        let mut found: Vec<_> = self
            .pieces
            .iter()
            .filter(|piece| piece.range.start < wanted.end && wanted.start < piece.range.end)
            .map(|piece| {
                let start = wanted.start.max(piece.range.start) - piece.range.start + piece.offset;
                let end = wanted.end.min(piece.range.end) - piece.range.start + piece.offset;
                (piece, (piece.node, start..end, false))
            })
            .collect();
        if found.iter().any(|(piece, _)| piece.linked) {
            return Vec::new();
        }
        if let Some((_, last)) = found.last_mut() {
            last.2 = true;
        }
        found.into_iter().map(|(_, place)| place).collect()
    }
}

/// Splits a message into the lines a person sees.
#[derive(Default)]
struct LineReader {
    lines: Vec<Line>,
    line: Line,
    nodes: usize,
}

impl LineReader {
    fn read(&mut self, nodes: &[Node], linked: bool, preformatted: bool) {
        for node in nodes {
            match node {
                Node::Text(text) => {
                    self.text(text, linked, preformatted);
                    self.nodes += 1;
                }
                Node::Element(element) => {
                    let block = element.is(BLOCK) || element.is(&["br", "tr"]);
                    if block {
                        self.end_line();
                    } else if element.is(&["td", "th"]) {
                        self.line.text.push(' ');
                    }
                    self.read(&element.children, linked || element.name == "a", preformatted || element.name == "pre");
                    if block {
                        self.end_line();
                    }
                }
            }
        }
    }

    fn text(&mut self, text: &str, linked: bool, preformatted: bool) {
        let mut offset = 0;
        for part in text.split_inclusive('\n') {
            let start = self.line.text.len();
            // Outside of `pre`, a line break in the source is only a space.
            self.line.text.push_str(&part.replace(['\n', '\r', '\t'], " "));
            self.line.pieces.push(Piece { node: self.nodes, range: start..start + part.len(), offset, linked });
            offset += part.len();
            if preformatted && part.ends_with('\n') {
                self.end_line();
            }
        }
    }

    fn end_line(&mut self) {
        let line = std::mem::take(&mut self.line);
        if !line.text.trim().is_empty() {
            self.lines.push(line);
        }
    }

    fn finish(mut self) -> Vec<Line> {
        self.end_line();
        self.lines
    }
}

/// Something in a line that has the form of a code.
#[derive(Debug)]
struct Candidate {
    code: String,
    range: Range<usize>,
    /// Nothing else stands on the line.
    alone: bool,
    /// Only digits, and enough of them that it is no year or house number.
    long_number: bool,
}

/// The words of a line without the punctuation around them.
fn words(text: &str) -> Vec<Range<usize>> {
    let mut words = Vec::new();
    let mut start = None;
    for (i, c) in text.char_indices().chain([(text.len(), ' ')]) {
        // "Code:123456" is two words, "14:30" is one.
        let ends = c.is_whitespace()
            || c == ':'
                && text[..i].chars().next_back().is_some_and(char::is_alphabetic)
                && !text[i..].starts_with("://");
        match start {
            None if !ends => start = Some(i),
            Some(from) if ends => {
                words.push(from..i);
                start = None;
            }
            _ => {}
        }
    }
    words
        .into_iter()
        .filter_map(|word| {
            let text = &text[word.clone()];
            let left = text.trim_start_matches(|c: char| "([{\"'„“”«»‚‘’*:>→-–".contains(c));
            let inner = left.trim_end_matches(|c: char| ".,;:!?)]}\"'„“”«»‚‘’*<-–".contains(c));
            let from = word.start + text.len() - left.len();
            (!inner.is_empty()).then(|| from..from + inner.len())
        })
        .collect()
}

fn is_number(word: &str, digits: std::ops::RangeInclusive<usize>) -> bool {
    digits.contains(&word.len()) && word.bytes().all(|b| b.is_ascii_digit())
}

/// Letters and digits as services mix them: "K7X9Q2", "T3X-9QZ".
fn is_mixed(word: &str) -> bool {
    let characters = word.bytes().filter(|b| *b != b'-').count();
    (5..=10).contains(&characters)
        && word.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'-')
        && word.bytes().any(|b| b.is_ascii_uppercase())
        && word.bytes().any(|b| b.is_ascii_digit())
}

/// Two groups of digits with a hyphen: "123-456".
fn is_hyphenated(word: &str) -> bool {
    word.split_once('-').is_some_and(|(a, b)| a.len() == b.len() && is_number(a, 3..=4) && is_number(b, 3..=4))
}

fn candidates(text: &str) -> Vec<Candidate> {
    let words = words(text);
    let word = |i: usize| words.get(i).map(|range| &text[range.clone()]);
    let digits = |i: usize| word(i).is_some_and(|w| w.bytes().all(|b| b.is_ascii_digit()));
    let mut found = Vec::new();
    let mut i = 0;
    while i < words.len() {
        // Digits in groups, such as "123 456" or "1 2 3 4 5 6". Longer runs
        // of groups are phone, card or account numbers.
        let run = (i..words.len()).take_while(|j| digits(*j)).count();
        let used = run.max(1);
        let length = |j: usize| words[j].len();
        let is_code = match run {
            0 => word(i).is_some_and(|w| is_mixed(w) || is_hyphenated(w)),
            1 => is_number(&text[words[i].clone()], 4..=8),
            2 => length(i) == length(i + 1) && (3..=4).contains(&length(i)),
            4..=8 => (i..i + run).all(|j| length(j) == 1),
            _ => false,
        };
        let after_plus = text[..words[i].start].ends_with(['+', '#', '€', '$']);
        if is_code && !after_plus {
            let range = words[i].start..words[i + used - 1].end;
            let code: String = text[range.clone()].chars().filter(|c| !c.is_whitespace()).collect();
            let amount = word(i + used).is_some_and(|w| UNITS.contains(&w.to_lowercase().as_str()));
            if !amount {
                found.push(Candidate {
                    long_number: run > 0 && code.len() >= 5 || is_hyphenated(&code),
                    alone: used == words.len(),
                    code,
                    range,
                });
            }
        }
        i += used;
    }
    found
}

/// A line's text for looking up words: in lower case, with every hyphen as a
/// space. Every character keeps its length, so that positions stay the same.
fn comparable(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '-' => ' ',
            c => c.to_lowercase().next().filter(|l| l.len_utf8() == c.len_utf8()).unwrap_or(c),
        })
        .collect()
}

/// Where a line names a one-time code, or, if `any`, just a code.
fn names(line: &str, any: bool) -> Vec<Range<usize>> {
    if OTHER_CODES.iter().any(|other| line.contains(other)) {
        return Vec::new();
    }
    let mut found: Vec<Range<usize>> =
        CODE_NAMES.iter().flat_map(|name| line.match_indices(name).map(|(at, name)| at..at + name.len())).collect();
    let whole = CODE_WORDS.iter().chain(ANY_CODE.iter().filter(|_| any));
    found.extend(whole.flat_map(|name| {
        line.match_indices(name).map(|(at, name)| at..at + name.len()).filter(|range| {
            let letter = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
            !letter(line[..range.start].chars().next_back()) && !letter(line[range.end..].chars().next())
        })
    }));
    found
}

fn last_word(text: &str) -> &str {
    text.split_whitespace().next_back().unwrap_or("").trim_matches(|c: char| !c.is_alphanumeric())
}

/// Whether a line itself says that the candidate on it is a code.
fn named_on_line(line: &str, candidate: &Candidate) -> bool {
    let before = &line[..candidate.range.start];
    let after = &line[candidate.range.end..];
    if OTHER_NUMBERS.contains(&last_word(before)) {
        return false;
    }
    // "Your code is 1234", "code: AB12CD"
    let lead = before.trim_end_matches([' ', '\u{a0}', '\u{202f}', '"', '„', '“', '«', '\'', '*', '(']);
    let leads = lead.ends_with(':')
        || LEADS.contains(&last_word(before))
        // Polish for "is", but English "sent to 1234" names no code.
        || last_word(before) == "to" && before.contains("kod")
        || CODE_NAMES.iter().any(|name| lead.ends_with(name));
    let first = after.split_whitespace().next().unwrap_or("");
    let follows = FOLLOWS.contains(&first) || first == "to" && after.contains("kod");
    let near_before = |name: &Range<usize>| name.end <= before.len() && before.len() - name.end <= NEAR;
    let near_after =
        |name: &Range<usize>| name.start >= candidate.range.end && name.start - candidate.range.end <= NEAR;
    let strong = names(line, false);
    let any = names(line, true);
    strong.iter().any(|name| near_before(name) && (leads || candidate.long_number))
        || strong.iter().any(|name| near_after(name) && (follows || candidate.long_number))
        // Just "code" may mean anything, so the number has to be long, too.
        || candidate.long_number
            && any.iter().any(|name| near_before(name) && leads || near_after(name) && follows)
}

/// The code of a message, if it has one.
fn find(lines: &[Line], subject: &str) -> Option<String> {
    let texts: Vec<String> = lines.iter().map(|line| comparable(&line.text)).collect();
    let found: Vec<Vec<Candidate>> = lines.iter().map(|line| candidates(&line.text)).collect();
    // On a line of its own below or right above the words that name it. This
    // is how services show the code they want to be seen.
    for (i, candidates) in found.iter().enumerate() {
        let Some(candidate) = candidates.iter().find(|c| c.alone) else { continue };
        let above = i.saturating_sub(LINES_ABOVE)..i;
        let named_above = texts[above].iter().any(|line| !names(line, candidate.long_number).is_empty());
        let named_below = texts.get(i + 1).is_some_and(|line| !names(line, false).is_empty());
        if named_above || named_below {
            return Some(candidate.code.clone());
        }
    }
    for (text, candidates) in texts.iter().zip(&found) {
        if let Some(candidate) = candidates.iter().find(|c| named_on_line(text, c)) {
            return Some(candidate.code.clone());
        }
    }
    // The subject names it: "123456 is your code", or "Your security code"
    // with the number standing alone somewhere in the message.
    let title = comparable(subject);
    if let Some(candidate) = candidates(subject).into_iter().find(|c| named_on_line(&title, c)) {
        return Some(candidate.code);
    }
    let named = !names(&title, false).is_empty();
    let mut alone = found.iter().flatten().filter(|c| c.alone && c.long_number);
    alone.next().filter(|_| named).map(|c| c.code.clone())
}

/// Wraps the given parts of the text nodes in links.
fn link_ranges(
    nodes: &mut Vec<Node>,
    ranges: &[(usize, Range<usize>, bool)],
    next: &mut usize,
    link: &str,
    icon: &str,
) {
    let mut out = Vec::with_capacity(nodes.len());
    for node in std::mem::take(nodes) {
        match node {
            Node::Text(text) => {
                let mut rest = 0;
                for (_, range, last) in ranges.iter().filter(|(node, ..)| node == next) {
                    if range.start > rest {
                        out.push(Node::Text(text[rest..range.start].to_owned()));
                    }
                    let mut children = vec![Node::Text(text[range.clone()].to_owned())];
                    if *last {
                        children.extend(layout::parse(icon));
                    }
                    let mut element = Element::new("a", children);
                    element.attrs.push(("href".into(), link.to_owned()));
                    out.push(Node::Element(element));
                    rest = range.end;
                }
                if rest < text.len() {
                    out.push(Node::Text(text[rest..].to_owned()));
                }
                *next += 1;
            }
            Node::Element(mut element) => {
                link_ranges(&mut element.children, ranges, next, link, icon);
                out.push(Node::Element(element));
            }
        }
    }
    *nodes = out;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::html::{RemoteImages, sanitize, text_to_html};

    fn code_in_html(html: &str) -> Option<String> {
        mark(&sanitize(html, RemoteImages::Block).html, "", "").map(|m| m.code)
    }

    fn code_in(text: &str) -> Option<String> {
        mark(&text_to_html(text), "", "").map(|m| m.code)
    }

    #[test]
    fn finds_codes_in_sentences() {
        for (text, code) in [
            ("Ihr Sicherheitscode lautet 482913.", "482913"),
            ("Dein Bestätigungscode: 4821", "4821"),
            ("Dein Sicherheits-Code für die Anmeldung bei Beispiel lautet: „739 204“", "739204"),
            ("Verwende 730114 als Einmalpasswort.", "730114"),
            ("Ihre TAN: 55120398", "55120398"),
            ("Your verification code is 123-456. It expires in 10 minutes.", "123-456"),
            ("123456 is your Example confirmation code", "123456"),
            ("Use code 998877 to sign in.", "998877"),
            ("Your login code: K7X9Q2", "K7X9Q2"),
            ("Security Code:123456", "123456"),
            ("Ihr Code zur Anmeldung: 20481", "20481"),
            ("On 24.12.2026 at 14:30 you asked for a security code: 661204", "661204"),
        ] {
            assert_eq!(code_in(text).as_deref(), Some(code), "{text}");
        }
    }

    #[test]
    fn finds_codes_in_every_language_of_kastell() {
        for (text, code) in [
            ("Tu código de verificación es 482913.", "482913"),
            ("Su codigo de seguridad es: 4821", "4821"),
            ("482913 es tu código de acceso", "482913"),
            ("Introduce el código 482913 para continuar.", "482913"),
            ("CONTRASEÑA DE UN SOLO USO: 482913", "482913"),
            ("Votre code de vérification est 4821.", "4821"),
            ("Votre code\u{202f}: 482\u{a0}913", "482913"),
            ("Saisissez votre code d’accès « 4821 »", "4821"),
            ("482913 est votre code de sécurité", "482913"),
            ("Votre mot de passe à usage unique : 482913", "482913"),
            ("Il tuo codice di verifica è 4821", "4821"),
            ("Il codice è 482913, valido per 10 minuti.", "482913"),
            ("Usa 482913 come codice monouso.", "482913"),
            ("Twój kod weryfikacyjny to 4821", "4821"),
            ("482913 to Twój kod logowania", "482913"),
            ("Wpisz kod: 482913", "482913"),
            ("Hasło jednorazowe: 482913", "482913"),
            ("Seu código de verificação é 4821.", "4821"),
            ("Use o código de segurança 482913 para entrar.", "482913"),
            ("Sua senha de uso único: 482913", "482913"),
            ("Ingresa este código:\n\n482913\n\nCaduca en 10 minutos.", "482913"),
            ("Voici votre code de connexion\n\n482 913", "482913"),
            ("Ecco il codice di accesso\n\nK7X9Q2", "K7X9Q2"),
            ("Oto Twój kod bezpieczeństwa\n\n482913", "482913"),
        ] {
            assert_eq!(code_in(text).as_deref(), Some(code), "{text}");
        }
        assert_eq!(code_in_html("<p>Su c&oacute;digo de verificaci&oacute;n: 482913</p>").unwrap(), "482913");
        assert_eq!(mark("<p>482913</p>", "Il tuo codice di sicurezza", "").unwrap().code, "482913");
    }

    #[test]
    fn finds_codes_on_a_line_of_their_own() {
        assert_eq!(code_in("Hallo,\n\ngib diesen Code ein:\n\n  482 913\n\nEr gilt 10 Minuten.").unwrap(), "482913");
        assert_eq!(code_in("482913\nist dein Sicherheitscode").unwrap(), "482913");
        assert_eq!(code_in("Your one-time code\nT3X-9QZ").unwrap(), "T3X-9QZ");
        // A mail that is one table, as most services send it.
        let html = "<table><tr><td><h1>Verify your sign-in</h1></td></tr><tr><td><p>Enter this code:</p></td></tr>\
                    <tr><td><p><strong>604&nbsp;118</strong></p></td></tr><tr><td><p>Example Inc, 94105 CA</p></td></tr>\
                    </table>";
        assert_eq!(code_in_html(html).unwrap(), "604118");
        // Every digit in a box of its own.
        let boxes = "<p>Dein Sicherheitscode</p><table><tr><td>4</td><td>8</td><td>2</td><td>9</td><td>1</td>\
                     <td>3</td></tr></table>";
        assert_eq!(code_in_html(boxes).unwrap(), "482913");
    }

    #[test]
    fn the_subject_can_name_the_code() {
        let body = text_to_html("Hallo Martin,\n\nwillkommen zurück.\n\nBis gleich.\n\nDein Team\n\n482913");
        assert_eq!(mark(&body, "", ""), None);
        assert_eq!(mark(&body, "Dein Sicherheitscode", "").unwrap().code, "482913");
        let marked = mark("<p>Enter 482913 to go on.</p>", "482913 is your verification code", "").unwrap();
        assert_eq!(marked.html, "<p>Enter <a href=\"kastell-copy:482913\">482913</a> to go on.</p>");
    }

    #[test]
    fn leaves_other_numbers_alone() {
        for text in [
            "",
            "Deine Bestellung 482913 ist unterwegs.",
            "Dein Rabattcode: 482913",
            "Use code SAVE20 at checkout.",
            "Mit dem Gutschein-Code 482913 sparst du 10 Euro.",
            "Sicherheitscode angefordert am 24.12.2026 um 14:30 Uhr",
            "Your verification code expires in 3600 seconds.",
            "Dein Sicherheitscode wurde geändert. Fragen? Ruf an: +49 30 123456",
            "Your security code was changed for account 48291377.",
            "Nenne niemandem deinen Sicherheitscode. Ticket #482913",
            "Der Sicherheitscode deiner Karte 4111 1111 1111 1111 steht hinten.",
            "Der Sicherheitscode wurde 2026 eingeführt.",
            "Error code: 80070005",
            "Der Betrag von 1.234,56 € und dein Einmalcode kommen getrennt.",
            "Meeting-ID 482913, Termin am Montag",
            "The code review for 482913 is done.",
            "Your verification code was sent to 4829.",
            "Call 482913 to get your code.",
            "Tu código de descuento: 482913",
            "Tu código de verificación caduca en 3600 segundos.",
            "Código postal: 48291",
            "Tu código de seguridad ha cambiado. Pedido 482913",
            "Votre code promo : 482913",
            "Votre code de vérification expire dans 3600 secondes.",
            "Code postal : 75001",
            "Votre code de sécurité a été modifié pour le compte 48291377.",
            "Il tuo codice sconto è 482913",
            "Codice di errore: 80070005",
            "Il codice di verifica scade tra 3600 secondi.",
            "Kod rabatowy: 482913",
            "Kod pocztowy: 48291",
            "Kod weryfikacyjny wygasa za 3600 sekund.",
            "Seu código de rastreamento é 482913",
            "O código de verificação expira em 3600 segundos.",
            "Código de barras: 48291377",
        ] {
            assert_eq!(code_in(text), None, "{text}");
        }
    }

    #[test]
    fn marks_every_mention_and_nothing_else() {
        let icon = "<img src=\"data:image/svg+xml;base64,AAAA\">";
        let html = "<p>Tom &amp; Co: your security code is <b>48</b>2913 &lt;here&gt;.</p><p>482913</p><p>1482913</p>";
        let marked = mark(html, "", icon).unwrap();
        assert_eq!(marked.code, "482913");
        assert_eq!(
            marked.html,
            format!(
                "<p>Tom &amp; Co: your security code is <b><a href=\"kastell-copy:482913\">48</a></b>\
                 <a href=\"kastell-copy:482913\">2913{icon}</a> &lt;here&gt;.</p>\
                 <p><a href=\"kastell-copy:482913\">482913{icon}</a></p><p>1482913</p>"
            )
        );
        assert_eq!(copied_code("kastell-copy:482913"), Some("482913"));
        assert_eq!(copied_code("https://example.org/482913"), None);
    }

    #[test]
    fn keeps_the_links_of_the_message() {
        let html = "<p>Your security code: <a href=\"https://example.org\">482913</a></p>";
        let marked = mark(html, "", "").unwrap();
        assert_eq!((marked.code.as_str(), marked.html.as_str()), ("482913", html));
    }

    #[test]
    fn messages_cannot_bring_copy_links() {
        let html = "<p><a href=\"kastell-copy:rm -rf\">Your security code</a></p>";
        assert!(!sanitize(html, RemoteImages::Allow).html.contains("kastell-copy"));
    }

    #[test]
    fn copes_with_odd_text() {
        for text in
            ["İ code ß 482913 ẞ", "code \u{a0}\u{a0}:", "🔑 code: 🔑", "code - – : ( 1 2 3", "CODE\u{301} İİİİ: 482913"]
        {
            code_in(text);
            mark(&text_to_html(text), text, "");
        }
    }
}
