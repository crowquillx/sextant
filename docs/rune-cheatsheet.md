# Rune API cheat sheet

Source checkout: `ref/rune` (`crates/rune` core, `crates/rune-kit` components, `examples/`).
Signatures are copied from source. "DOES NOT EXIST" means I looked and it is not there.
Paths below are relative to `ref/rune/`. Apps depend on `rune` only (it re-exports rune-core,
rune-edit, rune-motion, rune-media); `rune-kit` and `rune-notify` are separate crates.

Default `rune` features include `dbus` (needed for Linux tray and the Wayland GlobalShortcuts
portal), `x11`, `accessibility`, `png`, `svg`, `audio-decode`. Headless CLI flags are always in
debug builds; release needs `features = ["tooling"]`.

Model: `fn view(s: &S, cx: &mut Cx<S>) -> El` is a plain function rebuilt per commit; handlers
get `&mut S` (and `&mut Tx` for per-handler requests). Keys (`.key("..")`) identify elements for
layout reads, focus, anchoring, scripts and tests.

Literal-constructed structs (use `..X::new(..)` / `..Default::default()`): `AppSpec`,
`OverlaySpec`, `OverlayOptions`, `WindowOptions`, `WindowSpec`, `RunOptions`, `TextStyle`,
`ScrollSpec`, `Env`, `PaletteSeed`.

---

## 1. `El` builders

Sources: `crates/rune/src/el.rs`, `el/layout.rs`, `el/layout/spacing.rs`, `el/layout/pointer.rs`,
`el/visuals/paint.rs`, `el/visuals/interaction.rs`, `el/motion.rs`, `el/text.rs`, `el/handlers.rs`,
`el/focus.rs`, `el/scroll.rs`, `el/virtual_rows.rs`, `el/anchor.rs`, `el/help.rs`, `el/a11y.rs`,
`el/layout_watch.rs`, `input/canvas_input.rs`, `input/cursor.rs`.

### Constructors (all `rune::x`)

```rust
pub fn text(content: impl Into<String>) -> El
pub fn row() -> El            pub fn col() -> El          pub fn el() -> El
pub fn spacer() -> El         // flex-grow filler
pub fn hairline(c: Color) -> El
pub fn rule(width: f32, c: Color) -> El
pub fn rich(content: impl Into<String>, spans: Vec<Span>) -> El
pub fn icon(i: &'static Icon, size: f32) -> El
pub fn canvas(shape: Shape) -> El
pub fn canvas_with(build: impl Fn([f32; 2], f32) -> Shape + 'static) -> El
// also: text_input, auto_grow, edit_access, grid, effect, memo, region
```

Layout defaults (Taffy flexbox): display flex, position relative, **flex-shrink 0**, border-box.
`col()` is a column; `row()`, `el()`, `text()` are rows.

- **No `image()` constructor.** Use `el().pixels(&Pixels)` / `.pixels_fit(&Pixels, SurfaceFit)`.
- **No `.when(..)` / `.maybe(..)`.** Use `let mut e = ..; if c { e = e.child(..) }` or
  `push_child(&mut self, child: El) -> &mut Self`. Every setter also has a
  `set_x(&mut self, ..) -> &mut Self` twin.

### Identity and children

`key(self, key: impl Into<String>)`, `child(self, child: El)`,
`children(self, children: impl IntoIterator<Item = El>)`, `push_child`, `extend_children`,
`data<T: Any + Send + Sync>(value: T)`, `test_id(..)`.

### Size, flex, spacing, position

| Group | Methods |
|---|---|
| Size | `w(f32)` `h(f32)` `size(w, h)` `w_full()` `h_full()` `w_frac(f32)` `h_frac(f32)` `w_fit()` `h_fit()` `min_w` `max_w` `min_h` `max_h` `aspect_ratio(f32)` `aspect_fit(f32)` |
| Flex | `grow(g: f32)` (flex: g 1 0), `shrink()`, `shrink_by(f32)`, `flex_wrap()` |
| Padding | `padding(p)` `px` `py` `pt` `pb` `pl` `pr` |
| Margin | `mx` `my` `mt` `mb` `ml` `mr` — **no all-sides `margin()`** |
| Gap | `gap(g)`, `gaps(row, column)` |
| Align | `center()` (both axes), `center_y()`, `justify_start/center/end/between/around/evenly()`, `items_start/end/center/stretch()`, `self_start/center/end/stretch/auto()` — **no `center_x()`** (use `justify_center()` on a row / `items_center()` on a col) |
| Position | `absolute(left, top)`, `pin(left: Option<f32>, top: Option<f32>, right: Option<f32>, bottom: Option<f32>)`, `sticky_top(inset)`, `sticky_bottom`, `sticky_left` |
| Grid | `equal_columns(n)`, `auto_fit_columns(min_width)`, `auto_fill_columns`, `grid_columns(&[GridTrack])`, `grid_place(col, cols, row, rows)`, `grid_cell(column)` |
| Anchored | `anchored(self, key: impl Into<String>, side: Side, align: Align, gap: f32)`, `anchored_fit(..)`, `anchored_in(boundary_key)`, `anchored_margin(margin)`, `above(key, gutter)` |

### Paint

`fill(c)`, `radius(r)`, `corners([f32; 4])`, `continuous_corners()`, `border(width, c)`,
`border_sides([f32; 4], c)`, `border_gradient(width, top, bottom)`, `border_dash(dash, gap)`,
`shadow(y, blur, color)`, `box_shadow(s: Shadow)`, `gradient(top, bottom)`,
`linear_gradient(angle: f32, stops: impl AsRef<[(f32, Color)]>)`, `radial_gradient(..)`,
`conic_gradient(..)`, `outline(width, offset, color)`, `opacity(o)`, `layer_opacity(alpha)`,
`blur(sigma)`, `backdrop_blur(sigma)`, `brightness(f)`, `dim(alpha)`, `clip_rounded(radius)`,
`clip_corners([f32; 4])`, `clip_soft(fade)`, `clip_fade(l, t, r, b)`, `system_material(SystemMaterial)`.

```rust
pub struct Shadow { pub x: f32, pub y: f32, pub blur: f32, pub spread: f32, pub color: Color, pub inset: bool }
```

Transforms: `scale(k)`, `rotate(radians)`, `origin(x, y)`, `offset(x, y)`, `raise()`, `paint_order(i16)`.

Hover/press visuals (no state needed): `hover(c)`, `press(c)`, `hover_fill(c)`, `press_fill(c)`,
`hover_border(c)`, `press_border(c)`, `hover_brightness(f)`, `press_brightness(f)`,
`press_scale(scale)`, `press_offset(x, y)`, `hover_group()` + `group_opacity(rest, hovered)` /
`group_color(c)` / `group_fill(c)` / `group_border(c)` on descendants.

`cursor(cursor: Cursor)` — `Cursor::{Default, Pointer, Text, Grab, Grabbing, NotAllowed, Move,
AllScroll, ResizeColumn, ResizeRow, ResizeEw, ResizeNs, ResizeNwse, ResizeNesw, Alias, Copy, ..}`.

Window chrome: `window_drag()`, `no_window_drag()`, `window_resize(edge: ResizeEdge)`.

### Text

`font(s: TextStyle)`, `color(c)`, `align(a: Align)`, `align_y(a)`, `text_case(TextCase)`, `wrap()`,
`nowrap()`, `wrap_anywhere()`, `truncate()`, `truncate_middle()`, `truncate_head()`,
`truncate_fade()`, `max_lines(lines: usize)`, `single_line()`, `selectable(on: bool)`,
`text_shadow(dx, dy, blur, color)`, `text_gradient(Gradient)`, `spans(impl Into<Vec<Span>>)`,
`live_text(&LiveText)`, `link(Link)`, `on_link<S>(f: impl Fn(&mut S, &str, &mut Tx))`.

**No El-level `.mono()`, `.weight()`, `.size(font_px)`.** Build a `TextStyle` (section 6):

```rust
const BIG: TextStyle = TextStyle::new(28.0, 700.0).lh(32.0);
text("12:04").font(BIG.mono()).color(t.text)
```

### Pointer handlers

```rust
pub fn on_press<S: 'static>(self, f: impl Fn(&mut S) + 'static) -> Self
pub fn on_press_tx<S: 'static>(mut self, f: impl Fn(&mut S, &mut Tx) + 'static) -> Self
pub fn on_drag<S: 'static>(mut self, f: impl Fn(&mut S, &mut Drag, &mut Tx) + 'static) -> Self
pub fn on_pointer_move_local<S: 'static>(mut self, f: impl Fn(&mut S, PointerEvent, &mut Tx) + 'static) -> Self
pub fn on_wheel<S: 'static>(mut self, f: impl Fn(&mut S, WheelEvent, &mut Tx) -> bool + 'static) -> Self
```

Also: `on_press_tx_any(f: impl Fn(&mut Tx))`, `on_background_press(_tx)`, `on_double_press(_tx)`,
`on_middle_press<S>(f: impl Fn(&mut S, &mut Tx))`,
`on_secondary_press<S>(f: impl Fn(&mut S, PointerPress, &mut Tx))`,
`on_secondary_press_local<S>(f: impl Fn(&mut S, PointerEvent, &mut Tx))`, `press_on_down()`,
`drag_threshold(points)`, `on_pointer_move<S>(f: impl Fn(&mut S, PointerPress))`,
`on_hover<S>(f: impl Fn(&mut S))`, `on_hover_change<S>(f: impl Fn(&mut S, bool, &mut Tx))`,
`hover_delays(enter: Duration, leave: Duration)`, `pointer_buttons(..)`,
`on_button<S>(f: impl Fn(&mut S, PointerButton, &mut Tx) -> bool)`, `on_magnify`,
`on_window_focus<S>(f: impl Fn(&mut S, bool, &mut Tx))`, `on_paste<S>(f: impl Fn(&mut S, &str, &mut Tx))`.

- `hit()` marks an element as a hit region with no handler. **Required for
  `OverlayInput::Regions`**: only `hit()`/handler elements intercept the pointer.
- **No `on_scroll`.** There is `on_wheel` (return true to consume) and
  `on_scroll_offset(f: impl Fn(ScrollPos) + 'static)`.

```rust
pub struct Drag { pub phase: Phase /* Down, Move, Up */, pub x, pub y, pub w, pub h, pub start_x, pub start_y, pub dx, pub dy, pub data: f32, .. }
// methods: cancelled(), escaped(), window_point(), screen_point(), press_mods()
pub struct PointerPress { pub x: f32, pub y: f32, .. }
pub struct PointerEvent { pub x, pub y, pub w, pub h, pub window_x, pub window_y: f32, pub pressing: bool, .. }
pub struct WheelEvent { pub dx: f32, pub dy: f32, pub x: f32, pub y: f32, pub mods: Mods, pub phase: GesturePhase, pub momentum: bool, .. }
```

### Focus and keys

```rust
pub fn on_key<S: 'static>(mut self, f: impl Fn(&mut S, &crate::KeyEvent, &mut Tx) -> bool + 'static) -> Self
pub fn on_key_preview<S: 'static>(/* same */)      // outermost-first, before on_key
pub fn key_layer<S: 'static>(mut self, f: impl Fn(&mut S, &crate::KeyEvent, &mut Tx) -> bool + 'static) -> Self
pub fn on_escape<S: 'static>(mut self, f: impl Fn(&mut S, &mut Tx) + 'static) -> Self
```

Also `on_key_any`, `on_key_up`, `key_layer_up`, `focusable(enabled: bool)`, `focus_on_press()`,
`tab_index(order: i32)`, `focus_group()`, `autofocus()`, `focus_ring(width, offset, color)`,
`no_focus_ring()`, `on_focus_change<S>(f: impl Fn(&mut S, bool, &mut Tx))`,
`on_focus_within_change`, `on_focus_lost<S>(f: impl Fn(&mut S, &mut Tx))`, `default_button()`,
`press_on_return()`, `modal<S>(click_outside: bool, dismiss: impl Fn(&mut S))`,
`modal_tx<S>(click_outside: bool, dismiss: impl Fn(&mut S, &mut Tx))`, `modal_trap()`,
`focus_return(trigger)`.

Key routing order: IME -> `App::on_key_capture` -> `El::key_layer` -> `on_key_preview`
(outermost first) -> `on_key` (innermost; skipped while a text field has focus) -> default button
-> field `on_input_key`, `on_escape` -> unfocused `App`/`AppSpec::on_key` -> built-in focus nav ->
TextEdit editor -> focused `on_key` -> selectable copy -> viewport paging.

```rust
// crates/rune-edit/src/keys.rs
pub struct KeyEvent { pub key: Key, pub mods: Mods }
pub struct Mods { pub shift: bool, pub cmd: bool /* Cmd on mac, Ctrl elsewhere */, pub alt: bool, pub ctrl: bool, pub logo: bool }
enum Key { Text(String), Enter, Backspace, Delete, Left, Right, Up, Down, Home, End, PageUp, PageDown,
           Escape, Tab, Command(char) /* char typed with Cmd/Ctrl, lowercased */, Function(u8),
           Modifier { modifier: Modifier, pressed: bool }, PrintScreen, ContextMenu, Media(..), .. }

fn key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    match ev.key { Key::Escape => { hide(s); true } Key::Command('w') => { tx.close_window(); true } _ => false }
}
```

### Scroll and virtual lists

```rust
pub struct ScrollSpec { pub stick_bottom: bool }          // Default = plain vertical
impl ScrollSpec { pub const fn stick_bottom() -> Self }
pub fn scroll(mut self, spec: ScrollSpec) -> Self          // also scroll_x(), scroll_xy()
pub fn virtual_rows<S: 'static>(self, count: usize, estimated_row_height: f32,
    key: impl for<'a> Fn(&'a S, usize) -> Cow<'a, str> + 'static,
    build: impl Fn(&S, usize) -> El + 'static) -> Self
```

`scroll_edge_fade(width)`, `scroll_fade(ScrollFade)`, `on_at_bottom<S>(f: impl Fn(&mut S, bool))`,
`wheel_scrolls(key)`, `virtualize(estimated_row_height)`.

```rust
col().grow(1.0).min_h(0.0).scroll(ScrollSpec::default())
    .growth(GrowthSpec::default())
    .virtual_rows(1_000, 24.0, |_: &State, i| format!("row-{i}").into(), |s: &State, i| el().h(24.0))
```

Gotcha: a scroll view only scrolls if an ancestor bounds its height (`.h(..)`/`.h_full()`) and
every intermediate column has `.min_h(0.0)`.

### Tooltips, a11y, lifecycle, motion

- Tooltip: `help(text)`, `help_when_truncated(text)`, `help_keys(keys)`, `help_side(Side)`,
  `help_delay(secs: f64)`, `help_open(bool)`, `help_anchor(key)`.
- A11y: `role(&'static str)`, `label(impl Into<String>)`, `disabled(bool)`, `checked(bool)`,
  `expanded(bool)`, `a11y_hidden()`.
- Lifecycle: `on_mount<S>(f: impl Fn(&mut S, &mut Tx))`, `on_visible<S>(f: impl Fn(&mut S, bool, &mut Tx))`,
  `on_layout<S>(f: impl Fn(&mut S, [f32; 4]))`, `on_layout_tx`, `on_screen_layout<S>(..)`.
- Motion: `motion(s: Spring)`, `transition(t: Transition)`,
  `transition_motion(enter: impl Into<Anim>, exit: impl Into<Anim>)`, `animate_layout()`,
  `offset_motion(..)`, `opacity_motion(..)`, `frame_motion(..)`, `enter_delay(seconds)`,
  `matched(id)`, `hover_motion(enter, exit)`, `press_motion(down, up)`, `looping(LoopSpec)`,
  `sequence(Sequence)`. `Spring::new(duration, bounce)`; `Anim::INSTANT`.
- Live (no commit): `live_opacity/live_offset/live_scale/live_rotation/live_fill/live_rect/
  live_w_frac/live_h_frac(value: impl Into<Binding<..>>)`; `Live::new(v)`, `.set(v) -> bool`,
  `.get()`, `.smooth(Spring)`; `LiveText::new/set/get`.

---

## 2. `text_input` and `TextEdit`

Sources: `crates/rune/src/el/input.rs`, `crates/rune-edit/src/lib.rs`, `el/tx/focus.rs`.

```rust
pub fn text_input(edit: &TextEdit, style: TextStyle) -> El
pub fn auto_grow(field: El, min_lines: usize, max_lines: usize) -> El
pub fn edit_access<S, F: for<'a> Fn(&'a mut S) -> &'a mut TextEdit>(f: F) -> F   // closures capturing an index

pub fn on_edit<S: 'static>(mut self, f: impl for<'a> Fn(&'a mut S) -> &'a mut TextEdit + 'static) -> Self
pub fn on_submit<S: 'static>(mut self, f: impl Fn(&mut S, &mut Tx) + 'static) -> Self
pub fn on_input_change<S: 'static>(mut self, f: impl Fn(&mut S, &mut Tx) + 'static) -> Self
pub fn placeholder(mut self, s: impl Into<String>, c: Color) -> Self
```

Multi-line by default: plain Return submits (`on_submit`, else the default button), Shift+Return
inserts a newline. Use `.single_line()` for one line. **`on_edit` is mandatory** (it is how the
field gets `&mut TextEdit`).

Other field methods: `on_input_key<S>(f: impl Fn(&mut S, &KeyEvent, &mut Tx) -> bool)`,
`on_input_selection`, `on_input_paste<S>(f: impl Fn(&mut S, &ClipboardContent, &mut Tx) -> bool)`,
`placeholder_font(TextStyle)`, `caret(caret: Color, selection: Color)`, `caret_color`,
`selection_color`, `max_len(n: usize)`, `secure()`, `revealed(bool)`,
`return_inserts_newline(bool)`, `reveal_caret_on_focus(bool)`, `input_mode(mode: InputMode)`
(virtual-keyboard hint only, does not filter), `autofill(Autofill)`, `spellcheck(bool)`,
`read_only(bool)`, `without_field_menu()`.

- **No El `on_change`** — it is `on_input_change` (kit `TextInput` has `.on_change`).

```rust
pub struct TextEdit { pub text: String, pub anchor: usize, pub focus: usize, pub focused: bool, .. }
TextEdit::new(text: impl Into<String>)
// replace_text(text), clear(), insert(&str), set_caret(byte), set_selection(anchor, focus),
// range() -> (usize, usize), selected() -> &str, is_pristine(), set_max_len(Option<usize>), secure()
```

Recipes:

- Focus programmatically: set `edit.focused = true` in the model
  (`let mut query = TextEdit::new(""); query.focused = true;` — launcher example), or
  `tx.focus("field-key", false)` / `tx.focus_when_shown(key, ring)`; `tx.blur()` to drop focus.
- Select all on focus: no dedicated helper. Do
  `s.field.set_selection(0, s.field.text.len())` in the model (e.g. inside `on_focus_change`, or
  when you show the overlay). `tx.select_all_text(key)` is for `selectable` text, not fields.
- Numeric-only: no core filter. Either reject in `on_input_key` (return true to swallow non-digit
  `Key::Text`), sanitize in `on_input_change`, or use rune-kit `NumberField` (section 5).

```rust
// examples/background
el().key("note-field").w_full().h(32.0).px(space::S2).radius(radius::MD).fill(t.card).border(1.0, t.card_border).center_y()
    .child(text_input(&s.note, type_::BODY).key("note").label("Note").single_line().color(t.text)
        .placeholder("Type here", t.text_secondary)
        .on_edit(|s: &mut Background| &mut s.note)
        .on_submit(|s: &mut Background, _tx| s.commit()))
```

---

## 3. App, `Cx`, `Tx`, windows, tray, shortcuts

Sources: `crates/rune/src/tooling.rs` (AppSpec, run fns), `app.rs`, `app/{run,options,hooks,handle,requests}.rs`,
`runtime/cx.rs`, `el/tx.rs` + `el/tx/*.rs`, `shortcuts/mod.rs`, `tray.rs`, `window/spec.rs`,
`window/spec/options.rs`, `window/handle.rs`. Examples: `examples/background`, `examples/launcher`,
`examples/overlay-lab`, `examples/glass-panel`.

### AppSpec and running

```rust
pub struct AppSpec<S: 'static> {
    pub title: &'static str, pub size: (f32, f32), pub min_size: Option<(f32, f32)>, // None: 420x400
    pub init: fn() -> S, pub view: fn(&S, &mut Cx<S>) -> El,
    pub scenes: &'static [(&'static str, fn(&mut S))],
    pub fonts: &'static [&'static [u8]], pub families: (&'static str, &'static str), // ("Inter","ui-monospace")
    pub setup: Option<fn(&mut S, Waker)>,
    pub poll: Option<fn(&mut S, f64, &mut Tx) -> bool>,       // (state, clock_secs, tx) -> visible state changed?
    pub on_key: Option<fn(&mut S, &KeyEvent, &mut Tx) -> bool>,
}
pub fn new(title: &'static str, size: (f32, f32), init: fn() -> S, view: fn(&S, &mut Cx<S>) -> El) -> Self
pub type Waker = std::sync::Arc<dyn Fn() + Send + Sync>;

pub fn run<S: 'static>(spec: AppSpec<S>)
pub fn run_windows<I: IntoIterator<Item: Into<crate::AnyWindowSpec>>>(factory: impl FnOnce(&[crate::Display]) -> I + 'static)
pub fn run_windows_with<I: IntoIterator<Item: Into<crate::AnyWindowSpec>>>(options: crate::RunOptions, factory: impl FnOnce(&[crate::Display]) -> I + 'static)
pub struct RunOptions { pub accessory: bool }   // macOS only (no dock icon)
```

Also `run_windows_with_args(options, args, factory)`, `try_run_windows_with(..) -> Result<(), String>`,
`rune::tooling::{is_headless, extra_args, set_app_id}`.

Background data pattern: `setup` stores the `Waker`; a worker writes shared state then calls
`waker()`; `poll` drains it and returns true only if visible state changed. Or skip `poll` and
use `AppHandle::update` / `OverlayHandle::update` from the worker.

### `App<S>` builders

`App::new(spec: AppSpec<S>)`, `init(f: impl FnOnce() -> S + 'static)`,
`args(argv: impl IntoIterator<Item = String>)`, `windowless()` (start with no window;
`AppHandle::open`/`activate` shows it; implies `keep_running`), `keep_running()`,
`release_gpu_when_closed()`, `run(self)`, `try_run(self) -> Result<(), String>`,
`handle(&self) -> AppHandle<S>`.

```rust
pub fn overlay<T: 'static>(&mut self, spec: impl Into<crate::ConfiguredOverlay<T>>, state: T) -> crate::overlay::OverlayHandle<T>
pub fn window<T: 'static>(&mut self, spec: crate::WindowSpec<T>) -> (AppHandle<T>, crate::WindowHandle)
pub fn shared_window(&mut self, spec: crate::SharedWindowSpec<S>) -> crate::WindowHandle
pub fn on_ready(mut self, f: impl FnMut(&crate::WindowHandle) + 'static) -> Self   // after first frame; skipped headless
```

Hooks (all `fn` pointers unless noted): `on_window(impl FnMut(&WindowHandle))`,
`on_close(fn(&mut S, &mut Tx))`, `on_close_request(fn(&mut S, &mut Tx) -> CloseResponse)`,
`on_quit(fn(&mut S, &mut Tx))`, `on_quit_request(.. -> QuitResponse)`,
`on_focus(fn(&mut S, bool, &mut Tx))`, `on_visibility(fn(&mut S, bool, &mut Tx))`,
`on_reopen(fn(&mut S, bool, &mut Tx) -> bool)`, `on_open_url(fn(&mut S, &str, &mut Tx))`,
`on_key_capture(fn(&mut S, &KeyEvent, &mut Tx) -> bool)`,
`on_popup_menu(fn(&mut S, PopupMenuRequest, &mut Tx))`, `in_window_popup_menus(bool)`.
Options: `window_options(WindowOptions)`, `configured_options(ConfiguredWindowOptions)`,
`chrome(Chrome)`, `titlebar(Titlebar)`, `fit_content_height()`, `app_id(id)`, `open_inactive()`,
`accessory()`, `color_scheme(ColorScheme)`, `window_backdrop(WindowBackdrop)`, `modifier_keys()`,
`exclude_from_capture(bool)`, `single_instance_dbus(enabled: bool)`, `allow_unmodified_shortcuts()`.

**DOES NOT EXIST:** `App::tray(..)` (use `rune::Tray::new`), `App::single_instance(..)` (use the
free fn `rune::single_instance(id: &str) -> bool` before opening anything; false means another
instance took the launch, so return from `main`; `rune::release_instance()`), `App::shortcuts(..)`
(the builders are `global_shortcut*`).

### `AppHandle<S>` (Clone, any thread)

`wake()`, `open()` (create + show + activate), `show()` (no focus), `hide()`, `focus()`,
`activate(token: impl Into<String>)` (Wayland activation token), `close()`, `minimize()`, `quit()`,
`relaunch()`, `is_visible() -> bool`, `window_error() -> Option<String>`,
`set_position((i32, i32))`, `place(DisplayTarget, OverlayPlacement)` (not on Wayland),
`set_color_scheme(..)`, `open_shared_window(spec) -> WindowHandle`.

```rust
pub fn update(&self, f: impl FnOnce(&mut S, &mut Tx) + Send + 'static)
pub fn update_if(&self, f: impl FnOnce(&mut S, &mut Tx) -> bool + Send + 'static)   // false = no redraw
pub fn overlay<T: 'static, C: Into<crate::ConfiguredOverlay<T>>>(&self, build: impl FnOnce() -> (C, T) + Send + 'static) -> crate::overlay::OverlayHandle<T>  // create an overlay at runtime
```

### Global shortcuts (`shortcuts/mod.rs`, `shortcuts/parse.rs`)

```rust
// App<S> builders
pub fn global_shortcut(self, accelerator: &str, handler: fn(&mut S, &mut crate::Tx)) -> Self
pub fn global_shortcut_named(self, accelerator: &str, id: impl Into<String>, description: impl Into<String>, handler: fn(&mut S, &mut crate::Tx)) -> Self
pub fn global_shortcut_hold(self, accelerator: &str, handler: fn(&mut S, GlobalShortcutEvent, &mut crate::Tx)) -> Self
pub fn global_double_press(self, trigger: impl Into<DoublePress>, handler: fn(&mut S, &mut crate::Tx)) -> Self   // Unsupported on the Wayland portal
// AppHandle<S>
pub fn register_shortcut(&self, shortcut: Shortcut, handler: impl Fn(&mut S, &mut crate::Tx) + Send + Sync + 'static) -> Result<ShortcutId, ShortcutError>
pub fn register_shortcut_named(&self, shortcut: Shortcut, id: impl Into<String>, description: impl Into<String>, handler: ..) -> Result<ShortcutId, ShortcutError>
pub fn unregister_shortcut(&self, id: ShortcutId) -> Result<(), ShortcutError>
pub fn shortcut_owner(&self, shortcut: &Shortcut) -> Option<String>
pub fn take_shortcut_errors(&self) -> Vec<ShortcutError>      // errors from startup builders
pub enum ShortcutError { Conflict, Unsupported, InvalidAccelerator(String), NotRunning, UnknownId, PermissionDenied, Backend(String) }
```

- `Shortcut: FromStr`, e.g. `"ctrl+alt+space".parse::<Shortcut>()`. Aliases: cmd/command/logo/
  meta/win = super, option/opt = alt, `mod` = super on macOS and ctrl elsewhere. Keys like
  `space`, `f1`, `printscreen`, `plus`, `slash`. `Shortcut::keycaps() -> Vec<String>`, `Display`.
- Chords without ctrl/alt/super are rejected unless `App::allow_unmodified_shortcuts()`.
- Handlers have state type `S` of the App they were registered on. Reach overlays by keeping
  `OverlayHandle`s in `S`.
- `tx.activation_token() -> Option<&str>` inside a shortcut handler gives the Wayland activation
  token; forward it to `AppHandle::activate(token)` to raise a window.
- Wayland: all startup shortcuts bind in one GlobalShortcuts portal session; the `_named` id and
  description are shown in the consent dialog; the compositor may rebind them; runtime
  `register_shortcut` can block on consent (up to 2 min) — call it from a worker thread. Needs the
  `dbus` feature and a compositor/portal that implements GlobalShortcuts.

```rust
// examples/launcher
.global_shortcut("cmd+space", |s, _| { s.me.place(DisplayTarget::Primary, OverlayPlacement::Edge { .. }); s.me.show(); })
```

### Tray (`tray.rs`, `tray/icon.rs`) — standalone, not an App builder

```rust
TraySpec::new(id: impl Into<String>, title: impl Into<String>, icon: TrayIcon)
    .tooltip(..) .icon_name(name /* freedesktop theme name */) .menu(Vec<TrayItem>) .menu_on_primary_click(bool)
Tray::new(spec: TraySpec, on_event: impl Fn(TrayEvent) + Send + Sync + 'static) -> Result<Self, TrayError>
// Tray: set_menu(Vec<TrayItem>), set_tooltip(..), set_icon(TrayIcon) -> Result<(), TrayError>, set_icon_name(..),
//       set_title(..), rect() -> Option<[i32; 4]>, host_shown() -> Option<bool>.  Dropping it removes the icon.
#[non_exhaustive] enum TrayEvent { Activate { token: Option<String> }, MenuOpened, Menu(String), HostChanged(bool) }
TrayItem::action(id, label)  TrayItem::check(id, label, checked: bool)  TrayItem::submenu(label, items)  TrayItem::Separator
    .enabled(bool) .checked(bool) .key_equivalent(Shortcut)
TrayIcon::rgba(width: u32, height: u32, pixels: Vec<u8>)   TrayIcon::from_png(bytes: &[u8]) -> Result<Self, TrayError>
TrayIcon::from_png_resized(bytes, size_px: u32)   .template(bool)
enum TrayError { Unsupported, Backend(String) }
```

Linux: StatusNotifierItem over zbus on its own thread (needs `dbus` and a tray host; GNOME needs
an extension). The callback runs on the tray thread: hand work to `AppHandle`/`OverlayHandle`.

```rust
// adapted from examples/background; keep the Tray alive for the whole run
let tray_slot: Arc<Mutex<Option<Tray>>> = Default::default();
if !rune::tooling::is_headless() {
    let spec = TraySpec::new("dev.example.app", "My App", icon).tooltip("My App").menu(vec![
        TrayItem::action("open", "Settings"), TrayItem::Separator, TrayItem::action("quit", "Quit")]);
    match Tray::new(spec, move |event| match event {
        TrayEvent::Activate { token } => { if let Some(t) = token { tray_app.activate(t) } else { tray_app.open() } }
        TrayEvent::Menu(id) => match id.as_str() { "open" => tray_app.open(), "quit" => tray_app.quit(), _ => {} },
        _ => {}
    }) { Ok(t) => *tray_slot.lock().unwrap() = Some(t), Err(e) => eprintln!("tray unavailable: {e}") }
}
app.run(); drop(tray_slot.lock().unwrap().take());
```

### Windows

```rust
pub struct WindowSpec<S: 'static> { pub key: String, pub app: App<S>, pub options: WindowOptions, pub on_created: Option<Box<dyn FnOnce(crate::window::WindowHandle)>> }
WindowSpec::new(key: impl Into<String>, app: AppSpec<S>)      WindowSpec::from_app(key: impl Into<String>, app: App<S>)
// .map_app(f) .options(WindowOptions) .configured_options(..) .state(state: S) .on_created(impl FnOnce(WindowHandle)) .boxed() -> AnyWindowSpec
pub struct WindowOptions { pub transparent: bool, pub borderless: bool, pub click_through: bool, pub always_on_top: bool,
    pub visible: bool /* default true; false defers creation on Wayland until open()/show() */,
    pub position: Option<(i32, i32)> /* physical */, pub physical_size: Option<(u32, u32)>,
    pub min_size: Option<(f32, f32)>, pub max_size: Option<(f32, f32)>, pub resizable: bool /* default true */ }
pub struct Display { pub id: Option<DisplayId>, pub name: Option<String>, pub position: (i32, i32), pub size: (u32, u32), pub scale: f64, pub primary: bool }
// Display: work_area() -> ((i32,i32),(u32,u32)) (full display on Wayland), native_id(), wide_color()
pub fn open_window<S: 'static>(spec: WindowSpec<S>) -> crate::WindowHandle   // UI thread only (handler / update / on_ready); unique key
```

`WindowHandle`: `is_ready()`, `is_closed()`, `failure() -> Option<String>`, `key() -> &str`,
`scale()`, `display() -> Option<Display>`, `open()`, `show()`, `hide()`, `focus()`,
`activate(token)`, `close()`, `set_visible(bool)`, `raise() -> bool`, `set_always_on_top(bool)`,
`set_click_through(bool) -> Result<(), String>`, `set_position((i32, i32))`, `resize((f32, f32))`,
`center()`, `set_size_limits(min, max)`, `place(DisplayTarget, OverlayPlacement)`.

Opening a normal settings window later from a windowless tray/shortcut app, in order of idiom:

1. The primary app IS the settings window: `App::new(settings_spec).windowless()`, then
   `app.handle().open()` (or `.activate(token)`). Closing it keeps the process alive
   (`examples/background`).
2. `let (settings, win) = app.window(WindowSpec::new("settings", spec).options(WindowOptions { visible: false, ..Default::default() }));`
   then `settings.open()` later. Own state type `T`.
3. `rune::open_window(WindowSpec::new(..))` from a UI-thread handler.

Overlay-only skeleton (`examples/overlay-lab`, `examples/glass-panel`):

```rust
rune::run_windows_with(RunOptions { accessory: true }, |displays| {
    let mut app = App::new(spec()).windowless();
    let pill = app.overlay(OverlaySpec::new("pill", (220.0, 44.0), pill_view).options(..), PillState::default());
    let handle = app.handle();
    handle.update(move |s, _| s.pill = Some(pill));        // hand handles to the main state
    vec![WindowSpec::from_app("main", app)]
});
```

### `Cx<S>` (view-time reads; `runtime/cx.rs`, `cx/window.rs`, `layout_read.rs`)

`env() -> Env`, `system_dark() -> bool`, `system_reduced_motion()`, `system_text_scale() -> f32`,
`accent() -> Color`, `focus_color()`, `locale()`, `window_size() -> (f32, f32)`,
`window_key() -> Option<&str>`, `safe_area() -> [f32; 4]`, `zoom(k: f32)`, `foreground(color)`,
`focus_ring(width, offset, color)`, `press_cursor(Cursor)`, `reduced_motion(bool)`,
`layout(&self, key: &str) -> Option<[f32; 4]>`, `layout_size(&self, key: &str) -> Option<[f32; 2]>`,
`layout_with<T: PartialEq + 'static>(&self, key: &str, f: impl Fn([f32; 4]) -> T + 'static) -> Option<T>`,
`anchor_placement(key) -> Option<(Side, Align)>`, `caret(key) -> Option<[f32; 4]>`, `provide/provided`.
There is no clock, wake or focus control on `Cx`; those are on `Tx`.

### `Tx` (handler-time requests)

- Time: `clock() -> f64`, `wake_after(Duration)` (`Duration::ZERO` = next frame),
  `wake_at(due: f64)` (seconds on `Tx::clock`; `poll` then checks `clock >= due`),
  `wake_at_key(key: WakeKey, due)`, `cancel_wake(key)`, `request_poll()`.
- Motion for this commit: `instant()`, `animated()`, `motion(Spring)`, `settle()`.
- Focus: `focus(key: impl Into<String>, ring: bool)`, `focus_when_shown(key, ring)`, `blur()`,
  `focused() -> Option<&str>`, `text_focused() -> bool`, `focus_within(key) -> bool`,
  `mods() -> Mods`, `key_repeat()`.
- Window: `close_window()`, `quit()`, `minimize()`, `toggle_maximized()`, `set_title(..)`,
  `resize_window((f32, f32))`, `center_window()`, `focus_window(key)`, `window_visible()`,
  `window_key()`, `activation_token() -> Option<&str>`.
- Scroll: `scroll_into_view(key)`, `scroll_to_bottom(key)`, `scroll_to(key, x, y)`,
  `scroll_to_y(key, y)`, `scroll_page(key, pages: i32)`.
- Clipboard: `copy(&mut self, text: impl Into<String>)`, `copy_secret(text, clear_after: Duration)`,
  `read_clipboard<S: 'static>(&mut self, f: impl FnOnce(&mut S, &crate::ClipboardContent, &mut Tx) + 'static)`.
- OS: `open_url(&mut self, url: &str) -> Result<(), crate::open_url::OpenUrlError>`,
  `open_path(&mut self, path: impl AsRef<Path>) -> Result<(), OpenPathError>`, `reveal_path(path)`.
- Layout read: `read_layout<S>(key, f: impl FnOnce(&mut S, Option<[f32; 4]>, &mut Tx))`.
- Native popup menu:

```rust
pub fn popup_menu<S: 'static>(&mut self, menu: PopupMenu, anchor: impl Into<PopupAnchor>, on_pick: impl FnOnce(&mut S, Option<&str>, &mut Tx) + 'static)
let menu = PopupMenu::picker([("system", "System"), ("light", "Light"), ("dark", "Dark")], "system");
tx.popup_menu(menu, "theme-button", |s: &mut Settings, picked, _| { if let Some(id) = picked { s.theme = id.into(); } });
```

  On Linux there are no native popups: the request falls back to `App::on_popup_menu` /
  `ConfiguredOverlay::on_popup_menu`, which rune-kit's `Menu::from_popup_menu` can render.

---

## 4. Overlays

Sources: `crates/rune/src/overlay.rs`, `overlay/options.rs`, `overlay/configured.rs`,
`overlay/wayland_layer.rs`, `overlay/handle.rs`, `overlay/sizing.rs`. Example:
`examples/overlay-lab/src/main.rs`.

Each overlay has its own state type `T` and runtime, created with `App::overlay(spec, state)`
(hidden until `show()`), driven from any thread through `OverlayHandle<T>`.

```rust
pub enum ScreenEdge { #[default] Top, Bottom, Left, Right }
pub struct OverlaySpec<T: 'static> {
    pub name: &'static str,      // window title; on Wayland the layer-shell namespace
    pub size: (f32, f32), pub edge: ScreenEdge, pub margin: f32, pub align: Align /* Start|Center|End */, pub inset: f32,
    pub interactive: bool, pub view: fn(&T, &mut Cx<T>) -> El,   // root should have no fill (transparent surface)
}
OverlaySpec::new(name: &'static str, size: (f32, f32), view: fn(&T, &mut Cx<T>) -> El)  // Top, margin 0, Center, inset 0, interactive false
pub fn options(self, options: OverlayOptions) -> ConfiguredOverlay<T>     // also impl From<OverlaySpec<T>> for ConfiguredOverlay<T>

pub struct OverlayOptions {
    pub placement: Option<OverlayPlacement>,  // None = use spec edge/margin/align/inset
    pub display: DisplayTarget,               // Primary
    pub follow_pointer: bool,                 // unsupported on Wayland
    pub level: OverlayLevel,                  // Status
    pub exclude_from_capture: bool,           // unsupported on Linux
    pub keys: KeyPolicy,                      // None
    pub input: OverlayInput,                  // Legacy
    pub prewarm: bool, pub xwayland_input: bool, pub inhibit_idle: bool, pub inhibit_shortcuts: bool,
    pub release_keys_on_stall: bool,          // default true
}
pub enum DisplayTarget { #[default] Primary, UnderPointer, Id(DisplayId), Native(NativeDisplayId) }
pub enum OverlayPlacement {
    Edge { edge: ScreenEdge, margin: f32, align: Align, inset: f32 },
    Rect { x: f32, y: f32, width: f32, height: f32 },   // points from the selected display's top-left
    FullScreen,
    AtPointer { offset: (f32, f32) },
}
pub enum OverlayLevel { #[default] Status, AboveStatus, AboveOverlays }   // macOS window levels
pub enum KeyPolicy { #[default] None, OnDemand, Exclusive }
pub enum OverlayInput { #[default] Legacy /* spec.interactive ? All : None */, None, Regions /* only hit()/handler elements */, All }
pub enum WaylandLayer { Background, Bottom, Top, #[default] Overlay }
pub enum ExclusiveZone { #[default] Auto /* -1 for FullScreen, 0 otherwise */, None, Reserve(u32), Ignore }
pub enum ContentSizing { #[default] Fixed, Fit, FitHeight, FitWidth }
pub enum WaylandSurface { #[default] Layer, SessionLock }
pub enum Availability { Unknown, Available, Unavailable }
pub enum OverlaySupport { #[default] Unknown, Supported, Requested, Unsupported, Failed }
pub struct OverlayCapabilities { pub capture_exclusion, pub nonactivating_keys, pub global_pointer, pub placement,
    pub always_on_top, pub click_through, pub idle_inhibit, pub shortcuts_inhibit, pub outside: OverlaySupport }
pub struct OverlayCreated { pub window_number: Option<u32>, pub capabilities: OverlayCapabilities }
pub struct OutsideArea { pub holes: Vec<[f32; 4]>, pub bands: [f32; 4] /* top, right, bottom, left */ }
pub enum OutsideHoleFrame { #[default] Catcher, Overlay }
```

`OverlayLevel` is the macOS level. On Wayland the layer is chosen separately with
`.wayland_layer(..)` (default `WaylandLayer::Overlay`); I found no documented
`OverlayLevel` -> layer mapping, so set both explicitly.

### `ConfiguredOverlay<T>` builders

```rust
pub fn on_key(mut self, f: fn(&mut T, &crate::KeyEvent, &mut crate::Tx) -> bool) -> Self
pub fn on_focus(mut self, f: fn(&mut T, bool, &mut crate::Tx)) -> Self          // overlay gained/lost keys
pub fn poll(mut self, f: fn(&mut T, f64, &mut crate::Tx) -> bool) -> Self       // deadlines run while hidden too
pub fn setup(mut self, f: fn(&mut T, crate::Waker)) -> Self                     // not called headless
pub fn on_created(mut self, f: impl FnMut(OverlayCreated) + 'static) -> Self
pub fn on_availability(mut self, f: fn(&mut T, crate::Availability, &mut crate::Tx)) -> Self
pub fn sizing(mut self, sizing: crate::ContentSizing) -> Self
pub fn outside(mut self, namespace: impl Into<String>, on_press: fn(&mut T, crate::PointerButton, &mut crate::Tx)) -> Self
pub fn wayland_layer(mut self, layer: WaylandLayer) -> Self
pub fn exclusive_zone(mut self, zone: ExclusiveZone) -> Self
```

Also: `fit_content_height()`, `min_size((f32, f32))`, `max_size((f32, f32))`, `animate_reveal()`,
`span_edge(span: bool)`, `span_insets(start: f32, end: f32)`, `outside_all_outputs(all: bool)`,
`outside_layer(layer: WaylandLayer)`, `outside_hole_frame(frame: OutsideHoleFrame)`,
`wayland(surface: WaylandSurface)`, `modifier_keys()`, `media_keys()`,
`on_popup_menu(fn(&mut T, PopupMenuRequest, &mut Tx))`, `on_field_menu(..)`,
`in_window_popup_menus(bool)`, `window_backdrop(WindowBackdrop)`, `release_gpu_when_hidden()`,
`release_gpu_after(after: Duration)`, `vsync(bool)`, `renderer(kind: RendererKind)`,
`macos_level(isize)`. Public fields: `spec`, `options`, `on_key`, `on_created`.

### `OverlayHandle<T>` (Clone; any thread)

| Group | Methods |
|---|---|
| Visibility | `show()`, `hide()`, `close()`, `fade_in(Duration)` (macOS only), `fade_out(Duration)` (macOS/Windows), `after_hidden(f: impl FnOnce(&mut T, &mut Tx) + Send + 'static)`, `after_presented(f: impl FnOnce(&mut T, PresentedOutcome, &mut Tx) + Send + 'static)` |
| State | `update(f: impl FnOnce(&mut T, &mut Tx) + Send + 'static)`, `update_urgent(..)`, `update_if(f: impl FnOnce(&mut T, &mut Tx) -> bool + Send + 'static)` |
| Placement | `set_placement(Option<OverlayPlacement>)` (None restores spec edge), `set_display(DisplayTarget)`, `set_edge(ScreenEdge)`, `place(edge: ScreenEdge, margin: f32)`, `set_align(align: Align, inset: f32)`, `resize((f32, f32))`, `set_follow_pointer(bool)`, `refollow_pointer()` (Windows/X11) |
| Input | `set_input(OverlayInput)`, `request_keys()`, `release_keys()`, `set_xwayland_input(bool)`, `send_pointer(event: PointerInput)`, `screen_to_local((i32, i32)) -> Option<(f32, f32)>` (None on Wayland), `set_inhibit_shortcuts(bool)`, `inhibits_shortcuts()` |
| Wayland | `set_wayland_layer(WaylandLayer)`, `set_exclusive_zone(ExclusiveZone)`, `set_span_edge(bool)`, `set_span_insets(Option<(f32, f32)>)`, `set_outside(Option<OutsideArea>)`, `activation_token(reply: impl FnOnce(Option<String>) + Send + 'static)` |
| Query | `capabilities() -> OverlayCapabilities`, `availability() -> Availability`, `failure() -> Option<String>`, `surface_description() -> Option<String>`, `capture_exclusion() -> OverlaySupport`, `window_number() -> Option<u32>`, `surface_stats()`, `inhibits_idle()` |
| Misc | `set_exclude_from_capture(bool)`, `set_inhibit_idle(bool)`, `set_macos_level(isize)`, `set_window_backdrop(WindowBackdrop)` |

**No `is_shown()` / `is_visible()` on `OverlayHandle`.** Track visibility in your own state.

### Wayland behavior (from source comments)

- Backed by `zwlr_layer_shell_v1`; `OverlaySpec::name` is the namespace.
- **Hidden means destroyed.** The surface is recreated on each `show()`, `prewarm` cannot retain
  it, and non-retained overlays appear settled unless `.animate_reveal()`.
- Showing never takes focus. Keyboard needs `keys: KeyPolicy::OnDemand` (layer-shell v4: a click
  or `request_keys()` takes keys) or `KeyPolicy::Exclusive` (`request_keys()` sets exclusive
  interactivity; works on every layer-shell version; nothing else gets keys until
  `release_keys()`/`hide()`; a watchdog releases after about 2 s of stall unless
  `release_keys_on_stall: false`). `release_keys()` keeps the layer mapped and delivers blur.
- So for a text field in an overlay: set `keys`, `show()`, then `request_keys()`, and set
  `edit.focused = true` (or `tx.focus(key, false)`) in an `update`.
- `follow_pointer` is unsupported; there is no global pointer observation and no capture
  exclusion. `DisplayTarget::UnderPointer` uses the last output where a Rune surface saw pointer
  input, then the focused Rune window's output, then primary. `AtPointer` uses the last pointer
  position seen on a Rune surface on that output, else centers.
- `AppHandle::place` / `WindowHandle::place` do nothing for normal windows on Wayland.
- `OverlayPlacement::Edge` measures from full display bounds; `Display::work_area()` is the full
  display. Use `ExclusiveZone::Ignore` to sit over panels, `Reserve(px)` to reserve space.
- Content-sized layer surfaces hold the previous frame until the compositor confirms the size.
- Without layer-shell (GNOME): no-input overlays use an XWayland override-redirect window;
  pointer-taking ones only with `xwayland_input: true`; otherwise an undecorated transparent
  toplevel with `placement`/`always_on_top`/`click_through` reported `Unsupported`. Check
  `capabilities()` in `on_created`.

### Click outside closes

```rust
let card = app.overlay(
    OverlaySpec::new("my-card", (360.0, 240.0), view)
        .options(OverlayOptions { keys: KeyPolicy::OnDemand, input: OverlayInput::All, ..Default::default() })
        .outside("my-card-outside", |s: &mut Card, _button, _tx| s.request_hide())
        .outside_hole_frame(OutsideHoleFrame::Overlay),      // holes in overlay-local points
    Card::default());
card.set_outside(Some(OutsideArea { holes: vec![[0.0, 0.0, 360.0, 240.0]], bands: [0.0; 4] }));
```

- Works only when `capabilities().outside == OverlaySupport::Supported` (Wayland layer-shell plus
  wp_viewporter and single-pixel-buffer or wl_shm). Does nothing elsewhere.
- The area is retained across hide/show; `set_outside(None)` destroys the catchers.
  `.outside_layer(WaylandLayer::Top)` keeps other Overlay-layer surfaces clickable.
- Portable alternatives: a `FullScreen` overlay with `OverlayInput::All` whose root `on_press`
  hides; or hide in `.on_focus(|s, focused, _| ..)` when focus is lost.

### Snippets (`examples/overlay-lab`)

```rust
let picker = app.overlay(OverlaySpec::new("Rune picker", (680.0, 160.0), view).options(OverlayOptions {
        display: target, placement: Some(OverlayPlacement::FullScreen), level: OverlayLevel::AboveStatus,
        input: OverlayInput::All, keys: KeyPolicy::OnDemand, prewarm: true, ..Default::default() })
    .on_key(key).on_created(|c| eprintln!("{:?}", c.capabilities)), state);
picker.show(); picker.request_keys();

// content-sized
OverlaySpec::new("candidates", (0.0, 0.0), view).options(..).sizing(ContentSizing::Fit).max_size((420.0, 320.0))
// click-through HUD with clickable chips: input: OverlayInput::Regions, chips carry .hit() or on_press
// per display
let target = display.id.clone().map_or(DisplayTarget::Primary, DisplayTarget::Id);
// overlay state that needs its own handle
overlay.update({ let h = overlay.clone(); move |s, _| s.handle = Some(h) });
```

---

## 5. rune-kit

Sources: `crates/rune-kit/src/lib.rs` (exports), `tokens/{neutral,palette,glyphs,theme}.rs`,
`controls/*`, `containers/*`, `overlays/*`, `feedback.rs`, `chart/*`, `shell/tab_strip.rs`,
`scroll_bar.rs`, `markdown.rs`; examples in `crates/rune-kit/examples/` and `examples/kit-gallery`.
Features: `default = ["syntax"]`, plus `markdown`, `mermaid`, `math`, `serde`.

### Kit and root

```rust
Kit::neutral(dark: bool) -> Kit
Kit::from_palette(seed: PaletteSeed) -> Kit
Kit::from_palette_focus(seed: PaletteSeed, focus: PaletteFocus /* Blue | Accent | Ink */) -> Kit
pub struct PaletteSeed { pub bg: Color, pub fg: Color, pub accent: Color }
pub fn root(base: El, overlays: impl IntoIterator<Item = El>) -> El     // key "kit-root"
```

- `k.c` (`Palette`): `page, bg_base, bg_deep, bg_accent, text_base, text_muted, text_faint,
  text_accent, text_strong, text_weak, icon_base, icon_muted, border_muted, border_base,
  border_strong, border_focus, hover, pressed, scrim, surface_base, surface_raised,
  surface_float, success/warning/danger/info: StateColors { bg, fg, border, icon }`.
- `k.ty` (`Type`, all `TextStyle`): `ui, ui_medium, ui_compact, small, small_medium, body,
  body_medium, text_small, text_small_medium, text_xsmall, text_xsmall_medium, mono`.
- `k.radius`: `xs, sm, md, lg, xl`. Also `k.metrics`, `k.motion`, `k.elevation`, `k.glyph`, `k.dark`.
- Helpers: `k.scroll_bar(viewport: El) -> El`, `k.focus_ring(e, width, offset)`,
  `k.interactive(e)`, `k.elevate(e, &[Shadow])`.
- Conventions: plain controls end with `.build(&k) -> El`; popup controls end with
  `.build(&k, &mut layer) -> El` (returns the trigger; the popup goes into `layer`). Most have
  `.disabled(bool)`. `enum ControlSize { Mini, Small, Regular, Large, ExtraLarge }`.
  `Placement` has 12 variants: `Top/Bottom/Left/Right` each with `Start`/`End` suffix forms.

```rust
fn view(s: &State, _: &mut Cx<State>) -> El {
    let k = Kit::from_palette(PaletteSeed { bg: Color::BLACK, fg: Color::WHITE, accent: rune::color::hex("#e53935").unwrap() });
    let mut layer = Vec::new();
    let body = col().padding(24.0).gap(16.0).w_full().h_full().fill(k.c.page)
        .child(Button::new("Save").variant(ButtonVariant::Submit).on_press(|s: &mut State| s.save()).build(&k))
        .child(Select::new("model", &MODELS).current(Some(&s.model)).open(s.open == Some("model"))
            .on_toggle(|s: &mut State| s.toggle("model")).on_close(|s: &mut State| s.open = None)
            .on_choose(|s: &mut State, v: &str, _: &mut Tx| s.model = v.into()).build(&k, &mut layer));
    rune_kit::root(body, layer)
}
```

### Icons

```rust
// crates/rune-text/src/icon.rs, re-exported as rune::Icon
pub struct Icon { pub name: &'static str, pub view: f32, pub body: &'static str }
pub const fn svg(name: &'static str, body: &'static str) -> Self     // body is a full <svg viewBox=..>; any aspect
```

Custom icon: square `0 0 view view` inner SVG elements using `currentColor` (tinted by `.color`):

```rust
pub static PIN: Icon = Icon { name: "app-pin", view: 16.0,
    body: r#"<path d="M5 6.5L8 9.5L11 6.5" stroke="currentColor" stroke-width="1" stroke-linecap="round"/>"# };
icon(&PIN, 16.0).color(k.c.icon_base)
```

A body with its own colors/gradients draws as full SVG in those colors. `name` must be unique
(atlas key). Needs the `svg` feature (default).

Built-ins are a small geometric set, not a catalog (`rune_kit::glyphs::*`,
`tokens/glyphs.rs`): `CHECK, CHECK_SMALL, CHEVRON_DOWN, CHEVRON_UP, CHEVRON_LEFT, CHEVRON_RIGHT,
CHEVRONS_LEFT, CHEVRONS_RIGHT, CARET_RIGHT, TRIANGLE_DOWN, TRIANGLE_RIGHT, CLOSE, COPY, SEARCH,
CIRCLE_X, CIRCLE_CHECK, LOCK, EYE, EYE_OFF, DASH, EYEDROPPER, MIC, KEYBOARD, CURSOR_TEXT,
ARROW_RIGHT, SPARKLE, STAR, STAR_FILLED, MINUS, PLUS, CLOCK, CALENDAR, FIT, INFO, WARNING, FOLDER,
FOLDER_OPEN, FILE, FILE_CODE, FILE_TEXT, FILE_IMAGE`. Themeable slots on `k.glyph`: `check,
check_small, chevron_down, chevron_up, caret_right, triangle_down, triangle_right, close, clear,
copy, search, lock, eye, eye_off, circle_x, dash`. Anything else (settings gear, trash, play,
pause...) you must supply as your own `Icon`.

### Controls

| Component | Signature chain |
|---|---|
| Button (`controls/actions.rs`) | `Button::new(label: impl Into<String>)` `.variant(ButtonVariant)` {Neutral, Danger, Warning, Outline, Contrast, Submit, Ghost, GhostMuted, GhostFaint, Loading} `.size(ButtonSize)` {Small, Normal, Large} `.control_size(ControlSize)` `.icon(&'static Icon)` `.leading(El)` `.trailing(El)` `.help(text)` `.shortcut(s)` `.show_shortcut()` `.pressed(bool)` `.on_press<S: 'static>(f: impl Fn(&mut S) + 'static)` `.on_press_tx<S>(f: impl Fn(&mut S, &mut Tx))` `.build(self, k: &Kit) -> El` |
| IconButton | `IconButton::new(i: &'static Icon)` / `::from_el(e: El)` `.variant(IconButtonVariant)` {Neutral, Danger, GhostDanger, Contrast, Submit, Ghost, GhostMuted} `.size` `.label(l)` `.help(text)` `.on_press(_tx)` `.build(k)` |
| Checkbox | `Checkbox::new(checked: bool)` `.label` `.hide_label()` `.description` `.indeterminate(bool)` `.on_toggle<S>(f: impl Fn(&mut S))` `.on_toggle_tx` `.build(k)` |
| Switch | `Switch::new(checked: bool)` `.label` `.hide_label()` `.description` `.control_size` `.on_toggle(_tx)` `.build(k)` |
| SegmentedControl | `SegmentedControl::new<S: AsRef<str>>(labels: &[S], selected: Option<usize>)` / `::icons_only(..)` `.label` `.width(Option<f32>)` `.fit()` `.icon(i, icon)` `.help(i, text)` `.as_tabs()` `.on_pick<S: 'static>(f: impl Fn(&mut S, usize, &mut Tx) + Clone + 'static)` `.build(k)` |
| TextInput (`controls/text_input/input.rs`) | `TextInput::new(edit: &TextEdit)` `.placeholder` `.label` `.description` `.large()` `.height(f32)` `.width(Option<f32>)` `.leading_icon(icon)` `.leading(El)` `.trailing(El)` `.plain()` `.copy_button()` `.clear_button()` `.invalid(bool)` `.read_only(bool)` `.secure()` `.on_edit<S>(f: impl for<'a> Fn(&'a mut S) -> &'a mut TextEdit + 'static)` `.on_change<S>(f: impl Fn(&mut S, &mut Tx))` `.on_submit<S>(f: impl Fn(&mut S, &mut Tx))` `.on_key<S>(f: impl Fn(&mut S, &KeyEvent, &mut Tx) -> bool)` `.build(k)` |
| Field (`controls/field.rs`) | `Field::new().label(l).info().prefix(p).suffix(s).error(e).error_opt(Option<..>).control(c: El).build(k)` |
| NumberField (`controls/number_field/mod.rs`) | `NumberField::new(state: &NumberFieldState)` `.min(f64)` `.max(f64)` `.range(RangeInclusive<f64>)` `.step(f64)` `.decimals(u8)` `.integer()` `.allow_empty(bool)` `.placeholder` `.prefix` `.suffix` `.stepper(bool)` `.scrub(bool)` `.autofocus()` `.on_edit<S>(..)` `.on_change<S: 'static>(self, f: impl Fn(&mut S, Option<f64>) + 'static)` `.on_change_tx` (see `examples/number_field.rs` for the state accessor and build) |
| Slider (`controls/slider.rs`) | `Slider::new(key: impl Into<String>, value: f32)` `.range(RangeInclusive<f32>)` `.step(f32)` `.label(l)` `.hide_label()` `.value_text(t)` `.width(f32)` `.fill()` `.on_change<S: 'static>(self, f: impl Fn(&mut S, f32, bool) + 'static)` `.on_change_tx` `.build(k)` |
| Keybind | `Keybind::new<S: AsRef<str>>(keys: &[S])` `.variant(KeybindVariant)` {Neutral, Ghost} `.keep_case()` `.build(k)` — e.g. `Keybind::new(&shortcut.keycaps())` |

ShortcutRecorder (`controls/shortcut_recorder.rs`, `crates/rune-headless/src/shortcut.rs`,
example `crates/rune-kit/examples/shortcut_recorder.rs`):

```rust
pub fn new(key: impl Into<String>, state: &ShortcutRecorderState,
    access: impl for<'a> Fn(&'a mut S) -> &'a mut ShortcutRecorderState + 'static) -> Self
pub fn on_change(mut self, change: impl Fn(&mut S, Option<&Shortcut>, &mut Tx) -> Result<(), ShortcutError> + 'static) -> Self
pub fn error_message(mut self, message: impl Fn(&ShortcutError, Option<&Shortcut>) -> String + 'static) -> Self
// .label(l) .allow_unmodified() .width(f32 /* default 240 */) .disabled(bool) .build(self, k: &Kit) -> El
ShortcutRecorderState::new(shortcut: Option<Shortcut>)   // Default = empty
// .shortcut() -> Option<&Shortcut>, is_recording(), error(), refused(), mark_unregistered(), begin(), cancel(), keycaps()
```

Click (or Enter/Space) records; Escape cancels; Backspace clears (`on_change` gets `None`).
`on_change` must register the new binding before releasing the old one; returning `Err` keeps
the old value and shows the message.

```rust
fn change(s: &mut State, next: Option<&Shortcut>, _: &mut Tx) -> Result<(), ShortcutError> {
    let handle = s.handle.as_ref().ok_or(ShortcutError::NotRunning)?;
    let new = next.map(|sc| handle.register_shortcut(sc.clone(), |s, _| s.toggle())).transpose()?;
    if let Some(old) = s.registration { handle.unregister_shortcut(old)?; }
    s.registration = new; Ok(())
}
ShortcutRecorder::new("shortcut", &s.recorder, |s: &mut State| &mut s.recorder).on_change(change).build(&k)
```

### Popups (all `.build(k, layer: &mut Vec<El>) -> El`)

| Component | Signature chain |
|---|---|
| Select (`overlays/select.rs`) | `Select::new<S: AsRef<str>>(key: impl Into<String>, options: &[S])` / `::grouped(key, &[(&str, &str)])` `.current(Option<&str>)` `.placeholder` `.label` `.width(f32)` `.fill()` `.menu_width` `.match_trigger_width()` `.open(bool)` `.placement(Placement)` `.on_toggle<S>(f: impl Fn(&mut S))` `.on_close<S>(f: impl Fn(&mut S))` `.on_choose<S: 'static>(f: impl Fn(&mut S, &str, &mut Tx) + Clone + 'static)` |
| Combobox (`overlays/combobox.rs`) | `Combobox::new(key: impl Into<String>, state: &ComboboxState, options: &[ComboboxOption], access: impl for<'a> Fn(&'a mut S) -> &'a mut ComboboxState + 'static)` `.label` `.current(Option<&str>)` `.placeholder` `.search_placeholder` `.empty_message` `.on_search_change(f: impl Fn(&mut S, &str, &mut Tx))` `.width(f32)` `.fill()` `.max_height(f32)` `.disabled(bool)` `.on_choose(choose: impl Fn(&mut S, &str, &mut Tx) + 'static)`; `ComboboxOption::new(id, label).detail(d).disabled(bool)`; `ComboboxState: Default`, `.is_open()`, `.search()` |
| Tooltip (`overlays/overlay.rs`) | `Tooltip::new(key).trigger(t: El).text(k: &Kit, s).label(s).appearance(TooltipAppearance)` {Compact, Standard, Large} `.open(bool).placement(Placement)`. Simpler: core `El::help(text)` |
| Popover (`overlays/popover_widget.rs`) | `Popover::new(key).trigger(El).anchor_key(key).at(x, y).padding(p).title(t).description(d).child(El).open(bool).placement(Placement).gutter(g).arrow(bool).width/min_width/max_width(f32).on_close<S>(f: impl Fn(&mut S) + Clone + 'static).on_close_tx(..)` |
| Menu (`overlays/menu/mod.rs`) | `Menu::new(key).label(l).trigger(El).item(MenuItem).separator().group_label(l).custom(row: El).open(bool).placement(p).min_width(w).at(x, y).on_close<S>(f: impl Fn(&mut S)).on_close_tx(..)`; `MenuItem::new(label).key(k).icon(i).shortcut(s).badge(b).description(d).danger(bool).checked(bool).submenu(entries: Vec<MenuEntry>, open: bool).on_select<S>(f: impl Fn(&mut S)).on_select_tx<S>(f: impl Fn(&mut S, &mut Tx))` |
| Context menu | `pub fn context_menu(key: impl Into<String>, trigger: El, point: Option<PointerPress>) -> Menu` (store the `PointerPress` from `on_secondary_press` in state; `Some` = open) |

Open/closed state lives in your model (`.open(bool)` + `on_toggle`/`on_close`).

### Feedback and containers

| Component | Signature chain |
|---|---|
| Badge (`containers/badge.rs`) | `Badge::new(label).variant(BadgeVariant)` {Neutral, Accent, Subtle, Warning, Danger, Success} `.icon(i).leading(el).mono().build(k)` |
| Divider | `Divider::horizontal().build(k)`, `Divider::vertical().build(k)` |
| Spinner / Loader (`feedback.rs`) | `Spinner::new().size(f32).color(Color).build(k)`; `Loader::new().size().color().fps().period().paused(bool).build(k)` |
| Progress | `Progress::new(value: Option<f32>).label(l).show_value().value_text(t).build(k)` (None = indeterminate); `ProgressCircle::new(value: f32).size().label().build(k)` |
| Card (`containers/card.rs`) | `Card::new().accent(Color).title(t, Option<&'static Icon>).description(d).action(El).child(El).build(k)` |
| Callout (`containers/callout.rs`) | `Callout::info()/warning()/danger()/success()/neutral().title(t).description(d).icon(i).hide_icon().child(El).action(El).closable().on_close<S>(..).build(k)` |
| Toast (`overlays/toast/mod.rs`) | `Toast::new(key, title).description(d).icon(k: &Kit, i).lead(El).child(El).width(f32).action<S>(..).on_close<S>(f: impl Fn(&mut S)).closable().build(k) -> El`; `ToastRegion::new().toast(t: El).pin(left, top, right, bottom: Option<f32>).gap(g).build(k)` pushed into `layer`. Timing/stacking state machine: `ToastStack*` in `overlays/toast/stack.rs` |
| TabStrip (`shell/tab_strip.rs`) | `TabStrip::new(key: impl Into<String>, orientation: TabOrientation)` {Horizontal, Vertical} `.tabs(impl IntoIterator<Item = TabItem<'a, S>>)` `.on_select(f: impl Fn(&mut S, &str, &mut Tx) + 'static)` `.on_close(..)` `.on_reorder(f: impl Fn(&mut S, TabReorder, &mut Tx))` `.trailing_action(El)`; `TabItem::new(id, title).icon(i).closable(bool).pinned(bool).subtitle(..)`. Heavy (browser-style); for simple tabs use `SegmentedControl::..as_tabs()`. Selected-tab setter and `build` args not verified: read the file |
| Table (`containers/table.rs`, `table/view.rs`) | `Table::new(get: impl Fn(&S) -> &TableState + 'static, get_mut: impl Fn(&mut S) -> &mut TableState + 'static, len: impl Fn(&S) -> usize + 'static, row_id: impl for<'a> Fn(&'a S, usize) -> Cow<'a, str> + 'static)` `.column(c: TableColumn)` `.cell(f: impl Fn(&S, usize, &str) -> Cell + 'static)` `.row(f: impl Fn(&S, usize, El) -> El)` `.on_sort(f: impl Fn(&mut S, &str, SortDir, &mut Tx))` `.on_select(f: impl Fn(&mut S, &str, &mut Tx))` `.on_open(..)` `.zebra(bool)` `.scroll_bar(bool)` `.build(mut self, s: &S, k: &Kit) -> El`; `TableColumn::new(id, title).width(w).flex(weight).min(w).max(w).align(a).sortable().resizable(bool)`; `Cell::text(t).mono().muted().color(c)` / `Cell::el(e)`; `TableState::new().key(k).multi_select(bool)`, `.sort()`, `.set_sort(col, dir)`, `.selected()`, `.select(id)` |
| Charts (`chart/line.rs`, `chart/bar.rs`) | `LineChart::new(key).label(l).labels(iter).series(name, values: impl Into<Vec<f32>>).series_colored(name, values, color).range(lo, hi).height(h).line_width(w).format(f: impl Fn(f32) -> String + 'static).hovered(Option<usize>).on_hover<S: 'static>(f: impl Fn(&mut S, Option<usize>) + 'static).build(k)`; `BarChart::new(key).label(l).bar(name, value).bars(iter of (name, f32)).horizontal().range(lo, hi).height(h).color(c).format(..).hovered(..).on_hover(..).build(k)` |
| Markdown (feature `markdown`) | `Markdown::new(src: impl Into<String>).style(MarkdownStyle).selectable(bool).streaming(bool).build(mut self, k: &Kit) -> El` |
| Scroll bars (`scroll_bar.rs`, `scroll_bar/style.rs`) | `use rune_kit::ScrollBar;` trait on `El`: `viewport.scroll_bar(&k)`, `.scroll_bar_styled(style: ScrollBarStyle)`, `.scroll_bars_xy(&k)`; or `k.scroll_bar(viewport)`. `ScrollBarStyle::from_kit(k)`, `::scroll_view(k)`, `::neutral(dark)`, `::native(thumb, thumb_hover)` then `.inside()`, `.gutter()`, `.thumb_only()`, `.thumb(c)`, `.thumb_hover(c)`, `.track(c)`, `.always_visible()`, `.track_inset(f32)` |

---

## 6. Colors and tokens

Sources: `crates/rune-core/src/color.rs`, `crates/rune-core/src/tok.rs`,
`crates/rune-motion/src/tokens.rs`.

```rust
pub struct Color { pub r: f32, pub g: f32, pub b: f32, pub a: f32 }   // LINEAR sRGB, straight alpha
Color::TRANSPARENT  Color::WHITE  Color::BLACK
// methods: alpha(self, a: f32) -> Color, mix(self, other, t), brightness(factor), luminance(), hex(self) -> String, p3(r, g, b)
rune::oklch(l, c, h) -> Color        rune::oklcha(l, c, h, a) -> Color
rune::color::hex(s: &str) -> Option<Color>     // "#rgb" | "#rrggbb" | "#rrggbbaa", sRGB converted to linear
```

- **No `Color::rgb()`, `Color::rgba()`, `Color::from_hex()`.** Use `rune::color::hex("#1e1e2e").unwrap()`
  (not `const`), `oklch`, or a struct literal with linear values:
  `const BLUE: Color = Color { r: 0.25, g: 0.55, b: 1.0, a: 1.0 };`
- Translucent: `Color::BLACK.alpha(0.4)`.

```rust
// rune::tok
pub mod space  { S1 = 4.0; S2 = 8.0; S3 = 12.0; S6 = 24.0 }        // only these four
pub mod radius { SM = 6.0; MD = 8.0; LG = 12.0 }
pub mod type_  { BODY = TextStyle::new(13.0, 400.0); LABEL = new(12.0, 500.0); SECTION = new(11.5, 600.0);
                 TITLE = new(13.0, 600.0); MONO_CAPTION = new(12.0, 500.0) }   // only these five
pub enum Family { Sans, Mono, Named(&'static str), SystemMono }
pub struct TextStyle { pub size: f32, pub weight: f32, pub family: Family, pub line_height: f32 /* 0 = 1.25 x size */,
    pub tracking: f32, pub variations: &'static str, pub features: &'static str, pub optical_size: OpticalSize, pub italic: bool }
impl TextStyle { pub const fn new(size: f32, weight: f32) -> TextStyle
    // const builders: italic(), mono(), family(Family), lh(line_height: f32), tracking(f32), features(&'static str)
    pub fn line_px(&self) -> f32 }
pub struct Theme { bg, card, card_border, text, text_secondary, separator, control_track, control_off,
    indicator, knob, hover, press, shadow, shadow_soft, edge, knob_shadow }   // all Color
pub fn theme(dark: bool) -> Theme
pub const ACCENT_NAMES: [&str; 6] = ["blue", "purple", "pink", "orange", "green", "graphite"];
pub fn accent(i: usize, dark: bool) -> Color
```

Typical: `let t = rune::tok::theme(cx.system_dark());` in `view`. Tabular digits:
`TextStyle::new(13.0, 500.0).features("tnum")` (feature string format per `tok.rs`; verify).

Motion tokens (`rune::tok::motion::*`, all `Spring::new(duration, bounce)`): `INSTANT (0.1)`,
`SNAP (0.25)`, `SETTLE (0.3)`, `GLIDE (0.32)`, `REFLOW (0.4)`, `MORPH (0.3, 0.16)`,
`POP (0.25, 0.15)`, `DRIFT (0.85)`, `CAMERA (1.2)`, each with an `_EXIT` twin (except CAMERA);
aliases `SNAPPY = QUICK = SNAP`, `DEFAULT = SETTLE`, `CALM = REFLOW`, `SMOOTH = GLIDE`,
`PLAYFUL = POP`, `SLOW = DRIFT`; `LEAD = Spring::new(0.2, 0.0)`.

---

## 7. Headless tooling

Sources: `crates/rune/src/tooling/flags.rs` (flag table), `tooling/script.rs` (JSON parser),
`tooling/headless.rs`, `playground/testing.rs` (`headless_runtime`), `runtime/api/*.rs`,
`crates/rune/README.md` ("Agent tooling"). Script examples: `examples/*/scripts/*.json`.

Any app run through `rune::run*` / `App::run` accepts these (debug builds; release needs the
`tooling` feature). No window is opened.

| Flag | Meaning (descriptions from `flags.rs`) |
|---|---|
| `--snap OUT.png` | render offscreen to a PNG at `--at` seconds |
| `--scene NAME` / `--list-scenes` | start from a named scene / print scene names and exit |
| `--at SECONDS` | virtual capture time in seconds, or `mark:NAME[+-S]` |
| `--settle` | settle layout callbacks before each captured frame |
| `--size WxH` | viewport size in points |
| `--scale N` | device scale factor (default 2) |
| `--theme dark\|light` | system appearance |
| `--tree OUT.json` | write the element tree with animated values as JSON; `--tree-at T1,T2,..` |
| `--script FILE.json` | replay timestamped input events headlessly |
| `--frames N --every K --strip OUT.png` | film strip of a script run |
| `--video OUT.mp4 [--keys] [--pointer]` | record a script run |
| `--crop x,y,w,h\|KEY` | crop pixel outputs to a key or rect (repeatable) |
| `--trace OUT.jsonl`, `--until-idle SECS` | trace / stop after idle |
| `--window KEY`, `--list-windows` | select / list window keys for headless tools |
| `--window-script FILE.json` | replay a script on the wall clock in a real window |
| `--realtime`, `--desktop`, `--html`, `--playground` | see `flags.rs` |

```sh
cargo run -- --list-scenes
cargo run -- --snap out.png --scene empty --size 620x520 --scale 2 --settle
cargo run -- --window settings --tree tree.json --settle
cargo run -- --script scripts/demo.json --at 1.2 --snap after.png
```

Scenes: `AppSpec { scenes: &[("empty", |s| s.items.clear()), ("busy", |s| ..)], ..AppSpec::new(..) }`.
Each is a `fn(&mut S)` applied to the initial state.

**Overlays in headless: not supported.** `App::overlay` doc: "Headless runs don't draw
overlays"; `configured.rs`: "Headless runs don't create overlays", and overlay `setup` is not
called. `--window KEY` selects `WindowSpec` keys (`"main"` for the primary), including windows
from `App::window` and `rune::open_window`; `--list-windows` with a single-window app prints just
`main`. (The README's "secondary window or overlay" wording is not backed by the source I read.)
To snapshot an overlay, either expose its view as a scene of a debug window (same
`fn view(&T, &mut Cx<T>)` wrapped in an `AppSpec<T>` selected by a CLI arg from
`rune::tooling::extra_args()`), or test it with `Runtime::new` below.

### Script JSON (`tooling/script.rs`)

Top level is an array of events or `{"events": [...]}` (optionally with `"displays"`). Each event
has `"t"` (seconds, 0..86400) and usually `"type"` (default `"tap"`). Targets are `"key"`
(element key) or `"x"`/`"y"`.

```json
{"events": [
  {"t": 0.10, "type": "tap", "key": "Dark", "hold": 0.03},
  {"t": 0.50, "type": "click", "key": "model-trigger"},
  {"t": 0.90, "type": "type", "text": "lis", "every": 0.12},
  {"t": 1.30, "type": "key", "name": "Down"},
  {"t": 1.60, "type": "key", "name": "Enter"},
  {"t": 1.90, "type": "shortcut", "chord": "cmd+space"},
  {"t": 2.20, "type": "drag", "key": "handle", "dx": 120, "dy": 0, "dur": 0.3},
  {"t": 2.60, "window": "settings"},
  {"t": 3.00, "type": "mark", "name": "end"}
]}
```

Event types: `tap`/`click`, `double-click`/`double-tap`/`triple-click`, `secondary-click`,
`move`, `down`, `up`, `secondary-down`, `secondary-up`, `drag` (`dx`,`dy` or a target key, `dur`),
`type` (`text`, `every`), `key`/`key-up` (`name`, optional `code`, `repeat`), `shortcut` (`chord`),
`mark` (`name`, usable in `--at mark:NAME`), `window`. Optional `"button"`:
`primary|secondary|middle|back|forward`. Field-style events (no `type`): `{"focus": bool}`
(window focus), `{"focus_key": "k", "ring": bool}`, `{"menu": "id"}`, `{"paste": "text"}`,
`{"open_url": ".."}`, `{"open_files": [..]}`, `{"physical": "ctrl+k"}`, `{"hold": "shift+alt"}`,
`{"close_request": true}`, `{"quit_request": true}`, `{"reopen": true}`, `{"power": "sleep"}`.
`shortcut` events are how a global shortcut handler fires headlessly (`examples/launcher/scripts/demo.json`).

### Tests

```rust
// crates/rune/src/playground/testing.rs
pub fn headless_runtime(self, size: (f32, f32), env: Env) -> Runtime<S>                 // on App<S>; on_ready skipped
pub fn headless_runtime_with_on_ready(self, size: (f32, f32), env: Env) -> Runtime<S>
// crates/rune/src/runtime.rs
pub fn new(state: S, view: fn(&S, &mut Cx<S>) -> El, viewport: (f32, f32), env: Env) -> Self   // Runtime<S>
pub struct Env { pub system_dark: bool, pub scale: f32 }      // Env::new(system_dark, scale); Default = (true, 1.0)
```

`Runtime<S>`: `pub state: S`, `frame(&mut self, dt: f64) -> bool` (call once to build; argument
used as a clock value in the repo's tests: `0.0`, `1.0 / 60.0`, `0.1`),
`find(&self, key: &str) -> Option<(f32, f32)>` (center point),
`click(&mut self, key: &str)`, `try_click(key) -> Result<(), ClickError>`,
`pointer_down(&mut self, x: f32, y: f32)`, `pointer_up(x, y)`, `pointer_move(x, y)`,
`key(&mut self, ev: KeyEvent)`, `wheel(x, y, dy)`, `update(|s, tx| ..)`, `window_focus(bool)`,
`set_viewport(viewport: (f32, f32), scale: f32)`, `settle_all()`, `elements() -> Vec<ElementInfo>`,
`element_at(x, y)`, `contains(key, x, y)`, `take_url_requests() -> Vec<String>`,
`with_window<R>(&mut self, key: &str, f: impl FnOnce(&mut Runtime<S>) -> R) -> Option<R>`,
`wake_deadline() -> Option<f64>`.

```rust
#[test]
fn toggles() {
    let app = App::new(AppSpec::new("T", (320.0, 200.0), State::default, view));
    let mut rt = app.headless_runtime((320.0, 200.0), Env::default());
    rt.frame(0.0);
    assert!(rt.find("toggle").is_some());
    rt.click("toggle");
    rt.frame(1.0 / 60.0);
    assert!(rt.state.on);
}
// Overlay views are plain fn(&T, &mut Cx<T>) -> El, so test them directly:
let mut rt = Runtime::new(PillState::default(), pill_view, (220.0, 44.0), Env::new(true, 2.0));
rt.frame(0.0);
```

---

## 8. Misc utilities

Sources: `crates/rune-core/src/{task,latest,time,dirs,prefs}.rs`, `crates/rune/src/credentials.rs`,
`crates/rune/src/open_url.rs`, `crates/rune-media/src/audio/clip/{mod,player}.rs`,
`crates/rune-notify/src/lib.rs`.

```rust
// rune::task — named OS threads, never block the UI thread
pub fn spawn(name: impl Into<String>, work: impl FnOnce() + Send + 'static) -> std::io::Result<()>
task::spawn_after(name, delay: Duration, work)      task::sleep(Duration)
task::serve<T: Send + 'static>(name, rx: Receiver<T>, each: impl FnMut(T) -> ControlFlow<()> + Send + 'static)

// rune::Latest<T> — latest-wins background request with optional debounce
Latest::new(waker: Waker)   .debounce(wait: Duration)   set_waker(waker)
pub fn request<K: Send + 'static>(&self, input: K, work: impl FnOnce(K) -> T + Send + 'static)
// request_if_changed(..), take(&self) -> Option<T> (call in poll), is_pending(), cancel()

// rune::time
time::now() -> Instant     time::system_now() -> SystemTime     LocalTime::at(epoch_ms: i64)

// rune::dirs / rune::prefs
AppDirs::new(app_id: &str) -> Option<AppDirs>   // .config() .data() .cache() .state() .logs() -> &Path
dirs::home() -> Option<PathBuf>
Prefs::open(app_id: &str) -> Prefs     Prefs::at(path)     Prefs::memory()
pub fn get<T: DeserializeOwned>(&self, key: &str) -> Option<T>
pub fn set<T: Serialize + ?Sized>(&mut self, key: &str, value: &T) -> Result<(), PrefsError>
// remove(key), contains(key)

// rune::credentials (OS keychain / Secret Service; memory store in headless runs)
Credentials::system() -> Self     Credentials::memory() -> Self     is_persistent() -> bool
pub fn write(&self, service: &str, account: &str, secret: &[u8]) -> Result<(), CredentialError>
pub fn read(&self, service: &str) -> Result<Option<Credential>, CredentialError>   // Credential: account() -> &str, secret() -> &[u8]
pub fn delete(&self, service: &str) -> Result<(), CredentialError>
```

- **Open a URL:** only `tx.open_url(url) -> Result<(), OpenUrlError>` (and `open_url_then`,
  `tx.open_path`, `tx.reveal_path`). **No free `rune::open_url` on desktop** (the one in
  `platform/web.rs` is wasm only). `file:` URLs are rejected (`UnsupportedScheme`); use
  `open_path`. From a non-UI thread: `handle.update(|_, tx| { let _ = tx.open_url(..); })`.
- **Clipboard:** `tx.copy(text)`, `tx.read_clipboard(..)`; module `rune::clipboard`.
- **Audio (short sound):** no one-line "play sound" helper. Use the clip player:

```rust
// rune::{AudioClip, AudioClipPlayer}
AudioClip::from_wav_bytes(bytes: &[u8]) -> Result<Self, AudioClipError>
AudioClip::decode(bytes: Vec<u8>) -> Result<Self, AudioClipError>          // feature audio-decode (default)
AudioClip::from_file(path: impl AsRef<Path>) -> Result<Self, AudioClipError>
AudioClip::from_pcm_f32(sample_rate: u32, channels: u16, samples: Vec<f32>) -> Result<Self, AudioClipError>
AudioClipPlayer::open(clip: AudioClip) -> Result<Self, AudioOutputError>
// player: play(), pause(), stop(), seek(Duration), set_looping(bool), set_volume(f32), set_muted(bool),
//         is_playing(), duration(), set_waker(Waker), take_events() -> Vec<AudioEvent>

let clip = AudioClip::from_wav_bytes(include_bytes!("../assets/ding.wav"))?;
let player = AudioClipPlayer::open(clip)?;     // keep it alive in state; open once, not per play
player.stop(); player.play();
```

  Headless runs switch audio to a silent backend automatically.
- **Notifications:** separate crate `rune-notify` (not re-exported by `rune`):

```rust
rune_notify::register(&Identity::new(id, name).icon(path)) -> Result<(), String>
rune_notify::available() -> bool
rune_notify::post(&Notification::new(id, title).body(b).action(id, label).sound(bool)) -> bool
rune_notify::on_click(f: impl Fn(Click) + Send + Sync + 'static)    // Click: action() -> Option<&str>, get(key), activation_token()
rune_notify::remove(ids: &[&str])
```

- **Single instance:** `if !rune::single_instance("dev.example.app") { return; }` at the top of
  `main`; `rune::release_instance()`.
- **Dialogs:** `rune::MessageDialog` (`crates/rune/src/message_dialog.rs`).

### Performance rules (repo `AGENTS.md`)

Start slow work from `on_ready` or a `task::spawn`, never in `init`/`view`; no file IO on the UI
thread; `poll` returns true only when visible state changed; use `tx.instant()` for state applied
right after launch; prefer `cx.layout_size` over `cx.layout`; long lists use `virtual_rows` and
`memo`.
