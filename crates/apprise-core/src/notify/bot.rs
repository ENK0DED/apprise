//! Token and recipient syntax shared by Zalo and Bale.
use crate::utils::email::parse_list;
use crate::utils::parse::{ParsedUrl, unquote};
/// `^[0-9]+:[A-Z0-9_-]+$` (case-insensitive)
fn is_bot_token(token: &str) -> bool {
  token.split_once(':').is_some_and(|(id, secret)| {
    !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) && !secret.is_empty() && secret.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
  })
}

/// Upstream's rewrite of `{schema}://{bot_id}:` (or `%3A`) to
/// `{schema}://{bot_id}/` before parsing. The colon inside the Bot Token
/// looks like a port to a URL parser, so the token is split across the
/// host and the first path entry instead. `None` when the URL does not
/// start that way.
pub(crate) fn token_colon_to_slash(url: &str) -> Option<String> {
  let (schema, rest) = url.split_once("://")?;
  if schema.is_empty() || !schema.chars().all(|c| c.is_ascii_alphanumeric()) {
    return None;
  }
  let id = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
  if id == 0 {
    return None;
  }
  let after = &rest[id..];
  let secret = after.strip_prefix(':').or_else(|| after.get(..3).filter(|p| p.eq_ignore_ascii_case("%3A")).map(|_| &after[3..]))?;
  Some(format!("{}://{}/{}", schema, &rest[..id], secret))
}

pub(super) fn token_and_targets(url: &ParsedUrl) -> Option<(String, Vec<String>)> {
  // The registry applies token_colon_to_slash() before parsing. A URL
  // parsed without it has the secret as a port (leading zeros lost) or
  // left in the host, so parse it again the upstream way.
  let reparsed;
  let url = match token_colon_to_slash(&url.raw) {
    Some(raw) if url.port.is_some() || url.host.as_deref().is_some_and(|h| h.contains(':')) => {
      let mut p = ParsedUrl::parse(&raw)?;
      p.assigned_tags = url.assigned_tags.clone();
      reparsed = p;
      &reparsed
    }
    _ => url,
  };
  let host = url.host.clone().unwrap_or_default();
  let mut entries = url.path_parts.clone();

  let token = match url.get("token").filter(|t| !t.is_empty()) {
    Some(token) => {
      // The whole Bot Token was given as ?token=, so the host and path
      // are all Chat IDs
      if !host.is_empty() {
        entries.insert(0, host);
      }
      // Upstream unquotes ?token= once more
      unquote(token)
    }
    None => {
      let secret = if entries.is_empty() { String::new() } else { entries.remove(0) };
      format!("{host}:{secret}")
    }
  };

  if let Some(to) = url.get("to").filter(|t| !t.is_empty()) {
    // Upstream's URLBase.parse_list() also unquotes each entry
    entries.extend(parse_list(&[to]).iter().map(|t| unquote(t)));
  }

  if !is_bot_token(&token) {
    tracing::warn!("An invalid {} Bot Token was specified.", if url.schema == "zalo" { "Zalo" } else { "Bale" });
    return None;
  }
  Some((token, parse_list(&entries)))
}
