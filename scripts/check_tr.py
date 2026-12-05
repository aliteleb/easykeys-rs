"""Checks lang/ar/LC_MESSAGES/inputforge.po against the texts marked for translation.

Finds @tr("...") in ui/**/*.slint and tr("...") / trf!("...") /
i18n::mark("...") in src/**/*.rs,
then reports texts missing from the .po, duplicate msgids, and (with -u)
.po entries nothing uses. `--list` prints every marked text instead.
Run from anywhere: python scripts/check_tr.py
"""
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PO = ROOT / "lang" / "ar" / "LC_MESSAGES" / "inputforge.po"
STR = r'"((?:[^"\\]|\\.)*)"'
SLINT_RE = re.compile(r'@tr\(\s*' + STR)
RUST_RE = re.compile(r'(?<![\w.])(?:(?:crate::)?i18n::)?(?:tr\(|trf!\(|i18n::mark\()\s*' + STR)


def unescape(s):
    out, i = [], 0
    while i < len(s):
        c = s[i]
        if c == "\\" and i + 1 < len(s):
            n = s[i + 1]
            out.append({"n": "\n", "t": "\t"}.get(n, n))
            i += 2
        else:
            out.append(c)
            i += 1
    return "".join(out)


def used():
    found = {}
    for path in sorted((ROOT / "ui").rglob("*.slint")):
        for m in SLINT_RE.finditer(path.read_text(encoding="utf-8")):
            found.setdefault(unescape(m.group(1)), []).append(path.relative_to(ROOT).as_posix())
    for path in sorted((ROOT / "src").rglob("*.rs")):
        if path.name == "i18n.rs":
            continue
        for m in RUST_RE.finditer(path.read_text(encoding="utf-8")):
            found.setdefault(unescape(m.group(1)), []).append(path.relative_to(ROOT).as_posix())
    return found


def po_ids():
    ids, cur, field = [], None, None
    entries = []
    for line in PO.read_text(encoding="utf-8").splitlines():
        line = line.strip()
        if line.startswith("msgid "):
            if cur is not None:
                entries.append(cur)
            cur = [unescape(line[6:].strip()[1:-1]), ""]
            field = 0
        elif line.startswith("msgstr "):
            cur[1] = unescape(line[7:].strip()[1:-1])
            field = 1
        elif line.startswith('"') and cur is not None:
            cur[field] += unescape(line[1:-1])
    if cur is not None:
        entries.append(cur)
    return [e for e in entries if e[0] != ""]


def main():
    sys.stdout.reconfigure(encoding="utf-8")
    found = used()
    if "--list" in sys.argv:
        for k in sorted(found):
            print(repr(k), " ", ", ".join(sorted(set(found[k]))))
        return 0
    entries = po_ids()
    ids = [e[0] for e in entries]
    seen, dups = set(), []
    for i in ids:
        if i in seen:
            dups.append(i)
        seen.add(i)
    missing = [k for k in sorted(found) if k not in seen]
    empty = [e[0] for e in entries if not e[1]]
    bad = [e[0] for e in entries if e[0].count("{}") != e[1].count("{}") and e[1]]
    for k in missing:
        print(f"missing: {k!r}  ({', '.join(sorted(set(found[k])))})")
    for k in dups:
        print(f"duplicate: {k!r}")
    for k in empty:
        print(f"untranslated: {k!r}")
    for k in bad:
        print(f"placeholder count differs: {k!r}")
    if "-u" in sys.argv:
        for k in ids:
            if k not in found:
                print(f"unused: {k!r}")
    print(f"{len(found)} marked texts, {len(ids)} .po entries, "
          f"{len(missing)} missing, {len(dups)} duplicates")
    return 1 if missing or dups or bad else 0


if __name__ == "__main__":
    sys.exit(main())
