//! Small documents made in code for the tests: the parts Word writes for comments, replies,
//! resolved threads and each kind of tracked change, without its noise.

use std::io::{Cursor, Write};
use zip::write::SimpleFileOptions;
use zip::ZipWriter;

pub const W: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" xmlns:w15="http://schemas.microsoft.com/office/word/2012/wordml" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships""#;

/// A zip of `parts`, with a folder entry (Word's files often have none; some tools add them).
pub fn zip(parts: &[(&str, String)]) -> Vec<u8> {
    let mut z = ZipWriter::new(Cursor::new(Vec::new()));
    let opts = SimpleFileOptions::default();
    z.add_directory("word/", opts).unwrap();
    for (name, body) in parts {
        z.start_file(*name, opts).unwrap();
        z.write_all(body.as_bytes()).unwrap();
    }
    z.finish().unwrap().into_inner()
}

const BY: &str = r#"w:author="ada" w:date="2026-11-30T10:21:00Z""#;

pub fn body() -> String {
    format!(
        r#"<w:p><w:r><w:t>Review of the tidepool sensor</w:t></w:r></w:p>
<w:p w14:paraId="00000010"><w:r><w:t xml:space="preserve">Target users are </w:t></w:r><w:commentRangeStart w:id="0"/><w:commentRangeStart w:id="1"/><w:del w:id="11" {BY}><w:r><w:delText>ED </w:delText></w:r><w:r><w:rPr><w:i/></w:rPr><w:delText>physicians</w:delText></w:r></w:del><w:ins w:id="12" {BY}><w:r><w:t>clinicians</w:t></w:r></w:ins><w:commentRangeEnd w:id="0"/><w:r><w:commentReference w:id="0"/></w:r><w:commentRangeEnd w:id="1"/><w:r><w:commentReference w:id="1"/></w:r><w:r><w:t>.</w:t></w:r></w:p>
<w:p><w:r><w:t xml:space="preserve">The device supports </w:t></w:r><w:ins w:id="13" {BY}><w:r><w:t xml:space="preserve">handheld </w:t></w:r></w:ins><w:ins w:id="14" {BY}><w:r><w:t xml:space="preserve">and cart-based </w:t></w:r></w:ins><w:commentRangeStart w:id="2"/><w:r><w:t>systems</w:t></w:r><w:commentRangeEnd w:id="2"/><w:r><w:commentReference w:id="2"/></w:r><w:r><w:rPr><w:b/><w:rPrChange w:id="15" {BY}><w:rPr/></w:rPrChange></w:rPr><w:t xml:space="preserve"> today</w:t></w:r><w:r><w:t>.</w:t></w:r></w:p>
<w:p><w:pPr><w:rPr><w:del w:id="16" {BY}/></w:rPr></w:pPr><w:r><w:t>First half</w:t></w:r></w:p>
<w:p><w:pPr><w:jc w:val="center"/></w:pPr><w:r><w:t xml:space="preserve"> and second half.</w:t></w:r></w:p>
<w:tbl><w:tblPr/><w:tr><w:tc><w:p><w:r><w:t>Name</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>Value</w:t></w:r></w:p></w:tc></w:tr><w:tr><w:trPr><w:ins w:id="17" {BY}/></w:trPr><w:tc><w:p><w:ins w:id="18" {BY}><w:r><w:t>Depth</w:t></w:r></w:ins></w:p></w:tc><w:tc><w:p><w:ins w:id="19" {BY}><w:r><w:t>12 m</w:t></w:r></w:ins></w:p><w:p><w:r><w:t>approx</w:t></w:r></w:p></w:tc></w:tr></w:tbl>
<w:p><w:r><w:t>Tested at dawn</w:t></w:r><w:r><w:footnoteReference w:id="2"/></w:r><w:r><w:tab/><w:t>&amp; dusk.</w:t></w:r></w:p>
<w:p/>
<w:p><w:r><w:t>Thanks.</w:t></w:r></w:p>"#
    )
}

pub fn document(body: &str) -> String {
    format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document {W}><w:body>{body}<w:sectPr/></w:body></w:document>"#)
}

pub fn comments() -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:comments {W}>
<w:comment w:id="0" w:author="ada" w:date="2026-11-30T10:22:00Z" w:initials="A"><w:p w14:paraId="0C000001"><w:r><w:annotationRef/></w:r><w:r><w:t>Broaden: MD, APP, nurses</w:t></w:r></w:p></w:comment>
<w:comment w:id="1" w:author="tidepool" w:date="2026-12-01T08:00:00Z" w:initials="T"><w:p w14:paraId="0C000002"><w:r><w:t>Agreed</w:t></w:r></w:p></w:comment>
<w:comment w:id="2" w:author="ada" w:date="2026-11-30T10:25:00Z" w:initials="A"><w:p w14:paraId="0C000003"><w:r><w:t>Which systems?</w:t></w:r></w:p></w:comment>
</w:comments>"#
    )
}

pub fn comments_ex() -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w15:commentsEx {W}><w15:commentEx w15:paraId="0C000001" w15:done="0"/><w15:commentEx w15:paraId="0C000002" w15:paraIdParent="0C000001" w15:done="0"/><w15:commentEx w15:paraId="0C000003" w15:done="1"/></w15:commentsEx>"#
    )
}

pub fn footnotes() -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:footnotes {W}><w:footnote w:type="separator" w:id="-1"><w:p><w:r><w:separator/></w:r></w:p></w:footnote><w:footnote w:id="2"><w:p><w:r><w:footnoteRef/></w:r><w:r><w:t xml:space="preserve"> Measured at </w:t></w:r><w:del w:id="30" {BY}><w:r><w:delText>high</w:delText></w:r></w:del><w:r><w:t xml:space="preserve"> low tide.</w:t></w:r></w:p></w:footnote></w:footnotes>"#
    )
}

const CONTENT_TYPES: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/><Override PartName="/word/comments.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.comments+xml"/><Override PartName="/word/commentsExtended.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.commentsExtended+xml"/><Override PartName="/word/footnotes.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.footnotes+xml"/></Types>"#;

const RELS: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#;

const DOC_RELS: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId4" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments" Target="comments.xml"/><Relationship Id="rId5" Type="http://schemas.microsoft.com/office/2011/relationships/commentsExtended" Target="commentsExtended.xml"/><Relationship Id="rId6" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footnotes" Target="footnotes.xml"/></Relationships>"#;

const CORE: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:dcterms="http://purl.org/dc/terms/"><dc:title>Tidepool sensor</dc:title><dc:creator>tidepool</dc:creator><dcterms:modified>2026-11-30T10:30:00Z</dcterms:modified></cp:coreProperties>"#;

/// The whole sample: every kind of comment and change.
pub fn sample() -> Vec<u8> {
    zip(&[
        ("[Content_Types].xml", CONTENT_TYPES.into()),
        ("_rels/.rels", RELS.into()),
        ("word/document.xml", document(&body())),
        ("word/_rels/document.xml.rels", DOC_RELS.into()),
        ("word/comments.xml", comments()),
        ("word/commentsExtended.xml", comments_ex()),
        ("word/footnotes.xml", footnotes()),
        ("docProps/core.xml", CORE.into()),
    ])
}

/// A plain document with no comments parts at all: `body` in the body.
pub fn bare(body: &str) -> Vec<u8> {
    let types = CONTENT_TYPES.replace(r#"<Override PartName="/word/comments.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.comments+xml"/><Override PartName="/word/commentsExtended.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.commentsExtended+xml"/>"#, "");
    let rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"></Relationships>"#;
    zip(&[
        ("[Content_Types].xml", types),
        ("_rels/.rels", RELS.into()),
        ("word/document.xml", document(body)),
        ("word/_rels/document.xml.rels", rels.into()),
    ])
}

/// A one-page PDF with `lines` of Helvetica text from the top, 20 points apart, starting at
/// (72, 700); `annots`: annotation dictionaries (objects 6…, listed on the page). With `stream`,
/// its cross-reference section is a stream (as newer writers make), else a table.
pub fn pdf(lines: &[&str], annots: &[String], stream: bool) -> Vec<u8> {
    let mut content = String::from("BT /F1 12 Tf 72 700 Td 20 TL\n");
    for l in lines {
        content.push_str(&format!("({}) Tj T*\n", l.replace('(', "\\(").replace(')', "\\)")));
    }
    content.push_str("ET");
    let refs: String = (0..annots.len()).map(|i| format!("{} 0 R ", 6 + i)).collect();
    let mut objs = vec![
        "<</Type/Catalog/Pages 2 0 R>>".to_string(),
        "<</Type/Pages/Kids [3 0 R]/Count 1>>".to_string(),
        format!(
            "<</Type/Page/Parent 2 0 R/MediaBox [0 0 612 792]/Resources <</Font <</F1 4 0 R>>>>/Contents 5 0 R{}>>",
            if refs.is_empty() { String::new() } else { format!("/Annots [{}]", refs.trim()) }
        ),
        "<</Type/Font/Subtype/Type1/BaseFont/Helvetica/Encoding/WinAnsiEncoding>>".to_string(),
        format!("<</Length {}>>\nstream\n{content}\nendstream", content.len()),
    ];
    objs.extend(annots.iter().cloned());
    let info = objs.len() + 1;
    objs.push("<</Title (Tidepool sensor) /Author (tidepool)>>".into());
    let mut out = b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n".to_vec();
    let mut offs = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offs.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let size = objs.len() + 1;
    let at = out.len();
    if stream {
        let mut rows = vec![0u8, 0, 0, 0, 0, 0xFF, 0xFF];
        for o in &offs {
            rows.push(1);
            rows.extend_from_slice(&(*o as u32).to_be_bytes());
            rows.extend_from_slice(&[0, 0]);
        }
        rows.push(1);
        rows.extend_from_slice(&(at as u32).to_be_bytes());
        rows.extend_from_slice(&[0, 0]);
        out.extend_from_slice(format!("{size} 0 obj\n<</Type/XRef/Size {}/W [1 4 2]/Root 1 0 R/Info {info} 0 R/Length {}>>\nstream\n", size + 1, rows.len()).as_bytes());
        out.extend_from_slice(&rows);
        out.extend_from_slice(format!("\nendstream\nendobj\nstartxref\n{at}\n%%EOF\n").as_bytes());
    } else {
        out.extend_from_slice(format!("xref\n0 {size}\n0000000000 65535 f \n").as_bytes());
        for o in &offs {
            out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(format!("trailer\n<</Size {size}/Root 1 0 R/Info {info} 0 R>>\nstartxref\n{at}\n%%EOF\n").as_bytes());
    }
    out
}
