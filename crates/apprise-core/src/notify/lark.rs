use crate::error::NotifyError;
use crate::notify::{APP_ID, Notify, NotifyContext, ServiceDetails, build_client, service_base};
use crate::types::NotifyFormat;
use crate::utils::parse::ParsedUrl;
use async_trait::async_trait;
use serde_json::json;

/// Lark bot webhook: `lark://{token}`.
pub struct Lark {
  token: String,
  verify_certificate: bool,
  tags: Vec<String>,
}

impl Lark {
  pub fn from_url(url: &ParsedUrl) -> Option<Self> {
    // Native https://open.larksuite.com/open-apis/bot/v2/hook/{token} URLs
    // arrive here already rewritten by the registry as lark://{token}
    let token = url.get("token").filter(|t| !t.is_empty()).map(str::to_string).or_else(|| url.host.clone()).unwrap_or_default();
    if token.is_empty() || !token.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
      tracing::warn!("The Lark Bot Token specified is invalid.");
      return None;
    }
    Some(Self { token, verify_certificate: url.verify_certificate(), tags: url.tags() })
  }
  pub fn static_details() -> ServiceDetails {
    ServiceDetails {
      service_name: "Lark (Feishu)",
      service_url: Some("https://open.larksuite.com/"),
      setup_url: Some("https://appriseit.com/services/lark/"),
      protocols: vec!["lark"],
      description: "Send via Lark (Feishu international) webhooks.",
      attachment_support: false,
    }
  }
}

/// Both webhook APIs can refuse a payload with HTTP 200. Older endpoints
/// return plain text or omit the application-level status entirely.
pub(super) async fn accepted(response: reqwest::Response) -> bool {
  use serde_json::Value;
  let content = response.json::<Value>().await.unwrap_or_default();
  match &content["code"] {
    Value::Null => true,
    Value::Bool(v) => !*v,
    Value::Number(n) => n.as_f64() == Some(0.0),
    Value::String(s) => s.is_empty(),
    Value::Array(a) => a.is_empty(),
    Value::Object(o) => o.is_empty(),
  }
}

/// Lark and Feishu use the same cards but different plain-text line endings.
pub(super) fn payload(ctx: &NotifyContext, separator: &str) -> serde_json::Value {
  use crate::types::NotifyType;
  if ctx.body_format == NotifyFormat::Markdown {
    let color = match ctx.notify_type {
      NotifyType::Info => "blue",
      NotifyType::Warning => "orange",
      NotifyType::Success => "green",
      NotifyType::Failure => "red",
    };
    let title = if ctx.title.is_empty() { &ctx.asset.app_desc } else { &ctx.title };
    json!({"msg_type":"interactive","card":{"config":{"wide_screen_mode":true},"header":{"title":{"tag":"plain_text","content":title},"template":color},"elements":[{"tag":"div","text":{"tag":"lark_md","content":ctx.body}}]}})
  } else {
    let text = if ctx.title.is_empty() { ctx.body.clone() } else { format!("{}{separator}{}", ctx.title, ctx.body) };
    json!({"msg_type":"text","content":{"text":text}})
  }
}

#[async_trait]
impl Notify for Lark {
  fn schemas(&self) -> &[&str] {
    &["lark"]
  }
  fn service_name(&self) -> &str {
    "Lark (Feishu)"
  }
  fn details(&self) -> ServiceDetails {
    Self::static_details()
  }
  fn tags(&self) -> Vec<String> {
    self.tags.clone()
  }
  fn notify_formats(&self) -> Vec<NotifyFormat> {
    vec![NotifyFormat::Text, NotifyFormat::Markdown]
  }
  fn body_maxlen(&self) -> usize {
    19985
  }
  /// The title is sent on the first line of the text
  fn overflow_amalgamate_title(&self) -> bool {
    true
  }
  async fn send(&self, ctx: &NotifyContext) -> Result<bool, NotifyError> {
    let url = format!("{}/open-apis/bot/v2/hook/{}", service_base("https://open.larksuite.com"), self.token);
    let payload = payload(ctx, "\n");
    let client = build_client(self.verify_certificate)?;
    // Upstream calls throttle() twice here, which makes every send wait the
    // full 5.5s; once is enough
    crate::notify::throttle().await;
    let resp = client.post(&url).header("User-Agent", APP_ID).json(&payload).send().await?;
    let status = resp.status();
    if status == reqwest::StatusCode::OK {
      if !super::lark::accepted(resp).await {
        tracing::warn!("{} rejected the notification.", self.service_name());
        return Ok(false);
      }
      tracing::info!("Lark notification sent successfully.");
      Ok(true)
    } else {
      tracing::warn!("Lark notification failed: {}", status.as_u16());
      Err(NotifyError::ServiceError { status: status.as_u16(), body: resp.text().await.unwrap_or_default() })
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::notify::registry::from_url;
  use wiremock::matchers::{body_json, header, method, path};
  use wiremock::{Mock, MockServer, ResponseTemplate};

  fn parse_lark(url: &str) -> Option<Lark> {
    ParsedUrl::parse(url).and_then(|p| Lark::from_url(&p))
  }

  #[test]
  fn markdown_card() {
    let ctx =
      NotifyContext { body_format: NotifyFormat::Markdown, body: "**alert**".into(), notify_type: crate::types::NotifyType::Failure, ..Default::default() };
    let data = payload(&ctx, "\n");
    assert_eq!(data["card"]["header"]["title"]["content"], ctx.asset.app_desc);
    assert_eq!(data["card"]["header"]["template"], "red");
    assert_eq!(data["card"]["elements"][0]["text"], json!({"tag":"lark_md","content":"**alert**"}));
  }

  #[test]
  fn test_invalid_urls() {
    let urls = vec![
      "lark://",
      "lark://:@/",
      "lark://abc_def",
      "lark://?token=a.b",
      // Native URLs must end with the token
      "https://open.larksuite.com/open-apis/bot/v2/hook/",
      "https://open.larksuite.com/open-apis/bot/v2/hook/abcd-1234/",
      "https://open.larksuite.com/open-apis/bot/v2/hook/abcd-1234?x=y",
      "https://open.larksuite.com/other/abcd-1234",
    ];
    for url in &urls {
      assert!(from_url(url).is_none(), "Should not parse: {url}");
    }
  }

  #[test]
  fn test_valid_urls() {
    let a80 = format!("lark://{}", "a".repeat(80));
    let urls = vec![
      "lark://abcd-1234",
      "lark://?token=abcd-1234",
      "https://open.larksuite.com/open-apis/bot/v2/hook/abcd-1234",
      "HTTPS://OPEN.LARKSUITE.COM/open-apis/bot/v2/hook/abcd-1234",
      &a80,
    ];
    for url in &urls {
      assert!(from_url(url).is_some(), "Should parse: {url}");
    }
  }

  #[test]
  fn test_from_url_token() {
    assert_eq!(parse_lark("lark://abcd-1234").unwrap().token, "abcd-1234");
    assert_eq!(parse_lark("lark://host?token=abcd-1234").unwrap().token, "abcd-1234");
    assert_eq!(from_url("https://open.larksuite.com/open-apis/bot/v2/hook/abcd-1234").unwrap().service_name(), "Lark (Feishu)");
  }

  #[test]
  fn test_service_details() {
    let details = Lark::static_details();
    assert_eq!(details.service_name, "Lark (Feishu)");
    assert_eq!(details.protocols, vec!["lark"]);
    assert_eq!(from_url("lark://abcd-1234").unwrap().body_maxlen(), 19985);
    assert!(from_url("lark://abcd-1234").unwrap().overflow_amalgamate_title());
  }

  async fn send_expecting(ctx: &NotifyContext, text: &str) {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
      .and(path("/open-apis/bot/v2/hook/abcd-1234"))
      .and(header("Content-Type", "application/json"))
      .and(body_json(json!({ "msg_type": "text", "content": { "text": text } })))
      .respond_with(ResponseTemplate::new(200))
      .expect(1)
      .mount(&server)
      .await;
    let svc = from_url("lark://abcd-1234").unwrap();
    assert!(crate::notify::with_test_base(server.uri(), svc.send(ctx)).await.unwrap());
  }

  #[tokio::test]
  async fn test_send() {
    send_expecting(&NotifyContext { title: "T".into(), body: "B".into(), ..Default::default() }, "T\nB").await;
    send_expecting(&NotifyContext { body: "B".into(), ..Default::default() }, "B").await;
  }

  #[tokio::test]
  async fn response_code() {
    for url in ["lark://abcd-1234", "feishu://token"] {
      let svc = from_url(url).unwrap();
      for (body, ok) in [(r#"{"code":9499,"msg":"Bad Request"}"#, false), (r#"{"code":0}"#, true), (r#"{"StatusCode":0}"#, true), ("ok", true)] {
        let server = MockServer::start().await;
        Mock::given(method("POST")).respond_with(ResponseTemplate::new(200).set_body_string(body)).expect(1).mount(&server).await;
        let ctx = NotifyContext { body_format: NotifyFormat::Markdown, body: "**alert**".into(), ..Default::default() };
        assert_eq!(crate::notify::with_test_base(server.uri(), svc.send(&ctx)).await.unwrap(), ok);
      }
    }
  }

  #[tokio::test]
  async fn test_send_failure() {
    for code in [500, 999] {
      let server = MockServer::start().await;
      Mock::given(method("POST")).and(path("/open-apis/bot/v2/hook/abcd-1234")).respond_with(ResponseTemplate::new(code)).expect(1).mount(&server).await;
      let svc = from_url("lark://abcd-1234").unwrap();
      let ctx = NotifyContext { body: "B".into(), ..Default::default() };
      assert!(crate::notify::with_test_base(server.uri(), svc.send(&ctx)).await.is_err());
    }
  }
}
