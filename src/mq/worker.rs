//! Runs MQ calls on a background thread so the window never blocks. The UI sends a [`Request`];
//! the worker replies with a [`Reply`] and calls the wake function so the UI redraws.

use std::cell::Cell;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;
use std::time::{Duration, Instant};

use super::session::{Control, Session};
use crate::dump::DataStyle;
use crate::model::{
    GetOptions, MessageInfo, OpOutcome, Profile, PutRequest, QueueDepth, RequestOutcome, Transfer,
    Uncommitted,
};
use crate::mqmd::PutContext;
use crate::pcf::QueueList;

pub enum Request {
    Connect {
        profile: Profile,
        password: String,
        key_password: String,
    },
    Disconnect,
    Put(PutRequest),
    Browse {
        queue: String,
        limit: usize,
        opts: GetOptions,
    },
    Get {
        queue: String,
        msg_id: Option<[u8; 24]>,
        opts: GetOptions,
    },
    Commit,
    Backout,
    ListQueues,
    /// Removes every message.
    EmptyQueue {
        queue: String,
    },
    /// Copies or moves messages to another queue.
    Transfer {
        source: String,
        target: String,
        kind: Transfer,
        limit: Option<usize>,
        context: PutContext,
        new_msg_id: bool,
    },
    /// Saves messages to a dmpmqmsg file.
    SaveQueue {
        queue: String,
        path: PathBuf,
        remove: bool,
        limit: Option<usize>,
        style: DataStyle,
        qmgr: String,
    },
    /// Puts copies of a message.
    PutMany {
        put: PutRequest,
        count: usize,
    },
    /// Puts a request and waits for its reply.
    Request {
        put: PutRequest,
        /// Blank for a temporary dynamic queue.
        reply_queue: String,
        wait_secs: u32,
        opts: GetOptions,
    },
    /// Puts the messages of a dmpmqmsg file.
    LoadQueue {
        path: PathBuf,
        queue: String,
        context: PutContext,
        new_msg_id: bool,
    },
}

#[derive(Debug)]
pub enum Reply {
    Connected {
        qmgr: String,
    },
    Disconnected,
    Put {
        queue: String,
        msg_id: [u8; 24],
    },
    Browsed {
        queue: String,
        messages: Vec<MessageInfo>,
        more: bool,
        /// The queue's depth, when it is a local queue the user may inquire on.
        depth: Option<QueueDepth>,
    },
    Got {
        queue: String,
        message: Option<Box<MessageInfo>>,
    },
    Committed(Uncommitted),
    BackedOut(Uncommitted),
    Queues(QueueList),
    Failed {
        action: &'static str,
        error: String,
    },
    /// Sent after every reply while connected: the gets and puts not yet committed.
    Pending(Uncommitted),
    /// A request was put; `outcome` has its reply, if one came.
    Replied {
        queue: String,
        outcome: Box<RequestOutcome>,
    },
    /// Sent while a whole-queue operation runs: the messages done so far (for a request, the
    /// seconds waited so far).
    Progress {
        done: usize,
    },
    /// A whole-queue operation ended; `queues` are the queues it changed.
    QueueOp {
        action: &'static str,
        outcome: OpOutcome,
        queues: Vec<String>,
    },
}

pub struct Worker {
    requests: Sender<Request>,
    replies: Receiver<Reply>,
    /// Stops a whole-queue operation after its current message.
    cancel: Arc<AtomicBool>,
}

impl Worker {
    /// Starts the thread. `wake` runs after each reply is sent.
    pub fn start(wake: impl Fn() + Send + 'static) -> Worker {
        let (requests, inbox) = channel::<Request>();
        let (outbox, replies) = channel::<Reply>();
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        thread::Builder::new()
            .name("mq-worker".into())
            .spawn(move || run(inbox, outbox, wake, &flag))
            .expect("start MQ worker thread");
        Worker {
            requests,
            replies,
            cancel,
        }
    }

    /// Asks the whole-queue operation that is running to stop; what it has done is kept.
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    pub fn send(&self, request: Request) {
        let _ = self.requests.send(request);
    }

    pub fn try_recv(&self) -> Option<Reply> {
        self.replies.try_recv().ok()
    }
}

fn run(inbox: Receiver<Request>, outbox: Sender<Reply>, wake: impl Fn(), cancel: &AtomicBool) {
    let mut session: Option<Session> = None;
    for request in inbox {
        cancel.store(false, Ordering::Relaxed);
        // Progress at most every 150 ms, so the UI is not flooded.
        let last = Cell::new(Instant::now());
        let progress = |done: usize| {
            if last.get().elapsed() >= Duration::from_millis(150) {
                last.set(Instant::now());
                let _ = outbox.send(Reply::Progress { done });
                wake();
            }
        };
        let ctl = Control {
            cancel,
            progress: &progress,
        };
        let reply = handle(&mut session, request, &ctl);
        if outbox.send(reply).is_err() {
            break;
        }
        if let Some(s) = &session
            && outbox.send(Reply::Pending(s.uncommitted())).is_err()
        {
            break;
        }
        wake();
    }
    if let Some(s) = session {
        let _ = s.disconnect();
    }
}

fn handle(session: &mut Option<Session>, request: Request, ctl: &Control<'_>) -> Reply {
    let failed = |action, error| Reply::Failed { action, error };
    match request {
        Request::Connect {
            profile,
            password,
            key_password,
        } => {
            if let Some(old) = session.take() {
                let _ = old.disconnect();
            }
            match Session::connect(&profile, &password, &key_password) {
                Ok(s) => {
                    *session = Some(s);
                    let qmgr = if profile.qmgr.trim().is_empty() {
                        "(default)".to_string()
                    } else {
                        profile.qmgr.trim().to_string()
                    };
                    Reply::Connected { qmgr }
                }
                Err(e) => failed("Connect", e),
            }
        }
        Request::Disconnect => match session.take() {
            Some(s) => match s.disconnect() {
                Ok(()) => Reply::Disconnected,
                Err(e) => failed("Disconnect", e),
            },
            None => Reply::Disconnected,
        },
        Request::Put(req) => match session.as_ref() {
            None => failed("Put", "Not connected.".into()),
            Some(s) => match s.put(&req) {
                Ok(msg_id) => Reply::Put {
                    queue: req.queue.trim().to_string(),
                    msg_id,
                },
                Err(e) => failed("Put", e),
            },
        },
        Request::Browse { queue, limit, opts } => match session.as_ref() {
            None => failed("Browse", "Not connected.".into()),
            Some(s) => match s.browse(&queue, limit, opts) {
                Ok((messages, more)) => Reply::Browsed {
                    depth: s.queue_depth(&queue).ok(),
                    queue: queue.trim().to_string(),
                    messages,
                    more,
                },
                Err(e) => failed("Browse", e),
            },
        },
        Request::Get {
            queue,
            msg_id,
            opts,
        } => match session.as_ref() {
            None => failed("Get", "Not connected.".into()),
            Some(s) => match s.get(&queue, msg_id, opts) {
                Ok(message) => Reply::Got {
                    queue: queue.trim().to_string(),
                    message: message.map(Box::new),
                },
                Err(e) => failed("Get", e),
            },
        },
        Request::Commit => match session.as_ref() {
            None => failed("Commit", "Not connected.".into()),
            Some(s) => match s.commit() {
                Ok(done) => Reply::Committed(done),
                Err(e) => failed("Commit", e),
            },
        },
        Request::Backout => match session.as_ref() {
            None => failed("Back out", "Not connected.".into()),
            Some(s) => match s.backout() {
                Ok(done) => Reply::BackedOut(done),
                Err(e) => failed("Back out", e),
            },
        },
        Request::ListQueues => match session.as_ref() {
            None => failed("List queues", "Not connected.".into()),
            Some(s) => match s.list_queues() {
                Ok(queues) => Reply::Queues(queues),
                Err(e) => failed("List queues", e),
            },
        },
        Request::PutMany { put, count } => match session.as_ref() {
            None => failed("Put", "Not connected.".into()),
            Some(s) => Reply::QueueOp {
                action: "Put",
                outcome: s.put_many(&put, count, ctl),
                queues: vec![put.queue.trim().to_string()],
            },
        },
        Request::Request {
            put,
            reply_queue,
            wait_secs,
            opts,
        } => match session.as_ref() {
            None => failed("Request", "Not connected.".into()),
            Some(s) => match s.request(&put, &reply_queue, wait_secs, opts, ctl) {
                Ok(outcome) => Reply::Replied {
                    queue: put.queue.trim().to_string(),
                    outcome: Box::new(outcome),
                },
                Err(e) => failed("Request", e),
            },
        },
        Request::EmptyQueue { queue } => match session.as_ref() {
            None => failed("Empty queue", "Not connected.".into()),
            Some(s) => Reply::QueueOp {
                action: "Empty queue",
                outcome: s.empty_queue(&queue, ctl),
                queues: vec![queue.trim().to_string()],
            },
        },
        Request::Transfer {
            source,
            target,
            kind,
            limit,
            context,
            new_msg_id,
        } => {
            let action = match kind {
                Transfer::Copy => "Copy",
                Transfer::Move => "Move",
            };
            match session.as_ref() {
                None => failed(action, "Not connected.".into()),
                Some(s) => Reply::QueueOp {
                    action,
                    outcome: s.transfer(&source, &target, kind, limit, context, new_msg_id, ctl),
                    queues: vec![source.trim().to_string(), target.trim().to_string()],
                },
            }
        }
        Request::SaveQueue {
            queue,
            path,
            remove,
            limit,
            style,
            qmgr,
        } => match session.as_ref() {
            None => failed("Save queue", "Not connected.".into()),
            Some(s) => {
                let created = crate::rfh2_forms::format_millis(crate::rfh2_forms::now_millis());
                let header = crate::dump::header(&qmgr, queue.trim(), &created);
                Reply::QueueOp {
                    action: "Save queue",
                    outcome: s.save_queue(&queue, &path, remove, limit, style, &header, ctl),
                    queues: vec![queue.trim().to_string()],
                }
            }
        },
        Request::LoadQueue {
            path,
            queue,
            context,
            new_msg_id,
        } => match session.as_ref() {
            None => failed("Load queue", "Not connected.".into()),
            Some(s) => Reply::QueueOp {
                action: "Load queue",
                outcome: s.load_queue(&path, &queue, context, new_msg_id, ctl),
                queues: vec![queue.trim().to_string()],
            },
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::props::PropsOnGet;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    fn wait_reply(w: &Worker) -> Reply {
        for _ in 0..200 {
            if let Some(r) = w.try_recv() {
                return r;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("no reply");
    }

    #[test]
    fn requests_without_connection_fail_and_wake() {
        let wakes = Arc::new(AtomicUsize::new(0));
        let counter = wakes.clone();
        let w = Worker::start(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        });
        w.send(Request::Browse {
            queue: "Q".into(),
            limit: 10,
            opts: PropsOnGet::Handle.into(),
        });
        assert!(matches!(
            wait_reply(&w),
            Reply::Failed {
                action: "Browse",
                ..
            }
        ));
        w.send(Request::Get {
            queue: "Q".into(),
            msg_id: None,
            opts: PropsOnGet::Handle.into(),
        });
        assert!(matches!(
            wait_reply(&w),
            Reply::Failed { action: "Get", .. }
        ));
        w.send(Request::Disconnect);
        assert!(matches!(wait_reply(&w), Reply::Disconnected));
        assert_eq!(wakes.load(Ordering::SeqCst), 3);
    }
}
