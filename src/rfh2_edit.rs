//! The RFH2 tab: the header fields and its folders. A flat folder (one whose elements each hold a
//! value) is edited as a form when MQ defines it (mcd, jms, psc) and as name/type/value fields
//! otherwise (usr); any other folder is edited as XML.

use cpui::Ui;

use crate::props::{PropKind, Property};
use crate::rfh2::{
    FIELD_TYPES, Field, FlatFolder, Rfh2, flat_to_xml, folder_name, parse_flat, validate_name,
};
use crate::rfh2_forms::{self, Form, Kind, Spec};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FolderEdit {
    Fields(FlatFolder),
    Xml(String),
}

impl FolderEdit {
    fn from_xml(xml: &str) -> Self {
        match parse_flat(xml) {
            Some(flat) => FolderEdit::Fields(flat),
            None => FolderEdit::Xml(xml.to_string()),
        }
    }

    pub fn name(&self) -> String {
        match self {
            FolderEdit::Fields(f) => f.name.clone(),
            FolderEdit::Xml(xml) => folder_name(xml),
        }
    }

    fn to_xml(&self) -> Result<String, String> {
        match self {
            FolderEdit::Xml(xml) => {
                let xml = xml.trim();
                if !xml.starts_with('<') || !xml.ends_with('>') {
                    return Err(format!(
                        "Folder '{}' must be one XML element, like <usr>…</usr>.",
                        folder_name(xml)
                    ));
                }
                Ok(xml.to_string())
            }
            FolderEdit::Fields(flat) => {
                validate_name("Folder name", &flat.name)?;
                for f in &flat.fields {
                    validate_name(&format!("In folder '{}', field name", flat.name), &f.name)?;
                    check_field(&flat.name, f)?;
                }
                if let Some(form) = rfh2_forms::form(&flat.name) {
                    form.check(flat)?;
                }
                Ok(flat_to_xml(flat))
            }
        }
    }
}

/// Checks a typed field's value as MQ would read it.
fn check_field(folder: &str, f: &Field) -> Result<(), String> {
    let kind = match f.dt.as_str() {
        "boolean" => PropKind::Boolean,
        "i1" => PropKind::Int8,
        "i2" => PropKind::Int16,
        "i4" | "int" => PropKind::Int32,
        "i8" => PropKind::Int64,
        "r4" => PropKind::Float32,
        "r8" => PropKind::Float64,
        "bin.hex" => PropKind::Bytes,
        _ => return Ok(()),
    };
    // MQ writes booleans in RFH2 as 0 and 1 as well as true and false.
    let name = format!("{folder}.{}", f.name);
    Property {
        name,
        kind,
        value: f.value.clone(),
    }
    .to_value()
    .map(|_| ())
}

/// The editable header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rfh2Edit {
    pub encoding: i32,
    pub ccsid: i32,
    pub format: String,
    pub flags: i32,
    pub name_value_ccsid: i32,
    pub folders: Vec<FolderEdit>,
}

/// Folder CCSIDs offered. MQ only reads RFH2 folders in Unicode (it returns
/// MQRC_SOURCE_CCSID_ERROR for others); UTF-16 is in the header's byte order. Other values in a
/// loaded header are kept and read, and labelled.
const NAME_VALUE_CCSIDS: [(i32, &str); 4] = [
    (1208, "1208 (UTF-8)"),
    (1200, "1200 (UTF-16)"),
    (13488, "13488 (UCS-2)"),
    (17584, "17584 (UCS-2)"),
];

/// Folders offered by "Add folder".
const NEW_FOLDERS: [(&str, &str); 4] = [
    ("usr", "<usr></usr>"),
    ("mcd", "<mcd><Msd>jms_text</Msd></mcd>"),
    ("jms", "<jms><Dst>queue:///DEV.QUEUE.1</Dst></jms>"),
    (
        "psc",
        "<psc><Command>Publish</Command><Topic>dev/test</Topic></psc>",
    ),
];

impl Rfh2Edit {
    pub fn from_rfh2(rfh: &Rfh2) -> Self {
        Rfh2Edit {
            encoding: rfh.encoding,
            ccsid: rfh.ccsid,
            format: rfh.format.clone(),
            flags: rfh.flags,
            name_value_ccsid: rfh.name_value_ccsid,
            folders: rfh
                .folders
                .iter()
                .map(|x| FolderEdit::from_xml(x))
                .collect(),
        }
    }

    pub fn to_rfh2(&self) -> Result<Rfh2, String> {
        Ok(Rfh2 {
            encoding: self.encoding,
            ccsid: self.ccsid,
            format: self.format.trim().to_string(),
            flags: self.flags,
            name_value_ccsid: self.name_value_ccsid,
            folders: self
                .folders
                .iter()
                .map(FolderEdit::to_xml)
                .collect::<Result<_, _>>()?,
        })
    }

    /// The header's own fields and its folders. Format, CCSID and encoding of what follows are
    /// shown by the header chain.
    pub fn ui(&mut self, ui: &mut Ui<'_>) {
        let mut ccsids: Vec<(i32, String)> = NAME_VALUE_CCSIDS
            .iter()
            .map(|(v, n)| (*v, (*n).to_string()))
            .collect();
        if !ccsids.iter().any(|(v, _)| *v == self.name_value_ccsid) {
            ccsids.push((
                self.name_value_ccsid,
                format!("{} (MQ does not convert it)", self.name_value_ccsid),
            ));
        }
        ui.row().w_fill().gap(12).items_center().children(|ui| {
            ui.text("Flags").text_sm().w(120);
            ui.number_input(&mut self.flags, i32::MIN..=i32::MAX).w(110);
            ui.text("Folder CCSID").text_sm();
            ui.select(&mut self.name_value_ccsid, &ccsids).w(200);
        });

        let mut remove = None;
        let mut toggle = None;
        for (i, folder) in self.folders.iter_mut().enumerate() {
            ui.key(("folder", i), |ui| {
                ui.column()
                    .w_fill()
                    .p(12)
                    .gap(8)
                    .bordered()
                    .rounded_md()
                    .children(|ui| {
                        ui.row().w_fill().gap(8).items_center().children(|ui| {
                            ui.text(format_args!("<{}>", folder.name()))
                                .font_semibold()
                                .mono();
                            ui.spacer();
                            match folder {
                                FolderEdit::Fields(_) => {
                                    if ui.button("Edit as XML").outline().small().clicked() {
                                        toggle = Some(i);
                                    }
                                }
                                FolderEdit::Xml(xml) => {
                                    let flat = parse_flat(xml).is_some();
                                    if ui
                                        .button("Edit as fields")
                                        .outline()
                                        .small()
                                        .disabled(!flat)
                                        .clicked()
                                    {
                                        toggle = Some(i);
                                    }
                                }
                            }
                            if ui.button("Remove folder").ghost().small().clicked() {
                                remove = Some(i);
                            }
                        });
                        match folder {
                            FolderEdit::Fields(flat) => match rfh2_forms::form(&flat.name) {
                                Some(form) => form_ui(ui, form, flat),
                                None => fields_ui(ui, flat, None),
                            },
                            FolderEdit::Xml(xml) => {
                                ui.textarea(xml).multiline(4).w_fill();
                            }
                        }
                    });
            });
        }
        if let Some(i) = remove {
            self.folders.remove(i);
        }
        if let Some(i) = toggle {
            let folder = &mut self.folders[i];
            *folder = match folder {
                FolderEdit::Fields(flat) => FolderEdit::Xml(flat_to_xml(flat)),
                FolderEdit::Xml(xml) => FolderEdit::from_xml(xml),
            };
        }
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            ui.text("Add folder").text_sm();
            for (name, xml) in NEW_FOLDERS {
                if ui.button(name).outline().small().clicked() {
                    self.folders.push(FolderEdit::from_xml(xml));
                }
            }
            if ui.button("Other (XML)").outline().small().clicked() {
                self.folders
                    .push(FolderEdit::Xml("<folder></folder>".into()));
            }
        });
    }
}

/// A folder MQ defines, as a form; fields the form doesn't know are listed after it.
fn form_ui(ui: &mut Ui<'_>, form: &Form, flat: &mut FlatFolder) {
    ui.text(form.about).text_sm().muted();
    for spec in form.specs {
        if !form.shows(spec, flat) {
            continue;
        }
        ui.key(("spec", spec.name), |ui| spec_ui(ui, form, spec, flat));
    }
    if flat.fields.iter().any(|f| !form.knows(&f.name)) {
        ui.separator();
        ui.text("Other fields").font_semibold().text_sm();
    }
    fields_ui(ui, flat, Some(form));
}

fn label(ui: &mut Ui<'_>, spec: &Spec) {
    ui.text(spec.label).text_sm().w(160);
}

fn help(ui: &mut Ui<'_>, spec: &Spec) {
    if !spec.help.is_empty() {
        ui.text(spec.help).text_sm().muted();
    }
}

/// One field of a form. Edits replace the field's elements in the folder.
fn spec_ui(ui: &mut Ui<'_>, form: &Form, spec: &Spec, flat: &mut FlatFolder) {
    let mut set = None;
    match spec.kind {
        Kind::Text | Kind::Number { .. } => {
            let mut v = rfh2_forms::value(flat, spec.name);
            ui.row().w_fill().gap(8).items_center().children(|ui| {
                label(ui, spec);
                let input = ui.text_input(&mut v).placeholder("Not set");
                let input = if spec.kind == Kind::Text {
                    input.w(320)
                } else {
                    input.w(160)
                };
                if input.changed() {
                    set = Some(v.clone());
                }
                help(ui, spec);
            });
        }
        Kind::Millis { zero } => {
            let mut v = rfh2_forms::value(flat, spec.name);
            ui.row().w_fill().gap(8).items_center().children(|ui| {
                label(ui, spec);
                if ui
                    .text_input(&mut v)
                    .placeholder("Not set")
                    .w(160)
                    .changed()
                {
                    set = Some(v.clone());
                }
                if ui.button("Now").outline().small().clicked() {
                    set = Some(rfh2_forms::now_millis().to_string());
                }
                match v.trim().parse::<i64>() {
                    Ok(0) if !zero.is_empty() => {
                        ui.text(zero).text_sm().mono();
                    }
                    Ok(ms) => {
                        ui.text(rfh2_forms::format_millis(ms)).text_sm().mono();
                    }
                    Err(_) => {}
                }
                help(ui, spec);
            });
        }
        Kind::Choice(choices) => {
            let mut v = rfh2_forms::value(flat, spec.name);
            let mut options: Vec<(String, String)> = vec![(String::new(), "Not set".into())];
            options.extend(choices.iter().map(|(v, n)| (v.to_string(), n.to_string())));
            if !options.iter().any(|(o, _)| *o == v) {
                options.push((v.clone(), v.clone()));
            }
            ui.row().w_fill().gap(8).items_center().children(|ui| {
                label(ui, spec);
                if ui.select(&mut v, &options).w(320).changed() {
                    set = Some(v.clone());
                }
                help(ui, spec);
            });
        }
        Kind::Options(choices) => {
            let mut chosen = rfh2_forms::values(flat, spec.name);
            let mut options: Vec<(String, String)> = choices
                .iter()
                .map(|(v, n)| (v.to_string(), n.to_string()))
                .collect();
            for v in &chosen {
                if !options.iter().any(|(o, _)| o == v) {
                    options.push((v.clone(), v.clone()));
                }
            }
            ui.row().w_fill().gap(8).items_center().children(|ui| {
                label(ui, spec);
                if ui
                    .multi_combobox(&mut chosen, &options)
                    .placeholder("None chosen")
                    .w(480)
                    .changed()
                {
                    rfh2_forms::set_values(form, flat, spec, &chosen);
                }
                help(ui, spec);
            });
        }
        Kind::Texts => {
            let mut texts = rfh2_forms::values(flat, spec.name);
            let mut changed = false;
            let mut remove = None;
            for (i, text) in texts.iter_mut().enumerate() {
                ui.key(i, |ui| {
                    ui.row().w_fill().gap(8).items_center().children(|ui| {
                        if i == 0 {
                            label(ui, spec);
                        } else {
                            ui.text("").w(160);
                        }
                        changed |= ui.text_input(text).placeholder("Topic").w(320).changed();
                        if ui.button("Remove").ghost().small().clicked() {
                            remove = Some(i);
                        }
                        if i == 0 {
                            help(ui, spec);
                        }
                    });
                });
            }
            ui.row().w_fill().gap(8).items_center().children(|ui| {
                if texts.is_empty() {
                    label(ui, spec);
                } else {
                    ui.text("").w(160);
                }
                if ui.button("Add").outline().small().clicked() {
                    texts.push(String::new());
                    changed = true;
                }
                if texts.is_empty() {
                    help(ui, spec);
                }
            });
            if let Some(i) = remove {
                texts.remove(i);
                changed = true;
            }
            if changed {
                rfh2_forms::set_values(form, flat, spec, &texts);
            }
        }
    }
    if let Some(v) = set {
        let values = if v.is_empty() { vec![] } else { vec![v] };
        rfh2_forms::set_values(form, flat, spec, &values);
    }
}

/// The folder's fields as name, type and value. With a form, only the fields it doesn't know,
/// and the folder keeps its name.
fn fields_ui(ui: &mut Ui<'_>, flat: &mut FlatFolder, form: Option<&Form>) {
    if form.is_none() {
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            ui.text("Folder name").text_sm().w(120);
            ui.text_input(&mut flat.name).w(200);
        });
    }
    let mut remove = None;
    for (i, f) in flat.fields.iter_mut().enumerate() {
        if form.is_some_and(|form| form.knows(&f.name)) {
            continue;
        }
        let mut types: Vec<(String, String)> = FIELD_TYPES
            .iter()
            .map(|(v, n)| (v.to_string(), n.to_string()))
            .collect();
        if !types.iter().any(|(v, _)| *v == f.dt) {
            types.push((f.dt.clone(), f.dt.clone()));
        }
        ui.key(("field", i), |ui| {
            ui.row().w_fill().gap(8).items_center().children(|ui| {
                ui.text_input(&mut f.name).placeholder("Name").w(200);
                ui.select(&mut f.dt, &types).w(160);
                ui.text_input(&mut f.value).placeholder("Value").w_fill();
                if ui.button("Remove").ghost().small().clicked() {
                    remove = Some(i);
                }
            });
        });
    }
    if let Some(i) = remove {
        flat.fields.remove(i);
    }
    if flat.fields.is_empty() && form.is_none() {
        ui.text("No fields.").text_sm().muted();
    }
    let add = if form.is_some() {
        "Add other field"
    } else {
        "Add field"
    };
    if ui.button(add).outline().small().clicked() {
        flat.fields.push(Field {
            name: format!("field{}", flat.fields.len() + 1),
            ..Field::default()
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flat_folders_become_fields_and_others_xml() {
        let rfh = Rfh2 {
            folders: vec![
                "<usr><a dt='i4'>1</a><b>x</b></usr>".into(),
                "<grp><g><h>1</h></g></grp>".into(),
            ],
            ..Rfh2::new("MQSTR", 1208, 273)
        };
        let edit = Rfh2Edit::from_rfh2(&rfh);
        assert!(matches!(&edit.folders[0], FolderEdit::Fields(f) if f.fields.len() == 2));
        assert!(matches!(&edit.folders[1], FolderEdit::Xml(_)));
        assert_eq!(edit.folders[1].name(), "grp");
        assert_eq!(edit.to_rfh2().unwrap(), rfh);
    }

    #[test]
    fn bad_names_and_values_are_caught() {
        let mut edit = Rfh2Edit::from_rfh2(&Rfh2 {
            folders: vec!["<usr><a dt='i4'>1</a></usr>".into()],
            ..Rfh2::new("MQSTR", 1208, 273)
        });
        let FolderEdit::Fields(flat) = &mut edit.folders[0] else {
            panic!()
        };
        flat.fields[0].value = "x".into();
        assert!(edit.to_rfh2().unwrap_err().contains("usr.a"));
        let FolderEdit::Fields(flat) = &mut edit.folders[0] else {
            panic!()
        };
        flat.fields[0].value = "2".into();
        flat.fields[0].name = "a b".into();
        assert!(edit.to_rfh2().unwrap_err().contains("not a valid XML name"));
        edit.folders[0] = FolderEdit::Xml("not xml".into());
        assert!(edit.to_rfh2().is_err());
    }
}
