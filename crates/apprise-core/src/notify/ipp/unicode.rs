//! Embed one fixed-width font for all rows outside the WinAnsi repertoire.
//! Assign a CID per character (not per glyph), so text extraction preserves
//! even characters for which the printer must show a replacement glyph.
use flate2::{Compression, write::ZlibEncoder};
use std::collections::BTreeMap;
use std::fmt::Write;
use std::io::Write as _;

const FONT: &[u8] = include_bytes!("DejaVuSansMono.ttf");

fn stream(data: &[u8], extra: &str) -> Vec<u8> {
  let mut obj = format!("<< /Length {} {extra} >>\nstream\n", data.len()).into_bytes();
  obj.extend(data);
  obj.extend(b"\nendstream");
  obj
}

pub(super) fn embed(rows: &mut [(u8, String)], objects: &mut Vec<Vec<u8>>) -> String {
  let mut chars = BTreeMap::new();
  for (font, line) in rows {
    if !line.is_ascii() && encoding_rs::WINDOWS_1252.encode(line).2 {
      let mut hex = String::new();
      for c in line.chars() {
        let next = u16::try_from(chars.len() + 1).unwrap_or_default();
        let cid = *chars.entry(c).or_insert(next);
        write!(hex, "{cid:04X}").unwrap();
      }
      *font = 3;
      *line = hex;
    }
  }
  if chars.is_empty() {
    return String::new();
  }
  let face = ttf_parser::Face::parse(FONT, 0).expect("bundled DejaVu Sans Mono");
  let replacement = face.glyph_index('�').unwrap_or_default();
  let mut gids = vec![0u8; 2 * (chars.len() + 1)];
  let mut cmap = String::from(
    "/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n/CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n/CMapName /Apprise-UCS def\n/CMapType 2 def\n1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n",
  );
  let mut entries = chars.into_iter();
  while entries.len() > 0 {
    writeln!(cmap, "{} beginbfchar", entries.len().min(100)).unwrap();
    for (c, cid) in entries.by_ref().take(100) {
      let pos = 2 * usize::from(cid);
      gids[pos..pos + 2].copy_from_slice(&face.glyph_index(c).unwrap_or(replacement).0.to_be_bytes());
      write!(cmap, "<{cid:04X}> <").unwrap();
      for unit in c.encode_utf16(&mut [0; 2]) {
        write!(cmap, "{unit:04X}").unwrap();
      }
      cmap.push_str(">\n");
    }
    cmap.push_str("endbfchar\n");
  }
  cmap.push_str("endcmap\nCMapName currentdict /CMap defineresource pop\nend end\n");
  let mut compressed = ZlibEncoder::new(Vec::new(), Compression::fast());
  compressed.write_all(FONT).unwrap();
  let file = objects.len() + 1;
  objects.push(stream(&compressed.finish().unwrap(), &format!("/Filter /FlateDecode /Length1 {}", FONT.len())));
  objects.push(stream(&gids, ""));
  objects.push(stream(cmap.as_bytes(), ""));
  objects.push(format!("<< /Type /FontDescriptor /FontName /DejaVuSansMono /Flags 33 /FontBBox [-559 -375 718 1029] /ItalicAngle 0 /Ascent 928 /Descent -236 /CapHeight 729 /StemV 80 /FontFile2 {file} 0 R >>").into_bytes());
  objects.push(format!("<< /Type /Font /Subtype /CIDFontType2 /BaseFont /DejaVuSansMono /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> /DW 602 /CIDToGIDMap {} 0 R /FontDescriptor {} 0 R >>",file+1,file+3).into_bytes());
  objects.push(
    format!(
      "<< /Type /Font /Subtype /Type0 /BaseFont /DejaVuSansMono /Encoding /Identity-H /DescendantFonts [{} 0 R] /ToUnicode {} 0 R >>",
      file + 4,
      file + 2
    )
    .into_bytes(),
  );
  format!(" /F3 {} 0 R", file + 5)
}
