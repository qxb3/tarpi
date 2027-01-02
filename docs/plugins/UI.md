# UI extension model

Plugins draw cells into a compositor over every built-in screen and modal without
changing host layout except through measured slots. The generated list of built-in
screens, modals, slots, and anchors is [reference/surfaces.md](reference/surfaces.md).

- **Surfaces** — `SurfaceRequest` actions `render`, `measure`, `event`, `open`, `close`;
  responses carry cell ops (`Text`, `Clear`, `SetCell`), hit regions, cursor, redraw,
  slot size, and close/result.
- **Layers** — anchored rectangles in bands `Overlay`, `Hud`, `PluginModal`, `Tooltip`,
  ordered by band, `z_index`, plugin id, then registration order, with optional clip.
- **Anchors** — `Screen`, `Content`, `ChatViewport`, `Title`, `Status`, `Composer`,
  `Menu`, `Modal{id}`, `ScreenId{id}`, `Message{index}`, `AfterMessage{index}`,
  `MessageLine{index,line}`, `BeforeComposer`, `AfterComposer`, `ScrollIndicator`,
  `Absolute{x,y}`, and `Relative{base,dx,dy}`. Missing anchors resolve as `found=false`
  and layers are skipped.
- **Slots** — plugins register slots and implement `measure` (rows or cols) plus render.
  Host reserves space from measurements only; draw passes cannot alter layout. On the
  chat screen, `status.left` and `status.right` reserve columns at the ends of the
  status row so built-in scroll, status, and token text stays beside them;
  `title.left` slots render after the chat path on the title row.
- **Custom screens/modals** — registered by id, opened via `ui.open_screen` /
  `ui.open_modal`; input is delivered to the top plugin modal first, then host, then
  bubble hooks. Cursor and hit regions are owned by the top active surface.
- **Effects** — `ui.status`, `ui.redraw`, `ui.effect` (clear, clipboard, mouse mode,
  raw bytes, image placement), and theme token overrides (`accent`, `fg`, `muted`, etc.).
- **Widgets** — the SDK provides list/selection, text input, buttons, tabs, paged log,
  and scroll-area state helpers with headless event tests.

`/plugins` is always drawn and handled by the host and ignores plugin layers/modals/input.
