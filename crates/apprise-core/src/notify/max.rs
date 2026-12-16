//! Send messages and files using a MAX bot.
use super::http_delivery::*;

pub struct MaxMessenger {
  token: String,
  chats: Vec<String>,
  endpoint: &'static str,
  silent: bool,
  preview: bool,
  verify: bool,
  tags: Vec<String>,
}
impl MaxMessenger {
  pub fn from_url(url: &ParsedUrl) -> Option<Self> {
    let token = url.host.clone()?;
    if !key(&token) {
      return None;
    }
    let endpoint = match arg(url, "version").or_else(|| arg(url, "v")).as_deref() {
      None | Some("1") => "https://platform-api.max.ru",
      Some("2") => "https://platform-api2.max.ru",
      _ => return None,
    };
    let silent = url.get("silent").is_some_and(parse_bool);
    let preview = url.get("preview").is_none_or(parse_bool);
    let chats = targets(url, &url.path_parts)
      .into_iter()
      .filter(|s| {
        let v = s.strip_prefix(['@', '-']).unwrap_or(s);
        !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit())
      })
      .collect();

    Some(Self { token, chats, endpoint, silent, preview, verify: url.verify_certificate(), tags: url.tags() })
  }
  pub fn static_details() -> ServiceDetails {
    ServiceDetails {
      service_name: "MAX",
      service_url: Some("https://max.ru/"),
      setup_url: Some("https://appriseit.com/services/max/"),
      protocols: vec!["max"],
      description: "Send messages and files using a MAX bot.",
      attachment_support: true,
    }
  }
}

impl MaxMessenger {
  fn post(&self, client: &reqwest::Client, path: &str) -> reqwest::RequestBuilder {
    client.post(format!("{}/{path}", service_base(self.endpoint))).header("Authorization", &self.token).header("User-Agent", APP_ID)
  }
  async fn upload(&self, client: &reqwest::Client, a: &super::Attachment) -> Option<Value> {
    let kind = match a.mime_type.as_str() {
      "image/jpeg" | "image/png" | "image/gif" | "image/tiff" | "image/bmp" | "image/heic" => "image",
      "video/mp4" | "video/quicktime" | "video/x-matroska" | "video/webm" => "video",
      "audio/mpeg" | "audio/x-m4a" | "audio/mp4" => "audio",
      _ => "file",
    };
    let info = response(self.post(client, "uploads").query(&[("type", kind)]), &[200]).await?;
    let form = reqwest::multipart::Form::new().part("data", super::chat_upload::file(a, "attachment.dat"));
    let uploaded = response(client.post(service_base(info["url"].as_str()?)).multipart(form), &[200]).await?;
    let token = uploaded["photos"]
      .as_object()
      .and_then(|o| o.values().find_map(|p| p["token"].as_str()))
      .or_else(|| uploaded["token"].as_str())
      .or_else(|| info["token"].as_str())?;
    Some(json!({"type":kind,"payload":{"token":token}}))
  }
}

#[async_trait]
impl Notify for MaxMessenger {
  fn schemas(&self) -> &[&str] {
    &["max"]
  }
  fn service_name(&self) -> &str {
    "MAX"
  }
  fn details(&self) -> ServiceDetails {
    Self::static_details()
  }
  fn tags(&self) -> Vec<String> {
    self.tags.clone()
  }
  fn body_maxlen(&self) -> usize {
    4000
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
  fn notify_formats(&self) -> Vec<crate::types::NotifyFormat> {
    vec![crate::types::NotifyFormat::Text, crate::types::NotifyFormat::Markdown, crate::types::NotifyFormat::Html]
  }
  fn url_identifier(&self) -> Option<Vec<String>> {
    Some(vec!["max".into(), self.token.clone()])
  }

  async fn send(&self, ctx: &NotifyContext) -> Result<bool, NotifyError> {
    let client = build_client(self.verify)?;

    let mut ok = !self.chats.is_empty();
    let mut blocked = std::collections::HashSet::new();
    for i in 0..=ctx.attachments.len() {
      let chats = self.chats.iter().filter(|id| !blocked.contains(*id) && pending(&format!("{id}:{i}"))).collect::<Vec<_>>();
      if chats.is_empty() {
        continue;
      }
      let mut payload = if i == 0 {
        if ctx.body.is_empty() {
          continue;
        }
        let mut data = json!({"text":ctx.body});
        if ctx.body_format != crate::types::NotifyFormat::Text {
          data["format"] = json!(ctx.body_format.as_str());
        }
        data
      } else {
        let Some(file) = self.upload(&client, &ctx.attachments[i - 1]).await else { return Ok(false) };
        json!({"attachments":[file]})
      };
      if self.silent {
        payload["notify"] = json!(false);
      }
      for id in chats {
        let mut sent = false;
        for attempt in 0..3 {
          let target = id.strip_prefix('@').map_or(("chat_id", id.as_str()), |v| ("user_id", v));
          let mut req = self.post(&client, "messages").query(&[target]).json(&payload);
          if !self.preview {
            req = req.query(&[("disable_link_preview", "true")]);
          }
          let Some(r) = request(req, &[200, 400, 409]).await else { break };
          let status = r.status();
          let body = r.json::<Value>().await.unwrap_or_default();
          if body["code"] != "attachment.not.ready" {
            sent = status == 200 && body["success"] != false;
            break;
          }
          if attempt < 2 {
            tokio::time::sleep(std::time::Duration::from_secs(attempt + 1)).await;
          }
        }
        if !record(&format!("{id}:{i}"), sent) {
          blocked.insert(id);
          ok = false;
        }
      }
    }
    Ok(ok)
  }
}
