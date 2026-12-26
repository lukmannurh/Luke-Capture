#!/usr/bin/env python3
"""RC9 T3: gagal bila string UI Indonesia tampil tanpa tr()/pick().

Cakupan (diperluas dari RC8 3.4 yang hanya 3 berkas):
- Seluruh src/**/*.rs: panggilan UI (label, button, checkbox,
  radio, selectable, tooltip, Window, ComboBox, status, toast,
  dialog, hub_button) dengan literal Indonesia tanpa
  tr()/pick()/ui_text()/t() di sekitarnya.
- src/editor_video/**: tambahan format!()/Err()/ok_or/map_err/
  open_error, karena jalur galat editor video tampil langsung ke
  pengguna (dialog/status) dan dulu lolos dari pemeriksa RC8.

Di luar cakupan, disengaja: log (logging::log), komentar, modul
test, dan error internal backend (capture/encode/audio) yang
tidak pernah tampil mentah — jalur tampilnya membungkus ulang
dengan tr()/pick() + path lengkap (S142a/S145b). Memindai semua
Err di seluruh src menghasilkan ~177 temuan internal yang bukan
string UI; mengaburkan sinyal pemeriksa ini.
"""
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
UI_CALL = re.compile(
    r"(toast\(|show_error_box\(|action_dialog|ui\.label\(|colored_label\(|"
    r"RichText::new\(|hub_button|ui\.button\(|Button::new\(|ui\.checkbox\(|"
    r"radio_value\(|selectable_label\(|selectable_value\(|on_hover_text\(|"
    r"Window::new\(|ComboBox::|set_status\(|self\.status\s*=|status\s*=|"
    r"secondary_button\(|hub_icon_button\(|labelled_by)"
)
ERROR_CALL = re.compile(r"(format!\(|Err\(|ok_or|map_err|open_error\()")
INDONESIAN = re.compile(
    r'"[^"]*\b(gagal|tidak|berhasil|tersimpan|rekaman|pengaturan|dibuang|'
    r'dibatalkan|tersalin|mikrofon|jendela|berkas|kosong|simpan|salin|'
    r'buka folder|pilih|tekan|perangkat|sinyal|dapat dibuka|tersedia|'
    r'suara sistem|gambar tidak|klik gambar|warna lain|hapus objek|'
    r'kualitas|bentrok|ditemukan|dibaca|ditulis|perlu|untuk)\b[^"]*"',
    re.IGNORECASE,
)
WRAPPED = re.compile(r"\b(tr|pick|ui_text|t)\(")

failures = []
for path in sorted((ROOT / "src").rglob("*.rs")):
    rel = path.relative_to(ROOT).as_posix()
    lines = path.read_text(encoding="utf-8").splitlines()
    in_tests = False
    for index, line in enumerate(lines):
        if "#[cfg(test)]" in line:
            in_tests = True
        if in_tests:
            continue
        stripped = line.strip()
        if stripped.startswith("//") or "logging::log" in line:
            continue
        is_ui = bool(UI_CALL.search(line))
        is_error_path = rel.startswith("src/editor_video/") and bool(
            ERROR_CALL.search(line)
        )
        if not (is_ui or is_error_path):
            continue
        if not INDONESIAN.search(line):
            continue
        window = "\n".join(lines[max(0, index - 3) : index + 4])
        if WRAPPED.search(window):
            continue
        failures.append(f"{rel}:{index + 1}: {stripped}")

if failures:
    print("String UI Indonesia tanpa tr()/pick():")
    print("\n".join(failures))
    sys.exit(1)
print("i18n check OK: tidak ada string UI Indonesia tanpa tr()/pick()")
