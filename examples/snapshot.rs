//! Renders the window offscreen with sample messages and writes BMP images, to check the layout
//! without a queue manager or a display: `cargo run --example snapshot -- [output-dir]`. Without
//! a folder, the images go to `mqutil-snapshots` in the system's temporary folder.

use std::io::Write;

use cpui::{Context, Offscreen, Theme};
use mqutil::{
    app::MqUtil,
    codepage::Coding,
    dlh::Dlh,
    fixed::{CIH, Fixed},
    headers::{Header, build_chain},
    model::{MessageInfo, Profile, TlsConfig},
    mqmd::Mqmd,
    props::{PropValue, Property},
    rfh2::Rfh2,
    settings::Settings,
};

fn sample(position: usize, body: &[u8], format: &str) -> MessageInfo {
    let mut msg_id = [0u8; 24];
    msg_id[..4].copy_from_slice(b"AMQ ");
    msg_id[23] = position as u8;
    MessageInfo {
        position,
        md: Mqmd {
            msg_id,
            format: format.into(),
            persistence: (position % 2) as i32,
            put_date: "20261207".into(),
            put_time: format!("0930{:02}15", position),
            put_appl_name: "mqutil".into(),
            user_id: "app".into(),
            reply_to_q: "DEV.QUEUE.2".into(),
            ..Mqmd::default()
        },
        length: body.len(),
        data: body.to_vec(),
        properties: Vec::new(),
        note: None,
    }
}

fn write_bmp(
    path: &std::path::Path,
    width: u32,
    height: u32,
    pixels: &[u32],
) -> std::io::Result<()> {
    let row = (width * 3).div_ceil(4) * 4;
    let size = 54 + row * height;
    let mut out = Vec::with_capacity(size as usize);
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&54u32.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(width as i32).to_le_bytes());
    out.extend_from_slice(&(height as i32).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&24u16.to_le_bytes());
    out.extend_from_slice(&[0; 24]);
    for y in (0..height).rev() {
        let start = out.len();
        for x in 0..width {
            let p = pixels[(y * width + x) as usize];
            out.extend_from_slice(&[p as u8, (p >> 8) as u8, (p >> 16) as u8]);
        }
        out.resize(start + row as usize, 0);
    }
    std::fs::File::create(path)?.write_all(&out)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dir = std::env::args()
        .nth(1)
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("mqutil-snapshots"));
    std::fs::create_dir_all(&dir)?;
    let header = Rfh2 {
        folders: vec![
            "<mcd><Msd>jms_text</Msd></mcd>".into(),
            "<jms><Dst>queue:///DEV.QUEUE.1</Dst><Tms>1765099815000</Tms><Dlv>2</Dlv></jms>".into(),
            "<usr><orderId dt='i4'>42</orderId><region>EMEA</region><priority>high</priority></usr>".into(),
            "<psc><Command>RegSub</Command><Topic>dev/orders/#</Topic><Topic>dev/stock</Topic><RegOpt>PersAsPub</RegOpt><RegOpt>NewPubsOnly</RegOpt><QName>DEV.QUEUE.2</QName></psc>".into(),
        ],
        ..Rfh2::new("MQSTR", 1208, 273)
    };
    let dead = Dlh {
        reason: 2085,
        dest_q: "ORDERS.IN".into(),
        dest_qmgr: "QM1".into(),
        put_appl_type: 7,
        put_appl_name: "amqrmppa".into(),
        put_date: "20261207".into(),
        put_time: "09301512".into(),
        ..Dlh::new("MQHRF2", 1208, 273)
    };
    let mut rfh2_body = build_chain(&[Header::Dlh(dead), Header::Rfh2(header)], 273, 1208)?;
    rfh2_body.extend_from_slice(b"order 42 shipped");
    // The CICS bridge message is all EBCDIC: the CIH and the body after it.
    let mut cih = Fixed::new(&CIH, "", 1141, 785);
    cih.set_text("TransactionId", "PAY1");
    cih.set_text("Function", "BRMQ");
    cih.set_int("LinkType", 2);
    cih.set_text("StartCode", "TD");
    cih.set_text("Authenticator", "PASSTKT1");
    let mut cics_body = build_chain(&[Header::Fixed(cih)], 785, 500)?;
    cics_body.extend(mqutil::ebcdic::encode(
        "ZAHLUNG 00042 Müller GmbH, Straße 7 € 120,00\nZAHLUNG 00043 Größe & Söhne € 75,50",
        1141,
    )?);
    let mut with_props = sample(
        2,
        br#"{"order": 42, "status": "new", "items": [1, 2, 3]}"#,
        "MQSTR",
    );
    with_props.md.group_id = [0x47; 24];
    with_props.md.msg_seq_number = 2;
    with_props.md.msg_flags = 0x08 | 0x10;
    with_props.properties = [
        ("orderId", PropValue::Int32(42)),
        ("region", PropValue::String("EMEA".into())),
        ("express", PropValue::Boolean(true)),
        ("weight", PropValue::Float64(1.25)),
        ("checksum", PropValue::Bytes(vec![0xDE, 0xAD, 0xBE, 0xEF])),
    ]
    .iter()
    .map(|(n, v)| Property::from_value(n.to_string(), v))
    .collect();
    // Japanese EBCDIC: one-byte and two-byte characters, with SO and SI between them.
    let japanese = Coding::for_ccsid(1399, 785)
        .expect("CCSID 1399")
        .encode("ORDER 42: 注文番号 東京本社 ｱｲｳ\nQTY 3 数量", 1399)?;
    let messages = vec![
        sample(1, b"hello from mqutil", "MQSTR"),
        with_props,
        sample(3, &[0, 1, 2, 255], ""),
        sample(
            4,
            "<note><to>Ops</to><body>tsch\u{fc}ss \u{20ac}</body></note>".as_bytes(),
            "MQSTR",
        ),
        MessageInfo {
            md: Mqmd {
                encoding: 273,
                group_id: [0x47; 24],
                msg_seq_number: 2,
                msg_flags: 0x18,
                ..sample(5, b"", "MQDEAD").md
            },
            ..sample(5, &rfh2_body, "MQDEAD")
        },
        MessageInfo {
            md: Mqmd {
                encoding: 785,
                ccsid: 500,
                ..sample(6, b"", "MQCICS").md
            },
            ..sample(6, &cics_body, "MQCICS")
        },
        MessageInfo {
            md: Mqmd {
                encoding: 785,
                ccsid: 1399,
                ..sample(7, b"", "MQSTR").md
            },
            ..sample(7, &japanese, "MQSTR")
        },
    ];
    // A saved TLS profile, to show the TLS fields.
    let tls_settings = dir.join("mqutil-snapshot-settings.json");
    let mut settings = Settings::default();
    settings.profiles[0] = Profile {
        name: "Production (TLS)".into(),
        qmgr: "PQM1".into(),
        tls: TlsConfig {
            enabled: true,
            key_repo: "/Users/me/mq/keys/client.p12".into(),
            cipher: String::new(),
            cert_label: String::new(),
        },
        ..Profile::local_dev()
    };
    settings.save(&tls_settings)?;

    for (name, page, settings_path) in [
        ("browse", "browse", None),
        ("data", "data", None),
        ("hex", "hex", None),
        ("mqmd", "mqmd", None),
        ("headers", "headers", None),
        ("props", "props", None),
        ("cics", "cics", None),
        ("ebcdic", "ebcdic", None),
        ("ebcdic-hex", "ebcdic-hex", None),
        ("dbcs", "dbcs", None),
        ("dbcs-hex", "dbcs-hex", None),
        ("transfer", "transfer", None),
        ("progress", "progress", None),
        ("request", "request", None),
        ("waiting", "waiting", None),
        ("replied", "replied", None),
        ("xml", "xml", None),
        ("parsed", "parsed", None),
        ("json", "json", None),
        ("fix", "fix", None),
        ("not-xml", "not-xml", None),
        ("options", "options", None),
        ("queues", "queues", None),
        ("tls", "browse", Some(tls_settings)),
    ] {
        let mut app = MqUtil::new(settings_path);
        app.show_sample("QM1", messages.clone(), page);
        // Tall enough for the whole of the longer tabs.
        let height = match page {
            "mqmd" => 1500.0,
            "headers" => 2500.0,
            "cics" => 1000.0,
            _ => 820.0,
        };
        let mut target = Offscreen::new(1100.0, height, 1.0)?;
        let mut ctx = Context::new(Theme::light());
        // A few frames so layout and fonts settle.
        for _ in 0..3 {
            ctx.frame(&mut target, &mut app);
        }
        // A sheet slides in over time: let it finish.
        if matches!(page, "queues" | "transfer" | "request") {
            for _ in 0..10 {
                std::thread::sleep(std::time::Duration::from_millis(100));
                ctx.frame(&mut target, &mut app);
            }
        }
        let snap = target.snapshot();
        let path = dir.join(format!("mqutil-{name}.bmp"));
        write_bmp(&path, snap.width, snap.height, &snap.pixels)?;
        println!("{}", path.display());
    }
    Ok(())
}
