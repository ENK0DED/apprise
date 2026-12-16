//! Extract unindented Python-Markdown fenced code before HTML processing.
use super::{escape_attrib, pystr, store_html};
use std::collections::HashMap;

fn attributes(info: &str) -> Option<(String, String)> {
  let mut id = "";
  let mut classes = Vec::new();
  if let Some(attrs) = info.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
    let mut rest = attrs.trim_start();
    while !rest.is_empty() {
      let end = rest.find([' ', '=', '}']).unwrap_or(rest.len());
      if end == 0 {
        return None;
      }
      let (name, tail) = rest.split_at(end);
      if let Some(value) = tail.strip_prefix('=') {
        // A quoted value can contain whitespace, dots and closing braces.
        let (value, after) = match value.chars().next() {
          Some(quote @ ('\'' | '"')) => value[1..].split_once(quote)?,
          _ => value.split_at(value.find([' ', '}']).unwrap_or(value.len())),
        };
        match name {
          "id" => id = value,
          "." => classes.push(value),
          _ => {}
        }
        rest = after.trim_start();
      } else {
        if let Some(class) = name.strip_prefix('.') {
          classes.push(class);
        }
        if let Some(anchor) = name.strip_prefix('#') {
          id = anchor;
        }
        rest = tail.trim_start();
      }
    }
  } else {
    let info = info.trim_end();
    let mut lang = info.trim_prefix('.');
    if let Some((before, lines)) = lang.split_once("hl_lines=") {
      let q = lines.chars().next()?;
      if !matches!(q, '\'' | '"') || lines.len() < 2 || !lines.ends_with(q) {
        return None;
      }
      lang = before.trim_end();
    }
    if !lang.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '#' | '.' | '+' | '-')) {
      return None;
    }
    if !lang.is_empty() {
      classes.push(lang);
    }
  }
  let mut pre = String::new();
  if !id.is_empty() {
    pre = format!(" id=\"{}\"", escape_attrib(id));
  }
  if classes.len() > 1 {
    pre.push_str(&format!(" class=\"{}\"", escape_attrib(&classes[1..].join(" "))));
  }
  let code = classes.first().map_or_default(|lang| format!(" class=\"language-{}\"", escape_attrib(lang)));
  Some((pre, code))
}

pub(super) fn extract(source: String, stash: &mut Vec<String>) -> String {
  if !source.contains("```") && !source.contains("~~~") {
    return source;
  }
  // Index matching closers once. Re-scanning to the end for each unmatched
  // opening line makes long messages with many fences quadratic.
  let mut closers = HashMap::new();
  let mut matches = Vec::new();
  let mut end = source.len();
  for line in source.split_inclusive('\n').rev() {
    let start = end - line.len();
    let next = end;
    end = start;
    let Some(ch @ (b'~' | b'`')) = line.bytes().next() else { continue };
    let width = line.bytes().take_while(|&b| b == ch).count();
    if width < 3 {
      continue;
    }
    let info = line[width..].trim_end_matches('\n').trim_start_matches(' ');
    if let Some(&(close, after)) = closers.get(&(ch, width))
      && let Some((pre, code)) = attributes(info)
    {
      matches.push((start, next, close, after, pre, code));
    }
    if info.is_empty() {
      closers.insert((ch, width), (start, next - 1));
    }
  }
  let mut output = String::with_capacity(source.len());
  let mut cursor = 0;
  for (start, body, close, after, pre, code) in matches.into_iter().rev() {
    if start < cursor {
      continue;
    }
    let text = pystr::escape_html(&source[body..close]).replace('"', "&quot;");
    let placeholder = store_html(stash, format!("<pre{pre}><code{code}>{text}</code></pre>"));
    output.push_str(&source[cursor..start]);
    output.push('\n');
    output.push_str(&placeholder);
    output.push('\n');
    cursor = after;
  }
  output.push_str(&source[cursor..]);
  output
}
#[cfg(test)]
mod tests {
  use super::super::{markdown_to_html, markdown_to_html_with};
  #[test]
  fn fenced_code_and_extensions() {
    let input = "Output:\n```python\nif a < b:\n    print(\"a & b\")\n```\nDone";
    assert_eq!(
      markdown_to_html(input),
      "<p>Output:</p>\n<pre><code class=\"language-python\">if a &lt; b:\n    print(&quot;a &amp; b&quot;)\n</code></pre>\n<p>Done</p>"
    );
    assert_eq!(markdown_to_html("~~~\n1\n2\n~~~"), "<pre><code>1\n2\n</code></pre>");
    assert_eq!(markdown_to_html("```` {.rs #x .wide}\n```\n````"), "<pre id=\"x\" class=\"wide\"><code class=\"language-rs\">```\n</code></pre>");
    assert_eq!(
      markdown_to_html("~~~{.rs id=\"abc\" title=\"my .env file\"}\nexample\n~~~"),
      "<pre id=\"abc\"><code class=\"language-rs\">example\n</code></pre>"
    );
    assert!(!markdown_to_html_with(input, &[]).contains("<pre>"));
  }
}
