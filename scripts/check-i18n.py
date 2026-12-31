#!/usr/bin/env python3
"""Fail when a user-facing UI/error string is not wrapped in tr()/pick()/t().

The unit of inspection is one statement. Statements are split on ';'
outside strings, char literals, raw strings and comments, so two
statements on one line are checked separately and a ';' or '}' inside
a string literal never splits or ends anything.

Wrapped calls (tr/tr_format/pick/t/label_lang/display_lang/ui_text)
and log calls (logging::log/log_warning_once) are removed as balanced
spans before the remaining literals are inspected. That means one
wrapped call no longer exempts a second, unwrapped literal in the
same statement, and a log call no longer exempts UI text next to it.

Non-display literals are not UI text and never flag: file-name
patterns (recording-{stamp}.mp4), egui panel/area/texture ids,
registry paths, CLI flags, env! names, TOML/table keys, file-dialog
filter labels (Video MP4 (*.mp4)), comparison/match patterns, and
lowercase identifier values (mode "window", action "save") that are
not the direct argument of a UI call. A lowercase word passed
directly to a UI call (ui.label("settings")) still flags, and any
unwrapped phrase next to a non-display literal still flags.

concat!(...) fragments are joined before inspection, so splitting a
word across fragments does not hide it. In a UI statement any
unwrapped multi-word phrase is flagged, whatever language it is in;
error statements use the Indonesian/English keyword lists.

Regression probes for every bypass found in the 31 Dec 2026 audit are
embedded as --self-test (CI runs both modes):
`python3 scripts/check-i18n.py --self-test`
"""
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
UI_CALL = re.compile(
    r"(toast\(|show_error_box\(|action_dialog|ui\.label\(|ui\.heading\(|"
    r"ui\.small\(|ui\.weak\(|ui\.monospace\(|ui\.code\(|ui\.link\(|"
    r"Label::new\(|colored_label\(|RichText::new\(|hub_button|"
    r"ui\.button\(|small_button\(|Button::new\(|ui\.checkbox\(|radio_value\(|"
    r"selectable_label\(|selectable_value\(|on_hover_text\(|hint_text\(|"
    r"Window::new\(|ComboBox::|set_status\(|secondary_button\(|"
    r"hub_icon_button\(|labelled_by|menu_button\(|"
    r"painter\.text\(|painter\.layout\(|painter\.layout_no_wrap\(|"
    r"(?:\b\w+\.)?\w*status\w*\s*=(?!=)|\*\s*status\s*=(?!=))"
)
ERROR_CALL = re.compile(r"(format!\(|Err\(|ok_or|map_err|open_error\()")
INDONESIAN = re.compile(
    r'"[^"]*\b(gagal|tidak|berhasil|tersimpan|rekaman|pengaturan|dibuang|'
    r'dibatalkan|tersalin|mikrofon|jendela|berkas|kosong|simpan|salin|'
    r'buka|pemutar|luar|pilih|tekan|perangkat|sinyal|dapat dibuka|tersedia|'
    r'suara sistem|gambar tidak|klik gambar|warna lain|hapus objek|'
    r'kualitas|bentrok|ditemukan|dibaca|ditulis|perlu|untuk|sedang|'
    r'klik|geser|seret|tunggu|memuat|siap|kembali|utama|tutup|mulai|'
    r'berhenti|lanjut|folder hasil|menu utama)\b[^"]*"',
    re.IGNORECASE,
)
ENGLISH_UI = re.compile(
    r'"[^"]*\b(click|drag|save|delete|settings|recording|microphone|'
    r'window|file not|failed to|could not|please|select a|choose|'
    r'loading|export failed|saved successfully|external player|'
    r'main menu|back to|open the|close the|'
    r'not found|invalid|unable to|error opening|ready)\b[^"]*"',
    re.IGNORECASE,
)
# Calls whose literal arguments are already bilingual or not displayed.
WRAPPED_CALL = re.compile(
    r"\b(?:tr|tr_format|pick|ui_text|t|label_lang|display_lang|"
    r"logging::log|log_warning_once)\s*\("
)
# Literals that are the same in both languages / product names.
# "Menu Utama"/"Main Menu" are NOT allowed here: they differ per
# language and must go through tr() like every other label.
ALLOW = re.compile(r'"(Luke Capture|OK|FPS|PNG|JPEG|WebP|GIF|MP4|Blur|Pixelate|Crop|Padding|Fit|Zoom|Split|Undo|Redo|Inspector|Volume|Audio|Stroke|Radius|Export Video|Export GIF)"')
STRING_LITERAL = re.compile(r'"(?:\\.|[^"\\])*"', re.DOTALL)
# Calls whose literal argument is an id/name/key, never display text.
# Only the call span itself is removed; a .show(...) closure after a
# Panel::bottom("id") is still inspected.
NON_UI_CALL = re.compile(
    r"\b(?:env|option_env)!\s*\(|"
    r"\bId::(?:new|unique)\s*\(|"
    r"\bfrom_id_salt\s*\(|"
    r"\bid_salt\s*\(|"
    r"\bPanel::(?:bottom|top|left|right)\s*\(|"
    r"\bArea::new\s*\(|"
    r"\bload_texture\s*\("
)
# Literal arguments that are keys/patterns being matched, not shown:
# table.get_mut("recording"), error.contains("ACCESS_LOST"),
# name.starts_with("pin-"), mode == "window", "window" => ...
NON_UI_LITERAL_ARG = re.compile(
    r"\.(?:get|get_mut|contains_key|contains|starts_with|ends_with|"
    r"strip_prefix|strip_suffix)\(\s*\"(?:\\.|[^\"\\])*\"\s*\)|"
    r"(?:==|!=)\s*\"(?:\\.|[^\"\\])*\"|"
    r"\"(?:\\.|[^\"\\])*\"\s*(?:==|!=|=>)"
)
CLI_FLAG = re.compile(r'"--[a-z][a-z0-9-]*(?:=[^"\s]*)?"')
ENV_NAME = re.compile(r'"[A-Z][A-Z0-9_]{2,}"')
IDENTIFIER_VALUE = re.compile(r'"[a-z][a-z0-9_-]*"')
FILE_NAME = re.compile(
    r'"[^\s"]*\.(?:mp4|png|jpg|jpeg|webp|gif|toml|log|exe|zip|mp3|wav)"',
    re.IGNORECASE,
)
# File-dialog filter labels: format names plus the glob, e.g.
# "Video MP4 (*.mp4)", "Gambar PNG (*.png)", "All Files (*.*)".
FILTER_LABEL = re.compile(
    r'"(?:(?:video|gambar|image|audio|berkas|file|files|semua|all|'
    r'png|jpeg|jpg|webp|gif|mp4|mp3|wav)\s+)*'
    r'\(\*\.[a-z0-9*]+(?:;\*\.[a-z0-9]+)*\)"',
    re.IGNORECASE,
)


def _raw_string_end(text, index):
    """If a raw string starts at index, return its end index, else None."""
    match = re.match(r'(?:b?r)(#+)"', text[index:])
    if not match:
        return None
    hashes = match.group(1)
    start = index + match.end()
    end = text.find('"' + hashes, start)
    if end == -1:
        return len(text)
    return end + 1 + len(hashes)


def _char_literal_end(text, index):
    """If a char literal starts at index, return its end index, else None.

    Lifetimes ('a, 'static) must not be mistaken for char literals.
    """
    match = re.match(r"'(?:\\(?:x[0-9a-fA-F]{2}|u\{[0-9a-fA-F]+\}|.)|[^'\\])'", text[index:])
    if not match:
        return None
    return index + match.end()


def strip_comments(text):
    """Remove // and /* */ comments, preserving strings and newlines."""
    out = []
    index = 0
    while index < len(text):
        ch = text[index]
        raw_end = _raw_string_end(text, index) if ch in "br" else None
        if raw_end is not None:
            out.append(text[index:raw_end])
            index = raw_end
        elif ch == '"':
            end = index + 1
            while end < len(text):
                if text[end] == "\\":
                    end += 2
                    continue
                if text[end] == '"':
                    end += 1
                    break
                end += 1
            out.append(text[index:end])
            index = end
        elif ch == "'":
            char_end = _char_literal_end(text, index)
            if char_end is not None:
                out.append(text[index:char_end])
                index = char_end
            else:
                out.append(ch)
                index += 1
        elif text.startswith("//", index):
            end = text.find("\n", index)
            if end == -1:
                break
            index = end
        elif text.startswith("/*", index):
            depth = 1
            index += 2
            while index < len(text) and depth:
                if text.startswith("/*", index):
                    depth += 1
                    index += 2
                elif text.startswith("*/", index):
                    depth -= 1
                    index += 2
                else:
                    if text[index] == "\n":
                        out.append("\n")
                    index += 1
        else:
            out.append(ch)
            index += 1
    return "".join(out)


def code_only(text):
    """Blank out strings, char literals and comments, keeping newlines.

    Used for brace counting so a '{' or '}' inside a string or comment
    cannot corrupt test-module tracking.
    """
    text = strip_comments(text)
    out = []
    index = 0
    while index < len(text):
        ch = text[index]
        raw_end = _raw_string_end(text, index) if ch in "br" else None
        if raw_end is not None:
            out.append("".join("\n" if c == "\n" else " " for c in text[index:raw_end]))
            index = raw_end
        elif ch == '"':
            end = index + 1
            while end < len(text):
                if text[end] == "\\":
                    end += 2
                    continue
                if text[end] == '"':
                    end += 1
                    break
                end += 1
            out.append("".join("\n" if c == "\n" else " " for c in text[index:end]))
            index = end
        elif ch == "'":
            char_end = _char_literal_end(text, index)
            if char_end is not None:
                out.append(" " * (char_end - index))
                index = char_end
            else:
                out.append(ch)
                index += 1
        else:
            out.append(ch)
            index += 1
    return "".join(out)


def statements(lines):
    """Yield (start_line_index, text) per statement.

    A statement ends at ';' (or a closing '}' of its block) outside
    strings/comments and outside (), [] nesting. Several statements
    on one line are yielded separately.
    """
    text = "\n".join(lines)
    buf = []
    start_line = 0
    line = 0
    paren = 0
    bracket = 0
    index = 0
    while index < len(text):
        ch = text[index]
        if ch == "\n":
            line += 1
            buf.append(ch)
            index += 1
            continue
        if not "".join(buf).strip():
            start_line = line
        raw_end = _raw_string_end(text, index) if ch in "br" else None
        if raw_end is not None:
            segment = text[index:raw_end]
            buf.append(segment)
            line += segment.count("\n")
            index = raw_end
            continue
        if ch == '"':
            end = index + 1
            while end < len(text):
                if text[end] == "\\":
                    end += 2
                    continue
                if text[end] == '"':
                    end += 1
                    break
                end += 1
            segment = text[index:end]
            buf.append(segment)
            line += segment.count("\n")
            index = end
            continue
        if ch == "'":
            char_end = _char_literal_end(text, index)
            if char_end is not None:
                buf.append(text[index:char_end])
                index = char_end
                continue
        if text.startswith("//", index):
            end = text.find("\n", index)
            if end == -1:
                break
            index = end
            continue
        if text.startswith("/*", index):
            depth = 1
            index += 2
            while index < len(text) and depth:
                if text.startswith("/*", index):
                    depth += 1
                    index += 2
                elif text.startswith("*/", index):
                    depth -= 1
                    index += 2
                else:
                    if text[index] == "\n":
                        line += 1
                        buf.append("\n")
                    index += 1
            continue
        if ch == "(":
            paren += 1
        elif ch == ")":
            paren = max(0, paren - 1)
        elif ch == "[":
            bracket += 1
        elif ch == "]":
            bracket = max(0, bracket - 1)
        buf.append(ch)
        index += 1
        if paren == 0 and bracket == 0 and ch in ";}":
            statement = "".join(buf)
            if statement.strip(" \t\r\n;}"):
                yield start_line, statement
            buf = []
    statement = "".join(buf)
    if statement.strip():
        yield start_line, statement


def _balanced_end(text, open_index):
    """Index just past the ')' matching text[open_index] == '('."""
    depth = 0
    index = open_index
    while index < len(text):
        ch = text[index]
        raw_end = _raw_string_end(text, index) if ch in "br" else None
        if raw_end is not None:
            index = raw_end
            continue
        if ch == '"':
            end = index + 1
            while end < len(text):
                if text[end] == "\\":
                    end += 2
                    continue
                if text[end] == '"':
                    end += 1
                    break
                end += 1
            index = end
            continue
        if ch == "'":
            char_end = _char_literal_end(text, index)
            if char_end is not None:
                index = char_end
                continue
        if ch == "(":
            depth += 1
        elif ch == ")":
            depth -= 1
            if depth == 0:
                return index + 1
        index += 1
    return len(text)


def _strip_calls(statement, pattern):
    """Remove balanced call spans matching pattern, keeping the rest."""
    out = []
    index = 0
    while index < len(statement):
        match = pattern.search(statement, index)
        if not match:
            out.append(statement[index:])
            break
        out.append(statement[index:match.start()])
        open_index = statement.index("(", match.start())
        index = _balanced_end(statement, open_index)
        out.append("()")
    return "".join(out)


def strip_wrapped_calls(statement):
    """Remove tr()/pick()/log call spans, keeping everything else."""
    return _strip_calls(statement, WRAPPED_CALL)


def joined_concat_literals(statement):
    """Synthetic literals from concat!("Set", "tings") -> '"Settings"'."""
    joined = []
    for match in re.finditer(r"concat!\s*\(", statement):
        open_index = statement.index("(", match.start())
        end = _balanced_end(statement, open_index)
        parts = STRING_LITERAL.findall(statement[open_index:end])
        if len(parts) > 1:
            inner = "".join(part[1:-1] for part in parts)
            joined.append('"' + inner + '"')
    return joined


def _is_phrase(literal):
    """Two or more alphabetic words: display text in some language."""
    inner = literal[1:-1]
    inner = re.sub(r"\{[^}]*\}", " ", inner)
    words = re.findall(r"[A-Za-zÀ-ÿ]{2,}", inner)
    return len(words) >= 2


def _direct_ui_literals(statement):
    """Literal texts passed directly to a UI call / status assignment.

    ui.label("settings") and status = "ready" are display text even
    though they are single lowercase words; a mode value such as
    ("window", ui_text(...)) or Some("save") is not.
    """
    direct = set()
    for match in UI_CALL.finditer(statement):
        rest = statement[match.end():].lstrip()
        literal = STRING_LITERAL.match(rest)
        if literal:
            direct.add(literal.group(0))
    return direct


# Words spelled the same in Indonesian and English UI text. A
# format template whose every word is in this set ("Trim {}-{} .
# Volume {:.0}%", "WebP . Lossless . {estimate}") reads the same in
# both languages; one word outside the set makes it display text.
SAME_WORDS = {
    "luke", "capture", "ok", "fps", "png", "jpeg", "webp", "gif",
    "mp4", "blur", "pixelate", "crop", "padding", "fit", "zoom",
    "split", "undo", "redo", "inspector", "volume", "audio",
    "stroke", "radius", "export", "video", "trim", "lossless",
    # "Control Hub" is the feature name in both languages.
    "control", "hub",
}


def _is_non_display(literal, direct):
    """Literals that are never shown to the user, in any statement."""
    if ALLOW.fullmatch(literal):
        return True
    words = re.findall(
        r"[A-Za-z]{2,}", re.sub(r"\{[^}]*\}", " ", literal[1:-1])
    )
    if words and all(word.lower() in SAME_WORDS for word in words):
        return True
    # CLI flags: "--video-editor", "--settings".
    if CLI_FLAG.fullmatch(literal):
        return True
    # env! names and other SCREAMING_SNAKE identifiers.
    if ENV_NAME.fullmatch(literal):
        return True
    # File-name patterns without spaces: "recording-{stamp}.mp4".
    if FILE_NAME.fullmatch(literal):
        return True
    # File-dialog filter labels: "Video MP4 (*.mp4)".
    if FILTER_LABEL.fullmatch(literal):
        return True
    # Registry / named-object paths without spaces:
    # "Software\\Microsoft\\Windows\\...\\Run", and absolute
    # Windows paths, spaces included:
    # "C:\\Program Files\\VideoLAN\\VLC\\vlc.exe".
    if " " not in literal and "\\\\" in literal:
        return True
    if re.match(r'"[A-Za-z]:\\\\', literal):
        return True
    # Single lowercase identifier values (config key "recording",
    # mode "window", action "save") are not display text, unless
    # passed directly to a UI call. In error statements there is no
    # direct UI argument, so this also covers the old exemption.
    if IDENTIFIER_VALUE.fullmatch(literal) and literal not in direct:
        return True
    return False


def check_statement(statement):
    """First leaked literal in one statement, or None."""
    statement = strip_comments(statement)
    if not statement.strip():
        return None
    is_ui = bool(UI_CALL.search(statement))
    if not (is_ui or ERROR_CALL.search(statement)):
        return None
    direct = _direct_ui_literals(statement)
    # Id/name/key call spans and matched-pattern literals first,
    # then the bilingual/log wrappers; whatever literal remains is
    # inspected on its own, so a non-display literal never exempts
    # display text beside it.
    statement = _strip_calls(statement, NON_UI_CALL)
    statement = NON_UI_LITERAL_ARG.sub("()", statement)
    remainder = strip_wrapped_calls(statement)
    literals = STRING_LITERAL.findall(remainder)
    literals += joined_concat_literals(remainder)
    for literal in literals:
        if _is_non_display(literal, direct):
            continue
        if INDONESIAN.search(literal) or ENGLISH_UI.search(literal):
            return literal
        # Any unwrapped multi-word phrase in a UI statement is
        # display text, even when no keyword list knows its words.
        if is_ui and _is_phrase(literal):
            return literal
    return None


def _module_line_indexes(lines, marker):
    """Line indexes inside `marker` modules/functions (brace tracked
    on code only, so braces in strings/comments cannot skew it)."""
    code_lines = code_only("\n".join(lines)).split("\n")
    marked = set()
    in_module = False
    brace_depth = 0
    start_depth = 0
    pending = False
    for index, line in enumerate(code_lines):
        if marker == "test" and "#[cfg(test)]" in lines[index]:
            pending = True
        if marker == "test" and pending and re.search(r"\bmod\s+\w+\s*\{", line):
            in_module = True
            pending = False
            start_depth = brace_depth
        if marker == "lang" and "fn display_lang" in line and "{" in line:
            in_module = True
            start_depth = brace_depth
        if in_module:
            marked.add(index)
        brace_depth += line.count("{") - line.count("}")
        if in_module and brace_depth <= start_depth and "}" in line:
            in_module = False
    return marked


def scan_tree():
    failures = []
    for path in sorted((ROOT / "src").rglob("*.rs")):
        rel = path.relative_to(ROOT).as_posix()
        lines = path.read_text(encoding="utf-8").splitlines()
        test_lines = _module_line_indexes(lines, "test")
        # display_lang bodies hold both languages explicitly; that
        # function is the wrapper itself, not a leak.
        lang_lines = _module_line_indexes(lines, "lang")
        for start, statement in statements(lines):
            if start in test_lines or start in lang_lines:
                continue
            literal = check_statement(statement)
            if literal is not None:
                stripped = statement.strip()
                first = stripped.splitlines()[0] if stripped else ""
                failures.append(f"{rel}:{start + 1}: {first}  [{literal}]")
    return failures


def _flagged(source):
    return any(
        check_statement(statement) is not None
        for _, statement in statements(source.splitlines())
    )


def self_test():
    """Audit probes: every known bypass must be caught."""
    must_flag = [
        'ui.small("Ready.");',
        'ui.heading("Settings");',
        'ui.label("Click to save");',
        'return Err("failed to open the file".to_string());',
        'let x = value.ok_or("could not read recording")?;',
        'return Err("rekaman gagal disimpan".to_string());',
        '.map_err(|e| format!("berkas tidak dapat dibuka: {e}"))?;',
        # One wrapped call must not exempt a leaked literal beside it.
        'ui.label(format!("failed to save: {}", tr("gagal", "failed")));',
        'self.status = format!("Click to save {}", tr("Simpan", "Save"));',
        # Two statements on one line are checked separately.
        'ui.label(tr("Simpan", "Save")); ui.label("Click to save");',
        # concat! fragments are joined before inspection.
        'ui.label(concat!("Set", "tings"));',
        'ui.small_button("Buka di Pemutar Luar");',
        # Canvas text is UI text.
        'painter.text(pos, align, "Click to save", font, color);',
        'painter.layout_no_wrap("Buka di Pemutar Luar".to_string(), font, color);',
        # Status fields other than self.status.
        'editor.status = "Click to save".to_string();',
        'state.update_status = "Buka di Pemutar Luar".to_string();',
        # A log call must not exempt UI text in the same statement.
        'ui.label({ logging::log("mulai"); "Click to save" });',
        # Menu Utama / Main Menu differ per language: no ALLOW entry.
        'ui.label("Menu Utama");',
        'ui.label("Main Menu");',
        # Unknown-language phrase in a UI statement.
        'ui.label("Ouvrir le lecteur externe");',
        # A non-display literal never exempts display text beside it.
        'ui.label("Click to save"); let p = dir.join("recording-{s}.mp4");',
        'egui::Panel::bottom("editor-bottom").show(ui, |ui| ui.label("Click to save"));',
        'ui.label(format!("{} Click to save", env!("CARGO_PKG_VERSION")));',
        'spawn_mode("--video-editor"); ui.label("Click to save");',
        'ui.label("Video MP4 (*.mp4) click to save");',
        'ui.label("Trim {} click to save");',
        # A lowercase word passed directly to a UI call is a label.
        'ui.label("settings");',
        'ui.small("ready");',
        'self.status = "ready".to_string();',
    ]
    must_pass = [
        'ui.small(tr("Siap.", "Ready."));',
        'return Err(tr("gagal membuka berkas", "failed to open the file").to_string());',
        'crate::logging::log("rekaman gagal disimpan");',
        'logging::log(format!("gagal menyimpan {path}"));',
        'ui.label("Luke Capture");',
        'ui.label(tr("Menu Utama", "Main Menu"));',
        'ui.label(format!("{}: {}", tr("Tersimpan", "Saved"), path.display()));',
        'painter.text(pos, align, tr("Memuat...", "Loading..."), font, color);',
        'editor.status = tr("Siap.", "Ready.").to_string();',
        'let x = format!("{width}x{height}");',
        'let p = dir.join(format!("recording-{stamp}.mp4"));',
        # ';' and '}' inside strings split nothing.
        'ui.label(tr("a; b } c", "d; e } f")); ui.label(tr("Simpan", "Save"));',
        'let s = "}"; ui.label(tr("Simpan", "Save"));',
        # Non-display literals: file names, egui ids, registry
        # paths, CLI flags, env! names, TOML keys, filter labels,
        # identifier values, same-in-both-languages templates.
        'let p = dir.join(format!("recording-{stamp}.partial.mp4"));',
        'egui::Panel::bottom("record-sticky-footer").show(ui, |ui| ui.label(tr("Simpan", "Save")));',
        'egui::Area::new(egui::Id::new("editor-toast")).show(ctx, |ui| ui.label(tr("Simpan", "Save")));',
        'let t = ctx.load_texture("luke-capture-review-frame", image, opts); ui.label(tr("Simpan", "Save"));',
        'let status = RegOpenKeyExW(key, w!("Software\\\\Microsoft\\\\Windows\\\\CurrentVersion\\\\Run"), None);',
        'ui.horizontal(|ui| { spawn_mode("--video-editor"); ui.label(tr("Simpan", "Save")); });',
        'ui.label(format!("{} {}", ui_text(&lang, "version"), env!("CARGO_PKG_VERSION")));',
        'if let Some(recording) = table.get_mut("recording") { log_warning_once(&format!("config: {recording}")); }',
        'match save_as_dialog(tr("Simpan Sebagai", "Save As"), &dir, &name, "Video MP4 (*.mp4)", "*.mp4", "mp4") { _ => {} }',
        'ui.columns(2, |columns| { for (value, label) in [("window", ui_text(&lang, "window"))] { ui.radio_value(&mut mode, value.to_string(), label); } });',
        'if error.contains("ACCESS_LOST") { self.status = tr("Berhenti", "Stopped").to_string(); }',
        'ui.label(format!("WebP \\u2022 Lossless \\u2022 {estimate}"));',
        'ui.label(format!("Trim {}-{} \\u00b7 Volume {:.0}%", start, end, volume));',
    ]
    problems = []
    for source in must_flag:
        if not _flagged(source):
            problems.append(f"probe not caught: {source}")
    for source in must_pass:
        if _flagged(source):
            problems.append(f"probe false positive: {source}")
    # Brace-in-string must not end test-module tracking early, and
    # tracking must resume after the module really ends.
    lines = [
        "#[cfg(test)]",
        "mod tests {",
        '    fn t() { let s = "}"; ui.label("Click to save"); }',
        "}",
        'fn live() { ui.label("Click to save"); }',
    ]
    test_lines = _module_line_indexes(lines, "test")
    if 2 not in test_lines or 4 in test_lines:
        problems.append(f"test-module tracking wrong: {sorted(test_lines)}")
    if problems:
        print("check-i18n self-test FAILED:")
        print("\n".join(problems))
        return 1
    print("check-i18n self-test OK: audit probes caught, no false positives")
    return 0


def main(argv):
    if "--self-test" in argv:
        return self_test()
    failures = scan_tree()
    if failures:
        print("Unwrapped UI/error strings (no tr()/pick()/t()):")
        print("\n".join(failures))
        return 1
    print("i18n check OK: no unwrapped UI/error strings")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
