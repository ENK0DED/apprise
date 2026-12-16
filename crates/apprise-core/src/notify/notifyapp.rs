//! Notify! device and group pushes.
use crate::error::NotifyError;
use crate::notify::{APP_ID, Notify, NotifyContext, ServiceDetails, build_client, service_base};
use crate::utils::parse::{ParsedUrl, parse_bool, unquote};
use async_trait::async_trait;
use serde_json::{Value, json};

pub struct NotifyApp {
  device: String,
  token: String,
  thread: Option<String>,
  urgent: bool,
  image: bool,
  verify_certificate: bool,
  tags: Vec<String>,
}
impl NotifyApp {
  pub fn from_url(url: &ParsedUrl) -> Option<Self> {
    let device = url.host.clone()?;
    if !super::incident::is_key(&device) {
      return None;
    }
    let token = url.get("token").filter(|s| !s.is_empty()).map(unquote).or_else(|| url.path_parts.first().cloned())?;
    Some(Self {
      device,
      token: crate::utils::qsd::validate_token(&token)?,
      thread: url.get("thread").filter(|s| !s.is_empty()).map(unquote),
      urgent: url.get("urgent").is_some_and(parse_bool),
      image: url.get("image").is_none_or(parse_bool),
      verify_certificate: url.verify_certificate(),
      tags: url.tags(),
    })
  }
  pub fn static_details() -> ServiceDetails {
    ServiceDetails {
      service_name: "Notify!",
      service_url: Some("https://getnotifyapp.com/"),
      setup_url: Some("https://appriseit.com/services/notifyapp/"),
      protocols: vec!["notifyapp"],
      description: "Send push notifications to a device or group.",
      attachment_support: false,
    }
  }
}
#[async_trait]
impl Notify for NotifyApp {
  fn schemas(&self) -> &[&str] {
    &["notifyapp"]
  }
  fn service_name(&self) -> &str {
    "Notify!"
  }
  fn details(&self) -> ServiceDetails {
    Self::static_details()
  }
  fn tags(&self) -> Vec<String> {
    self.tags.clone()
  }
  fn title_maxlen(&self) -> usize {
    2048
  }
  fn body_maxlen(&self) -> usize {
    16384
  }
  fn url_identifier(&self) -> Option<Vec<String>> {
    Some(vec!["notifyapp".into(), self.device.clone(), self.token.clone()])
  }
  async fn send(&self, ctx: &NotifyContext) -> Result<bool, NotifyError> {
    let mut payload = json!({"text":ctx.body});
    if !ctx.title.is_empty() {
      payload["title"] = json!(ctx.title);
    }
    if self.image
      && let Some(icon) = ctx.image_url(crate::asset::NotifyImageSize::Xy128)
    {
      payload["iconUrl"] = json!(icon);
    }
    if let Some(thread) = &self.thread {
      payload["groupType"] = json!(thread);
    }
    if self.urgent {
      payload["timeSensitive"] = json!(true);
    }
    let endpoint = format!("{}/notify-json/{}", service_base("https://push.getnotifyapp.com"), self.device);
    let client = build_client(self.verify_certificate)?;
    crate::notify::throttle().await;
    let result =
      client.post(endpoint).query(&[("token", &self.token)]).header("User-Agent", APP_ID).header("Accept", "application/json").json(&payload).send().await;
    let Ok(response) = result else {
      tracing::warn!("Connection error sending Notify! notification.");
      return Ok(false);
    };
    if response.status() != 200 {
      tracing::warn!("Notify! returned {}", response.status());
      return Ok(false);
    }
    let content = response.json::<Value>().await.unwrap_or_default();
    let failed = content["failureCount"].as_u64().unwrap_or_default();
    if failed > 0 {
      tracing::warn!("Notify! could not reach {failed} devices.");
    }
    Ok(failed == 0 || content["successCount"].as_u64().unwrap_or_default() > 0)
  }
}
#[cfg(test)]
mod tests {
  use super::*;
  use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{body_json, path, query_param},
  };
  #[tokio::test]
  async fn group_results() {
    let svc = crate::notify::registry::from_url("https://push.getnotifyapp.com/notify-group/Dev_1?token=Abc%20X&urgent=yes&image=no&thread=backups").unwrap();
    for (ok, expected) in [(0, false), (1, true)] {
      let server = MockServer::start().await;
      Mock::given(path("/notify-json/Dev_1"))
        .and(query_param("token", "Abc X"))
        .and(body_json(json!({"title":"job","text":"done","timeSensitive":true,"groupType":"backups"})))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"failureCount":1,"successCount":ok})))
        .expect(1)
        .mount(&server)
        .await;
      let ctx = NotifyContext { title: "job".into(), body: "done".into(), ..Default::default() };
      assert_eq!(super::super::with_test_base(server.uri(), svc.send(&ctx)).await.unwrap(), expected);
    }
  }
}
