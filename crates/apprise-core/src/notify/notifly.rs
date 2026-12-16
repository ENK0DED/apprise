//! Trigger a Notifly workflow for each subscriber.
use super::http_delivery::*;

pub struct Notifly {
  token: String,
  workflow: String,
  subscribers: Vec<String>,
  extras: Value,
  verify: bool,
  tags: Vec<String>,
}
impl Notifly {
  pub fn from_url(url: &ParsedUrl) -> Option<Self> {
    let token = url.host.clone()?;
    let workflow = url.path_parts.first()?.clone();
    let subscribers = targets(url, &url.path_parts[1..]);
    let mut extras = json!({});
    for (k, v) in &url.qsd_colon {
      extras[unquote(k)] = json!(unquote(v));
    }

    Some(Self { token, workflow, subscribers, extras, verify: url.verify_certificate(), tags: url.tags() })
  }
  pub fn static_details() -> ServiceDetails {
    ServiceDetails {
      service_name: "Notifly",
      service_url: Some("https://notifly.io"),
      setup_url: Some("https://appriseit.com/services/notifly/"),
      protocols: vec!["notifly"],
      description: "Trigger a Notifly workflow for each subscriber.",
      attachment_support: false,
    }
  }
}

#[async_trait]
impl Notify for Notifly {
  fn schemas(&self) -> &[&str] {
    &["notifly"]
  }
  fn service_name(&self) -> &str {
    "Notifly"
  }
  fn details(&self) -> ServiceDetails {
    Self::static_details()
  }
  fn tags(&self) -> Vec<String> {
    self.tags.clone()
  }

  fn url_identifier(&self) -> Option<Vec<String>> {
    Some(vec!["notifly".into(), self.token.clone(), self.workflow.clone()])
  }

  async fn send(&self, ctx: &NotifyContext) -> Result<bool, NotifyError> {
    let client = build_client(self.verify)?;

    let mut data = json!({"title":ctx.title,"body":ctx.body,"type":ctx.notify_type.to_string()});
    if let Some(extra) = self.extras.as_object() {
      for (k, v) in extra {
        data[k] = v.clone();
      }
    }
    let mut ok = !self.subscribers.is_empty();
    for id in self.subscribers.iter().filter(|s| pending(s)) {
      let req = client
        .post(format!("{}/v1/events/trigger", service_base("https://api.notifly.io")))
        .header("Authorization", format!("ApiKey {}", self.token))
        .header("Idempotency-Key", super::incident::retry_key(&format!("idempotency:{id}")))
        .header("User-Agent", APP_ID)
        .header("Accept", "application/json")
        .json(&json!({"name":self.workflow,"to":{"subscriberId":id},"payload":data}));
      ok &= record(
        id,
        response(req, &[200, 201]).await.is_some_and(|r| !r["data"].is_object() || (r["data"]["acknowledged"] == true && r["data"]["status"] == "processed")),
      );
    }
    Ok(ok)
  }
}
