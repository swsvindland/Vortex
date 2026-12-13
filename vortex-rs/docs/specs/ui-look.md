# Vortex UI look spec (target: Rust/GPUI rewrite)

This spec describes how current Vortex looks, so a GPUI app can match it without anyone re-reading the React/CSS. It was built from a read-only snapshot of the Vortex source (GitHub `Vortex-master`). Every claim cites `file:line` in that snapshot.

## 0. Conventions

### 0.1 Path abbreviations (all relative to the repo root)

| Abbrev | Path |
|---|---|
| `R/` | `src/renderer/src/` |
| `SS/` | `src/stylesheets/` |
| `COL` | `src/stylesheets/ui/theme/colours.css` |
| `TYP` | `src/stylesheets/ui/theme/typography.css` |
| `GEN` | `src/stylesheets/ui/theme/generic.css` |
| `EL/` | `src/stylesheets/ui/elements/` |
| `FORM/` | `src/stylesheets/ui/form/` |
| `UIC/` | `src/renderer/src/ui/components/` |
| `CTL/` | `src/renderer/src/controls/` (legacy React-Bootstrap controls) |
| `SP/` | `src/renderer/src/views/components/Spine/` |
| `HD/` | `src/renderer/src/views/components/Header/` |
| `PG/` | `src/renderer/src/views/components/Page/` |
| `MENU/` | `src/renderer/src/views/layout/menu/` |
| `MM/` | `src/renderer/src/extensions/mod_management/` |
| `DM/` | `src/renderer/src/extensions/download_management/` |
| `CV/` | `src/renderer/src/extensions/collections/views/` |
| `CS` | `src/stylesheets/collections.scss` |
| `NI/` | `src/renderer/src/extensions/nexus_integration/` |
| `TBL/` | `src/renderer/src/ui/components/table/` |

### 0.2 Units and markers

- **Spacing.** The modern UI is Tailwind v4.
  - Catalog entries in `pnpm-workspace.yaml:33,50,178,206,238`: tailwind 4.3.2, Headless UI 2.2.10, material-symbols 0.48.0, react-bootstrap 0.33.1.
  - `html` is 16px with `letter-spacing: 0.02em` (`SS/vortex/globals.scss:2-6`).
  - So 1 Tailwind spacing unit is 4px: `w-18` = 72px, `h-11` = 44px.
- **[TW]** marks a Tailwind v4 built-in default. The repo does not vendor Tailwind (there is no `node_modules` in the snapshot) and overrides none of these:
  - `--spacing` 0.25rem.
  - Radii: xs 2px, sm 4px, md 6px, lg 8px, xl 12px.
  - Containers: xs 320px, md 448px, 2xl 672px, 5xl 1024px; `w-xs` is 320px.
  - Font sizes: text-xs 12/16, sm 14/20, base 16/24, lg 18/28, 2xl 24/32, 3xl 30/36, 4xl 36/40, 5xl 48/48, 6xl 60/60.
  - Tracking: tight -0.025em, wide 0.025em, wider 0.05em, widest 0.1em.
  - Weights: medium 500, semibold 600, bold 700.
  - Default transition: 150ms `cubic-bezier(0.4,0,0.2,1)`.
- **Legacy SCSS** means Bootstrap 3 plus Vortex SCSS.
  - Body text is 12px (`$font-size-base`, `SS/variables.scss:75`), so 1em = 12px on legacy pages.
  - Line-height is 1.5 (`SS/details.scss:14-15`).
- **[computed]** marks arithmetic done for this spec. Neither the value nor the sum appears in the source.
- **"white N%"** means `#ffffff` at N% alpha; **"black N%"** means `#000000` at N% alpha.

### 0.3 Which UI is the current default

| Question | Answer | Source |
|---|---|---|
| Layout | **The modern (Tailwind) layout is the default**: `customTitlebar: true, useModernLayout: true`. `AppLayout` picks ModernLayout or ClassicLayout. | `R/reducers/window.ts:10-11`; `R/views/layout/AppLayout.tsx:34` |
| Theme | **Dark.** The light theme (`SS/ui/themes/light.css`, `data-theme="light"`) is a dev-only proof of concept. The theme-switcher's default theme, "default", contains only `dummy.txt`, so it changes nothing. | `R/util/theme.ts:1-9` |
| Mods table | **The legacy SuperTable is the default.** The new "beta" table is opt-in (`betaTable: false`). | `MM/reducers/settings.ts:28` |
| Mixed pages | Pages registered with `newLayout` get the modern Page/PageHeader shell. The rest are drawn with legacy `.main-page` chrome **inside** the modern window. Legacy-styled by default: Dashboard, Downloads, Collections, most Settings content, the Mods table body, and the Nexus login dialog. | `R/views/MainPageContainer.tsx:174-196`; `R/extensions/collections/index.ts:821-844`; `DM/index.ts:971-981` |

**Note for the rewrite.** The default app is a modern shell with legacy islands. Section 2.2 lists the legacy palette so those islands can be reproduced. You may prefer to map them onto the modern tokens instead.

---

## 1. Main window layout

### 1.1 Window

| Property | Value | Source |
|---|---|---|
| Frame | Frameless (`frame: !(customTitlebar ?? true)`). Vortex draws its own title bar (the Header, 1.4). | `src/main/src/MainWindow.ts:418-435` |
| Minimum size | 1024 x 700 | `src/main/src/MainWindow.ts:19` |
| Default size | 80% of the display work area | `src/main/src/MainWindow.ts:418-435` |
| Native background before paint | `#fff` | same |
| App background (first painted layer) | `surface-base` #0f0f10 | `R/views/layout/ModernLayout.tsx:27`; `COL:187,100` |
| Body classes | `modern-layout`, `hidpi`/`lodpi`, `window-focused`, `menu-open`, plus a `.menu-layer` div | `R/views/layout/LayoutContainer.tsx:51-68` |

### 1.2 Skeleton

ModernLayout tree (`R/views/layout/ModernLayout.tsx:23-55`):

```
LayoutContainer  "relative isolate flex h-full overflow-hidden bg-surface-base"  (#0f0f10)
├─ GameArt                         (absolute backdrop, only inside a game; 1.7)
├─ Spine                           72px + 1px right border (1.3)
└─ column "flex min-w-0 grow flex-col"
   ├─ Header                       44px tall, drag region (1.4)
   └─ row "flex min-h-0 grow"
      ├─ Menu                      222px (collapsed 64px) (1.5)
      ├─ ContentPane               grow; mr 12, mb 12, radius 8, bg #1d1d21 (1.6)
      │   (ProfileSwitcher replaces Menu + ContentPane while a profile switch runs)
      ├─ DialogLayer               (1.11)
      └─ ToastContainer            bottom-center (1.9)
UIBlocker (outside the container; full-window overlay, 1.11)
```

```
+------+----------------------------------------------------------------------+
|      | [=] Title  Profile            v1.x  [Log in]  (avatar) |  _  []  X  | 44px
|      +-----------------+----------------------------------------------------+
| Home | Menu item       |                                                    |
|------| Menu item       |  ContentPane (rounded 8px, #1d1d21)                |
| Game | ...             |    PageHeader (80px expanded / 52px compact)       |
| Game |                 |    PageScroll (24px padding by convention)         |
|  +   |                 |                                                    |
|      | [tools row]     |                                                    |
| Bell | [ Play ][Apply] |                                                    |
| DL   |                 |                                               12px |
+------+-----------------+----------------------------------------------------+
 72+1px     222px                                     12px gap right/bottom
```

### 1.3 Spine (far-left rail)

**Root**
- Classes: `box-content flex w-18 shrink-0 flex-col items-center justify-between border-r border-stroke-weak py-3` (`SP/Spine.tsx:58`).
- That is 72px wide, plus a 1px white-10% right border, with 12px padding top and bottom.

**Contents, top to bottom** (`SP/Spine.tsx:61-109`)
1. **Home** SpineButton: icon `home` (filled when selected), tooltip "Home" (61-66).
2. **Game list:**
   - Scroll area `mt-2 mb-3 grow`, with an inner scroller `overflow-y-auto pt-1 pl-3 scroll-fade` (24px fade) (68-73).
   - Column `flex flex-col gap-y-3 pb-6` (12px gap) (75).
   - It holds one **GameButton** per managed game (76-93), then a SpineButton `icon="add"`, `border="hidden"`, tooltip "Games" (95-100).
3. **Bottom group** (`flex flex-col items-center gap-y-3`): **Notifications**, then **DownloadButton** (105-109).

**SpineButton** (`SP/SpineButton.tsx:15-73`)

| Aspect | Value |
|---|---|
| Size | 48 x 48 (`size-12`), 2px border (57) |
| Shape | `rounded-lg` (8px [TW]), or `rounded-full` when `isCircular` (59). Notifications and Downloads are circular; Home and "+" are 8px squares. |
| Colour | Rest #d4d4d8 (`neutral-moderate`). Active and hover #f4f4f5. Icon size lg = 24px (60, 67). |
| Background | Active white 5%. Hover white 20% (58, 60). |
| Border | `visible` (default): white 10%, hover #f4f4f5. `hidden`: transparent, hover #f4f4f5. `none`: transparent. Active: #f4f4f5, except when the border is `none` (15-19, 62). |
| Tooltip | Placement right (52) |

**GameButton** (`SP/GameButton.tsx:66-111`)

| State | Look |
|---|---|
| Base | 48 x 48, `rounded-lg`, overflow hidden, game cover image |
| Active | `outline-2 outline-offset-2 outline-neutral-strong`, i.e. a 2px #f4f4f5 outline 2px outside the tile |
| Inactive | 1px white-10% border overlay |
| Hover | 2px #f4f4f5 border, plus `bg-translucent-200` |
| No image | Letter avatar, `text-xl font-bold`, on `hsl(hash % 360, 40%, 35%)` |

The store icon on the tile is commented out.

### 1.4 Header (custom title bar)

**Root** (`HD/Header.tsx:52-96`)
- Classes: `flex h-11 shrink-0 items-center justify-between gap-x-6 pl-4.5` (54).
- 44px tall, 18px left padding, 24px between the left and right groups.
- The whole bar is `-webkit-app-region: drag`; anything with `aria-expanded` is no-drag.
- It has no background of its own, so #0f0f10 shows through.

**Left group** (`flex min-w-0 flex-1 items-center gap-x-1`, 4px gap; line 57)
- **Menu toggle:** Button `appearance="weak" brand="neutral"`, icon-only, 28 x 28.
  - Icon `left_panel_close` when the menu is open, `left_panel_open` when collapsed.
  - Tooltip "Collapse menu" / "Open menu", placement right (58-66).
- **Title:** Typography body-md (14px/20px), `font-medium` (500), 8px gap (69-78).
  - Text #f4f4f5: "Home", "Downloads", or the game name (30-39).
  - When the game has more than one profile, the active profile name follows in #a1a1aa (45-50, 75-77).

**Right group** (`flex shrink-0 items-center gap-x-2`, 8px gap, no-drag; lines 81-95), in order:

| # | Element | Look | Source |
|---|---|---|---|
| 1 | StagingIndicator | Pill, brand success, "STAGING". Preview builds only (`IS_VORTEX_PREVIEW`). | `HD/Header.tsx:82` |
| 2 | VersionIndicator | "v{version}", body-sm 12px, `text-translucent-weaker` (white 10%) | `HD/Header.tsx:84` |
| 3 | PremiumIndicator | See below | `HD/premium/PremiumIndicator.tsx:36-60` |
| 4 | Group `gap-x-5` (20px) | ProfileSection (4.7); a divider `h-6 w-0.5 rounded-md bg-stroke-weak` (24 x 2px, white 10%); WindowControls | `HD/Header.tsx:88-94` |

PremiumIndicator states:

| State | Renders |
|---|---|
| Logged out | Button primary strong, "Log in" |
| Premium | "Premium" in title-sm (12px semibold, uppercase, 0.1em tracking), #d4d4d8 |
| Free | Button brand premium, `leftIcon="diamond"`, "Go premium" |
| Supporter | nothing |

**WindowControls** (`HD/WindowControls.tsx:16-62`)

| Button | Size | Icon (Material Symbol, sm 16px) | Hover background |
|---|---|---|---|
| Minimise | 34 x 44 (`h-11 w-8.5`) | `minimize` | `surface-mid` #29292e |
| Maximise / restore | 34 x 44 | `crop_square`, or `select_window_2` when maximised | #29292e |
| Close | 36 x 44 (`w-9`) | `close` | `danger-subdued` #dc2626 |

All three use text #a1a1aa at rest and #f4f4f5 on hover. There are no gaps between them, and Close sits flush with the window's right edge.

### 1.5 Menu (left navigation column)

**Layout** (`MENU/Menu.tsx:37-82`)

| Part | Classes | Size and meaning |
|---|---|---|
| Root | `relative -mt-1 flex shrink-0 flex-col pr-0.5 transition-[width]` | `w-55.5` = **222px** expanded, `w-16` = **64px** collapsed (41-42) |
| Scroller | `mr-1 min-h-0 w-full overflow-y-auto pl-3 scroll-fade` | 12px left inset, 24px edge fade (46) |
| Item column, expanded | `flex flex-col gap-y-0.5 pt-1 w-49 pb-34` | 196px wide, 2px gap. The 136px bottom padding keeps items clear of GameActions (53-54). |
| Item column, collapsed | `w-10` | Bottom padding depends on tool count (`toolPadding[toolCount]`) |
| Bottom | `<GameActions/>` | Absolute (81) |

- Each item is a MenuButton for one `visiblePages` entry (60-75):
  - icon `page.menuIcon ?? getIcon(page.icon)`;
  - label `t(page.title)`;
  - optional `page.menuBadge`.
- While the Spine selection is Downloads, the column shows `DownloadsMenuContent` instead (57-58).

**Menu items, Home selection, in order**

| # | Label | Icon (Material Symbol) | Priority |
|---|---|---|---|
| 1 | Dashboard | `dashboard` | 1 |
| 2 | Games | `stadia_controller` | 10 |
| 3 | Extensions | `extension` | 20 |
| 4 | Settings | `settings` | 30 |

Dev builds also add Design System (40), Benchmarks (41) and Plan (42). Sources: `R/extensions/dashboard/index.ts:40-46`; `R/extensions/gamemode_management/index.ts:728-745`; `R/extensions/extension_manager/index.ts:360-374`; `R/contexts/builtInPages.ts:25-33`.

**Menu items, game selection, in order**

| # | Label | Icon | Priority |
|---|---|---|---|
| 1 | Browse | `manage_search` | 0 |
| 2 | Mods | custom path `nxmModOutline` | 1 |
| 3 | Collections | custom path `nxmCollectionOutline` | 10 |
| 4 | Load order / Plugins (game-dependent) | via `getIcon` | 30 |
| 5 | Tools | `getIcon("tools")` = `build` | 50 |
| 6 | Save games | `getIcon("savegame")` = `save` | 50 |
| 7 | Health check | `getIcon("health")` = `cardiology` | 60 |
| 8 | Profiles (only when profile management is on) | not determined | 70 |
| 9 | Game settings | `settings` | 80 |

- Sources: `R/contexts/builtInPages.ts:34-53`; `MM/index.ts:2156-2176`; `R/extensions/profile_management/index.ts:1012-1022`; `R/extensions/browse_nexus/index.ts:19-30`; `R/extensions/collections/index.ts:821-844`.
- `getIcon` maps legacy names to Material Symbols; unknown names fall back to `category` (`R/views/components/icon_map/iconMap.ts:8-45`). The full table is in 5.5.

**Downloads selection** (`MENU/components/DownloadsMenuContent.tsx:65-145`)
- MenuButton `download`, "All downloads". It is active when no game filter is set.
- With more than one managed game, one row per game follows:
  - same row metrics as MenuButton;
  - a 16px game image (`size-4 rounded-sm`), or a letter avatar in bold white on `hsl(hue,40%,35%)`;
  - the name in body-sm semibold, truncated.

**MenuButton** (`MENU/components/MenuButton.tsx:26-50`)

| Aspect | Value |
|---|---|
| Box | `relative flex h-10 items-center gap-x-3 rounded-lg px-3`: 40px tall, 12px horizontal padding, 12px icon-label gap, 8px radius |
| Rest | Transparent, text #a1a1aa |
| Hover | Background #29292e (`surface-mid`), text #d4d4d8 |
| Active | Background #1d1d21 (`surface-low`, the same colour as the content pane), text #d4d4d8 |
| Icon | sm, 16px |
| Label | body-sm (12/16, tracking 0.025em), `font-medium`, truncated |
| Badge | Optional component after the label |
| Tooltip | Only when collapsed |

**GameActions** (`MENU/components/game_actions/GameActions.tsx:54-114`)
- Container: `absolute bottom-3 left-3 z-2 flex flex-col items-center gap-y-3`, 12px from the bottom and left. Width `w-49` (196px), or `w-10` (40px) when collapsed.
- **Tools row:** `flex items-center gap-1 border-b border-stroke-weak pb-3`.
- **ToolButton** (`MENU/components/ToolButton.tsx:44-104`):
  - 36 x 36, `rounded-sm` (4px), showing the tool image, or a letter on #3e3e47.
  - Hover overlay: white-60% border, `bg-translucent-600`, and a `play_arrow` icon.
  - Running: a spinner made of `radio_button_unchecked` at 40% opacity under a spinning `progress_activity`.
- **Play + Apply row:** `flex w-full gap-3`.

**PlayButton** (`MENU/components/game_actions/play_button/PlayButton.tsx:115-137`)

| Aspect | Value |
|---|---|
| Style | Button neutral strong: background #f4f4f5, text #0f0f10. Hover #a1a1aa, pressed #71717a. |
| Size | 48px tall (40px collapsed), full width |
| Content | `play_arrow` (filled, 24px), then "Play" or "Running..." in body-lg (16/24), `font-medium` |
| Tooltip | "Play {game}"; "Waiting for mod changes to apply"; "Launch with" plus the starter's icon and name |

**ApplyButton** (`MENU/components/game_actions/apply_button/ApplyButton.tsx:67-152`)
- **Shown when:** `isDeploying || isPurging || isPurged || (needToDeploy && !autoDeploy)`.

| State | Look |
|---|---|
| Idle | Button primary strong (#fb923c, text #0f0f10), `autorenew` 24px, "Apply" |
| Busy | A progress bar, `rounded-sm px-2`. Track #ea580c at 80%, text #431407, fill #fb923c (width = percent). The icon spins. |
| Purging | Track #71717a, text #1d1d21, fill #d4d4d8. Label "Updating files". |

Tooltips: "Apply your mod changes to the game", "Applying mod changes", "Updating mod files".

### 1.6 Content pane and page shell

**ContentPane** (`R/views/components/content_pane/ContentPane.tsx:20-38`)
- `mr-3 mb-3 grow overflow-hidden rounded-lg`: a 12px gap to the window's right and bottom edges, 8px radius.
- Background #1d1d21 (`surface-low`).
- It is white 5% instead only when game art is on and the page is translucent. Only Browse is translucent (`R/extensions/browse_nexus/index.ts:29`).

**Page** (`PG/Page.tsx:85-105`)
- Root: `flex flex-1 flex-col scrollbar-inset-2`.
- Active page: `relative z-1000 opacity-100`.
- Inactive pages: `invisible absolute inset-0 opacity-0`. They stay mounted, and pages cross-fade on opacity.

**PageHeader** (`PG/PageHeader.tsx:69-136`)

| Part | Spec | Lines |
|---|---|---|
| Bar | `relative z-10 w-full py-3 pr-scrollbar`: 12px top and bottom, 8px right. No background. A 1px white-10% bottom border while not scrolled (always on `isFullWidth` pages). Once scrolled, non-full-width pages swap it for `shadow-md`. | 69-73 |
| Inner row | `flex items-center gap-x-2 px-6`. Max width 1408px (`max-w-8xl`, `GEN:5`), centred unless `isFullWidth`. | 76 |
| Pictogram | 56 x 56, or 28 x 28 compact, animated. Colour #fb923c. SVG viewBox 200 x 200 from `assets/pictograms/<name>.svg` (`UIC/pictogram/Pictogram.tsx:21-60`). | 77-86 |
| Title row | `flex items-center justify-between gap-x-6`. Title block `mt-1` when expanded. Header actions sit at the right end. | 88-95, 122 |
| Title | `h2` body-xl (18/28), `font-medium`. #d4d4d8 expanded, #a1a1aa compact. | 96-104 |
| Beta badge (optional) | title-xs, uppercase, `rounded-sm border px-1 min-h-4`, border #f4f4f5 (#a1a1aa when compact) | 107-119 |
| Subtitle | body-md (14/20), #a1a1aa, truncated. Collapses to 0 height and opacity 0 when compact. | 125-136 |

- **Heights** [computed]: expanded 12 + 56 + 12 = **80px** (plus a 1px rule); compact 12 + 28 + 12 = **52px**.
- **Compact** applies when the page is scrolled, or when `settings.interface.alwaysCompactHeaders` is set (`PG/Page.tsx:10-11,67`).

**PageScroll** (`PG/PageScroll.tsx:46-63`)
- `min-h-0 flex-1 overflow-auto scrollbar-gutter-stable`.
- The content box is max 1408px, centred.
- By convention it gets `p-6 space-y-6` (`R/views/Settings.tsx:160`; `R/views/GameSettings.tsx:174`).

**Legacy page chrome** (pages without `newLayout`)
- `.main-page`: flex column with a 200ms opacity transition (`SS/vortex/main-window.scss:337-340`).
- `.main-page-inner`: inset 0 in modern (`SS/ui/theme/overrides.css:13-15`).
- `.mainpage-header-container`: background #3e3e47. Its `.btn-default` buttons are #3e3e47, hover #52525b (`SS/ui/theme/overrides.css:17-27`).

### 1.7 Game art backdrop

- **When:** only while a game is selected and `settings.interface.showGameArt` is on. It defaults to `true` (`R/extensions/settings_interface/reducers/interface.ts:22`).
- **Hero image** (`EL/game-art.css:4-35`):
  - absolute, at bottom -60px, left -700px;
  - width 1568px, aspect 1920/620;
  - **opacity 0.14**, with radial-gradient masks;
  - drawn behind the Spine, Header and Menu.
- The content pane stays opaque, except on Browse.

### 1.8 Notifications tray

**Trigger** (`SP/notifications/Notifications.tsx:146-177`)
- A circular SpineButton, `border="hidden"`, icon `notifications` (filled while open).
- Disabled when there is nothing to show.
- **Pip** (161-170): `absolute top-0 right-0 size-3 rounded-full border-2 border-surface-base`. Colour by severity: error #ef4444, warning #fde047, info #60a5fa.
- The tray auto-opens for new notifications, except types `activity` and `silent`.

**Panel**
- Popover anchored "right end", gap 8px plus the arrow height (172).
- Width 320px (`w-xs` [TW]; 173).
- Arrow on the left side, its tip 24px from the bottom (175).
- List: `max-h-[50vh] space-y-0.5 overflow-y-auto` (177).
- Surface: as in 3.5.

**NotificationItem** (`SP/notifications/NotificationItem.tsx:14-115`)
- Row: `flex gap-x-3 p-2`, with a 1px white-10% divider between rows.
- Status icon (16px):

| Type | Icon | Colour |
|---|---|---|
| error | `report` | #f87171 |
| warning | `warning` | #fef08a |
| success | `check_circle` | #86efac |
| info / global / silent | `info` | #93c5fd |
| activity | `progress_activity` (spinning) | #93c5fd |

- **Text:** body-sm #d4d4d8; the title is semibold.
- **Activity bar:** 4px tall, rounded; track #3e3e47, fill #93c5fd.
- **Actions:** moderate neutral sm Buttons, plus "{{count}} More".
- **Controls:** weak sm icon buttons `visibility_off` ("Never show again") and `close` ("Dismiss" / "Dismiss All").

### 1.9 Toasts

| Aspect | Value | Source |
|---|---|---|
| Engine and position | react-hot-toast, **bottom-center** | `R/views/layout/ToastContainer.tsx:51-75` |
| Box | Radius 8px, background #3e3e47, text #f4f4f5, padding 8px 12px, gap 4px. Shadow `0 9px 12px 1px rgba(0,0,0,.14), 0 3px 16px 2px rgba(0,0,0,.12), 0 5px 6px rgba(0,0,0,.5)` | `SS/vortex/toast.scss:1-17` |
| Icon colours | Success #22c55e, error #ef4444; secondary #3e3e47 | `SS/vortex/nexusmods.scss:120-123` |
| Which notifications become toasts | `displayMS` ≤ 5000; no actions; not `noToast`; type is not activity or warning. Error and success get their icon; others are neutral. | `R/ExtensionManager.ts:1049-1062,1687-1702`; `R/util/message.ts:57` |
| z-index | 1090 | `GEN:15` |

### 1.10 Global progress indicators

**1. Spine download ring** (`SP/download_button/DownloadButton.tsx:26-163`)
- A circular SpineButton with the `download` icon.
- While anything is downloading or paused, it shows a 48px ring (stroke 4, rotated -90 degrees):
  - centre speed in MB/s to one decimal, body-sm medium with a black halo;
  - under it a 6px uppercase label, "mb/s" or "paused".
- Ring colours:

| Ring part | Condition | Colour |
|---|---|---|
| Background ring | page active | white 30% |
| Background ring | otherwise | white 10% |
| Progress | page active | #f4f4f5 |
| Progress | paused | white 30% |
| Progress | otherwise | #3b82f6, hover #93c5fd |

- **Flyout** (320px, opens to the right):
  - a 50px row with a 30px mod image;
  - "Downloading {{name}}" and "+{{count}} more";
  - a subdued time line: "{{time}} remaining" / "Paused {{percent}}% remaining" / "Calculating time remaining...".

**2. Apply button progress** (1.5).

**3. Notification activity bars** (1.8).

The legacy SpeedOMeter footer is not shown in the modern layout (`R/views/layout/ModernLayout.tsx:18-56`; `R/views/layout/Sidebar.tsx:74`).

### 1.11 Dialog layer and UI blocker

**DialogLayer** (`R/views/layout/DialogLayer.tsx`) renders:
- the legacy `Dialog` (a Bootstrap modal);
- **ModalLayer**, which uses the modern Modal for dialogs that `canRenderWithModal` accepts (`R/views/components/modal_layer/canRenderWithModal.util.ts:6-100`);
- DialogContainer;
- OverlayContainer.

**UIBlocker** (`R/views/layout/UIBlocker.tsx`; `SS/vortex/main-window.scss:464-488`)
- Full-window overlay, black 80%, centred column.
- Text #898994. Icon 92 x 92. Blocker text 24px Inter.
- Optional "Cancel" button.

---

## 2. Default dark theme

### 2.1 Modern palette

**Raw ramps** (`COL:2-100`). zinc-700, zinc-800 and zinc-900 are custom values.

| Ramp | 50 | 100 | 200 | 300 | 400 | 500 | 600 | 700 | 800 | 900 | 950 |
|---|---|---|---|---|---|---|---|---|---|---|---|
| zinc (`COL:90-100`) | #fafafa | #f4f4f5 | #e4e4e7 | #d4d4d8 | #a1a1aa | #71717a | #52525b | **#3e3e47** | **#29292e** | **#1d1d21** | #0f0f10 |
| orange (`COL:28-38`) | #fff7ed | #ffedd5 | #fed7aa | #fdba74 | #fb923c | #f97316 | #ea580c | #c2410c | #9a3412 | #7c2d12 | #431407 |
| blue (`COL:2-12`) | #eff6ff | #dbeafe | #bfdbfe | #93c5fd | #60a5fa | #3b82f6 | #2563eb | #1d4ed8 | #1e40af | #1e3a8a | #172554 |
| red (`COL:42-52`) | #fef2f2 | #fee2e2 | #fecaca | #fca5a5 | #f87171 | #ef4444 | #dc2626 | #b91c1c | #991b1b | #7f1d1d | #450a0a |
| yellow (`COL:78-88`) | #fefce8 | #fef9c3 | #fef08a | #fde047 | #facc15 | #eab308 | #ca8a04 | #a16207 | #854d0e | #713f12 | #422006 |
| green (`COL:16-26`) | #f0fdf4 | #dcfce7 | #bbf7d0 | #86efac | #4ade80 | #22c55e | #16a34a | #15803d | #166534 | #14532d | #052e16 |
| violet (`COL:66-76`) | #f5f3ff | #ede9fe | #ddd6fe | #c4b5fd | #a78bfa | #8b5cf6 | #7c3aed | #6d28d9 | #5b21b6 | #4c1d95 | #2e1065 |
| teal (`COL:54-64`) | #f0fdfa | #ccfbf1 | #99f6e4 | #5eead4 | #2dd4bf | #14b8a6 | #0d9488 | #0f766e | #115e59 | #134e4a | #042f2e |

**Background elevations** (`COL:187-194`)

| Token | Value | Used for |
|---|---|---|
| `surface-base` | #0f0f10 | Window background behind the Spine, Header and Menu |
| `surface-low` | #1d1d21 | Content pane, modal panels, active menu item, sticky table headers |
| `surface-mid` | #29292e | Popovers, dropdowns, tooltips, menu hover, window-button hover |
| `surface-high` | #3e3e47 | Tooltip border, legacy page header bar, toasts, progress tracks |
| `surface-inverted` | #fafafa | |
| `surface-translucent-low` | white 5% | Selection and hover tints |
| `surface-translucent-mid` | white 10% | Selection and hover tints |
| `surface-translucent-high` | white 20% | Selection and hover tints |

**Text** (`COL:176-180`; translucent `COL:113-118`; on-scrim `COL:159-163`)

| Token | Value | Typical use |
|---|---|---|
| `neutral-strong` | #f4f4f5 | Primary text, titles, active icons |
| `neutral-moderate` | #d4d4d8 | Page titles, active menu text, notification body |
| `neutral-subdued` | #a1a1aa | Secondary text, subtitles, inactive menu items, placeholders |
| `neutral-weak` | #71717a | Muted text |
| `neutral-inverted` | #0f0f10 | Text on light (strong) buttons |
| `translucent-weaker` | white 10% | Version label |
| `translucent-weak` | white 40% | Text over imagery |
| `translucent-subdued` | white 50% | Text over imagery |
| `translucent-moderate` | white 70% | Text over imagery |
| `translucent-strong` | white 95% | Text over imagery |
| `translucent-inverted` | black 95% | |
| `on-scrim-*` | white 10 / 40 / 50 / 70 / 95% | Text on scrims |

**Borders** (`COL:182-185`)

| Token | Value |
|---|---|
| `stroke-weak` | white 10% |
| `stroke-subdued` | white 20% |
| `stroke-moderate` | white 30% |
| `stroke-strong` | white 60% |

**Brand and status ramps**

| Role | weak | subdued | moderate | strong | Source |
|---|---|---|---|---|---|
| primary (accent, orange) | #c2410c | #f97316 | #fb923c | #fdba74 | `COL:207-210` |
| info (blue) | #1d4ed8 | #3b82f6 | #60a5fa | #93c5fd | `COL:273-276` |
| success (green) | #166534 | #16a34a | #22c55e | #86efac | `COL:305-308` |
| warning (yellow) | #ca8a04 | #facc15 | #fde047 | #fef08a | `COL:289-292` |
| danger (red) | #991b1b | #dc2626 | #ef4444 | #f87171 | `COL:255-258` |
| premium (violet) | #2e1065 | #5b21b6 | #7c3aed | #c4b5fd | `COL:239-242` |
| creator (teal) | #042f2e | #115e59 | #0d9488 | #2dd4bf | `COL:223-226` |
| focus | | #3b82f6 | | | `COL:260` |

**Scrims** (`COL:140-146`)

| Token | Value |
|---|---|
| `scrim-weak` | black 20% |
| `scrim-subdued` | black 50% |
| `scrim-moderate` | black 70% |
| `scrim-strong` | black 95% |
| `scrim-800` (modal and drop-zone overlay) | black 80% |

**Callouts** (`R/extensions/settings_interface/SettingsInterface.tsx:209-219,391-398`)

| Callout | Background | Border |
|---|---|---|
| Info | #172554 | #1d4ed8 |
| Warning | #422006 | #ca8a04 |

### 2.2 Legacy SCSS palette (`SS/variables.scss`)

| Variable | Value | Notes |
|---|---|---|
| `$white` / `$text-color` | #f4f4f5 | Body text |
| `$black` | #09090b | |
| `$gray-darker` | #d4d4d8 | |
| `$gray-dark` | #a1a1aa | Progress-bar track, Toggle off |
| `$gray` | #3f3f46 | Drop-zone dashes, Disabled status |
| `$gray-light` / `$body-bg` / `$brand-menu` / `$table-bg` | #27272a | Legacy panels, dashlets, legacy modals |
| `$gray-lighter` / `$brand-bg` / `$table-bg-active` / `$input-bg` / `$dropdown-bg` | #18181b | Inputs, menus, panel headings |
| `$brand-primary` / `$brand-secondary` | **#c87b28** | Legacy orange: default buttons, progress fill, links |
| `$link-hover-color` | #88541b [computed: #c87b28, lightness -15%] | `.btn-embed` hover |
| `$brand-info` / `$brand-highlight` | #1d4ed8 | Filter header, selection footer |
| `$brand-success` | #166534 | Enabled status, Toggle on |
| `$brand-warning` | #facc15 | |
| `$brand-danger` | #991b1b | |
| `$text-color-disabled` | #898994 | Muted text, empty placeholders |
| `$border-color` | white 10% | |
| `$input-border` | white 20% | `SS/details.scss:66` |
| Danger text | #ef4444 | `SS/variables.scss:48` |

### 2.3 Typography

**Font families** (`TYP:26-31`)
- **Sans:** "Inter", ui-sans-serif, system-ui, sans-serif, emoji fonts.
- **Mono:** "JetBrains Mono", ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, "Liberation Mono", "Courier New", monospace.
- Legacy base and heading families are also "Inter" (`SS/variables.scss:72-73`).
- Inter faces are declared in `SS/vortex/inter.scss`; JetBrains Mono at `TYP:16-22`.
- Montserrat and Roboto are bundled and declared (`SS/style.scss:458-459`):
  - Montserrat is used by no UI rule.
  - Roboto is used only by the gamebryo plugin graph (`R/extensions/gamebryo_plugin_management/util/genGraphStyle.ts:29`).

**Base sizes**
- `html` is 16px, tracking 0.02em (`SS/vortex/globals.scss:2-6`).
- Legacy body is 12px, line-height 1.5.
- Modern text defaults to body-md (`UIC/typography/Typography.tsx:163-170`).

**Type scale** (`TYP:33-103`; `--text-2xs` 10/16 from `GEN:2-3`)

| Token | Size / line-height (px) | Tracking | Weight | Notes |
|---|---|---|---|---|
| body-xs | 10 / 16 | 0.05em | 400 | |
| **body-sm** | **12 / 16** | 0.025em | 400 | Menu labels, buttons, tables, tooltips |
| **body-md** | **14 / 20** | 0 | 400 | Default |
| body-lg | 16 / 24 | 0 | 400 | |
| body-xl | 18 / 28 | 0 | 400 | Page titles, set `font-medium` |
| body-2xl | 22 / 30 | 0 | 400 | |
| title-xs | 10 / 16 | 0.1em | 600 | Uppercase in markup |
| title-sm | 12 / 16 | 0.1em | 600 | Uppercase in markup |
| title-md | 14 / 20 | 0.1em | 600 | Uppercase in markup |
| heading-xs | 18 / 28 | 0 | 600 | |
| heading-sm | 24 / 32 | 0 | 600 | |
| heading-md | 30 / 36 | 0 | 600 | |
| heading-lg | 36 / 40 | -0.025em | 600 | |
| heading-xl | 48 / 48 | -0.025em | 600 | |
| heading-2xl | 60 / 60 | -0.025em | 600 | |

**Typography component** (`UIC/typography/Typography.tsx:95-179`)
- Colour is `text-{brand}-{appearance}`.
- Defaults: brand neutral, appearance strong (#f4f4f5), element `p`, size body-md.
- Title styles are rendered uppercase.

### 2.4 Radii ([TW]; the repo defines no `--radius-*`)

| Token | Value | Where |
|---|---|---|
| xs | 2px | Links |
| sm | 4px | Buttons, inputs, tooltips, popovers, dropdown items, checkboxes, tool tiles |
| md | 6px | Drop-zone inner box |
| lg | 8px | Content pane, Spine and Menu buttons, modals, game tiles, callouts |
| `rounded-full` | pill | Pills, switch, circular Spine buttons, scrollbar thumb |

### 2.5 Shadows (`GEN:29-38`)

| Token | Value | Used on |
|---|---|---|
| xs | `0 1px 2px rgba(0,0,0,.18)` | |
| sm | `0 4px 4px rgba(0,0,0,.24)` | Game tiles |
| md | `0 6px 10px rgba(0,0,0,.14), 0 1px 18px rgba(0,0,0,.12), 0 3px 5px rgba(0,0,0,.20)` | Popovers, tooltips |
| lg | `0 9px 12px 1px rgba(0,0,0,.14), 0 3px 16px 2px rgba(0,0,0,.12), 0 5px 6px rgba(0,0,0,.20)` | |
| xl | `0 24px 38px 3px rgba(0,0,0,.14), 0 9px 46px 8px rgba(0,0,0,.12), 0 11px 15px rgba(0,0,0,.20)` | Modals |
| text-shadow-halo | 2px black outline (`GEN:24-28`) | |

### 2.6 Z-index, aspect ratios, sizes (`GEN:5-22`)

- **Z-index:** dropdown 1020, popover 1030, flyout 1040, modal 1050, modal-popover 1055, tooltip 1060, dropzone 1070, toast 1090.
- **Aspect ratios:** avatar 1/1, collection 4/5, game 2/3, mod 16/9.
- **Sizes:** page max width 1408px; scrollbar 8px.

### 2.7 Motion

- Transitions use the Tailwind default timing [TW].
- Reduce motion sets the default transition duration to 0.01ms (`SS/ui/theme/motion.css:7-10`).
- Animations (`SS/ui/theme/animations.css`):
  - `fade-in`: 300ms ease-out;
  - `deferred-fade-in`: a 250ms delay;
  - endorse burst animations.

### 2.8 Scrollbars and focus

- **Modern scrollbar** (`EL/scrollbar.css:61-108`): 8px wide, round thumb, transparent track. Thumb colour:

| State | Thumb |
|---|---|
| Idle | transparent |
| Scrolling | white 5% |
| Hover | white 20% |

- **Edge fade:** `scroll-fade` applies a 24px fade (`EL/scrollbar.css:12-50`).
- **Legacy scrollbar:** thumb #d4d4d8, radius 4px (`SS/vortex/globals.scss`).
- **Focus ring:** 2px solid #3b82f6, offset 2px (`EL/focus-ring.css`; `EL/button.css:49-54`).

---

## 3. Components

### 3.1 Button (`UIC/button/Button.tsx`; `EL/button.css`)

- **Brands:** primary, info, neutral, success, danger, premium.
- **Appearances:** weak, subdued, moderate, strong, scrim (scrim is neutral only).
- **Defaults:** strong, primary, size md (`UIC/button/Button.tsx:149-161`).

**Base** (`EL/button.css:2-86`)
- Min height 28px (sm: 24px, lines 338-345).
- Padding-inline 8px, radius 4px.
- Text 12/16, tracking 0.025em, no wrap.
- Icon 16px with -2px edge margins and a 6px gap to the label.
- Icon-only buttons are 28px wide (sm: 24px).
- Disabled: opacity 0.4.
- Pip: a 4px info dot (28-40).
- Focus: 2px #3b82f6 outline, offset 2px.

**Variants**

| Variant | Rest | Hover | Pressed | Lines |
|---|---|---|---|---|
| **primary strong** (main CTA) | bg #fb923c, text #0f0f10 | #fdba74 | #f97316 | 138-153 |
| primary, non-strong | text #fb923c | text #fdba74 | | 154-169 |
| **neutral strong** | bg #f4f4f5, text #0f0f10 | #a1a1aa | #71717a | 290-304 |
| **neutral moderate** (secondary) | bg white 10%, text #d4d4d8 | white 20% | white 5% | 91-106, 305-308 |
| **neutral weak** (ghost) | transparent, text white 70% | bg white 10%, text white 95% | white 5% | 107-119, 309-319 |
| neutral subdued | as weak, plus a 1px white-10% border | | | 120-124 |
| weak, active toggle | text #f97316, bg white 5% | | | 125-137 |
| neutral scrim | text white 95%, border white 10%, bg black 50% | black 70% | black 40% | 320-337 |
| info strong | bg #60a5fa | #93c5fd | #3b82f6 | 170-185 |
| info, non-strong | text #93c5fd | | | 186-195 |
| success strong | bg #22c55e | #86efac | #16a34a | 196-227 |
| danger strong | bg #f87171 | +20% white | #ef4444 | 228-246 |
| danger, non-strong | text #f87171 | | | 247-255 |
| premium strong | bg #7c3aed, text #f4f4f5 | #5b21b6 | #2e1065 | 256-272 |
| premium, non-strong | text #7c3aed | text #c4b5fd | | 273-288 |

- An open state (`aria-expanded`) looks like hover.
- Strong buttons other than premium have text #0f0f10 (87-90).
- Dialogs choose colours by role: default action primary; "Remove" danger; a lone button neutral strong; other buttons neutral moderate (`R/views/components/modal_layer/canRenderWithModal.util.ts:204-222`).

### 3.2 Icon (`UIC/icon/Icon.tsx:18-77`; `EL/icon.css`)

- **Sizes:** xs 12, sm 16, md 20 (default), lg 24, xl 32, 2xl 48 px.
- **Symbols** render as ligature text in "Material Symbols Outlined":
  - axes FILL 0/1, GRAD and opsz;
  - weight 400;
  - `font-display: block` (`EL/icon.css:3-10`).
- **Custom paths** render as an `svg` with a 24 x 24 viewBox and `fill: currentColor`.

### 3.3 Pill and badges

**Pill** (`UIC/pill/Pill.tsx`; `EL/pill.css`)

| Part | Value | Lines |
|---|---|---|
| Shape | Fully round, 1px border, min height 22px | 2-75 |
| Padding | 8px inline (10px without an icon), 4px gap | 2-75 |
| Label | 12px, weight 400 | 2-75 |
| Icon | 14px | 2-75 |
| Subdued (default) | Text white 70%, border white 10%. Hover: bg white 5%, label white 95%. | 76-94 |
| Scrim | Text white 70%, bg black 70%, border white 10%. Hover: border white 20%. | 95-116 |

Icon colour by brand (117-145):

| Brand | Icon colour |
|---|---|
| light | #f4f4f5 |
| primary | #fdba74 |
| info | #93c5fd |
| success | #86efac |
| danger | #f87171 |
| warning | #fde047 |
| premium | #c4b5fd |

**PremiumBadge** (`UIC/badges/premium_badge/PremiumBadge.tsx:6-15`): 20 x 20, radius 4px, bg #7c3aed, with a 16px `diamond` icon in #f4f4f5.

**NexusBadge** (`UIC/badges/nexus_badge/NexusBadge.tsx:6-76`): the Nexus Mods logo as a 16px SVG, fills #1D1D21, #D98F40 and #F4F4F5.

### 3.4 Tooltip (`UIC/tooltip/Tooltip.tsx:48-55,115`; `EL/tooltip.css:2-30`)

| Aspect | Value |
|---|---|
| Positioning | Floating UI; default placement top; 8px from the trigger; collision padding 8px |
| Timing | Open delay 250ms, close delay 50ms, 30ms transition |
| Box | bg #29292e, 1px #3e3e47 border, radius 4px, shadow-md, max width 320px |
| Text | 12px, colour #f4f4f5, padding 6px 8px |
| Arrow | 12 x 8, fill #29292e, stroke #3e3e47 |
| Titled variant | 240px, bold title above the body (`UIC/toolbar/ToolbarButton.tsx:28-35`) |

### 3.5 Popover, dropdown, listbox and picker

**Popover panel** (`EL/popover.css:4-70`; `UIC/popover/PopoverPanel.tsx:37-38`)
- Anchor: bottom end, 4px gap.
- Surface: bg #29292e, 1px white-10% border, radius 4px, shadow-md, z-index 1020, min width 280px.
- **Dropdown variant:**
  - padding-block 4px, 2px row gap;
  - width 208-288px (md 240px, lg 288px).
- **Group:**
  - 8px padding, with a divider between groups;
  - items 32px tall, 16px inline padding;
  - label 12px #a1a1aa.

**Dropdown items** (`EL/dropdown.css`)

| Part | Value | Lines |
|---|---|---|
| Container | Same surface as the popover panel, max height 512px | 6-30 |
| Divider | 1px white 10%, 2px margin | 31-38 |
| Item | 32px tall, radius 4px, margin-inline 4px, padding-inline 6px, gap 6px | 198-280 |
| Item text | #d4d4d8, 12px label, count in #a1a1aa | 198-280 |
| Item icon | 16px | 198-280 |
| Hover / focus | bg white 5% | 198-280 |
| Current item | #f4f4f5 on white 10% | 322- |
| Pin / "more" buttons | 24px | 46-89, 165-193 |

Leading-icon colour by brand (281-321):

| Brand | Colour |
|---|---|
| primary | #fb923c |
| info | #93c5fd |
| success | #22c55e |
| premium | #7c3aed |
| active | #f97316 |
| danger | the row text turns #f87171 |

**Picker** (`UIC/picker/Picker.tsx:25-47`; `UIC/listbox/*`)
- Button: neutral moderate, sm, trailing `unfold_more`.
- Options: in the dropdown item style; the selected one has a trailing `check`.

### 3.6 Tabs

**Modern tabs** (`EL/tab.css`)

| Kind | Spec | Lines |
|---|---|---|
| Primary | 24px gap; 4px top and 8px bottom padding; 14px #a1a1aa text; 1px bottom border. **Selected:** #f4f4f5 text, #fb923c underline. **Hover:** #d4d4d8. `hasBorder` adds a 1px white-20% rule under the bar. | 38-108 |
| Primary count badge | 12px #a1a1aa on #29292e, fully round, min height 18px, padding-inline 6px | 73-90 |
| Secondary | 4px gap; 12px; min height 28px; radius 4px; padding-inline 8px; #a1a1aa. **Selected:** #d4d4d8 on white 5%. **Hover:** #f4f4f5 on white 10%. Count shown as "(n)". | 109-150 |

**Legacy nav tabs** (used in Collections; `SS/bootstrap-override.scss:106-153`; `SS/details.scss:224-225`)
- Bar: 1px white-10% bottom border.
- Tab:
  - padding 6px 24px;
  - font-size `large`;
  - text #f4f4f5;
  - hover background #18181b.
- Active tab: #d4d4d8 on #27272a, top corners rounded 4px.

### 3.7 Inputs

**Text input** (`FORM/input.css:2-22,131-145`)

| State | Look |
|---|---|
| Rest | Min height 28px; padding-inline 12px; text 12px #f4f4f5; placeholder #a1a1aa; 1px white-20% border; radius 4px; bg black 40% |
| Hover | Border white 30%, bg white 5% |
| Focus | Border white 60%, bg white 10% |
| Invalid | Border #f87171 |
| Disabled | Opacity 0.4 |
| Left icon | Icon at 12px; text starts at 36px |

**Field** (`FORM/field.css`)
- Label: 12px #f4f4f5, 8px below it.
- Description: 14px #a1a1aa.
- Error: 14px #f87171.

**Search** (`UIC/search/Search.tsx:63-103`)
- Left icon `search`, max width 240px.
- A clear button `close` sits 12px from the right.
- Escape clears the field.

**Switch** (`FORM/switch.css`)

| State | Look |
|---|---|
| Off | Track 32 x 16, round, 2px white-50% border, bg black 40%; thumb 8px, white 50% |
| On | Track bg #f4f4f5; thumb 12px, #29292e, moved 14px right |
| Focus | 2px #3b82f6 ring |
| In a field | 12px gap to the label |

**Checkbox** (`FORM/checkbox.css`)
- 16px box, radius 4px, bg #1d1d21, 1px white-60% border.
- Checked: bg #f4f4f5 with an inverted check.
- 8px gap to a 12px #d4d4d8 label.

**Select** (`FORM/select.css:2-50`)
- Padding 8px 48px 8px 16px, 16px text.
- Border white 20%, bg #1d1d21.

**Legacy inputs**
- `FormControl`: bg #18181b, border white 20%, text #f4f4f5, radius 4px (`SS/details.scss:62-68`).
- **Toggle** (`CTL/Toggle.tsx`; `SS/vortex/toggle.scss`):

| Part | Look |
|---|---|
| Track | 32 x 16, radius 8px. Off: #a1a1aa. On: #166534. |
| Handle | 16px, #f4f4f5, slides over 200ms |
| Row | 6px gap, 12px bottom margin |
| Label | 12px #f4f4f5 |

### 3.8 Toolbar (`UIC/toolbar/*`; `EL/toolbar.css`)

- **Layout:** flex row with an 8px gap (`EL/toolbar.css:2-18`).
- **Actions:** icon-only neutral weak Buttons, 28 x 28, each with its label as a tooltip **below** it (`UIC/toolbar/ToolbarGroup.tsx:82-96`; `UIC/toolbar/ToolbarButton.tsx:49-86`).
- **Overflow:** a `more_horiz` button (`UIC/toolbar/ToolbarOverflow.tsx:23-46`). Its menu lists every action with pin toggles, plus "Reset pins to default" (`UIC/toolbar/ToolbarMenu.tsx:65-131`).
- **Search box:** 240px, radius 4px, bg #1d1d21. It slides over the buttons to its left, which fade behind a 20px gradient (`EL/toolbar.css:20-57`).

### 3.9 Split button (`EL/split-button.css:4-50`)

- Two buttons joined, with square inner corners.
- A 1px white-10% divider sits on the second part's leading edge.

### 3.10 Tables

#### 3.10.1 Legacy SuperTable (default for Mods, Downloads, Collections)

| Aspect | Value | Source |
|---|---|---|
| Background | Transparent (the pane's #1d1d21 shows) | `SS/vortex/table.scss:1-3` |
| Body text | 12px Inter, #f4f4f5, line-height 18px | `SS/vortex/table.scss:11-12` |
| Cells | Padding 9px all round, vertically centred, no borders | `SS/vortex/table.scss:9-18`; `SS/details.scss:14-26` |
| Row height | Not set. A text-only row is **36px** [computed]. | |
| Striping | None | `SS/vortex/table.scss:67-71` |
| Row hover | White 5% | `SS/vortex/table.scss:73-77` |
| Selected row | White 5%; selected and hovered, white 10% | `SS/vortex/supertable.scss:20-28` |
| Highlighted row | #c87b28 | `SS/vortex/supertable.scss:30-32` |
| Header | Text #a1a1aa; sorted column #f4f4f5; 1px white-10% bottom border; no wrap | `SS/vortex/supertable.scss:40-46,70-94` |
| Sticky header (Mods) | bg #1d1d21; once stuck, a 6px fade below it (black 30% to transparent) | `SS/vortex/supertable.scss:183-214` |
| Edge padding (Mods) | First and last cells 24px | `SS/vortex/supertable.scss:120-133` |
| Sort icons | Legacy `sort-none`, `sort-up`, `sort-down` | `CTL/table/SortIndicator.tsx:36-47` |
| Filters | Under the column name: a text input or a compact select 20px tall (bg #18181b, border white 20%, radius 4px; focused option #c87b28) | `CTL/table/HeaderCell.tsx:56-116`; `SS/react-select.scss:34-75` |
| Filter active | The column header turns #1d4ed8. A 36px #1d4ed8 row reads "This table is filtered, showing {{shown}}/{{hidden}} items." with a "Clear all filters" button. | `SS/vortex/supertable.scss:34-36,339-352`; `CTL/Table.tsx:467-477` |
| Group row | bg #1b1b1d [computed]; 1px #a1a1aa bottom border; 12px #27272a top border; "{{name}} ({{count}})" | `SS/vortex/supertable.scss:223-240` |
| Actions column | "Actions" header plus a gear (legacy `settings`) that opens "Toggle Columns". Cell: a split button (first action, then a caret). | `CTL/Table.tsx:776-854`; `CTL/ActionDropdown.tsx:114-251` |
| Footer, 2+ rows selected | 48px bar, bg #1d4ed8, text #f4f4f5. Icon-and-text buttons (hover white 20%), "{{count}} item selected", "Deselect All". | `SS/vortex/supertable.scss:366-418`; `CTL/Table.tsx:521-566` |
| Footer, 0-1 rows selected | Dismissable info Alert: "Did you know? You can select multiple items..." | `CTL/UsageAlert.tsx:23-39` |
| Details pane | Opened by double-click or Space. bg #27272a, white-10% border, shadow `-2px 0 4px 1px rgba(0,0,0,.5)`, slides in over 100ms, min width 250px. | `SS/vortex/supertable.scss:243-332` |

#### 3.10.2 Opt-in beta table (`TBL/*`; `EL/table.css:13-725`)

| Part | Look |
|---|---|
| Header row | 24px, text white 50%. Sorted header white 70%, with a 12px arrow. |
| Body rows | 40px, body-sm, text #a1a1aa. Sorted column #d4d4d8. Hover white 3%, selected white 10%. No dividers. |
| Group rows | 48px, sticky, semibold |
| Actions column | 78px, sticky |
| Selection bar | 41px, bg #29292e |
| Properties panel | 424px wide |

Source for widths and panel: `MM/components/mods_table_switch/ModsTableSwitch.tsx:120,584-766`.

### 3.11 Progress indicators

| Indicator | Look | Source |
|---|---|---|
| Legacy ProgressBar | Track #a1a1aa, radius 4px. Fill #c87b28, **4px tall**, eases over 1s. Optional italic labels above. Italic "N%" and time left after the bar. | `CTL/ProgressBar.tsx:42-79`; `SS/vortex/progressbar.scss:3-51` |
| Modern spinner | `progress_activity`, spinning | |
| Legacy spinner | `spinner_new` sprite, 1s linear rotation | `CTL/Spinner.tsx:11` |

Other progress indicators: the Apply bar (1.5), the Spine ring (1.10) and the notification bar (1.8).

### 3.12 Modals and dialogs

**Modern Modal** (`EL/modal.css`)

| Part | Value | Lines |
|---|---|---|
| Container | Fixed, centred, 16px padding, z-index 1050 | 2-11 |
| Overlay | Black 80% | 13-18 |
| Panel | bg #1d1d21, 1px white-5% border, radius 8px, padding 16px, shadow-xl | 20-31 |
| Width | Max 448px; sm 320px, lg 672px, xl 1024px [TW] | 26, 65-81 |
| Title | 14/20 semibold #f4f4f5, 16px below | 33-41 |
| Close button | `close` 20px, top-right at 12px; hover #d4d4d8 | 43-63 |

**ModalLayer sizing** (`R/views/components/modal_layer/canRenderWithModal.util.ts:56-81`)
- sm: text ≤ 200 characters and at most 3 buttons.
- lg: the body has a table.
- md: everything else.
- Button row: right-aligned, 8px gap.
- No close X is drawn.

**Legacy modal** (used for unsupported dialogs, login and collection dialogs)

| Part | Value | Source |
|---|---|---|
| Backdrop | Black at 0.8 | `SS/details.scss:337-338` |
| Dialog | Max width 60%, min width 400px | `SS/vortex/dialogs.scss:1-4` |
| Content | bg #27272a, border white 10%, radius 8px | `SS/bootstrap-override.scss:319-323` |
| Header and footer | 12px padding | `SS/details.scss:329-340` |
| Body | Padding 12px 24px | `SS/bootstrap-override.scss:391-393` |
| Buttons | Orange `.btn-default` | |

### 3.13 Alert, empty states, link

**Alert** (`EL/alert.css:2-50`)
- Flex row, 16px gap, padding 10px 24px, bg #1d1d21, 1px white-10% bottom border.
- Text body-sm #d4d4d8.
- Icon colour by severity:

| Severity | Icon colour |
|---|---|
| info | #93c5fd |
| success | #86efac |
| warning | #fef08a |
| danger | #f87171 |

**NoResults** (`UIC/no_results/NoResults.tsx:51-91`)
- Centred column, 16px gap, 64px vertical padding.
- Icon 32px #a1a1aa.
- Title semibold, text 14px #a1a1aa.
- Block max width 448px.

**Legacy EmptyPlaceholder** (`SS/vortex/placeholder.scss:1-28`): #898994, 92px icon, 24px text.

**Link** (`EL/link.css`)
- Primary links are always underlined.
- Secondary links are underlined on hover only.

### 3.14 Legacy buttons

| Class | Look | Source |
|---|---|---|
| `.btn` | Padding 2.4px 6px, 12px text, line-height 1.5, radius 4px | `SS/bootstrap/bootstrap/_buttons.scss:8-25` |
| `.btn-default` | bg #c87b28, text #f4f4f5; hover #9e6120 [computed]. Inside a modern legacy-page header: #3e3e47, hover #52525b. | `SS/details.scss:31-33`; `SS/ui/theme/overrides.css:17-27` |
| `.btn-embed` | Transparent, no padding, currentColor; hover #88541b | `SS/style.scss:6-30` |
| ghost | 2px #c87b28 border and text; hover #f4f4f5 on #c87b28 | `SS/bootstrap-override.scss:334-343` |
| `.menubar` | 48px tall; column buttons 64px wide with a 9px label | `SS/vortex/iconbar.scss:18-44` |
| Legacy icon | 1.2em (14.4px) | `SS/vortex/icon.scss:1-7` |

---

## 4. Pages

### 4.1 Landing page and Dashboard

**Landing page**

| Situation | Page shown | Source |
|---|---|---|
| Fresh start | **Games** (Home selection) | `R/reducers/session.ts:48`; `SP/SpineContext.tsx:122-140,246-276` |
| A game is active | Its remembered page, otherwise **Browse** | same |
| Clicking Home | The remembered Home page, otherwise **Dashboard** | `SP/SpineContext.tsx:161,294-299` |

**Dashboard** (legacy, no PageHeader; `R/extensions/dashboard/views/Dashboard.tsx:154-211`)
- **Edit bar**, padding 6px 12px (`SS/vortex/dashlet.scss:246-270`):
  - view mode: `edit` icon plus "Customize your dashboard";
  - edit mode: hint text, "Add Dashlet", "Done".
- **Grid** (Packery):
  - 3 columns, unit row 120px tall;
  - 12px between cards (`SS/vortex/dashlet.scss:276-306,366-373`; `R/extensions/dashboard/views/PackeryItem.tsx:110`);
  - edit mode adds a 2px #c87b28 border.
- **Card** (`SS/vortex/dashlet.scss:3-13,375-382`):
  - 1px white-10% border, bg #27272a, padding 12px, 8px gap, radius 8px;
  - title 24px, weight 500.

**Default dashlets, in order** (`R/extensions/dashboard/views/Dashboard.tsx:132-142`)

| # | Title | Size (columns x rows) | Shown when / look |
|---|---|---|---|
| 1 | "Let's get you set up" | 3 x 2 | Todo tiles 140 x 105, radius 4px. Colours: search #166534, settings #1d4ed8, more #c87b28, workaround #facc15 (`SS/vortex/todo.scss:1-74`). |
| 2 | "Get Started" | 2 x 3 | Three video cards 250px wide on #18181b (`SS/vortex/dashlet.scss:486-676`) |
| 3 | "Latest Extensions" | 1 x 4 | |
| 4 | Go Premium | 1 x 2 | Logged-in free users. Violet card, light button (`SS/vortex/nexusmods.scss:177-190,462-512`). |
| 5 | "What's New" | 1 x 3 | |
| 6 | "Your issues" | 1 x 2 | An API key is set |
| 7 | "Latest News" | 1 x 3 | RSS cards (`SS/vortex/dashlet-rss.scss`) |
| 8 | "New Files" | 1 x 3 | A game is active |

### 4.2 Games (`R/extensions/gamemode_management/views/GamePicker.tsx`)

**Header** (406-425)
- Full width, pictogram `game`, "Games" / "Manage games to get started.".
- Right side: Search ("Search games...") and a `tune` "Display options" button.

**Display options** (`R/extensions/gamemode_management/hooks/useDisplayOptionsAction.hook.tsx:34-66`)
- Grid (`grid_view`, the default) or List (`view_list`).
- "Show hidden items" switch.
- "Reset to default".

**Sections** (`R/extensions/gamemode_management/components/section/Section.tsx`)
- Separated by 1px white-10% rules.
- Header `px-6 py-3`: title in #d4d4d8 semibold, then the count in #a1a1aa; description 12px #a1a1aa.
- Body `px-6 pt-1 pb-6`.

| Section | Title | Sort options |
|---|---|---|
| Detected | "New games detected" | "Recently detected", "Name A-Z" |
| Added | "Added games" | "Name A-Z", "Recently used" |
| Supported | "All supported games" | "Most Popular", "Name A-Z", "Most Recent". 49 per page. |

- Detected section: an orange radial glow from the bottom centre (#f97316, 15% fading to 1%; `DetectedGames.tsx:344-347`).

**Grid** (`EL/grid.css:2-7`): `repeat(auto-fill, minmax(164px, 1fr))`, 24px row gap, 12px column gap.

**Tile** (`UIC/game_tile/GameTile.tsx:76-181`)
- Aspect 2/3 (at least 164 x 246 [computed]), radius 8px, shadow-sm, 1px white-10% frame.
- Bottom gradient: black 95%, then 70% at 30%, then 20% above 85%. 12px padding.
- **Top row:**
  - store Pill, scrim style: `nxmSteam` / `nxmEpicGames` / `nxmGog` / `nxmElectronicArts` / `nxmUbisoft` / `nxmXbox` plus the store name;
  - a tier pill;
  - a `more_vert` button that appears on hover.
- **Bottom:**
  - game name, 14px semibold, 2 lines, white 95%;
  - a full-width strong button (`R/extensions/gamemode_management/views/GameCard.tsx:103-148`):

| Section | Button | When visible |
|---|---|---|
| Added | neutral "Open" | Revealed on hover |
| Detected | primary `add` "Add game" | Always |
| Supported | neutral `add` "Manual add" | Revealed on hover |

- **Detected highlight:** 1px border #fb923c at 50% opacity, plus an orange glow on hover.
- **Tile menu:** Hide / Show, "Game details", "Open...", "Manually Set Location", "Open Nexus Page", "Stop Managing".

**List mode** is legacy (`SS/vortex/gamepicker.scss:120-179`). Rows show a 48px image; hover and selected rows are #18181b.

### 4.3 Mods (`MM/views/ModList.tsx`)

**Header** (447-456): full width, pictogram `mod`, "Mods" / "Manage the mods installed for this game.", with the toolbar on the right.

**Toolbar, pinned by default** (`MM/hooks/useModToolbarActions.hook.tsx`), left to right:

| # | Icon | Action |
|---|---|---|
| 1 | `add_circle` | Install From File |
| 2 | `folder_open` | Open... |
| 3 | `history` | History |
| 4 | `refresh` | Check for Updates |
| 5 | `sell` | Manage categories |
| 6 | `rule` | Manage Rules (info-blue with a pip when there are conflicts) |
| 7 | `cleaning_services` | Purge |
| 8 | `experiment` | Beta view |
| 9 | `more_horiz` | Overflow |

The overflow menu also holds `autorenew` (Manual apply), `undo` (Reset to manifest), `input` (Import) and `rule_settings` (Auto-apply).

**Table:** the legacy SuperTable, edge to edge, with a sticky header and no page-level search.

**Default columns** (`ModList.tsx:322-336,798-986`; `SS/style.scss:537-546`; `SS/vortex/page-mod.scss:12-34`)

| # | Column | Width / alignment | Cell |
|---|---|---|---|
| 1 | Status | Centred, min 60px | Split button |
| 2 | Mod Name | Takes the remaining width; default sort A to Z | Text |
| 3 | Version | Right-aligned, min 110px | Version text, an update icon, `changelog` |
| 4 | Category | Min 200px | Text |
| 5 | Endorsed | Min 110px | `thumb_up` (filled and orange when endorsed) |
| 6 | Actions | | Split button, Remove first |

Hidden but toggleable: Author, Archive Name, Mod Size, Install / Enabled / Downloaded Time, Tracking, Collection, Mod Type, Source, Content, Deploy Order, Dependencies, Highlight.

**Status split button** (`SS/style.scss:575-663`)
- Padding 2px 10px, radius 4px, text 12px #f4f4f5.
- The caret is set off by a 1px white-50% line.

| State | Background | Hover | Icon |
|---|---|---|---|
| Enabled | #166534 | #0d3b1e | `toggle-enabled` |
| Disabled | #3f3f46 | #27272b | `toggle-disabled` |
| Uninstalled / Never Installed | #1d4ed8 | #173eab | `toggle-uninstalled` |
| Installing | #3f3f46 | | `spinner` |

Hover colours are [computed].

**Version colours** (`SS/vortex/page-mod.scss:46-79`)

| State | Colour | Icon |
|---|---|---|
| Update available | #facc15 | `auto-update` |
| Bugged | #991b1b | |
| No source | #facc15 | `feedback-warning` |

**Below the table:** a "Get more mods" button with a 2px #c87b28 border.

**Empty state:** `nxmModOutline` icon, "You don't have any installed mods", "But don't worry, I know a place...", and a button "Get {{game}} mods" (`open_in_new`).

**Drop overlay** (`MM/components/mods_drop_target/ModsDropTarget.tsx:144-161`)
- Black-80% scrim.
- Card: max 448px wide, bg #1d1d21, radius 8px.
- Inside: a 2px dashed #fb923c box with a 48px `move_to_inbox` icon and "Drop files to add mods".

### 4.4 Downloads (legacy page in the modern shell; `DM/views/DownloadView.tsx`)

**Header bar** (`SS/ui/theme/overrides.css:17-27`; `SS/vortex/iconbar.scss:18-44`)
- Background #3e3e47, holding a 48px menubar with legacy `onoff` "Power off when done" and `open-ext` "Open Folder".
- No title, pictogram or search.
- The Menu shows "All downloads" plus per-game filters.

**Body, top to bottom**
1. **Premium banner** for free users (`SS/vortex/nexusmods.scss:442-460`):
   - padding 16px 24px, bg #ede9fe, text #0f0f10;
   - violet button "Unlock max download speeds".
2. **Panel** on #18181b (`SS/vortex/page-download.scss:5-23`):
   - **Speed graph**, 120px tall (`DM/views/DownloadGraph.tsx`; `SS/vortex/charts.scss`):
     - line #c87b28 at 1.2px;
     - gradient fill from #d78f46 at 0.9 opacity down to 0;
     - Y labels #a1a1aa;
     - the last 30 samples.
   - **Table.**
   - A centred ghost button, "View All Downloads".
3. **Drop zone** (`SS/vortex/dropzone.scss:1-50`):
   - 100px tall, 1px dashed #3f3f46, radius 5px;
   - 36px `folder-download` icon in #a1a1aa;
   - border colours: hover #c87b28, valid #166534, invalid #facc15.

**Columns** (`DM/downloadAttributes.tsx:130-291`)

| # | Column | Notes |
|---|---|---|
| 1 | Filename | |
| 2 | Downloaded | Relative time, default sort newest first, min 150px |
| 3 | File Size | |
| 4 | Progress | Min 150px, centred |
| 5 | Actions | |

The Game column is hidden in the modern layout.

**Progress cell values**

| State | Shows |
|---|---|
| init | "Pending" |
| started | Legacy ProgressBar with "N%" and "mm:ss" |
| paused | "Paused" |
| finalizing | Bar labelled "Finalizing" |
| finished | "Finished" |
| failed | "Failed" |
| redirect | "Redirected" |

**Row actions, in order** (`DownloadView.tsx:135-206`)

| # | Action | Icon |
|---|---|---|
| 1 | Inspect | `inspect` |
| 2 | Install | `start-install` |
| 3 | Unpack | |
| 4 | Pause | `pause` |
| 5 | Resume | `resume` |
| 6 | Retry | |
| 7 | Delete | `delete` |
| 8 | Cancel | `stop` |
| 9 | Open | `open-ext` |
| 10 | Query Info | `refresh` |
| 11 | View Meta Data | `edit` |

**Empty state:** only the drop zone.

### 4.5 Collections (legacy page in the modern shell)

**List page** (`CV/CollectionList/*`)
- An orange "Refresh" button at top right.
- Nav tabs: "Added Collections" (the default) and "Workshop", with tab links in #c87b28 (`CS:1134-1153`).
- A "Sort by:" compact select.
- **Tile grid:** 230 x 288px tiles with a 12px margin (`CS:725-753`).
  - The first tile is always "Discover more collections" or "Create a collection": 2px dotted #3f3f46, hover 2px solid #c87b28.

**Collection tile** (`CV/CollectionTile/index.tsx`; `CS:446-695`)

| Layer | Look |
|---|---|
| Card | Radius 8px, shadow `0 4px 6px rgba(0,0,0,.35)`, hover scale 1.03 |
| Image | Collection image; fallback `assets/images/collection_fallback_tile.png` |
| Gradient | Transparent, to black 70% at 70%, to black 90% at 93% |
| Update marker | Top-right at 12px, blue #1d4ed8 pill, "Update" |
| Bottom stack | Status pill, revision pill, rating, name, details (see below) |
| Hover actions | Vertical buttons, 128px wide, hover #c87b28: Update `auto-update`, View `show`, Resume `resume`, Pause `pause`, Edit `edit`, Remove `remove`, Upload `upload` |

Bottom stack, top to bottom:
1. **Status pill** (`CS:697-723`): radius 20px, uppercase. Colours:

   | Status | Background |
   |---|---|
   | Incomplete | #991b1b |
   | Published | #1d4ed8 |
   | Enabled | #166534 |
   | Draft | #27272a |

2. **Revision pill** on #18181b, then a rating with the `health` icon (`CS:1755-1775`):

   | Rating | Colour |
   |---|---|
   | 75% or more | #166534 |
   | 50% or more | #facc15 |
   | Under 50% | #991b1b |
   | Fewer than 3 votes | #898994 |

3. **Name:** about 14px, bold.
4. **Details:** "BY {UPLOADER}" and the mod count, in #898994.

**Collection detail** (`CV/CollectionPageView/index.tsx:593-691`), top to bottom:
1. Back link "View All Collections".
2. **Overview panel**, fixed **232px** tall, 12px padding, 1px white-10% top rule (`CS:849-922`):
   - thumbnail, max 165 x 206;
   - title (21px) plus a status pill;
   - description;
   - detail cells: curator avatar 32px, revision, dates, endorse/comment ghost pills (radius 26px);
   - right column, 20em wide:
     - health box (`CS:1289-1477`): #18181b, a **64px** rating ring, "NN%", "{{n}} votes";
     - actions dropdown: Enable, View on Nexus Mods, Disable, Show in Mods, Check for Update, Apply Collection Rules, Edit, Remove.
3. **Tabs:** "Instructions" (the default) and "Mods".
   - Mods table columns: Status (12em), Required (`toggle-enabled` = required), Name, Version, Uploader (24px avatar), Instructions.
4. **Progress strip** (`CV/CollectionPageView/CollectionProgress.tsx:144-243`; `CS:1051-1132`):
   - two legacy ProgressBars:
     - "Downloading", with "{received} / {total}";
     - "Installing" or "Waiting to install", with the mod name;
   - a 36px round Pause/Resume button (2px white-10% border, hover #c87b28) and "Cancel" (`stop`);
   - free users also see a premium banner: 277 x 116, gradient #2e1065 to #4c1d95, 1px #7c3aed border.

**Per-mod status** (`CV/CollectionPageView/CollectionItemStatus.tsx:15-111`; `CS:980-1039`)

| Status | Icon | Colour |
|---|---|---|
| Enabled | `toggle-enabled` | #f4f4f5 |
| Disabled | `toggle-disabled` | #898994 |
| Installing... / Downloading... | spinner | #166534 |
| Download paused | `pause` | #facc15 |
| Install pending / Download pending | `install` / `download` | #facc15 |
| Not installed (optional) | `install` | #898994 |
| Failed | `warning` | inherits |
| Ignored | `toggle-disabled` | inherits |

**Dialogs** (`CV/InstallDialog/*`) are legacy modals:
- "{{game}} collection added", with "Later" / "Install Now";
- "Collection installation complete";
- the changelog dialog.

### 4.6 Settings (`R/views/Settings.tsx`)

**Page** (153-171)
- Header: pictogram `settings`, "Settings" / "Configure Vortex and manage your preferences.".
- Body: `p-6 space-y-6`, max 1408px.
- **Primary tabs with a rule:** Interface, Vortex, Download, Workarounds, Theme (114-135).
- Sections are separated by 1px white-10% rules with 24px above and below (82-104).

**Row content is legacy**
- ControlLabel: 12px #f4f4f5.
- Legacy Toggles.
- HelpBlock: 12px.
- Some modern blocks: a 14px label, a Picker, then a 12px #a1a1aa hint, with 8px gaps (`R/extensions/settings_interface/SettingsInterface.tsx:232-247`).
- Callouts: radius 8px, padding 12px.

**Interface tab** (`R/extensions/settings_interface/SettingsInterface.tsx:209-453`)
1. Language.
2. Customisation: Custom Window Title Bar, Desktop Notifications, Hide Top-Level Category, relative times, compact headers, game artwork, foreground on download.
3. Accessibility: Reduce motion; Zoom 50-150%.
4. Advanced: profiles, GPU.
5. Automation.
6. Notifications reset.
7. Dashlet toggles.

**Other tabs**
- **Vortex:** Multi-User Mode, Health Check, Update channel, Data & Privacy.
- **Download:** folder, threads, bandwidth, nxm, Meta Server.
- **Workarounds:** Sandbox, Symlinks, Clean up, and Database backup inside a 4px #facc15 "Caution" box (`SS/vortex/page-settings.scss:106-117`).
- **Theme:** "Use legacy Vortex UI", theme select.

**Game settings** (`R/views/GameSettings.tsx:153-200`)
- A modern-only page per game, with the same shell.
- Header button "Vortex settings" (`arrow_forward`).

### 4.7 Nexus login and profile

**Logged out**
- Header shows "Log in" (primary strong).
- In place of the avatar, a `more_horiz` Help menu (`HD/help/HelpMenu.tsx:18-44`).

**Logged in** (`HD/profile/ProfileSection.tsx:48-118`)
- A weak neutral button with a **20px round avatar**, or `account_circle` (filled). No username text.
- Next to it: "Premium", or "Go premium" (`diamond`).

Menu (208-288px panel):

| Group | Item | Icon |
|---|---|---|
| 1 | View profile on web | `account_circle` |
| 1 | Settings | `settings` |
| 2 | Refresh user info | `refresh` |
| 2 | Help (submenu) | `help` |
| 3 | Logout (no confirmation) | `logout` |

Help submenu (`HD/help/useHelpMenu.hook.tsx:42-100`):

| Item | Icon |
|---|---|
| Help centre | `help` |
| View logs | `description` |
| Create support bundle | `package_2` |
| Send Feedback | `thumbs_up_down` |
| Report Bug | `bug_report` |
| About | `info` |

**Login dialog** (legacy; `NI/views/LoginDialog.tsx`; `SS/vortex/dialog-login.scss:1-101`)
- 720px wide (capped at 60% of the window), bg #27272a.
- No header or footer; a close X at top-right, 12px in.
- Nexus logo, 157px.

| State | Content |
|---|---|
| Prompt | h2 "Log in or register on the Nexus Mods website", copy, orange "Login" button |
| Waiting | A 24px #c87b28 spinner with 'Please click "authorise" on the website'; the URL with a copy button; a "Log in with token" link |
| Token | A textarea (bg #18181b, 1px #f4f4f5 border) and "Save" |

---

## 5. Icons, fonts and licences

### 5.1 Material Symbols (main modern icon set)

- **Package:** npm `material-symbols` 0.48.0, **Outlined** variable font, weight 400 (`EL/icon.css:3-10`).
- **Not in the repo.** `material-symbols-outlined.woff2` is copied from `node_modules` at build time (`src/main/copy-assets.mjs:83-92`).
- **GPUI:** ship the same font, or the SVGs from Google's Material Symbols set (Outlined, weight 400, fill 0 unless the icon is marked filled).

### 5.2 Custom 24x24 SVG paths (`R/ui/icon-paths.ts`)

The file header says these were "Adapted from the web team's 'next' project".

| Line | Name | Used for |
|---|---|---|
| 18 | nxmVortex | |
| 22 | nxmHighlight | Highlight |
| 26 | nxmMod | |
| 30 | nxmModOutline | Mods menu |
| 33 | nxmCollection | |
| 37 | nxmCollectionOutline | Collections menu |
| 41 | nxmDiscord | |
| 45 | nxmElectronicArts | Origin store pill |
| 49 | nxmEpicGames | Epic store pill |
| 53 | nxmGog | GOG store pill |
| 57 | nxmSteam | Steam store pill |
| 61 | nxmUbisoft | Ubisoft store pill |
| 65 | nxmXbox | Xbox store pill |

### 5.3 Legacy sprites

- **`assets/fonts/icons.svg`:** 171 `icon-*` symbols, rendered as `<use>` at 1.2em in currentColor (`CTL/Icon.tsx:96,122,151-176`).
- **`assets/fonts/collections.svg`:** collection glyphs. The markup carries Nucleo's `nc-icon-wrapper`.
- **Referenced but missing:** `check-o`, `like-maybe`, `ban`.

### 5.4 Other graphics

| Location | Contents |
|---|---|
| `assets/pictograms/` (200x200) | game, health-check, mod, nexus-mods, no-mod, preferences, premium, puzzle-piece, settings, tools. Sizes 16-160px (`UIC/pictogram/Pictogram.tsx:6-38`). |
| `assets/icons/` | arrow-forward, check, electric-bolt |
| `icons/custom/` | 753, nexus-header (login logo), nexus, spinner_new |
| `assets/images/` | collection_fallback_tile.png, noavatar.png, premium-pattern-background.webp, license_nucleo.txt |

### 5.5 Icon placement (modern shell)

| Place | Icons |
|---|---|
| Spine | `home`; game covers; `add`; `notifications`; `download` with its ring |
| Header | `left_panel_close` / `left_panel_open`; `diamond`; avatar or `account_circle`; `more_horiz`; `minimize`; `crop_square` / `select_window_2`; `close` |
| Menu (Home) | `dashboard`, `stadia_controller`, `extension`, `settings` |
| Menu (game) | `manage_search`, nxmModOutline, nxmCollectionOutline, `build`, `save`, `cardiology`, `settings` |
| Game actions | `play_arrow` (filled), `autorenew` |
| Notifications | `report`, `warning`, `check_circle`, `info`, `progress_activity`, `visibility_off`, `close` |
| Mods toolbar | `add_circle`, `folder_open`, `history`, `refresh`, `sell`, `rule`, `cleaning_services`, `experiment`, `more_horiz` |
| Games page | `search`, `tune`, `grid_view`, `view_list`, `refresh`, `more_vert`, `add`, the nxm store icons |
| Empty states | `zoom_out`, `search`, `filter_list`, `error`, `wifi_off`, `help`, `broken_image` |
| Profile menu | `account_circle`, `settings`, `refresh`, `help`, `logout`, `description`, `package_2`, `thumbs_up_down`, `bug_report`, `info` |

**Legacy to Material map** (`R/views/components/icon_map/iconMap.ts:8-45`)

| Legacy name | Material Symbol |
|---|---|
| dashboard | dashboard |
| mods | nxmModOutline |
| settings | settings |
| download | download |
| game | stadia_controller |
| health | cardiology |
| support | help |
| about | info |
| menu | menu |
| show | visibility |
| hide | visibility_off |
| feedback | comment |
| nexus | language |
| palette | palette |
| plugins | power |
| savegame | save |
| tools | build |
| tune | tune |
| browse | folder_open |
| open-ext | folder_open |
| categories | sell |
| changelog | article |
| delete | delete |
| deploy | rocket_launch |
| history | history |
| import | input |
| purge | cleaning_services |
| refresh | refresh |
| rules | rule |
| swap | swap_horiz |
| undo | undo |
| anything else | category |

### 5.6 Fonts

| Family | Files | Licence file in repo |
|---|---|---|
| Inter | 18 TTFs (`SS/vortex/inter.scss`) | **none** |
| JetBrains Mono | Regular woff2 | **`assets/fonts/JetBrainsMono-OFL.txt`** (SIL OFL 1.1; it must ship with the font, `TYP:14-15`) |
| Montserrat | 18 TTFs, unused | none |
| Roboto | 12 TTFs, plugin graph only | none |
| Bebas Neue | referenced, but the files are absent and the SCSS is not imported | n/a |
| Material Symbols | build-time copy | not in repo |

### 5.7 Licences: what can be reused

| Asset | What the repo says | Guidance |
|---|---|---|
| Vortex code and in-repo assets with no licence of their own | **GPL-3.0** (`LICENSE.md`; `README.md:61`) | Copying code or SVG files (sprites, `icon-paths.ts`, pictograms, `icons/custom`) brings GPL-3.0 obligations. Re-creating the look from the values in this spec is a separate question; get your own legal review. |
| `collections.svg` and other Nucleo icons | `assets/images/license_nucleo.txt:1-11`: "Redistribution is not permitted" without a Nucleo licence | **Do not reuse.** |
| JetBrains Mono | OFL 1.1, with the licence file | Reusable; ship the OFL text. |
| Inter, Montserrat, Roboto | no licence file | Licence not stated in the repo. Upstream (from general knowledge, verify): Inter and Montserrat are OFL 1.1; Roboto is Apache 2.0 or OFL. Get them from upstream with their licences. |
| Material Symbols | not in the repo | Licence not stated in the repo. Upstream (from general knowledge, verify): Apache 2.0. |
| Store logos, Discord logo, Nexus logo (nxm* paths, NexusBadge, `nexus*.svg`) | no licence statement | Third-party trademarks. Do not reuse without permission. |

---

## 6. Could not determine

**Build and licensing**
1. **Tailwind defaults** are not vendored. All [TW] values (spacing, radii, containers, text sizes, tracking, weights, 150ms transitions, `w-xs`) are assumed Tailwind v4 defaults, not verified against 4.3.2.
2. **Material Symbols** font, version and licence text are not in the repo.
3. **Inter, Montserrat and Roboto** licence files are absent from the repo.
4. **`icons.svg` licence** is not found, and whether it is Nucleo-derived is unknown.

**Legacy graphics and sizing**
5. **Legacy sprite glyph artwork** was not described; only names and line numbers are given.
6. **Rendering of missing sprite names** (`check-o`, `like-maybe`, `ban`). It is also unknown whether `upload` renders when it is requested from the default set.
7. **Keyword font sizes** (`smaller`, `larger`, `large`, `medium`) on the legacy Collections and tabs. The px values given are Chromium approximations.
8. **Legacy table row heights** when rows contain buttons, and the legacy Downloads header and table-header heights. Only text-only rows were computed (36px).
9. **Legacy table header font-weight.**
10. **Bootstrap `hr` and `h5` values** in the legacy settings panels.

**Pages and behaviour**
11. **Browse page** (the default landing page per game) was not documented.
12. **Profiles page** (modern, per game): icon and layout not documented.
13. **Packery's final dashlet arrangement.**
14. **Tie order** among equal-priority bundled extensions: dashlets, the Workarounds and Theme tabs, and the Category and Endorsed columns. It was inferred, not run.
15. **Feedback items** ("Send Feedback", "Report Bug"): whether they appear by default.
16. **Downloads count badge:** where a page's `badge` renders in the modern layout.

**Not read**
17. **Beta Mods table internals:** ViewPicker, FilterChips, hover cards, and how group colours are derived.
18. **Endorse burst CSS, hover-card details, and GameTile hover dimming.** The docstring mentions the dimming, but no class does it.
