//! Create and update tasks on Vikunja Cloud or a private server.
use super::http_delivery::*;
use crate::storage::with_service_store;
use reqwest::{Client, Method, RequestBuilder};
use sha2::{Digest, Sha256};
use std::time::Duration;

// The store namespace already separates servers and tokens. User membership
// is project-specific, so include the project path in its lookup key.
fn lookup_key(path: &str, name: &str) -> String {
  let digest = hex::encode(Sha256::digest(format!("{path}\0{}", name.to_lowercase())));
  format!("lookup_{}", &digest[..24])
}

fn cache_id(path: &str, name: &str, id: u64) {
  with_service_store(|s| s.set(&lookup_key(path, name), json!(id), Some(Duration::from_hours(6)), true));
}

fn forget(path: &str, name: &str) {
  with_service_store(|s| s.clear(&[&lookup_key(path, name)]));
}

pub struct Vikunja {
  endpoint: String,
  token: String,
  destinations: Vec<String>,
  update: String,
  priority: Option<u8>,
  color: bool,
  due: Option<i64>,
  reminders: Vec<i64>,
  labels: Vec<String>,
  assignees: Vec<String>,
  cloud: bool,
  verify: bool,
  tags: Vec<String>,
}
impl Vikunja {
  pub fn from_url(url: &ParsedUrl) -> Option<Self> {
    let supplied = arg(url, "token").or_else(|| url.user.clone());
    let cloud = match arg(url, "mode").unwrap_or_default().to_ascii_lowercase().as_str() {
      "" => url.get("host").is_none() && (supplied.is_none() || url.host.is_none()),
      m if "cloud".starts_with(m) => true,
      m if "private".starts_with(m) => false,
      _ => return None,
    };
    let token = supplied.or_else(|| (cloud || url.get("host").is_some()).then(|| url.host.clone()).flatten())?;
    if !(8..=1024).contains(&token.len()) || !key(&token.replace('.', "_")) {
      return None;
    }
    let endpoint = if cloud {
      "https://app.vikunja.cloud".into()
    } else {
      let mut server = url.clone();
      if let Some(host) = arg(url, "host") {
        server.host = Some(host);
      }
      server.verified_host()?;
      server.base_url(url.is_secure())
    };
    let mut destinations = Vec::new();
    for part in url.path_parts.iter().chain(url.get("to").map(str::to_owned).iter()) {
      destinations.extend(names(part));
    }
    destinations.retain(|v| !v.trim_prefix('#').trim().is_empty());
    let update = arg(url, "update").unwrap_or_else(|| "comment".into()).to_ascii_lowercase();
    let update = ["comment", "append", "timestamp", "replace"].into_iter().find(|s| s.starts_with(&update))?.to_owned();
    let value = arg(url, "priority").unwrap_or_default().replace([' ', '-', '_'], "");
    let priority = match choice(&value, &["", "low", "medium", "high", "urgent", "now", "donow", "1", "2", "3", "4", "5"])? {
      "" => None,
      "low" | "1" => Some(1),
      "medium" | "2" => Some(2),
      "high" | "3" => Some(3),
      "urgent" | "4" => Some(4),
      "now" | "donow" | "5" => Some(5),
      _ => return None,
    };
    let color = url.get("color").is_none_or(parse_bool);
    let due = match arg(url, "due") {
      Some(v) => Some(span(&v)?),
      None => None,
    };
    let reminders = url
      .get("remind")
      .unwrap_or_default()
      .split(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '[' | ']'))
      .filter(|s| !s.is_empty())
      .map(|s| span(s).filter(|n| *n >= 60))
      .collect::<Option<Vec<_>>>()?;
    let labels = names(url.get("labels").unwrap_or_default());
    let mut assignees = names(url.get("assignees").unwrap_or_default());
    assignees.extend(names(url.get("assign").unwrap_or_default()));

    Some(Self {
      endpoint,
      token,
      destinations,
      update,
      priority,
      color,
      due,
      reminders,
      labels,
      assignees,
      cloud,
      verify: url.verify_certificate(),
      tags: url.tags(),
    })
  }
  pub fn static_details() -> ServiceDetails {
    ServiceDetails {
      service_name: "Vikunja",
      service_url: Some("https://vikunja.io/"),
      setup_url: Some("https://appriseit.com/services/vikunja/"),
      protocols: vec!["vikunja", "vikunjas"],
      description: "Create and update tasks on Vikunja Cloud or a private server.",
      attachment_support: true,
    }
  }
}

fn names(value: &str) -> Vec<String> {
  value.split(',').map(str::trim).filter(|v| !v.is_empty()).map(str::to_owned).collect()
}
fn task_id(s: &str) -> Option<u64> {
  if s.len() > 19 || s.starts_with('0') || !s.bytes().all(|b| b.is_ascii_digit()) { None } else { s.parse().ok() }
}
fn span(v: &str) -> Option<i64> {
  let n = v.trim_end_matches(char::is_alphabetic).trim_end();
  if n.len() > 4 || !n.bytes().all(|b| b.is_ascii_digit()) {
    return None;
  }
  let mult = match v[n.len()..].trim().to_ascii_lowercase().as_str() {
    "" | "m" => 60,
    "s" => 1,
    "h" => 3600,
    "d" => 86400,
    "w" => 604800,
    _ => return None,
  };
  Some(n.parse::<i64>().ok().filter(|v| *v > 0)? * mult)
}
impl Vikunja {
  fn api(&self, client: &Client, method: Method, path: &str) -> RequestBuilder {
    client
      .request(method, format!("{}/api/v1/{path}", service_base(&self.endpoint)))
      .bearer_auth(&self.token)
      .header("User-Agent", APP_ID)
      .header("Accept", "application/json")
  }
  async fn edit(&self, client: &Client, id: u64, ctx: &NotifyContext) -> bool {
    if ctx.title.trim().is_empty() && ctx.body.trim().is_empty() {
      return true;
    }
    let path = format!("tasks/{id}");
    let mut msg = if ctx.title.is_empty() {
      ctx.body.clone()
    } else {
      let escaped = ctx.title.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#x27;");
      format!("<p><strong>{escaped}</strong></p>{}", ctx.body)
    };
    if self.update == "comment" {
      return request(self.api(client, Method::PUT, &format!("{path}/comments")).json(&json!({"comment":msg})), &[200, 201]).await.is_some();
    }
    let Some(mut task) = response(self.api(client, Method::GET, &path), &[200, 201]).await.filter(Value::is_object) else {
      return false;
    };
    if self.update == "replace" {
      if !ctx.title.is_empty() {
        task["title"] = json!(ctx.title.chars().take(250).collect::<String>());
      }
      if !ctx.body.is_empty() {
        task["description"] = json!(ctx.body);
      }
    } else {
      let stamp = if self.update == "timestamp" {
        let now = chrono::Utc::now();
        let dt = ctx.asset.timezone.as_ref().map_or_else(|| now.with_timezone(&chrono::Local).fixed_offset(), |z| z.at(now));
        format!("<p><strong>{}:</strong></p>", dt.format("%Y-%m-%d %H:%M:%S"))
      } else {
        String::new()
      };
      if !regex_lite::Regex::new(r"(?i)^\s*<(p|h[1-6]|ul|ol|pre|blockquote|table|div|hr)\b").unwrap().is_match(&msg) {
        msg = format!("<p>{msg}</p>");
      }
      task["description"] = json!(format!("{}{stamp}{msg}", task["description"].as_str().unwrap_or_default()));
    }
    request(self.api(client, Method::POST, &path).json(&task), &[200, 201]).await.is_some()
  }
  async fn lookup(&self, client: &Client, path: &str, name: &str, fields: &[&str]) -> Option<Option<u64>> {
    if let Some(id) = with_service_store(|s| s.get(&lookup_key(path, name))).flatten().and_then(|v| v.as_u64()) {
      return Some(Some(id));
    }
    let mut req = self.api(client, Method::GET, path);
    if fields[0] != "username" {
      req = req.query(&[("s", name)]);
    }
    let rows = response(req, &[200, 201]).await?;
    let rows = rows.as_array()?;
    let lowered = name.to_lowercase();
    let found = fields.iter().find_map(|field| rows.iter().find(|row| row[*field].as_str().is_some_and(|s| s.to_lowercase() == lowered))?["id"].as_u64());
    if let Some(id) = found {
      cache_id(path, name, id);
    }
    Some(found)
  }
  async fn create(&self, client: &Client, target: &str, ctx: &NotifyContext) -> Option<u64> {
    let name = target.trim_prefix('#').trim();
    let project = if let Some(id) = task_id(name) { id } else { self.lookup(client, "projects", name, &["title", "identifier"]).await?? };
    let mut labels = Vec::new();
    let mut users = Vec::new();
    if pending(&format!("labels:{target}")) {
      for label in &self.labels {
        let Some(found) = self.lookup(client, "labels", label, &["title"]).await else { continue };
        let id = if let Some(id) = found {
          id
        } else {
          let id = response(self.api(client, Method::PUT, "labels").json(&json!({"title":label})), &[200, 201]).await?["id"].as_u64()?;
          cache_id("labels", label, id);
          id
        };
        labels.push(json!({"id":id}));
      }
    }
    if pending(&format!("assignees:{target}")) {
      for user in &self.assignees {
        let user = user.trim_prefix('@');
        let fields: &[&str] = if user.contains('@') { &["email"] } else { &["username", "name"] };
        let found = self.lookup(client, &format!("projects/{project}/projectusers"), user, fields).await;
        if found.is_none() && task_id(user).is_none() {
          continue;
        }
        let id = found.flatten().or_else(|| task_id(user))?;
        users.push(json!({"id":id}));
      }
    }
    let id = if let Some(id) = crate::delivery::recall(target, false).and_then(|v| v.as_u64()) {
      id
    } else {
      let text = crate::conversion::html_to_text(&ctx.body);
      let title = if ctx.title.is_empty() { text.lines().map(str::trim).find(|s| !s.is_empty()).unwrap_or(&ctx.asset.app_desc) } else { &ctx.title };
      let priority = self.priority.unwrap_or(match ctx.notify_type.as_str() {
        "warning" => 3,
        "failure" => 4,
        _ => 1,
      });
      let mut task = json!({"title":title.chars().take(250).collect::<String>(),"description":ctx.body,"priority":priority});
      if self.color {
        task["hex_color"] = json!(ctx.notify_type.color_hex().trim_prefix('#'));
      }
      let now = chrono::Utc::now();
      let date = |n: i64| (now + chrono::TimeDelta::seconds(n)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
      if let Some(n) = self.due {
        task["due_date"] = json!(date(n));
      }
      if !self.reminders.is_empty() {
        task["reminders"] = json!(self.reminders.iter().map(|&n| json!({"reminder":date(n)})).collect::<Vec<_>>());
      }
      let result = response(self.api(client, Method::PUT, &format!("projects/{project}/tasks")).json(&task), &[200, 201]).await;
      let Some(id) = result.and_then(|v| v["id"].as_u64()) else {
        forget("projects", name);
        tracing::warn!("Vikunja task creation failed. The project will be resolved again.");
        return None;
      };
      crate::delivery::remember(target, json!(id), false);
      id
    };
    for (kind, items) in [("labels", labels), ("assignees", users)] {
      if items.is_empty() {
        continue;
      }
      let req = self.api(client, Method::POST, &format!("tasks/{id}/{kind}/bulk")).json(&json!({(kind):items}));
      if !record(&format!("{kind}:{target}"), request(req, &[200, 201]).await.is_some()) {
        if kind == "labels" {
          for label in &self.labels {
            forget("labels", label);
          }
        } else {
          for user in &self.assignees {
            forget(&format!("projects/{project}/projectusers"), user.trim_prefix('@'));
          }
        }
        tracing::warn!(kind, "Vikunja refused the task update. Cached IDs were discarded.");
        return None;
      }
    }
    Some(id)
  }
}

#[async_trait]
impl Notify for Vikunja {
  fn schemas(&self) -> &[&str] {
    &["vikunja", "vikunjas"]
  }
  fn service_name(&self) -> &str {
    "Vikunja"
  }
  fn details(&self) -> ServiceDetails {
    Self::static_details()
  }
  fn tags(&self) -> Vec<String> {
    self.tags.clone()
  }
  fn body_maxlen(&self) -> usize {
    32768
  }
  fn attachment_support(&self) -> bool {
    true
  }
  fn notify_format(&self) -> crate::types::NotifyFormat {
    crate::types::NotifyFormat::Html
  }
  fn url_identifier(&self) -> Option<Vec<String>> {
    Some(vec!["vikunja".into(), self.endpoint.clone(), self.token.clone()])
  }
  fn request_rate_per_sec(&self) -> f64 {
    if self.cloud { 0.6 } else { 0.0 }
  }
  async fn send(&self, ctx: &NotifyContext) -> Result<bool, NotifyError> {
    let client = build_client(self.verify)?;

    let mut ok = !self.destinations.is_empty();
    for target in self.destinations.iter().filter(|s| pending(s)) {
      let id = if let Some(id) = task_id(target) {
        let k = format!("update:{target}");
        if pending(&k) && !record(&k, self.edit(&client, id, ctx).await) {
          ok = false;
          continue;
        }
        id
      } else {
        let Some(id) = self.create(&client, target, ctx).await else {
          ok = false;
          continue;
        };
        id
      };
      let mut attached = true;
      for (i, a) in ctx.attachments.iter().enumerate() {
        let key = format!("attachment:{target}:{i}");
        if !pending(&key) {
          continue;
        }
        let form = reqwest::multipart::Form::new().part("files", super::chat_upload::file(a, &format!("file{i:03}.dat")));
        let req = self.api(&client, Method::PUT, &format!("tasks/{id}/attachments")).multipart(form);
        let sent = response(req, &[200, 201]).await.is_some_and(|v| v["errors"].as_array().is_none_or(Vec::is_empty));
        if !record(&key, sent) {
          attached = false;
          break;
        }
      }
      ok &= record(target, attached);
    }
    Ok(ok)
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  #[test]
  fn options_only_private_server() {
    let url = ParsedUrl::parse("vikunjas://?token=abcd1234&host=vikunja.example.com&port=3456&to=%23Home").unwrap();
    let svc = Vikunja::from_url(&url).unwrap();
    assert_eq!(svc.endpoint, "https://vikunja.example.com:3456");
    assert!(!svc.cloud);
  }
}
