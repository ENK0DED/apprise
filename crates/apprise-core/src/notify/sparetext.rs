//! Send SMS and picture messages using Sparetext.
use super::http_delivery::*;

pub struct Sparetext {
  endpoint: String,
  token: String,
  device: Option<String>,
  auth: Option<(String, String)>,
  numbers: Vec<String>,
  batch: usize,
  verify: bool,
  tags: Vec<String>,
}
impl Sparetext {
  pub fn from_url(url: &ParsedUrl) -> Option<Self> {
    let mut parts = url.path_parts.clone();
    let host = url.host_or("");
    let official = matches!(host.trim_suffix('.').to_ascii_lowercase().as_str(), "sparetext.dev" | "www.sparetext.dev");
    let supplied = arg(url, "key");
    let private = match arg(url, "mode").unwrap_or_default().to_ascii_lowercase().as_str() {
      "private" => true,
      "cloud" => false,
      "" => {
        !official
          && !regex_lite::Regex::new(r"(?i)^spt_[a-z0-9]+_").ok()?.is_match(host)
          && (url.user.is_some()
            || url.password.is_some()
            || url.port.is_some()
            || (crate::utils::validate::is_hostname(host)
              && crate::utils::phone::is_phone_no(host, 10).is_none()
              && (supplied.is_some() || !key(host) || parts.first().is_some_and(|v| v.to_ascii_lowercase().starts_with("spt_")))))
      }
      _ => return None,
    };
    let token = if let Some(token) = supplied {
      if !private && !official {
        parts.push(host.into());
      }
      token
    } else if private || official {
      if parts.is_empty() {
        return None;
      }
      parts.remove(0)
    } else {
      host.to_owned()
    };
    if !key(&token) {
      return None;
    }
    let device = arg(url, "device");
    if device.as_deref().is_some_and(|v| !key(v)) {
      return None;
    }
    let endpoint = if private {
      url.verified_host()?;
      url.base_url(url.is_secure())
    } else {
      "https://sparetext.dev".into()
    };
    let auth = if private { auth(url) } else { None };
    let numbers = phones(url, &parts, 10, false);
    let batch = if url.get("batch").is_none_or(|v| crate::utils::parse::parse_bool_or(v, true)) { 100 } else { 1 };

    Some(Self { endpoint, token, device, auth, numbers, batch, verify: url.verify_certificate(), tags: url.tags() })
  }
  pub fn static_details() -> ServiceDetails {
    ServiceDetails {
      service_name: "Sparetext",
      service_url: Some("https://sparetext.dev"),
      setup_url: Some("https://appriseit.com/services/sparetext/"),
      protocols: vec!["sparetext", "sparetexts"],
      description: "Send SMS and picture messages using Sparetext.",
      attachment_support: true,
    }
  }
}

#[async_trait]
impl Notify for Sparetext {
  fn schemas(&self) -> &[&str] {
    &["sparetext", "sparetexts"]
  }
  fn service_name(&self) -> &str {
    "Sparetext"
  }
  fn details(&self) -> ServiceDetails {
    Self::static_details()
  }
  fn tags(&self) -> Vec<String> {
    self.tags.clone()
  }
  fn body_maxlen(&self) -> usize {
    1600
  }
  fn title_maxlen(&self) -> usize {
    0
  }
  fn attachment_support(&self) -> bool {
    true
  }
  fn url_identifier(&self) -> Option<Vec<String>> {
    Some(vec!["sparetext".into(), self.endpoint.clone(), self.token.clone(), self.device.clone().unwrap_or_default()])
  }

  async fn send(&self, ctx: &NotifyContext) -> Result<bool, NotifyError> {
    let client = build_client(self.verify)?;

    if self.numbers.is_empty() {
      return Ok(false);
    }
    let post = |path: &str| {
      let req = client.post(format!("{}/api/v1/{path}", service_base(&self.endpoint))).header("x-api-key", &self.token).header("User-Agent", APP_ID);
      if let Some((u, p)) = &self.auth { req.basic_auth(u, Some(p)) } else { req }
    };
    let mut media = Vec::new();
    for (i, a) in ctx.attachments.iter().enumerate() {
      let mime = a.mime_type.to_ascii_lowercase();
      if !matches!(mime.as_str(), "image/jpeg" | "image/png" | "image/gif") {
        tracing::warn!("Skipping an attachment with an unsupported Sparetext media type.");
        continue;
      }
      if !(1..=5242880).contains(&a.data.len()) {
        tracing::warn!("Sparetext images must contain between 1 byte and 5 MiB.");
        return Ok(false);
      }
      let key = format!("media:{i}");
      if let Some(id) = crate::delivery::recall(&key, false) {
        media.push(id);
        continue;
      }
      let req = post("media").header("Content-Type", mime).body(a.data.clone());
      let id = response(req, &[201, 202]).await.unwrap_or_default()["media"]["id"].clone();
      if id.as_str().is_none_or(str::is_empty) {
        tracing::warn!("Sparetext did not return a media ID.");
        return Ok(false);
      }
      crate::delivery::remember(&key, id.clone(), false);
      media.push(id);
    }
    if media.is_empty() && ctx.body.is_empty() {
      return Ok(false);
    }
    let mut ok = true;
    for numbers in self.numbers.chunks(self.batch) {
      for i in 0..media.len().div_ceil(3).max(1) {
        let id = format!("{}:{i}", numbers.join(","));
        if !pending(&id) {
          continue;
        }
        let mut data = json!({"to":numbers,"text":if i==0{ctx.body.as_str()}else{""}});
        if !media.is_empty() {
          data["media"] = json!(&media[i * 3..((i + 1) * 3).min(media.len())]);
        }
        if let Some(device) = &self.device {
          data["deviceId"] = json!(device);
        }
        let req = post("messages").header("Idempotency-Key", super::incident::retry_key(&id)).json(&data);
        if !record(&id, request(req, &[201, 202]).await.is_some()) {
          ok = false;
          break;
        }
      }
    }
    Ok(ok)
  }
}
