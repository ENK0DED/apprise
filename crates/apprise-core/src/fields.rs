//! Editable notification URLs. Keep the written authority separate from
//! query overrides. In particular, a mail URL may put the password in the
//! user slot and the account in a separate `?user=` argument.
//!
//! All text fields are decoded. These values can include secrets. Use
//! [`UrlFields::masked`] for display and never persist that copy as a URL.
use crate::registry;
use crate::utils::parse::{ParsedUrl, URL_SEGMENT_SAFE_CHARS, parse_qsd, quote, unquote};
use serde::{Deserialize, Serialize};
use std::fmt::Write;

mod form;
pub use form::{ServiceForm, form_defaults, form_to_url, missing_fields, parse_form, url_templates};

const HIDDEN: &str = "****";

/// The editable parts of an Apprise service URL. The query is a sequence
/// so repeated keys and the ordering of custom headers survive editing.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UrlFields {
  pub schema: String,
  pub user: Option<String>,
  pub password: Option<String>,
  pub host: Option<String>,
  pub port: Option<u16>,
  /// One item per segment. An empty last item represents a trailing slash.
  pub path: Vec<String>,
  pub query: Vec<(String, String)>,
}

/// Resolve native links and validate the service without sending anything.
pub fn parse_fields(url: &str) -> Option<UrlFields> {
  registry::from_url(url)?.url_fields()
}

impl UrlFields {
  pub(crate) fn from_parsed(parsed: &ParsedUrl) -> Option<Self> {
    // A YAML constructor-only value has no URL representation. Refuse to
    // lose it, particularly when it selects a different account or sender.
    if !parsed.kwargs.is_empty() {
      return None;
    }
    // Rocket.Chat allows a literal slash in its webhook credential. Escape
    // this separator before splitting the authority from the path.
    if matches!(parsed.schema.as_str(), "rocket" | "rockets")
      && let Some((_, hook)) = crate::notify::rocketchat::split_webhook(&parsed.raw)
      && hook.contains('/')
    {
      let raw = parsed.raw.replacen(&format!("{hook}@"), &format!("{}@", quote(&hook, "")), 1);
      return Self::components(&ParsedUrl::parse(&raw)?);
    }
    Self::components(parsed)
  }

  fn components(parsed: &ParsedUrl) -> Option<Self> {
    let original = ParsedUrl::parse(&parsed.raw)?;
    let (base, query) = parsed.raw.split_once('?').unwrap_or((&parsed.raw, ""));
    let authority = ParsedUrl::parse(base).unwrap_or_default();
    let mut args = Vec::new();
    if parsed.qsd_ordered() == original.qsd_ordered() {
      for item in query.split(['&', ';']).filter(|s| !s.is_empty()) {
        // Parse each pair separately so duplicate keys are retained.
        args.extend(parse_qsd(item, false).qsd);
      }
    } else {
      args.extend(parsed.qsd_ordered().into_iter().map(|(k, v)| (k.to_owned(), v.to_owned())));
    }
    let path = if parsed.path.is_empty() {
      if base.ends_with('/') && !base.ends_with("://") { vec![String::new()] } else { Vec::new() }
    } else {
      parsed.path.split('/').map(unquote).collect()
    };
    Some(Self {
      schema: parsed.schema.clone(),
      user: if parsed.user == original.user { authority.user } else { parsed.user.clone() },
      password: if parsed.password == original.password { authority.password } else { parsed.password.clone() },
      host: parsed.host.clone(),
      port: if parsed.port == original.port { authority.port } else { parsed.port },
      path,
      query: args,
    })
  }

  /// Replace a query option case-insensitively, removing superseded copies.
  pub fn set_arg(&mut self, name: &str, value: &str) {
    self.query.retain(|(k, _)| !k.eq_ignore_ascii_case(name));
    self.query.push((name.to_owned(), value.to_owned()));
  }

  /// Return a display-only copy. Any position may be a provider credential,
  /// including the host, a routing segment, or a custom argument.
  pub fn masked(&self) -> Self {
    let mut copy = self.clone();
    for v in copy.user.iter_mut().chain(&mut copy.password).chain(&mut copy.host).chain(&mut copy.path).chain(copy.query.iter_mut().map(|(_, v)| v)) {
      if !v.is_empty() {
        *v = HIDDEN.to_owned();
      }
    }
    copy
  }

  /// Encode the fields and verify that the registered provider accepts them.
  pub fn to_url(&self) -> Option<String> {
    fields_to_url(self)
  }
}

/// Assemble a validated URL from decoded fields, quoting each value once.
pub fn fields_to_url(fields: &UrlFields) -> Option<String> {
  let schema = fields.schema.to_ascii_lowercase();
  if !registry::is_supported_schema(&schema) {
    return None;
  }
  let mut url = format!("{schema}://");
  if fields.user.is_some() || fields.password.is_some() {
    if let Some(user) = &fields.user {
      url.push_str(&quote(user, ""));
    }
    if let Some(pass) = &fields.password {
      url.push(':');
      url.push_str(&quote(pass, ""));
    }
    url.push('@');
  }
  if let Some(host) = &fields.host {
    let safe = if host.starts_with('[') && host.ends_with(']') { "[]:" } else { "" };
    url.push_str(&quote(host, safe));
  }
  if let Some(port) = fields.port {
    write!(url, ":{port}").unwrap();
  }
  for part in &fields.path {
    url.push('/');
    url.push_str(&quote(part, URL_SEGMENT_SAFE_CHARS));
  }
  for (i, (k, v)) in fields.query.iter().enumerate() {
    if k.trim().is_empty() {
      return None;
    }
    url.push(if i == 0 { '?' } else { '&' });
    url.push_str(&quote(k, ":"));
    url.push('=');
    url.push_str(&quote(v, ""));
  }
  if fields.user.iter().chain(&fields.password).chain(&fields.host).chain(&fields.path).chain(fields.query.iter().map(|(_, v)| v)).any(|v| v == HIDDEN) {
    return None;
  }
  registry::from_url(&url)?;
  Some(url)
}

#[cfg(test)]
mod tests {
  use super::*;
  #[test]
  fn editable_urls() {
    for raw in [
      "jsons://:p%40ss@[::1]:443/a%2Fb/c%25/?+Header=secret&:type=alert&-drop=&emojis=yes",
      "jsons://password@example.org?user=me%40example.org&cto=20",
      #[cfg(feature = "email")]
      "mailtos://password@example.org?user=me%40example.org&to=a%40example.org&cto=20",
      "json://localhost?arg=a&arg=b&to=one%2Ctwo&link=https%3A%2F%2Fexample.org%2F%3Fa%3D%2526",
      "tgram://123456:secret/123456",
      "rockets://user:web/token@localhost/@user/?mode=webhook",
      "rockets://web/token@localhost/@user",
      "revolt://token/a/b?emojis=no",
      "https://hook2push.com/h/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa?urgent=yes",
    ] {
      let mut fields = parse_fields(raw).expect(raw);
      let rebuilt = fields.to_url().expect(raw);
      assert!(parse_fields(&rebuilt).as_ref() == Some(&fields), "{raw} did not round-trip");
      fields.set_arg("retry", "3");
      assert_eq!(registry::parse_service_url(&fields.to_url().unwrap()).unwrap().get("retry"), Some("3"));
    }
  }
  #[test]
  fn quoted_edits_and_masking() {
    let mut f = parse_fields("json://user:secret@localhost/route?+Header=secret").unwrap();
    f.path[0] = "a/b #1".into();
    f.set_arg("click", "https://example.org/?q=a%26b&n=1");
    let url = f.to_url().unwrap();
    assert!(url.contains("/a%2Fb%20%231?"));
    assert!(parse_fields(&url).unwrap() == f);
    let hidden = f.masked();
    assert!(hidden.to_url().is_none());
    assert!(!serde_json::to_string(&hidden).unwrap().contains("secret"));
    f.schema = "unknown".into();
    assert!(f.to_url().is_none());
  }
}
