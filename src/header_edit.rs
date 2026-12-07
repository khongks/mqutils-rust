//! The Headers tab: the chain of headers between the MQMD and the body, each in its own card.

use cpui::Ui;

use crate::dlh::{Dlh, REASONS, reason_name};
use crate::fixed::{CIH, Choices, Fixed, IIH, Kind, Value};
use crate::headers::{Header, Next};
use crate::rfh1::Rfh1;
use crate::rfh2::Rfh2;
use crate::rfh2_edit::Rfh2Edit;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HeaderEdit {
    Dlh(Dlh),
    Rfh2(Rfh2Edit),
    Rfh1(Rfh1),
    /// CIH or IIH.
    Fixed(Fixed),
}

/// What a header card asks the editor to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HeaderAction {
    Remove(usize),
    /// Remove the dead-letter header at this index and put to its destination.
    Reroute(usize),
    MoveUp(usize),
}

impl HeaderEdit {
    pub fn from_header(h: &Header) -> Self {
        match h {
            Header::Dlh(d) => HeaderEdit::Dlh(d.clone()),
            Header::Rfh2(r) => HeaderEdit::Rfh2(Rfh2Edit::from_rfh2(r)),
            Header::Rfh1(r) => HeaderEdit::Rfh1(r.clone()),
            Header::Fixed(f) => HeaderEdit::Fixed(f.clone()),
        }
    }

    pub fn to_header(&self) -> Result<Header, String> {
        Ok(match self {
            HeaderEdit::Dlh(d) => Header::Dlh(d.clone()),
            HeaderEdit::Rfh2(r) => Header::Rfh2(r.to_rfh2()?),
            HeaderEdit::Rfh1(r) => Header::Rfh1(r.clone()),
            HeaderEdit::Fixed(f) => Header::Fixed(f.clone()),
        })
    }

    pub fn new_dlh() -> Self {
        HeaderEdit::Dlh(Dlh::new("", 1208, crate::mqmd::MQENC_NATIVE))
    }

    pub fn new_rfh2() -> Self {
        let mut rfh = Rfh2::new("", 1208, crate::mqmd::MQENC_NATIVE);
        rfh.folders.push("<usr></usr>".into());
        HeaderEdit::Rfh2(Rfh2Edit::from_rfh2(&rfh))
    }

    pub fn new_rfh1() -> Self {
        HeaderEdit::Rfh1(Rfh1::new("", 1208, crate::mqmd::MQENC_NATIVE))
    }

    pub fn new_cih() -> Self {
        HeaderEdit::Fixed(Fixed::new(&CIH, "", 1208, crate::mqmd::MQENC_NATIVE))
    }

    pub fn new_iih() -> Self {
        HeaderEdit::Fixed(Fixed::new(&IIH, "", 1208, crate::mqmd::MQENC_NATIVE))
    }

    pub fn format_name(&self) -> &'static str {
        match self {
            HeaderEdit::Dlh(_) => crate::dlh::MQFMT_DEAD_LETTER_HEADER,
            HeaderEdit::Rfh2(_) => crate::rfh2::MQFMT_RF_HEADER_2,
            HeaderEdit::Rfh1(_) => crate::rfh1::MQFMT_RF_HEADER,
            HeaderEdit::Fixed(f) => f.layout.format,
        }
    }

    fn title(&self) -> &'static str {
        match self {
            HeaderEdit::Dlh(_) => "Dead-letter header (MQDLH)",
            HeaderEdit::Rfh2(_) => "Rules and formatting header (MQRFH2)",
            HeaderEdit::Rfh1(_) => "Rules and formatting header, version 1 (MQRFH)",
            HeaderEdit::Fixed(f) => f.layout.title,
        }
    }

    fn next_mut(&mut self) -> (&mut String, &mut i32, &mut i32) {
        match self {
            HeaderEdit::Dlh(h) => (&mut h.format, &mut h.ccsid, &mut h.encoding),
            HeaderEdit::Rfh2(h) => (&mut h.format, &mut h.ccsid, &mut h.encoding),
            HeaderEdit::Rfh1(h) => (&mut h.format, &mut h.ccsid, &mut h.encoding),
            HeaderEdit::Fixed(f) => f.next_mut(),
        }
    }

    pub fn next(&self) -> Next {
        let mut copy = self.clone();
        let (format, ccsid, encoding) = copy.next_mut();
        Next {
            format: format.trim().to_string(),
            ccsid: *ccsid,
            encoding: *encoding,
        }
    }

    pub fn set_next(&mut self, next: &Next) {
        let (format, ccsid, encoding) = self.next_mut();
        *format = next.format.clone();
        *ccsid = next.ccsid;
        *encoding = next.encoding;
    }

    /// One header's card. `last` is true for the header before the body, whose format the user
    /// sets; the others name the next header.
    pub fn ui(
        &mut self,
        ui: &mut Ui<'_>,
        index: usize,
        last: bool,
        action: &mut Option<HeaderAction>,
    ) {
        let title = self.title();
        let is_dlh = matches!(self, HeaderEdit::Dlh(_));
        ui.card().w_fill().p(14).gap(8).children(|ui| {
            ui.row().w_fill().gap(8).items_center().children(|ui| {
                ui.badge(index + 1);
                ui.text(title).font_semibold();
                ui.spacer();
                if is_dlh && ui.button("Remove and re-route").outline().small().clicked() {
                    *action = Some(HeaderAction::Reroute(index));
                }
                if index > 0 && ui.button("Move up").ghost().small().clicked() {
                    *action = Some(HeaderAction::MoveUp(index));
                }
                if ui.button("Remove").ghost().small().clicked() {
                    *action = Some(HeaderAction::Remove(index));
                }
            });
            match self {
                HeaderEdit::Dlh(d) => dlh_ui(ui, d),
                HeaderEdit::Rfh2(r) => r.ui(ui),
                HeaderEdit::Rfh1(r) => rfh1_ui(ui, r),
                HeaderEdit::Fixed(f) => fixed_ui(ui, f),
            }
            let (format, ccsid, encoding) = self.next_mut();
            ui.row().w_fill().gap(12).items_center().children(|ui| {
                ui.text(if last { "Body" } else { "Next header" })
                    .text_sm()
                    .font_medium()
                    .w(120);
                ui.text("Format").text_sm();
                ui.text_input(format)
                    .placeholder("MQSTR")
                    .disabled(!last)
                    .w(110);
                ui.text("CCSID").text_sm();
                ui.number_input(ccsid, -3..=65535).w(110);
                ui.text("Encoding").text_sm();
                ui.number_input(encoding, 0..=i32::MAX).w(110);
            });
        });
    }
}

fn row(ui: &mut Ui<'_>, label: &str, input: impl FnOnce(&mut Ui<'_>)) {
    ui.row().w_fill().gap(8).items_center().children(|ui| {
        ui.text(label).text_sm().w(120);
        input(ui);
    });
}

fn rfh1_ui(ui: &mut Ui<'_>, r: &mut Rfh1) {
    row(ui, "Flags", |ui| {
        ui.number_input(&mut r.flags, i32::MIN..=i32::MAX).w(140);
    });
    ui.text("Name/value string").text_sm();
    ui.textarea(&mut r.name_values)
        .placeholder("MQPSCommand Publish MQPSTopic Stock/IBM")
        .multiline(3)
        .w_fill();
}

/// The fields shown for a CIH or IIH: all but the Version/StrucLength/next-format fields, which
/// have their own controls, and the reserved ones.
fn shown(f: &Fixed) -> Vec<usize> {
    const OWN_CONTROLS: [&str; 5] = [
        "Version",
        "StrucLength",
        "Encoding",
        "CodedCharSetId",
        "Format",
    ];
    f.fields()
        .filter(|(_, d)| !d.hidden && !OWN_CONTROLS.contains(&d.name))
        .map(|(i, _)| i)
        .collect()
}

fn fixed_ui(ui: &mut Ui<'_>, f: &mut Fixed) {
    if f.layout.versions.len() > 1 {
        let versions: Vec<(i32, String)> = f
            .layout
            .versions
            .iter()
            .map(|v| (*v, format!("Version {v}")))
            .collect();
        let mut version = f.version();
        let len = f.len();
        row(ui, "Version", |ui| {
            ui.select(&mut version, &versions).w(160);
            ui.text(format_args!("{len} bytes")).text_sm().muted();
        });
        f.set_int("Version", version);
    }
    let fields = shown(f);
    let half = fields.len().div_ceil(2);
    let layout = f.layout;
    ui.row().w_fill().gap(12).items_start().children(|ui| {
        for part in [&fields[..half], &fields[half..]] {
            ui.column().w_fill().gap(8).children(|ui| {
                for &i in part {
                    let def = &layout.fields[i];
                    ui.key(def.name, |ui| {
                        row(ui, def.name, |ui| {
                            field_input(ui, def.kind, def.choices, &mut f.values[i])
                        });
                    });
                }
            });
        }
    });
}

fn field_input(ui: &mut Ui<'_>, kind: Kind, choices: Choices, value: &mut Value) {
    match (value, choices) {
        (Value::Int(v), Choices::Int(named)) => {
            let mut options: Vec<(i32, String)> =
                named.iter().map(|(n, l)| (*n, (*l).to_string())).collect();
            if !options.iter().any(|(n, _)| n == v) {
                options.push((*v, format!("{v} (other)")));
            }
            ui.select(v, &options).w_fill();
        }
        (Value::Int(v), _) => {
            ui.number_input(v, i32::MIN..=i32::MAX).w_fill();
        }
        (Value::Text(t), Choices::Text(named)) => {
            let mut options: Vec<(String, String)> = named
                .iter()
                .map(|(n, l)| ((*n).to_string(), (*l).to_string()))
                .collect();
            if !options.iter().any(|(n, _)| n == t) {
                options.push((t.clone(), format!("'{t}' (other)")));
            }
            ui.select(t, &options).w_fill();
        }
        (Value::Text(t), _) => {
            let hint = match kind {
                Kind::Bytes(n) => format!("{} hex digits", n * 2),
                Kind::Chars(n) => format!("Up to {n} characters"),
                Kind::Int => String::new(),
            };
            ui.text_input(t).placeholder(hint).w_fill();
        }
    }
}

fn dlh_ui(ui: &mut Ui<'_>, d: &mut Dlh) {
    let mut reasons: Vec<(i32, String)> = REASONS
        .iter()
        .map(|(r, n)| (*r, format!("{r} {n}")))
        .collect();
    if reason_name(d.reason).is_empty() {
        reasons.insert(0, (d.reason, format!("{} (other)", d.reason)));
    }
    row(ui, "Reason", |ui| {
        ui.select(&mut d.reason, &reasons).w(360);
        ui.number_input(&mut d.reason, i32::MIN..=i32::MAX).w(120);
    });
    row(ui, "Destination queue", |ui| {
        ui.text_input(&mut d.dest_q).w_fill();
    });
    row(ui, "Destination QMgr", |ui| {
        ui.text_input(&mut d.dest_qmgr).w_fill();
    });
    ui.row().w_fill().gap(12).items_start().children(|ui| {
        ui.column().w_fill().gap(8).children(|ui| {
            row(ui, "Put appl name", |ui| {
                ui.text_input(&mut d.put_appl_name).w_fill();
            });
            row(ui, "Put appl type", |ui| {
                ui.number_input(&mut d.put_appl_type, -1..=i32::MAX)
                    .w_fill();
            });
        });
        ui.column().w_fill().gap(8).children(|ui| {
            row(ui, "Put date", |ui| {
                ui.text_input(&mut d.put_date)
                    .placeholder("YYYYMMDD")
                    .w_fill();
            });
            row(ui, "Put time", |ui| {
                ui.text_input(&mut d.put_time)
                    .placeholder("HHMMSSTH (GMT)")
                    .w_fill();
            });
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_round_trip_to_headers() {
        let h = Header::Dlh(Dlh {
            reason: 2053,
            ..Dlh::new("MQSTR", 1208, 546)
        });
        assert_eq!(HeaderEdit::from_header(&h).to_header().unwrap(), h);
        let r = Header::Rfh2(Rfh2 {
            folders: vec!["<usr><a>1</a></usr>".into()],
            ..Rfh2::new("MQSTR", 1208, 546)
        });
        assert_eq!(HeaderEdit::from_header(&r).to_header().unwrap(), r);
    }

    #[test]
    fn next_is_shared_by_every_kind() {
        let n = Next {
            format: "MQSTR".into(),
            ccsid: 819,
            encoding: 273,
        };
        for mut h in [
            HeaderEdit::new_dlh(),
            HeaderEdit::new_rfh2(),
            HeaderEdit::new_rfh1(),
            HeaderEdit::new_cih(),
            HeaderEdit::new_iih(),
        ] {
            h.set_next(&n);
            assert_eq!(h.next(), n);
        }
    }
}
