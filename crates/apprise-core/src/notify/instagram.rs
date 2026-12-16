//! Instagram direct messages via Instagram Login or Facebook Login.
use crate::error::NotifyError;
use crate::notify::{Notify, NotifyContext, ServiceDetails, build_client, chat_upload, service_base};
use crate::utils::{
  email::parse_list,
  parse::{ParsedUrl, unquote},
};
use async_trait::async_trait;
use reqwest::multipart::Form;
use serde_json::json;

pub struct Instagram {
  token: String,
  targets: Vec<String>,
  verify_certificate: bool,
  tags: Vec<String>,
}
impl Instagram {
  pub fn from_url(url: &ParsedUrl) -> Option<Self> {
    let mut entries = url.path_parts.clone();
    let token = if let Some(token) = url.get("token").filter(|s| !s.is_empty()) {
      entries.extend(url.host.clone());
      unquote(token)
    } else {
      url.host.clone()?
    };
    if !super::incident::is_key(&token) {
      return None;
    }
    if let Some(to) = url.get("to") {
      entries.extend(parse_list(&[to]).iter().map(|s| unquote(s)));
    }
    let targets = parse_list(&entries)
      .into_iter()
      .filter(|s| {
        let valid = s.bytes().all(|c| c.is_ascii_digit());
        if !valid {
          tracing::warn!("Dropped an invalid Instagram user ID.");
        }
        valid
      })
      .collect();
    Some(Self { token, targets, verify_certificate: url.verify_certificate(), tags: url.tags() })
  }
  fn base(&self) -> &'static str {
    if self.token.starts_with("EAA") { "https://graph.facebook.com" } else { "https://graph.instagram.com" }
  }
  pub fn static_details() -> ServiceDetails {
    ServiceDetails {
      service_name: "Instagram",
      service_url: Some("https://www.instagram.com/"),
      setup_url: Some("https://appriseit.com/services/instagram/"),
      protocols: vec!["instagram"],
      description: "Send direct messages and media to Instagram users.",
      attachment_support: true,
    }
  }
}
#[async_trait]
impl Notify for Instagram {
  fn schemas(&self) -> &[&str] {
    &["instagram"]
  }
  fn service_name(&self) -> &str {
    "Instagram"
  }
  fn details(&self) -> ServiceDetails {
    Self::static_details()
  }
  fn tags(&self) -> Vec<String> {
    self.tags.clone()
  }
  fn title_maxlen(&self) -> usize {
    0
  }
  fn body_maxlen(&self) -> usize {
    1000
  }
  fn request_rate_per_sec(&self) -> f64 {
    0.2
  }
  fn attachment_support(&self) -> bool {
    true
  }
  fn url_identifier(&self) -> Option<Vec<String>> {
    Some(vec!["instagram".into(), self.token.clone()])
  }
  async fn send(&self, ctx: &NotifyContext) -> Result<bool, NotifyError> {
    let client = build_client(self.verify_certificate)?;
    let url = format!("{}/v26.0/me/messages", service_base(self.base()));
    Ok(
      chat_upload::send(
        &self.targets,
        ctx,
        |target, attachment| {
          let req = client.post(&url).bearer_auth(&self.token).header("Accept", "application/json");
          let recipient = json!({"id":target});
          if let Some((_, a)) = attachment {
            let kind = match a.mime_type.split_once('/') {
              Some((kind @ ("image" | "audio" | "video"), _)) => kind,
              _ => "file",
            };
            let message = json!({"attachment":{"type":kind,"payload":{}}});
            req.multipart(
              Form::new()
                .text("recipient", recipient.to_string())
                .text("message", message.to_string())
                .part("filedata", chat_upload::file(a, "attachment.dat")),
            )
          } else {
            req.json(&json!({"recipient":recipient,"message":{"text":ctx.body}}))
          }
        },
        async |r| r.status() == 200,
      )
      .await,
    )
  }
}
#[cfg(test)]
mod tests {
  use super::*;
  use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{body_json, body_string_contains, header, path},
  };
  #[tokio::test]
  async fn retries_only_failed_recipients() {
    let server = MockServer::start().await;
    Mock::given(path("/v26.0/me/messages"))
      .and(wiremock::matchers::body_partial_json(json!({"recipient":{"id":"43"}})))
      .respond_with(ResponseTemplate::new(503))
      .up_to_n_times(1)
      .with_priority(1)
      .mount(&server)
      .await;
    Mock::given(path("/v26.0/me/messages")).respond_with(ResponseTemplate::new(200)).mount(&server).await;
    let mut app = crate::Apprise::new();
    assert!(app.add("instagram://IG_test/42/43?retry=1&wait=0"));
    let ctx = NotifyContext { body: "hello".into(), ..Default::default() };
    assert!(crate::notify::with_test_base(server.uri(), app.notify(&ctx)).await.is_success());
    let ids: Vec<_> =
      server.received_requests().await.unwrap().iter().map(|r| r.body_json::<serde_json::Value>().unwrap()["recipient"]["id"].clone()).collect();
    assert_eq!(ids, vec![json!("42"), json!("43"), json!("43")]);
  }

  #[tokio::test]
  async fn sends_text_and_video() {
    let svc = Instagram::from_url(&ParsedUrl::parse("instagram://42/bad?token=EAA_test&to=42").unwrap()).unwrap();
    assert_eq!(svc.base(), "https://graph.facebook.com");
    let server = MockServer::start().await;
    Mock::given(path("/v26.0/me/messages"))
      .and(header("Authorization", "Bearer EAA_test"))
      .and(body_json(json!({"recipient":{"id":"42"},"message":{"text":"hi"}})))
      .respond_with(ResponseTemplate::new(200))
      .expect(1)
      .mount(&server)
      .await;
    Mock::given(body_string_contains("name=\"filedata\""))
      .and(body_string_contains("\"type\":\"video\""))
      .respond_with(ResponseTemplate::new(200))
      .expect(1)
      .mount(&server)
      .await;
    let ctx = NotifyContext {
      body: "hi".into(),
      attachments: vec![crate::notify::Attachment { name: "a.mp4".into(), data: vec![42], mime_type: "video/mp4".into() }],
      ..Default::default()
    };
    assert!(crate::notify::with_test_base(server.uri(), svc.send(&ctx)).await.unwrap());
  }
}
