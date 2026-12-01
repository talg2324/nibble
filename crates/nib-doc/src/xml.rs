//! A small XML tree that keeps every element's original bytes: what is not changed is written
//! back exactly as it was read (Word is picky, and a review copy must not drift). Elements that
//! are changed (their attributes, or a self-closed one given children) are written anew.

use anyhow::{bail, Result};
use quick_xml::events::Event;
use quick_xml::Reader;

#[derive(Debug, Clone)]
pub enum Node {
    Elem(Elem),
    /// Character data, as written (escaped).
    Text(Vec<u8>),
    /// Anything else (declaration, comment, processing instruction, CDATA), as written.
    Other(Vec<u8>),
}

#[derive(Debug, Clone)]
pub struct Elem {
    /// The qualified name, `w:p`.
    pub name: String,
    pub attrs: Vec<(String, String)>,
    pub children: Vec<Node>,
    /// The start tag as read (`<w:p w14:paraId="1">`, or `<w:b/>`); `None` once changed.
    start: Option<Vec<u8>>,
    /// The end tag as read; `None` for a self-closed element or a changed one.
    end: Option<Vec<u8>>,
    self_closed: bool,
}

impl Elem {
    pub fn new(name: &str, attrs: &[(&str, &str)]) -> Elem {
        Elem {
            name: name.into(),
            attrs: attrs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            children: Vec::new(),
            start: None,
            end: None,
            self_closed: true,
        }
    }

    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }

    /// Set (or add) an attribute; the start tag is written anew.
    pub fn set_attr(&mut self, name: &str, value: &str) {
        match self.attrs.iter_mut().find(|(k, _)| k == name) {
            Some((_, v)) => *v = value.into(),
            None => self.attrs.push((name.into(), value.into())),
        }
        self.start = None;
    }

    /// Rename (`w:delText` → `w:t`); the tags are written anew.
    pub fn rename(&mut self, name: &str) {
        self.name = name.into();
        self.start = None;
        self.end = None;
    }

    pub fn elems(&self) -> impl Iterator<Item = &Elem> {
        self.children.iter().filter_map(|n| match n {
            Node::Elem(e) => Some(e),
            _ => None,
        })
    }

    pub fn elems_mut(&mut self) -> impl Iterator<Item = &mut Elem> {
        self.children.iter_mut().filter_map(|n| match n {
            Node::Elem(e) => Some(e),
            _ => None,
        })
    }

    pub fn child(&self, name: &str) -> Option<&Elem> {
        self.elems().find(|e| e.name == name)
    }

    /// The first element named `name` at any depth, this one included.
    pub fn find(&self, name: &str) -> Option<&Elem> {
        if self.name == name {
            return Some(self);
        }
        self.elems().find_map(|e| e.find(name))
    }

    /// The text of all `w:t` (and `w:delText`) below, unescaped.
    pub fn text_of(&self, tags: &[&str]) -> String {
        let mut out = String::new();
        self.collect_text(tags, &mut out);
        out
    }

    fn collect_text(&self, tags: &[&str], out: &mut String) {
        if tags.contains(&self.name.as_str()) {
            for n in &self.children {
                if let Node::Text(t) = n {
                    out.push_str(&unescape(t));
                }
            }
            return;
        }
        for e in self.elems() {
            e.collect_text(tags, out);
        }
    }

    fn write(&self, out: &mut Vec<u8>) {
        let fresh = self.start.is_none() || (self.self_closed && !self.children.is_empty());
        if !fresh {
            out.extend_from_slice(self.start.as_deref().unwrap_or_default());
            if !self.self_closed {
                write_nodes(&self.children, out);
                out.extend_from_slice(self.end.as_deref().unwrap_or_default());
            }
            return;
        }
        out.push(b'<');
        out.extend_from_slice(self.name.as_bytes());
        for (k, v) in &self.attrs {
            out.push(b' ');
            out.extend_from_slice(k.as_bytes());
            out.extend_from_slice(b"=\"");
            out.extend_from_slice(escape(v).as_bytes());
            out.push(b'"');
        }
        if self.children.is_empty() {
            out.extend_from_slice(b"/>");
            return;
        }
        out.push(b'>');
        write_nodes(&self.children, out);
        match &self.end {
            Some(end) if self.start.is_some() => out.extend_from_slice(end),
            _ => {
                out.extend_from_slice(b"</");
                out.extend_from_slice(self.name.as_bytes());
                out.push(b'>');
            }
        }
    }
}

/// A whole XML part: its top-level nodes (the declaration, the root element).
#[derive(Debug, Clone)]
pub struct Tree {
    pub nodes: Vec<Node>,
}

impl Tree {
    pub fn parse(data: &[u8]) -> Result<Tree> {
        let mut reader = Reader::from_reader(data);
        reader.config_mut().trim_text(false);
        reader.config_mut().check_end_names = false;
        let mut stack: Vec<Elem> = Vec::new();
        let mut top: Vec<Node> = Vec::new();
        let mut buf = Vec::new();
        let mut at = 0usize;
        loop {
            buf.clear();
            let ev = reader.read_event_into(&mut buf)?;
            let end = reader.buffer_position() as usize;
            let raw = data[at.min(end)..end].to_vec();
            at = end;
            let node = match ev {
                Event::Eof => break,
                Event::DocType(_) => bail!("an XML part declares a DOCTYPE: refused"),
                Event::Start(e) => {
                    stack.push(Elem {
                        name: e.name().as_ref().to_string(),
                        attrs: attrs(&e)?,
                        children: Vec::new(),
                        start: Some(raw),
                        end: None,
                        self_closed: false,
                    });
                    continue;
                }
                Event::End(_) => {
                    let Some(mut el) = stack.pop() else { bail!("unbalanced XML") };
                    el.end = Some(raw);
                    Node::Elem(el)
                }
                Event::Empty(e) => Node::Elem(Elem {
                    name: e.name().as_ref().to_string(),
                    attrs: attrs(&e)?,
                    children: Vec::new(),
                    start: Some(raw),
                    end: None,
                    self_closed: true,
                }),
                Event::Text(_) | Event::GeneralRef(_) => Node::Text(raw),
                _ => Node::Other(raw),
            };
            match stack.last_mut() {
                Some(parent) => {
                    // Text and entity references arrive in pieces: keep one text node.
                    if let (Node::Text(t), Some(Node::Text(prev))) = (&node, parent.children.last_mut()) {
                        prev.extend_from_slice(t);
                    } else {
                        parent.children.push(node);
                    }
                }
                None => top.push(node),
            }
        }
        if !stack.is_empty() {
            bail!("unclosed XML element <{}>", stack.last().map(|e| e.name.as_str()).unwrap_or(""));
        }
        Ok(Tree { nodes: top })
    }

    pub fn root(&self) -> Option<&Elem> {
        self.nodes.iter().find_map(|n| match n {
            Node::Elem(e) => Some(e),
            _ => None,
        })
    }

    pub fn root_mut(&mut self) -> Option<&mut Elem> {
        self.nodes.iter_mut().find_map(|n| match n {
            Node::Elem(e) => Some(e),
            _ => None,
        })
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        write_nodes(&self.nodes, &mut out);
        out
    }
}

/// Parse a fragment (`<w:r><w:t>x</w:t></w:r>`) into nodes. Its prefixes need no declaration:
/// they resolve against the part it is put in.
pub fn fragment(xml: &str) -> Result<Vec<Node>> {
    Ok(Tree::parse(xml.as_bytes())?.nodes)
}

fn write_nodes(nodes: &[Node], out: &mut Vec<u8>) {
    for n in nodes {
        match n {
            Node::Elem(e) => e.write(out),
            Node::Text(t) | Node::Other(t) => out.extend_from_slice(t),
        }
    }
}

fn attrs(e: &quick_xml::events::BytesStart) -> Result<Vec<(String, String)>> {
    let mut out = Vec::new();
    for a in e.attributes().with_checks(false) {
        let a = a?;
        let key = a.key.as_ref().to_string();
        out.push((key, unescape(a.value.as_bytes())));
    }
    Ok(out)
}

/// XML text to a string: the five named entities and numeric references.
pub fn unescape(raw: &[u8]) -> String {
    let s = String::from_utf8_lossy(raw);
    if !s.contains('&') {
        return s.into_owned();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = &*s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let Some(j) = rest.find(';') else { break };
        let ent = &rest[1..j];
        let ch = match ent {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ if ent.starts_with("#x") || ent.starts_with("#X") => u32::from_str_radix(&ent[2..], 16).ok().and_then(char::from_u32),
            _ if ent.starts_with('#') => ent[1..].parse().ok().and_then(char::from_u32),
            _ => None,
        };
        match ch {
            Some(c) => {
                out.push(c);
                rest = &rest[j + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

pub fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn untouched_round_trip_is_exact() {
        let src = b"<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\r\n<w:document xmlns:w=\"x\"><w:body><w:p w14:paraId='0A'><w:r><w:t xml:space=\"preserve\"> a &amp; b &#x2019; </w:t></w:r><w:br/></w:p><!-- c --></w:body></w:document>";
        let t = Tree::parse(src).unwrap();
        assert_eq!(t.to_bytes(), src.to_vec());
        let p = t.root().unwrap().find("w:p").unwrap();
        assert_eq!(p.attr("w14:paraId"), Some("0A"));
        assert_eq!(p.text_of(&["w:t"]), " a & b \u{2019} ");
    }

    #[test]
    fn changed_elements_are_written_anew() {
        let mut t = Tree::parse(b"<a><b x=\"1\"/><c>t</c></a>").unwrap();
        let root = t.root_mut().unwrap();
        root.elems_mut().find(|e| e.name == "b").unwrap().children.extend(fragment("<i/>").unwrap());
        root.elems_mut().find(|e| e.name == "c").unwrap().set_attr("y", "a\"b");
        assert_eq!(String::from_utf8(t.to_bytes()).unwrap(), "<a><b x=\"1\"><i/></b><c y=\"a&quot;b\">t</c></a>");
    }

    #[test]
    fn doctype_is_refused() {
        assert!(Tree::parse(b"<!DOCTYPE x [<!ENTITY a \"b\">]><x>&a;</x>").is_err());
    }
}
