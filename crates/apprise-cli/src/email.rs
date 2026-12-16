//! Convert a message on standard input into an in-memory notification.
use apprise_core::{Attachment, NotifyContext};
use base64::Engine;
use mailparse::{DispositionType, MailHeaderMap, ParsedMail};

fn header(mail: &ParsedMail<'_>, key: &str) -> Option<String> {
  let raw = mail.headers.get_first_header(key)?;
  if raw.get_value_raw().len() > 16384 {
    return None;
  }
  let text = raw.get_value().split_whitespace().collect::<Vec<_>>().join(" ");
  (!text.is_empty()).then_some(text)
}

fn filename(name: Option<&String>, mime: &str, index: usize) -> String {
  let mut value = name.filter(|s| s.len() <= 2048).and_then(|s| s.rsplit(['/', '\\']).next()).unwrap_or_default().to_owned();
  value.retain(|c| !c.is_control() && !matches!(c,'\u{061c}'|'\u{200e}'|'\u{200f}'|'\u{2028}'|'\u{2029}'|'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'));
  match value.trim() {
    "" | "." | ".." => {
      let ext = apprise_core::attachment::guess_extension(mime).unwrap_or_else(|| ".dat".into());
      format!("attachment-{index}{ext}")
    }
    s => s.to_owned(),
  }
}

// Only touch structural MIME headers. Parentheses in quoted parameters,
// ordinary headers and attachment bytes must survive unchanged.
fn normalize_headers(input: &[u8]) -> Result<Vec<u8>, &'static str> {
  let mut out = Vec::with_capacity(input.len());
  let mut in_headers = true;
  let mut boundaries: Vec<String> = Vec::new();
  let mut lines = input.split_inclusive(|&b| b == b'\n').peekable();
  let mut count = 0;
  while let Some(line) = lines.next() {
    if !in_headers {
      out.extend_from_slice(line);
      if let Some(marker) = line.strip_prefix(b"--")
        && let Some(i) = boundaries.iter().rposition(|b| marker.trim_ascii_end() == b.as_bytes())
      {
        boundaries.truncate(i + 1);
        in_headers = true;
        count += 1;
        if count > 10000 || boundaries.len() > 20 {
          return Err("Email exceeds the MIME nesting or part limit");
        }
      }
      continue;
    }
    if line.trim_ascii().is_empty() {
      in_headers = false;
      out.extend_from_slice(line);
      continue;
    }
    let Some(colon) = line.iter().position(|&b| b == b':') else {
      out.extend_from_slice(line);
      continue;
    };
    let field = &line[..colon];
    if ![b"Content-Type".as_slice(), b"Content-Disposition", b"Content-Transfer-Encoding"].iter().any(|f| field.eq_ignore_ascii_case(f)) {
      out.extend_from_slice(line);
      continue;
    }
    let mut value = line[colon + 1..].trim_ascii().to_vec();
    while lines.peek().is_some_and(|l| l.starts_with(b" ") || l.starts_with(b"\t")) {
      value.push(b' ');
      value.extend_from_slice(lines.next().unwrap().trim_ascii());
    }
    let mut value = apprise_core::utils::email::uncomment(&String::from_utf8_lossy(&value));
    if field.eq_ignore_ascii_case(b"Content-Type") {
      let end = value.find(';').unwrap_or(value.len());
      let mime = value[..end].split_whitespace().collect::<String>();
      value.replace_range(..end, &mime);
      let ct = mailparse::parse_content_type(&value);
      if ct.mimetype.starts_with("multipart/")
        && let Some(boundary) = ct.params.get("boundary")
      {
        boundaries.push(boundary.clone());
      }
    }
    out.extend_from_slice(&line[..=colon]);
    out.push(b' ');
    out.extend_from_slice(value.trim().as_bytes());
    out.extend_from_slice(b"\r\n");
  }
  Ok(out)
}

fn decoded_body(part: &ParsedMail<'_>) -> Vec<u8> {
  use mailparse::body::Body;
  if let Ok(bytes) = part.get_body_raw() {
    return bytes;
  }
  match part.get_body_encoded() {
    Body::Base64(b) => {
      let raw = b.get_raw();
      let mut filtered = raw.iter().copied().filter(|v| v.is_ascii_alphanumeric() || matches!(v, b'+' | b'/' | b'=')).collect::<Vec<_>>();
      if let Some(end) = filtered.iter().position(|v| *v == b'=') {
        filtered.truncate(end);
      }
      base64::engine::general_purpose::STANDARD_NO_PAD.decode(filtered).unwrap_or_else(|_| raw.to_vec())
    }
    Body::QuotedPrintable(b) => b.get_raw().to_vec(),
    Body::SevenBit(b) | Body::EightBit(b) => b.get_raw().to_vec(),
    Body::Binary(b) => b.get_raw().to_vec(),
  }
}

pub fn parse(input: &[u8], limit: usize) -> Result<NotifyContext, &'static str> {
  let normalized = normalize_headers(input)?;
  let mail = mailparse::parse_mail(&normalized).map_err(|_| "Invalid MIME message")?;
  let title = header(&mail, "Subject").unwrap_or_else(|| "(no subject)".into());
  let mut body = format!("From: {}", header(&mail, "From").as_deref().unwrap_or("(unknown sender)"));
  if let Some(date) = header(&mail, "Date") {
    body.push_str("\nDate: ");
    body.push_str(&date);
  }
  let mut files = Vec::new();
  let mut omitted = 0;
  let mut best = 3;
  let mut text = "(empty body)".to_owned();
  let mut stack = vec![(&mail, 0)];
  let mut count = 0;
  while let Some((part, depth)) = stack.pop() {
    count += 1;
    if depth > 20 || count > 10001 {
      return Err("Email exceeds the MIME nesting or part limit");
    }
    let disposition = part.get_content_disposition();
    let name = disposition.params.get("filename").or_else(|| part.ctype.params.get("name"));
    let attached = !matches!(disposition.disposition, DispositionType::Inline);
    let mime = &part.ctype.mimetype;
    if !attached && (name.is_none() || depth == 0) && mime.starts_with("multipart/") && !part.subparts.is_empty() {
      stack.extend(part.subparts.iter().rev().map(|p| (p, depth + 1)));
      continue;
    }
    if !attached && name.is_none() && mime.starts_with("text/") {
      let rank = match mime.as_str() {
        "text/plain" => 0,
        "text/html" => 1,
        _ => 2,
      };
      if rank >= best {
        continue;
      }
      let bytes = decoded_body(part);
      let codec = part.ctype.params.get("charset").and_then(|v| encoding_rs::Encoding::for_label(v.as_bytes())).unwrap_or(encoding_rs::UTF_8);
      let decoded = codec.decode(&bytes).0;
      if !decoded.trim().is_empty() {
        text = decoded.replace("\r\n", "\n").trim_matches('\n').to_owned();
        best = rank;
      }
    } else {
      if files.len() >= limit {
        omitted += 1;
        continue;
      }
      let data = if part.subparts.is_empty() { decoded_body(part) } else { part.raw_bytes.to_vec() };
      if data.is_empty() {
        omitted += 1;
        continue;
      }
      let name = filename(name, mime, files.len() + 1);
      let mime_type = if mime == "application/octet-stream" || apprise_core::attachment::guess_extension(mime).is_none() {
        apprise_core::attachment::guess_mime(&name).unwrap_or_else(|| mime.clone())
      } else {
        mime.clone()
      };
      files.push(Attachment { name, mime_type, data });
    }
  }
  body.push_str("\n\n");
  body.push_str(&text);
  if omitted > 0 {
    let more = if files.is_empty() { "" } else { "more " };
    let verb = if omitted == 1 { " was" } else { "s were" };
    body.push_str(&format!("\n\n({omitted} {more}attachment{verb} not sent.)"));
  }
  Ok(NotifyContext { title, body, attachments: files, ..Default::default() })
}

#[cfg(test)]
mod tests {
  use super::*;
  #[test]
  fn comments_and_damaged_base64() {
    let raw=b"Content-Type: multipart/mixed; boundary=m (note)\n\n--m\nContent-Type: text (note) / plain; charset=iso-8859-1 (Latin)\nContent-Disposition: inline (note)\nContent-Transfer-Encoding: base64 (note)\n\nY2Fm!6Q==\n--m--\n";
    let ctx = parse(raw, 5).unwrap();
    assert!(ctx.body.ends_with("caf\u{e9}"), "{}", ctx.body);
    assert!(ctx.attachments.is_empty());
  }
  #[test]
  fn multipart_email() {
    let raw=b"From: Sender <x@example.com>\r\nSubject: =?utf-8?B?Y2Fmw6k=?=\r\nDate: Monday\r\nContent-Type: multipart/mixed; boundary=b\r\n\r\n--b\r\nContent-Type: text/html\r\n\r\n<b>HTML</b>\r\n--b\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nplain\r\n--b\r\nContent-Type: application/pdf\r\nContent-Disposition: attachment; filename=\"../one.pdf\"\r\nContent-Transfer-Encoding: base64\r\n\r\nYQ==\r\n--b--\r\n";
    let mail = parse(raw, 50).unwrap();
    assert_eq!(mail.title, "café");
    assert_eq!(mail.body, "From: Sender <x@example.com>\nDate: Monday\n\nplain");
    assert_eq!(mail.attachments[0].name, "one.pdf");
    assert_eq!(mail.attachments[0].data, b"a");
    let no_files = parse(raw, 0).unwrap();
    assert!(no_files.attachments.is_empty());
    assert!(no_files.body.ends_with("(1 attachment was not sent.)"));
  }
  #[test]
  fn reject_deep_mail() {
    let mut mail = "Subject: Nested\n\nhello".to_string();
    for i in 0..21 {
      mail = format!("Content-Type: multipart/mixed; boundary=x{i}\n\n--x{i}\n{mail}\n--x{i}--\n");
    }
    assert!(parse(mail.as_bytes(), 50).is_err());
  }
}
