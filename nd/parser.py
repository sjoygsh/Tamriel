"""Parse a freeform mod list text file."""
import re
from dataclasses import dataclass
from typing import List, Tuple, Optional


@dataclass
class ParsedEntry:
    """One line from a mod list, normalized."""
    mod_id:    Optional[int]    # set when ID was found in line
    name:      str              # display name (always set)
    separator: str              # current section header
    author:    Optional[str]    # optional author hint, e.g. "Skyland by SkyrimGuy"
    translations: bool = False  # line ended in a "T" marker: translations are allowed
    file_id:   Optional[int] = None   # a specific (optional/misc) file of mod_id, not its main file
    file_name: str = ""         # that file's Nexus name, for display
    order:     int = 0          # position of the line in the list


# Mod IDs are matched with `\d{2,}` (not `\d{4,}`): plenty of essential
# mods have 2-3 digit IDs — USSEP is 266 — and in the pipe-delimited /
# bare-number forms a run of digits is unambiguously an ID. Single digits
# stay names (e.g. numbered-list artifacts).
_SECTION_RE   = re.compile(r'^#\s*[-=]+\s*(.+?)\s*[-=]+\s*$')
_URL_RE       = re.compile(r'/mods/(\d+)')
_NAME_ID_RE   = re.compile(r'^(.+?)\s*[|]\s*(\d{2,})(?:\s*[|]\s*(\d{2,}))?\s*$')
# A Nexus link may name one file: ?file_id=N (the Files tab) or ?show_file=N.
_FILE_RE      = re.compile(r'[?&](?:file_id|show_file)=(\d+)')
# Links under /skyrim/ are Legendary Edition mods; their ids mean other mods here.
_LE_URL_RE    = re.compile(r'nexusmods\.com/skyrim/mods/', re.I)
_ID_NAME_RE   = re.compile(r'^(\d{2,})\s*[|]\s*(.+)')
_BARE_ID_RE   = re.compile(r'^\d{2,}$')
_AUTHOR_RE    = re.compile(r'^(.+?)\s+by\s+(.+?)$', re.I)
# "SkyUI T", "SkyUI [T]" or "SkyUI (T)": translations are hidden unless asked for.
_TRANSLATIONS_RE = re.compile(r'\s+(?:T|\[T\]|\(T\))$')

# Lists pasted from guides and word processors carry typographic punctuation;
# Nexus search matches none of it ("Dlizzio\u2019s" finds nothing, "Dlizzio's" does).
_TYPOGRAPHY = str.maketrans({
    "\u2018": "'", "\u2019": "'", "\u201a": "'", "\u201b": "'", "\u2032": "'", "\u00b4": "'", "`": "'",
    "\u201c": '"', "\u201d": '"', "\u201e": '"', "\u2033": '"',
    "\u2010": "-", "\u2011": "-", "\u2012": "-", "\u2013": "-", "\u2014": "-", "\u2212": "-",
    "\u00a0": " ", "\u2007": " ", "\u202f": " ", "\u200b": None, "\ufeff": None,
})


def clean(text: str) -> str:
    """Replace typographic quotes, dashes and spaces with their plain forms."""
    return text.translate(_TYPOGRAPHY)


def parse(text: str) -> Tuple[List[ParsedEntry], List[ParsedEntry]]:
    """
    Returns (with_id, needs_search) — both lists of ParsedEntry.
    """
    with_id:     List[ParsedEntry] = []
    needs_search: List[ParsedEntry] = []
    sep = "Unsorted_separator"

    for raw in clean(text).splitlines():
        line = raw.strip()
        if not line:
            continue

        m = _SECTION_RE.match(line)
        if m:
            sep = m.group(1).strip() + "_separator"
            continue
        if line.startswith("#"):
            continue

        marked = _TRANSLATIONS_RE.search(line)
        if marked and line[:marked.start()].strip():
            line = line[:marked.start()].strip()
        entry = _entry(line, sep)
        entry.translations = bool(marked)
        entry.order = len(with_id) + len(needs_search)
        (with_id if entry.mod_id else needs_search).append(entry)

    return with_id, needs_search


def _entry(line: str, sep: str) -> ParsedEntry:
    # URL with mod ID, optionally "Name | URL". Its file_id picks that exact file.
    m = _URL_RE.search(line)
    if m:
        name = line.split("|", 1)[0].strip() if "|" in line and not line.lstrip().startswith("http") else line
        if _LE_URL_RE.search(line):
            # A Legendary Edition id is some other SE mod (or none): search by name.
            return ParsedEntry(None, _split_author(name)[0] if name != line else line, sep, None)
        f = _FILE_RE.search(line)
        return ParsedEntry(int(m.group(1)), name, sep, None, file_id=int(f.group(1)) if f else None)

    # name | id
    m = _NAME_ID_RE.search(line)
    if m:
        name, author = _split_author(m.group(1).strip())
        return ParsedEntry(int(m.group(2)), name, sep, author,
                           file_id=int(m.group(3)) if m.group(3) else None)
    m = _ID_NAME_RE.search(line)
    if m:
        name, author = _split_author(m.group(2).strip())
        return ParsedEntry(int(m.group(1)), name, sep, author)

    # bare id
    if _BARE_ID_RE.match(line):
        return ParsedEntry(int(line), f"Mod_{line}", sep, None)

    # name (+ optional author hint)
    name, author = _split_author(line)
    return ParsedEntry(None, name, sep, author)


def _split_author(s: str) -> Tuple[str, Optional[str]]:
    m = _AUTHOR_RE.match(s)
    if m:
        return m.group(1).strip(), m.group(2).strip()
    return s, None
