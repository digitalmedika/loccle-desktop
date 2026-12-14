use super::*;
use roxmltree::{Document, Node, ParsingOptions};
use std::{
    collections::{BTreeMap, HashSet},
    ops::Range,
};
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

const X: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
const W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const DOC: &str = "word/document.xml";
const BOOK: &str = "xl/workbook.xml";
const TYPES: &str = "[Content_Types].xml";
type Parts = BTreeMap<String, Vec<u8>>;
type Diff = Vec<(String, String, String)>;

fn parse(bytes: &[u8]) -> Result<Document<'_>> {
    Ok(Document::parse_with_options(
        std::str::from_utf8(bytes)?,
        ParsingOptions {
            nodes_limit: 400_000,
            ..Default::default()
        },
    )?)
}

fn load(path: &Path, excel: bool) -> Result<Parts> {
    let file = fs::File::open(path)?;
    if file.metadata()?.len() > 32_000_000 {
        return Err("Archive too large.".into());
    }
    let mut archive = ZipArchive::new(file)?;
    if archive.len() > 512 {
        return Err("Too many Office archive entries.".into());
    }
    let mut parts = Parts::new();
    let mut remaining = 24_000_000u64;
    for i in 0..archive.len() {
        let entry = archive.by_index(i)?;
        let name = entry.name()?.into_owned();
        let lower = name.to_ascii_lowercase();
        if entry.enclosed_name().is_none()
            || parts.contains_key(&name)
            || lower.ends_with(".bin")
            || [
                "vba",
                "macro",
                "activex",
                "embeddings/",
                "_xmlsignatures",
                "externallinks/",
            ]
            .iter()
            .any(|s| lower.contains(s))
        {
            return Err("Unsupported embedded object, signature, macro or archive path.".into());
        }
        if entry.size() > remaining {
            return Err("Office file exceeds 24 MB expanded.".into());
        }
        let mut data = Vec::new();
        entry.take(remaining + 1).read_to_end(&mut data)?;
        remaining = remaining
            .checked_sub(data.len() as u64)
            .ok_or("Office archive too large.")?;
        if lower.ends_with(".xml") || lower.ends_with(".rels") {
            let tree = parse(&data)?;
            for node in tree.descendants().filter(Node::is_element) {
                match node.tag_name().name() {
                    "workbookProtection" if node.attributes().len() == 0 => (),
                    "sheetProtection" | "workbookProtection" | "documentProtection"
                    | "writeProtection" | "protectedRanges" | "fileSharing" | "trackRevisions" => {
                        return Err("Protected files and tracked editing are unsupported.".into());
                    }
                    "Relationship"
                        if node
                            .attribute("TargetMode")
                            .is_some_and(|v| v.eq_ignore_ascii_case("external")) =>
                    {
                        return Err("External links are unsupported.".into());
                    }
                    _ => (),
                }
            }
        }
        parts.insert(name, data);
    }
    let types = std::str::from_utf8(parts.get(TYPES).ok_or("Missing content types.")?)?
        .to_ascii_lowercase();
    let expected = if excel {
        "spreadsheetml.sheet.main+xml"
    } else {
        "wordprocessingml.document.main+xml"
    };
    if !types.contains(expected) || types.contains("macro") || types.contains("vba") {
        return Err("Choose a standard macro-free .xlsx or .docx file.".into());
    }
    Ok(parts)
}

fn write(parts: &Parts, file: &mut fs::File) -> Result<()> {
    let mut archive = ZipWriter::new(file);
    for (name, data) in parts {
        archive.start_file(
            name,
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated),
        )?;
        archive.write_all(data)?;
    }
    archive.finish()?;
    Ok(())
}

struct Row {
    key: String,
    text: String,
    part: String,
    range: Option<Range<usize>>,
}
const PREVIEW_LIMIT: usize = 10_000;
#[derive(Default)]
struct Preview {
    rows: Vec<Row>,
    size: usize,
    limit: usize,
    truncated: bool,
}
impl Preview {
    fn add(
        &mut self,
        key: String,
        text: String,
        part: &str,
        node: Option<Node<'_, '_>>,
    ) -> Result<bool> {
        self.size += key.chars().count() + text.chars().count();
        if self.size > self.limit || self.rows.len() >= 120 {
            self.truncated = true;
            return Ok(false);
        }
        if self.rows.iter().any(|r| r.key == key) {
            return Err("Duplicate Office target.".into());
        }
        self.rows.push(Row {
            key,
            text,
            part: part.into(),
            range: node.map(|n| n.range()),
        });
        Ok(true)
    }
}
fn xml<'a>(parts: &'a Parts, path: &str) -> Result<Document<'a>> {
    parse(parts.get(path).ok_or("Missing Office part.")?)
}
fn word(parts: &Parts, limit: usize) -> Result<Preview> {
    let mut preview = Preview {
        limit,
        ..Default::default()
    };
    let doc = xml(parts, DOC)?;
    for (i, p) in doc
        .descendants()
        .filter(|n| n.has_tag_name((W, "p")))
        .enumerate()
    {
        let mut texts = p.descendants().filter(|n| n.has_tag_name((W, "t")));
        let Some(first) = texts.next() else { continue };
        let mut value = first.text().unwrap_or_default().to_owned();
        let mut simple = first.parent().and_then(|n| n.parent()) == Some(p)
            && !p.descendants().any(|n| {
                matches!(
                    n.tag_name().name(),
                    "fldChar" | "instrText" | "br" | "tab" | "drawing" | "del" | "ins"
                )
            });
        for t in texts {
            simple = false;
            value.push_str(t.text().unwrap_or_default())
        }
        if !preview.add(format!("P{}", i + 1), value, DOC, simple.then_some(first))? {
            break;
        }
    }
    Ok(preview)
}
fn hidden(n: Node<'_, '_>) -> bool {
    matches!(n.attribute("hidden"), Some("1" | "true"))
}
fn string_value(n: Node<'_, '_>) -> String {
    n.descendants()
        .filter(|t| t.has_tag_name((X, "t")))
        .filter_map(|t| t.text())
        .collect()
}
fn excel(parts: &Parts, limit: usize) -> Result<Preview> {
    let mut preview = Preview {
        limit,
        ..Default::default()
    };
    let mut shared = Vec::new();
    if let Some(data) = parts.get("xl/sharedStrings.xml") {
        let tree = parse(data)?;
        for item in tree
            .root_element()
            .children()
            .filter(|n| n.has_tag_name((X, "si")))
        {
            shared.push((
                string_value(item),
                item.children().any(|n| n.has_tag_name((X, "r"))),
            ));
        }
    }
    let book = xml(parts, BOOK)?;
    let rels = xml(parts, "xl/_rels/workbook.xml.rels")?;
    let paths: BTreeMap<_, _> = rels
        .root_element()
        .children()
        .filter_map(|n| Some((n.attribute("Id")?, n.attribute("Target")?)))
        .collect();
    let mut seen = HashSet::new();
    for sheet in book.descendants().filter(|n| n.has_tag_name((X, "sheet"))) {
        if matches!(sheet.attribute("state"), Some("hidden" | "veryHidden")) {
            continue;
        }
        let name = sheet.attribute("name").ok_or("Missing sheet name.")?;
        let target = *paths
            .get(sheet.attribute((R, "id")).ok_or("Missing sheet ID.")?)
            .ok_or("Missing sheet link.")?;
        let path = target
            .strip_prefix('/')
            .map(str::to_owned)
            .unwrap_or_else(|| format!("xl/{target}"));
        if !path.starts_with("xl/worksheets/") || !seen.insert(path.clone()) {
            return Err("Unsupported worksheet.".into());
        }
        let tree = xml(parts, &path)?;
        let mut excluded = vec![false; 16385];
        for col in tree
            .descendants()
            .filter(|n| n.has_tag_name((X, "col")) && hidden(*n))
        {
            let start = col
                .attribute("min")
                .ok_or("Invalid column.")?
                .parse::<usize>()?;
            let end = col
                .attribute("max")
                .ok_or("Invalid column.")?
                .parse::<usize>()?;
            excluded
                .get_mut(start..=end)
                .ok_or("Invalid columns.")?
                .fill(true);
        }
        for cell in tree.descendants().filter(|n| n.has_tag_name((X, "c"))) {
            if cell.parent().is_some_and(hidden) {
                continue;
            }
            let address = cell.attribute("r").ok_or("Missing cell address.")?;
            let mut col = 0;
            for b in address.bytes().take_while(u8::is_ascii_uppercase) {
                col = col * 26 + usize::from(b - b'A' + 1);
                if col > 16384 {
                    return Err("Invalid Excel column.".into());
                }
            }
            if excluded[col] {
                continue;
            }
            let kind = cell.attribute("t").unwrap_or("");
            let mut editable = matches!(kind, "" | "n" | "s" | "inlineStr")
                && cell
                    .children()
                    .filter(Node::is_element)
                    .all(|c| matches!(c.tag_name().name(), "v" | "is"));
            let raw = cell
                .children()
                .find(|n| n.has_tag_name((X, "v")))
                .and_then(|n| n.text())
                .unwrap_or_default();
            let text = if let Some(f) = cell.children().find(|n| n.has_tag_name((X, "f"))) {
                editable = false;
                format!("={}", f.text().unwrap_or_default())
            } else if kind == "s" {
                let (s, rich) = shared
                    .get(raw.parse::<usize>()?)
                    .ok_or("Invalid shared string.")?;
                editable &= !rich;
                s.clone()
            } else if kind == "inlineStr" {
                editable &= !cell.descendants().any(|n| n.has_tag_name((X, "r")));
                string_value(cell)
            } else {
                raw.to_owned()
            };
            if !preview.add(
                format!("{name}!{address}"),
                text,
                &path,
                editable.then_some(cell),
            )? {
                return Ok(preview);
            }
        }
    }
    Ok(preview)
}

pub(super) fn preview(path: &Path, is_excel: bool) -> Result<Value> {
    let parts = load(path, is_excel)?;
    let p = if is_excel {
        excel(&parts, PREVIEW_LIMIT)?
    } else {
        word(&parts, PREVIEW_LIMIT)?
    };
    if p.rows.is_empty() {
        return Err("No supported content within preview limits.".into());
    }
    let rows: Vec<_> = p
        .rows
        .iter()
        .map(|r| json!([r.key, r.text, r.range.is_some()]))
        .collect();
    Ok(json!({"rows":rows,"truncated":p.truncated}))
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

// Keep the original namespace prefix and formatting attributes, replacing only
// the type/space attribute and the contents of the selected element.
fn replacement(node: Node<'_, '_>, text: &str, is_excel: bool, number: bool) -> Result<String> {
    let src = node.document().input_text();
    let start = node.range().start;
    let mut quote = None;
    let end = src[start..]
        .char_indices()
        .find_map(|(i, c)| {
            match quote {
                Some(q) if c == q => quote = None,
                None if c == '"' || c == '\'' => quote = Some(c),
                None if c == '>' => return Some(start + i),
                _ => (),
            }
            None
        })
        .ok_or("Malformed XML tag.")?;
    let mut head = src[start..end].trim_end_matches('/').to_owned();
    let tag = head[1..]
        .split_whitespace()
        .next()
        .ok_or("Missing XML tag.")?
        .to_owned();
    if let Some(attr) = node.attributes().find(|a| {
        if is_excel {
            a.name() == "t" && a.namespace().is_none()
        } else {
            a.name() == "space" && a.namespace() == Some("http://www.w3.org/XML/1998/namespace")
        }
    }) {
        let r = attr.range();
        head.replace_range(r.start - start..r.end - start, "");
    }
    let prefix = tag
        .rsplit_once(':')
        .map_or(String::new(), |(p, _)| format!("{p}:"));
    let value = escape(text);
    Ok(if !is_excel {
        format!(r#"{head} xml:space="preserve">{value}</{tag}>"#)
    } else if number {
        format!(r#"{head} t="n"><{prefix}v>{value}</{prefix}v></{tag}>"#)
    } else {
        format!(
            r#"{head} t="inlineStr"><{prefix}is><{prefix}t xml:space="preserve">{value}</{prefix}t></{prefix}is></{tag}>"#
        )
    })
}

fn report(diff: &Diff) -> Parts {
    let body: String = diff
        .iter()
        .map(|(_, _, s)| {
            format!(
                r#"<w:p><w:r><w:t xml:space="preserve">{}</w:t></w:r></w:p>"#,
                escape(s)
            )
        })
        .collect();
    Parts::from([
        (TYPES.into(),br#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#.to_vec()),
        ("_rels/.rels".into(),format!(r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{R}/officeDocument" Target="word/document.xml"/></Relationships>"#).into_bytes()),
        (DOC.into(),format!(r#"<w:document xmlns:w="{W}"><w:body>{body}<w:sectPr/></w:body></w:document>"#).into_bytes())
    ])
}

pub(super) fn edit(
    source: Option<&Path>,
    is_excel: bool,
    edits: Edits,
    out: &mut tempfile::NamedTempFile,
) -> Result<Diff> {
    if !(1..=40).contains(&edits.changes.len()) {
        return Err("Submit between 1 and 40 changes.".into());
    }
    let scan = if is_excel { excel } else { word };
    let mut parts = Parts::new();
    let mut rows = Vec::new();
    if let Some(path) = source {
        parts = load(path, is_excel)?;
        rows = scan(&parts, PREVIEW_LIMIT)?.rows;
    } else if is_excel {
        return Err("Missing spreadsheet.".into());
    }
    let mut diff = Diff::new();
    let mut patches = BTreeMap::<String, Vec<(Range<usize>, bool, String)>>::new();
    let mut seen = HashSet::new();
    for Change { target, value } in edits.changes {
        if !seen.insert(target.clone()) {
            return Err("Duplicate target.".into());
        }
        let text = match &value {
            Value::String(s) if s.chars().count() <= 2000 && !s.chars().any(char::is_control) => {
                s.clone()
            }
            Value::Number(n) if is_excel && n.as_f64().is_some_and(|v| v.abs() < 1e15) => {
                n.to_string()
            }
            _ => return Err("Use single-line text or a supported Excel number.".into()),
        };
        let old = if source.is_some() {
            let row = rows
                .iter()
                .find(|r| r.key == target)
                .ok_or("Target outside preview.")?;
            let range = row
                .range
                .clone()
                .ok_or("Formula or complex text is read-only.")?;
            patches.entry(row.part.clone()).or_default().push((
                range,
                value.is_number(),
                text.clone(),
            ));
            row.text.clone()
        } else {
            if target != format!("P{}", diff.len() + 1) {
                return Err("Number report paragraphs from P1.".into());
            }
            String::new()
        };
        diff.push((target, old, text));
    }
    if source.is_none() {
        parts = report(&diff)
    }
    for (path, mut changes) in patches {
        let data = parts.get_mut(&path).ok_or("Missing XML part.")?;
        let tree = parse(data)?;
        changes.sort_by_key(|c| c.0.start);
        let mut nodes = tree.descendants().filter(Node::is_element);
        let mut result = Vec::new();
        let mut pos = 0;
        for (range, number, text) in changes {
            if range.start < pos {
                return Err("Overlapping edits.".into());
            }
            let node = nodes
                .find(|n| n.range() == range)
                .ok_or("Missing edit target.")?;
            result.extend_from_slice(&data[pos..range.start]);
            result.extend_from_slice(replacement(node, &text, is_excel, number)?.as_bytes());
            pos = range.end;
        }
        result.extend_from_slice(&data[pos..]);
        *data = result;
    }
    write(&parts, out.as_file_mut())?;
    let reopened = load(out.path(), is_excel)?;
    if parts != reopened {
        return Err("Package verification failed.".into());
    }
    // Local verification must also cover text added beyond the provider preview.
    let verified = scan(&reopened, PREVIEW_LIMIT + 40 * 2000)?;
    for (key, _, value) in &diff {
        if !verified
            .rows
            .iter()
            .any(|r| &r.key == key && &r.text == value)
        {
            return Err("Could not verify changes within preview limits.".into());
        }
    }
    Ok(diff)
}

#[cfg(test)]
pub(super) fn fixtures(dir: &Path) -> Result<()> {
    let path = dir.join("sales.xlsx");
    fs::write(&path, include_bytes!("../../tests/fixtures/sales.xlsx"))?;
    let mut parts = load(&path, true)?;
    parts.insert("xl/vbaProject.bin".into(), vec![0]);
    write(&parts, &mut fs::File::create(dir.join("macro.xlsx"))?)?;
    parts.remove("xl/vbaProject.bin");
    let book = std::str::from_utf8(&parts[BOOK])?.replace(
        "<workbookProtection/>",
        r#"<workbookProtection lockStructure="1"/>"#,
    );
    parts.insert(BOOK.into(), book.into_bytes());
    write(&parts, &mut fs::File::create(dir.join("protected.xlsx"))?)?;
    fs::write(dir.join("damaged.xlsx"), b"invalid")?;
    Ok(())
}
