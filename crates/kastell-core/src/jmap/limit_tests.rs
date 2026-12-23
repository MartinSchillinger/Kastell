//! Requests against a server that enforces its limits.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

use super::{Credentials, JmapClient};
use crate::Error;

/// At most this many objects per `/get`, `/set` and `/query`.
const GET: usize = 4;
const SET: usize = 3;
const QUERY: usize = 5;

/// Keeps objects by type and answers like RFC 8620 says. Like Stalwart, a
/// `/get` for everything leaves out what is over the limit.
#[derive(Default)]
struct Objects {
    types: BTreeMap<&'static str, BTreeMap<String, Value>>,
    /// Ids that cannot be changed.
    locked: Vec<String>,
    /// Requests to answer before the server fails.
    left: Option<usize>,
    /// The calls of each request.
    requests: Vec<Vec<String>>,
}

impl Objects {
    fn with(data_type: &'static str, objects: impl IntoIterator<Item = Value>) -> Self {
        let mut this = Self::default();
        this.add(data_type, objects);
        this
    }

    fn add(&mut self, data_type: &'static str, objects: impl IntoIterator<Item = Value>) {
        let by_id = objects.into_iter().map(|o| (o["id"].as_str().unwrap().to_owned(), o));
        self.types.entry(data_type).or_default().extend(by_id);
    }

    fn answer(&mut self, call: &Value, before: &[Value]) -> Value {
        let (name, args, id) = (call[0].as_str().unwrap(), &call[1], &call[2]);
        let (data_type, method) = name.split_once('/').unwrap();
        let locked = self.locked.clone();
        let objects = self.types.get_mut(data_type).expect(data_type);
        let too_large = json!(["error", {"type": "requestTooLarge"}, id]);
        let answer = match method {
            "get" => {
                let ids: Vec<String> = if args["#ids"].is_object() {
                    referenced(&args["#ids"], before)
                } else if args["ids"].is_null() {
                    objects.keys().take(GET).cloned().collect()
                } else {
                    serde_json::from_value(args["ids"].clone()).unwrap()
                };
                if ids.len() > GET {
                    return too_large;
                }
                let list: Vec<&Value> = ids.iter().filter_map(|id| objects.get(id)).collect();
                json!({"state": "s1", "list": list, "notFound": []})
            }
            "query" => {
                let position = args["position"].as_u64().unwrap() as usize;
                let limit = (args["limit"].as_u64().unwrap() as usize).min(QUERY);
                let ids: Vec<&String> = objects.keys().skip(position).take(limit).collect();
                json!({"ids": ids, "position": position, "total": objects.len(), "queryState": "q", "limit": limit})
            }
            "changes" => {
                let most = args["maxChanges"].as_u64().unwrap() as usize;
                let from: usize = args["sinceState"].as_str().unwrap().parse().unwrap();
                let ids: Vec<&String> = objects.keys().skip(from).take(most).collect();
                let new = from + ids.len();
                json!({"newState": new.to_string(), "hasMoreChanges": new < objects.len(),
                       "created": ids, "updated": [], "destroyed": []})
            }
            "set" => {
                let update = args["update"].as_object().cloned().unwrap_or_default();
                let destroy: Vec<String> = serde_json::from_value(args["destroy"].clone()).unwrap_or_default();
                if update.len() + destroy.len() > SET {
                    return too_large;
                }
                let refused = |ids: Vec<&String>| -> Value {
                    let refused = ids.into_iter().filter(|id| locked.contains(id));
                    refused
                        .map(|id| (id.clone(), json!({"type": "forbidden"})))
                        .collect::<serde_json::Map<_, _>>()
                        .into()
                };
                let answer = json!({"notUpdated": refused(update.keys().collect()),
                                    "notDestroyed": refused(destroy.iter().collect())});
                for (id, patch) in update.iter().filter(|(id, _)| !locked.contains(id)) {
                    objects.get_mut(id).unwrap()["patch"] = patch.clone();
                }
                objects.retain(|id, _| locked.contains(id) || !destroy.contains(id));
                answer
            }
            other => panic!("{other}"),
        };
        json!([name, answer, id])
    }
}

/// The ids a back reference stands for.
fn referenced(reference: &Value, before: &[Value]) -> Vec<String> {
    let result = &before.iter().find(|r| r[2] == reference["resultOf"]).unwrap()[1];
    let values: Vec<Value> = match reference["path"].as_str().unwrap() {
        "/list/*/threadId" => result["list"].as_array().unwrap().iter().map(|e| e["threadId"].clone()).collect(),
        "/list/*/emailIds" => {
            result["list"].as_array().unwrap().iter().flat_map(|t| t["emailIds"].as_array().unwrap().clone()).collect()
        }
        other => result[other.trim_start_matches('/')].as_array().unwrap().clone(),
    };
    values.into_iter().map(|v| v.as_str().unwrap().to_owned()).collect()
}

struct Server(Arc<Mutex<Objects>>);

impl Respond for Server {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let mut objects = self.0.lock().unwrap();
        if let Some(left) = &mut objects.left {
            if *left == 0 {
                return ResponseTemplate::new(503);
            }
            *left -= 1;
        }
        let body: Value = request.body_json().unwrap();
        let calls = body["methodCalls"].as_array().unwrap();
        objects.requests.push(calls.iter().map(|c| c[0].as_str().unwrap().to_owned()).collect());
        let mut answers: Vec<Value> = Vec::new();
        for call in calls {
            // What refers to a refused call is refused too.
            let failed = answers.iter().any(|a| a[0] == "error");
            answers.push(match failed {
                true => json!(["error", {"type": "invalidResultReference"}, call[2]]),
                false => objects.answer(call, &answers),
            });
        }
        ResponseTemplate::new(200).set_body_json(json!({"methodResponses": answers, "sessionState": "1"}))
    }
}

async fn connect(objects: Objects) -> (MockServer, JmapClient, Arc<Mutex<Objects>>) {
    let server = MockServer::start().await;
    let account = "b";
    let session = json!({
        "capabilities": {"urn:ietf:params:jmap:core": {"maxObjectsInGet": GET, "maxObjectsInSet": SET}},
        "accounts": {account: {"name": "martin@example.org", "isPersonal": true}},
        "primaryAccounts": {
            "urn:ietf:params:jmap:mail": account, "urn:ietf:params:jmap:contacts": account,
            "urn:ietf:params:jmap:calendars": account, "urn:ietf:params:jmap:filenode": account
        },
        "apiUrl": "/jmap/", "state": "1"
    });
    Mock::given(method("GET")).respond_with(ResponseTemplate::new(200).set_body_json(session)).mount(&server).await;
    let objects = Arc::new(Mutex::new(objects));
    Mock::given(method("POST")).and(path("/jmap/")).respond_with(Server(objects.clone())).mount(&server).await;
    let url = url::Url::parse(&server.uri()).unwrap();
    let client = JmapClient::connect(reqwest::Client::new(), &url, Credentials::Bearer("t".into())).await.unwrap();
    (server, client, objects)
}

fn id(prefix: &str, number: usize) -> String {
    format!("{prefix}{number:02}")
}

/// `threads` conversations of two emails each.
fn mail(threads: usize) -> Objects {
    let emails = (0..threads * 2)
        .map(|n| json!({"id": id("e", n), "threadId": id("t", n / 2), "mailboxIds": {"inbox": true}, "keywords": {}}));
    let mut objects = Objects::with("Email", emails);
    let ids = |n: usize| [id("e", n * 2), id("e", n * 2 + 1)];
    objects.add("Thread", (0..threads).map(|n| json!({"id": id("t", n), "emailIds": ids(n)})));
    objects
}

fn ids(prefix: &str, count: usize) -> Vec<String> {
    (0..count).map(|n| id(prefix, n)).collect()
}

fn patched(objects: &Mutex<Objects>) -> usize {
    objects.lock().unwrap().types["Email"].values().filter(|e| e["patch"].is_object()).count()
}

#[tokio::test]
async fn large_changes_go_out_in_blocks() {
    let (_server, client, objects) = connect(mail(5)).await;
    client.set_keyword(&ids("e", 10), "$seen", true).await.unwrap();
    assert_eq!(patched(&objects), 10);
    assert_eq!(objects.lock().unwrap().requests.len(), 4, "blocks of 3");
    client.destroy_emails(&ids("e", 7)).await.unwrap();
    assert_eq!(objects.lock().unwrap().types["Email"].len(), 3);
}

#[tokio::test]
async fn a_change_that_stops_halfway_says_how_far_it_came() {
    // The connection fails after two blocks.
    let (_server, client, objects) = connect(mail(5)).await;
    objects.lock().unwrap().left = Some(2);
    let error = client.set_keyword(&ids("e", 10), "$seen", true).await.unwrap_err();
    let Error::PartlyDone { done, total, source } = error else { panic!("{error:?}") };
    assert_eq!((done, total), (6, 10));
    assert!(matches!(*source, Error::HttpStatus { status: 503, .. }), "{source:?}");
    assert_eq!(patched(&objects), 6);

    // It fails at once: nothing was done.
    let error = client.set_keyword(&ids("e", 10), "$seen", true).await.unwrap_err();
    assert!(matches!(error, Error::HttpStatus { .. }), "{error:?}");
}

#[tokio::test]
async fn refused_objects_do_not_stop_the_others() {
    let (_server, client, objects) = connect(mail(5)).await;
    objects.lock().unwrap().locked = vec![id("e", 1), id("e", 9)];
    let error = client.set_keyword(&ids("e", 10), "$seen", true).await.unwrap_err();
    assert!(matches!(&error, Error::PartlyDone { done: 8, total: 10, .. }), "{error:?}");
    assert_eq!(patched(&objects), 8);
    let error = client.destroy_emails(&ids("e", 10)).await.unwrap_err();
    assert!(matches!(&error, Error::PartlyDone { done: 8, total: 10, .. }), "{error:?}");
    let error = client.destroy_emails(&[id("e", 1)]).await.unwrap_err();
    assert!(matches!(&error, Error::Jmap { kind, .. } if kind == "forbidden"), "{error:?}");
}

#[tokio::test]
async fn conversations_with_many_emails_come_whole() {
    let (_server, client, objects) = connect(mail(6)).await;
    // Few enough conversations for one request, but not their emails.
    let members = client.thread_members(&ids("t", 3)).await.unwrap();
    assert_eq!(members.iter().map(|e| e.id.clone()).collect::<Vec<_>>(), ids("e", 6));
    assert_eq!(client.thread_members(&ids("t", 6)).await.unwrap().len(), 12);
    // A small one still takes a single request.
    let before = objects.lock().unwrap().requests.len();
    assert_eq!(client.thread_emails("t01").await.unwrap().len(), 2);
    assert_eq!(objects.lock().unwrap().requests.len(), before + 1);
    assert_eq!(client.emails_with_bodies(&ids("e", 9)).await.unwrap().len(), 9);
}

#[tokio::test]
async fn long_lists_come_in_several_pages() {
    let (_server, client, _) = connect(mail(6)).await;
    let page = client.query_page(json!({}), 0, 10).await.unwrap();
    assert_eq!(page.emails.iter().map(|e| e.id.clone()).collect::<Vec<_>>(), ids("e", 10));
    assert_eq!((page.position, page.total, page.thread_sizes.len()), (0, Some(12), 5));
    // The list ends before the page does.
    let page = client.query_page(json!({}), 2, 50).await.unwrap();
    assert_eq!((page.emails.len(), page.position), (10, 2));
    // The server allows fewer ids at once than Kastell asks for.
    assert_eq!(client.email_ids(json!({})).await.unwrap(), ids("e", 12));
}

#[tokio::test]
async fn changes_are_asked_for_in_steps_the_server_can_answer() {
    let (_server, client, _) = connect(mail(6)).await;
    let changes = client.email_changes("0", 500).await.unwrap();
    assert_eq!((changes.changed.len(), changes.has_more), (GET, true));
    assert_eq!(client.email_changes("8", 500).await.unwrap().changed.len(), 4);
}

#[tokio::test]
async fn the_first_sync_finds_everything() {
    let object = |n: usize| json!({"id": id("x", n), "name": "x", "@type": "File", "title": "x"});
    for count in [2, GET, 11] {
        let mut objects = Objects::default();
        for data_type in ["ContactCard", "CalendarEvent", "FileNode"] {
            objects.add(data_type, (0..count).map(object));
        }
        let (_server, client, objects) = connect(objects).await;
        let (state, contacts) = client.all_contacts().await.unwrap();
        assert_eq!((state.as_str(), contacts.len()), ("s1", count));
        assert_eq!(client.all_events().await.unwrap().1.len(), count);
        assert_eq!(client.all_files().await.unwrap().0.len(), count);
        if count < GET {
            assert_eq!(objects.lock().unwrap().requests.len(), 3, "one request each");
        }
    }
}
