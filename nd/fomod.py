"""Answer a FOMOD installer's questions without its wizard.

`plan` reads ModuleConfig.xml and decides every group: options the installer
itself marks Required or Recommended (including the ones it recommends because
a file of another mod is present), steered by the user's preferred terms. The
result lists what was chosen and the files to lay out. Scripted installers are
not handled here.
"""
import re
import shutil
import xml.etree.ElementTree as ET
from pathlib import Path


def _tag(node) -> str:
    return node.tag.rsplit("}", 1)[-1]


def _child(node, name):
    return next((c for c in node if _tag(c) == name), None) if node is not None else None


def _children(node, name) -> list:
    return [c for c in node if _tag(c) == name] if node is not None else []


def _root(xml: bytes):
    try:
        return ET.fromstring(xml)
    except ET.ParseError:
        # The declared encoding is often wrong (UTF-16 files declaring UTF-8).
        for encoding in ("utf-8-sig", "utf-16", "cp1252"):
            try:
                text = xml.decode(encoding)
            except UnicodeError:
                continue
            try:
                return ET.fromstring(re.sub(r"^\s*<\?xml[^>]*\?>", "", text.lstrip("﻿")))
            except ET.ParseError:
                continue
        raise ValueError("The FOMOD installer file could not be read")


def _words(text: str) -> str:
    return " " + " ".join(re.findall(r"[a-z0-9]+", str(text).lower())) + " "


def terms(prefer) -> tuple:
    """(wanted, unwanted) from "NAT 3, =Vanilla, !Vivid Weathers" or a list.

    A term matches an option whose "step / group / option" contains its words;
    "=term" only an option named exactly that, "!term" keeps options unchosen."""
    if isinstance(prefer, str):
        prefer = re.split(r"[,;\n]", prefer)
    wanted, unwanted = [], []
    for term in prefer or ():
        term = str(term).strip()
        words = _words(term.lstrip("!="))
        if words.strip():
            (unwanted if term.startswith("!") else wanted).append((term.lstrip("!").startswith("="), words))
    return wanted, unwanted


def _matches(term: tuple, option: dict) -> bool:
    exact, words = term
    return words == option["exact"] if exact else words in option["path"]


def _holds(node, flags: dict, active) -> bool:
    if node is None:
        return True
    results = []
    for child in node:
        kind = _tag(child)
        if kind == "fileDependency":
            present = bool(active(child.get("file", "")))
            results.append(present if child.get("state", "Active") == "Active"
                           else (not present if child.get("state") == "Missing" else False))
        elif kind == "flagDependency":
            results.append(flags.get(child.get("flag", ""), "") == (child.get("value") or ""))
        elif kind == "dependencies":
            results.append(_holds(child, flags, active))
    if not results:
        return True
    return any(results) if node.get("operator", "And") == "Or" else all(results)


def _type(plugin, flags, active) -> str:
    descriptor = _child(plugin, "typeDescriptor")
    simple = _child(descriptor, "type")
    if simple is not None:
        return simple.get("name", "Optional")
    dependent = _child(descriptor, "dependencyType")
    if dependent is None:
        return "Optional"
    for pattern in _children(_child(dependent, "patterns"), "pattern"):
        if _holds(_child(pattern, "dependencies"), flags, active):
            return _child(pattern, "type").get("name", "Optional")
    default = _child(dependent, "defaultType")
    return default.get("name", "Optional") if default is not None else "Optional"


def _files(node) -> list:
    """[(source, destination, is_folder, priority)] of a <files>-like element."""
    found = []
    for item in node if node is not None else ():
        if _tag(item) in ("file", "folder"):
            source = (item.get("source") or "").replace("\\", "/").strip("/")
            destination = item.get("destination")
            destination = source if destination is None else destination.replace("\\", "/").strip("/")
            try:
                priority = int(item.get("priority") or 0)
            except ValueError:
                priority = 0
            found.append((source, destination, _tag(item) == "folder", priority))
    return found


def _choose(kind: str, options: list, wanted: list, unwanted: list) -> None:
    """Mark the options of one group selected, by the group's own rule."""
    def rank(option):
        return next((i for i, term in enumerate(wanted) if _matches(term, option)), None)
    usable = [o for o in options if o["type"] != "NotUsable"]
    for option in usable:
        option["avoided"] = any(_matches(term, option) for term in unwanted)
    liked = sorted((o for o in usable if rank(o) is not None and not o["avoided"]), key=rank)
    suggested = [o for o in usable if o["type"] == "Recommended" and not o["avoided"]]
    required = [o for o in usable if o["type"] == "Required"]
    acceptable = [o for o in usable if not o["avoided"]] or usable
    if kind == "SelectAll":
        chosen = options
    elif kind in ("SelectExactlyOne", "SelectAtMostOne"):
        chosen = (required or liked or suggested)[:1]
        if not chosen and kind == "SelectExactlyOne":
            chosen = acceptable[:1]
    else:
        chosen = required + liked + suggested
        if not chosen and kind == "SelectAtLeastOne":
            chosen = acceptable[:1]
    for option in options:
        option["selected"] = any(option is c for c in chosen)


def plan(xml: bytes, active=lambda path: False, prefer=()) -> dict:
    """{"name", "steps": [{"name", "groups": [{"name", "type", "options": [...]}]}],
    "files": [(source, destination, is_folder, priority)]}.

    `active(path)` says whether a Data-relative file of another mod is present.
    """
    root = _root(xml)
    wanted, unwanted = terms(prefer)
    flags: dict = {}
    files = _files(_child(root, "requiredInstallFiles"))
    steps = []
    for step in _children(_child(root, "installSteps"), "installStep"):
        if not _holds(_child(step, "visible"), flags, active):
            continue
        shown = {"name": step.get("name", ""), "groups": []}
        for group in _children(_child(step, "optionalFileGroups"), "group"):
            options = []
            for plugin in _children(_child(group, "plugins"), "plugin"):
                options.append({
                    "name": plugin.get("name", ""),
                    "type": _type(plugin, flags, active),
                    "path": _words(f"{step.get('name', '')} / {group.get('name', '')} / {plugin.get('name', '')}"),
                    "exact": _words(plugin.get("name", "")),
                    "node": plugin,
                })
            _choose(group.get("type", "SelectAny"), options, wanted, unwanted)
            for option in options:
                plugin = option.pop("node")
                option.pop("path")
                option.pop("exact")
                option.pop("avoided", None)
                if option["selected"]:
                    files += _files(_child(plugin, "files"))
                    for flag in _children(_child(plugin, "conditionFlags"), "flag"):
                        flags[flag.get("name", "")] = (flag.text or "").strip()
            shown["groups"].append({"name": group.get("name", ""), "type": group.get("type", "SelectAny"),
                                    "options": options})
        steps.append(shown)
    for pattern in _children(_child(_child(root, "conditionalFileInstalls"), "patterns"), "pattern"):
        if _holds(_child(pattern, "dependencies"), flags, active):
            files += _files(_child(pattern, "files"))
    name = _child(root, "moduleName")
    return {"name": (name.text or "").strip() if name is not None else "", "steps": steps,
            "files": sorted(files, key=lambda f: f[3])}


def chosen(result: dict) -> list:
    """The selected options as "Group: Option" lines, for display."""
    return [f"{group['name']}: {option['name']}"
            for step in result["steps"] for group in step["groups"]
            for option in group["options"] if option["selected"]]


def _find(base: Path, relative: str):
    """`relative` under `base`, matching each part without regard to case."""
    current = base
    for part in [p for p in relative.split("/") if p]:
        if part in (".", ".."):
            raise ValueError("The FOMOD installer points outside its archive")
        match = current / part
        if not match.exists():
            match = next((c for c in current.iterdir() if c.name.casefold() == part.casefold()), None) \
                if current.is_dir() else None
            if match is None:
                return None
        current = match
    return current


def _merge(source: Path, target: Path) -> None:
    if source.is_dir():
        target.mkdir(parents=True, exist_ok=True)
        for child in source.iterdir():
            existing = next((c for c in target.iterdir() if c.name.casefold() == child.name.casefold()), None)
            _merge(child, existing or target / child.name)
    else:
        target.parent.mkdir(parents=True, exist_ok=True)
        if target.is_dir():
            raise ValueError("The FOMOD installer puts a file where a folder is")
        shutil.copyfile(source, target)


def lay_out(result: dict, base: Path, target: Path) -> int:
    """Copy the planned files from the extracted archive into `target`; returns how many items."""
    target.mkdir(parents=True, exist_ok=True)
    count = 0
    for source, destination, is_folder, _ in result["files"]:
        found = _find(base, source)
        if found is None or found.is_dir() != is_folder:
            continue                     # installers routinely list files they do not ship
        if any(part in (".", "..") or ":" in part for part in destination.split("/") if part):
            raise ValueError("The FOMOD installer writes outside the mod folder")
        place = target
        parts = [p for p in destination.split("/") if p]
        if not is_folder and not parts:
            parts.append(found.name)     # a file with no destination name keeps its own
        for part in parts:
            existing = next((c for c in place.iterdir() if c.name.casefold() == part.casefold()), None) \
                if place.is_dir() else None
            place = existing or place / part
        _merge(found, place)
        count += 1
    return count
