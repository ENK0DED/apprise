//! Send messages and attachments to VK peers.
use super::http_delivery::*;

pub struct Vk {
  token: String,
  peers: Vec<String>,
  preview: bool,
  verify: bool,
  tags: Vec<String>,
}
impl Vk {
  pub fn from_url(url: &ParsedUrl) -> Option<Self> {
    let token = url.host.clone()?;
    if !(8..=512).contains(&token.len()) || !key(&token.replace('.', "_")) {
      return None;
    }
    let peers = targets(url, &url.path_parts)
      .into_iter()
      .filter(|s| {
        let v = s.trim_prefix('-');
        !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit())
      })
      .collect();
    let preview = url.get("preview").is_none_or(parse_bool);

    Some(Self { token, peers, preview, verify: url.verify_certificate(), tags: url.tags() })
  }
  pub fn static_details() -> ServiceDetails {
    ServiceDetails {
      service_name: "VK (Vkontakte)",
      service_url: Some("https://vk.com/"),
      setup_url: Some("https://appriseit.com/services/vk/"),
      protocols: vec!["vk"],
      description: "Send messages and attachments to VK peers.",
      attachment_support: true,
    }
  }
}

impl Vk {
  async fn api(&self, client: &reqwest::Client, method: &str, mut params: Value) -> Option<Value> {
    params["v"] = json!("5.199");
    let req = client.post(format!("{}/method/{method}", service_base("https://api.vk.ru"))).bearer_auth(&self.token).header("User-Agent", APP_ID).form(&params);
    let mut data = response(req, &[200]).await?;
    if !data["error"].is_null() {
      return None;
    }
    data.get_mut("response").map(Value::take)
  }
  async fn upload(&self, client: &reqwest::Client, peer: &str, a: &super::Attachment) -> Option<String> {
    let photo = matches!(a.mime_type.as_str(), "image/jpeg" | "image/png" | "image/webp" | "image/heic" | "image/heif");
    let (kind, field, get, save, params) = if photo {
      ("photo", "photo", "photos.getMessagesUploadServer", "photos.saveMessagesPhoto", json!({"peer_id":peer}))
    } else {
      ("doc", "file", "docs.getMessagesUploadServer", "docs.save", json!({"peer_id":peer,"type":"doc"}))
    };
    let server = self.api(client, get, params).await?;
    let form = reqwest::multipart::Form::new().part(field, super::chat_upload::file(a, "attachment.dat"));
    let data = response(client.post(service_base(server["upload_url"].as_str()?)).multipart(form), &[200]).await?;
    let file = data[field].as_str().filter(|s| !s.is_empty() && *s != "[]")?;
    let params = if photo {
      json!({"photo":file,"server":data["server"],"hash":data["hash"]})
    } else {
      json!({"file":file,"title":if a.name.is_empty(){"attachment.dat"}else{&a.name}})
    };
    let saved = self.api(client, save, params).await?;
    let item = if saved.is_array() { &saved[0] } else { &saved["doc"] };
    let access = item["access_key"].as_str().map(|k| format!("_{k}")).unwrap_or_default();
    Some(format!("{kind}{}_{}{access}", item["owner_id"].as_i64()?, item["id"].as_i64()?))
  }
}

#[async_trait]
impl Notify for Vk {
  fn schemas(&self) -> &[&str] {
    &["vk"]
  }
  fn service_name(&self) -> &str {
    "VK (Vkontakte)"
  }
  fn details(&self) -> ServiceDetails {
    Self::static_details()
  }
  fn tags(&self) -> Vec<String> {
    self.tags.clone()
  }
  fn body_maxlen(&self) -> usize {
    9000
  }
  fn title_maxlen(&self) -> usize {
    0
  }
  fn request_rate_per_sec(&self) -> f64 {
    0.05
  }
  fn attachment_support(&self) -> bool {
    true
  }
  fn url_identifier(&self) -> Option<Vec<String>> {
    Some(vec!["vk".into(), self.token.clone()])
  }

  async fn send(&self, ctx: &NotifyContext) -> Result<bool, NotifyError> {
    let client = build_client(self.verify)?;

    let mut ok = !self.peers.is_empty();
    for peer in &self.peers {
      'batches: for n in 0..ctx.attachments.len().div_ceil(10).max(1) {
        let key = format!("{peer}:{n}");
        if !pending(&key) {
          continue;
        }
        let mut files = Vec::new();
        for a in &ctx.attachments[n * 10..((n + 1) * 10).min(ctx.attachments.len())] {
          let Some(id) = self.upload(&client, peer, a).await else {
            ok = false;
            break 'batches;
          };
          files.push(id);
        }
        let random = crate::delivery::recall(&key, false).unwrap_or_else(|| {
          let v = json!(rand::random_range(1..=i32::MAX));
          crate::delivery::remember(&key, v.clone(), false);
          v
        });
        let mut payload = json!({"peer_id":peer,"random_id":random});
        if n == 0 && !ctx.body.is_empty() {
          payload["message"] = json!(ctx.body);
        }
        if !files.is_empty() {
          payload["attachment"] = json!(files.join(","));
        }
        if !self.preview {
          payload["dont_parse_links"] = json!(1);
        }
        if !record(&key, self.api(&client, "messages.send", payload).await.is_some()) {
          ok = false;
          break;
        }
      }
    }
    Ok(ok)
  }
}
