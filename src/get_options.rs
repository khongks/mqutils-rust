//! The get options: match fields, and group and segment options. The match fields are typed as
//! hex and kept for the session; the group options are saved in the settings.

use cpui::Ui;

use crate::model::{GroupOptions, Match, hex};
use crate::mqmd::{Mqmd, parse_hex_id};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GetOptionsForm {
    pub msg_id: String,
    pub correl_id: String,
    pub group_id: String,
    pub match_seq: bool,
    pub seq: i32,
    /// The options card is shown.
    pub open: bool,
}

/// An identifier typed as hex: empty matches any value.
fn id(name: &str, text: &str) -> Result<Option<[u8; 24]>, String> {
    if text.trim().is_empty() {
        Ok(None)
    } else {
        parse_hex_id(name, text).map(Some)
    }
}

impl GetOptionsForm {
    pub fn matching(&self) -> Result<Match, String> {
        Ok(Match {
            msg_id: id("Match MsgId", &self.msg_id)?,
            correl_id: id("Match CorrelId", &self.correl_id)?,
            group_id: id("Match GroupId", &self.group_id)?,
            msg_seq_number: self.match_seq.then_some(self.seq.max(1)),
        })
    }

    /// The card with the match fields and the group options. `md` is the message in the editor,
    /// for the "From MQMD" buttons. Returns true when a saved option changed.
    pub fn ui(&mut self, ui: &mut Ui<'_>, group: &mut GroupOptions, md: &Mqmd) -> bool {
        let mut changed = false;
        ui.card().w_fill().p(14).gap(10).children(|ui| {
            ui.row().w_fill().items_center().children(|ui| {
                ui.text("Match").font_semibold();
                ui.spacer();
                ui.text("Get and Browse return only messages with these values. Empty matches any.")
                    .text_sm()
                    .muted();
            });
            let fields: [(&str, &mut String, [u8; 24]); 3] = [
                ("MsgId", &mut self.msg_id, md.msg_id),
                ("CorrelId", &mut self.correl_id, md.correl_id),
                ("GroupId", &mut self.group_id, md.group_id),
            ];
            for (name, text, from) in fields {
                ui.key(name, |ui| {
                    ui.row().w_fill().gap(8).items_center().children(|ui| {
                        ui.text(name).text_sm().w(110);
                        ui.text_input(text)
                            .placeholder("Any (hex, 24 bytes)")
                            .w_fill();
                        if ui
                            .button("From MQMD")
                            .outline()
                            .small()
                            .tooltip("Use the value in the MQMD tab: the loaded message's.")
                            .clicked()
                        {
                            *text = hex(&from);
                        }
                        if ui.button("Clear").ghost().small().clicked() {
                            text.clear();
                        }
                    });
                });
            }
            ui.row().w_fill().gap(8).items_center().children(|ui| {
                ui.text("MsgSeqNumber").text_sm().w(110);
                ui.checkbox(&mut self.match_seq, "Match");
                if self.match_seq {
                    ui.number_input(&mut self.seq, 1..=999_999_999).w(140);
                }
                ui.spacer();
                if ui.button("Clear all").ghost().small().clicked() {
                    *self = GetOptionsForm {
                        open: true,
                        ..GetOptionsForm::default()
                    };
                }
            });
            ui.separator();
            ui.text("Groups and segments").font_semibold();
            ui.row().w_fill().flex_wrap().gap(16).children(|ui| {
                changed |= ui
                    .checkbox(&mut group.logical_order, "Logical order")
                    .tooltip("A group's messages, and a message's segments, in their order (MQGMO_LOGICAL_ORDER). Gets keep the queue open between them so MQ remembers the place.")
                    .changed();
                changed |= ui
                    .checkbox(&mut group.all_msgs_available, "All messages in group available")
                    .tooltip("Return a group's messages only once all of them are on the queue (MQGMO_ALL_MSGS_AVAILABLE).")
                    .changed();
                changed |= ui
                    .checkbox(&mut group.all_segments_available, "All segments available")
                    .tooltip("Return a segmented message only once all its segments are on the queue (MQGMO_ALL_SEGMENTS_AVAILABLE).")
                    .changed();
                changed |= ui
                    .checkbox(&mut group.complete_msg, "Complete message")
                    .tooltip("Join a segmented message's segments into one message (MQGMO_COMPLETE_MSG).")
                    .changed();
            });
            ui.text("These apply to Get and Browse. Get selected (in the browse list) gets that one message by its MsgId and ignores them.")
                .text_sm()
                .muted();
        });
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_fields_match_anything() {
        assert!(GetOptionsForm::default().matching().unwrap().is_any());
    }

    #[test]
    fn typed_fields_become_the_match() {
        let f = GetOptionsForm {
            correl_id: "41 42".into(),
            match_seq: true,
            seq: 0,
            ..GetOptionsForm::default()
        };
        let m = f.matching().unwrap();
        let mut want = [0u8; 24];
        want[..2].copy_from_slice(b"AB");
        assert_eq!(m.correl_id, Some(want));
        assert_eq!((m.msg_id, m.group_id), (None, None));
        // MsgSeqNumber starts at 1.
        assert_eq!(m.msg_seq_number, Some(1));
    }

    #[test]
    fn bad_hex_names_the_field() {
        let f = GetOptionsForm {
            group_id: "XYZ".into(),
            ..GetOptionsForm::default()
        };
        assert!(f.matching().unwrap_err().contains("Match GroupId"));
    }
}
