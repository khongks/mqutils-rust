"""Multi-byte code page tables (Japanese, Chinese, Korean, and Greek EBCDIC) from ICU's IBM
mapping tables (https://github.com/unicode-org/icu-data, charset/data/ucm), checked against
IBM MQ's own conversion.

    python3 -I tools/gen_mbcs.py probe <ucm dir> <probe input>
        Writes one line per test message, "CCSID HEX", with every code of every table below.
        Run them through MQ with a throwaway test: put each line's bytes with that CCSID (and
        encoding 546), get it with MQGMO_CONVERT to 1208, and write one line for each:
        "CCSID <MQMD CCSID after the get> <warning in quotes, "" for none> <data in hex>".
    python3 -I tools/gen_mbcs.py compare <ucm dir> <probe input> <probe output> [--fix]
        Compares MQ's conversion with each table, and prints the differences. With --fix, adds
        them to tools/mbcs_mq_fixes.json, which the tables then follow.
    python3 -I tools/gen_mbcs.py generate <ucm dir>
        Writes src/mbcs/*.bin and src/mbcs_tables.rs.

Binary table format (read by src/mbcs.rs): b"MBCS", a stateful flag byte (EBCDIC with SO/SI),
then for each code length 1-4 with codes: the length byte, a varint count, and for each code in
order: varint(code - previous code), varint(zigzag(first code point - previous first code
point) << 2 | decode_only << 1 | sequence), and for a sequence varint(count - 1) and a varint
for each further code point. A length byte of 0 ends the table.
"""

import json
import os
import re
import sys

# CCSID: ICU table. Chosen where ICU has several by the comparison with MQ 9.4.
TABLES = {
    # Japanese
    943: "ibm-943_P14A-1999",
    932: "ibm-932_P12A-1999",
    954: "ibm-33722_P120-1999",
    5050: "ibm-33722_P120-1999",
    33722: "ibm-33722_P120-1999",
    930: "ibm-930_P120-1999",
    939: "ibm-939_P120-1999",
    5026: "ibm-5026_P120-1999",
    5035: "ibm-5035_P120-1999",
    1390: "ibm-1390_P110-2003",
    1399: "ibm-1399_P110-2003",
    # Simplified Chinese
    1386: "ibm-1386_P110-1997",
    1381: "ibm-1381_P110-1999",
    1383: "ibm-1383_P110-1999",
    935: "ibm-935_P110-1999",
    1388: "ibm-1388_P103-2001",
    # GB 18030: IBM's table for the BMP; the supplementary planes are algorithmic (src/mbcs.rs)
    1392: "ibm-5488_P100-2001",
    5488: "ibm-5488_P100-2001",
    # Korean
    1363: "ibm-1363_P11B-1999",
    970: "ibm-970_P110_P110-2006_U2",
    949: "ibm-949_P11A-1999",
    933: "ibm-933_P110-1999",
    1364: "ibm-1364_P110-2007",
    # Traditional Chinese
    950: "ibm-950_P110-1999",
    964: "ibm-964_P110-1999",
    937: "ibm-937_P110-1999",
    1371: "ibm-1371_P100-1999",
    # Greek EBCDIC
    875: "ibm-875_P100-1995",
    4971: "ibm-4971_P100-1999",
}

# Where MQ's conversion (to 1208) differs from ICU's table: {"CCSID": {"code hex": [code points]}},
# written by "compare --fix". MQ is taken as IBM's definition of the CCSID, as for the single-byte
# pages. An empty list is a code MQ does not convert (it gives a substitution character): it is
# dropped.
FIXES_FILE = os.path.join(os.path.dirname(os.path.abspath(__file__)), "mbcs_mq_fixes.json")


def load_fixes():
    if not os.path.exists(FIXES_FILE):
        return {}
    with open(FIXES_FILE) as f:
        return {int(k): {bytes.fromhex(c): cps for c, cps in v.items()} for k, v in json.load(f).items()}


MQ_FIXES = load_fixes()


def parse(path):
    """(stateful, [(code bytes, [code points], decode_only)]) for a .ucm file."""
    stateful = False
    maps = []
    in_map = False
    line_re = re.compile(r"^((?:<U[0-9A-F]+>)+)\s+((?:\\x[0-9A-F]{2})+)\s*\|([0-4])")
    with open(path, encoding="ascii") as f:
        for line in f:
            line = line.strip()
            if line.startswith("<uconv_class>"):
                stateful = "EBCDIC_STATEFUL" in line
            elif line == "CHARMAP":
                in_map = True
            elif line == "END CHARMAP":
                break
            elif in_map and line.startswith("<U"):
                m = line_re.match(line)
                if not m:
                    sys.exit("%s: cannot read %r" % (path, line))
                cps = [int(x, 16) for x in re.findall(r"<U([0-9A-F]+)>", m.group(1))]
                code = bytes(int(x, 16) for x in re.findall(r"\\x([0-9A-F]{2})", m.group(2)))
                flag = int(m.group(3))
                # 0: both ways; 3: bytes to Unicode only. 1 (Unicode to bytes only) and 2
                # (substitution) are not used: the app writes only what reads back the same.
                if flag in (0, 3):
                    maps.append((code, cps, flag == 3))
    return stateful, maps


def table(ucm_dir, ccsid):
    stateful, maps = parse(os.path.join(ucm_dir, TABLES[ccsid] + ".ucm"))
    fixes = MQ_FIXES.get(ccsid, {})
    if fixes:
        maps = [(c, fixes.get(c, cps), d) for c, cps, d in maps if fixes.get(c, cps)]
    maps = sorted(maps, key=lambda m: (len(m[0]), m[0]))
    seen = set()
    for code, _, _ in maps:
        assert code not in seen, (ccsid, code.hex())
        seen.add(code)
    # Writing must give one code for each character: where a fix makes two codes read as the
    # same characters, the later is read-only.
    written = set()
    for i, (code, cps, decode_only) in enumerate(maps):
        if not decode_only:
            if tuple(cps) in written:
                maps[i] = (code, cps, True)
            written.add(tuple(cps))
    return stateful, maps


def rows(stateful, maps):
    """The codes in groups that make one test message each (by all bytes but the last), and
    each code with its code points."""
    groups = {}
    for code, cps, _ in maps:
        groups.setdefault((len(code), code[:-1]), []).append((code, cps))
    for (length, _), group in sorted(groups.items()):
        data = b"".join(c for c, _ in group)
        if stateful and length == 2:
            data = b"\x0e" + data + b"\x0f"
        yield data, [(c.hex(), cps) for c, cps in group]


def probe(ucm_dir, out):
    index = []
    with open(out, "w") as f:
        for ccsid in TABLES:
            stateful, maps = table(ucm_dir, ccsid)
            for data, cps in rows(stateful, maps):
                f.write("%d %s\n" % (ccsid, data.hex().upper()))
                index.append((ccsid, cps))
    with open(out + ".json", "w") as f:
        json.dump(index, f)


def compare(ucm_dir, probe_in, probe_out, fix=False):
    with open(probe_in + ".json") as f:
        index = json.load(f)
    with open(probe_out) as f:
        results = f.read().splitlines()
    sent = open(probe_in).read().splitlines()
    assert len(results) == len(index) == len(sent)
    report = {}
    found = {}
    for (ccsid, codes), line, sent_line in zip(index, results, sent):
        cps = [cp for _, c in codes for cp in c]
        parts = line.split(" ")
        got_ccsid, note, hexdata = parts[1], parts[2], parts[3] if len(parts) > 3 else ""
        problems = report.setdefault(ccsid, [])
        if got_ccsid != "1208" or note != '""':
            problems.append("not converted: %s %s" % (got_ccsid, note))
            continue
        theirs = [ord(c) for c in bytes.fromhex(hexdata).decode("utf-8")]
        if len(theirs) != len(cps):
            problems.append("row %s: %d code points, MQ %d" % (sent_line.split(" ")[1][:8], len(cps), len(theirs)))
            continue
        at = 0
        for code, ours in codes:
            mq = theirs[at:at + len(ours)]
            at += len(ours)
            # MQ converts EBCDIC NL (0x15) to LF, as for the single-byte pages; kept as U+0085.
            if ours != mq and not (ours == [0x85] and mq == [0x0A]):
                problems.append("%s: %s MQ %s" % (code, " ".join("U+%04X" % c for c in ours), " ".join("U+%04X" % c for c in mq)))
                # A substitution character: MQ does not convert the code.
                found.setdefault(str(ccsid), {})[code] = [] if mq in ([0xFFFD], [0x1A]) else mq
    for ccsid in TABLES:
        problems = report.get(ccsid, [])
        print("%5d %-32s %s" % (ccsid, TABLES[ccsid], "ok" if not problems else "%d differ: %s" % (len(problems), problems[:6])))
    if fix:
        old = {}
        if os.path.exists(FIXES_FILE):
            with open(FIXES_FILE) as f:
                old = json.load(f)
        for ccsid, codes in found.items():
            old.setdefault(ccsid, {}).update(codes)
        with open(FIXES_FILE, "w") as f:
            json.dump(old, f, indent=1, sort_keys=True)
        print("fixes written to", FIXES_FILE)


def varint(n):
    out = bytearray()
    while True:
        b = n & 0x7F
        n >>= 7
        if n:
            out.append(b | 0x80)
        else:
            out.append(b)
            return bytes(out)


def zigzag(n):
    return (n << 1) if n >= 0 else ((-n << 1) - 1)


def encode_table(stateful, maps):
    out = bytearray(b"MBCS")
    out.append(1 if stateful else 0)
    for length in (1, 2, 3, 4):
        group = [m for m in maps if len(m[0]) == length]
        if not group:
            continue
        out.append(length)
        out += varint(len(group))
        prev_code, prev_cp = 0, 0
        for code, cps, decode_only in group:
            value = int.from_bytes(code, "big")
            out += varint(value - prev_code)
            out += varint(zigzag(cps[0] - prev_cp) << 2 | (2 if decode_only else 0) | (1 if len(cps) > 1 else 0))
            if len(cps) > 1:
                out += varint(len(cps) - 1)
                for cp in cps[1:]:
                    out += varint(cp)
            prev_code, prev_cp = value, cps[0]
    out.append(0)
    return bytes(out)


def generate(ucm_dir):
    os.makedirs("src/mbcs", exist_ok=True)
    files = {}
    for ccsid in TABLES:
        data = encode_table(*table(ucm_dir, ccsid))
        # CCSIDs with the same table share the file.
        name = next((n for n, d in files.items() if d == data), "%d.bin" % ccsid)
        files[name] = data
        TABLES[ccsid] = (TABLES[ccsid], name)
    # Old tables go; LICENSE (ICU's, which the tables come under) stays.
    for name in os.listdir("src/mbcs"):
        if name.endswith(".bin") and name not in files:
            os.remove(os.path.join("src/mbcs", name))
    for name, data in files.items():
        with open(os.path.join("src/mbcs", name), "wb") as f:
            f.write(data)
    lines = [
        "//! Multi-byte code page tables, generated by tools/gen_mbcs.py (not hand-written) from ICU's",
        "//! IBM mapping tables, checked against IBM MQ's conversion. Regenerate rather than edit.",
        "",
        "/// (CCSID, table in the format tools/gen_mbcs.py describes).",
        "pub const TABLES: [(i32, &[u8]); %d] = [" % len(TABLES),
    ]
    for ccsid, (source, name) in TABLES.items():
        fix = ", with IBM MQ's mapping for %d codes" % len(MQ_FIXES[ccsid]) if MQ_FIXES.get(ccsid) else ""
        lines.append("    // %s%s" % (source, fix))
        lines.append('    (%d, include_bytes!("mbcs/%s")),' % (ccsid, name))
    lines.append("];")
    with open("src/mbcs_tables.rs", "w") as f:
        f.write("\n".join(lines) + "\n")
    total = sum(len(d) for d in files.values())
    print("%d tables, %d files, %d bytes" % (len(TABLES), len(files), total))


if __name__ == "__main__":
    # Trying other ICU tables: MBCS_ONLY="943=ibm-943_P130-1999,932=..." limits the run to those.
    only = os.environ.get("MBCS_ONLY")
    if only:
        TABLES = dict((int(k), v) for k, v in (x.split("=") for x in only.split(",")))
    cmd = sys.argv[1]
    if cmd == "probe":
        probe(sys.argv[2], sys.argv[3])
    elif cmd == "compare":
        compare(sys.argv[2], sys.argv[3], sys.argv[4], "--fix" in sys.argv[5:])
    elif cmd == "generate":
        generate(sys.argv[2])
    else:
        sys.exit(__doc__)
