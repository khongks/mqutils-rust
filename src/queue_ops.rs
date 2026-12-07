//! The whole-queue operations' dialogs: empty a queue, copy or move its messages to another
//! queue, save them to a file and load a file onto a queue. The files are in the format of IBM
//! MQ's `dmpmqmsg` ([`crate::dump`]).

use std::path::PathBuf;

use cpui::{FileDialog, Ui};

use crate::dump::DataStyle;
use crate::model::{Transfer, validate_queue};
use crate::mq::worker::Request;
use crate::mqmd::PutContext;

pub const OP_DIALOG: &str = "queue-op";
pub const CONFIRM_EMPTY: &str = "confirm-empty";
const SAVE_FILE: &str = "save-queue-file";
const LOAD_FILE: &str = "load-queue-file";

/// What the context of the messages put becomes.
const CONTEXTS: [(PutContext, &str); 3] = [
    (PutContext::Default, "New (MQ sets it)"),
    (PutContext::SetIdentity, "Keep the identity (needs +setid)"),
    (PutContext::SetAll, "Keep all of it (needs +setall)"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OpKind {
    #[default]
    Transfer,
    Save,
    Load,
}

/// An operation to start: the request, its action name, what it is doing while it runs
/// ("Moving messages from A to B"), and what was done, for the message after it: "5 messages"
/// + `what` ("moved from A to B").
pub struct Started {
    pub busy: &'static str,
    pub running: String,
    pub what: String,
    pub request: Request,
}

#[derive(Debug, Clone)]
pub struct QueueOps {
    kind: OpKind,
    source: String,
    target: String,
    transfer: Transfer,
    all: bool,
    count: i32,
    context: PutContext,
    new_msg_id: bool,
    remove: bool,
    style: DataStyle,
    /// The file to load.
    path: Option<PathBuf>,
    /// The queue to empty, once confirmed.
    empty: String,
    /// Messages on it when last browsed, if known.
    empty_depth: Option<i32>,
    error: Option<String>,
}

impl Default for QueueOps {
    fn default() -> Self {
        QueueOps {
            kind: OpKind::Transfer,
            source: String::new(),
            target: String::new(),
            transfer: Transfer::Copy,
            all: true,
            count: 10,
            context: PutContext::Default,
            new_msg_id: false,
            remove: false,
            style: DataStyle::Hex,
            path: None,
            empty: String::new(),
            empty_depth: None,
            error: None,
        }
    }
}

/// "1 message", "5 messages".
pub fn messages(n: usize) -> String {
    if n == 1 {
        "1 message".into()
    } else {
        format!("{n} messages")
    }
}

impl QueueOps {
    pub fn open_transfer(&mut self, ui: &mut Ui<'_>, queue: &str, kind: Transfer) {
        self.kind = OpKind::Transfer;
        self.transfer = kind;
        self.source = queue.trim().to_string();
        self.error = None;
        ui.open_dialog(OP_DIALOG);
    }

    pub fn open_save(&mut self, ui: &mut Ui<'_>, queue: &str) {
        self.kind = OpKind::Save;
        self.source = queue.trim().to_string();
        self.error = None;
        ui.open_dialog(OP_DIALOG);
    }

    /// Asks for the file first; the dialog opens when one is chosen.
    pub fn ask_load(&mut self, ui: &mut Ui<'_>, queue: &str) {
        self.target = queue.trim().to_string();
        ui.show_file_dialog(
            LOAD_FILE,
            FileDialog::open_file().title("Load messages from a dmpmqmsg file"),
        );
    }

    pub fn ask_empty(&mut self, ui: &mut Ui<'_>, queue: &str, depth: Option<i32>) {
        self.empty = queue.trim().to_string();
        self.empty_depth = depth;
        ui.open_dialog(CONFIRM_EMPTY);
    }

    fn limit(&self) -> Option<usize> {
        (!self.all).then(|| self.count.max(1) as usize)
    }

    fn which(&self) -> String {
        match self.limit() {
            None => "all messages".into(),
            Some(n) => format!("the first {}", messages(n)),
        }
    }

    /// Shows a dialog for a sample page of the window.
    #[doc(hidden)]
    pub fn show_sample(&mut self, source: &str, target: &str) {
        self.kind = OpKind::Transfer;
        self.transfer = Transfer::Move;
        self.source = source.into();
        self.target = target.into();
        self.all = false;
        self.count = 50;
    }

    /// The dialogs and file dialogs. Returns an operation to start; `qmgr` names the queue
    /// manager in a saved file.
    pub fn ui(&mut self, ui: &mut Ui<'_>, qmgr: &str) -> Option<Started> {
        let mut started = None;
        if let Some(path) = ui
            .file_dialog_result(LOAD_FILE)
            .and_then(|p| p.first())
            .cloned()
        {
            self.kind = OpKind::Load;
            self.path = Some(path);
            self.error = None;
            ui.open_dialog(OP_DIALOG);
        }
        if let Some(path) = ui
            .file_dialog_result(SAVE_FILE)
            .and_then(|p| p.first())
            .cloned()
        {
            let what = format!(
                "{} from {} to {}",
                if self.remove { "moved" } else { "saved" },
                self.source,
                path.display()
            );
            started = Some(Started {
                busy: "Save queue",
                running: format!(
                    "{} messages from {} to {}",
                    if self.remove { "Moving" } else { "Saving" },
                    self.source,
                    path.display()
                ),
                what,
                request: Request::SaveQueue {
                    queue: self.source.clone(),
                    path,
                    remove: self.remove,
                    limit: self.limit(),
                    style: self.style,
                    qmgr: qmgr.to_string(),
                },
            });
        }
        let depth = match self.empty_depth {
            Some(d) => format!(" It had {} when last browsed.", messages(d.max(0) as usize)),
            None => String::new(),
        };
        if ui
            .alert_dialog(CONFIRM_EMPTY, format_args!("Empty {}?", self.empty))
            .description(format!(
                "Removes every message on {}.{depth} They cannot be got back; to keep them, save \
                 the queue to a file first.",
                self.empty
            ))
            .confirm("Empty queue")
            .danger()
            .confirmed()
        {
            started = Some(Started {
                busy: "Empty queue",
                running: format!("Emptying {}", self.empty),
                what: format!("removed from {}", self.empty),
                request: Request::EmptyQueue {
                    queue: self.empty.clone(),
                },
            });
        }
        let title = match self.kind {
            OpKind::Transfer => "Copy or move messages",
            OpKind::Save => "Save queue to a file",
            OpKind::Load => "Load a file onto a queue",
        };
        let mut start = false;
        ui.dialog(OP_DIALOG).title(title).children(|ui| {
            ui.column().w_fill().gap(12).children(|ui| match self.kind {
                OpKind::Transfer => self.transfer_ui(ui),
                OpKind::Save => self.save_ui(ui),
                OpKind::Load => self.load_ui(ui),
            });
            if let Some(e) = &self.error {
                ui.alert(e).title("Check the options").danger();
            }
            ui.row().w_fill().gap(8).children(|ui| {
                ui.spacer();
                if ui.button("Cancel").outline().clicked() {
                    ui.close_dialog(OP_DIALOG);
                }
                let label = match (self.kind, self.transfer) {
                    (OpKind::Transfer, Transfer::Copy) => "Copy",
                    (OpKind::Transfer, Transfer::Move) => "Move",
                    (OpKind::Save, _) => "Choose file and save…",
                    (OpKind::Load, _) => "Load",
                };
                start = ui.button(label).primary().clicked();
            });
        });
        if start {
            match self.start(ui) {
                Ok(Some(s)) => {
                    ui.close_dialog(OP_DIALOG);
                    started = Some(s);
                }
                Ok(None) => ui.close_dialog(OP_DIALOG),
                Err(e) => self.error = Some(e),
            }
        }
        started
    }

    fn field(ui: &mut Ui<'_>, label: &str, f: impl FnOnce(&mut Ui<'_>)) {
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            ui.text(label).text_sm().w(130);
            f(ui);
        });
    }

    fn count_ui(&mut self, ui: &mut Ui<'_>) {
        Self::field(ui, "Messages", |ui| {
            ui.segmented(&mut self.all).small().children(|g| {
                g.item(true, "All");
                g.item(false, "First");
            });
            if !self.all {
                ui.number_input(&mut self.count, 1..=999_999_999).w(140);
            }
        });
    }

    fn context_ui(&mut self, ui: &mut Ui<'_>) {
        Self::field(ui, "Context", |ui| {
            ui.select(&mut self.context, &CONTEXTS).w(300);
        });
        Self::field(ui, "", |ui| {
            ui.checkbox(&mut self.new_msg_id, "New MsgId")
                .tooltip("Give each message a new MsgId. Otherwise it keeps its own; the CorrelId is always kept.");
        });
    }

    fn transfer_ui(&mut self, ui: &mut Ui<'_>) {
        Self::field(ui, "Action", |ui| {
            ui.segmented(&mut self.transfer).small().children(|g| {
                g.item(Transfer::Copy, "Copy");
                g.item(Transfer::Move, "Move");
            });
        });
        Self::field(ui, "From queue", |ui| {
            ui.text_input(&mut self.source).w(300);
        });
        Self::field(ui, "To queue", |ui| {
            ui.text_input(&mut self.target)
                .placeholder("Target queue")
                .w(300);
        });
        self.count_ui(ui);
        self.context_ui(ui);
        ui.text(match self.transfer {
            Transfer::Copy => "Copy browses the source, which stays as it is. Properties go with each message.",
            Transfer::Move => "Move gets each message and puts it on the target in units of work of 100, so none is lost or doubled. Properties go with each message.",
        })
        .w_fill()
        .text_sm()
        .muted();
    }

    fn save_ui(&mut self, ui: &mut Ui<'_>) {
        Self::field(ui, "Queue", |ui| {
            ui.text_input(&mut self.source).w(300);
        });
        self.count_ui(ui);
        Self::field(ui, "Data as", |ui| {
            ui.segmented(&mut self.style).small().children(|g| {
                g.item(DataStyle::Hex, "Hex");
                g.item(DataStyle::Text, "Text where printable");
            });
        });
        Self::field(ui, "", |ui| {
            ui.checkbox(&mut self.remove, "Remove the messages from the queue")
                .tooltip("Each batch of 100 is written to the file before its gets are committed.");
        });
        ui.text("The file is in IBM MQ's dmpmqmsg format, so `dmpmqmsg -o` can load it too. Message properties are saved as an RFH2 header, as dmpmqmsg does.")
            .w_fill()
            .text_sm()
            .muted();
    }

    fn load_ui(&mut self, ui: &mut Ui<'_>) {
        Self::field(ui, "File", |ui| {
            let name = self
                .path
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default();
            ui.text(name).text_sm().mono().truncate();
        });
        Self::field(ui, "To queue", |ui| {
            ui.text_input(&mut self.target)
                .placeholder("Target queue")
                .w(300);
        });
        self.context_ui(ui);
        ui.text("Reads a file saved by mqutil or IBM MQ's dmpmqmsg, and puts its messages in units of work of 100. Each message has the MQMD from the file; its context fields are kept only if the Context option says so.")
            .w_fill()
            .text_sm()
            .muted();
    }

    /// Checks the dialog and makes the request. `Ok(None)` when a file is asked for first.
    fn start(&mut self, ui: &mut Ui<'_>) -> Result<Option<Started>, String> {
        match self.kind {
            OpKind::Transfer => {
                let source = validate_queue(&self.source)?.to_string();
                let target = validate_queue(&self.target)?.to_string();
                if source == target {
                    return Err("Choose a target queue other than the source.".into());
                }
                let (busy, verb, doing) = match self.transfer {
                    Transfer::Copy => ("Copy", "copied", "Copying"),
                    Transfer::Move => ("Move", "moved", "Moving"),
                };
                Ok(Some(Started {
                    busy,
                    running: format!("{doing} messages from {source} to {target}"),
                    what: format!("{verb} from {source} to {target}"),
                    request: Request::Transfer {
                        source,
                        target,
                        kind: self.transfer,
                        limit: self.limit(),
                        context: self.context,
                        new_msg_id: self.new_msg_id,
                    },
                }))
            }
            OpKind::Save => {
                let queue = validate_queue(&self.source)?.to_string();
                self.source = queue.clone();
                ui.show_file_dialog(
                    SAVE_FILE,
                    FileDialog::save_file()
                        .title(format!("Save {} of {queue}", self.which()))
                        .file_name(format!("{queue}.txt")),
                );
                Ok(None)
            }
            OpKind::Load => {
                let target = validate_queue(&self.target)?.to_string();
                let path = self.path.clone().ok_or("Choose a file.")?;
                Ok(Some(Started {
                    busy: "Load queue",
                    running: format!("Loading messages from {} onto {target}", path.display()),
                    what: format!("loaded from {} onto {target}", path.display()),
                    request: Request::LoadQueue {
                        path,
                        queue: target,
                        context: self.context,
                        new_msg_id: self.new_msg_id,
                    },
                }))
            }
        }
    }
}
