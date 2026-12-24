# Luke Capture — Design System (RC5)

Satu sistem desain untuk semua permukaan: Control Hub, Settings, overlay
capture, editor gambar, editor video, toolbar rekam, toast, dan dialog.
Tenang dan profesional seperti utilitas Windows bawaan. Tanpa gradien,
tanpa neon, tanpa emoji sebagai ikon. Bahasa UI: Indonesia.

## Tipografi

- Font UI: **Segoe UI** (font sistem Windows, tidak dibundel).
- Font mono: **Consolas** — timer rekaman, dimensi area, path file,
  checksum, angka yang harus sejajar (tabular).
- Ukuran minimum **12 px**; tidak ada teks di bawah 12 px di mana pun.
  - Caption / label kecil: 12 px
  - Body / kontrol: 13–14 px
  - Judul bagian: 14 px semibold
  - Judul jendela/dialog: 16–18 px semibold
- Skala mengikuti DPI PerMonitorV2 (125%/150% tidak memotong teks;
  jendela minimum dirancang untuk 1366×768).

## Warna

Netral abu-abu, aksen **teal hanya untuk aksi utama** dan fokus.
Merah hanya untuk rekam/destruktif/error, hijau hanya untuk sukses.
Tidak ada warna dekoratif lain.

### Light

| Token | Hex | Pakai |
|---|---|---|
| `bg` | `#F7F8F9` | latar jendela |
| `surface` | `#FFFFFF` | kartu, panel, input |
| `surface-muted` | `#EEF1F3` | area sekunder, baris bergantian |
| `border` | `#D4D9DE` | garis pemisah 1 px |
| `text` | `#1B1F23` | teks utama |
| `text-muted` | `#4B5563` | teks sekunder, caption |
| `accent` (teal) | `#0F766E` | tombol utama, fokus, tautan |
| `accent-hover` | `#115E59` | hover/pressed tombol utama |
| `on-accent` | `#FFFFFF` | teks di atas teal |
| `danger` (merah) | `#B42318` | rekam, hapus, error |
| `success` (hijau) | `#067647` | sukses, tersimpan |

### Dark

| Token | Hex | Pakai |
|---|---|---|
| `bg` | `#16191D` | latar jendela |
| `surface` | `#1F242A` | kartu, panel, input |
| `surface-muted` | `#262D34` | area sekunder |
| `border` | `#343D46` | garis pemisah 1 px |
| `text` | `#E6E9EC` | teks utama |
| `text-muted` | `#A7B0BA` | teks sekunder, caption |
| `accent` (teal) | `#2DD4BF` | tombol utama, fokus, tautan |
| `on-accent` | `#06231F` | teks di atas teal terang |
| `danger` (merah) | `#F97066` | rekam, hapus, error |
| `success` (hijau) | `#32D583` | sukses, tersimpan |

Tema dipilih manual di Settings (`theme = "system" | "light" | "dark"`,
default `system` mengikuti Windows). Pilihan manual menang atas sistem.

## Kontras (WCAG, terhitung)

Semua pasangan teks ≥ 4,5:1. Nilai terhitung dari hex di atas:

| Pasangan | Rasio |
|---|---:|
| Light `text` di `bg` / `surface` | 15,59 / 16,58 |
| Light `text-muted` di `bg` / `surface` | 7,11 / 7,56 |
| Putih di `accent` / `accent-hover` | 5,47 / 7,58 |
| `danger` / `success` light di `surface` | 6,57 / 5,69 |
| Dark `text` di `bg` / `surface` | 14,47 / 12,82 |
| Dark `text-muted` di `bg` / `surface` | 8,03 / 7,11 |
| Dark `accent` di `bg`; `on-accent` di `accent` | 9,47; 8,90 |
| Dark `danger` / `success` di `bg` | 6,33 / 9,22 |

Status tidak pernah hanya warna: rekam/sukses/error selalu disertai
label teks atau ikon bentuk berbeda.

## Spacing dan bentuk

- Grid **8 px**: jarak antar-elemen kelipatan 8 (8/16/24/32);
  padding kontrol boleh 4 px di dalam grid (4/12 hanya untuk inset).
- Radius sudut **6–8 px**: kontrol/input/tombol 6 px, kartu/dialog 8 px.
  Tidak ada pill/rounded-full kecuali indikator titik rekam.
- Border 1 px `border`; bayangan hanya untuk jendela melayang
  (toolbar rekam, toast, menu) dan sangat tipis.
- Target klik minimum 32 px tinggi untuk tombol; ikon toolbar 20–24 px
  di dalam area klik ≥ 32×32 px.
- Hub ringkas: tidak ada kanvas kosong dimaksimalkan, tidak ada teks
  terpotong pada 1366×768 maupun DPI 125%/150%.

## Interaksi

- Fokus keyboard selalu terlihat: outline 2 px `accent`, offset 1 px.
- Tooltip memuat shortcut bila ada (mis. "Ambil Area (Ctrl+Shift+S)").
- Esc membatalkan overlay/dialog; Enter mengonfirmasi aksi utama.
- Toggle Save As, cek update, kanal update, dan tema adalah kontrol
  Settings kelas satu — bukan hanya config.toml.
- Animasi hanya transisi keadaan ≤ 150 ms; tidak ada animasi dekoratif,
  dan hormati pengaturan reduced-motion Windows.
