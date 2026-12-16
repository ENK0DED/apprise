//! Create tasks and notes in Taskade projects.
use super::http_delivery::*;

pub struct Taskade {
  token: String,
  projects: Vec<String>,
  verify: bool,
  tags: Vec<String>,
}
impl Taskade {
  pub fn from_url(url: &ParsedUrl) -> Option<Self> {
    let mut parts = url.path_parts.clone();
    let token = if let Some(token) = arg(url, "token") {
      parts.extend(url.host.clone());
      token
    } else {
      url.host.clone()?
    };
    if !(8..=1024).contains(&token.len()) || !key(&token.replace('.', "_")) {
      return None;
    }
    let projects = targets(url, &parts).into_iter().filter(|s| key(s)).collect();

    Some(Self { token, projects, verify: url.verify_certificate(), tags: url.tags() })
  }
  pub fn static_details() -> ServiceDetails {
    ServiceDetails {
      service_name: "Taskade",
      service_url: Some("https://www.taskade.com/"),
      setup_url: Some("https://appriseit.com/services/taskade/"),
      protocols: vec!["taskade"],
      description: "Create tasks and notes in Taskade projects.",
      attachment_support: false,
    }
  }
}

#[async_trait]
impl Notify for Taskade {
  fn schemas(&self) -> &[&str] {
    &["taskade"]
  }
  fn service_name(&self) -> &str {
    "Taskade"
  }
  fn details(&self) -> ServiceDetails {
    Self::static_details()
  }
  fn tags(&self) -> Vec<String> {
    self.tags.clone()
  }
  fn title_maxlen(&self) -> usize {
    2000
  }
  fn request_rate_per_sec(&self) -> f64 {
    1.5
  }
  fn notify_formats(&self) -> Vec<crate::types::NotifyFormat> {
    vec![crate::types::NotifyFormat::Text, crate::types::NotifyFormat::Markdown]
  }
  fn url_identifier(&self) -> Option<Vec<String>> {
    Some(vec!["taskade".into(), self.token.clone()])
  }

  fn has_dialect(&self) -> bool {
    true
  }
  fn dialect_convert(&self, body: &str, format: &crate::types::NotifyFormat) -> String {
    if *format == crate::types::NotifyFormat::Markdown { crate::conversion::commonmark::commonmark_headings_to_bold(body) } else { body.to_owned() }
  }

  async fn send(&self, ctx: &NotifyContext) -> Result<bool, NotifyError> {
    let client = build_client(self.verify)?;

    let mime = if ctx.body_format == crate::types::NotifyFormat::Markdown { "text/markdown" } else { "text/plain" };
    let mut lines = ctx.body.lines().map(str::trim).filter(|s| !s.is_empty());
    let (mut task, format) = if ctx.title.is_empty() {
      (lines.next().unwrap_or_default().to_owned(), mime)
    } else {
      (ctx.title.lines().map(str::trim).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" "), "text/plain")
    };
    if task.is_empty() {
      return Ok(false);
    }
    let mut note = lines.collect::<Vec<_>>().join(" ");
    if let Some((i, _)) = task.char_indices().nth(2000) {
      note = format!("{} {note}", task.split_off(i)).trim().to_owned();
    }
    let mut ok = !self.projects.is_empty();
    for project in self.projects.iter().filter(|s| pending(s)) {
      let url = format!("{}/api/v1/projects/{project}/tasks/", service_base("https://www.taskade.com"));
      let id = if let Some(id) = crate::delivery::recall(project, false) {
        id
      } else {
        let req = client
          .post(&url)
          .bearer_auth(&self.token)
          .header("User-Agent", APP_ID)
          .json(&json!({"tasks":[{"contentType":format,"content":task,"placement":"beforeend"}]}));
        let data = response(req, &[200]).await.unwrap_or_default();
        let id = data["item"][0]["id"].clone();
        if id.as_str().is_none_or(str::is_empty) {
          ok = false;
          continue;
        }
        crate::delivery::remember(project, id.clone(), false);
        id
      };
      if !note.is_empty() {
        let req = client
          .put(format!("{url}{}/note", urlencoding::encode(id.as_str().unwrap_or_default())))
          .bearer_auth(&self.token)
          .header("User-Agent", APP_ID)
          .json(&json!({"type":mime,"value":note}));
        if request(req, &[200]).await.is_none() {
          ok = false;
          continue;
        }
      }
      record(project, true);
    }
    Ok(ok)
  }
}
