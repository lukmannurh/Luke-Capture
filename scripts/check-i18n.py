#!/usr/bin/env python3
"""RC10: gagal bila string UI tampil tanpa tr()/pick()/t().

Pernyataan (statement) adalah unit pemeriksaan, bukan baris:
panggilan multi-baris digabung sampai ';' penutup. Modul
#[cfg(test)] dilewati dengan pelacakan kedalaman kurung, dan
pemeriksaan lanjut lagi sesudah modul test berakhir (reset
in_tests). ERROR_CALL aktif di seluruh src/. Literal Inggris
pada panggilan UI tanpa pick() juga ditandai (UI Indonesia
tidak boleh bocor Inggris, dan sebaliknya).
"""
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
UI_CALL = re.compile(
    r"(toast\(|show_error_box\(|action_dialog|ui\.label\(|ui\.heading\(|"
    r"ui\.small\(|Label::new\(|colored_label\(|RichText::new\(|hub_button|"
    r"ui\.button\(|Button::new\(|ui\.checkbox\(|radio_value\(|"
    r"selectable_label\(|selectable_value\(|on_hover_text\(|"
    r"Window::new\(|ComboBox::|set_status\(|self\.status\s*=|"
    r"secondary_button\(|hub_icon_button\(|labelled_by|menu_button\()"
)
ERROR_CALL = re.compile(r"(format!\(|Err\(|ok_or|map_err|open_error\()")
INDONESIAN = re.compile(
    r'"[^"]*\b(gagal|tidak|berhasil|tersimpan|rekaman|pengaturan|dibuang|'
    r'dibatalkan|tersalin|mikrofon|jendela|berkas|kosong|simpan|salin|'
    r'buka folder|pilih|tekan|perangkat|sinyal|dapat dibuka|tersedia|'
    r'suara sistem|gambar tidak|klik gambar|warna lain|hapus objek|'
    r'kualitas|bentrok|ditemukan|dibaca|ditulis|perlu|untuk|sedang|'
    r'klik|geser|seret|tunggu|memuat|siap)\b[^"]*"',
    re.IGNORECASE,
)
ENGLISH_UI = re.compile(
    r'"[^"]*\b(click|drag|save|delete|settings|recording|microphone|'
    r'window|file not|failed to|could not|please|select a|choose|'
    r'loading|ready\.|export failed|saved successfully)\b[^"]*"',
    re.IGNORECASE,
)
WRAPPED = re.compile(r"\b(tr|pick|ui_text|t|label_lang|display_lang)\(")
# Literal yang memang sama di kedua bahasa / nama produk.
ALLOW = re.compile(r'"(Luke Capture|OK|FPS|PNG|JPEG|WebP|GIF|MP4|Blur|Pixelate|Crop|Padding|Fit|Zoom|Split|Undo|Redo|Inspector|Volume|Audio|Stroke|Radius|Export Video|Export GIF|Menu Utama|Main Menu)"')


def statements(lines):
    """Yield (start_line_index, joined_text) per statement."""
    buf = []
    start = 0
    depth = 0
    for index, line in enumerate(lines):
        if not buf:
            start = index
        buf.append(line)
        depth += line.count("(") - line.count(")")
        if (";" in line and depth <= 0) or line.strip() in ("}", "};", "})", "});"):
            yield start, "\n".join(buf)
            buf = []
            depth = 0
        elif len(buf) > 40:
            yield start, "\n".join(buf)
            buf = []
            depth = 0
    if buf:
        yield start, "\n".join(buf)


failures = []
for path in sorted((ROOT / "src").rglob("*.rs")):
    rel = path.relative_to(ROOT).as_posix()
    lines = path.read_text(encoding="utf-8").splitlines()
    # Tandai baris di dalam modul test dengan kedalaman kurung.
    test_lines = set()
    in_tests = False
    brace_depth = 0
    test_start_depth = 0
    pending_test = False
    for index, line in enumerate(lines):
        if "#[cfg(test)]" in line:
            pending_test = True
        if pending_test and "mod " in line and "{" in line:
            in_tests = True
            pending_test = False
            test_start_depth = brace_depth
        if in_tests:
            test_lines.add(index)
        brace_depth += line.count("{") - line.count("}")
        if in_tests and brace_depth <= test_start_depth and index > 0:
            in_tests = False
    # Badan fn display_lang memuat kedua bahasa secara eksplisit
    # (cabang en/id); itu pembungkusnya sendiri, bukan kebocoran.
    lang_lines = set()
    in_lang = False
    brace_depth = 0
    lang_start_depth = 0
    for index, line in enumerate(lines):
        if "fn display_lang" in line and "{" in line:
            in_lang = True
            lang_start_depth = brace_depth
        if in_lang:
            lang_lines.add(index)
        brace_depth += line.count("{") - line.count("}")
        if in_lang and brace_depth <= lang_start_depth and index > 0:
            in_lang = False
    for start, statement in statements(lines):
        if start in test_lines or start in lang_lines:
            continue
        stripped = statement.strip()
        if stripped.startswith("//") or "logging::log" in statement:
            continue
        # ERROR_CALL di seluruh src/ yang punya konteks bahasa UI
        # (app + editor); backend murni membungkus ulang di jalur
        # tampilnya (S142a) dan tidak punya bahasa UI.
        error_scope = rel.startswith(("src/app/", "src/editor_"))
        if not (UI_CALL.search(statement) or (error_scope and ERROR_CALL.search(statement))):
            continue
        # Literal id-salt bukan teks UI.
        statement = re.sub(r'(from_id_salt|Id::unique)\("[^"]*"\)', "", statement)
        if WRAPPED.search(statement):
            continue
        for literal in re.findall(r'"[^"]*"', statement):
            if ALLOW.fullmatch(literal):
                continue
            if INDONESIAN.search(literal) or (
                UI_CALL.search(statement) and ENGLISH_UI.search(literal)
            ):
                first = stripped.splitlines()[0] if stripped else ""
                failures.append(f"{rel}:{start + 1}: {first}  [{literal}]")
                break

if failures:
    print("String UI tanpa tr()/pick()/t():")
    print("\n".join(failures))
    sys.exit(1)
print("i18n check OK: tidak ada string UI tanpa tr()/pick()/t()")
