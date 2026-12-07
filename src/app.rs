//! The window: connection panel, queue field, and the Browse and Put pages.

use std::path::PathBuf;

use cpui::{Align, App, AppControl, TableColumn, Ui};

use crate::editor::Editor;
use crate::get_options::GetOptionsForm;
use crate::model::{
    ConnectMode, DEFAULT_CIPHER, GetOptions, MessageInfo, Profile, QueueDepth, RequestOutcome,
    TlsConfig, Transfer, Uncommitted, hex, size_text, validate_queue,
};
use crate::mq::worker::{Reply, Request, Worker};
use crate::pcf::{QueueInfo, QueueList};
use crate::queue_ops::{QueueOps, messages};
use crate::settings::{MAX_WAIT_SECS, Settings};

const QUEUES_SHEET: &str = "queues";
const CONFIRM_BACKOUT: &str = "confirm-backout";
const REQUEST_DIALOG: &str = "request";
/// The most copies Put puts at once.
const MAX_PUT_COUNT: u32 = 1_000_000;

/// What waits for the user to agree to back out uncommitted work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AfterBackout {
    Disconnect,
    Connect,
    Quit,
}

/// Queue types the queue list filters by: 0 is all.
const QUEUE_KINDS: [(i32, &str); 5] = [
    (0, "All types"),
    (libmqm_sys::MQQT_LOCAL, "Local"),
    (libmqm_sys::MQQT_ALIAS, "Alias"),
    (libmqm_sys::MQQT_REMOTE, "Remote"),
    (libmqm_sys::MQQT_MODEL, "Model"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    Browse,
    Data,
    Mqmd,
    Headers,
    Properties,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ModeKind {
    Client,
    Ccdt,
    Bindings,
}

const MODES: [(ModeKind, &str); 3] = [
    (ModeKind::Client, "Client (channel)"),
    (ModeKind::Ccdt, "Client (CCDT)"),
    (ModeKind::Bindings, "Local bindings"),
];
/// The editable copy of the selected profile.
#[derive(Debug, Clone)]
struct ProfileForm {
    name: String,
    qmgr: String,
    mode: ModeKind,
    channel: String,
    host: String,
    port: u16,
    ccdt: String,
    user: String,
    tls: TlsConfig,
}

impl ProfileForm {
    fn from_profile(p: &Profile) -> Self {
        let mut f = ProfileForm {
            name: p.name.clone(),
            qmgr: p.qmgr.clone(),
            mode: ModeKind::Client,
            channel: "DEV.APP.SVRCONN".into(),
            host: "localhost".into(),
            port: 1414,
            ccdt: String::new(),
            user: p.user.clone(),
            tls: p.tls.clone(),
        };
        match &p.mode {
            ConnectMode::Client {
                channel,
                host,
                port,
            } => {
                f.channel = channel.clone();
                f.host = host.clone();
                f.port = *port;
            }
            ConnectMode::Ccdt { url } => {
                f.mode = ModeKind::Ccdt;
                f.ccdt = url.clone();
            }
            ConnectMode::Bindings => f.mode = ModeKind::Bindings,
        }
        f
    }

    fn to_profile(&self) -> Profile {
        let mode = match self.mode {
            ModeKind::Client => ConnectMode::Client {
                channel: self.channel.trim().into(),
                host: self.host.trim().into(),
                port: self.port,
            },
            ModeKind::Ccdt => ConnectMode::Ccdt {
                url: self.ccdt.trim().into(),
            },
            ModeKind::Bindings => ConnectMode::Bindings,
        };
        let name = if self.name.trim().is_empty() {
            "Unnamed".into()
        } else {
            self.name.trim().into()
        };
        let tls = TlsConfig {
            enabled: self.tls.enabled,
            key_repo: self.tls.key_repo.trim().into(),
            cipher: self.tls.cipher.trim().into(),
            cert_label: self.tls.cert_label.trim().into(),
        };
        Profile {
            name,
            qmgr: self.qmgr.trim().into(),
            mode,
            user: self.user.trim().into(),
            tls,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Status {
    Disconnected,
    Connected(String),
}

pub struct MqUtil {
    settings: Settings,
    settings_path: Option<PathBuf>,
    form: ProfileForm,
    /// Index of the profile shown in the selector; compared with `settings.selected` to reload the form.
    shown_profile: usize,
    password: String,
    /// Key repository password, for a `.p12` repository. Never saved.
    key_password: String,

    worker: Option<Worker>,
    status: Status,
    busy: Option<&'static str>,
    message: String,

    page: Page,
    browse_limit: u32,
    messages: Vec<MessageInfo>,
    more: bool,
    browsed_queue: String,
    row: Option<usize>,

    /// The message being viewed and edited: loaded by browse or get, sent by put.
    editor: Editor,

    get_form: GetOptionsForm,
    /// Gets and puts under syncpoint not yet committed or backed out.
    uncommitted: Uncommitted,
    /// The depth of the queue last browsed.
    depth: Option<(String, QueueDepth)>,
    /// The queue list from the command server, or why there is none.
    queue_list: Option<QueueList>,
    queue_list_error: Option<String>,
    queue_filter: String,
    queue_kind: i32,
    show_system: bool,
    queue_pick: Option<usize>,
    after_backout: Option<AfterBackout>,
    /// Open the queue list on the next frame (for snapshots).
    open_queues_next: bool,
    /// The whole-queue operations' dialogs.
    ops: QueueOps,
    /// While a whole-queue operation or a request runs.
    op_running: Option<Running>,
    /// The last request sent, kept so it can be sent again or brought back after its reply.
    last_request: Option<LastRequest>,
    /// Copies of the message Put puts.
    put_count: u32,
    /// Open the request dialog on the next frame (for snapshots).
    open_request_next: bool,
    /// Open the operation dialog on the next frame (for snapshots).
    open_op_next: bool,
}

impl MqUtil {
    pub fn new(settings_path: Option<PathBuf>) -> Self {
        let settings = settings_path
            .as_deref()
            .map(Settings::load)
            .unwrap_or_default();
        let form = ProfileForm::from_profile(&settings.profiles[settings.selected]);
        MqUtil {
            shown_profile: settings.selected,
            browse_limit: settings.browse_limit,
            settings,
            settings_path,
            form,
            password: String::new(),
            key_password: String::new(),
            worker: None,
            status: Status::Disconnected,
            busy: None,
            message: "Not connected.".into(),
            page: Page::Browse,
            messages: Vec::new(),
            more: false,
            browsed_queue: String::new(),
            row: None,
            editor: Editor::default(),
            get_form: GetOptionsForm::default(),
            uncommitted: Uncommitted::default(),
            depth: None,
            queue_list: None,
            queue_list_error: None,
            queue_filter: String::new(),
            queue_kind: 0,
            show_system: false,
            queue_pick: None,
            after_backout: None,
            open_queues_next: false,
            ops: QueueOps::default(),
            op_running: None,
            last_request: None,
            put_count: 1,
            open_request_next: false,
            open_op_next: false,
        }
    }

    /// Fills the window with sample state, for offscreen snapshots of the layout.
    /// `page` is one of browse, data, hex or mqmd.
    #[doc(hidden)]
    pub fn show_sample(&mut self, qmgr: &str, messages: Vec<MessageInfo>, page: &str) {
        self.status = Status::Connected(qmgr.into());
        self.message = format!("{} message(s) on {}.", messages.len(), self.settings.queue);
        self.browsed_queue = self.settings.queue.clone();
        self.messages = messages;
        let with_headers = self.messages.iter().position(|m| {
            !crate::headers::parse_chain(&m.data, &m.md.format, m.md.encoding, m.md.ccsid)
                .headers
                .is_empty()
        });
        let pick = match page {
            "browse" => 0,
            "headers" => with_headers.unwrap_or(1),
            "cics" | "ebcdic" | "ebcdic-hex" => self
                .messages
                .iter()
                .position(|m| m.md.format.trim() == "MQCICS")
                .unwrap_or(1),
            "dbcs" | "dbcs-hex" => self
                .messages
                .iter()
                .position(|m| {
                    matches!(
                        crate::codepage::Coding::for_ccsid(m.md.ccsid, m.md.encoding),
                        Some(crate::codepage::Coding::Multi(_))
                    )
                })
                .unwrap_or(1),
            "xml" | "parsed" => self
                .messages
                .iter()
                .position(|m| m.data.starts_with(b"<"))
                .unwrap_or(1),
            _ => 1,
        };
        if let Some(m) = self.messages.get(pick) {
            self.row = Some(pick);
            self.editor
                .load_message(m, format!("{} message {}", self.browsed_queue, m.position));
        }
        self.page = match page {
            "data" => Page::Data,
            "hex" => {
                self.editor.view = crate::editor::DataView::Hex;
                Page::Data
            }
            "mqmd" => Page::Mqmd,
            "headers" | "cics" => Page::Headers,
            "ebcdic" | "dbcs" | "replied" => Page::Data,
            "ebcdic-hex" | "dbcs-hex" => {
                self.editor.view = crate::editor::DataView::Hex;
                Page::Data
            }
            "props" => Page::Properties,
            "xml" | "parsed" | "json" | "fix" | "not-xml" => {
                self.editor.view = match page {
                    "xml" | "not-xml" => crate::editor::DataView::Xml,
                    "parsed" => crate::editor::DataView::Parsed,
                    "json" => crate::editor::DataView::Json,
                    _ => crate::editor::DataView::Fix,
                };
                Page::Data
            }
            _ => Page::Browse,
        };
        if page == "fix" {
            let body = "35=D\u{1}34=12\u{1}49=BUYSIDE\u{1}56=SELLSIDE\u{1}52=20261208-09:30:01.150\u{1}\
                        11=ORD-42\u{1}55=IBM\u{1}54=1\u{1}38=100\u{1}40=2\u{1}44=231.50\u{1}59=0\u{1}";
            let head = format!("8=FIX.4.4\u{1}9={}\u{1}", body.len());
            let sum = (head.clone() + body).bytes().map(u32::from).sum::<u32>() % 256;
            let data = format!("{head}{body}10={sum:03}\u{1}").into_bytes();
            self.editor.set_data(data, "FIX order".into());
        }
        if page == "transfer" {
            self.ops.show_sample("DEV.QUEUE.1", "DEV.QUEUE.2");
            self.open_op_next = true;
        }
        if page == "progress" {
            self.busy = Some("Move");
            self.op_running = Some(Running {
                running: "Moving messages from DEV.QUEUE.1 to DEV.QUEUE.2".into(),
                what: "moved from DEV.QUEUE.1 to DEV.QUEUE.2".into(),
                done: 1234,
                seconds: false,
            });
        }
        if page == "request" {
            self.settings.reply_queue = "DEV.QUEUE.2".into();
            self.open_request_next = true;
        }
        if page == "replied"
            && let Some(m) = self.messages.first().cloned()
        {
            let source = "Reply from DEV.QUEUE.2".to_string();
            self.last_request = Some(LastRequest {
                editor: self.editor.clone(),
                put: crate::model::PutRequest {
                    queue: "DEV.QUEUE.1".into(),
                    md: m.md.clone(),
                    data: Vec::new(),
                    new_msg_id: true,
                    context: crate::mqmd::PutContext::Default,
                    properties: Vec::new(),
                    syncpoint: false,
                },
                reply_queue: "DEV.QUEUE.2".into(),
                wait_secs: 30,
                opts: GetOptions::default(),
                reply_source: Some(source.clone()),
                summary: format!(
                    "Reply to the request on DEV.QUEUE.1 (MsgId {}), after 42 ms.",
                    m.md.msg_id_hex()
                ),
            });
            self.editor.load_message(&m, source);
        }
        if page == "waiting" {
            self.busy = Some("Request");
            self.op_running = Some(Running {
                running: "Waiting for the reply on DEV.QUEUE.2".into(),
                what: String::new(),
                done: 4,
                seconds: true,
            });
        }
        if page == "options" || page == "queues" {
            self.settings.wait_secs = 30;
            self.settings.syncpoint = true;
            self.settings.group.logical_order = true;
            self.uncommitted = Uncommitted { gets: 2, puts: 1 };
            self.depth = Some((
                self.settings.queue.trim().to_string(),
                QueueDepth {
                    depth: self.messages.len() as i32,
                    max_depth: 5000,
                    open_input: 1,
                    open_output: 0,
                },
            ));
            self.settings.recent_queues = vec![
                "DEV.QUEUE.1".into(),
                "ORDERS.IN".into(),
                "DEV.DEAD.LETTER.QUEUE".into(),
            ];
        }
        if page == "options" {
            self.get_form = GetOptionsForm {
                correl_id: "414243".into(),
                open: true,
                ..GetOptionsForm::default()
            };
        }
        if page == "queues" {
            let q = |name: &str, q_type, depth: Option<i32>, notes: (&str, &str)| QueueInfo {
                name: name.into(),
                q_type,
                description: notes.0.into(),
                depth,
                max_depth: depth.map(|_| 5000),
                open_input: depth.map(|_| 0),
                open_output: depth.map(|_| 0),
                get_inhibited: name == "ORDERS.HOLD",
                put_inhibited: false,
                transmission: name == "QM2.XMIT",
                target: notes.1.into(),
            };
            use libmqm_sys::{MQQT_ALIAS, MQQT_LOCAL, MQQT_MODEL, MQQT_REMOTE};
            self.queue_list = Some(QueueList {
                queues: vec![
                    q("DEV.DEAD.LETTER.QUEUE", MQQT_LOCAL, Some(3), ("", "")),
                    q("DEV.QUEUE.1", MQQT_LOCAL, Some(6), ("Developer queue", "")),
                    q("DEV.QUEUE.2", MQQT_LOCAL, Some(0), ("", "")),
                    q(
                        "ORDERS",
                        MQQT_ALIAS,
                        None,
                        ("Orders for the shop", "ORDERS.IN"),
                    ),
                    q("ORDERS.HOLD", MQQT_LOCAL, Some(12), ("", "")),
                    q("ORDERS.IN", MQQT_LOCAL, Some(41), ("", "")),
                    q("PAYMENTS.REMOTE", MQQT_REMOTE, None, ("", "PAYMENTS.IN")),
                    q("QM2.XMIT", MQQT_LOCAL, Some(0), ("", "")),
                    q("SYSTEM.DEFAULT.MODEL.QUEUE", MQQT_MODEL, None, ("", "")),
                ],
                hidden: 4,
            });
            self.queue_pick = Some(1);
            self.open_queues_next = true;
        }
    }

    /// The get options from the settings and the options card; fails on a bad match field.
    fn get_options(&self) -> Result<GetOptions, String> {
        Ok(GetOptions {
            props: self.settings.props_on_get,
            convert: self.settings.convert_on_get,
            wait_secs: self.settings.wait_secs,
            syncpoint: self.settings.syncpoint,
            matching: self.get_form.matching()?,
            group: self.settings.group,
        })
    }

    fn save_settings(&mut self) {
        self.settings.browse_limit = self.browse_limit;
        if let Some(path) = &self.settings_path
            && let Err(e) = self.settings.save(path)
        {
            self.message = format!("Could not save settings: {e}");
        }
    }

    fn send(&mut self, action: &'static str, request: Request) {
        if let Some(w) = &self.worker {
            self.busy = Some(action);
            self.message = format!("{action}…");
            w.send(request);
        }
    }

    fn handle(&mut self, ui: &mut Ui<'_>, reply: Reply) {
        if let Reply::Pending(u) = reply {
            self.uncommitted = u;
            return;
        }
        if let Reply::Progress { done } = reply {
            if let Some(r) = &mut self.op_running {
                r.done = done;
            }
            return;
        }
        self.busy = None;
        match reply {
            Reply::Connected { qmgr } => {
                self.message = format!("Connected to {qmgr}.");
                self.status = Status::Connected(qmgr);
                ui.toast(&self.message).success();
            }
            Reply::Disconnected => {
                self.status = Status::Disconnected;
                self.message = if self.uncommitted.any() {
                    format!("Disconnected. Backed out {}.", self.uncommitted.text())
                } else {
                    "Disconnected.".into()
                };
                self.uncommitted = Uncommitted::default();
                self.queue_list = None;
                self.depth = None;
                if let Some(AfterBackout::Quit) = self.after_backout.take() {
                    ui.quit();
                }
            }
            Reply::Put { queue, msg_id } => {
                let sync = if self.settings.syncpoint {
                    " under syncpoint: it appears when you commit"
                } else {
                    ""
                };
                self.message = format!("Put 1 message on {queue}{sync}. MsgId {}", hex(&msg_id));
                self.editor.put_done(msg_id);
                self.settings.used_queue(&queue);
                self.save_settings();
                ui.toast(format_args!("Message put on {queue}")).success();
                if self.browsed_queue == queue {
                    self.browse();
                }
            }
            Reply::Browsed {
                queue,
                messages,
                more,
                depth,
            } => {
                self.depth = depth.map(|d| (queue.clone(), d));
                self.settings.used_queue(&queue);
                self.save_settings();
                self.message = format!(
                    "{} message(s) on {queue}{}.",
                    messages.len(),
                    if more {
                        format!(", showing the first {}", self.browse_limit)
                    } else {
                        String::new()
                    }
                );
                self.messages = messages;
                self.more = more;
                self.browsed_queue = queue;
                self.row = None;
            }
            Reply::Got { queue, message } => match message {
                Some(m) => {
                    let how = if self.settings.syncpoint {
                        "under syncpoint: it is removed when you commit"
                    } else {
                        "removed"
                    };
                    self.message = format!(
                        "Got message {} from {queue} ({how}), {}.",
                        m.md.msg_id_hex(),
                        size_text(m.length)
                    );
                    self.settings.used_queue(&queue);
                    self.save_settings();
                    self.editor.load_message(&m, format!("Got from {queue}"));
                    self.page = Page::Data;
                    ui.toast(format_args!("Message removed from {queue}"));
                    self.browse();
                }
                None => {
                    let wait = match self.settings.wait_secs {
                        0 => String::new(),
                        s => format!(" within {s} s"),
                    };
                    let matching = self.get_form.matching().unwrap_or_default();
                    let what = if matching.is_any() {
                        String::new()
                    } else {
                        format!(" matching {}", matching.summary())
                    };
                    self.message = format!("No message{what} to get on {queue}{wait}.");
                    ui.toast(&self.message).warning();
                    self.browse();
                }
            },
            Reply::Committed(done) => {
                self.message = format!("Committed {}.", done.text());
                ui.toast(&self.message).success();
                self.browse();
            }
            Reply::BackedOut(done) => {
                self.message = format!(
                    "Backed out {}: gotten messages are back on their queues and put messages \
                     are discarded.",
                    done.text()
                );
                ui.toast(format_args!("Backed out {}", done.text()));
                match self.after_backout.take() {
                    Some(AfterBackout::Disconnect) => self.send("Disconnect", Request::Disconnect),
                    Some(AfterBackout::Connect) => self.connect(),
                    Some(AfterBackout::Quit) => ui.quit(),
                    None => self.browse(),
                }
            }
            Reply::Queues(list) => {
                self.message = format!(
                    "{} queue(s) listed{}.",
                    list.queues.len(),
                    match list.hidden {
                        0 => String::new(),
                        n => format!("; {n} you may not display are left out"),
                    }
                );
                self.queue_list = Some(list);
                self.queue_list_error = None;
                self.queue_pick = None;
            }
            Reply::Replied { queue, outcome } => self.replied(ui, &queue, *outcome),
            Reply::Pending(_) | Reply::Progress { .. } => {}
            Reply::QueueOp {
                action,
                outcome,
                queues,
            } => {
                let what = self
                    .op_running
                    .take()
                    .map(|r| r.what)
                    .unwrap_or_else(|| action.to_lowercase());
                let done = format!("{} {what}", capitalize(&messages(outcome.done)));
                if let Some(error) = outcome.error {
                    self.message = format!("{action} stopped: {done}. {error}");
                    ui.toast(format_args!("{action} stopped"))
                        .description(format!("{done}. {error}"))
                        .danger();
                } else if outcome.cancelled {
                    self.message = format!("Cancelled: {done}; the rest were left as they were.");
                } else {
                    self.message = format!("{done}.");
                    ui.toast(format_args!("{action} done"))
                        .description(&self.message);
                }
                if self.connected() && queues.iter().any(|q| q == self.settings.queue.trim()) {
                    self.browse();
                }
            }
            Reply::Failed { action, error } => {
                self.op_running = None;
                if action == "List queues" {
                    self.queue_list_error = Some(error.clone());
                }
                if action == "Back out" {
                    self.after_backout = None;
                }
                if action == "Connect" {
                    self.status = Status::Disconnected;
                }
                self.message = format!("{action} failed: {error}");
                ui.toast(format_args!("{action} failed"))
                    .description(&error)
                    .danger();
            }
        }
    }

    /// While a whole-queue operation runs: how far it is, and a button to stop it.
    fn op_progress(&mut self, ui: &mut Ui<'_>) {
        let Some(Running {
            running,
            done,
            seconds,
            ..
        }) = &self.op_running
        else {
            return;
        };
        let (so_far, stop) = if *seconds {
            (
                format!("{done} s so far"),
                "Stop waiting. The request stays where it was put.",
            )
        } else {
            (
                format!("{} so far", messages(*done)),
                "Stop after the current message. What is done so far is kept.",
            )
        };
        let mut cancel = false;
        ui.card().w_fill().px(14).py(10).children(|ui| {
            ui.row().w_fill().gap(12).items_center().children(|ui| {
                ui.spinner();
                ui.text(format_args!("{running}: {so_far}")).text_sm();
                ui.spacer();
                cancel = ui
                    .button("Cancel")
                    .outline()
                    .small()
                    .tooltip(stop)
                    .clicked();
            });
        });
        if cancel && let Some(w) = &self.worker {
            w.cancel();
            self.message = "Cancelling…".into();
        }
    }

    fn connected(&self) -> bool {
        matches!(self.status, Status::Connected(_))
    }

    /// Runs `then` now, or after the user agrees to back out uncommitted work.
    fn after_backing_out(&mut self, ui: &mut Ui<'_>, then: AfterBackout) {
        if self.connected() && self.uncommitted.any() {
            self.after_backout = Some(then);
            ui.open_dialog(CONFIRM_BACKOUT);
            return;
        }
        match then {
            AfterBackout::Disconnect => self.send("Disconnect", Request::Disconnect),
            AfterBackout::Connect => self.connect(),
            AfterBackout::Quit => ui.quit(),
        }
    }

    fn confirm_backout(&mut self, ui: &mut Ui<'_>) {
        let what = match self.after_backout {
            Some(AfterBackout::Disconnect) => "disconnect",
            Some(AfterBackout::Connect) => "reconnect",
            Some(AfterBackout::Quit) => "quit",
            None => "continue",
        };
        let confirmed = ui
            .alert_dialog(CONFIRM_BACKOUT, "Back out uncommitted work?")
            .description(format!(
                "{} under syncpoint {} not committed. To {what}, the app backs {} out: gotten \
                 messages go back on their queues and put messages are discarded. To keep them, \
                 cancel and choose Commit.",
                capitalize(&self.uncommitted.text()),
                if self.uncommitted.gets + self.uncommitted.puts == 1 {
                    "is"
                } else {
                    "are"
                },
                if self.uncommitted.gets + self.uncommitted.puts == 1 {
                    "it"
                } else {
                    "them"
                },
            ))
            .confirm(format!("Back out and {what}"))
            .danger()
            .confirmed();
        if confirmed {
            self.send("Back out", Request::Backout);
        } else if !ui.is_dialog_open(CONFIRM_BACKOUT) && self.busy != Some("Back out") {
            self.after_backout = None;
        }
    }

    fn connect(&mut self) {
        let profile = self.form.to_profile();
        if let Err(e) = profile.validate() {
            self.message = e;
            return;
        }
        self.settings.profiles[self.settings.selected] = profile.clone();
        self.save_settings();
        self.send(
            "Connect",
            Request::Connect {
                profile,
                password: self.password.clone(),
                key_password: self.key_password.clone(),
            },
        );
    }

    fn browse(&mut self) {
        match validate_queue(&self.settings.queue) {
            Ok(q) => {
                let queue = q.to_string();
                let opts = match self.get_options() {
                    Ok(o) => o,
                    Err(e) => {
                        self.message = e;
                        return;
                    }
                };
                self.save_settings();
                self.send(
                    "Browse",
                    Request::Browse {
                        queue,
                        limit: self.browse_limit as usize,
                        opts,
                    },
                );
            }
            Err(e) => self.message = e,
        }
    }

    fn get(&mut self, msg_id: Option<[u8; 24]>) {
        match validate_queue(&self.settings.queue) {
            Ok(q) => {
                let queue = q.to_string();
                let opts = match self.get_options() {
                    Ok(o) => o,
                    Err(e) => {
                        self.message = e;
                        return;
                    }
                };
                self.send(
                    "Get",
                    Request::Get {
                        queue,
                        msg_id,
                        opts,
                    },
                );
                if msg_id.is_none() && opts.wait_secs > 0 {
                    self.message =
                        format!("Get… waiting up to {} s for a message.", opts.wait_secs);
                }
            }
            Err(e) => self.message = e,
        }
    }

    fn put(&mut self) {
        match validate_queue(&self.settings.queue) {
            Ok(q) => match self.editor.put_request(q) {
                Ok(mut req) => {
                    req.syncpoint = self.settings.syncpoint;
                    self.save_settings();
                    let count = self.put_count as usize;
                    if count <= 1 {
                        self.send("Put", Request::Put(req));
                        return;
                    }
                    let queue = req.queue.trim().to_string();
                    let sync = if req.syncpoint {
                        " under syncpoint"
                    } else {
                        ""
                    };
                    self.send("Put", Request::PutMany { put: req, count });
                    self.op_running = Some(Running {
                        running: format!("Putting {count} copies on {queue}{sync}"),
                        what: format!("put on {queue}{sync}"),
                        done: 0,
                        seconds: false,
                    });
                }
                Err(e) => self.message = e,
            },
            Err(e) => self.message = e,
        }
    }

    /// Opens the request dialog. A ReplyToQ already in the MQMD is where the reply is awaited.
    fn open_request(&mut self, ui: &mut Ui<'_>) {
        let named = self.editor.md.reply_to_q.trim();
        if !named.is_empty() {
            self.settings.reply_queue = named.to_string();
        }
        ui.open_dialog(REQUEST_DIALOG);
    }

    /// Where the reply comes and how long to wait for it; Send puts the request.
    fn request_dialog(&mut self, ui: &mut Ui<'_>) {
        let pass = self.editor.md.report & libmqm_sys::MQRO_PASS_CORREL_ID != 0;
        let queue = self.settings.queue.trim().to_string();
        let mut send = false;
        ui.dialog(REQUEST_DIALOG)
            .title("Request and reply")
            .children(|ui| {
                ui.column().w_fill().gap(12).children(|ui| {
                    ui.text(format_args!(
                        "Puts the message on {queue} as a request (MsgType Request, with \
                         ReplyToQ set) and waits for the reply whose CorrelId is {}. The reply \
                         is got and shown in the editor; the request is kept, to send again or \
                         bring back.",
                        if pass {
                            "the request's own CorrelId, as its Report options ask \
                             (MQRO_PASS_CORREL_ID)"
                        } else {
                            "the request's MsgId"
                        }
                    ))
                    .w_fill()
                    .text_sm();
                    ui.row().w_fill().gap(8).items_center().children(|ui| {
                        ui.text("Reply queue").text_sm().w(110);
                        ui.text_input(&mut self.settings.reply_queue)
                            .placeholder("Temporary dynamic queue")
                            .w(300);
                    });
                    ui.row().w_fill().gap(8).items_center().children(|ui| {
                        ui.text("Wait").text_sm().w(110);
                        ui.number_input(&mut self.settings.reply_wait_secs, 1..=MAX_WAIT_SECS)
                            .w(100);
                        ui.text("s").text_sm();
                    });
                    ui.text(
                        "Leave the reply queue blank for a temporary dynamic queue made from \
                         SYSTEM.DEFAULT.MODEL.QUEUE for this request; it is deleted when the \
                         wait ends, so a later reply cannot arrive there. The request is put \
                         and the reply got outside syncpoint.",
                    )
                    .w_fill()
                    .text_sm()
                    .muted();
                });
                ui.row().w_fill().gap(8).children(|ui| {
                    ui.spacer();
                    if ui.button("Cancel").outline().clicked() {
                        ui.close_dialog(REQUEST_DIALOG);
                    }
                    send = ui.button("Send request").primary().clicked();
                });
            });
        if send {
            ui.close_dialog(REQUEST_DIALOG);
            self.request();
        }
    }

    fn request(&mut self) {
        if self.busy.is_some() || !self.connected() {
            self.message = "Wait for the current action to finish.".into();
            return;
        }
        let reply_queue = self.settings.reply_queue.trim().to_string();
        if !reply_queue.is_empty()
            && let Err(e) = validate_queue(&reply_queue)
        {
            self.message = format!("Reply queue: {e}");
            return;
        }
        let req =
            match validate_queue(&self.settings.queue).and_then(|q| self.editor.put_request(q)) {
                Ok(r) => r,
                Err(e) => {
                    self.message = e;
                    return;
                }
            };
        let opts = GetOptions {
            props: self.settings.props_on_get,
            convert: self.settings.convert_on_get,
            ..GetOptions::default()
        };
        self.save_settings();
        self.last_request = Some(LastRequest {
            editor: self.editor.clone(),
            put: req,
            reply_queue,
            wait_secs: self.settings.reply_wait_secs,
            opts,
            reply_source: None,
            summary: String::new(),
        });
        self.send_request();
    }

    /// Sends the last request (again), as it was first sent.
    fn send_request(&mut self) {
        if self.busy.is_some() || !self.connected() {
            self.message = "Wait for the current action to finish.".into();
            return;
        }
        let Some(last) = &self.last_request else {
            return;
        };
        let waits_on = if last.reply_queue.is_empty() {
            "a temporary queue".to_string()
        } else {
            last.reply_queue.clone()
        };
        let request = Request::Request {
            put: last.put.clone(),
            reply_queue: last.reply_queue.clone(),
            wait_secs: last.wait_secs,
            opts: last.opts,
        };
        self.send("Request", request);
        self.op_running = Some(Running {
            running: format!("Waiting for the reply on {waits_on}"),
            what: String::new(),
            done: 0,
            seconds: true,
        });
    }

    /// Puts the last request back in the editor, as it was when sent.
    fn back_to_request(&mut self) {
        if let Some(last) = &mut self.last_request {
            self.editor = last.editor.clone();
            last.reply_source = None;
            self.settings.queue = last.put.queue.clone();
            self.page = Page::Data;
            self.message = format!(
                "Back to the request for {}: send it again with Request….",
                last.put.queue.trim()
            );
        }
    }

    /// While the editor shows a reply: what it answers, and buttons to go back to the request
    /// or send it again.
    fn reply_strip(&mut self, ui: &mut Ui<'_>) {
        let Some(last) = &self.last_request else {
            return;
        };
        if self.op_running.is_some() || last.reply_source.as_deref() != Some(&self.editor.source) {
            return;
        }
        let can = self.busy.is_none() && self.connected();
        let (mut back, mut again, mut close) = (false, false, false);
        ui.card().w_fill().px(14).py(10).children(|ui| {
            ui.row().w_fill().gap(8).items_center().children(|ui| {
                ui.text(&last.summary).text_sm();
                ui.spacer();
                back = ui
                    .button("Back to request")
                    .outline()
                    .small()
                    .tooltip("Put the request back in the editor, as it was sent.")
                    .clicked();
                again = ui
                    .button("Send again")
                    .primary()
                    .small()
                    .disabled(!can)
                    .tooltip("Send the same request again and wait for its reply.")
                    .clicked();
                close = ui.button("×").ghost().small().tooltip("Hide").clicked();
            });
        });
        if back {
            self.back_to_request();
        } else if again {
            self.send_request();
        } else if close && let Some(last) = &mut self.last_request {
            last.reply_source = None;
        }
    }

    fn replied(&mut self, ui: &mut Ui<'_>, queue: &str, o: RequestOutcome) {
        self.op_running = None;
        self.settings.used_queue(queue);
        self.save_settings();
        let on = if o.temporary {
            format!("the temporary queue {}", o.reply_queue)
        } else {
            o.reply_queue.clone()
        };
        let request = format!("request {} on {queue}", hex(&o.msg_id));
        match &o.reply {
            Some(reply) => {
                self.message = format!(
                    "Reply received on {on} after {} ms, {}, for {request}.",
                    o.elapsed_ms,
                    size_text(reply.length)
                );
                let source = format!("Reply from {}", o.reply_queue);
                self.editor.load_message(reply, source.clone());
                self.page = Page::Data;
                if let Some(last) = &mut self.last_request {
                    last.editor.put_done(o.msg_id);
                    last.reply_source = Some(source);
                    last.summary = format!(
                        "Reply to the request on {queue} (MsgId {}), after {} ms.",
                        hex(&o.msg_id),
                        o.elapsed_ms
                    );
                }
                ui.toast(format_args!("Reply received in {} ms", o.elapsed_ms))
                    .description(format!("on {on}"))
                    .success();
            }
            None => {
                // The editor shows the request, or the reply to an earlier send of it.
                let showing_reply = self
                    .last_request
                    .as_ref()
                    .is_some_and(|last| last.reply_source.as_deref() == Some(&self.editor.source));
                if !showing_reply {
                    self.editor.put_done(o.msg_id);
                }
                if let Some(last) = &mut self.last_request {
                    last.editor.put_done(o.msg_id);
                }
                let secs = o.elapsed_ms / 1000;
                let later = if o.temporary {
                    " The temporary queue is deleted, so a later reply is lost."
                } else {
                    ""
                };
                if o.cancelled {
                    self.message = format!(
                        "Stopped waiting after {secs} s for the reply to {request}.{later}"
                    );
                } else {
                    self.message = format!(
                        "No reply on {on} within {secs} s with CorrelId {}, for {request}.{later}",
                        hex(&o.correl_id)
                    );
                    ui.toast("No reply").description(&self.message).warning();
                }
            }
        }
        if self.browsed_queue == queue || self.browsed_queue == o.reply_queue {
            self.browse();
        }
    }

    fn menus(&mut self, ui: &mut Ui<'_>) {
        let idle = self.busy.is_none();
        let mut action = None;
        ui.menu_bar().children(|ui| {
            ui.menu("File").children(|ui| {
                if ui.menu_item("Load data from file…").clicked() {
                    self.editor.ask_load(ui);
                }
                if ui.menu_item("Save data to file…").clicked() {
                    self.editor.ask_save(ui);
                }
                if ui.menu_item("New message").clicked() {
                    action = Some("new");
                }
                ui.menu_separator();
                if ui.menu_item("Quit").clicked() {
                    action = Some("quit");
                }
            });
            ui.menu("Queue Manager").children(|ui| {
                if ui.menu_item("Connect").disabled(!idle).clicked() {
                    action = Some("connect");
                }
                if ui
                    .menu_item("Disconnect")
                    .disabled(!idle || !self.connected())
                    .clicked()
                {
                    action = Some("disconnect");
                }
            });
            ui.menu("Queue").children(|ui| {
                let can = idle && self.connected();
                if ui.menu_item("Browse").disabled(!can).clicked() {
                    action = Some("browse");
                }
                if ui.menu_item("Get first message").disabled(!can).clicked() {
                    action = Some("get");
                }
                if ui.menu_item("Put message").disabled(!can).clicked() {
                    action = Some("put");
                }
                if ui.menu_item("Request and reply…").disabled(!can).clicked() {
                    action = Some("request");
                }
                let last = self.last_request.is_some();
                if ui
                    .menu_item("Send last request again")
                    .disabled(!can || !last)
                    .clicked()
                {
                    action = Some("request-again");
                }
                if ui
                    .menu_item("Back to last request")
                    .disabled(!last)
                    .clicked()
                {
                    action = Some("request-back");
                }
                ui.menu_separator();
                if ui.menu_item("Queues…").disabled(!can).clicked() {
                    action = Some("queues");
                }
                let pending = can && self.uncommitted.any();
                if ui.menu_item("Commit").disabled(!pending).clicked() {
                    action = Some("commit");
                }
                if ui.menu_item("Back out").disabled(!pending).clicked() {
                    action = Some("backout");
                }
                ui.menu_separator();
                if ui.menu_item("Copy messages…").disabled(!can).clicked() {
                    action = Some("copy");
                }
                if ui.menu_item("Move messages…").disabled(!can).clicked() {
                    action = Some("move");
                }
                if ui.menu_item("Save queue to file…").disabled(!can).clicked() {
                    action = Some("save-queue");
                }
                if ui
                    .menu_item("Load file onto queue…")
                    .disabled(!can)
                    .clicked()
                {
                    action = Some("load-queue");
                }
                if ui.menu_item("Empty queue…").disabled(!can).clicked() {
                    action = Some("empty");
                }
            });
        });
        match action {
            Some("connect") => self.after_backing_out(ui, AfterBackout::Connect),
            Some("disconnect") => self.after_backing_out(ui, AfterBackout::Disconnect),
            Some("quit") => self.after_backing_out(ui, AfterBackout::Quit),
            Some("queues") => self.open_queues(ui),
            Some("commit") => self.send("Commit", Request::Commit),
            Some("backout") => self.send("Back out", Request::Backout),
            Some("browse") => self.browse(),
            Some("get") => self.get(None),
            Some("put") => self.put(),
            Some("request") => self.open_request(ui),
            Some("request-again") => self.send_request(),
            Some("request-back") => self.back_to_request(),
            Some("copy") => self
                .ops
                .open_transfer(ui, &self.settings.queue, Transfer::Copy),
            Some("move") => self
                .ops
                .open_transfer(ui, &self.settings.queue, Transfer::Move),
            Some("save-queue") => self.ops.open_save(ui, &self.settings.queue),
            Some("load-queue") => self.ops.ask_load(ui, &self.settings.queue),
            Some("empty") => {
                let depth = self
                    .depth
                    .as_ref()
                    .filter(|(q, _)| q == self.settings.queue.trim())
                    .map(|(_, d)| d.depth);
                self.ops.ask_empty(ui, &self.settings.queue, depth);
            }
            Some("new") => {
                self.editor.reset();
                self.message = "New message: default MQMD, no data.".into();
            }
            _ => {}
        }
    }

    fn connection_panel(&mut self, ui: &mut Ui<'_>) {
        let idle = self.busy.is_none();
        let names: Vec<(usize, String)> = self
            .settings
            .profiles
            .iter()
            .enumerate()
            .map(|(i, p)| (i, p.name.clone()))
            .collect();
        ui.card().w_fill().p(14).gap(10).children(|ui| {
            ui.row().w_fill().gap(8).items_center().children(|ui| {
                ui.text("Profile").text_sm().w(70);
                ui.select(&mut self.settings.selected, &names)
                    .w(220)
                    .disabled(!idle);
                if ui.button("New").outline().small().disabled(!idle).clicked() {
                    let mut p = Profile::local_dev();
                    p.name = format!("Profile {}", self.settings.profiles.len() + 1);
                    self.settings.profiles.push(p);
                    self.settings.selected = self.settings.profiles.len() - 1;
                }
                if ui
                    .button("Save")
                    .outline()
                    .small()
                    .disabled(!idle)
                    .clicked()
                {
                    self.settings.profiles[self.settings.selected] = self.form.to_profile();
                    self.save_settings();
                    self.message = "Profile saved.".into();
                }
                let can_delete = idle && self.settings.profiles.len() > 1;
                if ui
                    .button("Delete")
                    .ghost()
                    .small()
                    .disabled(!can_delete)
                    .clicked()
                {
                    self.settings.profiles.remove(self.settings.selected);
                    self.settings.selected = self.settings.selected.saturating_sub(1);
                    self.save_settings();
                }
                ui.spacer();
                match &self.status {
                    Status::Connected(qm) => {
                        ui.badge(format_args!("Connected: {qm}")).success();
                    }
                    Status::Disconnected => {
                        ui.badge("Disconnected");
                    }
                }
            });
            if self.shown_profile != self.settings.selected {
                self.shown_profile = self.settings.selected;
                self.form =
                    ProfileForm::from_profile(&self.settings.profiles[self.settings.selected]);
            }
            ui.row().w_fill().gap(8).items_center().children(|ui| {
                ui.text("Name").text_sm().w(70);
                ui.text_input(&mut self.form.name).w(220);
                ui.text("Queue manager").text_sm();
                ui.text_input(&mut self.form.qmgr)
                    .placeholder("Default")
                    .w(160);
                ui.text("Connect by").text_sm();
                ui.select(&mut self.form.mode, &MODES).w(170);
            });
            ui.row()
                .w_fill()
                .gap(8)
                .items_center()
                .children(|ui| match self.form.mode {
                    ModeKind::Client => {
                        ui.text("Channel").text_sm().w(70);
                        ui.text_input(&mut self.form.channel).w(220);
                        ui.text("Host").text_sm();
                        ui.text_input(&mut self.form.host).w(200);
                        ui.text("Port").text_sm();
                        ui.number_input(&mut self.form.port, 1..=65535).w(110);
                    }
                    ModeKind::Ccdt => {
                        ui.text("CCDT URL").text_sm().w(70);
                        ui.text_input(&mut self.form.ccdt)
                            .placeholder("file:///path/to/ccdt.json")
                            .w_fill();
                    }
                    ModeKind::Bindings => {
                        ui.text("Connects to a queue manager on this machine.")
                            .text_sm()
                            .muted();
                    }
                });
            if self.form.mode != ModeKind::Bindings {
                self.tls_rows(ui);
            }
            ui.row().w_fill().gap(8).items_center().children(|ui| {
                ui.text("User").text_sm().w(70);
                ui.text_input(&mut self.form.user)
                    .placeholder("None")
                    .w(220);
                ui.text("Password").text_sm();
                let pw = ui
                    .text_input(&mut self.password)
                    .password()
                    .placeholder("Not saved")
                    .w(200);
                let submitted = pw.submitted();
                ui.spacer();
                let connect = ui
                    .button("Connect")
                    .primary()
                    .disabled(!idle)
                    .loading(self.busy == Some("Connect"));
                if connect.clicked() || (submitted && idle) {
                    self.after_backing_out(ui, AfterBackout::Connect);
                }
                if ui
                    .button("Disconnect")
                    .outline()
                    .disabled(!idle || !self.connected())
                    .clicked()
                {
                    self.after_backing_out(ui, AfterBackout::Disconnect);
                }
            });
        });
    }

    fn tls_rows(&mut self, ui: &mut Ui<'_>) {
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            ui.text("TLS").text_sm().w(70);
            ui.checkbox(&mut self.form.tls.enabled, "Use TLS");
            if !self.form.tls.enabled {
                return;
            }
            ui.text("Key repository").text_sm();
            ui.text_input(&mut self.form.tls.key_repo)
                .placeholder("/path/key (for key.kdb) or /path/key.p12")
                .w_fill();
        });
        if !self.form.tls.enabled {
            return;
        }
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            ui.text("").w(70);
            if self.form.mode == ModeKind::Client {
                ui.text("Cipher").text_sm();
                ui.text_input(&mut self.form.tls.cipher)
                    .placeholder(DEFAULT_CIPHER)
                    .w(230);
            } else {
                ui.text("Cipher from the CCDT").text_sm().muted();
            }
            ui.text("Cert label").text_sm();
            ui.text_input(&mut self.form.tls.cert_label)
                .placeholder("Default")
                .w(150);
            ui.text("Key password").text_sm();
            ui.text_input(&mut self.key_password)
                .password()
                .placeholder("Stash file")
                .w_fill();
        });
    }

    fn queue_row(&mut self, ui: &mut Ui<'_>) {
        let can = self.busy.is_none() && self.connected();
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            ui.text("Queue").text_sm().w(70);
            let q = ui
                .text_input(&mut self.settings.queue)
                .placeholder("Queue name")
                .w(240);
            if q.submitted() && can {
                self.browse();
            }
            if ui
                .button("Queues…")
                .outline()
                .disabled(!self.connected())
                .tooltip("Pick from the queue manager's queues, or the ones used recently.")
                .clicked()
            {
                self.open_queues(ui);
            }
            if ui
                .button(if self.put_count > 1 {
                    format!("Put ×{}", self.put_count)
                } else {
                    "Put".to_string()
                })
                .primary()
                .disabled(!can)
                .loading(self.busy == Some("Put"))
                .clicked()
            {
                self.put();
            }
            if ui
                .button("Request…")
                .outline()
                .disabled(!can)
                .loading(self.busy == Some("Request"))
                .tooltip("Put the message as a request and wait for its reply.")
                .clicked()
            {
                self.open_request(ui);
            }
            if ui
                .button("Get")
                .outline()
                .disabled(!can)
                .loading(self.busy == Some("Get"))
                .clicked()
            {
                self.get(None);
            }
            if ui
                .button("Browse")
                .outline()
                .disabled(!can)
                .loading(self.busy == Some("Browse"))
                .clicked()
            {
                self.browse();
            }
            ui.spacer();
            ui.tabs(
                &mut self.page,
                &[
                    (Page::Browse, "Browse"),
                    (Page::Data, "Data"),
                    (Page::Mqmd, "MQMD"),
                    (Page::Headers, "Headers"),
                    (Page::Properties, "Properties"),
                ],
            );
        });
        self.options_row(ui);
        if self.get_form.open
            && self
                .get_form
                .ui(ui, &mut self.settings.group, &self.editor.md)
        {
            self.save_settings();
        }
    }

    /// Wait, syncpoint and conversion; the get options card; the queue depth; and the unit of
    /// work with Commit and Back out.
    fn options_row(&mut self, ui: &mut Ui<'_>) {
        let can = self.busy.is_none() && self.connected();
        let mut save = false;
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            ui.text("Wait").text_sm().w(70);
            save |= ui
                .number_input(&mut self.settings.wait_secs, 0..=MAX_WAIT_SECS)
                .small()
                .w(64)
                .tooltip("Seconds Get waits for a message to arrive (MQGMO_WAIT); 0 returns at once. Other MQ calls wait until it returns.")
                .changed();
            ui.text("s").text_sm();
            ui.text("Put ×").text_sm();
            ui.number_input(&mut self.put_count, 1..=MAX_PUT_COUNT)
                .small()
                .w(72)
                .tooltip("Copies of the message Put puts, through one open of the queue. With New MsgId on put (MQMD tab) each gets its own MsgId.");
            save |= ui
                .checkbox(&mut self.settings.syncpoint, "Syncpoint")
                .tooltip("Get and Put in a unit of work (MQGMO_SYNCPOINT, MQPMO_SYNCPOINT): nothing is removed or appears until you commit; Back out undoes it.")
                .changed();
            save |= ui
                .checkbox(&mut self.settings.convert_on_get, "Convert")
                .tooltip("Get and Browse ask MQ to convert messages to UTF-8 and this machine's encoding (MQGMO_CONVERT): the MQMD, built-in headers and MQSTR data.")
                .changed();
            let options = ui.button("Get options").small();
            let options = if self.get_form.open {
                options.outline()
            } else {
                options.ghost()
            };
            if options
                .tooltip("Match fields, and group and segment options, for Get and Browse.")
                .clicked()
            {
                self.get_form.open = !self.get_form.open;
            }
            let summary = self.options_summary();
            if !summary.is_empty() && !self.get_form.open {
                ui.badge(summary);
            }
            ui.spacer();
            if let Some((queue, d)) = &self.depth
                && queue == self.settings.queue.trim()
            {
                ui.badge(format_args!("Depth {}/{}", d.depth, d.max_depth))
                    .tooltip(format!(
                        "Messages on the queue, of its maximum, when last browsed (messages got or \
                         put under syncpoint and not committed are counted). Open for input by {}, \
                         for output by {}.",
                        d.open_input, d.open_output
                    ));
            }
            if self.uncommitted.any() {
                ui.badge(format_args!(
                    "Uncommitted: {}",
                    self.uncommitted.text().replace(" and ", ", ")
                ))
                .warning()
                .tooltip("Gets and puts under syncpoint. Commit makes them final; Back out undoes them. Disconnecting or quitting backs them out, after asking.");
                if ui
                    .button("Commit")
                    .primary()
                    .small()
                    .disabled(!can)
                    .loading(self.busy == Some("Commit"))
                    .clicked()
                {
                    self.send("Commit", Request::Commit);
                }
                if ui
                    .button("Back out")
                    .outline()
                    .small()
                    .disabled(!can)
                    .loading(self.busy == Some("Back out"))
                    .clicked()
                {
                    self.send("Back out", Request::Backout);
                }
            }
        });
        if save {
            self.save_settings();
        }
    }

    /// The match and group options in force, for the badge: "CorrelId · logical order".
    fn options_summary(&self) -> String {
        let matching = match self.get_form.matching() {
            Ok(m) => m.summary(),
            Err(_) => "match field not valid hex".into(),
        };
        [matching, self.settings.group.summary()]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" · ")
    }

    fn open_queues(&mut self, ui: &mut Ui<'_>) {
        ui.open_dialog(QUEUES_SHEET);
        if self.queue_list.is_none() && self.busy.is_none() && self.connected() {
            self.send("List queues", Request::ListQueues);
        }
    }

    /// The queues the list shows: by name, type and whether SYSTEM queues are wanted.
    fn shown_queues(&self) -> Vec<QueueInfo> {
        let filter = self.queue_filter.trim().to_uppercase();
        self.queue_list
            .as_ref()
            .map(|l| {
                l.queues
                    .iter()
                    .filter(|q| self.show_system || !q.is_system())
                    .filter(|q| self.queue_kind == 0 || q.q_type == self.queue_kind)
                    .filter(|q| filter.is_empty() || q.name.contains(&filter))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    fn pick_queue(&mut self, ui: &mut Ui<'_>, queue: String) {
        self.settings.queue = queue;
        ui.close_dialog(QUEUES_SHEET);
        if self.busy.is_none() && self.connected() {
            self.browse();
        }
    }

    fn queues_sheet(&mut self, ui: &mut Ui<'_>) {
        let mut picked = None;
        let mut refresh = false;
        ui.sheet(QUEUES_SHEET)
            .title("Queues")
            .description("Double-click a queue, or select it and choose Use, to work with it.")
            .size(760)
            .children(|ui| {
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    ui.text_input(&mut self.queue_filter)
                        .placeholder("Filter by name")
                        .w(220);
                    ui.select(&mut self.queue_kind, &QUEUE_KINDS).w(140);
                    ui.checkbox(&mut self.show_system, "SYSTEM queues");
                    ui.spacer();
                    refresh = ui
                        .button("Refresh")
                        .outline()
                        .small()
                        .disabled(self.busy.is_some() || !self.connected())
                        .loading(self.busy == Some("List queues"))
                        .clicked();
                });
                if let Some(error) = &self.queue_list_error {
                    ui.alert(format_args!("Cannot list the queues. {error}"))
                        .title("Queue list unavailable");
                }
                if let Some(list) = &self.queue_list
                    && list.hidden > 0
                {
                    ui.text(format_args!(
                        "{} queue(s) are left out: you may not display them (+dsp).",
                        list.hidden
                    ))
                    .text_sm()
                    .muted();
                }
                let shown = self.shown_queues();
                if self.queue_list.is_some() {
                    let columns = [
                        TableColumn::new("Name").w(230),
                        TableColumn::new("Type").w(70),
                        TableColumn::new("Depth").w(64).align(Align::End),
                        TableColumn::new("Max").w(64).align(Align::End),
                        TableColumn::new("In/Out").w(64).align(Align::End),
                        TableColumn::new("Notes").w_fill(),
                    ];
                    let rows: Vec<[String; 6]> = shown
                        .iter()
                        .map(|q| {
                            let num = |n: Option<i32>| n.map(|n| n.to_string()).unwrap_or_default();
                            let opens = match (q.open_input, q.open_output) {
                                (Some(i), Some(o)) => format!("{i}/{o}"),
                                _ => String::new(),
                            };
                            let mut notes = Vec::new();
                            if q.get_inhibited {
                                notes.push("get inhibited".to_string());
                            }
                            if q.put_inhibited {
                                notes.push("put inhibited".to_string());
                            }
                            if q.transmission {
                                notes.push("transmission queue".to_string());
                            }
                            if !q.target.is_empty() {
                                notes.push(format!("→ {}", q.target));
                            }
                            if !q.description.is_empty() {
                                notes.push(q.description.clone());
                            }
                            [
                                q.name.clone(),
                                q.type_name().to_string(),
                                num(q.depth),
                                num(q.max_depth),
                                opens,
                                notes.join(" · "),
                            ]
                        })
                        .collect();
                    if rows.is_empty() {
                        ui.empty("No queues").description("None match the filter.");
                    } else {
                        let table = ui
                            .table(&columns, rows.len())
                            .h(420)
                            .selected(&mut self.queue_pick)
                            .show(|row, i| {
                                let r = &rows[i];
                                row.text(&r[0]).mono().text_sm();
                                row.text(&r[1]);
                                row.text(&r[2]);
                                row.text(&r[3]).muted();
                                row.text(&r[4]).muted();
                                row.text(&r[5]).muted().truncate();
                            });
                        if let Some(i) = table.activated() {
                            picked = rows.get(i).map(|r| r[0].clone());
                        }
                    }
                } else if self.queue_list_error.is_none() {
                    ui.text("Listing the queues…").text_sm().muted();
                }
                if !self.settings.recent_queues.is_empty() {
                    ui.text("Recent").font_semibold();
                    ui.row().w_fill().flex_wrap().gap(6).children(|ui| {
                        for q in self.settings.recent_queues.clone() {
                            ui.key(&q, |ui| {
                                if ui.button(&q).outline().small().clicked() {
                                    picked = Some(q.clone());
                                }
                            });
                        }
                    });
                }
                ui.spacer();
                ui.row().w_fill().gap(8).children(|ui| {
                    ui.spacer();
                    if ui.button("Close").ghost().clicked() {
                        ui.close_dialog(QUEUES_SHEET);
                    }
                    let chosen = self
                        .queue_pick
                        .and_then(|i| shown.get(i))
                        .map(|q| q.name.clone());
                    if ui
                        .button("Use")
                        .primary()
                        .disabled(chosen.is_none())
                        .clicked()
                    {
                        picked = chosen;
                    }
                });
            });
        if refresh {
            self.send("List queues", Request::ListQueues);
        }
        if let Some(q) = picked {
            self.pick_queue(ui, q);
        }
    }

    fn browse_page(&mut self, ui: &mut Ui<'_>) {
        let can = self.busy.is_none() && self.connected();
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            ui.text("Show up to").text_sm();
            ui.number_input(&mut self.browse_limit, 1..=10_000)
                .step(100)
                .w(120);
            ui.text("messages").text_sm();
            ui.spacer();
            ui.text(
                "Selecting a message loads it into the editor tabs; double-click to open its data.",
            )
            .text_sm()
            .muted();
            let selected = self
                .row
                .and_then(|r| self.messages.get(r))
                .map(|m| m.md.msg_id);
            if ui
                .button("Get selected")
                .outline()
                .disabled(!can || selected.is_none())
                .clicked()
            {
                self.get(selected);
            }
        });
        let columns = [
            TableColumn::new("#").w(48).align(Align::End),
            TableColumn::new("Put time (GMT)").w(180),
            TableColumn::new("Format").w(80),
            TableColumn::new("Pers.").w(52),
            TableColumn::new("Length").w(84).align(Align::End),
            TableColumn::new("Props").w(56).align(Align::End),
            TableColumn::new("MsgId").w(200),
            TableColumn::new("Data").w_fill(),
        ];
        let messages = &self.messages;
        let before = self.row;
        if messages.is_empty() {
            let title = if self.browsed_queue.is_empty() {
                "Not browsed yet"
            } else {
                "Queue is empty"
            };
            ui.empty(title)
                .description("Connect, enter a queue name and choose Browse.");
            return;
        }
        let table = ui
            .table(&columns, messages.len())
            .h(460)
            .selected(&mut self.row)
            .show(|row, i| {
                let m = &messages[i];
                row.text(m.position);
                row.text(m.md.put_timestamp());
                row.text(&m.md.format).muted();
                row.text(m.md.persistence_text());
                row.text(size_text(m.length));
                row.text(m.properties.len());
                row.text(m.md.msg_id_hex()).mono().text_sm();
                row.text(m.preview()).truncate();
            });
        let opened = table.activated();
        if (self.row != before || opened.is_some())
            && let Some(m) = self.row.and_then(|r| self.messages.get(r))
        {
            let source = format!("{} message {}", self.browsed_queue, m.position);
            self.editor.load_message(m, source);
            if opened.is_some() {
                self.page = Page::Data;
            }
        }
    }
}

impl App for MqUtil {
    fn update(&mut self, app: &mut AppControl<'_>) {
        if self.worker.is_none() {
            let waker = app.waker();
            self.worker = Some(Worker::start(move || waker.wake()));
        }
        if app.windows().is_empty() {
            app.quit();
        }
    }

    fn ui(&mut self, ui: &mut Ui<'_>) {
        while let Some(reply) = self.worker.as_ref().and_then(Worker::try_recv) {
            self.handle(ui, reply);
        }
        if let Some(message) = self.editor.poll_dialogs(ui) {
            self.message = message;
        }
        ui.column().w_fill().h_fill().children(|ui| {
            self.menus(ui);
            ui.scroll().w_fill().h_fill().children(|ui| {
                ui.column().w_fill().p(16).gap(12).children(|ui| {
                    self.connection_panel(ui);
                    self.queue_row(ui);
                    self.op_progress(ui);
                    self.reply_strip(ui);
                    match self.page {
                        Page::Browse => self.browse_page(ui),
                        Page::Data => {
                            if let Some(message) = self.editor.data_page(ui) {
                                self.message = message;
                            }
                        }
                        Page::Mqmd => self.editor.mqmd_page(ui),
                        Page::Headers => {
                            if let Some((message, queue)) = self.editor.headers_page(ui) {
                                self.message = message;
                                if let Some(q) = queue {
                                    self.settings.queue = q;
                                }
                            }
                        }
                        Page::Properties => {
                            if self.editor.props_page(ui, &mut self.settings.props_on_get) {
                                self.save_settings();
                            }
                        }
                    }
                });
            });
            ui.row().w_fill().px(16).py(6).bg_muted().children(|ui| {
                ui.text(&self.message).text_sm().truncate();
            });
        });
        if std::mem::take(&mut self.open_queues_next) {
            ui.open_dialog(QUEUES_SHEET);
        }
        self.queues_sheet(ui);
        self.confirm_backout(ui);
        if std::mem::take(&mut self.open_request_next) {
            ui.open_dialog(REQUEST_DIALOG);
        }
        self.request_dialog(ui);
        if std::mem::take(&mut self.open_op_next) {
            ui.open_dialog(crate::queue_ops::OP_DIALOG);
        }
        let qmgr = match &self.status {
            Status::Connected(q) => q.clone(),
            Status::Disconnected => String::new(),
        };
        if let Some(started) = self.ops.ui(ui, &qmgr) {
            if self.busy.is_none() && self.connected() {
                self.op_running = Some(Running {
                    running: started.running,
                    what: started.what,
                    done: 0,
                    seconds: false,
                });
                self.send(started.busy, started.request);
            } else {
                self.message = "Wait for the current action to finish.".into();
            }
        }
    }
}

/// What a whole-queue operation or a request is doing ("Moving messages from A to B"), what it
/// will have done ("moved from A to B"), and how far it is: messages done, or seconds waited.
struct Running {
    running: String,
    what: String,
    done: usize,
    seconds: bool,
}

/// A request as sent: the editor before it went, what was put, and where and how long the reply
/// is awaited. `reply_source` is the editor's source while it shows the reply.
struct LastRequest {
    editor: Editor,
    put: crate::model::PutRequest,
    reply_queue: String,
    wait_secs: u32,
    opts: GetOptions,
    reply_source: Option<String>,
    summary: String,
}

/// "2 gets" → "2 gets"; "nothing" → "Nothing".
fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(c) => c.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn form_round_trips_each_mode() {
        for p in [
            Profile::local_dev(),
            Profile {
                mode: ConnectMode::Ccdt {
                    url: "file:///x.json".into(),
                },
                ..Profile::local_dev()
            },
            Profile {
                mode: ConnectMode::Bindings,
                user: String::new(),
                ..Profile::local_dev()
            },
            Profile {
                tls: TlsConfig {
                    enabled: true,
                    key_repo: "/keys/client.p12".into(),
                    cipher: "TLS_AES_128_GCM_SHA256".into(),
                    cert_label: "me".into(),
                },
                ..Profile::local_dev()
            },
        ] {
            assert_eq!(ProfileForm::from_profile(&p).to_profile(), p);
        }
    }

    #[test]
    fn form_trims_and_names() {
        let mut f = ProfileForm::from_profile(&Profile::local_dev());
        f.name = "  ".into();
        f.host = " mq.example.com ".into();
        let p = f.to_profile();
        assert_eq!(p.name, "Unnamed");
        assert_eq!(
            p.mqserver().unwrap(),
            "DEV.APP.SVRCONN/TCP/mq.example.com(1414)"
        );
    }

    #[test]
    fn back_to_the_request_after_its_reply() {
        let reply = MessageInfo {
            position: 1,
            md: crate::mqmd::Mqmd::default(),
            length: 9,
            data: b"the reply".to_vec(),
            properties: Vec::new(),
            note: None,
        };
        let mut app = MqUtil::new(None);
        app.editor.set_data(b"the request".to_vec(), "typed".into());
        app.show_sample("QM1", vec![reply], "replied");
        // show_sample kept the editor as it was before the reply loaded.
        assert_eq!(app.editor.data, b"the reply");
        assert!(app.last_request.as_ref().unwrap().reply_source.is_some());
        app.back_to_request();
        assert_eq!(app.editor.data, b"the request");
        assert_eq!(app.editor.source, "typed");
        assert!(app.last_request.as_ref().unwrap().reply_source.is_none());
    }
}
