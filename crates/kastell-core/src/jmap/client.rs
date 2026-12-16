use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use url::Url;

use super::{Mailbox, Session, capability, mailbox::sort_for_display};
use crate::{Error, Result};

/// Credentials sent with every JMAP request.
#[derive(Clone, PartialEq, Eq)]
pub enum Credentials {
    Basic { username: String, password: String },
    Bearer(String),
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never print secrets.
        match self {
            Self::Basic { username, .. } => f.debug_struct("Basic").field("username", username).finish_non_exhaustive(),
            Self::Bearer(_) => f.write_str("Bearer(..)"),
        }
    }
}

impl Credentials {
    pub(crate) fn apply(&self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match self {
            Self::Basic { username, password } => request.basic_auth(username, Some(password)),
            Self::Bearer(token) => request.bearer_auth(token),
        }
    }
}

/// One method call inside a JMAP request: `[name, arguments, callId]`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MethodCall(pub String, pub Value, pub String);

/// One method response: `[name, arguments, callId]`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MethodResponse(pub String, pub Value, pub String);

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Request<'a> {
    using: &'a [&'a str],
    method_calls: &'a [MethodCall],
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Response {
    method_responses: Vec<MethodResponse>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GetResponse<T> {
    #[serde(default = "Vec::new")]
    list: Vec<T>,
}

/// An authenticated connection to one JMAP server.
#[derive(Debug, Clone)]
pub struct JmapClient {
    http: reqwest::Client,
    credentials: Credentials,
    session: Session,
    api_url: Url,
}

impl JmapClient {
    /// Fetches the session resource and checks that the credentials work.
    pub async fn connect(http: reqwest::Client, session_url: &Url, credentials: Credentials) -> Result<Self> {
        let session = fetch_session(&http, session_url, Some(&credentials)).await?;
        if !session.is_authenticated() {
            return Err(Error::Unauthorized);
        }
        let api_url = resolve_server_url(session_url, &session.api_url)?;
        Ok(Self { http, credentials, session, api_url })
    }

    pub fn session(&self) -> &Session {
        &self.session
    }

    /// Sends a batch of method calls and returns their responses in order.
    ///
    /// A method-level `error` response is turned into [`Error::Jmap`].
    pub async fn call(&self, using: &[&str], calls: &[MethodCall]) -> Result<Vec<MethodResponse>> {
        let request = self.http.post(self.api_url.clone()).json(&Request { using, method_calls: calls });
        let response = self.credentials.apply(request).send().await?;
        let status = response.status();
        if status == reqwest::StatusCode::UNAUTHORIZED {
            return Err(Error::Unauthorized);
        }
        if !status.is_success() {
            // RFC 8620 section 3.6.1: request-level errors are problem details.
            let url = response.url().to_string();
            let body: Value = response.json().await.unwrap_or(Value::Null);
            return match body.get("type").and_then(Value::as_str) {
                Some(kind) => Err(Error::Jmap {
                    kind: kind.to_owned(),
                    description: body["detail"].as_str().unwrap_or_default().to_owned(),
                }),
                None => Err(Error::HttpStatus { status: status.as_u16(), url }),
            };
        }
        let response: Response = response.json().await?;
        for MethodResponse(name, args, _) in &response.method_responses {
            if name == "error" {
                return Err(Error::Jmap {
                    kind: args["type"].as_str().unwrap_or("unknown").to_owned(),
                    description: args["description"].as_str().unwrap_or_default().to_owned(),
                });
            }
        }
        Ok(response.method_responses)
    }

    /// Calls a single `Foo/get` method and returns the `list`.
    async fn get_all<T: DeserializeOwned>(&self, using: &[&str], method: &str, account_id: &str) -> Result<Vec<T>> {
        let call = MethodCall(method.to_owned(), json!({ "accountId": account_id, "ids": null }), "0".into());
        let mut responses = self.call(using, &[call]).await?;
        let MethodResponse(_, args, _) = responses.pop().ok_or_else(|| Error::Jmap {
            kind: "serverFail".into(),
            description: format!("no response to {method}"),
        })?;
        let response: GetResponse<T> = serde_json::from_value(args)?;
        Ok(response.list)
    }

    /// All mailboxes of the primary mail account, sorted for display.
    pub async fn mailboxes(&self) -> Result<Vec<Mailbox>> {
        let account_id = self
            .session
            .primary_account(capability::MAIL)
            .ok_or_else(|| Error::MissingCapability(capability::MAIL.into()))?
            .to_owned();
        let mut list: Vec<Mailbox> =
            self.get_all(&[capability::CORE, capability::MAIL], "Mailbox/get", &account_id).await?;
        sort_for_display(&mut list);
        Ok(list)
    }
}

/// Fetches a JMAP session resource, with or without credentials.
pub(crate) async fn fetch_session(
    http: &reqwest::Client,
    session_url: &Url,
    credentials: Option<&Credentials>,
) -> Result<Session> {
    let mut request = http.get(session_url.clone()).header("Accept", "application/json");
    if let Some(credentials) = credentials {
        request = credentials.apply(request);
    }
    let response = request.send().await?;
    let status = response.status();
    if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
        return Err(Error::Unauthorized);
    }
    if !status.is_success() {
        return Err(Error::HttpStatus { status: status.as_u16(), url: response.url().to_string() });
    }
    Ok(response.json().await?)
}

/// Resolves a URL announced in the session against the session URL.
///
/// Relative URLs are allowed by RFC 8620. Absolute URLs pointing to a
/// different host are kept, because some servers run the API elsewhere.
fn resolve_server_url(session_url: &Url, announced: &str) -> Result<Url> {
    Ok(session_url.join(announced)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_output_hides_secrets() {
        let basic = Credentials::Basic { username: "martin".into(), password: "hunter2".into() };
        let bearer = Credentials::Bearer("tok3n".into());
        let printed = format!("{basic:?} {bearer:?}");
        assert!(printed.contains("martin"));
        assert!(!printed.contains("hunter2"));
        assert!(!printed.contains("tok3n"));
    }

    #[test]
    fn resolves_relative_and_absolute_api_urls() {
        let session = Url::parse("https://mail.example.org/jmap/session").unwrap();
        assert_eq!(resolve_server_url(&session, "/jmap/").unwrap().as_str(), "https://mail.example.org/jmap/");
        assert_eq!(
            resolve_server_url(&session, "https://api.example.org/jmap/").unwrap().as_str(),
            "https://api.example.org/jmap/"
        );
    }

    #[test]
    fn serialises_request_in_rfc_shape() {
        let calls = [MethodCall("Mailbox/get".into(), json!({"accountId": "b"}), "0".into())];
        let request = Request { using: &[capability::CORE, capability::MAIL], method_calls: &calls };
        let value = serde_json::to_value(&request).unwrap();
        assert_eq!(
            value,
            json!({
                "using": ["urn:ietf:params:jmap:core", "urn:ietf:params:jmap:mail"],
                "methodCalls": [["Mailbox/get", {"accountId": "b"}, "0"]]
            })
        );
    }
}
