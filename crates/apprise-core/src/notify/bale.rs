//! Bale bot messages and uploads.
use crate::error::NotifyError;
use crate::notify::{Notify, NotifyContext, ServiceDetails, build_client, chat_upload, service_base};
use crate::utils::parse::ParsedUrl;
use async_trait::async_trait;
use reqwest::multipart::Form;
use serde_json::Value;

pub struct Bale {
  token: String,
  targets: Vec<String>,
  verify_certificate: bool,
  tags: Vec<String>,
}
fn chat_id(value: &str) -> Option<String> {
  let digits = value.trim_prefix('-');
  if !digits.is_empty() && digits.bytes().all(|c| c.is_ascii_digit()) {
    return Some(value.into());
  }
  let name = value.strip_prefix('@').or_else(|| value.strip_prefix("%40")).unwrap_or(value);
  (name.len() >= 2 && !name.as_bytes()[0].is_ascii_digit() && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')).then(|| format!("@{name}"))
}
impl Bale {
  pub fn from_url(url: &ParsedUrl) -> Option<Self> {
    let (token, entries) = super::bot::token_and_targets(url)?;
    let targets = entries
      .iter()
      .filter_map(|s| {
        chat_id(s).or_else(|| {
          tracing::warn!("Dropped an invalid Bale chat ID.");
          None
        })
      })
      .collect();
    Some(Self { token, targets, verify_certificate: url.verify_certificate(), tags: url.tags() })
  }
  pub fn static_details() -> ServiceDetails {
    ServiceDetails {
      service_name: "Bale",
      service_url: Some("https://bale.ai/"),
      setup_url: Some("https://appriseit.com/services/bale/"),
      protocols: vec!["bale"],
      description: "Send chat messages and files through a Bale bot.",
      attachment_support: true,
    }
  }
}
#[async_trait]
impl Notify for Bale {
  fn schemas(&self) -> &[&str] {
    &["bale"]
  }
  fn service_name(&self) -> &str {
    "Bale"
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
    4096
  }
  fn attachment_support(&self) -> bool {
    true
  }
  fn url_identifier(&self) -> Option<Vec<String>> {
    Some(vec!["bale".into(), self.token.clone()])
  }
  async fn send(&self, ctx: &NotifyContext) -> Result<bool, NotifyError> {
    let client = build_client(self.verify_certificate)?;
    let base = format!("{}/bot{}", service_base("https://tapi.bale.ai"), self.token);
    Ok(
      chat_upload::send(
        &self.targets,
        ctx,
        |target, attachment| {
          if let Some((i, a)) = attachment {
            let (method, field) = if a.mime_type.starts_with("image/") { ("sendPhoto", "photo") } else { ("sendDocument", "document") };
            client
              .post(format!("{base}/{method}"))
              .multipart(Form::new().text("chat_id", target.to_string()).part(field, chat_upload::file(a, &format!("file{i:02}.dat"))))
          } else {
            client.post(format!("{base}/sendMessage")).form(&[("chat_id", target), ("text", ctx.body.as_str())])
          }
        },
        async |r| r.status() == 200 && r.json::<Value>().await.unwrap_or_default()["ok"] != false,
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
    matchers::{body_string, body_string_contains, path},
  };
  #[tokio::test]
  async fn bot_token_and_upload() {
    let svc = crate::notify::registry::from_url("bale://123:00099999/news").unwrap();
    let server = MockServer::start().await;
    Mock::given(path("/bot123:00099999/sendMessage"))
      .and(body_string("chat_id=%40news&text=hi"))
      .respond_with(ResponseTemplate::new(200))
      .expect(1)
      .mount(&server)
      .await;
    Mock::given(path("/bot123:00099999/sendPhoto"))
      .and(body_string_contains("name=\"photo\""))
      .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"ok":false})))
      .expect(1)
      .mount(&server)
      .await;
    let ctx = NotifyContext {
      body: "hi".into(),
      attachments: vec![crate::notify::Attachment { name: "a.png".into(), data: vec![42], mime_type: "image/png".into() }],
      ..Default::default()
    };
    assert!(!crate::notify::with_test_base(server.uri(), svc.send(&ctx)).await.unwrap());
    assert_eq!(chat_id("-123").as_deref(), Some("-123"));
    assert!(chat_id("1name").is_none());
  }
}
