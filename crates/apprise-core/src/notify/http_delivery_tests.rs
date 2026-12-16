//! Request-level parity tests. All network traffic is redirected to loopback.
use super::{Attachment, NotifyContext, registry::from_url, with_test_base};
use serde_json::{Value, json};
use wiremock::{
  Mock, MockServer, Request, ResponseTemplate,
  matchers::{any, path},
};

fn message() -> NotifyContext {
  NotifyContext { title: "Build".into(), body: "Finished".into(), ..Default::default() }
}
async fn send(url: &str, ctx: &NotifyContext, server: &MockServer) -> bool {
  let service = from_url(url).expect("fixture URL");
  with_test_base(server.uri(), service.send(ctx)).await.unwrap()
}
async fn one(url: &str, result: Value, ok: bool) -> Request {
  let server = MockServer::start().await;
  Mock::given(any()).respond_with(ResponseTemplate::new(200).set_body_json(result)).expect(1).mount(&server).await;
  assert_eq!(send(url, &message(), &server).await, ok, "{url}");
  server.received_requests().await.unwrap().remove(0)
}

#[tokio::test]
async fn push_payloads() {
  let r = one("anypush://aaaaaaaaaaaaaaaaaaaaaaaa?priority=m", json!({}), true).await;
  assert_eq!(r.body_json::<Value>().unwrap(), json!({"message":"Finished","title":"Build","priority":"low"}));
  assert!(r.headers.contains_key("idempotency-key"));
  let r = one("opush://%23AAAAAAAAAAAbbbbbbbbbb1?level=time&image=no", json!({}), true).await;
  assert_eq!(r.url.path(), "/c/AAAAAAAAAAAbbbbbbbbbb1");
  assert_eq!(r.body_json::<Value>().unwrap()["level"], "timeSensitive");
  let r = one("notifly://token/workflow/user?:count=1", json!({"data":{"acknowledged":false,"status":"processed"}}), false).await;
  assert_eq!(r.body_json::<Value>().unwrap()["to"]["subscriberId"], "user");
  assert_eq!(r.headers["authorization"], "ApiKey token");
  let r = one("wirepusher://abcde,fg123?priority=e", json!({"results":{"abcde":"success","fg123":"error"}}), false).await;
  assert!(String::from_utf8_lossy(&r.body).contains("priority=emergency"));
  let r = one(&format!("nextmsg://nextmsg_live_{}/Alerts", "a".repeat(48)), json!({}), true).await;
  assert_eq!(r.body_json::<Value>().unwrap(), json!({"message":"**Build**\nFinished","channel":"alerts"}));
}
#[tokio::test]
async fn chat_payloads() {
  let r = one("max://token/@123?preview=no&silent=yes", json!({"success":true}), true).await;
  assert!(r.url.query_pairs().any(|(k, v)| k == "user_id" && v == "123"));
  assert_eq!(r.body_json::<Value>().unwrap()["notify"], false);
  let r = one("vk://token-123/-123?preview=no", json!({"response":12}), true).await;
  assert_eq!(r.url.path(), "/method/messages.send");
  assert!(String::from_utf8_lossy(&r.body).contains("dont_parse_links=1"));
  let r = one("waha://key@host/+1%20(555)%20123-4567", json!({}), true).await;
  assert_eq!(r.body_json::<Value>().unwrap()["chatId"], "15551234567@c.us");
  let r = one("waha://host/%231203631234567890123", json!({}), true).await;
  assert_eq!(r.body_json::<Value>().unwrap()["chatId"], "1203631234567890123@g.us");
  let r = one("stoats://chat.example.com/token/channel?path=custom", json!({}), true).await;
  assert_eq!(r.url.path(), "/custom/channels/channel/messages");
  assert_eq!(r.headers["x-bot-token"], "token");
  let r = one("callmebot://key/+12125551234", json!("message queued"), true).await;
  assert_eq!(r.url.path(), "/whatsapp.php");
  one("callmebot://key/+12125551234", json!("apikey is invalid"), false).await;
  let r = one("callmemcp://2125551234", json!({"delivered":true}), true).await;
  assert_eq!(r.body_json::<Value>().unwrap()["from"], message().asset.app_id);
  one("schan://scx-42-key", json!({"code":42}), false).await;
  let r = one("schan://sctp42tkey", json!({"code":0}), true).await;
  assert_eq!(r.url.path(), "/send/sctp42tkey.send");
}

#[tokio::test]
async fn sms_batches_and_refusals() {
  let r = one("textbee://token/+12125551234?sim=2&batch=oops&to=15551234567,15557654321,abc", json!({"data":{"success":true}}), true).await;
  let data = r.body_json::<Value>().unwrap();
  assert_eq!(data["simSlotIndex"], 1);
  assert_eq!(data["recipients"], json!(["+12125551234", "15551234567", "15557654321"]));
  one("textbee://token/+12125551234", json!({"data":{"success":false}}), false).await;
  let server = MockServer::start().await;
  Mock::given(path("/api/v1/messages")).respond_with(ResponseTemplate::new(202)).expect(1).mount(&server).await;
  let url = "sparetext://user:pass@spt_test_key/+12125551234";
  assert!(send(url, &message(), &server).await);
  let req = server.received_requests().await.unwrap().remove(0);
  assert!(!req.headers.contains_key("authorization"));
  let mut ctx = message();
  ctx.attachments.push(Attachment { name: "pic.png".into(), mime_type: "image/png".into(), data: vec![] });
  assert!(!send(url, &ctx, &server).await);
}
#[tokio::test]
async fn router_stops_after_refusal() {
  let server = MockServer::start().await;
  for (p, reply) in [("/api/login", json!({"token":"session"})), ("/api/modems/status", json!([{"id":"1"},{"id":"2","primary":true}]))] {
    Mock::given(path(p)).respond_with(ResponseTemplate::new(200).set_body_json(json!({"success":true,"data":reply}))).expect(1).mount(&server).await;
  }
  Mock::given(path("/api/messages/actions/send")).respond_with(ResponseTemplate::new(401)).expect(1).mount(&server).await;
  assert!(!send("teltonika://user:pass@router/+15555550123/+15555550124", &message(), &server).await);
  assert_eq!(server.received_requests().await.unwrap()[2].body_json::<Value>().unwrap()["data"]["modem"], "2");
}
#[tokio::test]
async fn task_creation_and_note() {
  let server = MockServer::start().await;
  for p in ["/api/v1/projects/p/tasks/", "/api/v1/projects/p/tasks/abc/note"] {
    Mock::given(path(p)).respond_with(ResponseTemplate::new(200).set_body_json(json!({"item":[{"id":"abc"}]}))).expect(1).mount(&server).await;
  }
  assert!(send("taskade://token-123/p", &message(), &server).await);
  let r = one("vikunjas://token-123/%2342?priority=u&remind=30m%202h", json!({"id":123}), true).await;
  assert_eq!(r.url.path(), "/api/v1/projects/42/tasks");
  let data = r.body_json::<Value>().unwrap();
  assert_eq!(data["priority"], 4);
  assert_eq!(data["reminders"].as_array().unwrap().len(), 2);
  let r = one("vikunjas://token-123/42", json!({}), true).await;
  assert_eq!(r.url.path(), "/api/v1/tasks/42/comments");
}
#[tokio::test]
async fn print_job_response_and_transport() {
  for (url, uri, signature) in [
    ("ipp://printer", "ipp://printer:631/ipp/print", "%PDF-1.4"),
    ("cups://print.example.com/office", "ipp://print.example.com:631/printers/office", "Build\n\nFinished"),
    ("cupss://printer/office", "ipps://printer:631/printers/office", "Build\n\nFinished"),
  ] {
    let server = MockServer::start().await;
    Mock::given(any()).respond_with(ResponseTemplate::new(200).set_body_bytes(vec![1, 1, 0, 0, 0, 0, 0, 1, 3])).expect(1).mount(&server).await;
    assert!(send(url, &message(), &server).await);
    let r = server.received_requests().await.unwrap().remove(0);
    assert_eq!(r.headers["content-type"], "application/ipp");
    let text = String::from_utf8_lossy(&r.body);
    assert!(text.contains(uri));
    assert!(text.contains(signature));
  }
  one("ipp://printer", json!({}), false).await;
}

#[tokio::test]
async fn phone_and_webhook_responses() {
  let r = one("selfping://Abcdefghijklmnopqrstuv", json!({"remaining":1}), true).await;
  assert_eq!(r.url.path(), "/api/sms");
  assert_eq!(r.headers["authorization"], "Bearer Abcdefghijklmnopqrstuv");
  assert_eq!(r.body_json::<Value>().unwrap(), json!({"message":"Finished"}));
  let r =
    one("https://hook2push.com/h/ABCDEF0123456789ABCDEF0123456789?urgent=yes&secret=test&click=https%3A%2F%2Fexample.org", json!({"status":"held"}), true)
      .await;
  assert_eq!(r.url.path(), "/h/abcdef0123456789abcdef0123456789");
  assert_eq!(r.headers["authorization"], "Bearer test");
  assert_eq!(r.body_json::<Value>().unwrap(), json!({"title":"Build","body":"Finished","time_sensitive":true,"url":"https://example.org"}));
  let r = one("clawdcall://+15555550123?key=test&intro=Hello", json!({"status":true}), true).await;
  assert_eq!(r.url.query(), Some("conversionFlag=1"));
  let payload = r.body_json::<Value>().unwrap();
  assert_eq!(payload["target"], "+15555550123");
  assert_eq!(payload["raw"]["introMessage"], "Hello");
  assert!(payload["tasks"].as_str().unwrap().ends_with("\n\nFinished"));
  one("clawdcall://test/+15555550123", json!({"status":false}), false).await;
}

#[tokio::test]
async fn todoist_workspace_upload_and_comments() {
  let server = MockServer::start().await;
  for (action, reply) in [
    ("channels/getone", json!({"workspace_id":5})),
    ("threads/getone", json!({"workspace_id":5})),
    ("attachments/upload", json!({"attachment_id":"file1"})),
    ("threads/add", json!({})),
    ("comments/add", json!({})),
  ] {
    Mock::given(path(format!("/api/v1.0/{action}"))).respond_with(ResponseTemplate::new(200).set_body_json(reply)).expect(1).mount(&server).await;
  }
  let mut ctx = message();
  ctx.attachments.push(Attachment { name: "note.txt".into(), mime_type: "text/plain".into(), data: b"content".to_vec() });
  assert!(send("tdcomms://token-123/123456789ABCDEFG/+ABCDEFGHJKLMNPQR", &ctx, &server).await);
  let requests = server.received_requests().await.unwrap();
  assert_eq!(requests.len(), 5);
  let body = |action: &str| requests.iter().find(|r| r.url.path().ends_with(action)).unwrap().body_json::<Value>().unwrap();
  let thread = body("threads/add");
  assert_eq!(thread["title"], "Build");
  assert_eq!(thread["channel_id"], "123456789ABCDEFG");
  assert_eq!(thread["attachments"][0]["attachment_id"], "file1");
  let comment = body("comments/add");
  assert_eq!(comment["content"], "# Build\r\nFinished");
  assert_eq!(comment["attachments"], thread["attachments"]);
  assert_ne!(thread["id"], comment["id"]);
}

#[tokio::test]
async fn vikunja_caches_names_and_invalidates_rejected_projects() {
  use wiremock::matchers::method;
  let server = MockServer::start().await;
  Mock::given(method("GET"))
    .and(path("/api/v1/projects"))
    .respond_with(ResponseTemplate::new(200).set_body_json(json!([{"id":42,"title":"Büro"}])))
    .expect(2)
    .mount(&server)
    .await;
  let task = "/api/v1/projects/42/tasks";
  Mock::given(path(task)).respond_with(ResponseTemplate::new(404)).up_to_n_times(1).expect(1).mount(&server).await;
  Mock::given(path(task)).respond_with(ResponseTemplate::new(201).set_body_json(json!({"id":8}))).expect(2).mount(&server).await;
  let mut app = crate::Apprise::new();
  assert!(app.add("vikunjas://token-123@host/%23B%C3%9CRO"));
  for expected in [false, true, true] {
    assert_eq!(with_test_base(server.uri(), app.notify(&message())).await.is_success(), expected);
  }
}

#[tokio::test]
async fn clawdcall_retries_only_the_refused_number() {
  use wiremock::matchers::body_partial_json;
  let server = MockServer::start().await;
  for (target, status) in [("+15555550123", true), ("+15555550124", false), ("+15555550124", true)] {
    Mock::given(body_partial_json(json!({"target":target})))
      .respond_with(ResponseTemplate::new(200).set_body_json(json!({"status":status})))
      .up_to_n_times(1)
      .expect(1)
      .mount(&server)
      .await;
  }
  let mut app = crate::Apprise::new();
  assert!(app.add("clawdcall://test/+15555550123/+15555550124?retry=1&wait=0"));
  assert!(with_test_base(server.uri(), app.notify(&message())).await.is_success());
  assert_eq!(server.received_requests().await.unwrap().len(), 3);
}

#[tokio::test]
async fn todoist_reuses_post_id_and_requires_an_upload_id() {
  let server = MockServer::start().await;
  let url = "tdcomms://token-123/123456789ABCDEFG";
  for status in [500, 200] {
    Mock::given(path("/api/v1.0/threads/add"))
      .respond_with(ResponseTemplate::new(status).set_body_json(json!({})))
      .up_to_n_times(1)
      .expect(1)
      .mount(&server)
      .await;
  }
  let mut app = crate::Apprise::new();
  assert!(app.add(&format!("{url}?retry=1&wait=0")));
  assert!(with_test_base(server.uri(), app.notify(&message())).await.is_success());
  let requests = server.received_requests().await.unwrap();
  let first = requests[0].body_json::<Value>().unwrap();
  assert!(first["id"].is_string());
  assert_eq!(first["id"], requests[1].body_json::<Value>().unwrap()["id"]);
  server.reset().await;
  for (action, reply) in [("channels/getone", json!({"workspace_id":5})), ("attachments/upload", json!({}))] {
    Mock::given(path(format!("/api/v1.0/{action}"))).respond_with(ResponseTemplate::new(200).set_body_json(reply)).expect(1).mount(&server).await;
  }
  let mut ctx = message();
  ctx.attachments.push(Attachment { name: "note.txt".into(), mime_type: "text/plain".into(), data: b"same content".to_vec() });
  assert!(!send(url, &ctx, &server).await);
  assert_eq!(server.received_requests().await.unwrap().len(), 2);
}

#[tokio::test]
async fn shared_attachment_reaches_both_destinations_intact() {
  let server = MockServer::start().await;
  Mock::given(any()).respond_with(ResponseTemplate::new(200)).expect(2).mount(&server).await;
  let mut app = crate::Apprise::new();
  for suffix in ["first", "second"] {
    assert!(app.add(&format!("json://{}/{suffix}", server.address())));
  }
  let mut ctx = message();
  ctx.attachments.push(Attachment { name: "note.txt".into(), mime_type: "text/plain".into(), data: b"hello".to_vec() });
  assert!(app.notify(&ctx).await.is_success());
  for request in server.received_requests().await.unwrap() {
    assert_eq!(request.body_json::<Value>().unwrap()["attachments"], json!([{"filename":"note.txt","base64":"aGVsbG8=","mimetype":"text/plain"}]));
  }
}

#[tokio::test]
async fn jira_and_opsgenie_send_the_same_priority_extremes() {
  let server = MockServer::start().await;
  Mock::given(any()).respond_with(ResponseTemplate::new(202).set_body_json(json!({"requestId":"abc"}))).expect(4).mount(&server).await;
  for schema in ["jira", "opsgenie"] {
    for (name, expected) in [("emergency", "P1"), ("low", "P5")] {
      let url = format!("{schema}://apikey/@user?action=new&priority={name}");
      assert!(send(&url, &message(), &server).await);
      let posted = server.received_requests().await.unwrap().pop().unwrap().body_json::<Value>().unwrap();
      assert_eq!(posted["priority"], expected);
    }
  }
}
