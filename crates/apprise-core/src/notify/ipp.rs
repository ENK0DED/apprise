//! IPP 1.1 Print-Job transport shared with CUPS.
mod unicode;
use super::http_delivery::*;
use crate::utils::parse::quote;
use std::fmt::Write;

pub struct Ipp {
  pub(super) server: String,
  pub(super) paths: Vec<String>,
  pub(super) secure: bool,
  pub(super) local: bool,
  pub(super) auth: Option<(String, String)>,
  pub(super) verify: bool,
  pub(super) tags: Vec<String>,
}

impl Ipp {
  pub fn from_url(url: &ParsedUrl) -> Option<Self> {
    let host = url.verified_host()?;
    let path = unquote(&url.path);
    let path = path.trim_matches('/');
    Some(Self::new(url, &host, vec![if path.is_empty() { "/ipp/print".into() } else { format!("/{path}") }], false))
  }
  pub(super) fn new(url: &ParsedUrl, host: &str, paths: Vec<String>, local: bool) -> Self {
    let port = if local { 631 } else { url.port.unwrap_or(631) };
    Self {
      server: format!("{host}:{port}"),
      paths,
      secure: !local && matches!(url.schema.as_str(), "cupss" | "ipps"),
      local,
      auth: if local { None } else { auth(url) },
      verify: url.verify_certificate(),
      tags: url.tags(),
    }
  }
  pub fn static_details() -> ServiceDetails {
    ServiceDetails {
      service_name: "IPP Printer",
      service_url: Some("https://www.pwg.org/ipp/"),
      setup_url: Some("https://appriseit.com/services/ipp/"),
      protocols: vec!["ipp", "ipps"],
      description: "Print a PDF notification and its attachments.",
      attachment_support: true,
    }
  }
  pub(super) async fn print(&self, ctx: &NotifyContext, cups: bool) -> Result<bool, NotifyError> {
    if self.paths.is_empty() {
      tracing::warn!("No printer queue was selected.");
      return Ok(false);
    }
    let builder = super::client_builder(self.verify, Default::default());
    #[cfg(unix)]
    let builder = if self.local {
      let Some(socket) = ["/run/cups/cups.sock", "/var/run/cups/cups.sock", "/private/var/run/cupsd"].into_iter().find(|p| std::path::Path::new(p).exists())
      else {
        tracing::warn!("No local CUPS socket was found.");
        return Ok(false);
      };
      builder.no_proxy().unix_socket(socket)
    } else {
      builder
    };
    #[cfg(not(unix))]
    if self.local {
      return Ok(false);
    }
    let client = builder.build().map_err(NotifyError::Http)?;
    let mut jobs = Vec::new();
    let document;
    if !ctx.title.is_empty() || !ctx.body.is_empty() {
      document = if cups {
        if ctx.title.is_empty() { ctx.body.as_bytes().to_vec() } else { format!("{}\n\n{}", ctx.title, ctx.body).into_bytes() }
      } else {
        pdf(&ctx.title, &ctx.body)
      };
      jobs.push((
        document.as_slice(),
        if cups { "text/plain" } else { "application/pdf" },
        if ctx.title.is_empty() { ctx.asset.app_id.as_str() } else { ctx.title.as_str() },
      ));
    }
    for a in &ctx.attachments {
      jobs.push((
        a.data.as_slice(),
        if a.mime_type.is_empty() { "application/octet-stream" } else { &a.mime_type },
        if a.name.is_empty() { "attachment" } else { &a.name },
      ));
    }
    let mut ok = true;
    for (p, path) in self.paths.iter().enumerate() {
      let path = quote(path, "/");
      let suffix = if self.secure { "s" } else { "" };
      let base = format!("http{suffix}://{}", self.server);
      let uri = format!("ipp{suffix}://{}{path}", self.server);
      for (i, (bytes, mime, name)) in jobs.iter().enumerate() {
        let id = format!("{p}:{i}");
        if !pending(&id) {
          continue;
        }
        let mut payload = vec![1, 1, 0, 2, 0, 0, 0, 1, 1];
        let user = self.auth.as_ref().map(|(u, _)| u.as_str()).filter(|u| !u.is_empty()).unwrap_or(&ctx.asset.app_id);
        let job = &name[..name.floor_char_boundary(name.len().min(255))];
        for (tag, key, val) in [
          (71, "attributes-charset", "utf-8"),
          (72, "attributes-natural-language", "en"),
          (69, "printer-uri", uri.as_str()),
          (66, "requesting-user-name", user),
          (66, "job-name", job),
          (73, "document-format", *mime),
        ] {
          payload.push(tag);
          for field in [key, val] {
            let Ok(len) = u16::try_from(field.len()) else { return Ok(false) };
            payload.extend(len.to_be_bytes());
            payload.extend(field.as_bytes());
          }
        }
        payload.push(3);
        payload.extend_from_slice(bytes);
        let mut req =
          client.post(format!("{}{path}", service_base(&base))).header("Content-Type", "application/ipp").header("User-Agent", APP_ID).body(payload);
        if let Some((u, p)) = &self.auth {
          req = req.basic_auth(u, Some(p));
        }
        let accepted = if let Some(r) = request(req, &[200]).await {
          r.bytes().await.is_ok_and(|b| b.len() > 8 && matches!(b[0], 1 | 2) && b[2] == 0 && b[4..8] == [0, 0, 0, 1] && b[8..].contains(&3))
        } else {
          false
        };
        if !record(&id, accepted) {
          tracing::warn!(job = i + 1, "The printer did not accept the IPP job.");
          ok = false;
          break;
        }
      }
    }
    Ok(ok)
  }
}
#[async_trait]
impl Notify for Ipp {
  fn schemas(&self) -> &[&str] {
    &["ipp", "ipps"]
  }
  fn service_name(&self) -> &str {
    "IPP Printer"
  }
  fn details(&self) -> ServiceDetails {
    Self::static_details()
  }
  fn tags(&self) -> Vec<String> {
    self.tags.clone()
  }
  fn attachment_support(&self) -> bool {
    true
  }
  fn request_rate_per_sec(&self) -> f64 {
    0.0
  }
  fn url_identifier(&self) -> Option<Vec<String>> {
    Some(vec![if self.secure { "ipps" } else { "ipp" }.into(), self.server.clone(), self.paths[0].clone(), self.auth.clone().unwrap_or_default().0])
  }
  async fn send(&self, ctx: &NotifyContext) -> Result<bool, NotifyError> {
    self.print(ctx, false).await
  }
}

// A Courier row is 80 characters. Work in characters, including when a
// long word needs splitting. Retain indentation and explicit blank lines.
fn wrap_row(rows: &mut Vec<(u8, String)>, font: u8, line: &str) {
  let mut chars = Vec::new();
  for c in line.chars() {
    if c == '\t' {
      chars.extend(std::iter::repeat_n(' ', 4 - chars.len() % 4));
    } else {
      chars.push(if c.is_control() { ' ' } else { c });
    }
  }
  let mut tail = chars.as_slice();
  while tail.len() > 80 {
    let end = if tail[80].is_whitespace() { 80 } else { tail[..80].iter().rposition(|c| c.is_whitespace()).filter(|&i| i > 0).unwrap_or(80) };
    rows.push((font, tail[..end].iter().collect::<String>().trim_end().to_owned()));
    tail = &tail[end..];
    while tail.first().is_some_and(|c| c.is_whitespace()) {
      tail = &tail[1..];
    }
    if tail.is_empty() {
      return;
    }
  }
  rows.push((font, tail.iter().collect::<String>().trim_end().to_owned()));
}

// A4 pages in the built-in Courier fonts. PDF offsets count bytes, so
// encode text before measuring streams and building the cross-reference.
fn pdf(title: &str, body: &str) -> Vec<u8> {
  let mut rows = Vec::new();
  if !title.is_empty() {
    wrap_row(&mut rows, 2, &title.replace(['\r', '\n'], " "));
    rows.push((1, String::new()));
  }
  for line in body.replace("\r\n", "\n").replace(['\r', '\u{000b}', '\u{000c}', '\u{0085}', '\u{2028}', '\u{2029}'], "\n").lines() {
    wrap_row(&mut rows, 1, line);
  }
  if rows.is_empty() {
    rows.push((1, String::new()));
  }
  let mut objects = vec![b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(), vec![]];
  for font in ["Courier", "Courier-Bold"] {
    objects.push(format!("<< /Type /Font /Subtype /Type1 /BaseFont /{font} /Encoding /WinAnsiEncoding >>").into_bytes());
  }
  let extra = unicode::embed(&mut rows, &mut objects);
  let mut kids = String::new();
  for page in rows.chunks(60) {
    let n = objects.len() + 1;
    write!(kids, "{n} 0 R ").unwrap();
    objects.push(
      format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F1 3 0 R /F2 4 0 R{extra} >> >> /Contents {} 0 R >>", n + 1)
        .into_bytes(),
    );
    let mut stream = b"BT 12 TL 54 790 Td\n".to_vec();
    for (font, line) in page {
      if *font == 3 {
        stream.extend(format!("/F3 10 Tf T* <{line}> Tj\n").bytes());
        continue;
      }
      stream.extend(format!("/F{font} 10 Tf T* (").bytes());
      for c in line.chars() {
        if matches!(c, '\\' | '(' | ')') {
          stream.push(b'\\');
        }
        let mut buf = [0; 4];
        let (bytes, _, error) = encoding_rs::WINDOWS_1252.encode(c.encode_utf8(&mut buf));
        stream.push(if error { b'?' } else { bytes[0] });
      }
      stream.extend(b") Tj\n");
    }
    stream.extend(b"ET\n");
    let mut obj = format!("<< /Length {} >>\nstream\n", stream.len()).into_bytes();
    obj.extend(stream);
    obj.extend(b"endstream");
    objects.push(obj);
  }
  objects[1] = format!("<< /Type /Pages /Kids [{kids}] /Count {} >>", rows.len().div_ceil(60)).into_bytes();
  let mut pdf = b"%PDF-1.4\n".to_vec();
  let size = objects.len() + 1;
  let mut xref = format!("xref\n0 {size}\n0000000000 65535 f \n");
  for (i, obj) in objects.into_iter().enumerate() {
    writeln!(xref, "{:010} 00000 n ", pdf.len()).unwrap();
    pdf.extend(format!("{} 0 obj\n", i + 1).bytes());
    pdf.extend(obj);
    pdf.extend(b"\nendobj\n");
  }
  pdf.extend(format!("{xref}trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{}\n%%EOF\n", pdf.len()).bytes());
  pdf
}

#[test]
fn print_layout() {
  let mut rows = Vec::new();
  wrap_row(&mut rows, 1, "a\tb");
  wrap_row(&mut rows, 1, &format!("{} more", "é".repeat(80)));
  assert_eq!(rows, [(1, "a   b".to_owned()), (1, "é".repeat(80)), (1, "more".to_owned())]);
  let bytes = pdf("Test (A)", &"\na\u{2028}b".repeat(31));
  let doc = String::from_utf8_lossy(&bytes);
  assert!(doc.contains("/Count 2"));
  assert!(doc.contains(r"Test \(A\)"));
  let start = doc.rsplit_once("startxref\n").unwrap().1.lines().next().unwrap().parse::<usize>().unwrap();
  assert!(bytes[start..].starts_with(b"xref\n"));
}

#[test]
fn unicode_print_job() {
  let bytes = pdf("Δοκιμή", &"Привет 🙂\n".repeat(62));
  let doc = String::from_utf8_lossy(&bytes);
  for expected in ["/Count 2", "/FontFile2", "/ToUnicode", "<0394>", "<041F>", "<D83DDE42>"] {
    assert!(doc.contains(expected), "{expected}");
  }
  assert!(!String::from_utf8_lossy(&pdf("Café", "€")).contains("/FontFile2"));
}
