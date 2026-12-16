//! Deliver notifications to Opush devices and channels.
use super::http_delivery::*;

pub struct Opush {
  recipients: Vec<String>,
  options: Value,
  image: bool,
  verify: bool,
  tags: Vec<String>,
}
impl Opush {
  pub fn from_url(url: &ParsedUrl) -> Option<Self> {
    let mut parts = url.path_parts.clone();
    parts.extend(url.host.clone());
    let mut recipients = targets(url, &parts);
    if recipients.is_empty() {
      return None;
    }
    recipients.retain(|s| {
      let v = s.trim_prefix('#');
      v.len() == 22 && v.bytes().all(|b| b.is_ascii_alphanumeric())
    });
    recipients.sort_by_key(|s| s.starts_with('#'));
    let mut options = json!({});
    for (k, name) in [("group", "group"), ("sound", "sound"), ("click", "url")] {
      if let Some(v) = arg(url, k) {
        options[name] = json!(v);
      }
    }
    if let Some(level) = arg(url, "level") {
      options["level"] = json!(choice(&level, &["active", "timeSensitive", "passive", "critical"])?);
    }
    let image = url.get("image").is_none_or(parse_bool);

    Some(Self { recipients, options, image, verify: url.verify_certificate(), tags: url.tags() })
  }
  pub fn static_details() -> ServiceDetails {
    ServiceDetails {
      service_name: "Opush",
      service_url: Some("https://opu.sh/"),
      setup_url: Some("https://appriseit.com/services/opush/"),
      protocols: vec!["opush"],
      description: "Deliver notifications to Opush devices and channels.",
      attachment_support: false,
    }
  }
}

#[async_trait]
impl Notify for Opush {
  fn schemas(&self) -> &[&str] {
    &["opush"]
  }
  fn service_name(&self) -> &str {
    "Opush"
  }
  fn details(&self) -> ServiceDetails {
    Self::static_details()
  }
  fn tags(&self) -> Vec<String> {
    self.tags.clone()
  }
  fn body_maxlen(&self) -> usize {
    3500
  }
  fn title_maxlen(&self) -> usize {
    250
  }
  fn request_rate_per_sec(&self) -> f64 {
    0.2
  }
  fn notify_formats(&self) -> Vec<crate::types::NotifyFormat> {
    vec![crate::types::NotifyFormat::Text, crate::types::NotifyFormat::Markdown]
  }
  fn url_identifier(&self) -> Option<Vec<String>> {
    Some(vec!["opush".into()])
  }

  async fn send(&self, ctx: &NotifyContext) -> Result<bool, NotifyError> {
    let client = build_client(self.verify)?;

    let mut data = self.options.clone();
    if !ctx.title.is_empty() {
      data["title"] = json!(ctx.title);
    }
    data[if ctx.body_format == crate::types::NotifyFormat::Markdown { "markdown" } else { "body" }] = json!(ctx.body);
    if self.image
      && let Some(icon) = ctx.image_url(crate::asset::NotifyImageSize::Xy128)
    {
      data["icon"] = json!(icon);
    }
    let mut ok = !self.recipients.is_empty();
    for id in self.recipients.iter().filter(|s| pending(s)) {
      let path = id.strip_prefix('#').map_or_else(|| id.clone(), |s| format!("c/{s}"));
      let req = client.post(format!("{}/{path}", service_base("https://opu.sh"))).header("User-Agent", APP_ID).json(&data);
      ok &= record(id, request(req, &[200]).await.is_some());
    }
    Ok(ok)
  }
}
