//! Send Markdown notifications with NextMsg.
use super::http_delivery::*;

pub struct NextMsg {
  token: String,
  channels: Vec<String>,
  verify: bool,
  tags: Vec<String>,
}
impl NextMsg {
  pub fn from_url(url: &ParsedUrl) -> Option<Self> {
    let token = arg(url, "key").or_else(|| url.host.clone())?.to_ascii_lowercase();
    let secret = token.strip_prefix("nextmsg_live_")?;
    if secret.len() != 48 || !secret.bytes().all(|b| b.is_ascii_hexdigit()) {
      return None;
    }
    let mut parts = url.path_parts.clone();
    parts.extend(arg(url, "channel"));
    let mut channels = targets(url, &parts);
    if channels.is_empty() {
      channels.push(String::new());
    } else {
      channels.retain(|s| key(s) && s.len() <= 32);
    }

    Some(Self { token, channels, verify: url.verify_certificate(), tags: url.tags() })
  }
  pub fn static_details() -> ServiceDetails {
    ServiceDetails {
      service_name: "NextMsg",
      service_url: Some("https://nextmsg.app/"),
      setup_url: Some("https://appriseit.com/services/nextmsg/"),
      protocols: vec!["nextmsg"],
      description: "Send Markdown notifications with NextMsg.",
      attachment_support: false,
    }
  }
}

#[async_trait]
impl Notify for NextMsg {
  fn schemas(&self) -> &[&str] {
    &["nextmsg"]
  }
  fn service_name(&self) -> &str {
    "NextMsg"
  }
  fn details(&self) -> ServiceDetails {
    Self::static_details()
  }
  fn tags(&self) -> Vec<String> {
    self.tags.clone()
  }
  fn body_maxlen(&self) -> usize {
    640
  }
  fn title_maxlen(&self) -> usize {
    120
  }
  fn request_rate_per_sec(&self) -> f64 {
    0.1
  }
  fn overflow_buffer(&self) -> i64 {
    5
  }
  fn overflow_amalgamate_title(&self) -> bool {
    true
  }
  fn notify_format(&self) -> crate::types::NotifyFormat {
    crate::types::NotifyFormat::Markdown
  }
  fn url_identifier(&self) -> Option<Vec<String>> {
    Some(vec!["nextmsg".into(), self.token.clone()])
  }

  fn has_dialect(&self) -> bool {
    true
  }
  fn dialect_convert(&self, body: &str, format: &crate::types::NotifyFormat) -> String {
    if *format != crate::types::NotifyFormat::Markdown {
      return body.to_owned();
    }
    let mut chars = body.chars().peekable();
    let mut out = String::new();
    while let Some(c) = chars.next() {
      if c == '\\'
        && let Some(&next) = chars.peek()
        && next.is_ascii_punctuation()
      {
        if "*~`\\".contains(next) {
          out.push(c);
        }
        chars.next();
        out.push(next);
      } else {
        out.push(c);
      }
    }
    out
  }

  async fn send(&self, ctx: &NotifyContext) -> Result<bool, NotifyError> {
    let client = build_client(self.verify)?;

    let mut message = String::new();
    if !ctx.title.is_empty() {
      message.push_str("**");
      for c in ctx.title.chars() {
        if "*~`\\".contains(c) {
          message.push('\\');
        }
        message.push(c);
      }
      message.push_str("**\n");
    }
    message.push_str(&ctx.body);
    let mut ok = !self.channels.is_empty();
    for id in self.channels.iter().filter(|s| pending(s)) {
      let mut data = json!({"message":message});
      if !id.is_empty() {
        data["channel"] = json!(id.to_ascii_lowercase());
      }
      let req = client.post(format!("{}/v1/send", service_base("https://api.nextmsg.app"))).bearer_auth(&self.token).header("User-Agent", APP_ID).json(&data);
      ok &= record(id, request(req, &[200]).await.is_some());
    }
    Ok(ok)
  }
}
