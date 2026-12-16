//! Send a notification to a hook2push endpoint.
use super::http_delivery::*;

pub struct Hook2Push {
  token: String,
  secret: Option<String>,
  click: Option<String>,
  urgent: bool,
  verify: bool,
  tags: Vec<String>,
}

impl Hook2Push {
  pub fn from_url(url: &ParsedUrl) -> Option<Self> {
    let token = arg(url, "token").or_else(|| url.host.clone())?.to_ascii_lowercase();
    if token.len() != 32 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
      return None;
    }
    let secret = arg(url, "secret").or_else(|| url.user.clone());
    if secret.as_deref().is_some_and(|s| !compact_key(s)) {
      return None;
    }
    Some(Self {
      token,
      secret,
      click: arg(url, "click").map(|v| v.trim().to_owned()).filter(|v| !v.is_empty()),
      urgent: url.get("urgent").is_some_and(parse_bool),
      verify: url.verify_certificate(),
      tags: url.tags(),
    })
  }
  pub fn static_details() -> ServiceDetails {
    ServiceDetails {
      service_name: "hook2push",
      service_url: Some("https://hook2push.com/"),
      setup_url: Some("https://appriseit.com/services/hook2push/"),
      protocols: vec!["hook2push"],
      description: "Send a notification to a hook2push endpoint.",
      attachment_support: false,
    }
  }
}

#[async_trait]
impl Notify for Hook2Push {
  fn schemas(&self) -> &[&str] {
    &["hook2push"]
  }
  fn service_name(&self) -> &str {
    "hook2push"
  }
  fn details(&self) -> ServiceDetails {
    Self::static_details()
  }
  fn tags(&self) -> Vec<String> {
    self.tags.clone()
  }
  fn url_identifier(&self) -> Option<Vec<String>> {
    Some(vec!["hook2push".into(), self.token.clone(), self.secret.clone().unwrap_or_default()])
  }
  fn title_maxlen(&self) -> usize {
    120
  }
  fn body_maxlen(&self) -> usize {
    1000
  }
  async fn send(&self, ctx: &NotifyContext) -> Result<bool, NotifyError> {
    let url = format!("{}/h/{}", service_base("https://hook2push.com"), self.token);
    let mut req = build_client(self.verify)?.post(url).header("User-Agent", APP_ID).header("Accept", "application/json");
    if let Some(secret) = &self.secret {
      req = req.bearer_auth(secret);
    }
    let mut payload = json!({"body":ctx.body});
    if !ctx.title.is_empty() {
      payload["title"] = json!(ctx.title);
    }
    if let Some(click) = &self.click {
      payload["url"] = json!(click);
    }
    if self.urgent {
      payload["time_sensitive"] = json!(true);
    }
    let Some(reply) = response(req.json(&payload), &[200]).await else { return Ok(false) };
    if matches!(reply["status"].as_str(), Some("muted" | "held")) {
      tracing::info!("hook2push accepted the message without immediate delivery.");
    }
    Ok(true)
  }
}
