//! Pure-Rust text extraction for Office Open XML (`.docx`, `.xlsx`, `.pptx`) and `.pdf`.
//!
//! Strictly bounded against context blow-up and archive/stream bombs:
//! - File size capped at 64 MiB (`MAX_DOC_FILE_BYTES`)
//! - Output text capped at 64 KiB (`MAX_DOC_OUTPUT_BYTES`) with explicit truncation notice
//! - Individual decompressed ZIP XML entries capped at 32 MiB (`MAX_ZIP_ENTRY_BYTES`)
//! - PDF extraction defaults to 20 pages, hard-capped at 50 pages per call
//! - XLSX capped at 10 sheets × 500 rows per sheet
//! - PPTX capped at 50 slides (sorted numerically: `slide1.xml`, ..., `slide10.xml`)
//!
//! Zero panics on corrupt archives, missing internal XML, invalid UTF-8, or encrypted PDFs.

use crate::tools::digest;
use lopdf::Document as PdfDocument;
use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::path::Path;
use zip::result::ZipError;
use zip::ZipArchive;

/// Maximum input document file size (64 MiB).
pub const MAX_DOC_FILE_BYTES: u64 = 64 * 1024 * 1024;
/// Maximum extracted text size returned to the model (64 KiB).
pub const MAX_DOC_OUTPUT_BYTES: usize = 64 * 1024;
/// Maximum decompressed bytes read from any single XML entry inside an Office ZIP.
const MAX_ZIP_ENTRY_BYTES: usize = 32 * 1024 * 1024;
/// Maximum decompressed bytes allowed per PDF page content stream.
const MAX_PDF_DECOMPRESSED_BYTES: usize = 16 * 1024 * 1024;
/// Default number of PDF pages extracted when `end_page` is omitted.
const DEFAULT_PDF_PAGES: usize = 20;
/// Hard cap on PDF pages extracted per call.
const MAX_PDF_PAGES: usize = 50;
/// Maximum XLSX sheets extracted per call.
const MAX_XLSX_SHEETS: usize = 10;
/// Maximum XLSX rows extracted per sheet.
const MAX_XLSX_ROWS_PER_SHEET: usize = 500;
/// Maximum PPTX slides extracted per call.
const MAX_PPTX_SLIDES: usize = 50;

const TRUNCATION_NOTICE: &str = "\n... [truncated at 64 KiB]";

#[derive(Debug, Clone, Default)]
pub struct DocExtractOptions {
    /// 1-based inclusive start page (used for PDF extraction).
    pub start_page: Option<usize>,
    /// 1-based inclusive end page (used for PDF extraction).
    pub end_page: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DocFormat {
    Docx,
    Xlsx,
    Pptx,
    Pdf,
}

fn classify_doc_format(path: &Path) -> Option<DocFormat> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "docx" => Some(DocFormat::Docx),
        "xlsx" => Some(DocFormat::Xlsx),
        "pptx" => Some(DocFormat::Pptx),
        "pdf" => Some(DocFormat::Pdf),
        _ => None,
    }
}

/// Returns `true` if `path` has a supported Office/PDF document extension.
pub fn is_supported_document_path(path: &Path) -> bool {
    classify_doc_format(path).is_some()
}

fn validate_doc_file_size(size_bytes: u64) -> Result<(), String> {
    if size_bytes == 0 {
        return Err("Document file is empty (0 bytes)".to_string());
    }
    if size_bytes > MAX_DOC_FILE_BYTES {
        return Err(format!(
            "Document file exceeds {} limit ({} bytes)",
            format_human_bytes(MAX_DOC_FILE_BYTES),
            size_bytes
        ));
    }
    Ok(())
}

fn format_human_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= MIB {
        format!("{:.1} MiB", b / MIB)
    } else if b >= KIB {
        format!("{:.1} KiB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

/// Extracts readable plain text from a `.docx`, `.xlsx`, `.pptx`, or `.pdf` file.
pub fn extract_document_text(path: &Path, opts: &DocExtractOptions) -> Result<String, String> {
    let format = classify_doc_format(path)
        .ok_or_else(|| format!("Unsupported document format: '{}'", path.display()))?;
    let meta = std::fs::metadata(path)
        .map_err(|e| format!("Cannot stat '{}': {e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("Not a regular file: '{}'", path.display()));
    }
    let size_bytes = meta.len();
    validate_doc_file_size(size_bytes)?;

    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "document".to_string());

    let mut out = OutputBuf::new(MAX_DOC_OUTPUT_BYTES);
    match format {
        DocFormat::Docx => extract_docx(path, &name, size_bytes, &mut out)?,
        DocFormat::Xlsx => extract_xlsx(path, &name, size_bytes, &mut out)?,
        DocFormat::Pptx => extract_pptx(path, &name, size_bytes, &mut out)?,
        DocFormat::Pdf => extract_pdf(path, &name, size_bytes, opts, &mut out)?,
    }
    Ok(out.finish())
}

// ============================================================================
// Bounded output buffer
// ============================================================================

struct OutputBuf {
    buf: String,
    max_bytes: usize,
    truncated: bool,
}

impl OutputBuf {
    fn new(max_bytes: usize) -> Self {
        Self {
            buf: String::with_capacity(max_bytes.min(8 * 1024)),
            max_bytes,
            truncated: false,
        }
    }

    fn is_truncated(&self) -> bool {
        self.truncated
    }

    fn push_str(&mut self, s: &str) -> bool {
        if self.truncated {
            return false;
        }
        let limit = self.max_bytes.saturating_sub(TRUNCATION_NOTICE.len());
        if self.buf.len().saturating_add(s.len()) <= limit {
            self.buf.push_str(s);
            return true;
        }
        let remain = limit.saturating_sub(self.buf.len());
        let cut = digest::floor_char_boundary(s, remain);
        self.buf.push_str(&s[..cut]);
        self.buf.push_str(TRUNCATION_NOTICE);
        self.truncated = true;
        false
    }

    fn push_line(&mut self, s: &str) -> bool {
        if !self.buf.is_empty() && !self.buf.ends_with('\n') && !self.push_str("\n") {
            return false;
        }
        if !self.push_str(s) {
            return false;
        }
        self.push_str("\n")
    }

    fn finish(self) -> String {
        self.buf.trim_end_matches('\n').to_string()
    }
}

// ============================================================================
// ZIP helpers (bounded against zip bombs)
// ============================================================================

fn open_zip_archive(path: &Path) -> Result<ZipArchive<File>, String> {
    let file =
        File::open(path).map_err(|e| format!("Cannot open '{}': {e}", path.display()))?;
    ZipArchive::new(file)
        .map_err(|e| format!("Invalid ZIP archive '{}': {e}", path.display()))
}

fn read_zip_entry_string_with_limit(
    archive: &mut ZipArchive<File>,
    name: &str,
    max_bytes: usize,
) -> Result<Option<String>, String> {
    let entry = match archive.by_name(name) {
        Ok(f) => f,
        Err(ZipError::FileNotFound) => return Ok(None),
        Err(e) => return Err(format!("Failed to read ZIP entry '{name}': {e}")),
    };
    let mut bytes = Vec::new();
    let cap = (max_bytes as u64).saturating_add(1);
    entry
        .take(cap)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("Failed to decompress ZIP entry '{name}': {e}"))?;
    if bytes.len() > max_bytes {
        return Err(format!(
            "ZIP entry '{name}' exceeds {} decompressed limit",
            format_human_bytes(max_bytes as u64)
        ));
    }
    let text = String::from_utf8(bytes)
        .map_err(|e| format!("Invalid UTF-8 in ZIP entry '{name}': {e}"))?;
    Ok(Some(text))
}

fn read_zip_entry_string(
    archive: &mut ZipArchive<File>,
    name: &str,
) -> Result<Option<String>, String> {
    read_zip_entry_string_with_limit(archive, name, MAX_ZIP_ENTRY_BYTES)
}

// ============================================================================
// Minimal zero-panic XML tokenizer + entity unescaper
// ============================================================================

#[derive(Debug)]
enum XmlToken<'a> {
    Open {
        name: &'a str,
        attrs: &'a str,
        self_closing: bool,
    },
    Close {
        name: &'a str,
    },
    Text(&'a str),
    CData(&'a str),
}

/// Finds the byte offset of the closing `>` of a tag, respecting quoted attributes.
fn find_tag_end(s: &str, start: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut i = start;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        match quote {
            Some(q) if b == q => quote = None,
            Some(_) => {}
            None if b == b'"' || b == b'\'' => quote = Some(b),
            None if b == b'>' => return Some(i),
            None => {}
        }
        i += 1;
    }
    None
}

fn tokenize_xml<'a>(xml: &'a str) -> Vec<XmlToken<'a>> {
    let mut tokens = Vec::new();
    let mut pos = 0;
    let len = xml.len();

    while pos < len {
        let rest = &xml[pos..];
        let Some(lt_rel) = rest.find('<') else {
            if !rest.is_empty() {
                tokens.push(XmlToken::Text(rest));
            }
            break;
        };
        if lt_rel > 0 {
            tokens.push(XmlToken::Text(&rest[..lt_rel]));
        }
        let tag_start = pos + lt_rel;
        let after_lt = &xml[tag_start + 1..];

        if after_lt.starts_with("!--") {
            match after_lt.find("-->") {
                Some(end_rel) => pos = tag_start + 1 + end_rel + 3,
                None => break,
            }
            continue;
        }
        if let Some(cdata_rest) = after_lt.strip_prefix("![CDATA[") {
            match cdata_rest.find("]]>") {
                Some(end_rel) => {
                    tokens.push(XmlToken::CData(&cdata_rest[..end_rel]));
                    pos = tag_start + 9 + end_rel + 3;
                }
                None => {
                    tokens.push(XmlToken::CData(cdata_rest));
                    break;
                }
            }
            continue;
        }
        if after_lt.starts_with('?') || after_lt.starts_with('!') {
            match find_tag_end(xml, tag_start + 1) {
                Some(end_idx) => pos = end_idx + 1,
                None => break,
            }
            continue;
        }

        let Some(end_idx) = find_tag_end(xml, tag_start + 1) else {
            break;
        };
        let raw_inner = xml[tag_start + 1..end_idx].trim();
        pos = end_idx + 1;

        if raw_inner.is_empty() {
            continue;
        }
        if let Some(close_raw) = raw_inner.strip_prefix('/') {
            let name = close_raw
                .split(|c: char| c.is_ascii_whitespace())
                .next()
                .unwrap_or("");
            if !name.is_empty() {
                tokens.push(XmlToken::Close { name });
            }
            continue;
        }

        let (body, self_closing) = match raw_inner.strip_suffix('/') {
            Some(stripped) => (stripped.trim_end(), true),
            None => (raw_inner, false),
        };
        let (name, attrs) = match body.find(|c: char| c.is_ascii_whitespace()) {
            Some(ws) => (&body[..ws], body[ws..].trim_start()),
            None => (body, ""),
        };
        if !name.is_empty() {
            tokens.push(XmlToken::Open {
                name,
                attrs,
                self_closing,
            });
        }
    }
    tokens
}

fn local_tag_name(name: &str) -> &str {
    name.rsplit_once(':').map(|(_, local)| local).unwrap_or(name)
}

fn get_xml_attr<'a>(attrs: &'a str, target: &str) -> Option<&'a str> {
    let bytes = attrs.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let name_start = i;
        while i < bytes.len() && bytes[i] != b'=' && !bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let attr_name = &attrs[name_start..i];
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            continue;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let quote = bytes[i];
        if quote != b'"' && quote != b'\'' {
            let val_start = i;
            while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if attr_name == target {
                return Some(&attrs[val_start..i]);
            }
            continue;
        }
        i += 1;
        let val_start = i;
        while i < bytes.len() && bytes[i] != quote {
            i += 1;
        }
        let val = &attrs[val_start..i];
        if i < bytes.len() {
            i += 1;
        }
        if attr_name == target {
            return Some(val);
        }
    }
    None
}

/// Decodes standard XML entities (`&amp;`, `&lt;`, `&gt;`, `&quot;`, `&apos;`)
/// and numeric character references (`&#123;`, `&#x1F600;`).
pub fn unescape_xml_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after_amp = &rest[amp + 1..];
        let Some(semi) = after_amp.find(';') else {
            out.push('&');
            rest = after_amp;
            continue;
        };
        let entity = &after_amp[..semi];
        // Guard against runaway '&' without closing ';' before another '&'
        if entity.contains('&') {
            out.push('&');
            rest = after_amp;
            continue;
        }
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            s if s.starts_with("#x") || s.starts_with("#X") => {
                u32::from_str_radix(&s[2..], 16).ok().and_then(char::from_u32)
            }
            s if s.starts_with('#') => s[1..].parse::<u32>().ok().and_then(char::from_u32),
            _ => None,
        };
        if let Some(ch) = decoded {
            out.push(ch);
            rest = &after_amp[semi + 1..];
        } else {
            out.push('&');
            out.push_str(entity);
            out.push(';');
            rest = &after_amp[semi + 1..];
        }
    }
    out.push_str(rest);
    out
}

// ============================================================================
// DOCX extraction
// ============================================================================

fn extract_docx(path: &Path, name: &str, size_bytes: u64, out: &mut OutputBuf) -> Result<(), String> {
    let mut archive = open_zip_archive(path)?;
    let xml = read_zip_entry_string(&mut archive, "word/document.xml")?
        .ok_or_else(|| format!("DOCX '{}' is missing word/document.xml", path.display()))?;

    out.push_line(&format!(
        "Document: {name} (DOCX, {})",
        format_human_bytes(size_bytes)
    ));

    let tokens = tokenize_xml(&xml);
    let mut in_text = false;
    let mut in_para = false;
    let mut para_buf = String::new();
    let mut row_stack: Vec<Vec<String>> = Vec::new();
    let mut cell_stack: Vec<Vec<String>> = Vec::new();
    let mut body_has_output = false;

    for tok in tokens {
        if out.is_truncated() {
            break;
        }
        match tok {
            XmlToken::Open {
                name,
                self_closing,
                ..
            } => match local_tag_name(name) {
                "tr" if !self_closing => row_stack.push(Vec::new()),
                "tc" if !self_closing => cell_stack.push(Vec::new()),
                "p" if !self_closing => {
                    in_para = true;
                    para_buf.clear();
                }
                "t" if !self_closing => in_text = true,
                "tab" if in_para => para_buf.push('\t'),
                "br" | "cr" if in_para => para_buf.push('\n'),
                _ => {}
            },
            XmlToken::Close { name } => match local_tag_name(name) {
                "t" => in_text = false,
                "p" => {
                    in_text = false;
                    if in_para {
                        in_para = false;
                        let line = para_buf.trim_end_matches('\r');
                        if let Some(cell) = cell_stack.last_mut() {
                            let trimmed = line.trim();
                            if !trimmed.is_empty() {
                                cell.push(trimmed.to_string());
                            }
                        } else if !line.trim().is_empty() {
                            body_has_output = true;
                            out.push_line(line);
                        }
                        para_buf.clear();
                    }
                }
                "tc" => {
                    if let Some(cell_paras) = cell_stack.pop() {
                        let cell_text = cell_paras
                            .join(" ")
                            .replace(['\r', '\n', '\t'], " ");
                        if let Some(row) = row_stack.last_mut() {
                            row.push(cell_text);
                        } else if !cell_text.trim().is_empty() {
                            body_has_output = true;
                            out.push_line(&cell_text);
                        }
                    }
                }
                "tr" => {
                    if let Some(row_cells) = row_stack.pop() {
                        if row_cells.iter().any(|c| !c.trim().is_empty()) {
                            body_has_output = true;
                            out.push_line(&row_cells.join("\t"));
                        }
                    }
                }
                _ => {}
            },
            XmlToken::Text(t) if in_text => {
                let decoded = unescape_xml_entities(t);
                if in_para {
                    para_buf.push_str(&decoded);
                } else {
                    body_has_output = true;
                    out.push_str(&decoded);
                }
            }
            XmlToken::CData(t) if in_text => {
                if in_para {
                    para_buf.push_str(t);
                } else {
                    body_has_output = true;
                    out.push_str(t);
                }
            }
            _ => {}
        }
    }

    if !body_has_output && !out.is_truncated() {
        out.push_line("[no extractable text]");
    }
    Ok(())
}

// ============================================================================
// XLSX extraction
// ============================================================================

fn parse_shared_strings(xml: &str) -> Vec<String> {
    let mut strings = Vec::new();
    let mut in_si = false;
    let mut in_rph = false;
    let mut in_t = false;
    let mut cur = String::new();

    for tok in tokenize_xml(xml) {
        match tok {
            XmlToken::Open {
                name,
                self_closing,
                ..
            } => match local_tag_name(name) {
                "si" if !self_closing => {
                    in_si = true;
                    cur.clear();
                }
                "rPh" if in_si && !self_closing => in_rph = true,
                "t" if in_si && !in_rph && !self_closing => in_t = true,
                _ => {}
            },
            XmlToken::Close { name } => match local_tag_name(name) {
                "t" => in_t = false,
                "rPh" => in_rph = false,
                "si" => {
                    in_t = false;
                    in_rph = false;
                    if in_si {
                        in_si = false;
                        strings.push(std::mem::take(&mut cur));
                    }
                }
                _ => {}
            },
            XmlToken::Text(t) if in_t => cur.push_str(&unescape_xml_entities(t)),
            XmlToken::CData(t) if in_t => cur.push_str(t),
            _ => {}
        }
    }
    strings
}

fn normalize_xlsx_target(target: &str) -> String {
    let trimmed = target.trim().replace('\\', "/");
    let no_lead = trimmed.trim_start_matches('/');
    let no_dot = no_lead.strip_prefix("./").unwrap_or(no_lead);
    if no_dot.starts_with("xl/") {
        no_dot.to_string()
    } else {
        format!("xl/{no_dot}")
    }
}

fn parse_workbook_rels(xml: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for tok in tokenize_xml(xml) {
        if let XmlToken::Open { name, attrs, .. } = tok {
            if local_tag_name(name) == "Relationship" {
                if let (Some(id), Some(target)) =
                    (get_xml_attr(attrs, "Id"), get_xml_attr(attrs, "Target"))
                {
                    map.insert(id.to_string(), normalize_xlsx_target(target));
                }
            }
        }
    }
    map
}

fn parse_workbook_sheets(xml: &str, rels: &HashMap<String, String>) -> Vec<(String, String)> {
    let mut sheets = Vec::new();
    for tok in tokenize_xml(xml) {
        if let XmlToken::Open { name, attrs, .. } = tok {
            if local_tag_name(name) == "sheet" {
                let sheet_name = get_xml_attr(attrs, "name")
                    .map(unescape_xml_entities)
                    .unwrap_or_else(|| format!("Sheet{}", sheets.len() + 1));
                let rid = get_xml_attr(attrs, "r:id").or_else(|| get_xml_attr(attrs, "id"));
                if let Some(target) = rid.and_then(|id| rels.get(id)) {
                    sheets.push((sheet_name, target.clone()));
                }
            }
        }
    }
    sheets
}

fn discover_xlsx_sheets(archive: &mut ZipArchive<File>) -> Result<Vec<(String, String)>, String> {
    let rels = match read_zip_entry_string(archive, "xl/_rels/workbook.xml.rels")? {
        Some(xml) => parse_workbook_rels(&xml),
        None => HashMap::new(),
    };
    if let Some(wb_xml) = read_zip_entry_string(archive, "xl/workbook.xml")? {
        let sheets = parse_workbook_sheets(&wb_xml, &rels);
        if !sheets.is_empty() {
            return Ok(sheets);
        }
    }
    // Fallback: enumerate xl/worksheets/sheet<N>.xml sorted numerically.
    let mut found: Vec<(usize, String)> = Vec::new();
    for i in 0..archive.len() {
        let Ok(entry) = archive.by_index(i) else {
            continue;
        };
        let Ok(ename) = entry.name() else {
            continue;
        };
        let ename = ename.into_owned();
        if let Some(num) = parse_numbered_xml_entry(&ename, "xl/worksheets/sheet", ".xml") {
            found.push((num, ename));
        }
    }
    found.sort_by_key(|(n, _)| *n);
    Ok(found
        .into_iter()
        .map(|(n, path)| (format!("Sheet{n}"), path))
        .collect())
}

fn excel_col_index(cell_ref: &str) -> Option<usize> {
    let letters: Vec<u8> = cell_ref
        .bytes()
        .take_while(|b| b.is_ascii_alphabetic())
        .map(|b| b.to_ascii_uppercase())
        .collect();
    if letters.is_empty() {
        return None;
    }
    let mut idx: usize = 0;
    for b in letters {
        idx = idx.checked_mul(26)?.checked_add((b - b'A' + 1) as usize)?;
    }
    idx.checked_sub(1)
}

fn extract_xlsx(path: &Path, name: &str, size_bytes: u64, out: &mut OutputBuf) -> Result<(), String> {
    let mut archive = open_zip_archive(path)?;
    let shared_strings = match read_zip_entry_string(&mut archive, "xl/sharedStrings.xml")? {
        Some(xml) => parse_shared_strings(&xml),
        None => Vec::new(),
    };
    let sheets = discover_xlsx_sheets(&mut archive)?;
    if sheets.is_empty() {
        return Err(format!("XLSX '{}' contains no worksheet XML files", path.display()));
    }

    let total_sheets = sheets.len();
    out.push_line(&format!(
        "Document: {name} (XLSX, {total_sheets} sheet(s), {})",
        format_human_bytes(size_bytes)
    ));

    for (idx, (sheet_name, sheet_path)) in sheets.into_iter().take(MAX_XLSX_SHEETS).enumerate() {
        if out.is_truncated() {
            break;
        }
        let Some(xml) = read_zip_entry_string(&mut archive, &sheet_path)? else {
            continue;
        };
        if idx > 0 {
            out.push_line("");
        }
        out.push_line(&format!("## Sheet: {sheet_name}"));
        extract_xlsx_sheet(&xml, &shared_strings, out);
    }

    if total_sheets > MAX_XLSX_SHEETS && !out.is_truncated() {
        out.push_line(&format!(
            "... [showing first {MAX_XLSX_SHEETS} of {total_sheets} sheets]"
        ));
    }
    Ok(())
}

fn extract_xlsx_sheet(xml: &str, shared_strings: &[String], out: &mut OutputBuf) {
    let tokens = tokenize_xml(xml);
    let mut in_row = false;
    let mut in_cell = false;
    let mut in_v = false;
    let mut in_is = false;
    let mut in_t = false;
    let mut cell_type = String::new();
    let mut cell_col: Option<usize> = None;
    let mut cell_buf = String::new();
    let mut row_cells: Vec<String> = Vec::new();
    let mut row_count: usize = 0;

    for tok in tokens {
        if out.is_truncated() {
            break;
        }
        match tok {
            XmlToken::Open {
                name,
                attrs,
                self_closing,
            } => match local_tag_name(name) {
                "row" if !self_closing => {
                    if row_count >= MAX_XLSX_ROWS_PER_SHEET {
                        out.push_line(&format!(
                            "... [truncated at {MAX_XLSX_ROWS_PER_SHEET} rows]"
                        ));
                        return;
                    }
                    in_row = true;
                    row_cells.clear();
                }
                "c" if in_row && !self_closing => {
                    in_cell = true;
                    cell_type = get_xml_attr(attrs, "t").unwrap_or("").to_string();
                    cell_col = get_xml_attr(attrs, "r").and_then(excel_col_index);
                    cell_buf.clear();
                }
                "v" if in_cell && !self_closing => in_v = true,
                "is" if in_cell && !self_closing => in_is = true,
                "t" if in_cell && in_is && !self_closing => in_t = true,
                _ => {}
            },
            XmlToken::Close { name } => match local_tag_name(name) {
                "t" => in_t = false,
                "is" => in_is = false,
                "v" => in_v = false,
                "c" if in_cell => {
                    in_cell = false;
                    in_v = false;
                    in_is = false;
                    in_t = false;
                    let resolved = resolve_xlsx_cell(&cell_type, &cell_buf, shared_strings);
                    let sanitized = resolved.replace(['\r', '\n', '\t'], " ");
                    if let Some(col) = cell_col {
                        // Guard against absurdly sparse column references (e.g. XFD1)
                        if col <= 256 {
                            while row_cells.len() < col {
                                row_cells.push(String::new());
                            }
                            if col < row_cells.len() {
                                row_cells[col] = sanitized;
                            } else {
                                row_cells.push(sanitized);
                            }
                        } else {
                            row_cells.push(sanitized);
                        }
                    } else {
                        row_cells.push(sanitized);
                    }
                    cell_buf.clear();
                }
                "row" if in_row => {
                    in_row = false;
                    if row_cells.iter().any(|c| !c.is_empty()) {
                        row_count += 1;
                        while row_cells.last().is_some_and(|c| c.is_empty()) {
                            row_cells.pop();
                        }
                        out.push_line(&row_cells.join("\t"));
                    }
                    row_cells.clear();
                }
                _ => {}
            },
            XmlToken::Text(t) if in_v || in_t => cell_buf.push_str(&unescape_xml_entities(t)),
            XmlToken::CData(t) if in_v || in_t => cell_buf.push_str(t),
            _ => {}
        }
    }
    if row_count == 0 && !out.is_truncated() {
        out.push_line("[empty sheet]");
    }
}

fn resolve_xlsx_cell(cell_type: &str, raw: &str, shared_strings: &[String]) -> String {
    match cell_type {
        "s" => raw
            .trim()
            .parse::<usize>()
            .ok()
            .and_then(|idx| shared_strings.get(idx))
            .cloned()
            .unwrap_or_default(),
        "b" => match raw.trim() {
            "1" => "TRUE".to_string(),
            "0" => "FALSE".to_string(),
            other => other.to_string(),
        },
        _ => raw.to_string(),
    }
}

// ============================================================================
// PPTX extraction
// ============================================================================

fn parse_numbered_xml_entry(name: &str, prefix: &str, suffix: &str) -> Option<usize> {
    let mid = name.strip_prefix(prefix)?.strip_suffix(suffix)?;
    if mid.is_empty() || !mid.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    mid.parse::<usize>().ok()
}

fn extract_pptx(path: &Path, name: &str, size_bytes: u64, out: &mut OutputBuf) -> Result<(), String> {
    let mut archive = open_zip_archive(path)?;
    let mut slides: Vec<(usize, String)> = Vec::new();
    for i in 0..archive.len() {
        let Ok(entry) = archive.by_index(i) else {
            continue;
        };
        let Ok(ename) = entry.name() else {
            continue;
        };
        let ename = ename.into_owned();
        if let Some(num) = parse_numbered_xml_entry(&ename, "ppt/slides/slide", ".xml") {
            slides.push((num, ename));
        }
    }
    if slides.is_empty() {
        return Err(format!(
            "PPTX '{}' contains no ppt/slides/slide*.xml files",
            path.display()
        ));
    }
    slides.sort_by_key(|(n, _)| *n);

    let total_slides = slides.len();
    out.push_line(&format!(
        "Document: {name} (PPTX, {total_slides} slide(s), {})",
        format_human_bytes(size_bytes)
    ));

    for (idx, (slide_num, slide_path)) in slides.into_iter().take(MAX_PPTX_SLIDES).enumerate() {
        if out.is_truncated() {
            break;
        }
        let Some(xml) = read_zip_entry_string(&mut archive, &slide_path)? else {
            continue;
        };
        if idx > 0 {
            out.push_line("");
        }
        out.push_line(&format!("## Slide {slide_num}"));
        extract_pptx_slide(&xml, out);
    }

    if total_slides > MAX_PPTX_SLIDES && !out.is_truncated() {
        out.push_line(&format!(
            "... [showing first {MAX_PPTX_SLIDES} of {total_slides} slides]"
        ));
    }
    Ok(())
}

fn extract_pptx_slide(xml: &str, out: &mut OutputBuf) {
    let tokens = tokenize_xml(xml);
    let mut in_p = false;
    let mut in_t = false;
    let mut saw_p = false;
    let mut p_buf = String::new();
    let mut loose_buf = String::new();
    let mut wrote_any = false;

    for tok in tokens {
        if out.is_truncated() {
            break;
        }
        match tok {
            XmlToken::Open {
                name,
                self_closing,
                ..
            } => match local_tag_name(name) {
                "p" if !self_closing => {
                    in_p = true;
                    saw_p = true;
                    p_buf.clear();
                }
                "t" if !self_closing => in_t = true,
                "br" if in_p => p_buf.push('\n'),
                _ => {}
            },
            XmlToken::Close { name } => match local_tag_name(name) {
                "t" => in_t = false,
                "p" => {
                    in_t = false;
                    if in_p {
                        in_p = false;
                        if !p_buf.trim().is_empty() {
                            wrote_any = true;
                            out.push_line(p_buf.trim_end_matches('\r'));
                        }
                        p_buf.clear();
                    }
                }
                _ => {}
            },
            XmlToken::Text(t) if in_t => {
                let decoded = unescape_xml_entities(t);
                if in_p {
                    p_buf.push_str(&decoded);
                } else {
                    loose_buf.push_str(&decoded);
                }
            }
            XmlToken::CData(t) if in_t => {
                if in_p {
                    p_buf.push_str(t);
                } else {
                    loose_buf.push_str(t);
                }
            }
            _ => {}
        }
    }

    if !saw_p && !loose_buf.trim().is_empty() && !out.is_truncated() {
        wrote_any = true;
        out.push_line(loose_buf.trim());
    }
    if !wrote_any && !out.is_truncated() {
        out.push_line("[no extractable text]");
    }
}

// ============================================================================
// PDF extraction
// ============================================================================

fn extract_pdf(
    path: &Path,
    name: &str,
    size_bytes: u64,
    opts: &DocExtractOptions,
    out: &mut OutputBuf,
) -> Result<(), String> {
    let bytes =
        std::fs::read(path).map_err(|e| format!("Cannot read '{}': {e}", path.display()))?;
    let doc = PdfDocument::load_mem(&bytes)
        .map_err(|e| format!("Invalid or corrupt PDF '{}': {e}", path.display()))?;
    if doc.is_encrypted() {
        return Err(format!(
            "PDF '{}' is encrypted and cannot be extracted without a password",
            path.display()
        ));
    }

    let pages = doc.get_pages();
    let total_pages = pages.len();
    if total_pages == 0 {
        out.push_line(&format!(
            "Document: {name} (PDF, 0 pages, {})",
            format_human_bytes(size_bytes)
        ));
        return Ok(());
    }

    let start = opts.start_page.unwrap_or(1).max(1);
    if start > total_pages {
        return Ok(out_push_range_exceeded(out, name, start, total_pages));
    }
    let req_end = opts
        .end_page
        .unwrap_or_else(|| start.saturating_add(DEFAULT_PDF_PAGES - 1));
    if req_end < start {
        return Err(format!("end_page ({req_end}) must be >= start_page ({start})"));
    }
    let end = req_end
        .min(start.saturating_add(MAX_PDF_PAGES - 1))
        .min(total_pages);

    let mut header = format!(
        "Document: {name} (PDF, pages {start}-{end} of {total_pages}, {})",
        format_human_bytes(size_bytes)
    );
    if end < total_pages {
        header.push_str(&format!(" — call with start_page={} for more", end + 1));
    }
    out.push_line(&header);

    let page_numbers: Vec<u32> = pages.keys().copied().collect();
    for page_idx in start..=end {
        if out.is_truncated() {
            break;
        }
        let page_num = page_numbers[page_idx - 1];
        if page_idx > start {
            out.push_line("");
        }
        out.push_line(&format!("## Page {page_idx}"));
        let chunks = doc.extract_text_chunks_with_limit(&[page_num], MAX_PDF_DECOMPRESSED_BYTES);
        let mut page_text = String::new();
        let mut page_err: Option<String> = None;
        for chunk in chunks {
            match chunk {
                Ok(s) => page_text.push_str(&s),
                Err(e) => {
                    page_err = Some(e.to_string());
                    break;
                }
            }
        }
        if let Some(err) = page_err {
            out.push_line(&format!("[page {page_idx} extraction error: {err}]"));
        } else {
            let trimmed = page_text.trim();
            if trimmed.is_empty() {
                out.push_line("[no extractable text]");
            } else {
                out.push_line(trimmed);
            }
        }
    }
    Ok(())
}

fn out_push_range_exceeded(out: &mut OutputBuf, name: &str, start: usize, total: usize) {
    out.push_line(&format!(
        "Document: {name} (PDF): start_page {start} exceeds total pages ({total})"
    ));
}

// ============================================================================
// Unit tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::{SecurityPolicy, WorkspacePolicy};
    use crate::tools::{Tool, ToolContext};
    use lopdf::content::{Content, Operation};
    use lopdf::{dictionary, Object, Stream};
    use serde_json::json;
    use std::io::Write;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tokio_util::sync::CancellationToken;
    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    static TEST_COUNTER: AtomicUsize = AtomicUsize::new(0);

    fn temp_dir(label: &str) -> PathBuf {
        let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "bw-agent-doc-extract-{label}-{}-{id}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_zip(path: &Path, entries: &[(&str, &[u8])]) {
        let file = File::create(path).unwrap();
        let mut zw = ZipWriter::new(file);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for (name, data) in entries {
            zw.start_file(*name, opts).unwrap();
            zw.write_all(data).unwrap();
        }
        zw.finish().unwrap();
    }

    fn write_multi_page_pdf(path: &Path, page_texts: &[&str]) {
        let mut doc = PdfDocument::with_version("1.5");
        let pages_id = doc.new_object_id();
        let font_id = doc.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => "Helvetica",
        });
        let resources_id = doc.add_object(dictionary! {
            "Font" => dictionary! {
                "F1" => font_id,
            },
        });
        let mut kids = Vec::with_capacity(page_texts.len());
        for text in page_texts {
            let content = Content {
                operations: vec![
                    Operation::new("BT", vec![]),
                    Operation::new("Tf", vec!["F1".into(), 12.into()]),
                    Operation::new("Td", vec![72.into(), 720.into()]),
                    Operation::new("Tj", vec![Object::string_literal(*text)]),
                    Operation::new("ET", vec![]),
                ],
            };
            let content_id = doc.add_object(Stream::new(dictionary! {}, content.encode().unwrap()));
            let page_id = doc.add_object(dictionary! {
                "Type" => "Page",
                "Parent" => pages_id,
                "Contents" => content_id,
                "Resources" => resources_id,
            });
            kids.push(page_id.into());
        }
        let pages = dictionary! {
            "Type" => "Pages",
            "Kids" => kids,
            "Count" => page_texts.len() as i64,
        };
        doc.objects.insert(pages_id, Object::Dictionary(pages));
        let catalog_id = doc.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
        });
        doc.trailer.set("Root", catalog_id);
        doc.compress();
        doc.save(path).unwrap();
    }

    fn make_test_ctx(root: &Path) -> ToolContext {
        ToolContext {
            workspace_root: root.to_path_buf(),
            policy: Arc::new(SecurityPolicy::new(
                WorkspacePolicy::single_root(root),
                None,
            )),
            read_cache: Arc::new(crate::tools::cache::FileReadCache::new()),
            read_tracker: Arc::new(crate::tools::cache::ReadTracker::new()),
            symbol_index: Arc::new(crate::tools::symbols::SymbolIndex::new()),
            bundled_bin_dir: None,
            brave_api_key: None,
            elevated_executor: None,
            artifacts_dir: None,
            tasks: None,
            interaction_gate: None,
        }
    }

    #[test]
    fn supports_expected_extensions_case_insensitively() {
        for ok in ["a.docx", "b.DOCX", "c.xlsx", "d.pptx", "e.PDF"] {
            assert!(is_supported_document_path(Path::new(ok)), "expected {ok}");
        }
        for no in ["a.txt", "b.rs", "c.png", "d.doc", "e.xls", "noext"] {
            assert!(!is_supported_document_path(Path::new(no)), "unexpected {no}");
        }
    }

    #[test]
    fn docx_extracts_paragraphs_tables_and_unescapes_entities() {
        let dir = temp_dir("docx");
        let docx = dir.join("sample.docx");
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <!-- <w:t>ignored comment</w:t> -->
    <w:p><w:r><w:t>Hello &amp; Welcome &lt;Team&gt; &quot;2026&quot; &apos;OK&apos; &#65; &#x42;</w:t></w:r></w:p>
    <w:tbl>
      <w:tr>
        <w:tc><w:p><w:r><w:t>Col A</w:t></w:r></w:p></w:tc>
        <w:tc><w:p><w:r><w:t>Col B</w:t></w:r></w:p></w:tc>
      </w:tr>
      <w:tr>
        <w:tc><w:p><w:r><w:t>100</w:t></w:r></w:p></w:tc>
        <w:tc><w:p><w:r><w:t>Ready</w:t></w:r></w:p></w:tc>
      </w:tr>
    </w:tbl>
  </w:body>
</w:document>"#;
        write_zip(&docx, &[("word/document.xml", xml.as_bytes())]);

        let text = extract_document_text(&docx, &DocExtractOptions::default()).unwrap();
        assert!(text.contains("DOCX"), "got:\n{text}");
        assert!(
            text.contains(r#"Hello & Welcome <Team> "2026" 'OK' A B"#),
            "entity unescape failed:\n{text}"
        );
        assert!(!text.contains("ignored comment"), "comment leaked:\n{text}");
        assert!(text.contains("Col A\tCol B"), "table header missing:\n{text}");
        assert!(text.contains("100\tReady"), "table row missing:\n{text}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn xlsx_resolves_shared_strings_inline_boolean_numeric_and_sparse_columns() {
        let dir = temp_dir("xlsx");
        let xlsx = dir.join("book.xlsx");
        let workbook = r#"<?xml version="1.0" encoding="UTF-8"?>
<workbook xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets>
    <sheet name="Metrics" sheetId="1" r:id="rId1"/>
  </sheets>
</workbook>"#;
        let rels = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships>
  <Relationship Id="rId1" Target="worksheets/sheet1.xml"/>
</Relationships>"#;
        let shared = r#"<?xml version="1.0" encoding="UTF-8"?>
<sst>
  <si><t>Name</t></si>
  <si><r><t>Alpha</t></r><r><t> &amp; Beta</t></r><rPh><t>ignored</t></rPh></si>
</sst>"#;
        let sheet1 = r#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet>
  <sheetData>
    <row r="1">
      <c r="A1" t="s"><v>0</v></c>
      <c r="B1" t="inlineStr"><is><t>Flag</t></is></c>
      <c r="D1" t="inlineStr"><is><t>Score</t></is></c>
    </row>
    <row r="2">
      <c r="A2" t="s"><v>1</v></c>
      <c r="B2" t="b"><v>1</v></c>
      <c r="D2"><v>42.5</v></c>
    </row>
  </sheetData>
</worksheet>"#;
        write_zip(
            &xlsx,
            &[
                ("xl/workbook.xml", workbook.as_bytes()),
                ("xl/_rels/workbook.xml.rels", rels.as_bytes()),
                ("xl/sharedStrings.xml", shared.as_bytes()),
                ("xl/worksheets/sheet1.xml", sheet1.as_bytes()),
            ],
        );

        let text = extract_document_text(&xlsx, &DocExtractOptions::default()).unwrap();
        assert!(text.contains("## Sheet: Metrics"), "got:\n{text}");
        assert!(text.contains("Name\tFlag\t\tScore"), "sparse header:\n{text}");
        assert!(
            text.contains("Alpha & Beta\tTRUE\t\t42.5"),
            "row values:\n{text}"
        );
        assert!(!text.contains("ignored"), "phonetic leaked:\n{text}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pptx_sorts_slides_numerically_past_nine() {
        let dir = temp_dir("pptx");
        let pptx = dir.join("deck.pptx");
        let s1 = b"<p:sld><a:p><a:r><a:t>Slide One</a:t></a:r></a:p></p:sld>";
        let s2 = b"<p:sld><a:p><a:r><a:t>Slide Two</a:t></a:r></a:p></p:sld>";
        let s10 = b"<p:sld><a:p><a:r><a:t>Slide Ten &amp; Final</a:t></a:r></a:p></p:sld>";
        write_zip(
            &pptx,
            &[
                ("ppt/slides/slide10.xml", s10),
                ("ppt/slides/slide1.xml", s1),
                ("ppt/slides/slide2.xml", s2),
            ],
        );

        let text = extract_document_text(&pptx, &DocExtractOptions::default()).unwrap();
        let p1 = text.find("## Slide 1").expect("slide 1 missing");
        let p2 = text.find("## Slide 2").expect("slide 2 missing");
        let p10 = text.find("## Slide 10").expect("slide 10 missing");
        assert!(p1 < p2 && p2 < p10, "wrong slide ordering:\n{text}");
        assert!(text.contains("Slide Ten & Final"), "got:\n{text}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pdf_extracts_and_slices_page_ranges() {
        let dir = temp_dir("pdf");
        let pdf = dir.join("multi.pdf");
        write_multi_page_pdf(
            &pdf,
            &[
                "Alpha Page One",
                "Beta Page Two",
                "Gamma Page Three",
                "Delta Page Four",
            ],
        );

        let full = extract_document_text(&pdf, &DocExtractOptions::default()).unwrap();
        assert!(full.contains("pages 1-4 of 4"), "got:\n{full}");
        assert!(full.contains("Alpha Page One"));
        assert!(full.contains("Delta Page Four"));

        let slice = extract_document_text(
            &pdf,
            &DocExtractOptions {
                start_page: Some(2),
                end_page: Some(3),
            },
        )
        .unwrap();
        assert!(slice.contains("pages 2-3 of 4"), "got:\n{slice}");
        assert!(slice.contains("start_page=4"), "got:\n{slice}");
        assert!(!slice.contains("Alpha Page One"), "unexpected page 1:\n{slice}");
        assert!(slice.contains("Beta Page Two"), "got:\n{slice}");
        assert!(slice.contains("Gamma Page Three"), "got:\n{slice}");
        assert!(!slice.contains("Delta Page Four"), "unexpected page 4:\n{slice}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn output_truncates_cleanly_at_64_kib_and_guards_zip_bombs() {
        let dir = temp_dir("bounds");
        let big_docx = dir.join("big.docx");
        let payload = "X".repeat(90 * 1024);
        let xml = format!("<w:document><w:body><w:p><w:r><w:t>{payload}</w:t></w:r></w:p></w:body></w:document>");
        write_zip(&big_docx, &[("word/document.xml", xml.as_bytes())]);

        let text = extract_document_text(&big_docx, &DocExtractOptions::default()).unwrap();
        assert!(
            text.len() <= MAX_DOC_OUTPUT_BYTES,
            "exceeded cap: {}",
            text.len()
        );
        assert!(text.contains("[truncated at 64 KiB]"), "missing notice");

        // Zip bomb guard: 64 KiB entry rejected under 1 KiB limit
        let bomb = dir.join("bomb.docx");
        let zeros = vec![b'A'; 64 * 1024];
        write_zip(&bomb, &[("word/document.xml", &zeros)]);
        let mut archive = open_zip_archive(&bomb).unwrap();
        let err = read_zip_entry_string_with_limit(&mut archive, "word/document.xml", 1024)
            .expect_err("expected size guard error");
        assert!(err.contains("limit"), "got: {err}");

        assert!(validate_doc_file_size(MAX_DOC_FILE_BYTES + 1).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_missing_and_invalid_utf8_files_return_clean_errors() {
        let dir = temp_dir("corrupt");

        let bad_zip = dir.join("bad.docx");
        std::fs::write(&bad_zip, b"not a zip archive").unwrap();
        assert!(extract_document_text(&bad_zip, &DocExtractOptions::default()).is_err());

        let missing_xml = dir.join("empty.docx");
        write_zip(&missing_xml, &[("other.txt", b"hi")]);
        assert!(extract_document_text(&missing_xml, &DocExtractOptions::default()).is_err());

        let bad_utf8 = dir.join("badutf8.docx");
        write_zip(&bad_utf8, &[("word/document.xml", b"\xff\xfe\x80invalid")]);
        let err = extract_document_text(&bad_utf8, &DocExtractOptions::default())
            .expect_err("expected UTF-8 error");
        assert!(err.contains("UTF-8"), "got: {err}");

        let bad_pdf = dir.join("bad.pdf");
        std::fs::write(&bad_pdf, b"%PDF-1.7 garbage bytes").unwrap();
        assert!(extract_document_text(&bad_pdf, &DocExtractOptions::default()).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn read_file_tool_extracts_docx_and_pdf_with_page_range_end_to_end() {
        let dir = temp_dir("hook");
        let docx = dir.join("notes.docx");
        let pdf = dir.join("guide.pdf");
        write_zip(
            &docx,
            &[(
                "word/document.xml",
                b"<w:document><w:body><w:p><w:r><w:t>Hook Works</w:t></w:r></w:p></w:body></w:document>",
            )],
        );
        write_multi_page_pdf(&pdf, &["First Slide PDF", "Second Slide PDF"]);

        let ctx = make_test_ctx(&dir);
        let tool = crate::tools::fs::ReadFileTool;

        let docx_out = tool
            .execute(json!({ "path": "notes.docx" }), &ctx, CancellationToken::new())
            .await;
        assert!(docx_out.ok, "docx hook failed: {}", docx_out.content);
        assert!(docx_out.content.contains("Hook Works"), "got: {}", docx_out.content);

        let pdf_out = tool
            .execute(
                json!({ "path": "guide.pdf", "start_page": 2, "end_page": 2 }),
                &ctx,
                CancellationToken::new(),
            )
            .await;
        assert!(pdf_out.ok, "pdf hook failed: {}", pdf_out.content);
        assert!(pdf_out.content.contains("Second Slide PDF"), "got: {}", pdf_out.content);
        assert!(!pdf_out.content.contains("First Slide PDF"), "got: {}", pdf_out.content);

        let (batch_text, _) =
            crate::tools::fs::run_read_op(&json!({ "path": "notes.docx" }), &ctx).unwrap();
        assert!(batch_text.contains("Hook Works"), "got: {batch_text}");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
