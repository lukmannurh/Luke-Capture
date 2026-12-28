#!/usr/bin/env python3
"""Gagal bila string UI/error tampil tanpa tr()/pick()/t().

Pernyataan (statement) adalah unit pemeriksaan, bukan baris:
panggilan multi-baris digabung sampai ';' penutup. Modul
#[cfg(test)] dilewati dengan pelacakan kedalaman kurung, dan
pemeriksaan lanjut lagi sesudah modul test berakhir (reset
in_tests).

RC11 S139/S155: ERROR_CALL aktif di SELURUH src/ (pembatasan
error_scope ke src/app/ + src/editor_* dihapus — backend pun
menghasilkan pesan yang tampil ke pengguna, mis. galat encode
dan gambar). Literal Inggris pada Err(...)/format!(...)/
map_err/ok_or juga ditandai, sama seperti literal Indonesia
tanpa pembungkus. ui.small/ui.heading termasuk UI_CALL.

Probe regresi P4 tertanam sebagai --self-test (tidak mengubah
pemanggilan CI biasa): `python3 scripts/check-i18n.py --self-test`
memastikan contoh yang dulu lolos kini tertangkap.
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
    r'loading|export failed|saved successfully|'
    r'not found|invalid|unable to|error opening|ready)\b[^"]*"',
    re.IGNORECASE,
)
WRAPPED = re.compile(r"\b(tr|tr_format|pick|ui_text|t|label_lang|display_lang)\(")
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


def check_statement(statement):
    """Literal pertama yang bocor dalam statement, atau None.

    Berlaku untuk seluruh src/ (S139): panggilan UI maupun
    panggilan error (Err/format!/map_err/ok_or) wajib
    dibungkus tr()/pick()/t() bila literalnya berbahasa
    Indonesia ATAU Inggris (S155).
    """
    stripped = statement.strip()
    # Log saja (termasuk log_warning_once) bukan teks tampil.
    if stripped.startswith("//") or "logging::log" in statement or "log_warning_once" in statement:
        return None
    if not (UI_CALL.search(statement) or ERROR_CALL.search(statement)):
        return None
    # Literal id-salt bukan teks UI.
    statement = re.sub(r'(from_id_salt|Id::unique)\("[^"]*"\)', "", statement)
    if WRAPPED.search(statement):
        return None
    for literal in re.findall(r'"[^"]*"', statement):
        if ALLOW.fullmatch(literal):
            continue
        # Token identifier/flag tunggal di statement error
        # (kunci config "recording", flag "--settings") bukan
        # teks tampil; label UI satu kata tetap ditandai.
        if not UI_CALL.search(statement) and re.fullmatch(
            r'"(--)?[a-z][a-z0-9_-]*"', literal
        ):
            continue
        # Pola nama berkas tanpa spasi ("recording-{stamp}.mp4")
        # bukan teks tampil.
        if " " not in literal and re.search(
            r'\.(mp4|png|jpg|jpeg|webp|gif|toml|log|exe|zip)"', literal
        ):
            continue
        if INDONESIAN.search(literal) or ENGLISH_UI.search(literal):
            return literal
    return None


def scan_tree():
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
            literal = check_statement(statement)
            if literal is not None:
                stripped = statement.strip()
                first = stripped.splitlines()[0] if stripped else ""
                failures.append(f"{rel}:{start + 1}: {first}  [{literal}]")
    return failures


def self_test():
    """Probe P4 (S139/S155): contoh yang dulu lolos wajib tertangkap."""
    must_flag = [
        # ui.small / ui.heading literal Inggris (dulu lolos).
        'ui.small("Ready.");',
        'ui.heading("Settings");',
        'ui.label("Click to save");',
        # Literal Inggris di Err(...) backend (dulu lolos).
        'return Err("failed to open the file".to_string());',
        'let x = value.ok_or("could not read recording")?;',
        # Literal Indonesia di Err backend di luar app/editor
        # (dulu lolos karena error_scope terbatas).
        'return Err("rekaman gagal disimpan".to_string());',
        '.map_err(|e| format!("berkas tidak dapat dibuka: {e}"))?;',
    ]
    must_pass = [
        'ui.small(tr("Siap.", "Ready."));',
        'return Err(tr("gagal membuka berkas", "failed to open the file").to_string());',
        'crate::logging::log("rekaman gagal disimpan");',
        'ui.label("Luke Capture");',
        'let x = format!("{width}x{height}");',
        'let p = dir.join(format!("recording-{stamp}.mp4"));',
    ]
    problems = []
    for statement in must_flag:
        if check_statement(statement) is None:
            problems.append(f"probe P4 tidak tertangkap: {statement}")
    for statement in must_pass:
        literal = check_statement(statement)
        if literal is not None:
            problems.append(f"probe P4 false positive: {statement} [{literal}]")
    if problems:
        print("check-i18n self-test GAGAL:")
        print("\n".join(problems))
        return 1
    print("check-i18n self-test OK: probe P4 tertangkap, tanpa false positive")
    return 0


def main(argv):
    if "--self-test" in argv:
        return self_test()
    failures = scan_tree()
    if failures:
        print("String UI/error tanpa tr()/pick()/t():")
        print("\n".join(failures))
        return 1
    print("i18n check OK: tidak ada string UI/error tanpa tr()/pick()/t()")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
