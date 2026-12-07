//! A blocking connection to one queue manager. Each call opens the queue, does its work and
//! closes it, as rfhutil does, except that gets in logical order keep the queue open so MQ
//! remembers the place in a group. The session also tracks the unit of work for syncpoint gets
//! and puts. The worker thread owns the session; tests call it directly.
//! A browse keeps up to 1 MB of each message; a get keeps all of it.

use std::cell::{Cell, RefCell};
use std::io::Write as _;
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use mqi::{
    Connection, Object, Properties, Syncpoint, attribute,
    connection::{Binding, Ccdt, Credentials, MqServer, ThreadNone},
    constants,
    get::MatchOptions,
    get::{GetAttr, GetConvert, GetOption, GetParam, GetState, GetWait},
    prelude::*,
    properties::{INQUIRE_ALL, Name, Value},
    result::{Completion, Error, ResultComp},
    string::{CCSID, StrCcsidOwned},
    structs,
    traits::Buffer,
    types::{
        ApplName, CertificateLabel, CipherSpec, CorrelationId, GroupId, KeyRepo, MQCHAR, MQCMHO,
        MQGMO, MQOO, MessageFormat, MessageId, ProtectedSecret, QueueManagerName, QueueName,
    },
};

use crate::dump::{self, DataStyle, DumpReader};
use crate::model::{
    ConnectMode, GetOptions, GroupOptions, MAX_KEEP, Match, MessageInfo, OpOutcome, Profile,
    PutRequest, QueueDepth, RequestOutcome, Transfer, Uncommitted, mq_chars, validate_queue,
};
use crate::mqmd::{Mqmd, PutContext};
use crate::pcf::{self, QueueList};
use crate::props::{PropValue, Property, PropsOnGet};

const APP_NAME: ApplName = ApplName(mqstr!("mqutil"));

type Conn = Connection<libmqm_sys::link::LinkedMq, ThreadNone>;

pub struct Session {
    conn: Rc<Conn>,
    /// The queue kept open for input while getting in logical order, and its name.
    held: RefCell<Option<(String, Object<Rc<Conn>>)>>,
    uncommitted: Cell<Uncommitted>,
}

/// Extracts the full message length MQ reports, which may exceed what fit in the buffer.
struct MessageLength(usize);

impl<'b, R> GetAttr<'b, R> for MessageLength {
    fn get_extract<F, B>(param: &mut GetParam, get: F) -> ResultComp<(Self, GetState<B>)>
    where
        F: FnOnce(&mut GetParam) -> ResultComp<GetState<B>>,
        B: Buffer<'b, R>,
    {
        get(param).map_completion(|state| (MessageLength(state.message_length), state))
    }
}

fn mq_err(e: Error) -> String {
    e.to_string()
}

fn queue_name(name: &str) -> Result<QueueName, String> {
    validate_queue(name)?
        .parse()
        .map_err(|e| format!("Invalid queue name: {e}"))
}

/// MQ character fields are blank-padded; non-ASCII values are rejected by `Mqmd::validate` first.
fn write_chars(field: &mut [MQCHAR], value: &str) {
    field.fill(b' ' as MQCHAR);
    for (dst, src) in field.iter_mut().zip(value.bytes()) {
        *dst = src as MQCHAR;
    }
}

fn read_chars(field: &[MQCHAR]) -> String {
    mq_chars(&field.iter().map(|&c| c as u8).collect::<Vec<u8>>())
}

/// Builds the MQ structure from the editor's values, starting from MQ's default MQMD.
pub fn md_to_struct(md: &Mqmd) -> structs::MQMD {
    let mut s = structs::MQMD::new(libmqm_default::MQMD_DEFAULT);
    s.Report = md.report;
    s.MsgType = md.msg_type;
    s.Expiry = md.expiry;
    s.Feedback = md.feedback;
    s.Encoding = md.encoding;
    s.CodedCharSetId = md.ccsid;
    write_chars(&mut s.Format, &md.format);
    s.Priority = md.priority;
    s.Persistence = md.persistence;
    s.MsgId = md.msg_id;
    s.CorrelId = md.correl_id;
    s.BackoutCount = md.backout_count;
    write_chars(&mut s.ReplyToQ, &md.reply_to_q);
    write_chars(&mut s.ReplyToQMgr, &md.reply_to_qmgr);
    write_chars(&mut s.UserIdentifier, &md.user_id);
    s.AccountingToken = md.accounting_token;
    write_chars(&mut s.ApplIdentityData, &md.appl_identity_data);
    s.PutApplType = md.put_appl_type;
    write_chars(&mut s.PutApplName, &md.put_appl_name);
    write_chars(&mut s.PutDate, &md.put_date);
    write_chars(&mut s.PutTime, &md.put_time);
    write_chars(&mut s.ApplOriginData, &md.appl_origin_data);
    s.Version = libmqm_sys::MQMD_VERSION_2;
    s.GroupId = md.group_id;
    s.MsgSeqNumber = md.msg_seq_number;
    s.Offset = md.offset;
    s.MsgFlags = md.msg_flags;
    s.OriginalLength = md.original_length;
    s
}

/// Asks for a version 2 MQMD on get, so group and segment fields arrive in the MQMD rather than in
/// an MQMDE header at the front of the data. mqi starts from a version 1 MQMD.
struct MdVersion2;

impl GetOption for MdVersion2 {
    fn apply_param(&self, param: &mut GetParam) {
        param.md.Version = libmqm_sys::MQMD_VERSION_2;
    }
}

pub fn md_from_struct(s: &structs::MQMD) -> Mqmd {
    Mqmd {
        report: s.Report,
        msg_type: s.MsgType,
        expiry: s.Expiry,
        feedback: s.Feedback,
        encoding: s.Encoding,
        ccsid: s.CodedCharSetId,
        format: read_chars(&s.Format),
        priority: s.Priority,
        persistence: s.Persistence,
        msg_id: s.MsgId,
        correl_id: s.CorrelId,
        backout_count: s.BackoutCount,
        reply_to_q: read_chars(&s.ReplyToQ),
        reply_to_qmgr: read_chars(&s.ReplyToQMgr),
        user_id: read_chars(&s.UserIdentifier),
        accounting_token: s.AccountingToken,
        appl_identity_data: read_chars(&s.ApplIdentityData),
        put_appl_type: s.PutApplType,
        put_appl_name: read_chars(&s.PutApplName),
        put_date: read_chars(&s.PutDate),
        put_time: read_chars(&s.PutTime),
        appl_origin_data: read_chars(&s.ApplOriginData),
        group_id: s.GroupId,
        msg_seq_number: s.MsgSeqNumber,
        offset: s.Offset,
        msg_flags: s.MsgFlags,
        original_length: s.OriginalLength,
    }
}

fn to_info(
    position: usize,
    md: &structs::MQMD,
    length: usize,
    data: &[u8],
    properties: Vec<Property>,
) -> MessageInfo {
    MessageInfo {
        position,
        md: md_from_struct(md),
        length,
        data: data.to_vec(),
        properties,
        note: None,
    }
}

pub fn value_from_mq(value: Value) -> PropValue {
    match value {
        Value::Boolean(v) => PropValue::Boolean(v),
        Value::Int8(v) => PropValue::Int8(v),
        Value::Int16(v) => PropValue::Int16(v),
        Value::Int32(v) => PropValue::Int32(v),
        Value::Int64(v) => PropValue::Int64(v),
        Value::Float32(v) => PropValue::Float32(v),
        Value::Float64(v) => PropValue::Float64(v),
        Value::ByteString(v) => PropValue::Bytes(v),
        Value::String(s) => {
            PropValue::String(String::try_from(s).unwrap_or_else(|e| format!("({e})")))
        }
        Value::Null => PropValue::Null,
    }
}

pub fn value_to_mq(value: &PropValue) -> Value {
    match value {
        PropValue::Boolean(v) => Value::Boolean(*v),
        PropValue::Int8(v) => Value::Int8(*v),
        PropValue::Int16(v) => Value::Int16(*v),
        PropValue::Int32(v) => Value::Int32(*v),
        PropValue::Int64(v) => Value::Int64(*v),
        PropValue::Float32(v) => Value::Float32(*v),
        PropValue::Float64(v) => Value::Float64(*v),
        PropValue::Bytes(v) => Value::ByteString(v.clone()),
        PropValue::String(v) => Value::String(StrCcsidOwned::from(v)),
        PropValue::Null => Value::Null,
    }
}

/// Every property in a message handle, string values converted to UTF-8 where MQ can.
fn read_properties<C: mqi::connection::AsConnection>(
    handle: &Properties<C>,
) -> Result<Vec<Property>, String> {
    let mut out = Vec::new();
    for item in handle
        .property_iter::<(Value, Name<String>), _>(INQUIRE_ALL, constants::MQIMPO_CONVERT_VALUE)
    {
        let (value, Name(name)) = item
            .discard_warning()
            .map_err(|e| format!("Reading properties: {e:?}"))?;
        out.push(Property::from_value(name, &value_from_mq(value)));
    }
    Ok(out)
}

/// When the key repository is a name without an extension and both `name.kdb` and `name.p12`
/// exist, MQ 10 uses the `.p12` (with the `.kdb` stash's password, which fails). Says so.
fn key_repo_hint(key_repo: &str) -> Option<String> {
    let repo = key_repo.trim();
    let lower = repo.to_ascii_lowercase();
    if repo.is_empty() || lower.ends_with(".kdb") || lower.ends_with(".p12") {
        return None;
    }
    let (kdb, p12) = (format!("{repo}.kdb"), format!("{repo}.p12"));
    (std::path::Path::new(&kdb).exists() && std::path::Path::new(&p12).exists()).then(|| {
        format!(
            "Both {kdb} and {p12} exist. MQ 10 uses the .p12 when the key repository has no \
             extension. Enter the full name of the one to use (a .p12 needs the key repository \
             password), or rename the other."
        )
    })
}

/// The MQSCO (key repository, certificate label, key repository password) and, for a channel
/// connection, the cipher spec. A CCDT brings its own cipher, and setting one here would make MQ
/// use a channel definition built in code instead of the CCDT.
fn tls_options<'p>(
    profile: &Profile,
    key_password: &'p str,
) -> Result<(Option<structs::MQSCO<'p>>, Option<CipherSpec>), String> {
    if !profile.uses_tls() {
        return Ok((None, None));
    }
    let tls = &profile.tls;
    let repo: KeyRepo = tls
        .key_repo
        .trim()
        .parse()
        .map_err(|e| format!("Invalid key repository: {e}"))?;
    let mut sco = structs::MQSCO::new(libmqm_default::MQSCO_DEFAULT);
    sco.set_min_version(libmqm_sys::MQSCO_VERSION_5);
    repo.as_mqchar().clone_into(&mut sco.KeyRepository);
    let label = tls.cert_label.trim();
    if !label.is_empty() {
        let label: CertificateLabel = label
            .parse()
            .map_err(|e| format!("Invalid certificate label: {e}"))?;
        label.as_mqchar().clone_into(&mut sco.CertificateLabel);
    }
    if !key_password.is_empty() {
        sco.attach_repo_password(Some(ProtectedSecret::new(key_password)));
    }
    let cipher = match profile.mode {
        ConnectMode::Client { .. } => Some(
            tls.cipher_or_default()
                .parse::<CipherSpec>()
                .map_err(|e| format!("Invalid cipher spec: {e}"))?,
        ),
        _ => None,
    };
    Ok((Some(sco), cipher))
}

/// Conversion to UTF-8 and this machine's encoding, or none.
fn convert(opts: GetOptions) -> GetConvert {
    if opts.convert {
        GetConvert::ConvertTo(
            CCSID(crate::mqmd::CCSID_UTF8),
            mqi::types::MQENC(crate::mqmd::MQENC_NATIVE),
        )
    } else {
        GetConvert::NoConvert
    }
}

/// A get warning worth telling the user: anything but the truncation the app asks for or handles.
fn warning_note(warning: Option<(mqi::types::MQRC, &'static str)>) -> Option<String> {
    let (rc, _) = warning?;
    (rc != constants::MQRC_TRUNCATED_MSG_ACCEPTED && rc != constants::MQRC_TRUNCATED_MSG_FAILED)
        .then(|| {
            format!(
                "MQ returned a warning: {rc}. If it is about conversion, the data is as it was put."
            )
        })
}

fn force_rfh2(props: PropsOnGet) -> MQGMO {
    match props {
        PropsOnGet::Handle => constants::MQGMO_NONE,
        PropsOnGet::Rfh2 => constants::MQGMO_PROPERTIES_FORCE_MQRFH2,
    }
}

/// The open and put options for a context choice.
fn context_options(context: PutContext) -> (MQOO, mqi::types::MQPMO) {
    match context {
        PutContext::Default => (constants::MQOO_BIND_AS_Q_DEF, constants::MQPMO_NONE),
        PutContext::SetIdentity => (
            constants::MQOO_SET_IDENTITY_CONTEXT,
            constants::MQPMO_SET_IDENTITY_CONTEXT,
        ),
        PutContext::SetAll => (
            constants::MQOO_SET_ALL_CONTEXT,
            constants::MQPMO_SET_ALL_CONTEXT,
        ),
    }
}

/// Messages done between commits in a whole-queue operation.
const BATCH: usize = 100;
/// The buffer a whole-queue operation starts with; it grows for a bigger message.
const FIRST_BUFFER: usize = 64 * 1024;

/// What a whole-queue operation checks and reports as it goes.
pub struct Control<'a> {
    /// Set to stop after the current message; what is done so far is committed.
    pub cancel: &'a AtomicBool,
    /// Called with the number of messages done so far.
    pub progress: &'a dyn Fn(usize),
}

/// Asks for a dynamic queue name built from this prefix when opening a model queue.
struct DynamicName(&'static str);

// SAFETY: sets a fixed-size character field of the MQOD; no pointers or offsets.
unsafe impl<'a> mqi::open::OpenOption<'a, MQOO> for DynamicName {
    fn apply_param(&self, param: &mut mqi::open::OpenParamOption<'a, MQOO>) {
        write_chars(&mut param.mqod.DynamicQName, self.0);
    }
}

/// The get options for these settings: syncpoint, group and segment options, and how
/// properties come back.
fn get_flags(opts: &GetOptions, group: &GroupOptions) -> MQGMO {
    let mut gmo = if opts.syncpoint {
        constants::MQGMO_SYNCPOINT
    } else {
        constants::MQGMO_NO_SYNCPOINT
    } | constants::MQGMO_FAIL_IF_QUIESCING
        | force_rfh2(opts.props);
    gmo |= group_flags(group);
    gmo
}

fn group_flags(group: &GroupOptions) -> MQGMO {
    let mut gmo = constants::MQGMO_NONE;
    if group.logical_order {
        gmo |= constants::MQGMO_LOGICAL_ORDER;
    }
    if group.all_msgs_available {
        gmo |= constants::MQGMO_ALL_MSGS_AVAILABLE;
    }
    if group.all_segments_available {
        gmo |= constants::MQGMO_ALL_SEGMENTS_AVAILABLE;
    }
    if group.complete_msg {
        gmo |= constants::MQGMO_COMPLETE_MSG;
    }
    gmo
}

/// The identifiers a get or browse matches, owned so `MatchOptions` can borrow them.
struct Ids {
    msg_id: Option<MessageId>,
    correl_id: Option<CorrelationId>,
    group_id: Option<GroupId>,
    seq: Option<i32>,
}

impl Ids {
    fn new(m: &Match) -> Ids {
        Ids {
            msg_id: m.msg_id.map(MessageId),
            correl_id: m.correl_id.map(CorrelationId),
            group_id: m.group_id.map(GroupId),
            seq: m.msg_seq_number,
        }
    }

    fn options(&self) -> MatchOptions<'_> {
        MatchOptions {
            msg_id: self.msg_id.as_ref(),
            correl_id: self.correl_id.as_ref(),
            group_id: self.group_id.as_ref(),
            seq_number: self.seq,
            offset: None,
            token: None,
        }
    }
}

/// Adds what MQ's reason means for the get options, when it is about them.
fn explain_get_error(e: Error, opts: &GetOptions) -> String {
    let text = e.to_string();
    let hint = if text.contains("MQRC_MATCH_OPTIONS_ERROR") && opts.group.logical_order {
        " With logical order, MQ does not allow matching on MsgSeqNumber, and the match must stay the same within a group."
    } else if text.contains("MQRC_SYNCPOINT_NOT_AVAILABLE") {
        " This queue manager or connection does not support syncpoint."
    } else if text.contains("MQRC_INCONSISTENT_UOW") {
        " Finish the group's messages under the same syncpoint setting, or commit first."
    } else {
        ""
    };
    format!("{text}{hint}")
}

impl Session {
    /// A message handle to receive properties, when they are wanted as properties.
    fn handle(&self, props: PropsOnGet) -> Result<Option<Properties<&Conn>>, String> {
        match props {
            PropsOnGet::Handle => Properties::new(&*self.conn, MQCMHO::default())
                .map(Some)
                .map_err(mq_err),
            PropsOnGet::Rfh2 => Ok(None),
        }
    }

    /// Connects with the profile. An empty user means no credentials are sent; an empty
    /// `key_password` means the key repository is opened with its stash file.
    pub fn connect(
        profile: &Profile,
        password: &str,
        key_password: &str,
    ) -> Result<Session, String> {
        profile.validate()?;
        let qm: QueueManagerName = profile
            .qmgr
            .trim()
            .parse()
            .map_err(|e| format!("Invalid queue manager name: {e}"))?;
        let mqserver = profile.mqserver();
        let server = mqserver
            .as_deref()
            .map(MqServer::try_from)
            .transpose()
            .map_err(|e| format!("Invalid channel, host or port: {e}"))?;
        let ccdt = match &profile.mode {
            ConnectMode::Ccdt { url } => Some(Ccdt(url.trim())),
            _ => None,
        };
        let binding = match profile.mode {
            ConnectMode::Bindings => Binding::Local,
            _ => Binding::Default,
        };
        let user = profile.user.trim();
        let creds = (!user.is_empty()).then(|| Credentials::User(user, password.into()));
        let (sco, cipher) = tls_options(profile, key_password)?;

        let conn = mqi::connect::<ThreadNone>(&(
            ((server, ccdt, binding), (sco, cipher)),
            creds,
            qm,
            APP_NAME,
        ))
        .discard_warning()
        .map_err(|e| {
            let mut msg = mq_err(e);
            if profile.uses_tls()
                && let Some(hint) = key_repo_hint(&profile.tls.key_repo)
            {
                msg.push('\n');
                msg.push_str(&hint);
            }
            msg
        })?;
        Ok(Session {
            conn: Rc::new(conn),
            held: RefCell::new(None),
            uncommitted: Cell::new(Uncommitted::default()),
        })
    }

    /// Disconnects. Uncommitted gets and puts are backed out first: MQ would commit them on a
    /// normal disconnect, and the app never commits unless asked.
    pub fn disconnect(self) -> Result<(), String> {
        let backout = if self.uncommitted.get().any() {
            self.backout().map(|_| ())
        } else {
            Ok(())
        };
        self.release();
        let conn =
            Rc::try_unwrap(self.conn).map_err(|_| "The connection is still in use.".to_string())?;
        backout?;
        conn.disconnect().discard_warning().map_err(mq_err)
    }

    /// Gets and puts under syncpoint since the last commit or backout.
    pub fn uncommitted(&self) -> Uncommitted {
        self.uncommitted.get()
    }

    /// Commits the unit of work. Returns what it held.
    pub fn commit(&self) -> Result<Uncommitted, String> {
        Syncpoint::new(&*self.conn)
            .commit()
            .warn_as_error()
            .map_err(mq_err)?;
        Ok(self.uncommitted.take())
    }

    /// Backs out the unit of work: gotten messages go back on their queues (with BackoutCount
    /// one higher) and put messages are discarded. Returns what it held.
    pub fn backout(&self) -> Result<Uncommitted, String> {
        // The queue kept open for logical order restarts its group after a backout.
        self.release();
        Syncpoint::new(&*self.conn)
            .backout()
            .warn_as_error()
            .map_err(mq_err)?;
        Ok(self.uncommitted.take())
    }

    fn count(&self, f: impl FnOnce(&mut Uncommitted)) {
        let mut u = self.uncommitted.get();
        f(&mut u);
        self.uncommitted.set(u);
    }

    /// Closes the queue kept open for gets in logical order.
    fn release(&self) {
        if let Some((_, object)) = self.held.take() {
            let _ = object.close();
        }
    }

    fn open_input(&self, queue: QueueName) -> Result<Object<Rc<Conn>>, String> {
        Object::open(
            self.conn.clone(),
            &(
                queue,
                constants::MQOO_INPUT_AS_Q_DEF | constants::MQOO_FAIL_IF_QUIESCING,
            ),
        )
        .warn_as_error()
        .map_err(mq_err)
    }

    /// Puts one message and returns the MsgId MQ gave it.
    pub fn put(&self, req: &PutRequest) -> Result<[u8; 24], String> {
        let mut msg_id = [0; 24];
        self.put_copies(req, 1, None, &mut |id| msg_id = id)
            .map_err(|(_, e)| e)?;
        Ok(msg_id)
    }

    /// Puts `count` copies of a message, through one open of the queue, until done or
    /// cancelled. Under syncpoint they appear when the user commits; otherwise each is final
    /// at once. With New MsgId each copy gets its own.
    pub fn put_many(&self, req: &PutRequest, count: usize, ctl: &Control<'_>) -> OpOutcome {
        match self.put_copies(req, count, Some(ctl), &mut |_| {}) {
            Ok((done, cancelled)) => OpOutcome {
                done,
                error: None,
                cancelled,
            },
            Err((done, error)) => OpOutcome {
                done,
                error: Some(error),
                cancelled: false,
            },
        }
    }

    /// Puts up to `count` copies; returns how many and whether it was cancelled, or how many
    /// were put before the error.
    fn put_copies(
        &self,
        req: &PutRequest,
        count: usize,
        ctl: Option<&Control<'_>>,
        sent_id: &mut dyn FnMut([u8; 24]),
    ) -> Result<(usize, bool), (usize, String)> {
        let fail = |e: String| (0, e);
        let queue = queue_name(&req.queue).map_err(fail)?;
        req.md.validate().map_err(fail)?;
        let (oo_context, pmo_context) = context_options(req.context);
        let object = Object::open(
            &*self.conn,
            &(
                queue,
                constants::MQOO_OUTPUT | constants::MQOO_FAIL_IF_QUIESCING | oo_context,
            ),
        )
        .warn_as_error()
        .map_err(|e| fail(mq_err(e)))?;
        let md = md_to_struct(&req.md);
        let format = MessageFormat::from_mqmd(&md);
        let new_id = if req.new_msg_id {
            constants::MQPMO_NEW_MSG_ID
        } else {
            constants::MQPMO_NONE
        };
        let syncpoint = if req.syncpoint {
            constants::MQPMO_SYNCPOINT
        } else {
            constants::MQPMO_NO_SYNCPOINT
        };
        let pmo = syncpoint | constants::MQPMO_FAIL_IF_QUIESCING | new_id | pmo_context;
        let mut handle = None;
        if !req.properties.is_empty() {
            let props =
                Properties::new(&*self.conn, MQCMHO::default()).map_err(|e| fail(mq_err(e)))?;
            for (name, value) in &req.properties {
                props
                    .set_property(
                        name.as_str(),
                        &value_to_mq(value),
                        constants::MQSMPO_SET_FIRST,
                    )
                    .warn_as_error()
                    .map_err(|e| fail(format!("Property '{name}': {e}")))?;
            }
            handle = Some(props);
        }
        let mut done = 0;
        let mut cancelled = false;
        while done < count {
            if let Some(ctl) = ctl {
                if ctl.cancel.load(Ordering::Relaxed) {
                    cancelled = true;
                    break;
                }
                (ctl.progress)(done);
            }
            // The MQMD option replaces the whole descriptor, so every edited field is sent.
            let sent: structs::MQMD = match object
                .put_message_with(
                    &(md.clone(), pmo, handle.as_mut()),
                    &(req.data.as_slice(), format),
                )
                .warn_as_error()
            {
                Ok(sent) => sent,
                Err(e) => {
                    let _ = object.close();
                    return Err((done, mq_err(e)));
                }
            };
            done += 1;
            if req.syncpoint {
                self.count(|u| u.puts += 1);
            }
            sent_id(sent.MsgId);
        }
        object
            .close()
            .discard_warning()
            .map_err(|e| (done, mq_err(e)))?;
        Ok((done, cancelled))
    }

    /// Browses up to `limit` messages from the front of the queue without removing them: those
    /// that match, in logical order if asked. Returns the messages and whether more remain.
    pub fn browse(
        &self,
        queue: &str,
        limit: usize,
        opts: impl Into<GetOptions>,
    ) -> Result<(Vec<MessageInfo>, bool), String> {
        let opts = opts.into();
        let props = opts.props;
        let queue = queue_name(queue)?;
        let object = Object::open(
            &*self.conn,
            &(
                queue,
                constants::MQOO_BROWSE | constants::MQOO_FAIL_IF_QUIESCING,
            ),
        )
        .warn_as_error()
        .map_err(mq_err)?;
        let ids = Ids::new(&opts.matching);
        let mut buffer = vec![0u8; MAX_KEEP];
        let mut messages = Vec::new();
        let mut more = false;
        loop {
            let cursor = if messages.is_empty() {
                constants::MQGMO_BROWSE_FIRST
            } else {
                constants::MQGMO_BROWSE_NEXT
            };
            let gmo: MQGMO = cursor
                | constants::MQGMO_ACCEPT_TRUNCATED_MSG
                | constants::MQGMO_FAIL_IF_QUIESCING
                | group_flags(&opts.group);
            let mut handle = self.handle(props)?;
            let Completion(got, warning) = object
                .get_data_with::<(structs::MQMD, MessageLength), _>(
                    &(
                        ids.options(),
                        gmo | force_rfh2(props),
                        GetWait::NoWait,
                        handle.as_mut(),
                        MdVersion2,
                        convert(opts),
                    ),
                    &mut buffer,
                )
                .map_err(|e| explain_get_error(e, &opts))?;
            let Some((data, (md, MessageLength(length)))) = got else {
                break;
            };
            if messages.len() == limit {
                more = true;
                break;
            }
            let properties = handle
                .as_ref()
                .map(read_properties)
                .transpose()?
                .unwrap_or_default();
            let mut info = to_info(messages.len() + 1, &md, length, data, properties);
            info.note = warning_note(warning);
            messages.push(info);
        }
        object.close().discard_warning().map_err(mq_err)?;
        Ok((messages, more))
    }

    /// Gets one message from an open queue: the first that matches, waiting as asked. A message
    /// bigger than the buffer is not removed by the first try (MQ returns the warning
    /// MQRC_TRUNCATED_MSG_FAILED with its MQMD and full length), so it is got again into a
    /// buffer of exactly that length.
    fn get_from(
        &self,
        object: &Object<Rc<Conn>>,
        opts: &GetOptions,
        matching: &Match,
        group: &GroupOptions,
        wait: GetWait,
    ) -> Result<Option<MessageInfo>, String> {
        let opts = *opts;
        let props = opts.props;
        let gmo = get_flags(&opts, group);
        let ids = Ids::new(matching);
        let mut handle = self.handle(props)?;
        let mut buffer = vec![0u8; MAX_KEEP];
        let Completion(got, warning) = object
            .get_data_with::<(structs::MQMD, MessageLength), _>(
                &(
                    ids.options(),
                    gmo,
                    wait,
                    handle.as_mut(),
                    MdVersion2,
                    convert(opts),
                ),
                &mut buffer,
            )
            .map_err(|e| explain_get_error(e, &opts))?;
        let message = match got {
            None => None,
            Some((data, (md, MessageLength(length)))) => {
                if matches!(warning, Some((rc, _)) if rc == constants::MQRC_TRUNCATED_MSG_FAILED) {
                    // The same options find the same message again: in logical order or for a
                    // complete message MQ is still at it; otherwise its MsgId is matched too, in
                    // case another message arrived ahead of it. A warning from this get (e.g. it
                    // could not be converted) is passed on, not made an error: the message is
                    // removed by it.
                    let retry = if group.logical_order || group.complete_msg {
                        Ids::new(matching)
                    } else {
                        Ids {
                            msg_id: Some(MessageId(md.MsgId)),
                            ..Ids::new(matching)
                        }
                    };
                    let mut whole = vec![0u8; length];
                    let Completion(got, warning) = object
                        .get_data_with::<(structs::MQMD, MessageLength), _>(
                            &(
                                retry.options(),
                                gmo,
                                GetWait::NoWait,
                                handle.as_mut(),
                                MdVersion2,
                                convert(opts),
                            ),
                            &mut whole,
                        )
                        .map_err(|e| explain_get_error(e, &opts))?;
                    got.map(|(data, (md, MessageLength(length)))| MessageInfo {
                        note: warning_note(warning),
                        ..to_info(1, &md, length, data, Vec::new())
                    })
                } else {
                    Some(MessageInfo {
                        note: warning_note(warning),
                        ..to_info(1, &md, length, data, Vec::new())
                    })
                }
            }
        };
        let message = match message {
            Some(mut m) => {
                m.properties = handle
                    .as_ref()
                    .map(read_properties)
                    .transpose()?
                    .unwrap_or_default();
                Some(m)
            }
            None => None,
        };
        Ok(message)
    }

    /// Removes one message: the one with `msg_id`, or the first that matches the options
    /// (waiting for one if asked). `Ok(None)` means there was no such message.
    ///
    /// Getting by `msg_id` ignores the match, wait and group options. In logical order the queue
    /// stays open between gets, so MQ keeps the place in a group; anything else closes it.
    pub fn get(
        &self,
        queue: &str,
        msg_id: Option<[u8; 24]>,
        opts: impl Into<GetOptions>,
    ) -> Result<Option<MessageInfo>, String> {
        let opts = opts.into();
        let name = queue_name(queue)?;
        let (matching, group, wait) = match msg_id {
            Some(id) => (
                Match {
                    msg_id: Some(id),
                    ..Match::default()
                },
                GroupOptions::default(),
                GetWait::NoWait,
            ),
            None => (
                opts.matching,
                opts.group,
                match opts.wait_secs {
                    0 => GetWait::NoWait,
                    s => GetWait::Wait(i32::try_from(s.saturating_mul(1000)).unwrap_or(i32::MAX)),
                },
            ),
        };
        let keep = group.logical_order;
        let queue = queue.trim();
        if !keep || self.held.borrow().as_ref().is_some_and(|(q, _)| q != queue) {
            self.release();
        }
        let mut opened = None;
        if keep && self.held.borrow().is_none() {
            let object = self.open_input(name)?;
            *self.held.borrow_mut() = Some((queue.to_string(), object));
        } else if !keep {
            opened = Some(self.open_input(name)?);
        }
        let held = self.held.borrow();
        let object = match &opened {
            Some(o) => o,
            None => &held.as_ref().expect("held queue").1,
        };
        let message = self.get_from(object, &opts, &matching, &group, wait)?;
        drop(held);
        if let Some(o) = opened {
            o.close().discard_warning().map_err(mq_err)?;
        }
        if message.is_some() && opts.syncpoint {
            self.count(|u| u.gets += 1);
        }
        Ok(message)
    }

    /// Puts `req` as a request (MQMT_REQUEST) and waits up to `wait_secs` for the reply that
    /// matches it, then gets that reply. The reply comes on `reply_queue`, or, when that is blank,
    /// on a temporary dynamic queue made from SYSTEM.DEFAULT.MODEL.QUEUE for this request and
    /// deleted after it. Either way the queue is opened before the put, so no reply is missed.
    ///
    /// The reply must carry the request's MsgId as its CorrelId (the usual MQ convention, and
    /// what MQRO_COPY_MSG_ID_TO_CORREL_ID asks for), or the request's own CorrelId when its
    /// Report options have MQRO_PASS_CORREL_ID. The put and the get are outside syncpoint: a
    /// request in a unit of work would not be seen until the commit, so nothing could answer it.
    pub fn request(
        &self,
        req: &PutRequest,
        reply_queue: &str,
        wait_secs: u32,
        opts: GetOptions,
        ctl: &Control<'_>,
    ) -> Result<RequestOutcome, String> {
        req.md.validate()?;
        let pass = req.md.report & libmqm_sys::MQRO_PASS_CORREL_ID != 0;
        if pass && req.md.correl_id == [0; 24] {
            return Err(
                "The request's Report options pass its CorrelId to the reply \
                        (MQRO_PASS_CORREL_ID), but it has none to match the reply on: set a \
                        CorrelId in the MQMD."
                    .into(),
            );
        }
        let named = reply_queue.trim();
        let temporary = named.is_empty();
        let (object, reply_queue) = if temporary {
            let model: QueueName = pcf::MODEL_QUEUE.parse().map_err(|e| format!("{e}"))?;
            let (object, resolved): (Object<Rc<Conn>>, Option<QueueName>) = Object::open_with(
                self.conn.clone(),
                &(
                    model,
                    DynamicName("MQUTIL.REPLY.*"),
                    constants::MQOO_INPUT_EXCLUSIVE | constants::MQOO_FAIL_IF_QUIESCING,
                ),
            )
            .warn_as_error()
            .map_err(|e| {
                format!(
                    "Could not make a temporary reply queue: {e}. It needs authority to open \
                     {} (+get, +dsp); or name a reply queue.",
                    pcf::MODEL_QUEUE
                )
            })?;
            let name = resolved
                .map(|q| q.to_string().trim().to_string())
                .ok_or("MQ did not name the temporary reply queue.")?;
            (object, name)
        } else {
            let object = self
                .open_input(queue_name(named)?)
                .map_err(|e| format!("Reply queue {named}: {e}"))?;
            (object, named.to_string())
        };
        let mut put = req.clone();
        put.md.msg_type = crate::mqmd::MQMT_REQUEST;
        put.md.reply_to_q = reply_queue.clone();
        if temporary {
            // A dynamic queue is on this queue manager, which MQ fills in for a blank name.
            put.md.reply_to_qmgr = String::new();
        }
        put.syncpoint = false;
        let msg_id = self.put(&put)?;
        let start = Instant::now();
        let correl_id = if pass { req.md.correl_id } else { msg_id };
        let matching = Match {
            correl_id: Some(correl_id),
            ..Match::default()
        };
        let opts = GetOptions {
            syncpoint: false,
            ..opts
        };
        let deadline = Duration::from_secs(u64::from(wait_secs));
        let mut reply = None;
        let mut cancelled = false;
        loop {
            if ctl.cancel.load(Ordering::Relaxed) {
                cancelled = true;
                break;
            }
            // Short waits, so Cancel is noticed.
            let left = deadline.saturating_sub(start.elapsed());
            let slice = left.min(Duration::from_millis(500));
            let wait = match slice.as_millis() {
                0 => GetWait::NoWait,
                ms => GetWait::Wait(i32::try_from(ms).unwrap_or(i32::MAX)),
            };
            reply = self.get_from(&object, &opts, &matching, &GroupOptions::default(), wait)?;
            if reply.is_some() || slice.is_zero() {
                break;
            }
            (ctl.progress)(start.elapsed().as_secs() as usize);
        }
        let elapsed_ms = start.elapsed().as_millis() as u64;
        object.close().discard_warning().map_err(mq_err)?;
        Ok(RequestOutcome {
            msg_id,
            correl_id,
            reply_queue,
            temporary,
            reply,
            elapsed_ms,
            cancelled,
        })
    }

    /// Whole-queue operations commit as they go, so they cannot run with the user's own
    /// uncommitted gets or puts, which would be committed with them.
    fn check_no_pending(&self) -> Result<(), String> {
        if self.uncommitted.get().any() {
            return Err(format!(
                "{} under syncpoint not committed. Commit or back out first: this operation \
                 commits as it goes, which would commit them too.",
                self.uncommitted.get().text()
            ));
        }
        self.release();
        Ok(())
    }

    fn commit_batch(&self) -> Result<(), String> {
        Syncpoint::new(&*self.conn)
            .commit()
            .warn_as_error()
            .map(|_| ())
            .map_err(mq_err)
    }

    fn backout_batch(&self) {
        let _ = Syncpoint::new(&*self.conn).backout();
    }

    /// Reads up to `limit` messages from `queue`: browsing it, or removing them under
    /// syncpoint. `each` gets every message's MQMD, data and properties; `settle` runs before
    /// each commit, to make what `each` did lasting (a put under the same syncpoint needs
    /// nothing; a file is flushed). An error backs out the batch it happened in, so `done`
    /// counts only committed messages.
    #[allow(clippy::too_many_arguments)]
    fn each_message(
        &self,
        queue: &str,
        remove: bool,
        props: PropsOnGet,
        limit: Option<usize>,
        ctl: &Control<'_>,
        mut each: impl FnMut(
            &structs::MQMD,
            &[u8],
            Option<&mut Properties<&Conn>>,
        ) -> Result<(), String>,
        mut settle: impl FnMut() -> Result<(), String>,
    ) -> OpOutcome {
        let mut outcome = OpOutcome::default();
        let mut in_batch = 0;
        let result = (|| -> Result<(), String> {
            let open = if remove {
                constants::MQOO_INPUT_AS_Q_DEF
            } else {
                constants::MQOO_BROWSE
            };
            let object = Object::open(
                &*self.conn,
                &(queue_name(queue)?, open | constants::MQOO_FAIL_IF_QUIESCING),
            )
            .warn_as_error()
            .map_err(mq_err)?;
            let mut buffer = vec![0u8; FIRST_BUFFER];
            let mut first = true;
            loop {
                if ctl.cancel.load(Ordering::Relaxed) {
                    outcome.cancelled = true;
                    break;
                }
                if limit.is_some_and(|l| outcome.done + in_batch >= l) {
                    break;
                }
                let mut handle = self.handle(props)?;
                let cursor = if remove {
                    constants::MQGMO_SYNCPOINT
                } else if first {
                    constants::MQGMO_BROWSE_FIRST
                } else {
                    constants::MQGMO_BROWSE_NEXT
                };
                let base = constants::MQGMO_FAIL_IF_QUIESCING | force_rfh2(props);
                let any = Ids::new(&Match::default());
                let Completion(got, warning) = object
                    .get_data_with::<(structs::MQMD, MessageLength), _>(
                        &(
                            any.options(),
                            cursor | base,
                            GetWait::NoWait,
                            handle.as_mut(),
                            MdVersion2,
                            GetConvert::NoConvert,
                        ),
                        &mut buffer,
                    )
                    .map_err(mq_err)?;
                let Some((data, (md, MessageLength(length)))) = got else {
                    break;
                };
                first = false;
                let truncated =
                    matches!(warning, Some((rc, _)) if rc == constants::MQRC_TRUNCATED_MSG_FAILED);
                if !truncated {
                    let data = data.to_vec();
                    each(&md, &data, handle.as_mut())?;
                } else {
                    // Too big for the buffer: nothing was removed, and the browse cursor did
                    // not move. Get it again into a buffer of its size.
                    let msg_id = md.MsgId;
                    buffer.resize(length, 0);
                    let (retry, ids) = if remove {
                        (
                            constants::MQGMO_SYNCPOINT,
                            Ids::new(&Match {
                                msg_id: Some(msg_id),
                                ..Match::default()
                            }),
                        )
                    } else {
                        (cursor, Ids::new(&Match::default()))
                    };
                    let Completion(got, _) = object
                        .get_data_with::<structs::MQMD, _>(
                            &(
                                ids.options(),
                                retry | base,
                                GetWait::NoWait,
                                handle.as_mut(),
                                MdVersion2,
                                GetConvert::NoConvert,
                            ),
                            &mut buffer,
                        )
                        .map_err(mq_err)?;
                    // Gone meanwhile (another application got it): go on to the next.
                    if let Some((data, md)) = got {
                        let data = data.to_vec();
                        each(&md, &data, handle.as_mut())?;
                    } else {
                        continue;
                    }
                }
                in_batch += 1;
                (ctl.progress)(outcome.done + in_batch);
                if in_batch == BATCH {
                    settle()?;
                    self.commit_batch()?;
                    outcome.done += in_batch;
                    in_batch = 0;
                }
            }
            settle()?;
            self.commit_batch()?;
            outcome.done += in_batch;
            in_batch = 0;
            object.close().discard_warning().map_err(mq_err)?;
            Ok(())
        })();
        if let Err(e) = result {
            if in_batch > 0 {
                self.backout_batch();
            }
            outcome.error = Some(e);
        }
        outcome
    }

    /// Removes every message from a queue, in batches under syncpoint. The messages' data is
    /// not read.
    pub fn empty_queue(&self, queue: &str, ctl: &Control<'_>) -> OpOutcome {
        if let Err(e) = self.check_no_pending() {
            return OpOutcome {
                error: Some(e),
                ..OpOutcome::default()
            };
        }
        let mut outcome = OpOutcome::default();
        let mut in_batch = 0;
        let result = (|| -> Result<(), String> {
            let object = Object::open(
                &*self.conn,
                &(
                    queue_name(queue)?,
                    constants::MQOO_INPUT_AS_Q_DEF | constants::MQOO_FAIL_IF_QUIESCING,
                ),
            )
            .warn_as_error()
            .map_err(mq_err)?;
            let mut nothing: [u8; 0] = [];
            loop {
                if ctl.cancel.load(Ordering::Relaxed) {
                    outcome.cancelled = true;
                    break;
                }
                let gmo = constants::MQGMO_SYNCPOINT
                    | constants::MQGMO_ACCEPT_TRUNCATED_MSG
                    | constants::MQGMO_NO_PROPERTIES
                    | constants::MQGMO_FAIL_IF_QUIESCING;
                let any = Ids::new(&Match::default());
                let Completion(got, _) = object
                    .get_data_with::<structs::MQMD, _>(
                        &(
                            any.options(),
                            gmo,
                            GetWait::NoWait,
                            None::<&mut Properties<&Conn>>,
                            GetConvert::NoConvert,
                        ),
                        &mut nothing[..],
                    )
                    .map_err(mq_err)?;
                if got.is_none() {
                    break;
                }
                in_batch += 1;
                (ctl.progress)(outcome.done + in_batch);
                if in_batch == BATCH {
                    self.commit_batch()?;
                    outcome.done += in_batch;
                    in_batch = 0;
                }
            }
            self.commit_batch()?;
            outcome.done += in_batch;
            in_batch = 0;
            object.close().discard_warning().map_err(mq_err)?;
            Ok(())
        })();
        if let Err(e) = result {
            if in_batch > 0 {
                self.backout_batch();
            }
            outcome.error = Some(e);
        }
        outcome
    }

    /// Opens a queue to put many messages, with the context choice.
    fn open_output(&self, queue: &str, context: PutContext) -> Result<Object<&Conn>, String> {
        let (oo_context, _) = context_options(context);
        Object::open(
            &*self.conn,
            &(
                queue_name(queue)?,
                constants::MQOO_OUTPUT | constants::MQOO_FAIL_IF_QUIESCING | oo_context,
            ),
        )
        .warn_as_error()
        .map_err(|e| {
            let mut msg = format!("Cannot open {} to put: {}", queue.trim(), mq_err(e));
            if context != PutContext::Default && msg.contains("MQRC_NOT_AUTHORIZED") {
                msg.push_str(
                    " Keeping the original context needs +setid or +setall authority on the \
                     queue; choose a new context instead.",
                );
            }
            msg
        })
    }

    /// Puts one message of a whole-queue operation, under syncpoint. Its MsgId is kept unless
    /// `new_msg_id`; its context follows `context` (set all keeps the original's).
    fn put_one(
        object: &Object<&Conn>,
        md: &structs::MQMD,
        data: &[u8],
        properties: Option<&mut Properties<&Conn>>,
        context: PutContext,
        new_msg_id: bool,
    ) -> Result<(), String> {
        let (_, pmo_context) = context_options(context);
        let new_id = if new_msg_id {
            constants::MQPMO_NEW_MSG_ID
        } else {
            constants::MQPMO_NONE
        };
        let pmo =
            constants::MQPMO_SYNCPOINT | constants::MQPMO_FAIL_IF_QUIESCING | new_id | pmo_context;
        let format = MessageFormat::from_mqmd(md);
        let _: structs::MQMD = object
            .put_message_with(&(md.clone(), pmo, properties), &(data, format))
            .warn_as_error()
            .map_err(mq_err)?;
        Ok(())
    }

    /// Copies or moves up to `limit` messages from `source` to `target`, with their
    /// properties, in batches under syncpoint: a move's gets and puts commit together, so no
    /// message is lost or doubled.
    #[allow(clippy::too_many_arguments)]
    pub fn transfer(
        &self,
        source: &str,
        target: &str,
        kind: Transfer,
        limit: Option<usize>,
        context: PutContext,
        new_msg_id: bool,
        ctl: &Control<'_>,
    ) -> OpOutcome {
        let fail = |e: String| OpOutcome {
            error: Some(e),
            ..OpOutcome::default()
        };
        if let Err(e) = self.check_no_pending() {
            return fail(e);
        }
        if source.trim() == target.trim() {
            return fail("Choose a target queue other than the source.".into());
        }
        let object = match self.open_output(target, context) {
            Ok(o) => o,
            Err(e) => return fail(e),
        };
        let outcome = self.each_message(
            source,
            kind == Transfer::Move,
            PropsOnGet::Handle,
            limit,
            ctl,
            |md, data, props| Self::put_one(&object, md, data, props, context, new_msg_id),
            || Ok(()),
        );
        let _ = object.close();
        outcome
    }

    /// Saves up to `limit` messages of `queue` to a file in dmpmqmsg's format, properties as
    /// RFH2 headers in the data. With `remove`, the messages are taken off the queue; each
    /// batch is written to disk before its gets are committed.
    #[allow(clippy::too_many_arguments)]
    pub fn save_queue(
        &self,
        queue: &str,
        path: &Path,
        remove: bool,
        limit: Option<usize>,
        style: DataStyle,
        header: &str,
        ctl: &Control<'_>,
    ) -> OpOutcome {
        let fail = |e: String| OpOutcome {
            error: Some(e),
            ..OpOutcome::default()
        };
        if let Err(e) = self.check_no_pending() {
            return fail(e);
        }
        let file = match std::fs::File::create(path) {
            Ok(f) => f,
            Err(e) => return fail(format!("Cannot write {}: {e}", path.display())),
        };
        let out = RefCell::new(std::io::BufWriter::new(file));
        if let Err(e) = out.borrow_mut().write_all(header.as_bytes()) {
            return fail(format!("Cannot write {}: {e}", path.display()));
        }
        let io_err = |e: std::io::Error| format!("Cannot write {}: {e}", path.display());
        self.each_message(
            queue,
            remove,
            PropsOnGet::Rfh2,
            limit,
            ctl,
            |md, data, _| {
                dump::write_message(&mut *out.borrow_mut(), &md_from_struct(md), data, style)
                    .map_err(io_err)
            },
            || {
                let mut out = out.borrow_mut();
                out.flush().map_err(io_err)?;
                if remove {
                    out.get_ref().sync_data().map_err(io_err)?;
                }
                Ok(())
            },
        )
    }

    /// Puts the messages of a dmpmqmsg file on `queue`, in batches under syncpoint.
    pub fn load_queue(
        &self,
        path: &Path,
        queue: &str,
        context: PutContext,
        new_msg_id: bool,
        ctl: &Control<'_>,
    ) -> OpOutcome {
        let mut outcome = OpOutcome::default();
        if let Err(e) = self.check_no_pending() {
            outcome.error = Some(e);
            return outcome;
        }
        let mut in_batch = 0;
        let result = (|| -> Result<(), String> {
            let file = std::fs::File::open(path)
                .map_err(|e| format!("Cannot read {}: {e}", path.display()))?;
            let object = self.open_output(queue, context)?;
            for message in DumpReader::new(std::io::BufReader::new(file)) {
                if ctl.cancel.load(Ordering::Relaxed) {
                    outcome.cancelled = true;
                    break;
                }
                let message = message.map_err(|e| format!("{}: {e}", path.display()))?;
                message
                    .md
                    .validate()
                    .map_err(|e| format!("Message {}: {e}", outcome.done + in_batch + 1))?;
                Self::put_one(
                    &object,
                    &md_to_struct(&message.md),
                    &message.data,
                    None,
                    context,
                    new_msg_id,
                )
                .map_err(|e| format!("Message {}: {e}", outcome.done + in_batch + 1))?;
                in_batch += 1;
                (ctl.progress)(outcome.done + in_batch);
                if in_batch == BATCH {
                    self.commit_batch()?;
                    outcome.done += in_batch;
                    in_batch = 0;
                }
            }
            self.commit_batch()?;
            outcome.done += in_batch;
            in_batch = 0;
            object.close().discard_warning().map_err(mq_err)?;
            Ok(())
        })();
        if let Err(e) = result {
            if in_batch > 0 {
                self.backout_batch();
            }
            outcome.error = Some(e);
        }
        outcome
    }

    /// The depth and use of a local queue (MQINQ). Fails for other queue types.
    pub fn queue_depth(&self, queue: &str) -> Result<QueueDepth, String> {
        let object = Object::open(
            &*self.conn,
            &(
                queue_name(queue)?,
                constants::MQOO_INQUIRE | constants::MQOO_FAIL_IF_QUIESCING,
            ),
        )
        .warn_as_error()
        .map_err(mq_err)?;
        let int = |a| -> Result<i32, String> {
            object
                .inquire_integer(a)
                .warn_as_error()
                .map_err(mq_err)?
                .ok_or_else(|| "No value.".to_string())
        };
        let depth = QueueDepth {
            depth: int(attribute::MQIA_CURRENT_Q_DEPTH)?,
            max_depth: int(attribute::MQIA_MAX_Q_DEPTH)?,
            open_input: int(attribute::MQIA_OPEN_INPUT_COUNT)?,
            open_output: int(attribute::MQIA_OPEN_OUTPUT_COUNT)?,
        };
        let _ = object.close();
        Ok(depth)
    }

    /// Lists the queue manager's queues with a PCF Inquire Queue command: put to the command
    /// server, the replies read from a temporary dynamic queue.
    pub fn list_queues(&self) -> Result<QueueList, String> {
        let needs = "Listing queues needs authority to open SYSTEM.DEFAULT.MODEL.QUEUE (+get, \
                     +dsp), to put to SYSTEM.ADMIN.COMMAND.QUEUE, and to display (+dsp) the queue \
                     manager and the queues";
        let model: QueueName = pcf::MODEL_QUEUE.parse().map_err(|e| format!("{e}"))?;
        let (reply, resolved): (Object<&Conn>, Option<QueueName>) = Object::open_with(
            &*self.conn,
            &(
                model,
                DynamicName("MQUTIL.*"),
                constants::MQOO_INPUT_EXCLUSIVE | constants::MQOO_FAIL_IF_QUIESCING,
            ),
        )
        .warn_as_error()
        .map_err(|e| format!("{e}. {needs}."))?;
        let reply_q = resolved
            .map(|q| q.to_string().trim().to_string())
            .ok_or("MQ did not name the reply queue.")?;

        let command: QueueName = pcf::COMMAND_QUEUE.parse().map_err(|e| format!("{e}"))?;
        let server = Object::open(
            &*self.conn,
            &(
                command,
                constants::MQOO_OUTPUT | constants::MQOO_FAIL_IF_QUIESCING,
            ),
        )
        .warn_as_error()
        .map_err(|e| format!("{e}. {needs}."))?;
        let md = md_to_struct(&Mqmd {
            msg_type: constants::MQMT_REQUEST.0,
            format: pcf::MQFMT_ADMIN.into(),
            reply_to_q: reply_q,
            // Thirty seconds: an unanswered command does not wait on the queue for ever.
            expiry: 300,
            persistence: crate::mqmd::MQPER_NOT_PERSISTENT,
            ..Mqmd::default()
        });
        let format = MessageFormat::from_mqmd(&md);
        let data = pcf::inquire_queues("*", crate::mqmd::MQENC_NATIVE);
        let _: structs::MQMD = server
            .put_message_with(
                &(
                    md,
                    constants::MQPMO_NO_SYNCPOINT
                        | constants::MQPMO_NEW_MSG_ID
                        | constants::MQPMO_FAIL_IF_QUIESCING,
                ),
                &(data.as_slice(), format),
            )
            .warn_as_error()
            .map_err(|e| format!("{e}. {needs}."))?;
        let _ = server.close();

        let mut responses = Vec::new();
        let mut buffer = vec![0u8; 64 * 1024];
        loop {
            let Completion(got, _) = reply
                .get_data_with::<structs::MQMD, _>(
                    &(
                        constants::MQGMO_NO_SYNCPOINT
                            | constants::MQGMO_FAIL_IF_QUIESCING
                            | constants::MQGMO_ACCEPT_TRUNCATED_MSG,
                        GetWait::Wait(10_000),
                        convert(GetOptions {
                            convert: true,
                            ..GetOptions::default()
                        }),
                    ),
                    &mut buffer,
                )
                .map_err(mq_err)?;
            let Some((data, md)) = got else {
                return Err(
                    "The command server did not answer within 10 seconds. Is it running \
                     (strmqcsv)?"
                        .into(),
                );
            };
            let r = pcf::parse_response(data, md.Encoding, md.CodedCharSetId)?;
            let last = r.last;
            responses.push(r);
            if last {
                break;
            }
        }
        let _ = reply.close();
        pcf::queues(&responses).map_err(|e| {
            if e.contains("NOT_AUTHORIZED") {
                format!("{e} {needs}.")
            } else {
                e
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_repo_hint_when_both_kdb_and_p12_exist() {
        let dir = std::env::temp_dir().join(format!("mqutil-keyrepo-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let stem = dir.join("client").display().to_string();
        std::fs::write(format!("{stem}.kdb"), b"").unwrap();
        assert_eq!(key_repo_hint(&stem), None);
        std::fs::write(format!("{stem}.p12"), b"").unwrap();
        assert!(
            key_repo_hint(&stem)
                .unwrap()
                .contains("MQ 10 uses the .p12")
        );
        // A full name says which one.
        assert_eq!(key_repo_hint(&format!("{stem}.kdb")), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn mqmd_round_trips_through_the_mq_structure() {
        let md = Mqmd {
            report: 0x100 | 0x80,
            msg_type: crate::mqmd::MQMT_REQUEST,
            expiry: 600,
            feedback: 0,
            encoding: 273,
            ccsid: 500,
            format: "MQHRF2".into(),
            priority: 7,
            persistence: 1,
            msg_id: [1; 24],
            correl_id: [2; 24],
            backout_count: 3,
            reply_to_q: "REPLY.Q".into(),
            reply_to_qmgr: "QM2".into(),
            user_id: "alice".into(),
            accounting_token: [9; 32],
            appl_identity_data: "ident".into(),
            put_appl_type: 6,
            put_appl_name: "payments".into(),
            put_date: "20261207".into(),
            put_time: "12345678".into(),
            appl_origin_data: "ORIG".into(),
            group_id: [4; 24],
            msg_seq_number: 5,
            offset: 100,
            msg_flags: 0x08 | 0x02,
            original_length: 4000,
        };
        let s = md_to_struct(&md);
        assert_eq!(s.Version, 2);
        assert_eq!(s.Format.map(|c| c as u8), *b"MQHRF2  ");
        assert_eq!(md_from_struct(&s), md);
    }

    /// The chain this app builds, read back by mqi's own header parser.
    #[test]
    fn mqi_reads_the_header_chains_we_build() {
        use crate::dlh::Dlh;
        use crate::headers::{Header as H, build_chain};
        use crate::rfh2::Rfh2;
        use mqi::header::Header;

        for encoding in [546, 273] {
            let dlh = Dlh {
                reason: 2053,
                dest_q: "APP.IN".into(),
                ..Dlh::new("", 1208, encoding)
            };
            let rfh = Rfh2 {
                folders: vec!["<usr><a>1</a></usr>".into()],
                ..Rfh2::new("MQSTR", 1208, encoding)
            };
            let mut data = build_chain(&[H::Dlh(dlh), H::Rfh2(rfh)], encoding, 1208).unwrap();
            data.extend_from_slice(b"body");
            let md = md_to_struct(&Mqmd {
                format: "MQDEAD".into(),
                encoding,
                ..Mqmd::default()
            });

            let items: Vec<_> = Header::iter(&data, MessageFormat::from_mqmd(&md))
                .collect::<Result<_, _>>()
                .expect("mqi parses the chain");
            assert_eq!(items.len(), 2, "encoding {encoding}");
            match &items[0].0 {
                Header::Dlh(d) => {
                    // mqi leaves the raw structure in the data's byte order.
                    let reason = if encoding == 273 {
                        2053i32.swap_bytes()
                    } else {
                        2053
                    };
                    assert_eq!(d.raw_header.Reason, reason, "encoding {encoding}");
                    assert_eq!(read_chars(&d.raw_header.DestQName), "APP.IN");
                }
                other => panic!("expected a DLH, got {other:?}"),
            }
            assert!(matches!(items[1].0, Header::Rfh2(_)));
            assert_eq!(items[0].1 + items[1].1, data.len() - 4);
            assert_eq!(items[1].2.fmt.to_string().trim(), "MQSTR");
        }
    }

    /// Every header kind in one chain, read back by mqi.
    #[test]
    fn mqi_reads_every_header_kind() {
        use crate::dlh::Dlh;
        use crate::fixed::{CIH, Fixed, IIH};
        use crate::headers::{Header as H, build_chain};
        use crate::rfh1::Rfh1;
        use crate::rfh2::Rfh2;
        use mqi::header::Header;

        // ASCII both byte orders, and EBCDIC as z/OS writes it.
        for (encoding, ccsid) in [(546, 1208), (273, 1208), (785, 500), (785, 37)] {
            let mut cih = Fixed::new(&CIH, "", ccsid, encoding);
            cih.set_text("TransactionId", "TRN1");
            let headers = [
                H::Dlh(Dlh {
                    dest_q: "Q".into(),
                    ..Dlh::new("", ccsid, encoding)
                }),
                H::Rfh1(Rfh1 {
                    name_values: "MQPSCommand Publish".into(),
                    ..Rfh1::new("", ccsid, encoding)
                }),
                H::Rfh2(Rfh2 {
                    folders: vec!["<usr><a>1</a></usr>".into()],
                    ..Rfh2::new("", ccsid, encoding)
                }),
                H::Fixed(Fixed::new(&IIH, "", ccsid, encoding)),
                H::Fixed(cih),
            ];
            let mut data = build_chain(&headers, encoding, ccsid).unwrap();
            let body = data.len();
            data.extend_from_slice(b"commarea");
            let md = md_to_struct(&Mqmd {
                format: "MQDEAD".into(),
                encoding,
                ccsid,
                ..Mqmd::default()
            });
            let items: Vec<_> = Header::iter(&data, MessageFormat::from_mqmd(&md))
                .collect::<Result<_, _>>()
                .expect("mqi parses the chain");
            let kinds: Vec<_> = items
                .iter()
                .map(|(h, _, _)| match h {
                    Header::Dlh(_) => "DLH",
                    Header::Rfh(_) => "RFH",
                    Header::Rfh2(_) => "RFH2",
                    Header::Iih(_) => "IIH",
                    Header::Cih(_) => "CIH",
                    Header::Dh(_) => "DH",
                })
                .collect();
            assert_eq!(
                kinds,
                ["DLH", "RFH", "RFH2", "IIH", "CIH"],
                "encoding {encoding}"
            );
            assert_eq!(
                items.iter().map(|(_, len, _)| len).sum::<usize>(),
                body,
                "encoding {encoding}"
            );
            // mqi keeps the raw bytes; in EBCDIC, "TRN1" is E3 D9 D5 F1.
            if let Header::Cih(c) = &items[4].0 {
                let raw = c.raw_header.TransactionId.map(|b| b as u8);
                let want: &[u8] = if ccsid == 1208 {
                    b"TRN1"
                } else {
                    &[0xE3, 0xD9, 0xD5, 0xF1]
                };
                assert_eq!(raw, want);
            }
        }
    }

    #[test]
    fn default_mqmd_matches_mq_format_none() {
        let md = Mqmd {
            format: String::new(),
            ..Mqmd::default()
        };
        let s = md_to_struct(&md);
        assert_eq!(s.Format.map(|c| c as u8), *b"        ");
        assert_eq!(md_from_struct(&s).format, "");
    }
}
