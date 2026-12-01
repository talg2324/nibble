//! A .docx as a zip of parts, read with limits (it comes from outside) and written back with
//! every part not changed copied byte for byte.

use anyhow::{bail, Context, Result};
use std::collections::BTreeMap;
use std::io::{Cursor, Read, Write};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

/// Most parts a package may have, the largest one part may unpack to, and all of them together.
const MAX_ENTRIES: usize = 20_000;
const MAX_PART: u64 = 256 << 20;
const MAX_TOTAL: u64 = 1 << 30;

pub struct Package {
    data: Vec<u8>,
    names: Vec<String>,
    /// Parts written anew (or added), by name.
    changed: BTreeMap<String, Vec<u8>>,
}

impl Package {
    pub fn open(data: Vec<u8>) -> Result<Package> {
        if !data.starts_with(b"PK") {
            if data.starts_with(&[0xD0, 0xCF, 0x11, 0xE0]) {
                bail!("this is an old Word file (.doc, or an encrypted .docx): save it as .docx in Word first");
            }
            bail!("not a .docx (not a zip file)");
        }
        let mut zip = ZipArchive::new(Cursor::new(&data)).context("not a .docx (a damaged zip file)")?;
        if zip.len() > MAX_ENTRIES {
            bail!("a .docx with {} parts: refused", zip.len());
        }
        let mut names = Vec::with_capacity(zip.len());
        let mut total = 0u64;
        for i in 0..zip.len() {
            let f = zip.by_index_raw(i)?;
            let name = f.name().to_string();
            if name.starts_with('/') || name.contains('\\') || name.split('/').any(|p| p == "..") {
                bail!("a .docx part has an unsafe name ({name:?}): refused");
            }
            total += f.size();
            if f.size() > MAX_PART || total > MAX_TOTAL {
                bail!("a .docx that unpacks to more than {} MB: refused", MAX_TOTAL >> 20);
            }
            names.push(name);
        }
        if !names.iter().any(|n| n == "word/document.xml") {
            bail!("not a Word document (no word/document.xml)");
        }
        Ok(Package { data, names, changed: BTreeMap::new() })
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.names.iter().map(String::as_str).chain(self.changed.keys().filter(|k| !self.names.contains(k)).map(String::as_str))
    }

    /// A part's bytes (as changed, if it was).
    pub fn get(&self, name: &str) -> Result<Option<Vec<u8>>> {
        if let Some(d) = self.changed.get(name) {
            return Ok(Some(d.clone()));
        }
        let Some(i) = self.names.iter().position(|n| n == name) else { return Ok(None) };
        let mut zip = ZipArchive::new(Cursor::new(&self.data))?;
        let f = zip.by_index(i)?;
        let mut out = Vec::new();
        // The sizes were checked, but a header can lie: read no more than allowed.
        f.take(MAX_PART + 1).read_to_end(&mut out)?;
        if out.len() as u64 > MAX_PART {
            bail!("a .docx part unpacks to more than {} MB: refused", MAX_PART >> 20);
        }
        Ok(Some(out))
    }

    pub fn set(&mut self, name: &str, data: Vec<u8>) {
        self.changed.insert(name.to_string(), data);
    }

    /// The package with its changes: parts not changed copied as they are (still compressed),
    /// folder entries dropped (Word has refused files with them when opened through a cloud
    /// co-editing service), new parts at the end.
    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        let mut zip = ZipArchive::new(Cursor::new(&self.data))?;
        let mut out = ZipWriter::new(Cursor::new(Vec::new()));
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for i in 0..zip.len() {
            let name = self.names[i].clone();
            if name.ends_with('/') {
                continue;
            }
            match self.changed.get(&name) {
                Some(d) => {
                    out.start_file(name, opts)?;
                    out.write_all(d)?;
                }
                None => out.raw_copy_file(zip.by_index_raw(i)?)?,
            }
        }
        for (name, d) in &self.changed {
            if !self.names.contains(name) {
                out.start_file(name.clone(), opts)?;
                out.write_all(d)?;
            }
        }
        Ok(out.finish()?.into_inner())
    }
}
