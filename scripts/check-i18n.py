#!/usr/bin/env python3
"""RC8 3.4: gagal bila string UI Indonesia tampil tanpa tr()/pick().

Heuristik terarah: baris yang memanggil toast/show_error_box/
ui.label/colored_label/RichText::new/hub_button dengan literal
Indonesia, tanpa tr(/pick(/ui_text( di baris yang sama atau dua
baris sebelumnya. Log, komentar, dan string error internal
(return Err) tidak diperiksa di sini.
"""
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
FILES = [
    "src/app/windows.rs",
    "src/app/record.rs",
    "src/editor_image/windows_ui.rs",
]
UI_CALL = re.compile(
    r"(toast\(|show_error_box\(|ui\.label\(|colored_label\(|RichText::new\(|hub_button)"
)
INDONESIAN = re.compile(
    r'"[^"]*\b(gagal|tidak|berhasil|tersimpan|rekaman|pengaturan|dibuang|'
    r'dibatalkan|tersalin|mikrofon|jendela|berkas|kosong|simpan|salin|'
    r'buka folder|pilih|tekan|perangkat|sinyal)\b[^"]*"',
    re.IGNORECASE,
)
WRAPPED = re.compile(r"\b(tr|pick|ui_text|t)\(")

failures = []
for rel in FILES:
    lines = (ROOT / rel).read_text(encoding="utf-8").splitlines()
    for index, line in enumerate(lines):
        stripped = line.strip()
        if stripped.startswith("//") or "logging::log" in line:
            continue
        if not UI_CALL.search(line) or not INDONESIAN.search(line):
            continue
        window = "\n".join(lines[max(0, index - 2) : index + 1])
        if WRAPPED.search(window):
            continue
        failures.append(f"{rel}:{index + 1}: {stripped}")

if failures:
    print("String UI Indonesia tanpa tr()/pick():")
    print("\n".join(failures))
    sys.exit(1)
print("i18n check OK: tidak ada string UI Indonesia tanpa tr()/pick()")
