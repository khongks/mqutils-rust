//! The current message, as in rfhutil: one MQMD and one data buffer. Getting or browsing a
//! message loads it here, a file can replace the data, and Put sends what is here.

use std::path::Path;

use cpui::{FileDialog, Ui};

use crate::codepage::{self, Coding};
use crate::data::{MAX_FILE, MAX_TEXT_EDIT, hex_line, hex_rows, text_view};
use crate::header_edit::{HeaderAction, HeaderEdit};
use crate::headers::{Next, build_chain, parse_chain, sniff};
use crate::model::{MessageInfo, PutRequest, hex, size_text};
use crate::mqmd::{
    CCSID_UTF8, MSG_FLAGS, MSG_TYPES, Mqmd, PERSISTENCE, PUT_CONTEXTS, PutContext, REPORT_FLAGS,
    parse_hex_id,
};
use crate::props::{PROP_KINDS, PROPS_ON_GET, Property, PropsOnGet, to_values};

/// The CCSIDs the Data tab converts a body to.
static CONVERT_CHOICES: std::sync::LazyLock<Vec<(i32, String)>> =
    std::sync::LazyLock::new(codepage::choices);

const LOAD_DIALOG: &str = "load-data";
const SAVE_DIALOG: &str = "save-data";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataView {
    Text,
    Hex,
    /// Read-only formatted views, as rfhutil's Data Format choices.
    Xml,
    Parsed,
    Json,
    Fix,
}

#[derive(Clone)]
pub struct Editor {
    pub md: Mqmd,
    pub data: Vec<u8>,
    /// Length of the message the data came from; more than `data.len()` when a browse cut it.
    length: usize,
    /// Where the data came from, for the user.
    pub source: String,
    pub view: DataView,
    text: String,
    text_editable: bool,
    text_note: Option<String>,
    /// Line breaks in the text are EBCDIC NL (0x15), not LF (0x25).
    text_nl: bool,
    /// The body CCSID and encoding the text view shows; it is redrawn when they change.
    text_coding: (i32, i32),
    /// The body's coding, for the characters in the hex dump; `None` shows ASCII.
    hex_coding: Option<Coding>,
    /// The formatted view last shown and its text (or why the body is not in that format);
    /// cleared when the text changes.
    formatted: Option<(DataView, Result<String, String>)>,
    /// Why the last text edit could not be written in the body's CCSID.
    text_error: Option<String>,
    /// The CCSID picked for converting the body.
    convert_to: i32,
    msg_id_text: String,
    correl_id_text: String,
    accounting_text: String,
    pub new_msg_id: bool,
    pub context: PutContext,
    /// The headers between the MQMD and the body, in order. `data` is the body after them.
    pub headers: Vec<HeaderEdit>,
    /// Why a header the chain announces could not be read; the data shown starts there.
    header_note: Option<String>,
    /// Headers read in a different character set from the CCSID before them.
    header_notes: Vec<String>,
    /// The get's warning for the loaded message.
    get_note: Option<String>,
    group_id_text: String,
    pub properties: Vec<Property>,
}

impl Default for Editor {
    fn default() -> Self {
        let mut e = Editor {
            md: Mqmd::default(),
            data: Vec::new(),
            length: 0,
            source: "New message".into(),
            view: DataView::Text,
            text: String::new(),
            text_editable: true,
            text_note: None,
            text_nl: false,
            formatted: None,
            text_coding: (CCSID_UTF8, crate::mqmd::MQENC_NATIVE),
            hex_coding: None,
            text_error: None,
            convert_to: CCSID_UTF8,
            msg_id_text: String::new(),
            correl_id_text: String::new(),
            accounting_text: String::new(),
            new_msg_id: true,
            context: PutContext::Default,
            headers: Vec::new(),
            header_note: None,
            header_notes: Vec::new(),
            get_note: None,
            group_id_text: String::new(),
            properties: Vec::new(),
        };
        e.refresh_ids();
        e
    }
}

impl Editor {
    /// Loads a message from a queue: its MQMD and data.
    pub fn load_message(&mut self, m: &MessageInfo, source: String) {
        self.md = m.md.clone();
        self.data = m.data.clone();
        self.length = m.length;
        self.source = source;
        self.properties = m.properties.clone();
        self.get_note = m.note.clone();
        self.split_headers(self.md.format.clone(), self.md.encoding, self.md.ccsid);
        self.refresh_text();
        self.refresh_ids();
    }

    /// Moves the headers at the front of `data`, following the chain from `format`, into
    /// `headers`.
    fn split_headers(&mut self, format: String, encoding: i32, ccsid: i32) {
        let chain = parse_chain(&self.data, &format, encoding, ccsid);
        self.headers = chain.headers.iter().map(HeaderEdit::from_header).collect();
        self.header_note = chain.error;
        self.header_notes = chain.notes;
        self.data.drain(..chain.body);
        self.length -= chain.body;
    }

    /// What the MQMD says about the data after it.
    fn md_next(&self) -> Next {
        Next {
            format: self.md.format.trim().to_string(),
            ccsid: self.md.ccsid,
            encoding: self.md.encoding,
        }
    }

    fn set_md_next(&mut self, next: &Next) {
        self.md.format = next.format.clone();
        self.md.ccsid = next.ccsid;
        self.md.encoding = next.encoding;
    }

    /// The format, CCSID and encoding of the body: from the last header, or the MQMD.
    pub fn body_next(&self) -> Next {
        self.headers
            .last()
            .map_or_else(|| self.md_next(), HeaderEdit::next)
    }

    /// What comes before header `i`: the MQMD or the header before it.
    fn prev_next(&self, i: usize) -> Next {
        if i == 0 {
            self.md_next()
        } else {
            self.headers[i - 1].next()
        }
    }

    fn set_prev_next(&mut self, i: usize, next: &Next) {
        if i == 0 {
            self.set_md_next(next)
        } else {
            self.headers[i - 1].set_next(next)
        }
    }

    /// Inserts a header at `i`. It takes over what came after its predecessor, and the predecessor
    /// now announces it (in UTF-8, keeping the encoding).
    pub fn insert_header(&mut self, i: usize, mut header: HeaderEdit) {
        let prev = self.prev_next(i);
        header.set_next(&prev);
        let announce = Next {
            format: header.format_name().into(),
            ccsid: CCSID_UTF8,
            encoding: prev.encoding,
        };
        self.headers.insert(i, header);
        self.set_prev_next(i, &announce);
        self.header_note = None;
    }

    /// Removes header `i`; its predecessor then describes what the header described.
    pub fn remove_header(&mut self, i: usize) -> HeaderEdit {
        let header = self.headers.remove(i);
        self.set_prev_next(i, &header.next());
        self.header_note = None;
        header
    }

    /// Swaps header `i` with the one before it.
    pub fn move_header_up(&mut self, i: usize) {
        let header = self.remove_header(i);
        self.insert_header(i - 1, header);
    }

    /// Carries out a header card's action. Returns a status message and, for a re-route, the
    /// queue to put to.
    pub fn header_action(&mut self, action: HeaderAction) -> (String, Option<String>) {
        match action {
            HeaderAction::Remove(i) => {
                let h = self.remove_header(i);
                (format!("Removed the {} header.", h.format_name()), None)
            }
            HeaderAction::MoveUp(i) => {
                self.move_header_up(i);
                ("Moved the header up.".into(), None)
            }
            HeaderAction::Reroute(i) => match self.remove_header(i) {
                HeaderEdit::Dlh(d) if !d.dest_q.trim().is_empty() => {
                    let q = d.dest_q.trim().to_string();
                    let reason = crate::dlh::reason_name(d.reason);
                    (
                        format!(
                            "Removed the dead-letter header (reason {} {reason}). Queue set to its destination {q}; Put to re-send it.",
                            d.reason
                        ),
                        Some(q),
                    )
                }
                _ => (
                    "Removed the dead-letter header; it had no destination queue.".into(),
                    None,
                ),
            },
        }
    }

    /// The whole message data: the headers, then the body.
    pub fn full_data(&self, md: &Mqmd) -> Result<Vec<u8>, String> {
        let headers: Vec<_> = self
            .headers
            .iter()
            .map(HeaderEdit::to_header)
            .collect::<Result<_, _>>()?;
        let mut out = build_chain(&headers, md.encoding, md.ccsid)?;
        out.extend_from_slice(&self.data);
        Ok(out)
    }

    /// Replaces the data and keeps the MQMD, as loading a file does.
    pub fn set_data(&mut self, data: Vec<u8>, source: String) {
        self.length = data.len();
        self.data = data;
        self.source = source;
        self.refresh_text();
    }

    /// Starts again with MQ's default MQMD and no data.
    pub fn reset(&mut self) {
        *self = Editor {
            view: self.view,
            ..Editor::default()
        };
    }

    pub fn truncated(&self) -> bool {
        self.length > self.data.len()
    }

    /// Shows the MsgId MQ gave a message just put.
    pub fn put_done(&mut self, msg_id: [u8; 24]) {
        self.md.msg_id = msg_id;
        self.refresh_ids();
    }

    /// The CCSID and encoding of the body.
    fn body_coding(&self) -> (i32, i32) {
        let next = self.body_next();
        (next.ccsid, next.encoding)
    }

    fn refresh_text(&mut self) {
        let (ccsid, encoding) = self.body_coding();
        let v = text_view(&self.data, ccsid, encoding);
        self.text = v.text;
        self.text_editable = v.editable;
        self.text_note = v.note;
        self.text_nl = v.nl;
        self.formatted = None;
        self.text_coding = (ccsid, encoding);
        self.hex_coding = Coding::for_ccsid(ccsid, encoding)
            .filter(|c| matches!(c, Coding::Single(_) | Coding::Multi(_)));
        self.text_error = None;
    }

    fn refresh_ids(&mut self) {
        self.msg_id_text = hex(&self.md.msg_id);
        self.correl_id_text = hex(&self.md.correl_id);
        self.accounting_text = hex(&self.md.accounting_token);
        self.group_id_text = hex(&self.md.group_id);
    }

    /// Copies an edit in the text view into the data, in the body's CCSID. A character the CCSID
    /// does not have leaves the data as it was and says so.
    fn apply_text_edit(&mut self) {
        if !self.text_editable {
            return;
        }
        let (ccsid, encoding) = self.text_coding;
        let coding = Coding::for_ccsid(ccsid, encoding).unwrap_or(Coding::Utf8);
        let encoded = if self.text_nl {
            coding.encode(&self.text.replace('\n', "\u{85}"), ccsid)
        } else {
            coding.encode(&self.text, ccsid)
        };
        match encoded {
            Ok(bytes) => {
                self.formatted = None;
                self.data = bytes;
                self.length = self.data.len();
                self.text_error = None;
            }
            Err(e) => {
                self.text_error = Some(format!("{e} The data keeps its last valid text."));
            }
        }
    }

    /// Converts the body to another CCSID (keeping the text) and labels it with that CCSID. For
    /// UTF-16 the byte order is the encoding's.
    pub fn convert_body(&mut self, ccsid: i32) -> Result<String, String> {
        if self.text_error.is_some() {
            return Err("Fix the text first: it has characters the current CCSID does not.".into());
        }
        let from = self.body_coding();
        let to = (ccsid, from.1);
        if self.truncated() {
            return Err(
                "Only part of this browsed message is loaded. Get it to convert it.".into(),
            );
        }
        let data = crate::codepage::convert(&self.data, from, to)?;
        let n = self.headers.len();
        let mut next = self.body_next();
        next.ccsid = ccsid;
        self.set_prev_next(n, &next);
        self.data = data;
        self.length = self.data.len();
        self.refresh_text();
        Ok(format!(
            "Body converted from {} to {}.",
            crate::codepage::label(from.0),
            crate::codepage::label(ccsid)
        ))
    }

    /// The MQMD with the identifiers parsed from their hex fields.
    pub fn mqmd(&self) -> Result<Mqmd, String> {
        let mut md = self.md.clone();
        md.msg_id = parse_hex_id("MsgId", &self.msg_id_text)?;
        md.correl_id = parse_hex_id("CorrelId", &self.correl_id_text)?;
        md.accounting_token = parse_hex_id("AccountingToken", &self.accounting_text)?;
        md.group_id = parse_hex_id("GroupId", &self.group_id_text)?;
        if let Some(first) = self.headers.first() {
            md.format = first.format_name().into();
        }
        md.validate()?;
        Ok(md)
    }

    pub fn put_request(&self, queue: &str) -> Result<PutRequest, String> {
        if self.truncated() {
            return Err(format!(
                "Only the first {} of this {} message is loaded. Get it to load all of it before putting it.",
                size_text(self.data.len()),
                size_text(self.length)
            ));
        }
        let md = self.mqmd()?;
        Ok(PutRequest {
            queue: queue.to_string(),
            data: self.full_data(&md)?,
            md,
            new_msg_id: self.new_msg_id,
            context: self.context,
            properties: to_values(&self.properties)?,
            syncpoint: false,
        })
    }

    pub fn ask_load(&self, ui: &mut Ui<'_>) {
        ui.show_file_dialog(
            LOAD_DIALOG,
            FileDialog::open_file().title("Load message data"),
        );
    }

    pub fn ask_save(&self, ui: &mut Ui<'_>) {
        ui.show_file_dialog(
            SAVE_DIALOG,
            FileDialog::save_file()
                .title("Save message data")
                .file_name("message.dat"),
        );
    }

    /// Handles a file dialog that closed this frame. Returns a status message.
    pub fn poll_dialogs(&mut self, ui: &mut Ui<'_>) -> Option<String> {
        if let Some(path) = ui
            .file_dialog_result(LOAD_DIALOG)
            .and_then(|p| p.first())
            .cloned()
        {
            return Some(match self.load_file(&path) {
                Ok(n) => format!("Loaded {} from {}.", size_text(n), path.display()),
                Err(e) => e,
            });
        }
        if let Some(path) = ui
            .file_dialog_result(SAVE_DIALOG)
            .and_then(|p| p.first())
            .cloned()
        {
            return Some(match self.save_file(&path) {
                Ok(n) => format!("Saved {} to {}.", size_text(n), path.display()),
                Err(e) => e,
            });
        }
        None
    }

    pub fn load_file(&mut self, path: &Path) -> Result<usize, String> {
        let size = std::fs::metadata(path)
            .map_err(|e| format!("Cannot read {}: {e}", path.display()))?
            .len();
        if size > MAX_FILE {
            return Err(format!(
                "{} is larger than MQ's 100 MB message limit.",
                path.display()
            ));
        }
        let data =
            std::fs::read(path).map_err(|e| format!("Cannot read {}: {e}", path.display()))?;
        let n = data.len();
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        self.set_data(data, format!("File {name}"));
        // A file saved with headers (as Save does) loads with them. With no MQMD to say, the
        // StrucId shows ASCII or EBCDIC, and the Version field the byte order.
        if let Some(format) = sniff(&self.data) {
            let ebcdic = self.data[0] >= 0x80;
            let ccsid = if ebcdic {
                crate::ebcdic::DEFAULT_EBCDIC
            } else {
                CCSID_UTF8
            };
            let version = i32::from_le_bytes(
                self.data
                    .get(4..8)
                    .and_then(|b| b.try_into().ok())
                    .unwrap_or_default(),
            );
            let encoding = if (1..=3).contains(&version) {
                crate::mqmd::MQENC_NATIVE
            } else {
                785
            };
            self.split_headers(format.into(), encoding, ccsid);
            if !self.headers.is_empty() {
                self.set_md_next(&Next {
                    format: format.into(),
                    ccsid,
                    encoding,
                });
            }
            self.refresh_text();
        }
        Ok(n)
    }

    pub fn save_file(&self, path: &Path) -> Result<usize, String> {
        if self.truncated() {
            return Err(
                "Only part of this browsed message is loaded. Get it to save all of it.".into(),
            );
        }
        let data = self.full_data(&self.md)?;
        std::fs::write(path, &data).map_err(|e| format!("Cannot write {}: {e}", path.display()))?;
        Ok(data.len())
    }

    /// The Data tab: text or hex view, and file load and save.
    pub fn data_page(&mut self, ui: &mut Ui<'_>) -> Option<String> {
        let mut message = None;
        // The MQMD or Headers tab may have changed the body's CCSID: the bytes stay, the text
        // is read again.
        if self.body_coding() != self.text_coding {
            self.refresh_text();
        }
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            ui.tabs(
                &mut self.view,
                &[
                    (DataView::Text, "Text"),
                    (DataView::Hex, "Hex"),
                    (DataView::Xml, "XML"),
                    (DataView::Parsed, "Parsed"),
                    (DataView::Json, "JSON"),
                    (DataView::Fix, "FIX"),
                ],
            );
            if ui.button("Load file…").outline().small().clicked() {
                self.ask_load(ui);
            }
            if ui.button("Save file…").outline().small().clicked() {
                self.ask_save(ui);
            }
            if ui.button("Clear").ghost().small().clicked() {
                self.set_data(Vec::new(), "New message".into());
                message = Some("Data cleared.".to_string());
            }
            ui.spacer();
            let what = if self.headers.is_empty() {
                "data"
            } else {
                "body after the headers"
            };
            ui.text(format_args!(
                "{} · {} {what}",
                self.source,
                size_text(self.data.len())
            ))
            .text_sm()
            .muted();
            if self.truncated() {
                ui.badge(format_args!(
                    "First {} of {}",
                    size_text(self.data.len()),
                    size_text(self.length)
                ))
                .warning();
            }
        });
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            let (ccsid, encoding) = self.text_coding;
            let next = if self.headers.is_empty() {
                "the MQMD"
            } else {
                "the last header"
            };
            ui.text(format_args!(
                "CCSID {} · encoding {encoding}",
                codepage::label(ccsid)
            ))
            .text_sm()
            .tooltip(format!(
                "From {next}. The text and hex views show the bytes in this CCSID; change it \
                 there to read the same bytes differently, or convert the bytes here."
            ));
            ui.spacer();
            ui.text("Convert to").text_sm();
            ui.select(&mut self.convert_to, &CONVERT_CHOICES).w(300);
            let convert = ui
                .button("Convert")
                .outline()
                .small()
                .tooltip("Rewrites the body's bytes in the chosen CCSID and labels it with it.")
                .disabled(self.convert_to == ccsid)
                .clicked();
            if convert {
                message = Some(self.convert_body(self.convert_to).unwrap_or_else(|e| e));
            }
        });
        if let Some(note) = &self.get_note {
            ui.alert(note.as_str());
        }
        if let Some(note) = &self.header_note {
            ui.alert(format_args!("{note} The data shown starts at that header."));
        }
        match self.view {
            DataView::Text => {
                if let Some(note) = &self.text_note {
                    ui.alert(note.as_str());
                }
                if let Some(error) = &self.text_error {
                    ui.alert(error.as_str());
                }
                let editable = self.text_editable;
                if ui
                    .textarea(&mut self.text)
                    .placeholder("Message data")
                    .multiline(22)
                    .w_fill()
                    .when(!editable, |area| area.read_only())
                    .changed()
                {
                    self.apply_text_edit();
                }
            }
            DataView::Hex => {
                let data = &self.data;
                let chars = self.hex_coding.as_ref();
                if data.is_empty() {
                    ui.empty("No data")
                        .description("Type in the text view or load a file.");
                } else {
                    ui.list(hex_rows(data.len()))
                        .row_height(20)
                        .h(440)
                        .bordered()
                        .rounded_md()
                        .show(|ui, row| {
                            ui.row().px(10).children(|ui| {
                                ui.text(hex_line(data, row, chars)).mono().text_sm();
                            });
                        });
                }
            }
            view => self.formatted_view(ui, view),
        }
        message
    }

    /// A formatted, read-only view of the body: XML, parsed XML, JSON or FIX.
    fn formatted_view(&mut self, ui: &mut Ui<'_>, view: DataView) {
        type Format = fn(&str) -> Result<String, String>;
        let (name, format): (&str, Format) = match view {
            DataView::Xml => ("XML", crate::formats::xml),
            DataView::Parsed => ("parsed XML", crate::formats::parsed),
            DataView::Json => ("JSON", crate::formats::json),
            DataView::Fix => ("FIX", crate::formats::fix),
            DataView::Text | DataView::Hex => return,
        };
        if self.formatted.as_ref().map(|(v, _)| *v) != Some(view) {
            self.formatted = Some((view, format(&self.text)));
        }
        if self.data.is_empty() {
            ui.empty("No data")
                .description("Type in the text view or load a file.");
            return;
        }
        if self.data.len() > MAX_TEXT_EDIT {
            ui.alert(format_args!(
                "Over 1 MB: only the first 1 MB is shown as {name}, so it may end early."
            ));
        }
        let Some((_, result)) = &mut self.formatted else {
            return;
        };
        match result {
            Ok(text) => {
                let mut copy = false;
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    ui.text(format_args!(
                        "The data as {name}, read-only. Edit it in the Text view."
                    ))
                    .text_sm()
                    .muted();
                    ui.spacer();
                    copy = ui.button("Copy").outline().small().clicked();
                });
                if copy {
                    ui.copy_text(text.as_str());
                    ui.toast(format_args!("Copied the {name} view"));
                }
                ui.textarea(text).multiline(22).w_fill().read_only();
            }
            Err(e) => {
                ui.alert(e.as_str())
                    .title(format_args!("Cannot show the data as {name}"));
            }
        }
    }

    /// The Headers tab. Returns a status message and, for a re-route, the queue to put to.
    pub fn headers_page(&mut self, ui: &mut Ui<'_>) -> Option<(String, Option<String>)> {
        ui.card().w_fill().p(14).gap(8).children(|ui| {
            ui.row().w_fill().gap(8).items_center().children(|ui| {
                ui.text("Headers").font_semibold();
                ui.spacer();
                if ui.button("Add dead-letter header").outline().small().clicked() {
                    self.insert_header(0, HeaderEdit::new_dlh());
                }
                // Other headers go just before the body.
                let end = self.headers.len();
                for (label, new) in [
                    ("Add RFH2", HeaderEdit::new_rfh2 as fn() -> HeaderEdit),
                    ("Add RFH v1", HeaderEdit::new_rfh1),
                    ("Add CICS (CIH)", HeaderEdit::new_cih),
                    ("Add IMS (IIH)", HeaderEdit::new_iih),
                ] {
                    if ui.button(label).outline().small().clicked() {
                        self.insert_header(end, new());
                    }
                }
            });
            let chain: Vec<&str> = std::iter::once("MQMD")
                .chain(self.headers.iter().map(HeaderEdit::format_name))
                .collect();
            let body = self.body_next();
            let body = if body.format.is_empty() { "body (no format)".to_string() } else { format!("body ({})", body.format) };
            ui.text(format_args!("{} → {body}", chain.join(" → "))).text_sm().mono();
            if self.headers.is_empty() {
                ui.text("No headers: the Data tab holds the whole message. A dead-letter header goes first; an RFH2 goes before the body.")
                    .text_sm()
                    .muted();
            }
            if let Some(note) = &self.header_note {
                ui.alert(format_args!("{note} The Data tab shows the data from that header on."));
            }
            for note in &self.header_notes {
                ui.alert(note.as_str());
            }
            let md_chars = if crate::ebcdic::is_ebcdic(self.md.ccsid) { "EBCDIC" } else { "ASCII" };
            ui.text(format_args!(
                "Each header's characters are in the CCSID before it: the first in the MQMD's ({}, {md_chars}).",
                self.md.ccsid
            ))
            .text_sm()
            .muted();
        });
        let mut action = None;
        let count = self.headers.len();
        for (i, header) in self.headers.iter_mut().enumerate() {
            ui.key(("header", i), |ui| {
                header.ui(ui, i, i + 1 == count, &mut action)
            });
        }
        action.map(|a| self.header_action(a))
    }

    /// The Properties tab. `on_get` is how get and browse return properties; true when it changed.
    pub fn props_page(&mut self, ui: &mut Ui<'_>, on_get: &mut PropsOnGet) -> bool {
        let mut changed = false;
        ui.card().w_fill().p(14).gap(8).children(|ui| {
            ui.row().w_fill().gap(8).items_center().children(|ui| {
                ui.text("Message properties").font_semibold();
                ui.spacer();
                ui.text("On get and browse").text_sm();
                changed = ui.select(on_get, &PROPS_ON_GET).w(240).changed();
            });
            ui.text(match on_get {
                PropsOnGet::Handle => {
                    "Properties are read through a message handle and shown here."
                }
                PropsOnGet::Rfh2 => {
                    "Properties come back as RFH2 folders in the data; see the Headers tab."
                }
            })
            .text_sm()
            .muted();
            let mut remove = None;
            for (i, p) in self.properties.iter_mut().enumerate() {
                ui.key(("prop", i), |ui| {
                    ui.row().w_fill().gap(8).items_center().children(|ui| {
                        ui.text_input(&mut p.name).placeholder("Name").w(240);
                        ui.select(&mut p.kind, &PROP_KINDS).w(140);
                        let null = p.kind == crate::props::PropKind::Null;
                        ui.text_input(&mut p.value)
                            .placeholder("Value")
                            .disabled(null)
                            .w_fill();
                        if ui.button("Remove").ghost().small().clicked() {
                            remove = Some(i);
                        }
                    });
                });
            }
            if let Some(i) = remove {
                self.properties.remove(i);
            }
            if self.properties.is_empty() {
                ui.text("No properties. They are sent with the message on put.")
                    .text_sm()
                    .muted();
            }
            ui.row().w_fill().gap(8).children(|ui| {
                if ui.button("Add property").outline().small().clicked() {
                    self.properties.push(Property {
                        name: format!("prop{}", self.properties.len() + 1),
                        ..Property::default()
                    });
                }
                if !self.properties.is_empty() && ui.button("Remove all").ghost().small().clicked()
                {
                    self.properties.clear();
                }
            });
        });
        changed
    }

    /// The MQMD tab.
    pub fn mqmd_page(&mut self, ui: &mut Ui<'_>) {
        let md = &mut self.md;
        let mut types: Vec<(i32, String)> = MSG_TYPES
            .iter()
            .map(|(v, n)| (*v, (*n).to_string()))
            .collect();
        if !types.iter().any(|(v, _)| *v == md.msg_type) {
            types.push((md.msg_type, format!("Other ({})", md.msg_type)));
        }
        let mut persistence: Vec<(i32, String)> = PERSISTENCE
            .iter()
            .map(|(v, n)| (*v, (*n).to_string()))
            .collect();
        if !persistence.iter().any(|(v, _)| *v == md.persistence) {
            persistence.push((md.persistence, format!("Other ({})", md.persistence)));
        }
        let has_headers = !self.headers.is_empty();
        let identity = self.context != PutContext::Default;
        let origin = self.context == PutContext::SetAll;

        section(ui, "Identifiers", |ui| {
            field(ui, "MsgId", |ui| {
                ui.text_input(&mut self.msg_id_text)
                    .placeholder("48 hex digits")
                    .w(440);
                ui.checkbox(&mut self.new_msg_id, "New MsgId on put");
            });
            field(ui, "CorrelId", |ui| {
                ui.text_input(&mut self.correl_id_text)
                    .placeholder("48 hex digits")
                    .w(440);
            });
        });
        ui.row().w_fill().gap(12).items_start().children(|ui| {
            section(ui, "Message", |ui| {
                field(ui, "Format", |ui| {
                    ui.text_input(&mut md.format)
                        .placeholder("Blank for none (MQSTR, MQHRF2, …)")
                        .disabled(has_headers)
                        .w_fill();
                });
                field(ui, "CCSID", |ui| {
                    ui.number_input(&mut md.ccsid, -3..=65535).w_fill();
                });
                field(ui, "Encoding", |ui| {
                    ui.number_input(&mut md.encoding, 0..=i32::MAX).w_fill();
                });
                field(ui, "Message type", |ui| {
                    ui.select(&mut md.msg_type, &types).w_fill();
                });
                field(ui, "Persistence", |ui| {
                    ui.select(&mut md.persistence, &persistence).w_fill();
                });
                field(ui, "Priority", |ui| {
                    ui.number_input(&mut md.priority, -1..=9).w_fill();
                });
                field(ui, "Expiry (0.1 s)", |ui| {
                    ui.number_input(&mut md.expiry, -1..=i32::MAX).w_fill();
                });
                field(ui, "Feedback", |ui| {
                    ui.number_input(&mut md.feedback, 0..=i32::MAX).w_fill();
                });
            });
            section(ui, "Reply and report", |ui| {
                field(ui, "Reply-to queue", |ui| {
                    ui.text_input(&mut md.reply_to_q).w_fill();
                });
                field(ui, "Reply-to QMgr", |ui| {
                    ui.text_input(&mut md.reply_to_qmgr).w_fill();
                });
                field(ui, "Backout count", |ui| {
                    ui.text(md.backout_count).text_sm();
                });
                ui.text("Report options").text_sm().font_medium();
                ui.flow().w_fill().gap(10).children(|ui| {
                    for (flag, name) in REPORT_FLAGS {
                        let mut on = md.has_report(flag);
                        if ui.checkbox(&mut on, name).changed() {
                            md.set_report(flag, on);
                        }
                    }
                });
                ui.text(format_args!("Report = {} (0x{:08X})", md.report, md.report))
                    .text_sm()
                    .muted();
            });
        });
        section(ui, "Groups and segments (MQMD version 2)", |ui| {
            field(ui, "GroupId", |ui| {
                ui.text_input(&mut self.group_id_text)
                    .placeholder("48 hex digits")
                    .w(440);
            });
            ui.row().w_fill().gap(12).items_center().children(|ui| {
                ui.text("MsgSeqNumber").text_sm();
                ui.number_input(&mut md.msg_seq_number, 1..=i32::MAX).w(120);
                ui.text("Offset").text_sm();
                ui.number_input(&mut md.offset, 0..=i32::MAX).w(120);
                ui.text("OriginalLength").text_sm();
                ui.number_input(&mut md.original_length, -1..=i32::MAX)
                    .w(120);
            });
            ui.flow().w_fill().gap(10).children(|ui| {
                for (flag, name) in MSG_FLAGS {
                    let mut on = md.has_msg_flag(flag);
                    if ui.checkbox(&mut on, name).changed() {
                        md.set_msg_flag(flag, on);
                    }
                }
            });
            ui.text(format_args!(
                "MsgFlags = {} (0x{:X})",
                md.msg_flags, md.msg_flags
            ))
            .text_sm()
            .muted();
        });
        section(ui, "Context", |ui| {
            field(ui, "On put", |ui| {
                ui.select(&mut self.context, &PUT_CONTEXTS).w(260);
            });
            ui.row().w_fill().gap(12).items_start().children(|ui| {
                ui.column().w_fill().gap(8).children(|ui| {
                    field(ui, "User ID", |ui| {
                        ui.text_input(&mut md.user_id).disabled(!identity).w_fill();
                    });
                    field(ui, "Accounting token", |ui| {
                        ui.text_input(&mut self.accounting_text)
                            .disabled(!identity)
                            .w_fill();
                    });
                    field(ui, "Appl identity", |ui| {
                        ui.text_input(&mut md.appl_identity_data)
                            .disabled(!identity)
                            .w_fill();
                    });
                    field(ui, "Appl origin", |ui| {
                        ui.text_input(&mut md.appl_origin_data)
                            .disabled(!origin)
                            .w_fill();
                    });
                });
                ui.column().w_fill().gap(8).children(|ui| {
                    field(ui, "Put appl name", |ui| {
                        ui.text_input(&mut md.put_appl_name)
                            .disabled(!origin)
                            .w_fill();
                    });
                    field(ui, "Put appl type", |ui| {
                        ui.number_input(&mut md.put_appl_type, -1..=i32::MAX)
                            .disabled(!origin)
                            .w_fill();
                    });
                    field(ui, "Put date", |ui| {
                        ui.text_input(&mut md.put_date)
                            .placeholder("YYYYMMDD")
                            .disabled(!origin)
                            .w_fill();
                    });
                    field(ui, "Put time", |ui| {
                        ui.text_input(&mut md.put_time)
                            .placeholder("HHMMSSTH (GMT)")
                            .disabled(!origin)
                            .w_fill();
                    });
                });
            });
            ui.text(match self.context {
                PutContext::Default => {
                    "MQ sets the context fields. The values shown are from the loaded message."
                }
                PutContext::SetIdentity => {
                    "Identity fields are sent as shown. Needs +setid authority on the queue."
                }
                PutContext::SetAll => {
                    "All context fields are sent as shown. Needs +setall authority on the queue."
                }
            })
            .text_sm()
            .muted();
        });
        ui.row().w_fill().gap(8).children(|ui| {
            if ui.button("Reset to defaults").outline().small().clicked() {
                let data = std::mem::take(&mut self.data);
                let source = std::mem::take(&mut self.source);
                self.reset();
                self.set_data(data, source);
            }
            ui.text("Resets the MQMD only; the data is kept.")
                .text_sm()
                .muted();
        });
    }
}

fn section(ui: &mut Ui<'_>, title: &str, body: impl FnOnce(&mut Ui<'_>)) {
    ui.card().w_fill().p(14).gap(8).children(|ui| {
        ui.text(title).font_semibold();
        body(ui);
    });
}

fn field(ui: &mut Ui<'_>, label: &str, input: impl FnOnce(&mut Ui<'_>)) {
    ui.row().w_fill().gap(8).items_center().children(|ui| {
        ui.text(label).text_sm().w(120);
        input(ui);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dlh::Dlh;
    use crate::headers::Header;
    use crate::rfh2::Rfh2;
    use crate::rfh2_edit::FolderEdit;

    fn browsed(data: &[u8], length: usize) -> MessageInfo {
        MessageInfo {
            position: 1,
            md: Mqmd {
                msg_id: [7; 24],
                correl_id: [8; 24],
                format: "MQSTR".into(),
                ..Mqmd::default()
            },
            length,
            data: data.to_vec(),
            properties: Vec::new(),
            note: None,
        }
    }

    #[test]
    fn loading_a_message_fills_md_text_and_ids() {
        let mut e = Editor::default();
        e.load_message(&browsed(b"hello", 5), "Q #1".into());
        assert_eq!(e.text, "hello");
        assert!(e.text_editable);
        assert_eq!(e.msg_id_text, "07".repeat(24));
        let req = e.put_request("Q").unwrap();
        assert_eq!(req.md.correl_id, [8; 24]);
        assert_eq!(req.data, b"hello");
    }

    #[test]
    fn text_edits_become_data() {
        let mut e = Editor {
            text: "über".into(),
            ..Editor::default()
        };
        e.apply_text_edit();
        assert_eq!(e.data, "über".as_bytes());
        assert_eq!(e.length, 5);
    }

    #[test]
    fn editing_ebcdic_text_keeps_nl() {
        let mut e = Editor::default();
        e.md.ccsid = 500;
        e.md.encoding = 785;
        e.set_data(vec![0x81, 0x15, 0x82], "test".into());
        e.refresh_text();
        e.text.push_str("\nc");
        e.apply_text_edit();
        assert_eq!(e.data, [0x81, 0x15, 0x82, 0x15, 0x83]);
    }

    #[test]
    fn binary_data_is_not_changed_by_the_text_view() {
        let mut e = Editor::default();
        e.set_data(vec![0xff, 0x00, b'a'], "file".into());
        assert!(!e.text_editable);
        e.apply_text_edit();
        assert_eq!(e.data, [0xff, 0x00, b'a']);
    }

    fn ebcdic_message() -> MessageInfo {
        let mut m = browsed(&[0xC8, 0x89, 0x40, 0x51], 4);
        m.md.ccsid = 500;
        m.md.encoding = 785;
        m
    }

    #[test]
    fn ebcdic_body_is_shown_and_edited_in_its_ccsid() {
        let mut e = Editor::default();
        e.load_message(&ebcdic_message(), "Q #1".into());
        assert_eq!((e.text.as_str(), e.text_editable), ("Hi é", true));
        assert!(e.hex_coding.is_some());
        e.text = "Hi è".into();
        e.apply_text_edit();
        assert_eq!(e.data, [0xC8, 0x89, 0x40, 0x54]);
        // A character 500 does not have: the data keeps the last text that fits.
        e.text = "Hi €".into();
        e.apply_text_edit();
        assert!(e.text_error.as_deref().unwrap().contains("U+20AC"));
        assert_eq!(e.data, [0xC8, 0x89, 0x40, 0x54]);
        assert!(e.convert_body(1208).unwrap_err().contains("Fix the text"));
    }

    #[test]
    fn changing_the_ccsid_reads_the_same_bytes_again() {
        let mut e = Editor::default();
        e.load_message(&ebcdic_message(), "Q #1".into());
        e.md.ccsid = 367;
        assert_ne!(e.body_coding(), e.text_coding);
        e.refresh_text();
        assert!(!e.text_editable);
        assert_eq!(e.data, [0xC8, 0x89, 0x40, 0x51]);
    }

    #[test]
    fn converting_the_body_relabels_it() {
        let mut e = Editor::default();
        e.load_message(&ebcdic_message(), "Q #1".into());
        let msg = e.convert_body(1208).unwrap();
        assert!(
            msg.contains("500 (EBCDIC International) to 1208 (UTF-8)"),
            "{msg}"
        );
        assert_eq!(e.data, "Hi é".as_bytes());
        assert_eq!((e.md.ccsid, e.text.as_str()), (1208, "Hi é"));
        // UTF-16 in the MQMD's byte order (785: big-endian).
        e.convert_body(1200).unwrap();
        assert_eq!(&e.data[..4], [0, b'H', 0, b'i']);
        assert!(e.convert_body(37).is_ok());
        assert_eq!(e.data, [0xC8, 0x89, 0x40, 0x51]);
        // With headers, the last header's CCSID describes the body.
        let (m, _) = chained();
        let mut e = Editor::default();
        e.load_message(&m, "Q #1".into());
        e.convert_body(500).unwrap();
        assert_eq!(e.body_next().ccsid, 500);
        assert_eq!(e.md.ccsid, m.md.ccsid);
        assert_eq!(e.data, [0x82, 0x96, 0x84, 0xA8]);
        assert!(e.convert_body(1051).unwrap_err().contains("1051"));
    }

    #[test]
    fn truncated_message_cannot_be_put_or_saved() {
        let mut e = Editor::default();
        e.load_message(&browsed(b"part", 100), "Q #1".into());
        assert!(e.put_request("Q").unwrap_err().contains("Get it"));
        assert!(
            e.save_file(Path::new("/nonexistent/x"))
                .unwrap_err()
                .contains("Get it")
        );
    }

    #[test]
    fn bad_ids_and_fields_block_the_put() {
        let mut e = Editor {
            correl_id_text: "XYZ".into(),
            ..Editor::default()
        };
        assert!(e.put_request("Q").unwrap_err().contains("CorrelId"));
        e.correl_id_text.clear();
        e.md.priority = 12;
        assert!(e.put_request("Q").unwrap_err().contains("Priority"));
    }

    #[test]
    fn file_round_trip_keeps_bytes_and_md() {
        let dir = std::env::temp_dir().join(format!("mqutil-editor-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("data.bin");
        let bytes: Vec<u8> = (0..=255).collect();
        std::fs::write(&path, &bytes).unwrap();

        let mut e = Editor::default();
        e.md.format = String::new();
        e.md.priority = 4;
        assert_eq!(e.load_file(&path).unwrap(), 256);
        assert_eq!(e.data, bytes);
        assert_eq!(e.md.priority, 4);
        assert_eq!(e.source, "File data.bin");

        let out = dir.join("out.bin");
        assert_eq!(e.save_file(&out).unwrap(), 256);
        assert_eq!(std::fs::read(&out).unwrap(), bytes);
        assert!(e.load_file(&dir.join("missing")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn dlh() -> Dlh {
        Dlh {
            reason: 2053,
            dest_q: "APP.IN".into(),
            ..Dlh::new("MQHRF2", 1208, 546)
        }
    }

    fn rfh() -> Rfh2 {
        Rfh2 {
            folders: vec!["<usr><k>v</k></usr>".into()],
            ..Rfh2::new("MQSTR", 1208, 546)
        }
    }

    /// A browsed message: MQMD format MQDEAD, then a DLH, an RFH2 and "body".
    fn chained() -> (MessageInfo, Vec<u8>) {
        let mut data = build_chain(&[Header::Dlh(dlh()), Header::Rfh2(rfh())], 546, 1208).unwrap();
        data.extend_from_slice(b"body");
        let mut m = browsed(&data, data.len());
        m.md.format = "MQDEAD".into();
        (m, data)
    }

    #[test]
    fn headers_are_split_off_on_load_and_rebuilt_on_put() {
        let (m, data) = chained();
        let mut e = Editor::default();
        e.load_message(&m, "Q #1".into());
        assert_eq!(e.data, b"body");
        assert_eq!(e.length, 4);
        assert_eq!(e.headers.len(), 2);
        assert!(matches!(&e.headers[0], HeaderEdit::Dlh(d) if d.reason == 2053));
        let HeaderEdit::Rfh2(r) = &e.headers[1] else {
            panic!()
        };
        assert!(matches!(&r.folders[0], FolderEdit::Fields(f) if f.fields[0].value == "v"));
        assert_eq!(e.body_next().format, "MQSTR");
        let req = e.put_request("Q").unwrap();
        assert_eq!(req.data, data);
        assert_eq!(req.md.format, "MQDEAD");
    }

    #[test]
    fn unreadable_header_shows_the_data_from_there() {
        let mut data = build_chain(&[Header::Dlh(dlh())], 546, 1208).unwrap();
        data.extend_from_slice(b"not an rfh2 header at all, but long enough");
        let mut m = browsed(&data, data.len());
        m.md.format = "MQDEAD".into();
        let mut e = Editor::default();
        e.load_message(&m, "Q #1".into());
        assert_eq!(e.headers.len(), 1);
        assert!(e.header_note.as_ref().unwrap().contains("MQHRF2"));
        assert!(e.data.starts_with(b"not an rfh2"));
        // Put sends it back unchanged.
        assert_eq!(e.put_request("Q").unwrap().data, data);
    }

    #[test]
    fn adding_and_removing_headers_keeps_the_body_description() {
        let mut e = Editor::default();
        e.md.ccsid = 819;
        e.insert_header(0, HeaderEdit::new_rfh2());
        assert_eq!((e.md.format.as_str(), e.md.ccsid), ("MQHRF2", 1208));
        assert_eq!(
            e.body_next(),
            Next {
                format: "MQSTR".into(),
                ccsid: 819,
                encoding: 546
            }
        );
        e.insert_header(0, HeaderEdit::new_dlh());
        assert_eq!(e.md.format, "MQDEAD");
        assert_eq!(e.headers[0].next().format, "MQHRF2");
        assert_eq!(e.body_next().format, "MQSTR");
        let req = e.put_request("Q").unwrap();
        let chain = parse_chain(&req.data, &req.md.format, req.md.encoding, req.md.ccsid);
        assert_eq!(chain.headers.len(), 2);
        assert_eq!(chain.headers[1].next().ccsid, 819);

        e.move_header_up(1);
        assert_eq!(e.md.format, "MQHRF2");
        assert_eq!(e.headers[0].next().format, "MQDEAD");
        assert_eq!(e.body_next().format, "MQSTR");

        e.remove_header(0);
        e.remove_header(0);
        assert_eq!((e.md.format.as_str(), e.md.ccsid), ("MQSTR", 819));
    }

    #[test]
    fn reroute_removes_the_dlh_and_names_the_queue() {
        let (m, _) = chained();
        let mut e = Editor::default();
        e.load_message(&m, "DLQ #1".into());
        let (message, queue) = e.header_action(HeaderAction::Reroute(0));
        assert_eq!(queue.as_deref(), Some("APP.IN"));
        assert!(message.contains("MQRC_Q_FULL"), "{message}");
        assert_eq!(e.md.format, "MQHRF2");
        assert_eq!(e.headers.len(), 1);
    }

    #[test]
    fn file_with_headers_round_trips() {
        let dir = std::env::temp_dir().join(format!("mqutil-headers-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("m.bin");
        let (m, _) = chained();
        let mut e = Editor::default();
        e.load_message(&m, "x".into());
        e.save_file(&path).unwrap();
        let mut f = Editor::default();
        f.load_file(&path).unwrap();
        assert_eq!(f.data, b"body");
        assert_eq!(f.headers, e.headers);
        assert_eq!(f.md.format, "MQDEAD");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn group_fields_go_with_the_put() {
        let mut e = Editor {
            group_id_text: "AB".repeat(24),
            ..Editor::default()
        };
        e.md.msg_seq_number = 3;
        e.md.set_msg_flag(0x08, true);
        let req = e.put_request("Q").unwrap();
        assert_eq!(req.md.group_id, [0xAB; 24]);
        assert_eq!((req.md.msg_seq_number, req.md.msg_flags), (3, 0x08));
        e.group_id_text = "XY".into();
        assert!(e.put_request("Q").unwrap_err().contains("GroupId"));
    }

    #[test]
    fn properties_go_with_the_put() {
        let mut e = Editor::default();
        e.properties.push(Property {
            name: "n".into(),
            kind: crate::props::PropKind::Int32,
            value: "5".into(),
        });
        let req = e.put_request("Q").unwrap();
        assert_eq!(
            req.properties,
            vec![("n".to_string(), crate::props::PropValue::Int32(5))]
        );
        e.properties[0].value = "x".into();
        assert!(e.put_request("Q").is_err());
    }

    #[test]
    fn put_done_shows_new_msg_id() {
        let mut e = Editor::default();
        e.put_done([0xAB; 24]);
        assert_eq!(e.msg_id_text, "AB".repeat(24));
    }
}
