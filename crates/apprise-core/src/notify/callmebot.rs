//! Route messages and calls through CallMeBot.
use super::http_delivery::*;

pub struct CallMeBot {
  mode: &'static str,
  token: Option<String>,
  recipients: Vec<String>,
  options: Vec<(String, String)>,
  verify: bool,
  tags: Vec<String>,
}
impl CallMeBot {
  pub fn from_url(url: &ParsedUrl) -> Option<Self> {
    let mut parts = url.path_parts.clone();
    if let Some(mut host) = url.host.clone() {
      if url.raw.split_once("://").is_some_and(|(_, v)| v.starts_with('@')) {
        host.insert(0, '@');
      }
      parts.insert(0, host);
    }
    let mode = arg(url, "mode").unwrap_or_default().to_ascii_lowercase();
    let explicit =
      if mode.is_empty() { None } else { Some(["whatsapp", "signal", "messenger", "telegram", "call"].into_iter().find(|m| m.starts_with(&mode))?) };
    let mut token = arg(url, "apikey");
    if token.is_none() && !matches!(explicit, Some("telegram" | "call")) && parts.first().is_some_and(|s| !s.starts_with('@')) {
      token = Some(parts.remove(0));
    }
    parts.extend(arg(url, "to"));
    let uuid = regex_lite::Regex::new(r"(?i)^[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}$").ok()?;
    let user = regex_lite::Regex::new(r"(?i)^@?[a-z][a-z0-9_]{4,31}$").ok()?;
    let mut entries = Vec::new();
    for part in parts.iter().flat_map(|s| s.split([',', ';', '|'])) {
      if part.split_whitespace().all(|w| uuid.is_match(w) || user.is_match(w)) {
        entries.extend(part.split_whitespace().map(str::to_owned));
      } else {
        entries.extend(crate::utils::phone::parse_phone_no_with_prefix(&[part]));
      }
    }
    let mode = explicit.unwrap_or_else(|| {
      if token.is_none() {
        "telegram"
      } else if entries.is_empty() {
        "messenger"
      } else if entries.iter().all(|s| uuid.is_match(s)) {
        "signal"
      } else {
        "whatsapp"
      }
    });
    if matches!(mode, "telegram" | "call") {
      token = None;
    } else if token.as_ref().is_none_or(|t| t.trim().is_empty() || t.len() > 128 || t.contains(char::is_whitespace)) {
      return None;
    }
    let mut recipients = Vec::new();
    for s in entries {
      if mode == "signal" && uuid.is_match(&s) {
        recipients.push(s.to_ascii_lowercase());
      } else if matches!(mode, "telegram" | "call") && user.is_match(&s) {
        recipients.push(format!("@{}", s.trim_prefix('@')));
      } else if matches!(mode, "whatsapp" | "signal" | "call")
        && let Some(n) = crate::utils::phone::is_phone_no(&s, 10)
      {
        recipients.push(format!("+{}", n.full));
      }
    }
    let mut options = Vec::new();
    for (name, param) in [("repeat", "rpt"), ("timeout", "timeout"), ("cc", "cc"), ("lang", "lang")] {
      if let Some(mut v) = arg(url, name) {
        match name {
          "repeat" => {
            if !(1..=3).contains(&v.parse::<u8>().ok()?) {
              return None;
            }
          }
          "timeout" => {
            if v.parse::<u32>().ok()? == 0 {
              return None;
            }
          }
          "cc" => {
            v = choice(&v, &["yes", "no", "missed", "only"])?.to_owned();
          }
          _ => {}
        }
        if mode == "call" {
          options.push((param.to_owned(), v));
        }
      }
    }
    if mode == "messenger" {
      recipients = vec![String::new()];
    }
    if mode == "telegram" && !recipients.is_empty() {
      recipients = vec![recipients.join("|")];
      options.push(("links".into(), if url.get("preview").is_some_and(parse_bool) { "yes" } else { "no" }.into()));
    }

    Some(Self { mode, token, recipients, options, verify: url.verify_certificate(), tags: url.tags() })
  }
  pub fn static_details() -> ServiceDetails {
    ServiceDetails {
      service_name: "CallMeBot",
      service_url: Some("https://www.callmebot.com/"),
      setup_url: Some("https://appriseit.com/services/callmebot/"),
      protocols: vec!["callmebot"],
      description: "Route messages and calls through CallMeBot.",
      attachment_support: false,
    }
  }
}

#[async_trait]
impl Notify for CallMeBot {
  fn schemas(&self) -> &[&str] {
    &["callmebot"]
  }
  fn service_name(&self) -> &str {
    "CallMeBot"
  }
  fn details(&self) -> ServiceDetails {
    Self::static_details()
  }
  fn tags(&self) -> Vec<String> {
    self.tags.clone()
  }
  fn title_maxlen(&self) -> usize {
    0
  }
  fn url_identifier(&self) -> Option<Vec<String>> {
    Some(vec!["callmebot".into(), self.mode.into(), self.token.clone().unwrap_or_default()])
  }

  fn body_maxlen(&self) -> usize {
    if self.mode == "call" { 256 } else { 1000 }
  }
  fn request_rate_per_sec(&self) -> f64 {
    if self.mode == "call" { 65.0 } else { 10.0 }
  }

  async fn send(&self, ctx: &NotifyContext) -> Result<bool, NotifyError> {
    let client = build_client(self.verify)?;

    let (base, path) = match self.mode {
      "signal" => ("https://signal.callmebot.com", "signal/send.php"),
      mode => (
        "https://api.callmebot.com",
        match mode {
          "call" => "start.php",
          "messenger" => "facebook/send.php",
          "telegram" => "text.php",
          _ => "whatsapp.php",
        },
      ),
    };
    let mut ok = !self.recipients.is_empty();
    for id in self.recipients.iter().filter(|s| pending(s)) {
      let mut req = client.get(format!("{}/{path}", service_base(base))).header("User-Agent", APP_ID).query(&self.options).query(&[("text", &ctx.body)]);
      if let Some(token) = &self.token {
        req = req.query(&[("apikey", token)]);
      }
      if !id.is_empty() {
        req = req.query(&[(if self.token.is_some() { "phone" } else { "user" }, id)]);
      }
      super::throttle().await;
      let sent = match req.send().await {
        Ok(r) if r.status().is_success() && !matches!(r.status().as_u16(), 203 | 208) => {
          let Ok(page) = r.text().await else {
            ok = false;
            continue;
          };
          let page = page.to_lowercase();
          let text = ctx.body.to_lowercase();
          let said = |phrase: &str| page.matches(phrase).count() > text.matches(phrase).count();
          (self.mode != "whatsapp" || said("message queued"))
            && ![
              "apikey is invalid",
              "account is paused",
              "permission denied",
              "calls disabled",
              "not activated",
              "as spam",
              "too many requests",
              "there was an error",
            ]
            .into_iter()
            .any(said)
        }
        _ => false,
      };
      ok &= record(id, sent);
    }
    Ok(ok)
  }
}
