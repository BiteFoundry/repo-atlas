---
name: Repo Atlas
description: Monochrome dual-polarity telemetry design system for offline call-graph exploration, commit impact verdicts, and desktop atlas loading.
colors:
  lumin-ink: "#f4f4f4"
  void-ground: "#070707"
  lumin-ground: "#ffffff"
  carbon-ink: "#090909"
  signal-add: "#38d399"
  signal-add-tint: "#09241b"
  signal-mod: "#f2b544"
  signal-mod-tint: "#261b07"
  signal-del: "#f26457"
  signal-del-tint: "#2b0d0b"
  signal-add-light: "#0d7a52"
  signal-mod-light: "#9a5504"
  signal-del-light: "#b8251c"
  boundary-net: "#4fd1c5"
  boundary-net-light: "#0a6e65"
  boundary-dyn: "#c4b5fd"
  boundary-dyn-light: "#6034b2"
  panel-dark: "#0d0d0d"
  sunk-dark: "#151515"
  code-dark: "#0a0a0a"
  ink-muted-dark: "#b8b8b8"
  ink-faint-dark: "#8c8c8c"
  edge-dark: "#737373"
  hairline-dark: "rgba(255, 255, 255, 0.17)"
  hairline-strong-dark: "rgba(255, 255, 255, 0.42)"
  lattice-dark: "rgba(255, 255, 255, 0.08)"
  panel-light: "#f7f7f7"
  sunk-light: "#ebebeb"
  code-light: "#fafafa"
  ink-muted-light: "#3d3d3d"
  ink-faint-light: "#595959"
  edge-light: "#707070"
  hairline-light: "rgba(0, 0, 0, 0.15)"
  hairline-strong-light: "rgba(0, 0, 0, 0.42)"
  lattice-light: "rgba(0, 0, 0, 0.09)"
typography:
  headline:
    fontFamily: '"IBM Plex Sans KR", "Pretendard", "Malgun Gothic", "Apple SD Gothic Neo", "Noto Sans KR", system-ui, sans-serif'
    fontSize: "18px"
    fontWeight: 600
    lineHeight: 1.5
    letterSpacing: "-0.015em"
  title:
    fontFamily: '"JetBrains Mono", ui-monospace, "SFMono-Regular", Menlo, Consolas, monospace'
    fontSize: "15.5px"
    fontWeight: 600
    lineHeight: 1.5
    letterSpacing: "-0.01em"
  body:
    fontFamily: '"IBM Plex Sans KR", "Pretendard", "Malgun Gothic", "Apple SD Gothic Neo", "Noto Sans KR", system-ui, sans-serif'
    fontSize: "13.5px"
    fontWeight: 400
    lineHeight: 1.5
    letterSpacing: "normal"
  code:
    fontFamily: '"JetBrains Mono", ui-monospace, "SFMono-Regular", Menlo, Consolas, monospace'
    fontSize: "12px"
    fontWeight: 400
    lineHeight: 1.62
    letterSpacing: "normal"
    fontFeature: '"tnum" 1'
  label:
    fontFamily: '"JetBrains Mono", ui-monospace, "SFMono-Regular", Menlo, Consolas, monospace'
    fontSize: "11px"
    fontWeight: 600
    lineHeight: 1.4
    letterSpacing: "0.06em"
    fontFeature: '"tnum" 1'
rounded:
  none: "0px"
  node: "2px"
spacing:
  2xs: "4px"
  xs: "6px"
  sm: "8px"
  md: "12px"
  lg: "16px"
  xl: "24px"
components:
  button-primary:
    backgroundColor: "{colors.lumin-ink}"
    textColor: "{colors.void-ground}"
    typography: "{typography.code}"
    rounded: "{rounded.none}"
    height: "34px"
    padding: "0 18px"
  button-utility:
    backgroundColor: "{colors.panel-dark}"
    textColor: "{colors.lumin-ink}"
    typography: "{typography.label}"
    rounded: "{rounded.none}"
    height: "28px"
    padding: "0 9px"
  button-utility-active:
    backgroundColor: "{colors.lumin-ink}"
    textColor: "{colors.void-ground}"
    typography: "{typography.label}"
    rounded: "{rounded.none}"
    height: "28px"
    padding: "0 9px"
  segmented-control-item:
    backgroundColor: "{colors.void-ground}"
    textColor: "{colors.ink-muted-dark}"
    typography: "{typography.label}"
    rounded: "{rounded.none}"
    height: "26px"
    padding: "0 8px"
  segmented-control-item-active:
    backgroundColor: "{colors.lumin-ink}"
    textColor: "{colors.void-ground}"
    typography: "{typography.label}"
    rounded: "{rounded.none}"
    height: "26px"
    padding: "0 8px"
  view-tab:
    backgroundColor: "transparent"
    textColor: "{colors.ink-muted-dark}"
    typography: "{typography.label}"
    rounded: "{rounded.none}"
    padding: "4px 10px"
  view-tab-active:
    backgroundColor: "{colors.lumin-ink}"
    textColor: "{colors.void-ground}"
    typography: "{typography.label}"
    rounded: "{rounded.none}"
    padding: "4px 10px"
  input-search:
    backgroundColor: "{colors.panel-dark}"
    textColor: "{colors.lumin-ink}"
    typography: "{typography.code}"
    rounded: "{rounded.none}"
    padding: "5px 10px"
  chip-semantic:
    backgroundColor: "{colors.void-ground}"
    textColor: "{colors.lumin-ink}"
    typography: "{typography.label}"
    rounded: "{rounded.none}"
    padding: "1px 6px"
  card-verdict:
    backgroundColor: "{colors.panel-dark}"
    textColor: "{colors.lumin-ink}"
    rounded: "{rounded.none}"
    padding: "12px 14px"
  command-row:
    backgroundColor: "{colors.void-ground}"
    textColor: "{colors.lumin-ink}"
    typography: "{typography.code}"
    rounded: "{rounded.none}"
    padding: "6px"
  command-row-active:
    backgroundColor: "{colors.lumin-ink}"
    textColor: "{colors.void-ground}"
    typography: "{typography.code}"
    rounded: "{rounded.none}"
    padding: "6px"
  graph-node:
    backgroundColor: "{colors.panel-dark}"
    textColor: "{colors.lumin-ink}"
    typography: "{typography.code}"
    rounded: "{rounded.node}"
    height: "30px"
  graph-node-selected:
    backgroundColor: "{colors.lumin-ink}"
    textColor: "{colors.void-ground}"
    typography: "{typography.code}"
    rounded: "{rounded.node}"
    height: "30px"
---

# Design System: Repo Atlas

## Overview

**Creative North Star: "The Monochrome Telemetry Field"**

Repo Atlas treats static call-graph exploration and commit impact auditing like an optical test instrument rather than a SaaS dashboard. The interface opens onto a pitch-black Void Ground (`#070707`) scored by a subtle `24px` dot lattice and razor-thin `1px` hairlines, so graph topology, symbol trails, and source diffs command the entire field without decorative chrome competing for attention. Every surface is strictly flat, square-edged (`0px` corners across all HTML chrome), and achromatic until real engineering telemetry arrives.

Interaction relies on high-contrast optical polarity instead of soft accents or drop shadows. Selecting any command row, view tab, segmented toggle, tree row, or call-graph node flips it into a solid negative-inversion plate (`#f4f4f4` fill with `#070707` ink in dark mode; `#090909` fill with `#ffffff` ink in light mode), while unrelated graph nodes recede to `0.15` opacity. A single full-frame `INVERT` switch flips the entire viewport—including canvas-rendered graphs, syntax luminance ladders, and the desktop open screen—between dark Void and light Lumin polarities with zero layout shift.

Motion stays mechanical and restrained: graph focus dimming and call-tree disclosure carets transition over `120ms linear` (bypassed automatically above `150` nodes and disabled under `prefers-reduced-motion: reduce`), while selection swaps, live `KO / EN` language toggles, and polarity inversions snap instantaneously with zero spring bounce. Both the self-contained offline HTML viewer and the desktop file-open screen share this identical geometry, token vocabulary, and bilingual Korean/English UI rhythm.

**Key Characteristics:**
- Pure monochrome neutral architecture (`C = 0` in OKLCH) across dark Void (`#070707`) and inverted light Lumin (`#ffffff`) polarities
- Canvas-first 3-pane workspace with a `44px` top bar, `40px` center bar, and bottom floating canvas toolbar
- Solid negative-inversion selection plates instead of tinted focus washes or decorative shadows
- Razor-sharp `0px` HTML geometry paired with `2px` corner radius reserved exclusively for interactive graph and state-chart nodes
- Surgical semantic color restricted strictly to diff states, test verdicts, cross-boundary edges, and `6px` / `2px` crate identity pips
- Real-data vertical vector barcode gauges (`8` bars in the command rail, `16` bars in search results) backed by JetBrains Mono tabular figures

## Colors

An achromatic dual-polarity monochrome architecture where dark Void (`#070707`) is the default ground, full-frame `INVERT` switches cleanly to light Lumin (`#ffffff`), and chroma is rationed exclusively to engineering signals.

### Primary
- **Lumin Ink** (`#f4f4f4`): Default dark-mode primary text, solid negative-inversion selection plate fill, upstream call-path stroke (`2.4px`), keyboard focus ring, and the first cyclic crate pip.
- **Void Ground** (`#070707`): Default dark-mode canvas backdrop, top bar, side panes, desktop open backdrop, text inside inverted dark selection plates, and ink on solid diff/indirect badges.
- **Lumin Ground** (`#ffffff`): Inverted light-mode canvas backdrop, text inside inverted light selection plates, ink on light solid diff badges, and peak keyword luminance inside dark-mode code blocks.
- **Carbon Ink** (`#090909`): Inverted light-mode primary text, solid negative-inversion selection plate fill, upstream path stroke, focus ring, and first light-mode crate pip.

### Secondary
- **Signal Add** (`#38d399` dark / `#0d7a52` light) & **Signal Add Tint** (`#09241b` dark / `#e3f5ee` light): Added functions and edges, selective test verdicts, direct call tags, and green `+` diff line highlights.
- **Signal Mod** (`#f2b544` dark / `#9a5504` light) & **Signal Mod Tint** (`#261b07` dark / `#fbf1df` light): Modified functions, widened test verdicts, command impact markers, mock-data pills, channel/task spawn edges, indirect call indicators, and inspector note callouts (note callouts use `#261c08` dark / `#fbf0dc` light).
- **Signal Del** (`#f26457` dark / `#b8251c` light) & **Signal Del Tint** (`#2b0d0b` dark / `#fce8e6` light): Deleted functions and edges, full-run test verdicts, data-coupling warnings, load and desktop open error banners, `−` diff line highlights, and state-chart bug paths.

### Tertiary
- **Boundary Network** (`#4fd1c5` dark / `#0a6e65` light): Network boundary edges (`9 4` dash), network edge tags, and cyclic crate pip #2.
- **Boundary Dynamic** (`#c4b5fd` dark / `#6034b2` light): Dynamic dispatch and virtual-call edges (`5 3` dash), dynamic edge tags, active state-chart transitions and implementation highlights (label tint `#1e1633` dark / `#efe8fa` light), and cyclic crate pip #5.
- **Cyclic Crate Identity Pips**: Seven-step crate markers rendered only as `6px × 6px` squares in headers/chips and `2px` left bars inside graph nodes—dark polarity cycles through `#f4f4f4`, `#4fd1c5`, `#f2b544`, `#f472b6`, `#c4b5fd`, `#6ee7b7`, `#93c5fd`; light polarity cycles through `#090909`, `#0a6e65`, `#9a5504`, `#a8245b`, `#6034b2`, `#1f6e3d`, `#2553a8`.

### Neutral
- **Dark Surfaces**: **Panel Dark** (`#0d0d0d`) frames flat chrome (center bar, search bar, commit drawer, floating toolbar, minimap, verdict cards, desktop open card); **Sunk Dark** (`#151515`) marks hover rows, command clusters, and folded group nodes; **Code Dark** (`#0a0a0a`) grounds source and CLI blocks; arrival flashes pulse briefly from `#2e2e2e`.
- **Dark Inks & Hairlines**: **Muted Dark Ink** (`#b8b8b8`) carries descriptions, downstream dashed paths, and middleware strokes; **Faint Dark Ink** (`#8c8c8c`) sets group headers, line numbers, cluster captions, and placeholders; **Default Edge Dark** (`#737373`) draws rest-state graph edges; **Hairline Dark** (`rgba(255, 255, 255, 0.17)`) divides panes and rows; **Strong Hairline Dark** (`rgba(255, 255, 255, 0.42)`) frames interactive controls, graph nodes, and scrollbars; **Lattice Dark** (`rgba(255, 255, 255, 0.08)`) dots the `24px` canvas grid.
- **Light Surfaces, Inks & Hairlines**: **Panel Light** (`#f7f7f7`), **Sunk Light** (`#ebebeb`), **Code Light** (`#fafafa`), arrival flash (`#d8d8d8`), **Muted Light Ink** (`#3d3d3d`, with `#4a4a4a` for downstream and middleware strokes), **Faint Light Ink** (`#595959`), **Default Edge Light** (`#707070`), **Hairline Light** (`rgba(0, 0, 0, 0.15)`), **Strong Hairline Light** (`rgba(0, 0, 0, 0.42)`), and **Lattice Light** (`rgba(0, 0, 0, 0.09)`).
- **Monochrome Syntax Ladder**: Source blocks eschew rainbow syntax themes in favor of a pure luminance ladder—keywords (`#ffffff` dark / `#090909` light, weight `600`), numbers (`#ececec` / `#1f1f1f`), types (`#e6e6e6` / `#141414`), strings (`#d4d4d4` / `#2e2e2e`), macros (`#cfcfcf` / `#3b3b3b`), attributes (`#a6a6a6` / `#4f4f4f`), and italic comments (`#8a8a8a` / `#636363`).

### Named Rules
**The Pure Monochrome Field Rule.** Every neutral surface, ink, hairline, and syntax token has zero hue saturation (`C = 0` in OKLCH). Color appears solely as a surgical engineering signal—diff state, verdict severity, cross-boundary edges, and `6px` crate pips—never for decorative chrome or brand wash.

**The Negative-Inversion Selection Rule.** Active selection never tints a surface with a pastel wash; it flips polarity into a solid high-contrast plate (Lumin Ink `#f4f4f4` with Void Ground `#070707` ink in dark mode; Carbon Ink `#090909` with Lumin Ground `#ffffff` ink in light mode) across command rows, tabs, segmented controls, tree rows, and graph nodes.

**The Full-Frame Polarity Rule.** Toggling INVERT swaps the entire frame—including dot lattice, syntax luminance ladder, semantic hues, and canvas-rendered graphs—between dark Void and light Lumin with zero layout shift and full contrast parity.

## Typography

**Body Font:** IBM Plex Sans KR (with Pretendard, Malgun Gothic, Apple SD Gothic Neo, Noto Sans KR, system-ui, sans-serif fallback)
**Label/Mono Font:** JetBrains Mono (with ui-monospace, SFMono-Regular, Menlo, Consolas, monospace fallback; Latin weights `400`–`600` base64-inlined into offline packed HTML builds with zero external font requests)

**Character:** Compact, tabular engineering typography that pairs crisp Korean UI prose with clinical monospace identifiers. Repo Atlas deliberately omits oversized hero display typography so dense call graphs and source code retain visual dominance.

### Hierarchy
- **Headline** (`600`, `18px`, `line-height: 1.5`, `-0.015em`, balanced wrap): Commit impact view primary heading in UI sans.
- **Title** (`600`, `15.5px`, `line-height: 1.5`, `-0.01em`): Right inspector selected function symbol in JetBrains Mono; paired with `16px` (`600`, tabular) verdict counters and `15px` (`600`) verdict banner headings.
- **Subheading / Command Identity** (`600`, `13.5px` viewer command heading / `13px` desktop uppercase wordmark at `+0.06em` / `12.5px` viewer uppercase wordmark at `+0.06em`): Active endpoint identity and application brand titles in JetBrains Mono.
- **Body** (`400`, `13.5px`, `line-height: 1.5` in the viewer; `14px`, `line-height: 1.6` on the desktop open screen): Korean explanations, function summaries (`68ch`–`72ch` max measure), impact footnotes, and onboarding copy.
- **Code & Symbols** (`400`–`500`, `12px` code blocks at `line-height: 1.62` and graph node labels; `12.5px` weight `500` tree/search symbols and desktop buttons): Monospace source lines with `42px` right-aligned line-number gutter, symbol links, and endpoint paths using tabular numerals.
- **Label** (`500`–`600`, `11px`, `line-height: 1.4`, `+0.05em` to `+0.06em` tracking, tabular numerals): Group headers, top-bar stats, utility buttons, segmented controls, floating toolbar labels, table headers, and semantic marker chips (`10px`–`10.5px` on compact graph cluster titles, hop numbers, and node diff marks).

### Named Rules
**The Telemetry Monospace Rule.** Every code symbol, commit hash, numeric count, verb tag, toolbar control, and section label is set in JetBrains Mono with tabular numerals (`tabular-nums`) so columns, hop counts, and diff counters align vertically without horizontal jitter.

**The Flat Hierarchy Rule.** Type sizes stay compressed between `11px` and `18px` (`1.64x` total span) with no hero display scale; structural prominence comes from weight (`600`), tracking (`+0.06em` on chrome labels), and polarity inversion rather than oversized headings.

## Layout

Repo Atlas uses a locked-viewport, canvas-first 3-pane architecture on desktop (`min-width: 1101px`) with an exact vertical frame budget and a compact `4px`–`24px` spacing rhythm (`4px`, `6px`, `8px`, `12px`, `16px`, `24px`):

- **Top Utility Bar (`44px` minimum height, `6px 12px` padding)**: Single horizontal monochrome rail holding the 5-bar vector brand mark (`18px × 14px`) + repository identity + optional mock pill + repository stats on the left, centered search box (`flex: 1 1 260px`, `max-width: 520px`), and right-aligned commit-history drawer toggle, `KO / EN` language switch, and `INVERT` polarity switch (`gap: 6px`).
- **Collapsible Commit History Drawer**: Hidden by default to protect canvas area; expands directly beneath the top bar (`8px 12px 10px` padding) with a horizontally scrollable timeline of `216px`–`270px` commit cards linked by a `1px` rail (`2px` solid primary ink across the active comparison range).
- **3-Pane Workspace Grid (`264px | minmax(0, 1fr) | 380px`)**: Left barcode command rail (`10px` padding), center view stage containing a `40px` unified identity + tab bar over the active view (`그래프 지도`, `영향 범위`, `호출 트리`, or dynamic `상태 차트`), and right code/diff inspector (`12px 14px` padding). Above `1100px`, each pane scrolls independently inside a `100%` viewport height grid.
- **Graph Canvas Stage**: Fills remaining center height (`min-height: 460px` desktop) over a `24px × 24px` radial `1px` dot lattice, with a centered bottom floating toolbar (`bottom: 14px`), an expandable legend popover (`bottom: 52px`, `max-width: 560px`), and a `168px × 110px` bottom-right minimap (`right: 12px`, `bottom: 56px`).
- **Desktop Open Screen**: Centered single-column container (`width: min(560px, 100%)`) on a `24px`-padded full-viewport `24px` dot lattice, combining a `12px 18px` monochrome header bar (`REPO ATLAS` + `KO / EN` + `INVERT`) with a `24px 22px 26px` body stack for file picking, drag-and-drop, and direct path entry.
- **Responsive Breakpoints**:
  - `max-width: 1100px`: Hides top-bar stats, narrows command rail to `240px`, drops the code inspector full-width below (`border-top: 1px solid`), and sizes the graph canvas to `70vh` (`min-height: 400px`).
  - `max-width: 960px`: Hides the `168px × 110px` minimap and compact inline impact chip to prevent center bar crowding.
  - `max-width: 760px`: Wraps the top bar with a full-width search bar on row 2, hides the mock pill and `INVERT` text label (keeping icon-only toggle), stacks all panes single-column with a `156px` max-height scrollable command catalog, `clamp(320px, 54vh, 460px)` graph stage, wrapping bottom floating toolbar (`bottom: 8px`, dividers removed, legend raised to `bottom: 88px`), `2×2` verdict metric grid, and `26px` tree summary/code indentation.

## Elevation & Depth

Repo Atlas is strictly flat—there are zero drop shadows, zero outer glows, zero blur or backdrop filters, and zero decorative gradients anywhere in the viewer or desktop shell. Depth and layering are articulated purely through three tonal surface steps, two hairline weights, explicit z-index planes, and optical contrast dimming:

- **Tonal Plane Hierarchy**: Ground (`#070707` dark / `#ffffff` light) holds the primary canvas and pane backdrops; Panel (`#0d0d0d` / `#f7f7f7`) elevates structural bars, cards, popovers, the floating toolbar, minimap, and the desktop open frame; Sunk (`#151515` / `#ebebeb`) marks hover feedback, command clusters, and collapsed group nodes; Code (`#0a0a0a` / `#fafafa`) creates a quiet, slightly deeper reading plane for source code.
- **Two-Weight Hairline System**: Subtle hairlines (`rgba(255, 255, 255, 0.17)` dark / `rgba(0, 0, 0, 0.15)` light) separate fixed structural panes, table rows, and list items; Strong hairlines (`rgba(255, 255, 255, 0.42)` dark / `rgba(0, 0, 0, 0.42)` light) outline interactive controls, floating toolbars, popovers, minimaps, verdict frames, and rest-state graph nodes.
- **Stacked Overlay Planes**: Minimap (`z-index: 10`), bottom floating canvas toolbar (`z-index: 12`), legend popover (`z-index: 14`), and search suggestion/result popovers (`z-index: 30`) sit crisply over the lattice using opaque Panel fill and `1px` Strong Hairline borders.
- **Optical Focus Dimming**: Selecting a function on the graph drops unrelated nodes, edges, and arrowheads to `0.15` opacity over `120ms linear` (instantaneous above `150` nodes), lifting upstream callers to solid `2.4px` primary ink and downstream callees to dashed `1.8px` muted ink.

### Named Rules
**The Zero-Shadow Plane Rule.** The entire system uses zero drop shadows, zero blur filters, and zero ambient glows. Depth is strictly encoded by three tonal surface steps, two-weight `1px` hairlines, and `0.15` background dimming on inactive graph elements.

## Shapes

Form language is architectural and square-cut, establishing a clear geometric boundary between interface chrome and interactive graph entities:

- **Razor-Square Interface Chrome (`0px` radius)**: Every HTML button, input, tab, segmented control, chip, badge, card, popover, minimap frame, timeline dot (`9px × 9px` square), crate pip (`6px × 6px` square), and scrollbar thumb (`6px` wide) uses sharp `0px` corners with `1px` solid hairlines. Dashed `1px` borders (`border-style: dashed`) are reserved exclusively for drop targets, scale/empty notices, and folded/library graph indicators.
- **Precision Node Radius (`2px` radius)**: Interactive call-graph nodes (`30px` height for functions/crates/more; `34px` height for commands/groups) and state-chart state boxes are the sole elements given a micro `2px` corner radius, subtly separating interactive topology objects from `0px` surrounding regions, cluster boxes, diff marks (`30px × 15px`), and transition labels.
- **Vector Telemetry Marks**: The brand mark is a `18px × 14px` five-bar asymmetric barcode (`2px`, `1px`, `3px`, `1px`, `2px` bars); the polarity icon is a `13px × 13px` half-filled square; command density meters (`28px × 10px`, `8` vertical bars) and search relevance gauges (`64px × 10px`, `16` vertical bars) use crisp rectangular SVG bars with zero rounding.
- **Edge Stroke Grammar**: Solid `1.25px` lines mark direct calls, `2.4px` solid primary ink marks active upstream paths, `1.8px` dashed (`5 3`) marks active downstream paths, and distinct dash cadences encode boundary types—middleware (`2 3`), dynamic/virtual (`5 3`), channel (`6 3`), task spawn (`7 3 2 3`), and network (`9 4`).

## Components

Every component is tactile, high-contrast, and compact—relying on `1px` crisp framing and instantaneous negative-inversion state flips.

### Buttons
Crisp hairline controls that snap into inverted solid plates when active or hovered on primary submissions.
- **Shape:** Strictly square corners (`0px` radius) with `1px` hairline borders.
- **Primary Action (Desktop Open CTA):** Solid inverted plate (`#f4f4f4` fill with `#070707` ink in dark mode; `#090909` with `#ffffff` in light mode), `34px` height, `0 18px` padding, JetBrains Mono `12.5px` weight `600`; dims to `0.88` opacity on hover.
- **Top-Bar Utility & Polarity Controls:** `28px` height (`26px` on desktop open), `0 9px` padding, Panel fill (`#0d0d0d` / `#f7f7f7`), Strong Hairline border, JetBrains Mono `11px` weight `500`. Border sharpens to primary ink on hover; pressed or expanded states flip into a full negative-inversion plate. The commit-range toggle prefixes a `6px × 6px` verdict status square.
- **Segmented Controls (Floating Canvas Toolbar & Tree Depth):** Joined `26px`-tall buttons overlapped by `-1px` horizontal margins so shared hairlines never double-thick; `0 8px` padding, Ground fill with Muted ink at rest, Sunk fill on hover, and full negative-inversion plate (`z-index: 2`) when pressed.
- **Keyboard Focus:** Consistent `1.5px solid` primary ink outline with `2px` offset across all interactive buttons.

### Chips
Compact, single-height (`1px 6px` padding) monospace markers compressed into three strict semantic primitives—never rounded pill soup.
- **Verb Tag:** `min-width: 42px` centered plate with Strong Hairline border and primary ink (`11px`, weight `600`, `line-height: 1.4`); inherits inverted ink and border when inside an active command row.
- **Boundary Edge Tag:** `1px` bordered `11px` monospace tag colored strictly by boundary type—network (`#4fd1c5` / `#0a6e65`), channel/task (`#f2b544` / `#9a5504`), dynamic/virtual (`#c4b5fd` / `#6034b2`), and middleware (`#b8b8b8` / `#4a4a4a`).
- **Diff & Verdict Chips:** `1px` current-color border with subtle soft tint background (`#09241b` / `#261b07` / `#2b0d0b` dark; `#e3f5ee` / `#fbf1df` / `#fce8e6` light) for `추가`, `수정`, `삭제`, and PR test verdicts (`선택 실행`, `범위 넓힘`, `전체 실행`).
- **Crate Pip Chip:** Borderless inline monospace label led by a sharp `6px × 6px` colored crate square.

### Cards / Containers
Structured, zero-radius hairline frames organized by internal grid dividers rather than shadows.
- **Corner Style:** Square corners (`0px` radius).
- **Background:** Panel (`#0d0d0d` dark / `#f7f7f7` light), switching to Ground (`#070707` / `#ffffff`) for nested code fields or desktop drop zones.
- **Shadow Strategy:** None; relies strictly on `1px` Strong Hairline outer frames and `1px` subtle internal hairlines.
- **Verdict & Impact Containers:** Verdict card stacks a `12px 14px` top summary bar above a 4-column hairline-divided metric strip (`10px 14px` per cell, collapsing to `2×2` below `760px`). Impact command rows use a 3-column grid (`minmax(0, 250px) | 56px | minmax(0, 1fr)`) with `9px 10px` padding.
- **Desktop Open Container:** `min(560px, 100%)` framed Panel card with a `12px 18px` Ground header bar and `24px 22px 26px` body housing a `1px dashed` drop zone (`16px 14px`).

### Inputs / Fields
Joined hairline boxes where focus brightens the enclosing stroke instead of glowing.
- **Style:** `0px` corners, `1px` Strong Hairline outer border, Panel fill in the viewer (`5px 10px` search input; `6px 8px` full-width catalog filter) and Ground fill on the desktop path form (`8px 10px` input). Placeholders use Faint ink (`#8c8c8c` dark / `#595959` light) at `opacity: 1`.
- **Joined Action Button:** Search and desktop path forms embed a flush right submit button separated by a `1px` subtle left divider (`0 12px` viewer, `0 14px` desktop) that flips into a solid inverted plate on hover.
- **Focus & Error:** Container border snaps to primary ink (`#f4f4f4` / `#090909`) via focus-within while inner input outline is suppressed to prevent double borders. Error statuses render in Signal Del ink on Signal Del Tint fill with a `1px` Signal Del border (`10px 12px` desktop; `12px 14px` viewer load banner).

### Navigation
Minimal horizontal view switching paired with a high-density left command rail.
- **Center Bar View Tabs:** Inline monospace tab list (`영향 범위`, `그래프 지도`, `호출 트리`, plus dynamic `상태 차트`) aligned right inside the `40px` center bar (`gap: 4px`, `4px 10px` padding per tab). Rest tabs sit borderless in Muted ink, reveal a `1px` subtle hairline on hover, and invert into a solid high-contrast plate (`weight: 600`) when selected.
- **Barcode Command Rail:** Left `264px` pane (`240px` at `<= 1100px`) grouping commands under `11px` uppercase monospace group headers with right-aligned tabular counts. Each row uses a 3-column grid (verb tag, endpoint path, `28px × 10px` 8-bar SVG density gauge) over a truncated metadata line and optional impact badge; hover fills Sunk (`#151515` / `#ebebeb`) and current selection flips the entire row—including its verb border, text, impact badge, and barcode bars—into negative inversion.

### Floating Canvas Toolbar
Anchored `14px` above the bottom center of the dot-lattice graph stage (`8px` on mobile), framed in Panel fill with a `1px` Strong Hairline border (`4px 6px` padding, `gap: 5px`). Houses four control groups separated by `1px × 16px` hairline dividers: graph scope segmented switch (`이 커맨드` / `전체 저장소`), path-emphasis checkbox toggle (`경로 강조`), zoom/navigation segment (`−`, `+`, `맞춤`, `선택`), and expandable legend popover button (`범례`).

### Call-Graph Nodes & Code Inspector
- **Call-Graph Nodes (`30px` function / `34px` command height, `2px` radius):** Drawn identically in SVG and cached 2D Canvas via live computed-style probing. Each function node carries a `2px` left crate bar, optional `10.5px` hop distance, `12px` JetBrains Mono symbol, and optional `30px × 15px` top-right `0px`-radius diff badge (`추가` / `수정` / `삭제`). Selection flips the entire node box and text into negative inversion; hover thickens the stroke to `1.6px` primary ink; keyboard focus thickens it to `2.5px`.
- **Code & Diff Inspector (`380px` desktop right pane):** Hairline-separated sections (`14px 0` padding) starting with a `15.5px` symbol heading, file path, crate pip, optional diff block (`Code` background, `42px` right-aligned line gutter, `+`/`−` margin markers on tinted add/remove lines), tabular command kinship grid (`촌수`), clickable shortest-path trail chips, collapsible caller/callee link lists, and full syntax-highlighted source block.

## Do's and Don'ts

Concrete visual guardrails grounded in the built viewer and desktop open screen.

### Do:
- **Do** keep every neutral surface, ink, border, and syntax token strictly achromatic (`C = 0` in OKLCH) across both dark Void (`#070707`) and inverted light Lumin (`#ffffff`) polarities.
- **Do** signal active selection through full negative-inversion plates (`#f4f4f4` fill with `#070707` ink in dark mode; `#090909` fill with `#ffffff` ink in light mode) rather than tinted accent backgrounds.
- **Do** enforce `0px` square corners on all HTML chrome, controls, chips, cards, and popovers, reserving `2px` corner radius exclusively for interactive SVG/Canvas graph and state-chart nodes.
- **Do** set all symbols, hashes, numeric counts, verb tags, and toolbar controls in JetBrains Mono with `tabular-nums`, and keep Latin font assets self-contained offline.
- **Do** preserve flat elevation with two-weight `1px` hairlines (`rgba(255, 255, 255, 0.17)` / `0.42` dark; `rgba(0, 0, 0, 0.15)` / `0.42` light) and `0.15` graph focus dimming.
- **Do** verify every new token and component in both dark and `INVERT` light modes and ensure dynamic canvas styles respond cleanly to polarity toggles.
- **Do** keep transitions at or below `120ms linear` (except the `1.2s ease-out` tree jump flash) and disable all transitions and animations under `prefers-reduced-motion: reduce` and large graphs (`> 150` nodes).

### Don't:
- **Don't** introduce drop shadows, ambient glows, backdrop blurs, or decorative gradients anywhere in the viewer or desktop open screen.
- **Don't** tint neutral surfaces or chrome with SaaS blue-gray hues or decorative brand colors.
- **Don't** round HTML buttons, search bars, badges, cards, or floating toolbars into pill shapes (`border-radius > 0px`).
- **Don't** spend semantic hues (`#38d399`, `#f2b544`, `#f26457`, `#4fd1c5`, `#c4b5fd` and their light counterparts) on decorative chrome; reserve them strictly for diff status, test verdicts, cross-boundary edges, errors, and crate pips.
- **Don't** add oversized display headings (`> 18px`), stacked secondary header bars, or redundant summary badges that steal height from the graph canvas and source inspector.
- **Don't** leave external network font, icon, or image URLs in packed offline HTML artifacts—inline all SVG geometry and bundled font data locally.
