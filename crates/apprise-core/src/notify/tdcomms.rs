//! Post threads and comments to Todoist Comms.
use super::http_delivery::*;

pub struct TodoistComms {
  token: String,
  targets: Vec<String>,
  workspaces: std::sync::Mutex<HashMap<String, i64>>,
  verify: bool,
  tags: Vec<String>,
}

impl TodoistComms {
  pub fn from_url(url: &ParsedUrl) -> Option<Self> {
    let mut parts = url.path_parts.clone();
    let token = key_or_host(url, "token", &mut parts)?;
    if !(8..=128).contains(&token.len()) || !token.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_')) {
      return None;
    }
    let targets = targets(url, &parts)
      .into_iter()
      .filter_map(|s| {
        let id = s.strip_prefix(['#', '+']).unwrap_or(&s);
        if !(16..=22).contains(&id.len()) || !id.bytes().all(|b| ALPHABET.contains(&b)) {
          tracing::warn!("Dropped an invalid Todoist Comms destination.");
          return None;
        }
        Some(if id == s { format!("#{s}") } else { s })
      })
      .collect();
    Some(Self { token, targets, workspaces: Default::default(), verify: url.verify_certificate(), tags: url.tags() })
  }
  pub fn static_details() -> ServiceDetails {
    ServiceDetails {
      service_name: "Todoist Comms",
      service_url: Some("https://comms.todoist.com/"),
      setup_url: Some("https://appriseit.com/services/tdcomms/"),
      protocols: vec!["tdcomms"],
      description: "Post threads and comments to Todoist Comms.",
      attachment_support: true,
    }
  }
}

use reqwest::{Client, Method, RequestBuilder, multipart::Form};
use std::collections::HashMap;

const ALPHABET: &[u8] = b"123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";

// The API expects a base58 UUIDv7. Keep the ID across retries of the same post.
fn post_id() -> String {
  let mut bytes = rand::random::<[u8; 16]>();
  bytes[..6].copy_from_slice(&chrono::Utc::now().timestamp_millis().to_be_bytes()[2..]);
  bytes[6] = (bytes[6] & 15) | 0x70;
  bytes[8] = (bytes[8] & 63) | 0x80;
  let mut value = u128::from_be_bytes(bytes);
  let mut digits = Vec::new();
  while value > 0 {
    digits.push(ALPHABET[(value % 58) as usize] as char);
    value /= 58;
  }
  digits.extend(std::iter::repeat_n('1', bytes.iter().take_while(|&&b| b == 0).count()));
  digits.into_iter().rev().collect()
}

impl TodoistComms {
  fn api(&self, client: &Client, method: Method, path: &str) -> RequestBuilder {
    let url = format!("{}/api/v1.0/{path}", service_base("https://comms.todoist.com"));
    client.request(method, url).header("User-Agent", APP_ID).header("Accept", "application/json").bearer_auth(&self.token)
  }
  async fn workspace(&self, client: &Client, target: &str) -> Option<i64> {
    if let Some(id) = self.workspaces.lock().unwrap().get(target) {
      return Some(*id);
    }
    let path = if target.starts_with('#') { "channels/getone" } else { "threads/getone" };
    let req = self.api(client, Method::GET, path).query(&[("id", &target[1..])]);
    let id = response(req, &[200]).await?["workspace_id"].as_i64()?;
    self.workspaces.lock().unwrap().insert(target.to_owned(), id);
    Some(id)
  }
  async fn upload(&self, client: &Client, ctx: &NotifyContext, workspace: i64) -> Option<Value> {
    let mut files = Vec::new();
    for (i, a) in ctx.attachments.iter().enumerate() {
      let name = if a.name.is_empty() { format!("file{:03}.dat", i + 1) } else { a.name.clone() };
      let form = Form::new()
        .part("file", super::chat_upload::file(a, &name))
        .text("file_name", name)
        .text("file_size", a.data.len().to_string())
        .text("underlying_type", a.mime_type.clone())
        .text("workspace_id", workspace.to_string())
        .text("attachment_id", post_id());
      let result = response(self.api(client, Method::POST, "attachments/upload").multipart(form), &[200]).await?;
      if result["attachment_id"].as_str().is_none_or(str::is_empty) {
        tracing::warn!("Todoist Comms did not return an attachment ID.");
        return None;
      }
      files.push(result);
    }
    Some(Value::Array(files))
  }
}

#[async_trait]
impl Notify for TodoistComms {
  fn schemas(&self) -> &[&str] {
    &["tdcomms"]
  }
  fn service_name(&self) -> &str {
    "Todoist Comms"
  }
  fn details(&self) -> ServiceDetails {
    Self::static_details()
  }
  fn tags(&self) -> Vec<String> {
    self.tags.clone()
  }
  fn url_identifier(&self) -> Option<Vec<String>> {
    Some(vec!["tdcomms".into(), self.token.clone()])
  }
  fn attachment_support(&self) -> bool {
    true
  }
  fn notify_format(&self) -> crate::NotifyFormat {
    crate::NotifyFormat::Markdown
  }
  fn request_rate_per_sec(&self) -> f64 {
    0.2
  }
  async fn send(&self, ctx: &NotifyContext) -> Result<bool, NotifyError> {
    let client = build_client(self.verify)?;
    let mut ok = !self.targets.is_empty();
    let mut uploads = HashMap::new();
    for target in self.targets.iter().filter(|s| pending(s)) {
      let id = crate::delivery::recall(target, false).unwrap_or_else(|| {
        let id = json!(post_id());
        crate::delivery::remember(target, id.clone(), false);
        id
      });
      let (action, mut payload) = if let Some(channel) = target.strip_prefix('#') {
        let title = if ctx.title.is_empty() { &ctx.asset.app_desc } else { &ctx.title };
        ("threads/add", json!({"id":id,"channel_id":channel,"title":title,"content":ctx.body}))
      } else {
        let comment = if ctx.title.is_empty() { ctx.body.clone() } else { format!("# {}\r\n{}", crate::conversion::text_to_markdown(&ctx.title), ctx.body) };
        ("comments/add", json!({"id":id,"thread_id":&target[1..],"content":comment}))
      };
      if !ctx.attachments.is_empty() {
        let Some(ws) = self.workspace(&client, target).await else {
          tracing::warn!("Todoist Comms did not return a workspace ID.");
          ok = false;
          continue;
        };
        if let std::collections::hash_map::Entry::Vacant(slot) = uploads.entry(ws) {
          slot.insert(self.upload(&client, ctx, ws).await);
        }
        let Some(files) = &uploads[&ws] else {
          ok = false;
          continue;
        };
        payload["attachments"] = files.clone();
      }
      let req = self.api(&client, Method::POST, action).json(&payload);
      ok &= record(target, response(req, &[200]).await.is_some());
    }
    Ok(ok)
  }
}
