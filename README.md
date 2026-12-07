# mqutil

An IBM MQ message utility in the style of [rfhutil](https://github.com/ibm-messaging/mq-rfhutil),
written in Rust with the [CPUI](https://cpui.io) UI framework and the [`mqi`](https://crates.io/crates/mqi) crate.

This is the MVP. It does the following:

- **Connect** by channel/host/port, by CCDT, or with local bindings, with an optional user and password.
  Profiles are saved in `~/Library/Application Support/mqutil/settings.json` on macOS (the OS config
  folder on other platforms). The password is never saved.
- **TLS** for client connections: a key repository (a `.kdb` file, opened with its `.sth` stash
  file, or a `.p12` file with its password), the cipher spec (default
  `ANY_TLS12_OR_HIGHER`) and an optional certificate label for mutual TLS. With a CCDT, the cipher
  comes from the CCDT's channel definition. The key repository password is never saved. Give the
  extension: given only a name, the MQ 10 client uses `name.p12` over `name.kdb` when both exist
  (failing with MQRC_KEY_REPOSITORY_ERROR 2381 when the password is the `.kdb` stash's); the
  connect error then says so.
- **Current message**, as in rfhutil: one MQMD and one data buffer. Selecting a browsed message or
  getting one loads it; Put sends it.
- **MQMD version 2**: GroupId, MsgSeqNumber, Offset, MsgFlags (segmentation and group
  checkboxes) and OriginalLength. The app puts and gets with a version 2 MQMD, so these arrive in
  the MQMD rather than as an MQMDE header in the data.
- **MQMD editor**: every version 1 field: format, CCSID, encoding, message type, persistence, priority,
  expiry, feedback, MsgId (or a new one on put), CorrelId, reply-to queue and queue manager, report
  options, and the context fields. "On put" chooses default, set identity or set all context (the
  last two need `+setid` or `+setall` authority).
- **Data**: a text view, a hex view, and read-only formatted views (offset, hex, characters) that handles messages up to
  MQ's 100 MB. Both read the body in its CCSID, from the MQMD or the last header: UTF-8 (1208),
  UTF-16 (1200) and UCS-2 (13488) in the encoding's byte order, Latin-1 (819), Latin-9 (923),
  Windows 1252 and 5348, PC 437, 850 and 858, the EBCDIC pages listed under Headers, and these
  multi-byte and Greek pages:
  - Japanese: 943 and 932 (Shift-JIS), 954, 5050 and 33722 (EUC), and EBCDIC 930, 939, 5026,
    5035, 1390 and 1399.
  - Simplified Chinese: 1392 and 5488 (GB 18030, all of Unicode), 1386 (GBK), 1381, 1383
    (EUC), and EBCDIC 935 and 1388.
  - Traditional Chinese: 950 (Big5), 964 (EUC), and EBCDIC 937 and 1371.
  - Korean: 1363, 949, 970 (EUC), and EBCDIC 933 and 1364.
  - Greek EBCDIC: 875 and 4971.

  In the EBCDIC multi-byte pages, SO (0x0E) and SI (0x0F) switch between one-byte and two-byte
  characters; the app writes them only where the mode changes, so data with redundant shifts
  is read-only. The hex view shows each multi-byte character once, at its first byte, and SO and
  SI as dots.

  The text view is editable when the data is valid in its CCSID and up to 1 MB; text is written back
  in that CCSID, and a character it does not have is reported, not written. Changing the CCSID in
  the MQMD or a header reads the same bytes again; **Convert to** rewrites the bytes in another
  CCSID and relabels the body. The browse list previews bodies in their CCSID too.

  The formatted views are rfhutil's Data Format choices. Each reads the body as text in its
  CCSID and shows it without changing the data (Copy copies it); data not in that format gets a
  message saying where it fails (line and column):
  - **XML**: indented, an element holding only text on one line; comments, processing
    instructions, CDATA and the DOCTYPE kept.
  - **Parsed**: the XML as ESQL-like paths, one value a line: `order.item='Widget'`, attributes
    as `order.item.(XML.attr)sku='A1'`, `=''` for an empty element.
  - **JSON**: indented two spaces a level, keys in their order and numbers and strings as
    written.
  - **FIX**: one `tag=value` field a line with the tag's name (and the message type's), fields
    split at SOH (0x01) or, as in logs, `|`. A wrong BodyLength (9) or CheckSum (10) is pointed
    out.

  EBCDIC has two line ends, NL (0x15) and LF (0x25). The text view shows NL as a line break, as
  MQ converts it. Text with only NL line ends stays editable and a line break is written back as
  NL, so the bytes are kept; text with both is read-only (the hex view shows which is which).
  Elsewhere a line break is written as LF, as MQ converts LF; Convert to turns NL into LF, as MQ
  does.
- **Code page tables** are generated (`tools/gen_ebcdic.py`, `tools/gen_ascii_pages.py`) from
  Python's codecs and iconv, and checked byte for byte against MQ 9.4's own conversion. Where
  they disagreed, MQ's mapping is used, as IBM's definition of the CCSID: IBM's 1252 has no €, Ž
  or ž (5348 does); its PC pages move the controls 0x1A, 0x1C and 0x7F, and 437's 0xE6 is Greek
  mu; EBCDIC 0xBC is the macron in 273 and its neighbours; iconv's 278, 285 and 871 had
  characters in the wrong places. The tables keep IBM's standard NL (0x15, U+0085), which MQ
  converts to LF like 0x25; the text view shows it as a line break (above). MQ does not
  convert 367 (US-ASCII) or 1155, so the app reads them but does not offer them as targets.

  The multi-byte and Greek tables (`tools/gen_mbcs.py`, into `src/mbcs/`) are ICU's IBM tables
  (unicode-org/icu-data, under the Unicode License v3 in `src/mbcs/LICENSE`), in the version that matches MQ 9.4.5; every code was
  sent through MQ. Where none matched, MQ's mapping is used (`tools/mbcs_mq_fixes.json`): 38
  JIS 1978/1983 kanji variants in the Japanese EUC pages, 25 characters 1388 has as private-use
  codes, and 6 symbols in 970. GB 18030 uses IBM's 5488 table (every code matched MQ for both
  1392 and 5488) for the BMP; the supplementary planes are four-byte codes in order from
  0x90308130, as MQ converts them. The integration test checks a sample of every table against MQ;
  `MQUTIL_TEST_CODEPAGES_FULL=1` checks every code.
- **Load and save** the data from and to a file (File menu, or the Data tab). Loading keeps the MQMD.
  The file holds the headers and the body; a file that starts with a supported header loads them into
  the Headers tab (in this machine's encoding).
- **Headers**: the chain of headers between the MQMD and the body is split off on load and
  rebuilt on put, each header's Format linked to the next. Supported: the dead-letter header
  (MQDLH), RFH2, RFH version 1, and the CICS (MQCIH) and IMS (MQIIH) bridge headers, in any order
  and number; parsing stops at the first other format, which is
  the body. Each header's integers use the encoding of the structure before it. Add, remove and
  reorder headers; the Data tab edits the body after them.
  - **Dead-letter header**: reason (with names for the common MQRC/MQFB values), destination
    queue and queue manager, put application, date and time. *Remove and re-route* drops the
    header and sets the queue to its destination, ready to Put.
  - **RFH2**: flags, folder CCSID and folders. The folders MQ defines have forms:
    - `mcd`: message domain (jms_text and the other JMS types, or a broker domain), set, type
      and format.
    - `jms`: destination, reply-to, timestamp and expiration (shown as UTC dates, with a Now
      button), correlation ID, priority, delivery mode, group ID and sequence.
    - `psc`: a queued publish/subscribe command (Publish, RegSub, DeregSub, ReqUpdate,
      DeletePub) with its topics, options, subscriber queue and the other fields the command
      uses.

    A form keeps the fields in MQ's order, checks numbers, and keeps fields it doesn't know
    (listed under "Other fields"). Other flat folders (usr) are name / type (`dt`) / value
    fields, anything else is XML; "Edit as XML" works for every folder. Folders in UTF-8, UTF-16
    (1200) and UCS-2 (13488, 17584), in the header's byte order, as MQ reads them; also ASCII
    and EBCDIC code pages.
  - **RFH version 1** (MQHRF): flags and the name/value string (e.g. `MQPSCommand Publish`).
  - **CICS bridge header** (MQCIH, versions 1 and 2) and **IMS bridge header** (MQIIH): every
    field, with named choices for the coded ones (UOWControl, LinkType, GetWaitInterval,
    TranState, CommitMode, …). Layouts and defaults are checked against MQ's C structures.
  - **EBCDIC**: each header's characters are in the CCSID of the structure before it (the MQMD
    for the first), so headers written on z/OS read and write in EBCDIC: CCSIDs 037, 273, 277,
    278, 280, 284, 285, 297, 500, 871, 1026, their euro versions 1140–1149 and 1155, and 1047.
    When reading, the StrucId decides ASCII or EBCDIC (a mislabelled header is read and noted).
    Integers follow each header's encoding (785 on z/OS). RFH2 folders may be EBCDIC too, but
    MQ only converts Unicode folders, so the app offers only 1208, 1200, 13488 and 17584.
- **Convert** (next to Browse): Get and Browse ask the queue manager to convert messages to
  UTF-8 and this machine's encoding (MQGMO_CONVERT). If MQ cannot, the message comes back as it
  was put with MQ's warning shown. Found in testing with MQ 9.4: it converts DLH, RFH, RFH2 and
  IIH chains, but not MQCIH (MQRC_FORMAT_ERROR), nor RFH2 folders that are not Unicode
  (MQRC_SOURCE_CCSID_ERROR); after an IIH it converts the body but leaves the IIH's
  CodedCharSetId and Encoding unchanged.
- **Message properties**: name, type (string, boolean, int8 to int64, float32/64, bytes as hex,
  null) and value, sent through a message handle on put. On get and browse, properties come back
  either as properties (Properties tab, and a count in the browse list) or as RFH2 folders in the
  data (MQGMO_PROPERTIES_FORCE_MQRFH2), chosen in the Properties tab and saved in the settings.
- **Put**, **Get** (the first message, or the selected one by MsgId) and **Browse** up to N messages.
  A browse keeps the first 1 MB of each message; a get keeps all of it. **Put ×N** (next to
  Wait) puts N copies of the message through one open of the queue, each with its own MsgId
  when New MsgId on put is ticked; it shows its progress and can be cancelled.
- **Queues…**: the queue manager's queues from the command server (a PCF Inquire Queue command,
  replies on a temporary dynamic queue): name, type, depth, maximum depth, open counts, inhibited
  flags, alias and remote targets, description. Filter by name and type; SYSTEM queues are hidden
  unless asked for. Queues the user may not display are counted, not listed. Listing needs
  authority that the developer image's `app` user does not have (put to
  SYSTEM.ADMIN.COMMAND.QUEUE, get from SYSTEM.DEFAULT.MODEL.QUEUE, display on the queue manager
  and the queues); without it the sheet says so and offers the recently used queues. Browse also
  shows the queue's depth (MQINQ).
- **Get options**: a wait interval (Get waits up to that many seconds for a message); match by
  MsgId, CorrelId, GroupId and MsgSeqNumber, each fillable from the loaded message's MQMD; and
  for groups and segments, logical order, all messages in group available, all segments
  available, and complete message (MQ joins the segments). Matching and the group options apply
  to Browse too. In logical order the queue stays open between gets, so MQ keeps the place in a
  group.
- **Syncpoint**: Get and Put in a unit of work. The window shows what is uncommitted, with
  Commit and Back out (also in the Queue menu). The app never commits on its own: MQ commits on a
  normal disconnect, so Disconnect, reconnecting and Quit ask, then back out first.
- **Request…** (also *Request and reply…* in the Queue menu): puts the message as a request
  (MsgType Request, ReplyToQ set) and waits for the reply whose CorrelId is the request's MsgId,
  or its own CorrelId when its Report options have MQRO_PASS_CORREL_ID. The reply is got and
  loaded into the editor, with the time it took. The request is kept: while the reply shows, a
  strip offers **Back to request** (the editor as it was when sent) and **Send again** (the same
  request, waiting for a new reply); both are also in the Queue menu. The reply queue is the one named (the MQMD's
  ReplyToQ by default), or a temporary dynamic queue made from SYSTEM.DEFAULT.MODEL.QUEUE for the
  request and deleted after it (this needs `+get +dsp` on the model queue). The queue is opened
  before the put, so a fast reply is not missed. The wait shows its progress and can be
  cancelled. The request is put and the reply got outside syncpoint, since a request in a unit of
  work could not be answered until the commit.
- **Whole queues** (Queue menu):
  - **Copy messages…** and **Move messages…** to another queue: all of them or the first N, with
    their properties. Copy browses, so the source stays as it is. Move gets and puts in units of
    work of 100, committed together, so no message is lost or doubled.
  - **Save queue to file…**: all or the first N messages, optionally removing them (each batch
    is written to disk before its gets are committed). Data in hex or as text where printable.
  - **Load file onto queue…**: puts a file's messages, in units of work of 100.
  - **Empty queue…**: removes every message, after asking.

  Files are in the format of IBM MQ's `dmpmqmsg`: the app's files load with `dmpmqmsg -o`, and
  files from `dmpmqmsg` (in its hex, `-dA` and `-dt` styles) load in the app. Message properties
  are saved as an RFH2 header in the data, as `dmpmqmsg` does. Copy, move and load give messages
  a new context by default; keeping the original's needs `+setid` or `+setall` authority on the
  target, which the developer image's `app` user does not have. MsgIds are kept unless New MsgId
  is ticked. A running operation shows its progress and can be cancelled; what is done so far
  is kept. These operations commit as they go, so they refuse to start while gets or puts of
  your own are uncommitted.

MQ calls run on a background thread, so the window stays responsive.

## Requirements

- Rust 1.89 or later
- An IBM MQ client: the [macOS toolkit](https://public.dhe.ibm.com/ibmdl/export/pub/software/websphere/messaging/mqdev/mactoolkit/)
  or the [redistributable client](https://public.dhe.ibm.com/ibmdl/export/pub/software/websphere/messaging/mqdev/redist/)
  for Windows and Linux. Set `MQ_HOME` if it is not installed in `/opt/mqm`.

## Run

```sh
cargo run --release
```

A local queue manager for trying it out (the `app` user's password is set by `MQ_APP_PASSWORD`):

```sh
docker run --env LICENSE=accept --env MQ_QMGR_NAME=QM1 --env MQ_APP_PASSWORD=passw0rd \
  --publish 1414:1414 --detach --rm --name QM1 icr.io/ibm-messaging/mq:latest
```

On Apple Silicon there is no ARM64 image, and the latest x86-64 image needs CPU features that
Rancher Desktop's emulator lacks (`CPU does not support x86-64-v3`). The 9.4.5.1 image works under emulation:

```sh
docker run --platform linux/amd64 --env LICENSE=accept --env MQ_QMGR_NAME=QM1 --env MQ_APP_PASSWORD=passw0rd \
  --publish 1414:1414 --detach --name QM1 icr.io/ibm-messaging/mq:9.4.5.1-r1
```

To get a TLS channel, mount a key and certificate into the container
(`--volume /path/server:/etc/mqm/pki/keys/default:ro`, holding `tls.key` and `tls.crt`). The developer
channels then require TLS. Add the certificate to a client key repository with
`runmqakm -cert -add -db client.p12 -pw <password> -label qm -file tls.crt`.

The default profile connects to it: queue manager `QM1`, channel `DEV.APP.SVRCONN`,
`localhost(1414)`, user `app`. Use queue `DEV.QUEUE.1`.

## macOS app

```sh
tools/macos_app.sh   # dist/mqutil.app and dist/mqutil-<version>-macos-<arch>.dmg
```

The app uses the IBM MQ client installed on the Mac, in `/opt/mqm` (or `MQ_HOME` when built);
it does not include it, as IBM's macOS client is licensed for developers. Without the client the
app does not start. It is built for the Mac's architecture, which must be the client's (arm64
for the current client). Settings are kept where `cargo run` keeps them.

The app is signed ad hoc, which runs on the Mac that built it. To give it to others, sign it
with a Developer ID and have Apple notarize it, or macOS will refuse to open it:

```sh
SIGN_IDENTITY="Developer ID Application: Name (TEAMID)" NOTARY_PROFILE=<notarytool profile> \
  tools/macos_app.sh
```

It is signed with the hardened runtime and allowed to load the MQ libraries, which are signed
by IBM (`assets/macos/mqutil.entitlements`). The icon is drawn by `tools/make_icon.py`.

## Test

```sh
cargo test                       # unit tests; no queue manager needed
MQUTIL_TEST_MQSERVER='DEV.APP.SVRCONN/TCP/localhost(1414)' MQUTIL_TEST_PASSWORD=passw0rd \
  cargo test --test queue_manager   # put, browse, get, MQMD and group fields, properties, RFH2,
                                    # DLH chains and re-routing, CIH, IIH and RFH v1, and an EBCDIC
                                    # chain and every body code page checked against MQ's own
                                    # conversion, syncpoint, match options, groups and segments,
                                    # wait, request and reply, and the queue list
                                    # (empties DEV.QUEUE.1, DEV.QUEUE.2 and DEV.QUEUE.3)
# The queue list test checks the "not authorised" answer, unless MQUTIL_TEST_PCF is set because the
# user may list queues (the request test then also replies on a temporary dynamic queue); for `app` on the developer image (see the test for the commands):
#   setmqaut -m QM1 -n SYSTEM.ADMIN.COMMAND.QUEUE -t q -p app +put +dsp   (and four more)
# TLS: a queue manager whose channel has SSLCIPH set, and a client key repository that trusts its certificate
MQUTIL_TEST_TLS_MQSERVER='DEV.APP.SVRCONN/TCP/localhost(1415)' MQUTIL_TEST_TLS_KEYREPO=/path/client.p12 \
  MQUTIL_TEST_TLS_KEYPASSWORD=... MQUTIL_TEST_PASSWORD=passw0rd cargo test --test queue_manager tls
# A dead-letter header written by MQ: the test has MQ dead-letter a report, reads it and removes it
MQUTIL_TEST_DLQ=DEV.DEAD.LETTER.QUEUE MQUTIL_TEST_MQSERVER=... cargo test --test queue_manager real_dead
cargo run --example snapshot [-- dir]   # renders the window offscreen to BMP images (default: mqutil-snapshots in the temp folder)
```

## Layout

| Path | Contents |
|---|---|
| `src/model.rs` | Profiles, messages and formatting. Pure code, unit tested |
| `src/mqmd.rs` | The editable MQMD: defaults, validation, report flags, hex identifiers |
| `src/data.rs` | Text and hex views of message data |
| `src/editor.rs` | The current message, file load and save, and the Data, MQMD, Headers and Properties tabs |
| `src/headers.rs` | The header chain: parse, build and link formats. Pure code, unit tested |
| `src/dlh.rs` | MQDLH parse and build, reason names. Pure code, unit tested |
| `src/fixed.rs` | Table-described headers, MQCIH and MQIIH: parse, build. Pure code, unit tested |
| `src/ebcdic.rs` | EBCDIC code pages and header character handling. Pure code, unit tested |
| `src/ebcdic_tables.rs` | Generated EBCDIC tables (`tools/gen_ebcdic.py`) |
| `src/codepage.rs` | Body text in every supported CCSID: decode, encode, convert. Pure code, unit tested |
| `src/codepage_tables.rs` | Generated ASCII-based tables (`tools/gen_ascii_pages.py`) |
| `src/mbcs.rs` | Multi-byte pages (Japanese, Chinese, Korean, Greek EBCDIC): SO/SI, hex columns. Pure code, unit tested |
| `src/mbcs_tables.rs`, `src/mbcs/` | Generated multi-byte tables (`tools/gen_mbcs.py`, `tools/mbcs_mq_fixes.json`) |
| `src/rfh1.rs` | MQRFH (version 1) parse and build. Pure code, unit tested |
| `src/rfh2.rs` | MQRFH2 parse and build, flat folder fields. Pure code, unit tested |
| `src/header_edit.rs` | The Headers tab: one card per header; DLH, RFH v1, CIH and IIH forms |
| `src/rfh2_edit.rs` | The editable RFH2 and its folder editor |
| `src/rfh2_forms.rs` | The mcd, jms and psc folder forms: their fields, order and checks. Pure code, unit tested |
| `src/pcf.rs` | PCF Inquire Queue command and responses for the queue list. Pure code, unit tested |
| `src/get_options.rs` | The get options card: match fields, group and segment options |
| `src/formats.rs` | The XML, parsed XML, JSON and FIX views. Pure code, unit tested |
| `src/dump.rs` | Queue files in `dmpmqmsg`'s format: write and read. Pure code, unit tested |
| `src/queue_ops.rs` | The dialogs to copy, move, save, load and empty a queue |
| `src/props.rs` | Message properties as typed text, and how get returns them |
| `src/settings.rs` | Saved settings (JSON) |
| `src/mq/session.rs` | Blocking MQ calls: connect, put, browse, get, request and reply, syncpoint, whole-queue operations, queue list and depth, message properties |
| `src/mq/worker.rs` | Background thread that runs the session and wakes the UI |
| `src/app.rs` | The CPUI window |
| `assets/macos/` | The app's Info.plist, entitlements and icon |
| `tools/macos_app.sh`, `tools/make_icon.py` | Build the macOS app and disk image; draw the icon |
| `build.rs` | Adds the MQ client library folder to the binary's run-time search path |

## Next features

Planned, in the order they are likely to come:

- **Publish/subscribe**, as rfhutil's PS tab:
  - First, publish the current message to a topic string or topic object (optionally retained),
    and subscribe to a topic string (wildcards included) with a managed, non-durable
    subscription. Publications are got one at a time into the editor, with their topic.
  - Then durable subscriptions (named, resumed and removed), publications delivered to a named
    queue, asking for the retained publication (MQSUBRQ), selectors, and options such as not
    receiving your own publications.
- **COBOL copybook view**: a Data view that lays the body out by a COBOL copybook, as rfhutil's
  COBOL format does: PIC X and 9, signed and zoned decimal, binary (COMP, COMP-4, COMP-5),
  packed decimal (COMP-3), OCCURS (with DEPENDING ON), REDEFINES and FILLER, with host or PC
  integers and EBCDIC or ASCII text. Read-only. Hexadecimal floating point (COMP-1, COMP-2) and
  SYNC alignment may come later.
- **Windows build and CI**: build against the Windows MQ client, a GitHub Actions workflow that
  runs the unit tests, and a Windows package alongside the macOS app.

Smaller items that may come with them: a collapsible tree for the XML and JSON views, Format and
Compact buttons that rewrite an XML or JSON body, and signing and notarizing the macOS app with
a Developer ID.

## License

mqutil is licensed under the [Apache License, Version 2.0](LICENSE.md).

The multi-byte code page tables in `src/mbcs/` are generated from ICU's mapping tables and are
under the Unicode License v3 (`src/mbcs/LICENSE`). The IBM MQ client is not part of mqutil: it
is installed separately, under IBM's license.
