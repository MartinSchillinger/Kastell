//! A small CalDAV (RFC 4791) and CardDAV (RFC 6352) client: finding the
//! user's calendars and address books, and keeping them in sync with
//! WebDAV sync (RFC 6578), falling back to comparing ETags where a server
//! has no sync tokens.

use reqwest::{Method, StatusCode};
use roxmltree::{Document, Node};
use url::Url;

use crate::http::{HttpClient, LARGE, read_within};
use crate::jmap::Credentials;
use crate::jmap::require_secure;
use crate::{Error, Result};

const DAV: &str = "DAV:";
const CALDAV: &str = "urn:ietf:params:xml:ns:caldav";
const CARDDAV: &str = "urn:ietf:params:xml:ns:carddav";
const APPLE: &str = "http://apple.com/ns/ical/";

/// Calendars or address books.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Calendars,
    Contacts,
}

impl Kind {
    fn well_known(self) -> &'static str {
        match self {
            Kind::Calendars => "/.well-known/caldav",
            Kind::Contacts => "/.well-known/carddav",
        }
    }

    fn namespace(self) -> &'static str {
        match self {
            Kind::Calendars => CALDAV,
            Kind::Contacts => CARDDAV,
        }
    }

    fn prefix(self) -> &'static str {
        match self {
            Kind::Calendars => "c",
            Kind::Contacts => "a",
        }
    }

    fn home_set(self) -> &'static str {
        match self {
            Kind::Calendars => "calendar-home-set",
            Kind::Contacts => "addressbook-home-set",
        }
    }

    fn collection(self) -> &'static str {
        match self {
            Kind::Calendars => "calendar",
            Kind::Contacts => "addressbook",
        }
    }

    fn data(self) -> &'static str {
        match self {
            Kind::Calendars => "calendar-data",
            Kind::Contacts => "address-data",
        }
    }

    fn multiget(self) -> &'static str {
        match self {
            Kind::Calendars => "calendar-multiget",
            Kind::Contacts => "addressbook-multiget",
        }
    }
}

/// A calendar or address book.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Collection {
    /// Its absolute URL, which also serves as its id.
    pub url: Url,
    pub name: String,
    /// `#rrggbb`, where the server keeps a color (Apple's extension).
    pub color: Option<String>,
    /// Whether the user may change it (from `current-user-privilege-set`;
    /// yes where the server doesn't say).
    pub writable: bool,
    /// Whether it supports WebDAV sync.
    pub sync: bool,
}

/// An event or contact card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resource {
    pub url: Url,
    pub etag: String,
    /// The iCalendar or vCard text.
    pub data: String,
}

/// What a write expects to find at its URL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Expected<'a> {
    /// Nothing: the resource is new.
    Nothing,
    /// The version with this ETag.
    Version(&'a str),
}

/// `If-Match` compares strongly, and no weak ETag ever matches (RFC 9110,
/// section 13.1.1). Servers that only give weak ones (behind a proxy that
/// compresses, say) mean the same version by the tag itself.
fn strong(etag: &str) -> &str {
    etag.strip_prefix("W/").unwrap_or(etag)
}

/// What changed in a collection.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Changes {
    pub changed: Vec<Resource>,
    pub removed: Vec<Url>,
    /// Every resource was listed: those not in `changed` are gone too.
    pub complete: bool,
    /// What to pass next time.
    pub state: String,
}

pub struct DavClient {
    http: HttpClient,
    credentials: Credentials,
    /// Send `If-None-Match: *` when creating a resource.
    create_guard: bool,
}

/// One `<response>` of a multistatus answer.
#[derive(Debug, Default)]
struct Response {
    href: String,
    /// Properties that came with status 200, by local name.
    found: Vec<(String, String, String)>,
    /// The status of the response itself (for removed members in a sync).
    status: Option<u16>,
    resource_types: Vec<String>,
    privileges: Vec<String>,
    reports: Vec<String>,
    hrefs: Vec<(String, String)>,
}

impl Response {
    fn prop(&self, namespace: &str, name: &str) -> Option<&str> {
        self.found.iter().find(|(ns, n, _)| ns == namespace && n == name).map(|(_, _, v)| v.as_str())
    }

    /// The first `<href>` inside the property `name`.
    fn href_in(&self, name: &str) -> Option<&str> {
        self.hrefs.iter().find(|(prop, _)| prop == name).map(|(_, href)| href.as_str())
    }
}

fn status_code(text: &str) -> Option<u16> {
    text.split_whitespace().nth(1)?.parse().ok()
}

fn parse_multistatus(xml: &str) -> Result<(Vec<Response>, Option<String>)> {
    let doc = Document::parse(xml).map_err(|e| Error::Dav(format!("unreadable answer: {e}")))?;
    let is = |node: &Node<'_, '_>, ns: &str, name: &str| {
        node.is_element() && node.tag_name().name() == name && node.tag_name().namespace() == Some(ns)
    };
    let mut responses = Vec::new();
    let mut token = None;
    for node in doc.root_element().children() {
        if is(&node, DAV, "sync-token") {
            token = node.text().map(|t| t.trim().to_owned());
        }
        if !is(&node, DAV, "response") {
            continue;
        }
        let mut response = Response::default();
        for child in node.children().filter(Node::is_element) {
            if is(&child, DAV, "href") {
                response.href = child.text().unwrap_or_default().trim().to_owned();
            } else if is(&child, DAV, "status") {
                response.status = child.text().and_then(status_code);
            } else if is(&child, DAV, "propstat") {
                let ok = child
                    .children()
                    .find(|n| is(n, DAV, "status"))
                    .and_then(|n| n.text())
                    .and_then(status_code)
                    .is_some_and(|code| code == 200);
                if !ok {
                    continue;
                }
                let Some(prop) = child.children().find(|n| is(n, DAV, "prop")) else { continue };
                for property in prop.children().filter(Node::is_element) {
                    let name = property.tag_name().name().to_owned();
                    let namespace = property.tag_name().namespace().unwrap_or_default().to_owned();
                    if is(&property, DAV, "resourcetype") {
                        response.resource_types = property
                            .children()
                            .filter(Node::is_element)
                            .map(|n| n.tag_name().name().to_owned())
                            .collect();
                    } else if is(&property, DAV, "current-user-privilege-set") {
                        response.privileges = property
                            .descendants()
                            .filter(|n| is(n, DAV, "privilege"))
                            .flat_map(|n| n.children().filter(Node::is_element).map(|p| p.tag_name().name().to_owned()))
                            .collect();
                    } else if is(&property, DAV, "supported-report-set") {
                        response.reports = property
                            .descendants()
                            .filter(|n| is(n, DAV, "report"))
                            .flat_map(|n| n.children().filter(Node::is_element).map(|p| p.tag_name().name().to_owned()))
                            .collect();
                    }
                    for href in property.children().filter(|n| is(n, DAV, "href")) {
                        response.hrefs.push((name.clone(), href.text().unwrap_or_default().trim().to_owned()));
                    }
                    let text: String = property.descendants().filter(Node::is_text).filter_map(|n| n.text()).collect();
                    response.found.push((namespace, name, text.trim().to_owned()));
                }
            }
        }
        responses.push(response);
    }
    Ok((responses, token))
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

impl DavClient {
    pub fn new(http: impl Into<HttpClient>, credentials: Credentials) -> Self {
        Self { http: http.into(), credentials, create_guard: true }
    }

    /// For servers that refuse `If-None-Match` (Google). New resources get
    /// random names, so overwriting another one is not a real risk.
    pub fn without_create_guard(mut self) -> Self {
        self.create_guard = false;
        self
    }

    async fn request(
        &self,
        method: &str,
        url: &Url,
        depth: Option<&str>,
        body: String,
    ) -> Result<(StatusCode, String)> {
        let method = Method::from_bytes(method.as_bytes()).map_err(|e| Error::Dav(e.to_string()))?;
        let mut request =
            self.http.request(method, url.clone()).header("Content-Type", "application/xml; charset=utf-8").body(body);
        if let Some(depth) = depth {
            request = request.header("Depth", depth);
        }
        require_secure(url)?;
        let response = self.credentials.apply(request).send().await?;
        let status = response.status();
        if status == StatusCode::UNAUTHORIZED {
            return Err(Error::Unauthorized);
        }
        Ok((status, read_within(response, LARGE).await?.text().await?))
    }

    async fn multistatus(
        &self,
        method: &str,
        url: &Url,
        depth: &str,
        body: String,
    ) -> Result<(Vec<Response>, Option<String>)> {
        let (status, text) = self.request(method, url, Some(depth), body).await?;
        if status != StatusCode::MULTI_STATUS {
            return Err(Error::from_status(status.as_u16(), url.to_string()));
        }
        parse_multistatus(&text)
    }

    /// The URL of the user's calendar or address book home, found from
    /// `start` (any URL on the server, such as its origin) through the
    /// well-known address and the current user's principal.
    pub async fn home(&self, start: &Url, kind: Kind) -> Result<Url> {
        let (ns, prefix, home_set) = (kind.namespace(), kind.prefix(), kind.home_set());
        let body = format!(
            r#"<?xml version="1.0" encoding="utf-8"?><d:propfind xmlns:d="DAV:" xmlns:{prefix}="{ns}"><d:prop><d:current-user-principal/><{prefix}:{home_set}/></d:prop></d:propfind>"#
        );
        let mut candidates = vec![start.join(kind.well_known())?];
        if start.path() != "/" {
            candidates.insert(0, start.clone());
        }
        let mut refused = false;
        for candidate in candidates {
            let (responses, _) = match self.multistatus("PROPFIND", &candidate, "0", body.clone()).await {
                Ok(found) => found,
                Err(error) => {
                    refused |= matches!(error, Error::Unauthorized);
                    continue;
                }
            };
            let Some(response) = responses.first() else { continue };
            if let Some(home) = response.href_in(home_set) {
                return Ok(candidate.join(home)?);
            }
            let Some(principal) = response.href_in("current-user-principal") else { continue };
            let principal = candidate.join(principal)?;
            let (responses, _) = self.multistatus("PROPFIND", &principal, "0", body.clone()).await?;
            if let Some(home) = responses.first().and_then(|r| r.href_in(home_set)) {
                return Ok(principal.join(home)?);
            }
        }
        // A refused sign-in is not a missing server.
        if refused {
            return Err(Error::Unauthorized);
        }
        Err(Error::ServerNotFound(format!("{} {}", start, kind.well_known())))
    }

    /// The calendars or address books in a home.
    pub async fn collections(&self, home: &Url, kind: Kind) -> Result<Vec<Collection>> {
        let (ns, prefix) = (kind.namespace(), kind.prefix());
        let body = format!(
            r#"<?xml version="1.0" encoding="utf-8"?><d:propfind xmlns:d="DAV:" xmlns:{prefix}="{ns}" xmlns:i="{APPLE}"><d:prop><d:resourcetype/><d:displayname/><i:calendar-color/><d:current-user-privilege-set/><d:supported-report-set/></d:prop></d:propfind>"#
        );
        let (responses, _) = self.multistatus("PROPFIND", home, "1", body).await?;
        let mut collections = Vec::new();
        for response in responses {
            if !response.resource_types.iter().any(|t| t == kind.collection()) {
                continue;
            }
            let url = home.join(&response.href)?;
            let name =
                response.prop(DAV, "displayname").filter(|n| !n.is_empty()).map(str::to_owned).unwrap_or_else(|| {
                    url.path_segments().and_then(|mut s| s.rfind(|p| !p.is_empty())).unwrap_or_default().to_owned()
                });
            let color = response
                .prop(APPLE, "calendar-color")
                .filter(|c| c.starts_with('#'))
                .map(|c| c.chars().take(7).collect());
            let writable = response.privileges.is_empty()
                || response.privileges.iter().any(|p| matches!(p.as_str(), "write" | "write-content" | "all"));
            let sync = response.reports.iter().any(|r| r == "sync-collection");
            collections.push(Collection { url, name, color, writable, sync });
        }
        Ok(collections)
    }

    /// What changed in a collection since `state` (empty the first time).
    pub async fn changes(&self, collection: &Url, kind: Kind, state: &str) -> Result<Changes> {
        let token = state.strip_prefix("sync:").unwrap_or_default();
        if state.is_empty() || state.starts_with("sync:") {
            let body = format!(
                r#"<?xml version="1.0" encoding="utf-8"?><d:sync-collection xmlns:d="DAV:"><d:sync-token>{}</d:sync-token><d:sync-level>1</d:sync-level><d:prop><d:getetag/></d:prop></d:sync-collection>"#,
                escape(token)
            );
            match self.multistatus("REPORT", collection, "0", body).await {
                Ok((responses, Some(new_token))) => {
                    let mut changed = Vec::new();
                    let mut removed = Vec::new();
                    for response in responses {
                        let url = collection.join(&response.href)?;
                        if url == *collection {
                            continue;
                        }
                        if response.status == Some(404) {
                            removed.push(url);
                        } else if response.prop(DAV, "getetag").is_some() {
                            changed.push(url);
                        }
                    }
                    return Ok(Changes {
                        changed: self.fetch(collection, kind, &changed).await?,
                        removed,
                        complete: token.is_empty(),
                        state: format!("sync:{new_token}"),
                    });
                }
                // An expired token: start over with a full sync.
                Err(Error::HttpStatus { status: 403 | 409, .. }) if !token.is_empty() => {
                    return Box::pin(self.changes(collection, kind, "")).await;
                }
                // No WebDAV sync: compare ETags below.
                Ok((_, None)) | Err(Error::HttpStatus { .. }) => {}
                Err(error) => return Err(error),
            }
        }
        self.changes_by_etag(collection, kind, state).await
    }

    /// Changes found by listing every ETag; `state` holds the last list.
    async fn changes_by_etag(&self, collection: &Url, kind: Kind, state: &str) -> Result<Changes> {
        let body = r#"<?xml version="1.0" encoding="utf-8"?><d:propfind xmlns:d="DAV:"><d:prop><d:getetag/></d:prop></d:propfind>"#;
        let (responses, _) = self.multistatus("PROPFIND", collection, "1", body.into()).await?;
        let previous: std::collections::BTreeMap<String, String> =
            serde_json::from_str(state.strip_prefix("etags:").unwrap_or("{}")).unwrap_or_default();
        let mut current = std::collections::BTreeMap::new();
        for response in responses {
            let url = collection.join(&response.href)?;
            if url == *collection {
                continue;
            }
            if let Some(etag) = response.prop(DAV, "getetag") {
                current.insert(url.to_string(), etag.to_owned());
            }
        }
        let changed: Vec<Url> = current
            .iter()
            .filter(|(url, etag)| previous.get(*url) != Some(etag))
            .filter_map(|(url, _)| Url::parse(url).ok())
            .collect();
        let removed =
            previous.keys().filter(|url| !current.contains_key(*url)).filter_map(|u| Url::parse(u).ok()).collect();
        Ok(Changes {
            changed: self.fetch(collection, kind, &changed).await?,
            removed,
            complete: previous.is_empty(),
            state: format!("etags:{}", serde_json::to_string(&current)?),
        })
    }

    /// Writes a resource and returns its new ETag, where the server says it.
    /// Fails with [`Error::ChangedElsewhere`] if the resource is not (or no
    /// longer) what `expected` says.
    pub async fn put(&self, url: &Url, kind: Kind, data: String, expected: Expected<'_>) -> Result<Option<String>> {
        let content_type = match kind {
            Kind::Calendars => "text/calendar; charset=utf-8",
            Kind::Contacts => "text/vcard; charset=utf-8",
        };
        let mut request = self.http.put(url.clone()).header("Content-Type", content_type).body(data);
        match expected {
            Expected::Nothing if self.create_guard => request = request.header("If-None-Match", "*"),
            Expected::Nothing => {}
            Expected::Version(etag) => request = request.header("If-Match", strong(etag)),
        }
        require_secure(url)?;
        let response = self.credentials.apply(request).send().await?;
        match response.status() {
            StatusCode::UNAUTHORIZED => Err(Error::Unauthorized),
            StatusCode::PRECONDITION_FAILED => Err(Error::ChangedElsewhere),
            s if s.is_success() => {
                Ok(response.headers().get("ETag").and_then(|etag| etag.to_str().ok()).map(str::to_owned))
            }
            s => Err(Error::from_status(s.as_u16(), url.to_string())),
        }
    }

    /// Deletes the version `etag` of a resource; one that is already gone
    /// is no error.
    pub async fn delete(&self, url: &Url, etag: &str) -> Result<()> {
        require_secure(url)?;
        let request = self.http.delete(url.clone()).header("If-Match", strong(etag));
        let status = self.credentials.apply(request).send().await?.status();
        match status {
            StatusCode::UNAUTHORIZED => Err(Error::Unauthorized),
            StatusCode::PRECONDITION_FAILED => Err(Error::ChangedElsewhere),
            s if s.is_success() || s == StatusCode::NOT_FOUND || s == StatusCode::GONE => Ok(()),
            s => Err(Error::from_status(s.as_u16(), url.to_string())),
        }
    }

    /// One resource as the server has it now; `None` if it is gone.
    pub async fn resource(&self, collection: &Url, kind: Kind, url: &Url) -> Result<Option<Resource>> {
        Ok(self.fetch(collection, kind, std::slice::from_ref(url)).await?.into_iter().next())
    }

    /// The content of resources, fetched in batches with a multiget report.
    async fn fetch(&self, collection: &Url, kind: Kind, urls: &[Url]) -> Result<Vec<Resource>> {
        let (ns, prefix) = (kind.namespace(), kind.prefix());
        let mut resources = Vec::new();
        for batch in urls.chunks(100) {
            let hrefs: String = batch.iter().map(|u| format!("<d:href>{}</d:href>", escape(u.path()))).collect();
            let body = format!(
                r#"<?xml version="1.0" encoding="utf-8"?><{prefix}:{report} xmlns:d="DAV:" xmlns:{prefix}="{ns}"><d:prop><d:getetag/><{prefix}:{data}/></d:prop>{hrefs}</{prefix}:{report}>"#,
                report = kind.multiget(),
                data = kind.data(),
            );
            let (responses, _) = self.multistatus("REPORT", collection, "1", body).await?;
            for response in responses {
                let (Some(etag), Some(data)) = (response.prop(DAV, "getetag"), response.prop(ns, kind.data())) else {
                    continue;
                };
                resources.push(Resource {
                    url: collection.join(&response.href)?,
                    etag: etag.to_owned(),
                    data: data.to_owned(),
                });
            }
        }
        Ok(resources)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_multistatus_answers() {
        let xml = r#"<?xml version="1.0"?>
<D:multistatus xmlns:D="DAV:" xmlns:A="urn:ietf:params:xml:ns:caldav" xmlns:I="http://apple.com/ns/ical/">
 <D:response><D:href>/dav/cal/u/default/</D:href>
  <D:propstat><D:prop><D:resourcetype><D:collection/><A:calendar/></D:resourcetype>
   <D:displayname>Privat</D:displayname><I:calendar-color>#FF0000FF</I:calendar-color>
   <D:current-user-privilege-set><D:privilege><D:read/></D:privilege></D:current-user-privilege-set>
  </D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat>
  <D:propstat><D:prop><D:getctag/></D:prop><D:status>HTTP/1.1 404 Not Found</D:status></D:propstat>
 </D:response>
 <D:response><D:href>/dav/cal/u/default/gone.ics</D:href><D:status>HTTP/1.1 404 Not Found</D:status></D:response>
 <D:sync-token>http://x/sync/7</D:sync-token>
</D:multistatus>"#;
        let (responses, token) = parse_multistatus(xml).unwrap();
        assert_eq!(token.as_deref(), Some("http://x/sync/7"));
        assert_eq!(responses[0].prop(DAV, "displayname"), Some("Privat"));
        assert_eq!(responses[0].prop(APPLE, "calendar-color"), Some("#FF0000FF"));
        assert!(responses[0].resource_types.contains(&"calendar".to_owned()));
        assert_eq!(responses[0].privileges, ["read"]);
        assert!(responses[0].prop(DAV, "getctag").is_none(), "only properties with status 200");
        assert_eq!(responses[1].status, Some(404));
    }
}

/// The events in a calendar resource. A recurring event with its exceptions
/// becomes one event with `recurrenceOverrides`. Each gets the resource's
/// URL as id (with `#n` added where a resource holds several).
pub fn events_from_ical(resource: &Resource, collection: &Url) -> Vec<crate::model::Event> {
    let Ok(calendar) = calcard::icalendar::ICalendar::parse(&resource.data) else { return Vec::new() };
    let Ok(serde_json::Value::Object(group)) = serde_json::to_value(calendar.into_jscalendar::<String, String>().0)
    else {
        return Vec::new();
    };
    let entries: Vec<serde_json::Map<String, serde_json::Value>> = match group.get("entries") {
        Some(serde_json::Value::Array(entries)) => entries
            .iter()
            .filter_map(|e| e.as_object())
            .filter(|e| e.get("@type").and_then(|t| t.as_str()) == Some("Event"))
            .cloned()
            .collect(),
        _ => Vec::new(),
    };
    let several = entries.len() > 1;
    entries
        .into_iter()
        .enumerate()
        .map(|(n, mut data)| {
            // calcard writes the JSCalendar 2.0 form; Kastell reads RFC 8984.
            if let Some(rule) = data.remove("recurrenceRule") {
                data.insert("recurrenceRules".into(), serde_json::Value::Array(vec![rule]));
            }
            data.remove("iCalendar");
            let id = if several { format!("{}#{n}", resource.url) } else { resource.url.to_string() };
            crate::model::Event {
                id,
                calendar_ids: [(collection.to_string(), true)].into(),
                owner: String::new(),
                etag: Some(resource.etag.clone()),
                data: data.into_iter().collect(),
            }
        })
        .collect()
}

/// A contact card from its vCard text, with the resource's URL as id.
pub fn contact_from_vcard(resource: &Resource, collection: &Url) -> Option<crate::model::Contact> {
    let card = calcard::vcard::VCard::parse(&resource.data).ok()?;
    let serde_json::Value::Object(mut data) = serde_json::to_value(card.into_jscontact::<String, String>().0).ok()?
    else {
        return None;
    };
    data.remove("vCard");
    Some(crate::model::Contact {
        id: resource.url.to_string(),
        address_book_ids: [(collection.to_string(), true)].into(),
        owner: String::new(),
        etag: Some(resource.etag.clone()),
        card: data.into_iter().collect(),
    })
}

/// The iCalendar text of an event, as one resource.
pub fn event_to_ical(event: &crate::model::Event) -> Result<String> {
    let mut data = event.data.clone();
    for key in ["id", "calendarIds", "kastellOwner", "kastellEtag", "iCalendar"] {
        data.remove(key);
    }
    data.insert("@type".into(), "Event".into());
    // calcard writes an HTML description only as STYLED-DESCRIPTION, which
    // few CalDAV clients read; DESCRIPTION with the text reaches them all.
    if let Some(html) = event.description_html() {
        data.remove("descriptionContentType");
        data.insert("description".into(), crate::richtext::html_to_text(&html).trim().into());
    }
    // calcard reads the JSCalendar 2.0 form with a single rule.
    if let Some(serde_json::Value::Array(rules)) = data.remove("recurrenceRules")
        && let Some(rule) = rules.into_iter().next()
    {
        data.insert("recurrenceRule".into(), rule);
    }
    data.insert("updated".into(), jiff::Timestamp::now().strftime("%Y-%m-%dT%H:%M:%SZ").to_string().into());
    let group = serde_json::json!({"@type": "Group", "prodId": PRODID, "entries": [data]}).to_string();
    let calendar = calcard::jscalendar::JSCalendar::<String, String>::parse(&group)
        .map_err(Error::Dav)?
        .into_icalendar()
        .ok_or_else(|| Error::Dav("event cannot be written as iCalendar".into()))?;
    Ok(calendar.to_string())
}

/// The vCard text of a contact card.
pub fn contact_to_vcard(contact: &crate::model::Contact) -> Result<String> {
    let mut data = contact.card.clone();
    for key in ["id", "addressBookIds", "kastellOwner", "kastellEtag", "vCard"] {
        data.remove(key);
    }
    data.insert("@type".into(), "Card".into());
    data.entry("version").or_insert_with(|| "1.0".into());
    let json = serde_json::Value::Object(data.into_iter().collect()).to_string();
    let card = calcard::jscontact::JSContact::<String, String>::parse(&json)
        .map_err(Error::Dav)?
        .into_vcard()
        .ok_or_else(|| Error::Dav("contact cannot be written as vCard".into()))?;
    Ok(card.to_string())
}

const PRODID: &str = "-//Kastell//Kastell//EN";

#[cfg(test)]
mod convert_tests {
    use super::*;

    fn resource(data: &str) -> Resource {
        Resource {
            url: Url::parse("https://dav.test/cal/home/a.ics").unwrap(),
            etag: "\"1\"".into(),
            data: data.into(),
        }
    }

    #[test]
    fn turns_icalendar_into_events() {
        let collection = Url::parse("https://dav.test/cal/home/").unwrap();
        let ics = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:x\r\nBEGIN:VEVENT\r\nUID:abc\r\nDTSTAMP:20261201T100000Z\r\n\
DTSTART;TZID=Europe/Berlin:20261218T090000\r\nDTEND;TZID=Europe/Berlin:20261218T100000\r\nSUMMARY:Standup\r\n\
LOCATION:Büro\r\nRRULE:FREQ=WEEKLY;COUNT=3\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:abc\r\nDTSTAMP:20261201T100000Z\r\n\
RECURRENCE-ID;TZID=Europe/Berlin:20261225T090000\r\nDTSTART;TZID=Europe/Berlin:20261225T110000\r\n\
DTEND;TZID=Europe/Berlin:20261225T120000\r\nSUMMARY:Standup spät\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let events = events_from_ical(&resource(ics), &collection);
        assert_eq!(events.len(), 1);
        let event = &events[0];
        assert_eq!(event.id, "https://dav.test/cal/home/a.ics");
        assert_eq!(event.calendar_ids.keys().collect::<Vec<_>>(), ["https://dav.test/cal/home/"]);
        assert_eq!(event.title(), "Standup");
        assert_eq!(event.location(), "Büro");
        assert_eq!(event.data["timeZone"], "Europe/Berlin");
        assert_eq!(event.data["recurrenceRules"][0]["count"], 3);
        assert!(event.data["recurrenceOverrides"].get("2026-12-25T09:00:00").is_some());
        assert!(event.data.get("iCalendar").is_none());

        let all_day = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:x\r\nBEGIN:VEVENT\r\nUID:d\r\nDTSTAMP:20261201T100000Z\r\n\
DTSTART;VALUE=DATE:20261224\r\nDTEND;VALUE=DATE:20261227\r\nSUMMARY:Weihnachten\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let events = events_from_ical(&resource(all_day), &collection);
        assert!(events[0].is_all_day(), "{:?}", events[0].data);
        assert!(events_from_ical(&resource("kein Kalender"), &collection).is_empty());
    }

    #[test]
    fn turns_vcards_into_contacts() {
        let collection = Url::parse("https://dav.test/card/home/").unwrap();
        let vcf = "BEGIN:VCARD\r\nVERSION:4.0\r\nUID:c1\r\nFN:Erika Muster\r\nN:Muster;Erika;;;\r\n\
EMAIL;TYPE=work:erika@example.com\r\nTEL:+49 1\r\nEND:VCARD\r\n";
        let contact = contact_from_vcard(&resource(vcf), &collection).unwrap();
        assert_eq!(contact.card["name"]["full"], "Erika Muster");
        assert_eq!(contact.card["emails"]["k1"]["address"], "erika@example.com");
        assert!(contact.address_book_ids.contains_key("https://dav.test/card/home/"));
    }

    #[test]
    fn writes_events_and_cards_back() {
        use crate::model::{ContactDraft, ContactEmail, EventDraft, Label, Repeat};
        let collection = Url::parse("https://dav.test/cal/home/").unwrap();
        let draft = EventDraft {
            title: "Planung".into(),
            calendar_id: collection.to_string(),
            all_day: false,
            start: "2026-12-21T10:00:00".parse().unwrap(),
            end: "2026-12-21T11:30:00".parse().unwrap(),
            time_zone: Some("Europe/Berlin".into()),
            location: "Raum 5".into(),
            description: "Alles".into(),
            description_html: None,
            repeat: Repeat::Monthly,
        };
        let mut data: serde_json::Map<String, serde_json::Value> =
            draft.properties().into_iter().filter(|(_, v)| !v.is_null()).collect();
        data.insert("uid".into(), "u-1".into());
        let event = crate::model::Event {
            id: "https://dav.test/cal/home/a.ics".into(),
            calendar_ids: [(collection.to_string(), true)].into(),
            owner: String::new(),
            etag: Some("\"1\"".into()),
            data,
        };
        let ics = event_to_ical(&event).unwrap();
        assert!(ics.contains("PRODID:") && ics.contains("DTSTAMP:") && ics.contains("RRULE:FREQ=MONTHLY"), "{ics}");
        let back = events_from_ical(&resource(&ics), &collection);
        let berlin = jiff::tz::TimeZone::get("Europe/Berlin").unwrap();
        assert_eq!(EventDraft::from_event(&back[0], &berlin), draft);

        // An HTML description reaches CalDAV as text every client reads.
        let mut html = event.clone();
        html.data.insert("description".into(), "<div>Alles <b>klar</b></div><ul><li>Punkt</li></ul>".into());
        html.data.insert("descriptionContentType".into(), "text/html".into());
        let ics = event_to_ical(&html).unwrap();
        assert!(ics.contains("DESCRIPTION:Alles klar\\n\\n- Punkt") && !ics.contains("STYLED"), "{ics}");

        let card = ContactDraft {
            given: "Ada".into(),
            surname: "Lovelace".into(),
            emails: vec![ContactEmail { address: "ada@example.com".into(), label: Label::Work }],
            note: "Notiz".into(),
            etag: Some("\"1\"".into()),
            ..Default::default()
        };
        let contact = crate::model::Contact {
            id: "https://dav.test/card/home/a.vcf".into(),
            address_book_ids: Default::default(),
            owner: String::new(),
            etag: Some("\"1\"".into()),
            card: card.properties().into_iter().filter(|(_, v)| !v.is_null()).collect(),
        };
        let vcf = contact_to_vcard(&contact).unwrap();
        let back = contact_from_vcard(&resource(&vcf), &collection).unwrap();
        assert!(!vcf.contains("kastellEtag"), "{vcf}");
        assert_eq!(ContactDraft::from_contact(&back), card, "{vcf}");
    }

    #[tokio::test]
    async fn compares_etags_where_the_server_has_no_sync() {
        use wiremock::matchers::{body_string_contains, method};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        let collection = Url::parse(&format!("{}/card/home/", server.uri())).unwrap();
        let multistatus = |body: String| {
            ResponseTemplate::new(207).set_body_raw(
                format!(r#"<?xml version="1.0"?><d:multistatus xmlns:d="DAV:" xmlns:a="urn:ietf:params:xml:ns:carddav">{body}</d:multistatus>"#),
                "application/xml",
            )
        };
        let entry = |name: &str, props: &str| {
            format!(
                "<d:response><d:href>/card/home/{name}</d:href><d:propstat><d:prop>{props}</d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>"
            )
        };
        Mock::given(method("REPORT"))
            .and(body_string_contains("sync-collection"))
            .respond_with(ResponseTemplate::new(501))
            .mount(&server)
            .await;
        Mock::given(method("PROPFIND"))
            .respond_with(multistatus(
                entry("", "<d:getetag/>")
                    + &entry("a.vcf", "<d:getetag>\"1\"</d:getetag>")
                    + &entry("b.vcf", "<d:getetag>\"2\"</d:getetag>"),
            ))
            .mount(&server)
            .await;
        Mock::given(method("REPORT"))
            .and(body_string_contains("addressbook-multiget"))
            .respond_with(multistatus(
                entry(
                    "a.vcf",
                    "<d:getetag>\"1\"</d:getetag><a:address-data>BEGIN:VCARD\r\nFN:A\r\nEND:VCARD</a:address-data>",
                ) + &entry(
                    "b.vcf",
                    "<d:getetag>\"2\"</d:getetag><a:address-data>BEGIN:VCARD\r\nFN:B\r\nEND:VCARD</a:address-data>",
                ),
            ))
            .mount(&server)
            .await;
        let client = DavClient::new(reqwest::Client::new(), Credentials::Bearer("t".into()));
        let first = client.changes(&collection, Kind::Contacts, "").await.unwrap();
        assert!(first.complete);
        assert_eq!(first.changed.len(), 2);
        assert!(first.state.starts_with("etags:"));

        // Last time a.vcf had another ETag, b.vcf was not there yet and
        // c.vcf was: two to fetch, one removed.
        let state = format!(r#"etags:{{"{0}a.vcf":"\"0\"","{0}c.vcf":"\"9\""}}"#, collection);
        let second = client.changes(&collection, Kind::Contacts, &state).await.unwrap();
        assert!(!second.complete);
        assert_eq!(second.removed, [collection.join("c.vcf").unwrap()]);
        assert_eq!(second.changed.len(), 2);
    }
}
