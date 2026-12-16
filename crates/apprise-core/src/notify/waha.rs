//! Send WhatsApp messages through WAHA.
use super::http_delivery::*;
use base64::Engine;
pub struct Waha {
  endpoint: String,
  token: Option<String>,
  session: String,
  preview: bool,
  chats: Vec<String>,
  verify: bool,
  tags: Vec<String>,
}
impl Waha {
  pub fn from_url(url: &ParsedUrl) -> Option<Self> {
    url.verified_host()?;
    let endpoint = url.base_url(url.is_secure());
    let token = arg(url, "apikey").or_else(|| url.user.clone());
    if token.as_ref().is_some_and(|s| s.trim().is_empty()) {
      return None;
    }
    let session = arg(url, "session").unwrap_or_else(|| "default".into());
    if session.contains(['/', '?', '#']) || session.contains(char::is_whitespace) {
      return None;
    }
    let preview = url.get("preview").is_none_or(parse_bool);
    let group = regex_lite::Regex::new(r"^([0-9]{16,}|[0-9]{10,}-[0-9]{10,})$").ok()?;
    let chat = regex_lite::Regex::new(r"(?i)^[^\s@/]+@[a-z0-9.]+$").ok()?;
    let mut parts = url.path_parts.clone();
    parts.extend(arg(url, "to"));
    let chats = crate::utils::phone::parse_phone_no(&parts)
      .into_iter()
      .filter_map(|s| {
        if chat.is_match(&s) {
          Some(s)
        } else if group.is_match(&s) {
          Some(format!("{s}@g.us"))
        } else {
          Some(format!("{}@c.us", crate::utils::phone::is_phone_no(&s, 10)?.full))
        }
      })
      .collect();

    Some(Self { endpoint, token, session, preview, chats, verify: url.verify_certificate(), tags: url.tags() })
  }
  pub fn static_details() -> ServiceDetails {
    ServiceDetails {
      service_name: "WAHA",
      service_url: Some("https://waha.devlike.pro/"),
      setup_url: Some("https://appriseit.com/services/waha/"),
      protocols: vec!["waha", "wahas"],
      description: "Send WhatsApp messages through WAHA.",
      attachment_support: true,
    }
  }
}

#[async_trait]
impl Notify for Waha {
  fn schemas(&self) -> &[&str] {
    &["waha", "wahas"]
  }
  fn service_name(&self) -> &str {
    "WAHA"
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
    0
  }
  fn request_rate_per_sec(&self) -> f64 {
    0.5
  }
  fn attachment_support(&self) -> bool {
    true
  }
  fn notify_format(&self) -> crate::types::NotifyFormat {
    crate::types::NotifyFormat::Markdown
  }
  fn url_identifier(&self) -> Option<Vec<String>> {
    Some(vec!["waha".into(), self.endpoint.clone(), self.token.clone().unwrap_or_default(), self.session.clone()])
  }

  fn has_dialect(&self) -> bool {
    true
  }
  fn dialect_convert(&self, body: &str, format: &crate::types::NotifyFormat) -> String {
    if *format == crate::types::NotifyFormat::Markdown { super::evolution::commonmark_to_whatsapp(body) } else { body.to_owned() }
  }

  async fn send(&self, ctx: &NotifyContext) -> Result<bool, NotifyError> {
    let client = build_client(self.verify)?;

    let mut ok = !self.chats.is_empty();
    for id in &self.chats {
      for i in 0..=ctx.attachments.len() {
        let key = format!("{id}:{i}");
        if !pending(&key) {
          continue;
        }
        let mut payload = json!({"session":self.session,"chatId":id});
        let path = if i == 0 {
          if ctx.body.is_empty() {
            continue;
          }
          payload["linkPreview"] = json!(self.preview);
          payload["text"] = json!(ctx.body);
          "sendText"
        } else {
          let a = &ctx.attachments[i - 1];
          payload["file"] = json!({"mimetype":a.mime_type,"filename":if a.name.is_empty(){"attachment.dat"}else{&a.name},"data":base64::engine::general_purpose::STANDARD.encode(&a.data)});
          match a.mime_type.as_str() {
            "image/jpeg" => "sendImage",
            "video/mp4" => "sendVideo",
            _ => "sendFile",
          }
        };
        let mut req = client.post(format!("{}/api/{path}", service_base(&self.endpoint))).header("User-Agent", APP_ID).json(&payload);
        if let Some(token) = &self.token {
          req = req.header("X-Api-Key", token);
        }
        if !record(&key, request(req, &[200, 201]).await.is_some()) {
          ok = false;
          break;
        }
      }
    }
    Ok(ok)
  }
}
