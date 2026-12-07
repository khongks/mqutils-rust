//! Put, browse and get against a real queue manager.
//!
//! Skipped unless MQUTIL_TEST_MQSERVER is set, e.g. with the IBM MQ developer container:
//!
//! ```sh
//! docker run --env LICENSE=accept --env MQ_QMGR_NAME=QM1 --env MQ_APP_PASSWORD=passw0rd \
//!   --publish 1414:1414 --detach --rm --name QM1 icr.io/ibm-messaging/mq:latest
//! MQUTIL_TEST_MQSERVER='DEV.APP.SVRCONN/TCP/localhost(1414)' MQUTIL_TEST_PASSWORD=passw0rd cargo test
//! ```
//! Optional: MQUTIL_TEST_QMGR (default QM1), MQUTIL_TEST_USER (default app),
//! MQUTIL_TEST_QUEUE (default DEV.QUEUE.2; the test empties it).

use mqutil::model::{ConnectMode, Profile, PutRequest};
use mqutil::mq::session::Session;
use mqutil::mqmd::{MQMT_REQUEST, MQPER_NOT_PERSISTENT, Mqmd, PutContext};
use mqutil::props::{PropKind, PropValue, Property, PropsOnGet};
use mqutil::rfh2::{self, Rfh2};

/// Tests that use DEV.QUEUE.1 take turns.
static QUEUE_1: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// A non-persistent put request with MQ's defaults and `format`.
fn request(queue: &str, data: &[u8], format: &str) -> PutRequest {
    PutRequest {
        queue: queue.to_string(),
        md: Mqmd {
            format: format.into(),
            persistence: MQPER_NOT_PERSISTENT,
            ..Mqmd::default()
        },
        data: data.to_vec(),
        new_msg_id: true,
        context: PutContext::Default,
        properties: Vec::new(),
        syncpoint: false,
    }
}

fn env(name: &str, default: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| default.to_string())
}

fn profile(mqserver: &str) -> Profile {
    let (channel, rest) = mqserver
        .split_once("/TCP/")
        .expect("MQSERVER is CHANNEL/TCP/host(port)");
    let (host, port) = rest
        .trim_end_matches(')')
        .split_once('(')
        .expect("host(port)");
    Profile {
        name: "test".into(),
        qmgr: env("MQUTIL_TEST_QMGR", "QM1"),
        mode: ConnectMode::Client {
            channel: channel.into(),
            host: host.into(),
            port: port.parse().unwrap(),
        },
        user: env("MQUTIL_TEST_USER", "app"),
        tls: Default::default(),
    }
}

#[test]
fn put_browse_get_round_trip() {
    let Ok(mqserver) = std::env::var("MQUTIL_TEST_MQSERVER") else {
        eprintln!("MQUTIL_TEST_MQSERVER not set; skipping");
        return;
    };
    let queue = env("MQUTIL_TEST_QUEUE", "DEV.QUEUE.2");
    let session = Session::connect(&profile(&mqserver), &env("MQUTIL_TEST_PASSWORD", ""), "")
        .expect("connect");

    while session
        .get(&queue, None, PropsOnGet::Handle)
        .expect("drain")
        .is_some()
    {}

    let put = |body: &[u8], format| session.put(&request(&queue, body, format)).expect("put");
    let first = put(b"hello from mqutil", "MQSTR");
    let second = put(&[0, 1, 2, 255], "");
    let third = put("tschüss €".as_bytes(), "MQSTR");
    assert_ne!(first, second);

    let (all, more) = session
        .browse(&queue, 10, PropsOnGet::Handle)
        .expect("browse");
    assert!(!more);
    assert_eq!(all.len(), 3);
    assert_eq!(all[0].md.msg_id, first);
    assert_eq!(all[0].md.format, "MQSTR");
    assert_eq!(all[0].md.ccsid, 1208);
    assert_eq!(all[0].md.persistence, 0);
    assert_eq!(all[0].data, b"hello from mqutil");
    assert_eq!(all[1].md.format, "");
    assert_eq!(all[1].data, [0, 1, 2, 255]);
    assert_eq!(all[2].data, "tschüss €".as_bytes());
    assert_eq!(
        all.iter().map(|m| m.position).collect::<Vec<_>>(),
        [1, 2, 3]
    );

    let (two, more) = session
        .browse(&queue, 2, PropsOnGet::Handle)
        .expect("browse with limit");
    assert_eq!(two.len(), 2);
    assert!(more);

    // Get a message from the middle by MsgId, then the first in order.
    let got = session
        .get(&queue, Some(second), PropsOnGet::Handle)
        .expect("get by id")
        .expect("message");
    assert_eq!(got.md.msg_id, second);
    let got = session
        .get(&queue, None, PropsOnGet::Handle)
        .expect("get first")
        .expect("message");
    assert_eq!(got.md.msg_id, first);
    let (left, _) = session
        .browse(&queue, 10, PropsOnGet::Handle)
        .expect("browse after get");
    assert_eq!(
        left.iter().map(|m| m.md.msg_id).collect::<Vec<_>>(),
        [third]
    );

    // A browse keeps the first 1 MB of a bigger message; a get removes and keeps all of it.
    let mut big = vec![b'x'; mqutil::model::MAX_KEEP + 10];
    big[mqutil::model::MAX_KEEP + 9] = b'!';
    put(&big, "MQSTR");
    let (listed, _) = session
        .browse(&queue, 10, PropsOnGet::Handle)
        .expect("browse big");
    assert!(listed[1].truncated());
    assert_eq!(listed[1].data.len(), mqutil::model::MAX_KEEP);
    session
        .get(&queue, None, PropsOnGet::Handle)
        .expect("get third");
    let got = session
        .get(&queue, None, PropsOnGet::Handle)
        .expect("get big")
        .expect("message");
    assert_eq!(got.length, big.len());
    assert!(!got.truncated());
    assert_eq!(got.data, big);
    assert!(
        session
            .get(&queue, None, PropsOnGet::Handle)
            .expect("empty")
            .is_none()
    );

    assert!(
        session
            .browse("NO.SUCH.QUEUE", 1, PropsOnGet::Handle)
            .unwrap_err()
            .contains("UNKNOWN_OBJECT_NAME")
    );
    session.disconnect().expect("disconnect");
}

/// TLS against a queue manager whose channel has SSLCIPH set. Skipped unless
/// MQUTIL_TEST_TLS_MQSERVER and MQUTIL_TEST_TLS_KEYREPO are set. The key repository is a `.kdb`
/// stem with a stash file, or a `.p12` file with MQUTIL_TEST_TLS_KEYPASSWORD. Optional:
/// MQUTIL_TEST_TLS_QMGR (default QMTLS), MQUTIL_TEST_TLS_CIPHER (default ANY_TLS12_OR_HIGHER).
#[test]
fn tls_connect_put_get() {
    let (Ok(mqserver), Ok(key_repo)) = (
        std::env::var("MQUTIL_TEST_TLS_MQSERVER"),
        std::env::var("MQUTIL_TEST_TLS_KEYREPO"),
    ) else {
        eprintln!("MQUTIL_TEST_TLS_MQSERVER or MQUTIL_TEST_TLS_KEYREPO not set; skipping");
        return;
    };
    let password = env("MQUTIL_TEST_PASSWORD", "");
    let key_password = env("MQUTIL_TEST_TLS_KEYPASSWORD", "");
    let mut p = profile(&mqserver);
    p.qmgr = env("MQUTIL_TEST_TLS_QMGR", "QMTLS");

    // The channel requires TLS, so a plain connection is refused.
    let err = Session::connect(&p, &password, &key_password)
        .err()
        .expect("plain connect must fail");
    assert!(
        err.contains("SSL_INITIALIZATION_ERROR")
            || err.contains("CONNECTION_BROKEN")
            || err.contains("SSL"),
        "{err}"
    );

    p.tls.enabled = true;
    p.tls.key_repo = key_repo;
    p.tls.cipher = env("MQUTIL_TEST_TLS_CIPHER", "");
    let session = Session::connect(&p, &password, &key_password).expect("TLS connect");
    let queue = "DEV.QUEUE.3".to_string();
    while session
        .get(&queue, None, PropsOnGet::Handle)
        .expect("drain")
        .is_some()
    {}
    let id = session
        .put(&request(&queue, b"over TLS", "MQSTR"))
        .expect("put");
    let got = session
        .get(&queue, None, PropsOnGet::Handle)
        .expect("get")
        .expect("message");
    assert_eq!((got.md.msg_id, got.data.as_slice()), (id, &b"over TLS"[..]));
    session.disconnect().expect("disconnect");

    // A cipher the channel does not accept is refused.
    p.tls.cipher = "TLS_RSA_WITH_AES_128_CBC_SHA256".into();
    assert!(Session::connect(&p, &password, &key_password).is_err());
}

/// Every MQMD field the editor sets reaches the queue, and a given MsgId is kept.
#[test]
fn mqmd_fields_survive_put_and_browse() {
    let Ok(mqserver) = std::env::var("MQUTIL_TEST_MQSERVER") else {
        eprintln!("MQUTIL_TEST_MQSERVER not set; skipping");
        return;
    };
    let _turn = QUEUE_1.lock().unwrap_or_else(|e| e.into_inner());
    let queue = env("MQUTIL_TEST_QUEUE_MD", "DEV.QUEUE.1");
    let session = Session::connect(&profile(&mqserver), &env("MQUTIL_TEST_PASSWORD", ""), "")
        .expect("connect");
    while session
        .get(&queue, None, PropsOnGet::Handle)
        .expect("drain")
        .is_some()
    {}

    let mut msg_id = [0u8; 24];
    msg_id[..9].copy_from_slice(b"MQUTIL-ID");
    let md = Mqmd {
        // Exception reports, pass MsgId: MQ sends an exception report only if the message
        // cannot be delivered, so this test leaves nothing on the dead-letter queue.
        report: 0x0100_0000 | 0x80,
        msg_type: MQMT_REQUEST,
        expiry: 36_000,
        feedback: 0,
        encoding: 273,
        ccsid: 500,
        format: "MYFMT".into(),
        priority: 7,
        persistence: MQPER_NOT_PERSISTENT,
        msg_id,
        correl_id: [0xC1; 24],
        reply_to_q: "DEV.QUEUE.2".into(),
        reply_to_qmgr: "QM1".into(),
        ..Mqmd::default()
    };
    let req = PutRequest {
        queue: queue.clone(),
        md: md.clone(),
        data: vec![0xC1, 0xC2, 0xC3],
        new_msg_id: false,
        context: PutContext::Default,
        properties: Vec::new(),
        syncpoint: false,
    };
    assert_eq!(session.put(&req).expect("put"), msg_id);

    let (got, _) = session
        .browse(&queue, 1, PropsOnGet::Handle)
        .expect("browse");
    let b = &got[0].md;
    assert_eq!(
        (
            b.report,
            b.msg_type,
            b.encoding,
            b.ccsid,
            b.format.as_str(),
            b.priority,
            b.persistence
        ),
        (md.report, md.msg_type, 273, 500, "MYFMT", 7, 0)
    );
    assert_eq!((b.msg_id, b.correl_id), (msg_id, [0xC1; 24]));
    assert_eq!(
        (b.reply_to_q.as_str(), b.reply_to_qmgr.as_str()),
        ("DEV.QUEUE.2", "QM1")
    );
    // MQ counts expiry down from when the message was put.
    assert!(b.expiry > 0 && b.expiry <= 36_000, "expiry {}", b.expiry);
    // Default context: MQ fills in who put it.
    assert_eq!(b.user_id, env("MQUTIL_TEST_USER", "app"));
    assert_eq!(got[0].data, [0xC1, 0xC2, 0xC3]);

    // Set-all context needs authority the developer `app` user may not have: either MQ takes
    // the editor's values or refuses with MQRC_NOT_AUTHORIZED.
    let mut all = req.clone();
    all.new_msg_id = true;
    all.context = PutContext::SetAll;
    all.md.put_appl_name = "mqutil-test".into();
    all.md.appl_identity_data = "ident".into();
    all.md.put_date = "20260101".into();
    all.md.put_time = "12000000".into();
    match session.put(&all) {
        Ok(_) => {
            let (got, _) = session
                .browse(&queue, 2, PropsOnGet::Handle)
                .expect("browse");
            let m = &got[1].md;
            assert_eq!(
                (m.put_appl_name.as_str(), m.appl_identity_data.as_str()),
                ("mqutil-test", "ident")
            );
            assert_eq!(m.put_timestamp(), "2026-01-01 12:00:00.00");
            eprintln!("set all context: accepted");
        }
        Err(e) => {
            assert!(e.contains("NOT_AUTHORIZED"), "{e}");
            eprintln!("set all context: refused ({e})");
        }
    }
    while session
        .get(&queue, None, PropsOnGet::Handle)
        .expect("drain")
        .is_some()
    {}
    session.disconnect().expect("disconnect");
}

#[test]
fn properties_and_rfh2_round_trip() {
    let Ok(mqserver) = std::env::var("MQUTIL_TEST_MQSERVER") else {
        eprintln!("MQUTIL_TEST_MQSERVER not set; skipping");
        return;
    };
    let _turn = QUEUE_1.lock().unwrap_or_else(|e| e.into_inner());
    let queue = env("MQUTIL_TEST_QUEUE_MD", "DEV.QUEUE.1");
    let session = Session::connect(&profile(&mqserver), &env("MQUTIL_TEST_PASSWORD", ""), "")
        .expect("connect");
    while session
        .get(&queue, None, PropsOnGet::Handle)
        .expect("drain")
        .is_some()
    {}

    // Properties of every type go out through a handle and come back the same.
    let props = vec![
        (
            "myString".to_string(),
            PropValue::String("héllo wörld".into()),
        ),
        ("myBool".to_string(), PropValue::Boolean(true)),
        ("myInt8".to_string(), PropValue::Int8(-8)),
        ("myInt16".to_string(), PropValue::Int16(1600)),
        ("myInt32".to_string(), PropValue::Int32(-320000)),
        ("myInt64".to_string(), PropValue::Int64(1 << 40)),
        ("myFloat32".to_string(), PropValue::Float32(1.5)),
        ("myFloat64".to_string(), PropValue::Float64(-2.25)),
        ("myBytes".to_string(), PropValue::Bytes(vec![0, 0xAB, 0xFF])),
    ];
    let mut req = request(&queue, b"with properties", "MQSTR");
    req.properties = props.clone();
    let id = session.put(&req).expect("put with properties");

    let (browsed, _) = session
        .browse(&queue, 1, PropsOnGet::Handle)
        .expect("browse");
    let expected: Vec<Property> = props
        .iter()
        .map(|(n, v)| Property::from_value(n.clone(), v))
        .collect();
    for p in &expected {
        assert!(
            browsed[0].properties.contains(p),
            "missing {p:?} in {:?}",
            browsed[0].properties
        );
    }
    assert_eq!(browsed[0].data, b"with properties");

    // Asked for as RFH2, the same message has its properties in a usr folder and no handle.
    let (forced, _) = session
        .browse(&queue, 1, PropsOnGet::Rfh2)
        .expect("browse as RFH2");
    let m = &forced[0];
    assert!(m.properties.is_empty());
    assert_eq!(m.md.format.trim(), "MQHRF2");
    let (header, len) = rfh2::parse(&m.data, m.md.encoding, m.md.ccsid).expect("RFH2");
    assert_eq!(&m.data[len..], b"with properties");
    assert_eq!(header.format.trim(), "MQSTR");
    let usr = header
        .folders
        .iter()
        .find(|f| rfh2::folder_name(f) == "usr")
        .expect("usr folder");
    let flat = rfh2::parse_flat(usr).expect("flat usr");
    let int32 = flat
        .fields
        .iter()
        .find(|f| f.name == "myInt32")
        .expect("myInt32");
    assert_eq!((int32.dt.as_str(), int32.value.as_str()), ("i4", "-320000"));

    let got = session
        .get(&queue, Some(id), PropsOnGet::Handle)
        .expect("get")
        .expect("message");
    assert_eq!(got.properties.len(), expected.len(), "{:?}", got.properties);

    // An RFH2 put as data: MQ turns its usr folder into properties for a handle reader, and keeps
    // the other folders in the data.
    let header = Rfh2 {
        folders: vec![
            "<mcd><Msd>jms_text</Msd></mcd>".into(),
            "<usr><colour>blue</colour><size dt='i4'>42</size></usr>".into(),
        ],
        ..Rfh2::new("MQSTR", 1208, 546)
    };
    let mut data = rfh2::build(&header, 546, 1208).expect("build");
    data.extend_from_slice(b"rfh2 body");
    let id = session
        .put(&request(&queue, &data, "MQHRF2"))
        .expect("put RFH2");
    let (as_rfh2, _) = session
        .browse(&queue, 1, PropsOnGet::Rfh2)
        .expect("browse RFH2");
    let (back, len) = rfh2::parse(
        &as_rfh2[0].data,
        as_rfh2[0].md.encoding,
        as_rfh2[0].md.ccsid,
    )
    .expect("RFH2 back");
    assert_eq!(&as_rfh2[0].data[len..], b"rfh2 body");
    assert!(
        back.folders
            .iter()
            .any(|f| f.contains("<colour>blue</colour>")),
        "{back:?}"
    );
    let (as_props, _) = session
        .browse(&queue, 1, PropsOnGet::Handle)
        .expect("browse handle");
    let size = Property {
        name: "size".into(),
        kind: PropKind::Int32,
        value: "42".into(),
    };
    assert!(
        as_props[0].properties.contains(&size),
        "{:?}",
        as_props[0].properties
    );
    session
        .get(&queue, Some(id), PropsOnGet::Handle)
        .expect("get RFH2")
        .expect("message");

    // A property MQ rejects is reported with its name.
    let mut bad = request(&queue, b"x", "MQSTR");
    bad.properties = vec![("Root.MQMD.x".into(), PropValue::Int32(1))];
    let err = session.put(&bad).expect_err("bad property name");
    assert!(err.contains("Root.MQMD.x"), "{err}");
    while session
        .get(&queue, None, PropsOnGet::Handle)
        .expect("drain")
        .is_some()
    {}
}

#[test]
fn group_fields_survive_put_and_get() {
    let Ok(mqserver) = std::env::var("MQUTIL_TEST_MQSERVER") else {
        eprintln!("MQUTIL_TEST_MQSERVER not set; skipping");
        return;
    };
    let _turn = QUEUE_1.lock().unwrap_or_else(|e| e.into_inner());
    let queue = env("MQUTIL_TEST_QUEUE_MD", "DEV.QUEUE.1");
    let session = Session::connect(&profile(&mqserver), &env("MQUTIL_TEST_PASSWORD", ""), "")
        .expect("connect");
    while session
        .get(&queue, None, PropsOnGet::Handle)
        .expect("drain")
        .is_some()
    {}

    let group_id = [0x47; 24];
    let mut ids = Vec::new();
    for (seq, flags, body) in [(1, 0x08, &b"first"[..]), (2, 0x08 | 0x10, &b"last"[..])] {
        let mut req = request(&queue, body, "MQSTR");
        req.md.group_id = group_id;
        req.md.msg_seq_number = seq;
        req.md.msg_flags = flags;
        ids.push(session.put(&req).expect("put in group"));
    }
    let (got, _) = session
        .browse(&queue, 10, PropsOnGet::Handle)
        .expect("browse");
    assert_eq!(got.len(), 2);
    for (m, (seq, flags, body)) in got
        .iter()
        .zip([(1, 0x08, &b"first"[..]), (2, 0x18, &b"last"[..])])
    {
        assert_eq!(m.md.group_id, group_id);
        assert_eq!((m.md.msg_seq_number, m.md.msg_flags), (seq, flags));
        // A version 2 MQMD on get: no MQMDE in front of the data.
        assert_eq!(m.data, body);
        assert_eq!(m.md.format.trim(), "MQSTR");
    }
    let last = session
        .get(&queue, Some(ids[1]), PropsOnGet::Handle)
        .expect("get")
        .expect("last");
    assert_eq!(
        (
            last.md.msg_seq_number,
            last.md.msg_flags,
            last.data.as_slice()
        ),
        (2, 0x18, &b"last"[..])
    );
    while session
        .get(&queue, None, PropsOnGet::Handle)
        .expect("drain")
        .is_some()
    {}
}

#[test]
fn dead_letter_chain_round_trips_and_reroutes() {
    use mqutil::dlh::Dlh;
    use mqutil::editor::Editor;
    use mqutil::header_edit::{HeaderAction, HeaderEdit};
    use mqutil::headers::{Header, build_chain, parse_chain};

    let Ok(mqserver) = std::env::var("MQUTIL_TEST_MQSERVER") else {
        eprintln!("MQUTIL_TEST_MQSERVER not set; skipping");
        return;
    };
    let _turn = QUEUE_1.lock().unwrap_or_else(|e| e.into_inner());
    let queue = env("MQUTIL_TEST_QUEUE_MD", "DEV.QUEUE.1");
    let session = Session::connect(&profile(&mqserver), &env("MQUTIL_TEST_PASSWORD", ""), "")
        .expect("connect");
    while session
        .get(&queue, None, PropsOnGet::Handle)
        .expect("drain")
        .is_some()
    {}

    // What a channel would leave on the dead-letter queue: DLH, then the original RFH2 message.
    let dlh = Dlh {
        reason: 2053,
        dest_q: queue.clone(),
        dest_qmgr: "QM1".into(),
        put_appl_type: 6,
        put_appl_name: "amqrmppa".into(),
        ..Dlh::new("", 1208, 546)
    };
    let rfh = Rfh2 {
        folders: vec!["<usr><orderId dt='i4'>42</orderId></usr>".into()],
        ..Rfh2::new("MQSTR", 1208, 546)
    };
    let mut data = build_chain(&[Header::Dlh(dlh), Header::Rfh2(rfh)], 546, 1208).expect("build");
    data.extend_from_slice(b"order 42");
    session
        .put(&request(&queue, &data, "MQDEAD"))
        .expect("put DLH chain");

    // Asked for as RFH2, MQ returns the chain as it was put.
    let (as_rfh2, _) = session
        .browse(&queue, 1, PropsOnGet::Rfh2)
        .expect("browse as RFH2");
    assert_eq!(as_rfh2[0].md.format.trim(), "MQDEAD");
    assert_eq!(as_rfh2[0].data, data);
    assert_eq!(as_rfh2[0].preview(), "order 42");

    // Asked for as properties, MQ takes the RFH2 out from behind the DLH as well: the DLH then
    // describes the body, and orderId is a property.
    let (as_props, _) = session
        .browse(&queue, 1, PropsOnGet::Handle)
        .expect("browse");
    let m = &as_props[0];
    let order = Property {
        name: "orderId".into(),
        kind: PropKind::Int32,
        value: "42".into(),
    };
    assert!(m.properties.contains(&order), "{:?}", m.properties);
    let chain = parse_chain(&m.data, &m.md.format, m.md.encoding, m.md.ccsid);
    assert_eq!(chain.headers.len(), 1);
    assert_eq!(chain.headers[0].next().format, "MQSTR");
    assert_eq!(&m.data[chain.body..], b"order 42");

    // Either way, the editor splits it, and re-routing drops the DLH and puts the rest, with the
    // properties or the RFH2, to the destination.
    for (m, headers) in [(&as_rfh2[0], 2), (m, 1)] {
        let mut e = Editor::default();
        e.load_message(m, "DLQ".into());
        assert_eq!(e.headers.len(), headers);
        assert!(matches!(&e.headers[0], HeaderEdit::Dlh(d) if d.reason == 2053));
        assert_eq!(e.data, b"order 42");
        let (_, dest) = e.header_action(HeaderAction::Reroute(0));
        let dest = dest.expect("destination");
        let id = session
            .put(&e.put_request(&dest).expect("request"))
            .expect("re-put");

        let got = session
            .get(&dest, Some(id), PropsOnGet::Rfh2)
            .expect("get")
            .expect("re-routed");
        assert_eq!(got.md.format.trim(), "MQHRF2");
        let chain = parse_chain(&got.data, &got.md.format, got.md.encoding, got.md.ccsid);
        assert_eq!(chain.error, None);
        assert_eq!(chain.headers.len(), 1);
        assert_eq!(&got.data[chain.body..], b"order 42");
        let Header::Rfh2(back) = &chain.headers[0] else {
            panic!("RFH2 first")
        };
        assert!(
            back.folders
                .iter()
                .any(|f| f.contains("<orderId dt='i4'>42</orderId>")),
            "{back:?}"
        );
    }
    while session
        .get(&queue, None, PropsOnGet::Handle)
        .expect("drain")
        .is_some()
    {}
}

/// Reads a dead-letter header written by MQ itself. The test makes one: a message whose
/// confirm-on-arrival report goes to a reply queue that does not exist, so MQ puts the report on
/// the dead-letter queue. Set MQUTIL_TEST_DLQ to the queue manager's dead-letter queue. The test
/// removes the message it made; any others there are parsed too.
#[test]
fn real_dead_letter_queue_parses() {
    use mqutil::dlh::reason_name;
    use mqutil::headers::{Header, parse_chain};
    use mqutil::model::{GetOptions, Match};

    let Ok(dlq) = std::env::var("MQUTIL_TEST_DLQ") else {
        eprintln!("MQUTIL_TEST_DLQ not set; skipping");
        return;
    };
    let Some((session, queue, _turn)) = queue_3() else {
        return;
    };
    let mut msg_id = [0u8; 24];
    msg_id[..16].copy_from_slice(b"MQUTIL-DLQ-TEST-");
    msg_id[16..].copy_from_slice(&std::process::id().to_be_bytes().repeat(2));
    let mut req = request(&queue, b"report me", "MQSTR");
    req.new_msg_id = false;
    req.md.msg_id = msg_id;
    req.md.report = 0x100 | 0x80; // COA, pass MsgId: the report has the message's MsgId.
    req.md.reply_to_q = "MQUTIL.NO.SUCH.QUEUE".into();
    session.put(&req).expect("put");
    assert!(
        session
            .get(&queue, None, PropsOnGet::Handle)
            .unwrap()
            .is_some()
    );

    let ours = GetOptions {
        matching: Match {
            msg_id: Some(msg_id),
            ..Match::default()
        },
        ..GetOptions::default()
    };
    // MQ writes the report a moment after the put.
    let mut found = Vec::new();
    for _ in 0..50 {
        found = session.browse(&dlq, 1, ours).expect("browse DLQ").0;
        if !found.is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert_eq!(found.len(), 1, "no report on {dlq}");

    let (all, _) = session
        .browse(&dlq, 100, PropsOnGet::Handle)
        .expect("browse DLQ");
    for m in all.iter().filter(|m| m.md.format.trim() == "MQDEAD") {
        let chain = parse_chain(&m.data, &m.md.format, m.md.encoding, m.md.ccsid);
        assert_eq!(chain.error, None, "message {}", m.position);
        let Header::Dlh(d) = &chain.headers[0] else {
            panic!("DLH first")
        };
        eprintln!(
            "#{} reason {} {} dest {}@{} from {} body {:?}",
            m.position,
            d.reason,
            reason_name(d.reason),
            d.dest_q,
            d.dest_qmgr,
            d.put_appl_name,
            m.preview()
        );
        assert!(!d.dest_q.is_empty());
        if m.md.msg_id == msg_id {
            assert_eq!(d.dest_q, "MQUTIL.NO.SUCH.QUEUE");
            assert_ne!(d.reason, 0);
            assert_eq!(m.md.msg_type, 4, "a report");
        }
    }
    // Remove the report this test made.
    let removed = session.get(&dlq, None, ours).expect("get report");
    assert_eq!(removed.map(|m| m.md.msg_id), Some(msg_id));
}

#[test]
fn cics_ims_and_rfh1_headers_round_trip() {
    use mqutil::editor::Editor;
    use mqutil::header_edit::HeaderEdit;

    let Ok(mqserver) = std::env::var("MQUTIL_TEST_MQSERVER") else {
        eprintln!("MQUTIL_TEST_MQSERVER not set; skipping");
        return;
    };
    let _turn = QUEUE_1.lock().unwrap_or_else(|e| e.into_inner());
    let queue = env("MQUTIL_TEST_QUEUE_MD", "DEV.QUEUE.1");
    let session = Session::connect(&profile(&mqserver), &env("MQUTIL_TEST_PASSWORD", ""), "")
        .expect("connect");
    while session
        .get(&queue, None, PropsOnGet::Handle)
        .expect("drain")
        .is_some()
    {}

    let mut cih = HeaderEdit::new_cih();
    let mut iih = HeaderEdit::new_iih();
    let mut rfh1 = HeaderEdit::new_rfh1();
    if let HeaderEdit::Fixed(f) = &mut cih {
        f.set_text("TransactionId", "TRN1");
        f.set_int("LinkType", 2);
        f.set_text("Facility", "0102030405060708");
    }
    if let HeaderEdit::Fixed(f) = &mut iih {
        f.set_text("LTermOverride", "LTERM1");
        f.set_text("CommitMode", "1");
    }
    if let HeaderEdit::Rfh1(r) = &mut rfh1 {
        r.name_values = "MQPSCommand Publish MQPSTopic Stock/IBM".into();
    }
    for (header, body) in [
        (cih, &b"commarea"[..]),
        (iih, &b"ims segment"[..]),
        (rfh1, &b"price 100"[..]),
    ] {
        let name = header.format_name();
        let mut e = Editor::default();
        e.set_data(body.to_vec(), "test".into());
        e.insert_header(0, header);
        let id = session
            .put(&e.put_request(&queue).expect("request"))
            .expect("put");

        for props in [PropsOnGet::Handle, PropsOnGet::Rfh2] {
            let (got, _) = session.browse(&queue, 1, props).expect("browse");
            assert_eq!(got[0].md.format.trim(), name, "{name} {props:?}");
            let mut back = Editor::default();
            back.load_message(&got[0], "back".into());
            assert_eq!(back.headers, e.headers, "{name} {props:?}");
            assert_eq!(back.data, body, "{name} {props:?}");
        }
        session
            .get(&queue, Some(id), PropsOnGet::Handle)
            .expect("get")
            .expect("message");
    }
}

/// An EBCDIC header chain, as z/OS writes it, checked against MQ's own conversion: browsed with
/// MQGMO_CONVERT, the queue manager must turn it into the chain this app builds in ASCII.
/// (The CIH is checked separately: this queue manager does not convert MQCIH at all.)
#[test]
fn ebcdic_chain_matches_mq_conversion() {
    use mqutil::dlh::Dlh;
    use mqutil::fixed::{CIH, Fixed, IIH};
    use mqutil::headers::{Header, Next, build_chain, parse_chain};
    use mqutil::model::GetOptions;
    use mqutil::rfh1::Rfh1;

    let Ok(mqserver) = std::env::var("MQUTIL_TEST_MQSERVER") else {
        eprintln!("MQUTIL_TEST_MQSERVER not set; skipping");
        return;
    };
    let _turn = QUEUE_1.lock().unwrap_or_else(|e| e.into_inner());
    let queue = env("MQUTIL_TEST_QUEUE_MD", "DEV.QUEUE.1");
    let session = Session::connect(&profile(&mqserver), &env("MQUTIL_TEST_PASSWORD", ""), "")
        .expect("connect");
    while session
        .get(&queue, None, PropsOnGet::Handle)
        .expect("drain")
        .is_some()
    {}

    // Every header says what follows is CCSID `ccsid` in `encoding`; the body is MQSTR.
    let chain = |ccsid: i32, encoding: i32| {
        let mut iih = Fixed::new(&IIH, "MQSTR", ccsid, encoding);
        iih.set_text("LTermOverride", "LTERM1");
        vec![
            Header::Dlh(Dlh {
                reason: 2085,
                dest_q: "ORDERS.IN".into(),
                dest_qmgr: "QM1".into(),
                put_appl_name: "CICSPROD".into(),
                ..Dlh::new("", ccsid, encoding)
            }),
            Header::Rfh1(Rfh1 {
                name_values: "MQPSCommand Publish MQPSTopic Stock/IBM".into(),
                ..Rfh1::new("", ccsid, encoding)
            }),
            Header::Rfh2(Rfh2 {
                folders: vec!["<usr><region>EMEA</region><n dt='i4'>42</n></usr>".into()],
                ..Rfh2::new("", ccsid, encoding)
            }),
            Header::Fixed(iih),
        ]
    };
    let ebcdic = chain(500, 785);
    let body = "PAYMENT 42 EUR";
    let mut data = build_chain(&ebcdic, 785, 500).expect("build EBCDIC");
    data.extend(mqutil::ebcdic::encode(body, 500).unwrap());
    let mut req = request(&queue, &data, "MQDEAD");
    req.md.ccsid = 500;
    req.md.encoding = 785;
    session.put(&req).expect("put");

    // Unconverted: the bytes as put, read back header by header.
    let (raw, _) = session.browse(&queue, 1, PropsOnGet::Rfh2).expect("browse");
    assert_eq!(raw[0].data, data);
    let back = parse_chain(
        &raw[0].data,
        &raw[0].md.format,
        raw[0].md.encoding,
        raw[0].md.ccsid,
    );
    assert_eq!((back.error.as_deref(), back.notes.len()), (None, 0));
    assert_eq!(back.headers, build_and_link(&ebcdic));

    // Converted by MQ to UTF-8 and native encoding.
    let opts = GetOptions {
        props: PropsOnGet::Rfh2,
        convert: true,
        ..GetOptions::default()
    };
    let (conv, _) = session.browse(&queue, 1, opts).expect("browse converted");
    let m = &conv[0];
    assert_eq!(m.note, None);
    assert_eq!((m.md.ccsid, m.md.encoding), (1208, 546));
    // MQ converts the IIH and the body after it, but leaves the IIH's CodedCharSetId and
    // Encoding as they were (500, 785): they no longer describe the converted body.
    let mut ascii = chain(1208, 546);
    let last = ascii.len() - 1;
    ascii[last].set_next(&Next {
        format: "MQSTR".into(),
        ccsid: 500,
        encoding: 785,
    });
    let mut expected = build_chain(&ascii, 546, 1208).expect("build ASCII");
    expected.extend_from_slice(body.as_bytes());
    let got = parse_chain(&m.data, &m.md.format, m.md.encoding, m.md.ccsid);
    assert_eq!(got.error, None);
    assert_eq!(
        got.headers,
        build_and_link(&ascii),
        "MQ's conversion, header by header"
    );
    assert_eq!(&m.data[got.body..], body.as_bytes());
    assert_eq!(m.data, expected, "MQ's conversion, byte for byte");
    session
        .get(&queue, None, PropsOnGet::Handle)
        .expect("get")
        .expect("message");

    // RFH2 folders in a non-Unicode NameValueCCSID: the app reads them either way, but MQ only
    // converts Unicode folders (it returns MQRC_SOURCE_CCSID_ERROR and the data as put).
    let folders = vec!["<usr><region>EMEA</region><note>caf\u{e9} [1]</note></usr>".to_string()];
    for name_value_ccsid in [500, 819] {
        let rfh = Rfh2 {
            name_value_ccsid,
            folders: folders.clone(),
            ..Rfh2::new("MQSTR", 500, 785)
        };
        let mut data = build_chain(&[Header::Rfh2(rfh)], 785, 500).expect("build RFH2");
        data.extend(mqutil::ebcdic::encode(body, 500).unwrap());
        let mut req = request(&queue, &data, "MQHRF2");
        req.md.ccsid = 500;
        req.md.encoding = 785;
        session.put(&req).expect("put RFH2");
        for opts in [GetOptions::from(PropsOnGet::Rfh2), opts] {
            let (m, _) = session.browse(&queue, 1, opts).expect("browse RFH2");
            let m = &m[0];
            eprintln!(
                "folders {name_value_ccsid} convert {}: {:?}",
                opts.convert, m.note
            );
            if opts.convert {
                assert!(
                    m.note
                        .as_deref()
                        .unwrap_or_default()
                        .contains("MQRC_SOURCE_CCSID_ERROR")
                );
                assert_eq!(m.data, data);
            }
            let back = parse_chain(&m.data, &m.md.format, m.md.encoding, m.md.ccsid);
            let Header::Rfh2(r) = &back.headers[0] else {
                panic!("RFH2")
            };
            assert_eq!(
                r.folders, folders,
                "{name_value_ccsid} convert {}",
                opts.convert
            );
        }
        session
            .get(&queue, None, PropsOnGet::Handle)
            .expect("get")
            .expect("message");
    }

    // A CIH: MQ (9.4 on Linux) does not convert it, even MQ's default MQCIH. The get returns
    // MQRC_FORMAT_ERROR as a warning and the data as it was put; the app shows it as a note.
    let mut cih = Fixed::new(&CIH, "MQSTR", 500, 785);
    cih.set_text("TransactionId", "PAY1");
    let mut data = build_chain(&[Header::Fixed(cih.clone())], 785, 500).expect("build CIH");
    data.extend(mqutil::ebcdic::encode(body, 500).unwrap());
    let mut req = request(&queue, &data, "MQCICS");
    req.md.ccsid = 500;
    req.md.encoding = 785;
    session.put(&req).expect("put CIH");
    let (conv, _) = session
        .browse(&queue, 1, opts)
        .expect("browse CIH converted");
    let note = conv[0].note.as_deref().unwrap_or_default();
    assert!(note.contains("MQRC_FORMAT_ERROR"), "{note}");
    assert_eq!(conv[0].data, data);
    let back = parse_chain(
        &conv[0].data,
        &conv[0].md.format,
        conv[0].md.encoding,
        conv[0].md.ccsid,
    );
    assert_eq!(back.headers, vec![Header::Fixed(cih)]);
    session
        .get(&queue, None, PropsOnGet::Handle)
        .expect("get")
        .expect("message");

    /// The headers as a build links them: each format names the next header.
    fn build_and_link(headers: &[Header]) -> Vec<Header> {
        let mut out = headers.to_vec();
        for i in 0..out.len().saturating_sub(1) {
            let next = Next {
                format: out[i + 1].format_name().into(),
                ..out[i].next()
            };
            out[i].set_next(&next);
        }
        out
    }
}

/// MQ's own conversion (MQGMO_CONVERT to UTF-8) as the oracle for the app's body code pages:
/// every byte of every single-byte page, and UTF-16 in both byte orders.
#[test]
fn body_code_pages_match_mq_conversion() {
    use mqutil::codepage::{Coding, choices};
    use mqutil::model::GetOptions;

    let Ok(mqserver) = std::env::var("MQUTIL_TEST_MQSERVER") else {
        eprintln!("MQUTIL_TEST_MQSERVER not set; skipping");
        return;
    };
    let _turn = QUEUE_1.lock().unwrap_or_else(|e| e.into_inner());
    let queue = env("MQUTIL_TEST_QUEUE_MD", "DEV.QUEUE.1");
    let session = Session::connect(&profile(&mqserver), &env("MQUTIL_TEST_PASSWORD", ""), "")
        .expect("connect");
    while session
        .get(&queue, None, PropsOnGet::Handle)
        .expect("drain")
        .is_some()
    {}
    let opts = GetOptions {
        props: PropsOnGet::Handle,
        convert: true,
        ..GetOptions::default()
    };
    let all: Vec<u8> = (0..=255).collect();
    // Multi-byte pages: a sample of each table's codes, or all of them with this set (about 2,800
    // messages; tools/gen_mbcs.py checked the tables this way when they were made).
    let full = std::env::var("MQUTIL_TEST_CODEPAGES_FULL").is_ok();
    let mut problems = Vec::new();
    for (ccsid, _) in choices() {
        let encodings: &[i32] = if matches!(ccsid, 1200 | 13488) {
            &[546, 273]
        } else {
            &[546]
        };
        for &encoding in encodings {
            let coding = Coding::for_ccsid(ccsid, encoding).unwrap();
            let messages: Vec<Vec<u8>> = match &coding {
                Coding::Single(_) => vec![all.clone()],
                Coding::Multi(m) => {
                    // The codes the app writes, as text, in messages of up to 200 characters.
                    let texts: Vec<String> = m
                        .codes()
                        .into_iter()
                        .filter(|(bytes, text)| {
                            let written = m.encode(text).unwrap_or_default();
                            written == *bytes
                                || written
                                    .strip_prefix(&[0x0E][..])
                                    .and_then(|w| w.strip_suffix(&[0x0F][..]))
                                    == Some(bytes)
                        })
                        .map(|(_, text)| text)
                        .step_by(if full { 1 } else { 37 })
                        // GB 18030's supplementary planes, which no table lists.
                        .chain(
                            ["\u{10000}", "\u{20000}", "\u{2A6D6}", "\u{10FFFF}"]
                                .into_iter()
                                .filter(|_| m.encode("\u{10000}").is_ok())
                                .map(String::from),
                        )
                        .collect();
                    texts
                        .chunks(200)
                        .map(|chunk| m.encode(&chunk.concat()).unwrap())
                        .collect()
                }
                _ if ccsid == 367 => vec![all[..128].to_vec()],
                _ => vec![
                    coding
                        .encode("Grüße € 😀 ok", ccsid)
                        .unwrap_or_else(|_| coding.encode("Grüße € ok", ccsid).unwrap()),
                ],
            };
            for data in messages {
                let mut req = request(&queue, &data, "MQSTR");
                req.md.ccsid = ccsid;
                req.md.encoding = encoding;
                session.put(&req).expect("put");
                let m = session
                    .get(&queue, None, opts)
                    .expect("get")
                    .expect("a message");
                let ours = coding.decode(&data).0;
                if m.note.is_some() || m.md.ccsid != 1208 {
                    problems.push(format!("{ccsid}/{encoding}: not converted: {:?}", m.note));
                    continue;
                }
                let theirs = String::from_utf8(m.data.clone()).expect("UTF-8 from MQ");
                let diff: Vec<String> = ours
                    .chars()
                    .zip(theirs.chars())
                    .enumerate()
                    // MQ converts EBCDIC NL (0x15, U+0085) to LF, as well as LF (0x25), so two
                    // bytes give one character; the app keeps IBM's standard, one-to-one NL.
                    .filter(|&(_, (a, b))| a != b && !(a == '\u{85}' && b == '\n'))
                    .map(|(i, (a, b))| {
                        format!("char {i}: ours U+{:04X} MQ U+{:04X}", a as u32, b as u32)
                    })
                    .collect();
                if !diff.is_empty() || theirs.chars().count() != ours.chars().count() {
                    problems.push(format!(
                        "{ccsid}/{encoding}: {} vs {} chars, {} differ: {:?}",
                        ours.chars().count(),
                        theirs.chars().count(),
                        diff.len(),
                        &diff[..diff.len().min(8)]
                    ));
                }
            }
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// Tests that use DEV.QUEUE.3 take turns.
static QUEUE_3: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// A session on an emptied DEV.QUEUE.3, holding its turn.
fn queue_3() -> Option<(Session, String, std::sync::MutexGuard<'static, ()>)> {
    let Ok(mqserver) = std::env::var("MQUTIL_TEST_MQSERVER") else {
        eprintln!("MQUTIL_TEST_MQSERVER not set; skipping");
        return None;
    };
    let turn = QUEUE_3.lock().unwrap_or_else(|e| e.into_inner());
    let queue = env("MQUTIL_TEST_QUEUE_3", "DEV.QUEUE.3");
    let session = Session::connect(&profile(&mqserver), &env("MQUTIL_TEST_PASSWORD", ""), "")
        .expect("connect");
    while session
        .get(&queue, None, PropsOnGet::Handle)
        .expect("drain")
        .is_some()
    {}
    Some((session, queue, turn))
}

/// A second connection. MQ gives a thread one connection (mqi connects without handle sharing),
/// so a second one must be on another thread.
fn other_session() -> Session {
    let mqserver = std::env::var("MQUTIL_TEST_MQSERVER").unwrap();
    Session::connect(&profile(&mqserver), &env("MQUTIL_TEST_PASSWORD", ""), "").expect("connect")
}

/// What another connection browses on `queue`.
fn browse_elsewhere(queue: &str) -> Vec<mqutil::model::MessageInfo> {
    let queue = queue.to_string();
    std::thread::spawn(move || {
        let s = other_session();
        let (messages, _) = s.browse(&queue, 10, PropsOnGet::Handle).expect("browse");
        s.disconnect().unwrap();
        messages
    })
    .join()
    .unwrap()
}

fn bodies(messages: &[mqutil::model::MessageInfo]) -> Vec<String> {
    messages
        .iter()
        .map(|m| String::from_utf8_lossy(&m.data).into_owned())
        .collect()
}

#[test]
fn syncpoint_commit_backout_and_disconnect() {
    use mqutil::model::{GetOptions, Uncommitted};
    let Some((session, queue, _turn)) = queue_3() else {
        return;
    };
    let mut req = request(&queue, b"in a unit of work", "MQSTR");
    req.syncpoint = true;
    session.put(&req).expect("put under syncpoint");
    assert_eq!(session.uncommitted(), Uncommitted { gets: 0, puts: 1 });
    // Not visible to anyone until committed.
    assert_eq!(browse_elsewhere(&queue), []);
    assert_eq!(session.commit().unwrap(), Uncommitted { gets: 0, puts: 1 });
    assert_eq!(session.uncommitted(), Uncommitted::default());
    assert_eq!(browse_elsewhere(&queue).len(), 1);

    // A get under syncpoint, backed out: the message is back, with BackoutCount 1.
    let sync = GetOptions {
        syncpoint: true,
        ..GetOptions::default()
    };
    let got = session.get(&queue, None, sync).unwrap().expect("a message");
    assert_eq!(got.md.backout_count, 0);
    assert_eq!(session.uncommitted(), Uncommitted { gets: 1, puts: 0 });
    assert_eq!(browse_elsewhere(&queue), []);
    assert_eq!(session.backout().unwrap(), Uncommitted { gets: 1, puts: 0 });
    let back = browse_elsewhere(&queue);
    assert_eq!(back.len(), 1);
    assert_eq!(back[0].md.backout_count, 1);

    // Disconnecting backs out: MQ itself would commit.
    session.get(&queue, None, sync).unwrap().expect("a message");
    session.put(&req).unwrap();
    session.disconnect().unwrap();
    let left = browse_elsewhere(&queue);
    assert_eq!(bodies(&left), ["in a unit of work"]);
    assert_eq!(left[0].md.backout_count, 2);
}

#[test]
fn match_options_select_messages_for_get_and_browse() {
    use mqutil::model::{GetOptions, Match};
    let Some((session, queue, _turn)) = queue_3() else {
        return;
    };
    for (body, correl) in [("a1", [b'A'; 24]), ("b1", [b'B'; 24]), ("a2", [b'A'; 24])] {
        let mut req = request(&queue, body.as_bytes(), "MQSTR");
        req.md.correl_id = correl;
        session.put(&req).unwrap();
    }
    let by = |correl: [u8; 24]| GetOptions {
        matching: Match {
            correl_id: Some(correl),
            ..Match::default()
        },
        ..GetOptions::default()
    };
    let (a, _) = session.browse(&queue, 10, by([b'A'; 24])).unwrap();
    assert_eq!(bodies(&a), ["a1", "a2"]);
    let b = session.get(&queue, None, by([b'B'; 24])).unwrap().unwrap();
    assert_eq!(b.data, b"b1");
    assert_eq!(session.get(&queue, None, by([b'C'; 24])).unwrap(), None);
    // Matching a MsgId from the browse.
    let by_id = GetOptions {
        matching: Match {
            msg_id: Some(a[1].md.msg_id),
            ..Match::default()
        },
        ..GetOptions::default()
    };
    assert_eq!(
        session.get(&queue, None, by_id).unwrap().unwrap().data,
        b"a2"
    );
    assert_eq!(session.queue_depth(&queue).unwrap().depth, 1);
}

#[test]
fn groups_in_logical_order_and_segments_as_one_message() {
    use mqutil::model::{GetOptions, GroupOptions, Match};
    use mqutil::mqmd::MQOL_UNDEFINED;
    let Some((session, queue, _turn)) = queue_3() else {
        return;
    };
    const IN_GROUP: i32 = 0x08;
    const LAST_IN_GROUP: i32 = 0x10;
    const SEGMENT: i32 = 0x02;
    const LAST_SEGMENT: i32 = 0x04;
    let put = |body: &str, group: [u8; 24], seq: i32, flags: i32, offset: i32| {
        let mut req = request(&queue, body.as_bytes(), "MQSTR");
        req.md.group_id = group;
        req.md.msg_seq_number = seq;
        req.md.msg_flags = flags;
        req.md.offset = offset;
        req.md.original_length = MQOL_UNDEFINED;
        session.put(&req).unwrap();
    };
    // A group put out of order, with a message that is not in a group ahead of it.
    let g = [b'G'; 24];
    put("solo", [0; 24], 1, 0, 0);
    put("g3", g, 3, LAST_IN_GROUP, 0);
    put("g1", g, 1, IN_GROUP, 0);
    put("g2", g, 2, IN_GROUP, 0);
    let logical = GetOptions {
        group: GroupOptions {
            logical_order: true,
            ..GroupOptions::default()
        },
        ..GetOptions::default()
    };
    let (order, _) = session.browse(&queue, 10, logical).unwrap();
    assert_eq!(bodies(&order), ["solo", "g1", "g2", "g3"]);
    let mut got = Vec::new();
    while let Some(m) = session.get(&queue, None, logical).unwrap() {
        got.push(String::from_utf8(m.data).unwrap());
    }
    assert_eq!(got, ["solo", "g1", "g2", "g3"]);

    // A group not all on the queue yet is not returned with all-messages-available.
    let h = [b'H'; 24];
    put("h1", h, 1, IN_GROUP, 0);
    let all = GetOptions {
        group: GroupOptions {
            logical_order: true,
            all_msgs_available: true,
            ..GroupOptions::default()
        },
        ..GetOptions::default()
    };
    assert_eq!(session.get(&queue, None, all).unwrap(), None);
    put("h2", h, 2, LAST_IN_GROUP, 0);
    assert_eq!(session.get(&queue, None, all).unwrap().unwrap().data, b"h1");
    assert_eq!(session.get(&queue, None, all).unwrap().unwrap().data, b"h2");

    // Two segments of one message, joined by MQ.
    let s = [b'S'; 24];
    put("hello ", s, 1, SEGMENT, 0);
    put("world", s, 1, LAST_SEGMENT, 6);
    let complete = GetOptions {
        group: GroupOptions {
            complete_msg: true,
            ..GroupOptions::default()
        },
        matching: Match {
            group_id: Some(s),
            ..Match::default()
        },
        ..GetOptions::default()
    };
    let whole = session.get(&queue, None, complete).unwrap().unwrap();
    assert_eq!(whole.data, b"hello world");
    assert_eq!(session.queue_depth(&queue).unwrap().depth, 0);
}

#[test]
fn get_waits_for_a_message() {
    use mqutil::model::GetOptions;
    let Some((session, queue, _turn)) = queue_3() else {
        return;
    };
    let wait = GetOptions {
        wait_secs: 1,
        ..GetOptions::default()
    };
    let start = std::time::Instant::now();
    assert_eq!(session.get(&queue, None, wait).unwrap(), None);
    assert!(start.elapsed() >= std::time::Duration::from_millis(900));
    // A message put while waiting is returned.
    let putter = std::thread::spawn({
        let queue = queue.clone();
        move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            other_session()
                .put(&request(&queue, b"late", "MQSTR"))
                .unwrap();
        }
    });
    let wait = GetOptions {
        wait_secs: 5,
        ..GetOptions::default()
    };
    assert_eq!(
        session.get(&queue, None, wait).unwrap().unwrap().data,
        b"late"
    );
    putter.join().unwrap();
}

/// Lists queues through the command server. Without the authority (as for `app` on the
/// developer image) the error says which is needed; with it, the list has the test queues.
/// Set MQUTIL_TEST_PCF when the user has it all, e.g. on the developer image:
/// `setmqaut -m QM1 -n SYSTEM.ADMIN.COMMAND.QUEUE -t q -p app +put +dsp`,
/// `setmqaut -m QM1 -n SYSTEM.DEFAULT.MODEL.QUEUE -t q -p app +get +dsp`,
/// `setmqaut -m QM1 -n '**' -t q -p app +dsp`, `setmqaut -m QM1 -n 'DEV.**' -t q -p app +dsp`
/// and `setmqaut -m QM1 -t qmgr -p app +dsp`.
#[test]
fn queue_list_from_the_command_server() {
    let Some((session, queue, _turn)) = queue_3() else {
        return;
    };
    session.put(&request(&queue, b"x", "MQSTR")).unwrap();
    match session.list_queues() {
        Err(e) => {
            assert!(e.contains("MQRC_NOT_AUTHORIZED"), "{e}");
            assert!(e.contains("SYSTEM.ADMIN.COMMAND.QUEUE"), "{e}");
            assert!(
                std::env::var("MQUTIL_TEST_PCF").is_err(),
                "MQUTIL_TEST_PCF is set, so listing should work: {e}"
            );
        }
        Ok(list) => {
            let all = &list.queues;
            assert!(all.iter().any(|q| q.type_name() == "Model"));
            assert!(all.windows(2).all(|w| w[0].name <= w[1].name));
            // The test queue is listed when the user may display it, as MQUTIL_TEST_PCF says.
            match all.iter().find(|q| q.name == queue) {
                Some(q) => assert_eq!((q.type_name(), q.depth), ("Local", Some(1))),
                None => assert!(list.hidden > 0 && std::env::var("MQUTIL_TEST_PCF").is_err()),
            }
        }
    }
}

/// Copy, move, empty, save and load whole queues, on DEV.QUEUE.3 and DEV.QUEUE.1.
#[test]
fn whole_queue_operations() {
    use mqutil::dump::{DataStyle, DumpReader};
    use mqutil::model::Transfer;
    use mqutil::mq::session::Control;
    use std::sync::atomic::AtomicBool;

    let _turn_1 = QUEUE_1.lock().unwrap_or_else(|e| e.into_inner());
    let Some((s, q3, _turn_3)) = queue_3() else {
        return;
    };
    let q1 = env("MQUTIL_TEST_QUEUE_MD", "DEV.QUEUE.1");
    while s
        .get(&q1, None, PropsOnGet::Handle)
        .expect("drain")
        .is_some()
    {}
    let cancel = AtomicBool::new(false);
    let ctl = Control {
        cancel: &cancel,
        progress: &|_| {},
    };
    let browse = |q: &str| s.browse(q, 100, PropsOnGet::Handle).expect("browse").0;

    // Five messages: one with properties, one bigger than the first buffer (64 KB).
    let big: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
    for i in 0..5u8 {
        let mut req = request(&q3, &[b'm', b'0' + i], "MQSTR");
        if i == 1 {
            req.properties = vec![("orderId".into(), PropValue::Int32(42))];
        }
        if i == 3 {
            req.data = big.clone();
            req.md.format = String::new();
        }
        req.md.correl_id = [b'0' + i; 24];
        s.put(&req).expect("put");
    }
    let originals = browse(&q3);
    assert_eq!(originals.len(), 5);

    // Copy: the source stays; MsgIds, data and properties carry over.
    let o = s.transfer(
        &q3,
        &q1,
        Transfer::Copy,
        None,
        PutContext::Default,
        false,
        &ctl,
    );
    assert_eq!((o.done, &o.error, o.cancelled), (5, &None, false));
    let copies = browse(&q1);
    assert_eq!(browse(&q3).len(), 5);
    assert_eq!(copies.len(), 5);
    for (a, b) in originals.iter().zip(&copies) {
        assert_eq!((a.md.msg_id, a.md.correl_id), (b.md.msg_id, b.md.correl_id));
        assert_eq!(a.data, b.data);
    }
    assert_eq!(copies[3].data, big);
    assert_eq!(copies[1].properties.len(), 1);
    assert_eq!(copies[1].properties[0].name, "orderId");

    // Empty.
    let o = s.empty_queue(&q1, &ctl);
    assert_eq!((o.done, &o.error), (5, &None));
    assert!(browse(&q1).is_empty());

    // Move two.
    let o = s.transfer(
        &q3,
        &q1,
        Transfer::Move,
        Some(2),
        PutContext::Default,
        true,
        &ctl,
    );
    assert_eq!((o.done, &o.error), (2, &None));
    assert_eq!(browse(&q3).len(), 3);
    let moved = browse(&q1);
    assert_eq!(moved.len(), 2);
    assert_ne!(
        moved[0].md.msg_id, originals[0].md.msg_id,
        "a new MsgId was asked for"
    );
    assert_eq!(moved[0].md.correl_id, originals[0].md.correl_id);

    // Save (browse) in hex, then save and remove in the text style; then load it back.
    let dir = std::env::temp_dir().join(format!("mqutil-dump-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("q3.txt");
    let read = |path: &std::path::Path| {
        DumpReader::new(std::io::BufReader::new(std::fs::File::open(path).unwrap()))
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    };
    let o = s.save_queue(&q3, &file, false, None, DataStyle::Hex, "* test\n\n", &ctl);
    assert_eq!((o.done, &o.error), (3, &None));
    let saved = read(&file);
    assert_eq!(saved.len(), 3);
    assert_eq!(saved[1].data, big);
    assert_eq!(browse(&q3).len(), 3);
    let text = dir.join("q3-text.txt");
    let o = s.save_queue(&q3, &text, true, None, DataStyle::Text, "* test\n\n", &ctl);
    assert_eq!((o.done, &o.error), (3, &None));
    assert!(browse(&q3).is_empty());
    assert_eq!(read(&text), saved);
    let o = s.load_queue(&text, &q3, PutContext::Default, false, &ctl);
    assert_eq!((o.done, &o.error), (3, &None));
    let loaded = browse(&q3);
    assert_eq!(loaded.len(), 3);
    for (m, d) in loaded.iter().zip(&saved) {
        assert_eq!((m.md.msg_id, &m.data), (d.md.msg_id, &d.data));
    }

    // Cancelled before the first message; the same queue twice; uncommitted work of the
    // user's own.
    cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    let o = s.empty_queue(&q3, &ctl);
    assert_eq!((o.done, o.cancelled), (0, true));
    cancel.store(false, std::sync::atomic::Ordering::Relaxed);
    let o = s.transfer(
        &q3,
        &q3,
        Transfer::Copy,
        None,
        PutContext::Default,
        false,
        &ctl,
    );
    assert!(o.error.unwrap().contains("other than the source"));
    let opts = mqutil::model::GetOptions {
        syncpoint: true,
        ..mqutil::model::GetOptions::default()
    };
    s.get(&q3, None, opts).expect("get").expect("a message");
    let o = s.empty_queue(&q3, &ctl);
    assert!(o.error.unwrap().contains("Commit or back out first"));
    s.backout().expect("backout");
    assert_eq!(s.empty_queue(&q3, &ctl).done, 3);
    assert_eq!(s.empty_queue(&q1, &ctl).done, 2);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Answers one request on `queue` from another connection, as a server would: first a reply
/// that does not match, then one whose CorrelId is the request's MsgId (or, with
/// MQRO_PASS_CORREL_ID, its CorrelId), on its ReplyToQ.
fn answer_one(queue: &str, delay_ms: u64) -> std::thread::JoinHandle<mqutil::model::MessageInfo> {
    use mqutil::model::GetOptions;
    let queue = queue.to_string();
    std::thread::spawn(move || {
        let s = other_session();
        let wait = GetOptions {
            wait_secs: 10,
            ..GetOptions::default()
        };
        let req = s.get(&queue, None, wait).unwrap().expect("a request");
        std::thread::sleep(std::time::Duration::from_millis(delay_ms));
        let correl = if req.md.report & libmqm_sys::MQRO_PASS_CORREL_ID != 0 {
            req.md.correl_id
        } else {
            req.md.msg_id
        };
        let mut other = request(&req.md.reply_to_q, b"not this one", "MQSTR");
        other.md.correl_id = [7; 24];
        s.put(&other).unwrap();
        let mut reply = request(&req.md.reply_to_q, b"the reply", "MQSTR");
        reply.md.msg_type = 2; // MQMT_REPLY
        reply.md.correl_id = correl;
        s.put(&reply).unwrap();
        // The decoy stays on a named queue; take it away.
        if !req.md.reply_to_q.starts_with("MQUTIL.REPLY.") {
            let decoy = GetOptions {
                matching: mqutil::model::Match {
                    correl_id: Some([7; 24]),
                    ..Default::default()
                },
                ..GetOptions::default()
            };
            s.get(&req.md.reply_to_q, None, decoy).unwrap();
        }
        s.disconnect().unwrap();
        req
    })
}

#[test]
fn request_waits_for_the_matching_reply() {
    use mqutil::model::GetOptions;
    use mqutil::mq::session::Control;
    use std::sync::atomic::AtomicBool;

    let _turn_1 = QUEUE_1.lock().unwrap_or_else(|e| e.into_inner());
    let Some((s, q3, _turn_3)) = queue_3() else {
        return;
    };
    let q1 = env("MQUTIL_TEST_QUEUE_MD", "DEV.QUEUE.1");
    while s
        .get(&q1, None, PropsOnGet::Handle)
        .expect("drain")
        .is_some()
    {}
    let cancel = AtomicBool::new(false);
    let ctl = Control {
        cancel: &cancel,
        progress: &|_| {},
    };

    // Named reply queue; the reply's CorrelId is the request's MsgId.
    let server = answer_one(&q3, 700);
    let req = request(&q3, b"ping", "MQSTR");
    let o = s
        .request(&req, &q1, 10, GetOptions::default(), &ctl)
        .expect("request");
    let sent = server.join().unwrap();
    assert_eq!(sent.md.msg_type, MQMT_REQUEST);
    assert_eq!(sent.md.reply_to_q.trim(), q1);
    assert_eq!(sent.md.msg_id, o.msg_id);
    assert_eq!(
        (o.correl_id, o.reply_queue.as_str(), o.temporary),
        (o.msg_id, q1.as_str(), false)
    );
    let reply = o.reply.expect("a reply");
    assert_eq!(reply.data, b"the reply");
    assert_eq!(reply.md.correl_id, o.msg_id);
    assert!(o.elapsed_ms >= 600, "{}", o.elapsed_ms);
    assert!(browse_elsewhere(&q1).is_empty());

    // MQRO_PASS_CORREL_ID: the reply carries the request's own CorrelId.
    let server = answer_one(&q3, 0);
    let mut req = request(&q3, b"ping", "MQSTR");
    req.md.report = libmqm_sys::MQRO_PASS_CORREL_ID;
    req.md.correl_id = *b"REQUEST-CORREL-ID-000001";
    let o = s
        .request(&req, &q1, 10, GetOptions::default(), &ctl)
        .expect("request");
    server.join().unwrap();
    assert_eq!(o.correl_id, *b"REQUEST-CORREL-ID-000001");
    assert_eq!(o.reply.expect("a reply").md.correl_id, o.correl_id);
    // ...and it needs a CorrelId to pass.
    req.md.correl_id = [0; 24];
    let e = s
        .request(&req, &q1, 1, GetOptions::default(), &ctl)
        .unwrap_err();
    assert!(e.contains("MQRO_PASS_CORREL_ID"), "{e}");

    // No reply: the wait ends with none, and the request stays where it was put.
    let progress = std::cell::Cell::new(0);
    let counted = Control {
        cancel: &cancel,
        progress: &|secs| progress.set(secs),
    };
    let start = std::time::Instant::now();
    let o = s
        .request(
            &request(&q3, b"nobody", "MQSTR"),
            &q1,
            2,
            GetOptions::default(),
            &counted,
        )
        .expect("request");
    assert!(o.reply.is_none() && !o.cancelled);
    assert!(start.elapsed() >= std::time::Duration::from_millis(1900));
    assert!(progress.get() >= 1);
    assert_eq!(
        bodies(&s.browse(&q3, 10, PropsOnGet::Handle).unwrap().0),
        ["nobody"]
    );
    s.get(&q3, None, PropsOnGet::Handle).unwrap();

    // Cancel stops the wait.
    cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    let o = s
        .request(
            &request(&q3, b"cancelled", "MQSTR"),
            &q1,
            30,
            GetOptions::default(),
            &ctl,
        )
        .expect("request");
    assert!(o.cancelled && o.reply.is_none() && o.elapsed_ms < 1000);
    cancel.store(false, std::sync::atomic::Ordering::Relaxed);
    s.get(&q3, None, PropsOnGet::Handle).unwrap();

    // A temporary dynamic reply queue needs authority on the model queue (see the queue list
    // test); it is deleted after the request.
    if std::env::var("MQUTIL_TEST_PCF").is_ok() {
        let server = answer_one(&q3, 0);
        let o = s
            .request(
                &request(&q3, b"ping", "MQSTR"),
                " ",
                10,
                GetOptions::default(),
                &ctl,
            )
            .expect("request");
        let sent = server.join().unwrap();
        assert!(
            o.temporary && o.reply_queue.starts_with("MQUTIL.REPLY."),
            "{}",
            o.reply_queue
        );
        assert_eq!(sent.md.reply_to_q.trim(), o.reply_queue);
        assert_eq!(o.reply.expect("a reply").data, b"the reply");
        let e = s.browse(&o.reply_queue, 1, PropsOnGet::Handle).unwrap_err();
        assert!(e.contains("UNKNOWN_OBJECT_NAME"), "{e}");
    }
}

#[test]
fn put_many_puts_copies() {
    use mqutil::mq::session::Control;
    use std::sync::atomic::AtomicBool;

    let Some((s, q3, _turn)) = queue_3() else {
        return;
    };
    let cancel = AtomicBool::new(false);
    let ctl = Control {
        cancel: &cancel,
        progress: &|_| {},
    };
    let mut req = request(&q3, b"copy", "MQSTR");
    req.properties = vec![("n".into(), PropValue::Int32(1))];
    let o = s.put_many(&req, 25, &ctl);
    assert_eq!((o.done, &o.error, o.cancelled), (25, &None, false));
    let (got, more) = s.browse(&q3, 100, PropsOnGet::Handle).unwrap();
    assert_eq!((got.len(), more), (25, false));
    let ids: std::collections::HashSet<_> = got.iter().map(|m| m.md.msg_id).collect();
    assert_eq!(ids.len(), 25, "each copy has its own MsgId");
    assert!(
        got.iter()
            .all(|m| m.data == b"copy" && m.properties.len() == 1)
    );
    while s.get(&q3, None, PropsOnGet::Handle).unwrap().is_some() {}

    // Under syncpoint: counted as uncommitted, and gone on back out.
    req.syncpoint = true;
    let o = s.put_many(&req, 3, &ctl);
    assert_eq!(o.done, 3);
    assert_eq!(s.uncommitted().puts, 3);
    s.backout().unwrap();
    assert!(browse_elsewhere(&q3).is_empty());

    // Cancelled before the first.
    req.syncpoint = false;
    cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    let o = s.put_many(&req, 3, &ctl);
    assert!(o.cancelled && o.done == 0);
}

/// MQ reads RFH2 folders written in UTF-16 (in the header's byte order) and UCS-2: with a
/// message handle, the folders become message properties.
#[test]
fn utf16_rfh2_folders_are_read_by_mq() {
    let Some((s, q3, _turn)) = queue_3() else {
        return;
    };
    for (nv, encoding) in [(1200, 546), (1200, 273), (13488, 546), (17584, 273)] {
        let rfh = Rfh2 {
            name_value_ccsid: nv,
            folders: vec![
                "<mcd><Msd>jms_text</Msd></mcd>".into(),
                "<usr><city>Zürich</city><n dt='i4'>42</n></usr>".into(),
            ],
            ..Rfh2::new("MQSTR", 1208, 546)
        };
        let mut data = rfh2::build(&rfh, encoding, 1208).unwrap();
        data.extend_from_slice(b"body");
        let mut req = request(&q3, &data, "MQHRF2");
        req.md.encoding = encoding;
        s.put(&req).unwrap();
        let m = s
            .get(&q3, None, PropsOnGet::Handle)
            .unwrap()
            .expect("message");
        let what = format!("NameValueCCSID {nv}, encoding {encoding}");
        let mut props: Vec<(String, String)> = m
            .properties
            .iter()
            .map(|p| (p.name.clone(), format!("{:?}", p.value)))
            .collect();
        props.sort();
        assert_eq!(
            props,
            [
                ("city".to_string(), "\"Zürich\"".to_string()),
                ("mcd.Msd".to_string(), "\"jms_text\"".to_string()),
                ("n".to_string(), "\"42\"".to_string()),
            ],
            "{what}"
        );
        assert_eq!(m.data, b"body", "{what}");
    }
}
