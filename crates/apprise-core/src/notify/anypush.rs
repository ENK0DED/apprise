//! Push notifications to an anypush channel.
use super::http_delivery::*;

pub struct Anypush {
  token: String,
  priority: String,
  click: Option<String>,
  verify: bool,
  tags: Vec<String>,
}
impl Anypush {
  pub fn from_url(url: &ParsedUrl) -> Option<Self> {
    let token = arg(url, "token").or_else(|| url.host.clone())?.to_ascii_lowercase();
    if !(24..=52).contains(&token.len()) || !token.bytes().all(|b| b.is_ascii_lowercase() || matches!(b, b'2'..=b'7')) {
      return None;
    }
    let priority = match choice(
      &arg(url, "priority").unwrap_or_else(|| "normal".into()),
      &["low", "min", "normal", "default", "moderate", "high", "max", "urgent", "emergency"],
    )? {
      "min" | "low" => "low",
      "" | "normal" | "default" | "moderate" => "normal",
      "high" | "max" | "urgent" | "emergency" => "high",
      _ => return None,
    }
    .to_owned();
    let click = url.get("url").filter(|v| !v.is_empty()).map(str::to_string);
    if let Some(v) = &click {
      let (scheme, rest) = v.split_once("://")?;
      if !matches!(scheme.to_ascii_lowercase().as_str(), "https" | "http") || rest.is_empty() || v.contains(char::is_whitespace) {
        return None;
      }
    }

    Some(Self { token, priority, click, verify: url.verify_certificate(), tags: url.tags() })
  }
  pub fn static_details() -> ServiceDetails {
    ServiceDetails {
      service_name: "anypush",
      service_url: Some("https://anypush.app/"),
      setup_url: Some("https://appriseit.com/services/anypush/"),
      protocols: vec!["anypush"],
      description: "Push notifications to an anypush channel.",
      attachment_support: false,
    }
  }
}

#[async_trait]
impl Notify for Anypush {
  fn schemas(&self) -> &[&str] {
    &["anypush"]
  }
  fn service_name(&self) -> &str {
    "anypush"
  }
  fn details(&self) -> ServiceDetails {
    Self::static_details()
  }
  fn tags(&self) -> Vec<String> {
    self.tags.clone()
  }
  fn body_maxlen(&self) -> usize {
    4096
  }
  fn title_maxlen(&self) -> usize {
    256
  }
  fn url_identifier(&self) -> Option<Vec<String>> {
    Some(vec!["anypush".into(), self.token.clone()])
  }

  async fn send(&self, ctx: &NotifyContext) -> Result<bool, NotifyError> {
    let client = build_client(self.verify)?;

    let mut body = json!({"message":ctx.body,"priority":self.priority});
    if !ctx.title.is_empty() {
      body["title"] = json!(ctx.title);
    }
    if let Some(url) = &self.click {
      body["url"] = json!(url);
    }
    let req = client
      .post(format!("{}/h/{}", service_base("https://anypush.app"), self.token))
      .header("User-Agent", concat!("anypush-apprise/", env!("CARGO_PKG_VERSION")))
      .header("Accept", "application/json")
      .header("Idempotency-Key", super::incident::retry_key("idempotency_key"))
      .json(&body);
    Ok(request(req, &[200, 202]).await.is_some())
  }
}
