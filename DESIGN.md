# Luke Capture: Design System (RC11)

One design system for every surface: Control Hub, Settings, capture overlay, image editor, video editor, recording toolbar, toast, and dialogs. Calm and professional, like a built-in Windows utility. No gradients, no neon, no emoji as icons. UI language: Indonesian.

## Typography

- UI font: **Segoe UI** (Windows system font, not bundled).
- Mono font: **Consolas**: recording timer, area dimensions, file paths, checksums, numbers that must align (tabular).
- Minimum size **12 px**; no text below 12 px anywhere.
  - Caption / small label: 12 px
  - Body / controls: 13 to 14 px
  - Section title: 14 px semibold
  - Window/dialog title: 16 to 18 px semibold
- Scale follows PerMonitorV2 DPI (125%/150% does not clip text; minimum window designed for 1366×768).

## Color

Neutral grays, **teal accent only for primary actions** and focus. Red only for record/destructive/error, green only for success. No other decorative colors.

### Light

| Token | Hex | Use |
|---|---|---|
| `bg` | `#F7F8F9` | window background |
| `surface` | `#FFFFFF` | cards, panels, inputs |
| `surface-muted` | `#EEF1F3` | secondary areas, alternating rows |
| `border` | `#D4D9DE` | 1 px divider lines |
| `text` | `#1B1F23` | primary text |
| `text-muted` | `#4B5563` | secondary text, captions |
| `accent` (teal) | `#0F766E` | primary button, focus, links |
| `accent-hover` | `#115E59` | primary button hover/pressed |
| `on-accent` | `#FFFFFF` | text on teal |
| `danger` (red) | `#B42318` | record, delete, error |
| `success` (green) | `#067647` | success, saved |

### Dark

| Token | Hex | Use |
|---|---|---|
| `bg` | `#16191D` | window background |
| `surface` | `#1F242A` | cards, panels, inputs |
| `surface-muted` | `#262D34` | secondary areas |
| `border` | `#343D46` | 1 px divider lines |
| `text` | `#E6E9EC` | primary text |
| `text-muted` | `#A7B0BA` | secondary text, captions |
| `accent` (teal) | `#2DD4BF` | primary button, focus, links |
| `on-accent` | `#06231F` | text on light teal |
| `danger` (red) | `#F97066` | record, delete, error |
| `success` (green) | `#32D583` | success, saved |

Theme is chosen manually in Settings (`theme = "system" | "light" | "dark"`, default `system` follows Windows). A manual choice wins over the system.

## Contrast (WCAG, computed)

All text pairs ≥ 4.5:1. Values computed from the hex codes above:

| Pair | Ratio |
|---|---:|
| Light `text` on `bg` / `surface` | 15.59 / 16.58 |
| Light `text-muted` on `bg` / `surface` | 7.11 / 7.56 |
| White on `accent` / `accent-hover` | 5.47 / 7.58 |
| Light `danger` / `success` on `surface` | 6.57 / 5.69 |
| Dark `text` on `bg` / `surface` | 14.47 / 12.82 |
| Dark `text-muted` on `bg` / `surface` | 8.03 / 7.11 |
| Dark `accent` on `bg`; `on-accent` on `accent` | 9.47; 8.90 |
| Dark `danger` / `success` on `bg` | 6.33 / 9.22 |

Status is never color alone: record/success/error always come with a text label or a differently shaped icon.

## Spacing and shape

- **8 px** grid: gaps between elements are multiples of 8 (8/16/24/32); control padding may use 4 px within the grid (4/12 for insets only).
- Corner radius **6 to 8 px**: controls/inputs/buttons 6 px, cards/dialogs 8 px. No pill/rounded-full except the recording dot indicator.
- 1 px `border`; shadows only for floating windows (recording toolbar, toast, menus) and very subtle.
- Minimum click target 32 px height for buttons; toolbar icons 20 to 24 px inside a ≥ 32×32 px click area.
- Compact Hub: no maximized empty canvas, no clipped text at 1366×768 or 125%/150% DPI.

## Interaction

- Keyboard focus always visible: 2 px `accent` outline, 1 px offset.
- Tooltips include the shortcut when one exists (e.g. "Capture Area (Ctrl+Shift+S)").
- Esc cancels overlay/dialog; Enter confirms the primary action.
- Save As toggle, update check, update channel, and theme are first-class Settings controls: not config.toml only.
- Animation only for state transitions ≤ 150 ms; no decorative animation, and respect the Windows reduced-motion setting.
