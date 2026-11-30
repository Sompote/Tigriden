use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, OnceLock};

use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::{viewport_to_point, TermMode};
use cosmic_text::{FontSystem, SwashCache, SyntaxSystem};
use slint::winit_030::WinitWindowAccessor;
use slint::{ComponentHandle, Image, ModelRc, SharedString, VecModel};

use crate::config::{self, Config, PersistedState};
use crate::editor::{EditorState, KeyOutcome};
use crate::session::{Session, TermHandle};
use crate::viewer::{self, ViewerState};
use crate::term::keys::{self, Mods};
use crate::term::render::TermRenderer;
use crate::term::{TermHooks, TermSession};
use crate::theme::{self, ThemeDef};
use crate::{AccentOption, MainWindow, PresetItem, Theme as UiTheme, TreeRow};

static SYNTAX_SYSTEM: OnceLock<SyntaxSystem> = OnceLock::new();
static NEXT_TERM_ID: AtomicU64 = AtomicU64::new(1);
static NEXT_APP_ID: AtomicU64 = AtomicU64::new(1);

/// Ceiling on the keys or mouse reports one wheel event may send to a
/// full-screen app, so a trackpad fling cannot flood the PTY.
const WHEEL_MAX_STEPS: u32 = 32;

/// Lines a single wheel notch stands for, the usual terminal convention.
const WHEEL_LINES_PER_NOTCH: usize = 3;

fn syntax_system() -> &'static SyntaxSystem {
    SYNTAX_SYSTEM.get_or_init(SyntaxSystem::new)
}

struct WindowEntry {
    id: u64,
    app: Rc<RefCell<App>>,
    // Strong handle: keeps the shown window alive while registered.
    _ui: MainWindow,
}

thread_local! {
    static WINDOWS: RefCell<Vec<WindowEntry>> = const { RefCell::new(Vec::new()) };
    /// One font system for the process.
    ///
    /// `FontSystem::new` scans the system font directories, which takes long
    /// enough to stall the event loop, and it ran again for every window —
    /// each loading the same faces into a database of its own. Shared, so
    /// opening a second window costs nothing and the shape caches are built
    /// once. cosmic-text asks for exactly this.
    static FONT_SYSTEM: Rc<RefCell<FontSystem>> = Rc::new(RefCell::new({
        let system = FontSystem::new();
        crate::fonts::index(system.db());
        system
    }));
    /// The live config, shared by every window: Settings edits go here first,
    /// then out to disk and to each window.
    static CONFIG: RefCell<Config> = RefCell::new(Config::default());
    /// Font family names handed to cosmic-text, which wants `&'static str`.
    /// Interned so repeated Settings edits do not leak a string each time.
    static FONT_NAMES: RefCell<Vec<&'static str>> = const { RefCell::new(Vec::new()) };
}

fn font_system() -> Rc<RefCell<FontSystem>> {
    FONT_SYSTEM.with(Rc::clone)
}

pub fn set_config(config: Config) {
    // The git workers are on their own threads and cannot read CONFIG, which
    // is thread-local. Hand them the snapshot limits here, where every path
    // that changes the config passes.
    crate::git::set_snapshot_limits(config.snapshot_file_mb, config.snapshot_dir_mb);
    CONFIG.with(|slot| *slot.borrow_mut() = config);
}

pub fn config() -> Config {
    CONFIG.with(|slot| slot.borrow().clone())
}

fn intern_font(name: &str) -> &'static str {
    FONT_NAMES.with(|slot| {
        let mut names = slot.borrow_mut();
        if let Some(found) = names.iter().find(|n| **n == name) {
            return *found;
        }
        let leaked: &'static str = Box::leak(name.to_string().into_boxed_str());
        names.push(leaked);
        leaked
    })
}

pub fn register(id: u64, app: Rc<RefCell<App>>, ui: MainWindow) {
    WINDOWS.with(|slot| slot.borrow_mut().push(WindowEntry { id, app, _ui: ui }));
}

/// Runs `f` against the window's app; no-op if the window is gone (late PTY
/// events after close). Used by UI callbacks and closures arriving via
/// invoke_from_event_loop (PTY repaints, watcher events, timers).
pub fn with_app_id(id: u64, f: impl FnOnce(&mut App)) {
    // Clone the Rc out of the registry borrow so `f` can't deadlock a
    // registry re-borrow.
    let app = WINDOWS.with(|slot| {
        slot.borrow().iter().find(|e| e.id == id).map(|e| e.app.clone())
    });
    if let Some(app) = app {
        f(&mut app.borrow_mut());
    }
}

/// Drops the window's registry entry (closing it); returns how many remain.
pub fn remove_window(id: u64) -> usize {
    WINDOWS.with(|slot| {
        let mut windows = slot.borrow_mut();
        windows.retain(|e| e.id != id);
        windows.len()
    })
}

/// Shuts down every remaining window's app (⌘Q quits without a per-window
/// close_requested).
pub fn shutdown_all() {
    let apps = WINDOWS.with(|slot| {
        slot.borrow().iter().map(|e| e.app.clone()).collect::<Vec<_>>()
    });
    for app in apps {
        app.borrow_mut().shutdown();
    }
    WINDOWS.with(|slot| slot.borrow_mut().clear());
}

fn slint_color(rgb: [u8; 3]) -> slint::Color {
    slint::Color::from_rgb_u8(rgb[0], rgb[1], rgb[2])
}

/// Copies the active theme (and the accent / UI text size overrides) into the
/// Slint `Theme` global that the chrome binds to.
fn push_theme(ui: &MainWindow, config: &Config) {
    let theme = theme::by_id(&config.theme);
    let global = ui.global::<UiTheme>();
    global.set_dark(theme.dark);
    global.set_bg(slint_color(theme.ui.bg));
    global.set_panel(slint_color(theme.ui.panel));
    global.set_panel_hover(slint_color(theme.ui.panel_hover));
    global.set_selection(slint_color(theme.ui.selection));
    global.set_border(slint_color(theme.ui.border));
    global.set_text(slint_color(theme.ui.text));
    global.set_text_dim(slint_color(theme.ui.text_dim));
    global.set_accent(slint_color(config.accent_rgb()));
    global.set_font_size(config.ui_font_size);
}

/// Saves the edited config and pushes it into every open window. Called from
/// UI callbacks that are *not* wrapped in `with_app_id`, so no window is
/// borrowed while we walk the registry.
fn apply_and_save(config: Config) {
    set_config(config.clone());
    config::save_config(&config);
    let apps = WINDOWS.with(|slot| slot.borrow().iter().map(|e| e.app.clone()).collect::<Vec<_>>());
    for app in apps {
        app.borrow_mut().apply_config(config.clone());
    }
}

/// One control in the Settings dialog changed. Values arrive as strings;
/// anything unparseable leaves the config untouched.
pub fn settings_changed(key: &str, value: &str) {
    let mut config = config();
    let current = theme::by_id(&config.theme);
    match key {
        "mode" => config.theme = theme::by_style_mode(current.style, value).id.into(),
        "style" => config.theme = theme::by_style_mode(value, current.mode()).id.into(),
        "accent" => config.accent = value.to_string(),
        "font-family" => config.font_family = value.to_string(),
        "term-font-family" => config.term_font_family = value.to_string(),
        "font-size" => match value.parse::<f32>() {
            Ok(size) => config.font_size = size,
            Err(_) => return,
        },
        "font-size-step" => match value.parse::<f32>() {
            Ok(step) => config.font_size += step,
            Err(_) => return,
        },
        "term-font-size" => match value.parse::<f32>() {
            Ok(size) => config.term_font_size = size,
            Err(_) => return,
        },
        "term-font-size-step" => match value.parse::<f32>() {
            // Clamp before the step so a config still following `font_size`
            // steps from the size actually on screen, not from zero.
            Ok(step) => {
                config.sanitize();
                config.term_font_size += step;
            }
            Err(_) => return,
        },
        "ui-font-size" => match value.parse::<f32>() {
            Ok(size) => config.ui_font_size = size,
            Err(_) => return,
        },
        "scrollback" => match value.parse::<usize>() {
            Ok(lines) => config.scrollback = lines,
            Err(_) => return,
        },
        "show-changes" => config.show_changes = value == "true",
        "term-fps" => match value.parse::<u32>() {
            Ok(fps) => config.term_fps = fps,
            Err(_) => return,
        },
        "watch-files" => config.watch_files = value == "true",
        "lean" => config.set_lean(value == "true"),
        "snapshot-file-mb" => match value.parse::<u32>() {
            Ok(mb) => config.snapshot_file_mb = mb,
            Err(_) => return,
        },
        "snapshot-dir-mb" => match value.parse::<u32>() {
            Ok(mb) => config.snapshot_dir_mb = mb,
            Err(_) => return,
        },
        _ => return,
    }
    config.sanitize();
    apply_and_save(config);
}

/// Settings ▸ Reset to defaults — keeps the user's presets and teams, which
/// the dialog does not edit.
pub fn settings_reset() {
    let current = config();
    let fresh = Config { presets: current.presets, teams: current.teams, ..Config::default() };
    apply_and_save(fresh);
}

/// Shows config.toml in the file manager (presets and teams are edited there).
pub fn reveal_config() {
    let Some(path) = config::config_path() else { return };
    if !path.exists() {
        config::save_config(&config());
    }
    reveal_in_file_manager(&path);
}

/// Turns a Windows verbatim path from `canonicalize` (`\\?\C:\dir`) back
/// into the ordinary form (`C:\dir`). cmd.exe and PowerShell refuse a
/// verbatim or UNC working directory, so a shell started in one falls back to
/// `C:\Windows` instead of the folder that was opened. A network share keeps
/// its `\\server\share` form. Other platforms never produce the prefix.
fn strip_verbatim(path: PathBuf) -> PathBuf {
    let Some(s) = path.to_str() else { return path };
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    match s.strip_prefix(r"\\?\") {
        // Only a drive path: other verbatim forms have no plain spelling.
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => PathBuf::from(rest),
        _ => path,
    }
}

/// The form a folder is kept in once opened: canonical, so the same folder
/// reached two ways is one session, and spelled the way a shell can start in.
/// On Windows a mapped network drive (`Z:\proj`) canonicalizes to its share
/// (`\\server\share\proj`), and cmd.exe refuses a UNC working directory and
/// starts in `C:\Windows` instead, so the drive-letter spelling is kept.
fn session_root(root: PathBuf) -> PathBuf {
    let Ok(canon) = root.canonicalize() else { return root };
    let canon = strip_verbatim(canon);
    if cfg!(windows) && canon.to_str().is_some_and(|s| s.starts_with(r"\\")) {
        if let Ok(abs) = std::path::absolute(&root) {
            if abs.to_str().is_some_and(|s| s.as_bytes().get(1) == Some(&b':')) {
                return abs;
            }
        }
    }
    canon
}

/// Quotes a path for the shell the terminal runs. cmd.exe and PowerShell do
/// not understand POSIX single quotes, and a Windows path is full of
/// backslashes, so there a path is wrapped in double quotes, which a Windows
/// file name can never contain.
#[cfg(windows)]
fn shell_escape(text: &str) -> String {
    let safe = |c: char| c.is_ascii_alphanumeric() || r"_-.\/:~+=@,".contains(c);
    if !text.is_empty() && text.chars().all(safe) {
        text.to_string()
    } else {
        format!("\"{text}\"")
    }
}

#[cfg(not(windows))]
fn shell_escape(text: &str) -> String {
    let safe = |c: char| c.is_ascii_alphanumeric() || "_-./~+=:@%,".contains(c);
    if !text.is_empty() && text.chars().all(safe) {
        text.to_string()
    } else {
        format!("'{}'", text.replace('\'', "'\\''"))
    }
}

/// Shows `path` selected in the system file manager.
fn reveal_in_file_manager(path: &Path) {
    #[cfg(target_os = "macos")]
    spawn_reaped(std::process::Command::new("open").arg("-R").arg(path));
    #[cfg(target_os = "windows")]
    {
        // explorer wants `/select,<path>` as one argument; passed as two it
        // opens the Documents folder instead.
        let mut arg = std::ffi::OsString::from("/select,");
        arg.push(path);
        spawn_reaped(std::process::Command::new("explorer").arg(arg));
    }
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    spawn_reaped(std::process::Command::new("xdg-open").arg(path.parent().unwrap_or(path)));
}

/// Opens `path` in the application the system associates with it.
fn open_with_default_app(path: &Path) {
    #[cfg(target_os = "macos")]
    spawn_reaped(std::process::Command::new("open").arg(path));
    // explorer hands the file to its associated app (a folder opens in a new
    // Explorer window) without a console flashing up as `cmd /c start` would.
    #[cfg(target_os = "windows")]
    spawn_reaped(std::process::Command::new("explorer").arg(path));
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    spawn_reaped(std::process::Command::new("xdg-open").arg(path));
}

/// Runs a short helper such as `open` without waiting for it, and reaps it on
/// a thread of its own. A child that is spawned and dropped is never waited
/// for, so each one stays a zombie until Tigriden quits.
fn spawn_reaped(cmd: &mut std::process::Command) {
    if let Ok(mut child) = cmd.spawn() {
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
}

/// Whether the wheel-zoom modifier (⌘ or Ctrl) is held right now, asked
/// straight from AppKit. Slint tracks modifiers from key events, but on macOS
/// the ⌘ flags-changed event does not reliably reach that bookkeeping while
/// the pointer is scrolling, so scroll events report stale modifiers.
#[cfg(target_os = "macos")]
fn zoom_modifier_down() -> bool {
    const CMD: usize = 1 << 20; // NSEventModifierFlagCommand
    const CTRL: usize = 1 << 18; // NSEventModifierFlagControl
    crate::mac::modifier_flags() & (CMD | CTRL) != 0
}

/// Current (ctrl, alt, meta, shift) held state of the physical keys, straight
/// from the OS. Used to correct slint's per-event modifier flags, which lag
/// behind reality when the event queue is busy.
pub fn native_modifier_state() -> (bool, bool, bool, bool) {
    #[cfg(target_os = "macos")]
    {
        let raw = crate::mac::modifier_flags();
        return (
            raw & (1 << 18) != 0, // NSEventModifierFlagControl
            raw & (1 << 19) != 0, // NSEventModifierFlagOption
            raw & (1 << 20) != 0, // NSEventModifierFlagCommand
            raw & (1 << 17) != 0, // NSEventModifierFlagShift
        );
    }
    #[allow(unreachable_code)]
    (false, false, false, false)
}

thread_local! {
    /// Ctrl alone is held, as the window's own modifier events report it.
    static CTRL_ONLY_DOWN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// When Ctrl alone was last let go.
    static CTRL_ONLY_UP_AT: std::cell::Cell<Option<std::time::Instant>> =
        const { std::cell::Cell::new(None) };
}

/// Records the window's modifier state; fed from the winit event hook.
pub fn note_modifiers(ctrl: bool, shift: bool, alt: bool, logo: bool) {
    let ctrl_only = ctrl && !shift && !alt && !logo;
    if CTRL_ONLY_DOWN.get() && !ctrl_only {
        CTRL_ONLY_UP_AT.set(Some(std::time::Instant::now()));
    }
    CTRL_ONLY_DOWN.set(ctrl_only);
}

/// Whether a menu item being activated now came from its Ctrl+letter
/// shortcut rather than a click: Ctrl alone is held, or was let go a moment
/// ago. The time matters because Windows hands the menu command over after
/// the key events, by which point a quick press has already released Ctrl.
/// Only Windows needs it (see `App::forward_ctrl_to_term`); macOS shortcuts
/// use ⌘ and never collide with terminal keys.
fn ctrl_chord_held() -> bool {
    if !cfg!(windows) {
        return false;
    }
    CTRL_ONLY_DOWN.get()
        || CTRL_ONLY_UP_AT
            .get()
            .is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(500))
}

/// Elsewhere the slint-reported modifier is trustworthy.
#[cfg(not(target_os = "macos"))]
fn zoom_modifier_down() -> bool {
    false
}

#[derive(Clone)]
enum RowTarget {
    Header(usize),
    Dir(usize, PathBuf),
    File(usize, PathBuf),
    ChangesHeader(usize),
    /// Absolute path + combined status letter (M/A/D) of a changed file.
    Change(usize, PathBuf, char),
}

enum PendingAction {
    OpenFile(usize, PathBuf),
    OpenDiff(usize, PathBuf),
    CloseSession(usize),
}

enum Banner {
    None,
    Unsaved(PendingAction),
    DiskChanged,
    ConfirmDiscard(usize, PathBuf, char),
    ConfirmDiscardAll(usize),
    ConfirmTrash(usize, PathBuf),
}

/// What the name-input dialog will do with the entered name.
enum NameAction {
    NewFile(usize, PathBuf),
    NewFolder(usize, PathBuf),
    Rename(usize, PathBuf),
}


#[cfg(feature = "framedump")]
fn dump_frame(name: &str, buffer: &slint::SharedPixelBuffer<slint::Rgba8Pixel>) {
    let Ok(dir) = std::env::var("TIGRIDEN_DUMP") else { return };
    let path = std::path::Path::new(&dir).join(format!("{name}.png"));
    let _ = std::fs::create_dir_all(&dir);
    let file = match std::fs::File::create(&path) {
        Ok(f) => f,
        Err(_) => return,
    };
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), buffer.width(), buffer.height());
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    if let Ok(mut writer) = encoder.write_header() {
        let bytes: &[u8] = bytemuck_cast(buffer.as_slice());
        let _ = writer.write_image_data(bytes);
    }
}

#[cfg(feature = "framedump")]
fn bytemuck_cast(pixels: &[slint::Rgba8Pixel]) -> &[u8] {
    unsafe { std::slice::from_raw_parts(pixels.as_ptr() as *const u8, pixels.len() * 4) }
}

pub struct App {
    pub id: u64,
    is_primary: bool,
    ui: slint::Weak<MainWindow>,
    pub config: Config,
    /// Team index this window was opened with (None = the flat preset list).
    team: Option<usize>,
    presets: Vec<crate::config::Preset>,
    theme: &'static ThemeDef,
    /// Theme index shared with the PTY threads for OSC color answerbacks.
    theme_index: Arc<AtomicU8>,
    /// Editor and viewer family; the terminal has its own below.
    font_family: &'static str,
    term_font_family: &'static str,
    sessions: Vec<Session>,
    active: usize,
    recents: Vec<PathBuf>,
    row_map: Vec<RowTarget>,
    font_system: Rc<RefCell<FontSystem>>,
    swash_cache: SwashCache,
    term_renderer: Option<TermRenderer>,
    renderer_scale: f32,
    clipboard: Option<arboard::Clipboard>,
    term_view: (f32, f32),
    editor_view: (f32, f32),
    wheel_accum: f32,
    /// Trailing repaint armed while zoom wheel events are throttled.
    zoom_render_armed: bool,
    last_zoom_render: std::time::Instant,
    /// When the visible terminal was last painted, so a chatty program pays
    /// one frame per interval rather than one per read.
    last_term_render: std::time::Instant,
    term_mouse_down: bool,
    /// Cell the pointer was last over, reported with wheel events to
    /// applications that read the mouse.
    term_mouse_cell: (usize, usize),
    banner: Banner,
    pending_name: Option<NameAction>,
    /// File-panel selection (session index + path), the target for keyboard
    /// file commands.
    selected: Option<(usize, PathBuf)>,
    /// Paths staged by Cut, moved rather than copied on the next Paste. Copy
    /// clears it, so a plain Copy/Paste round trip duplicates.
    cut_paths: Vec<PathBuf>,
    /// Row an in-flight Finder drag is hovering, and the poll timer that
    /// tracks the pointer while it is (winit reports no drag coordinates).
    drop_row: Option<usize>,
    drop_timer: Option<slint::Timer>,
    fs_timer_armed: bool,
    resize_timer_armed: bool,
    /// Runtime toggle for the git Changes panel; the initial value comes from
    /// `show_changes` in the config.
    changes_enabled: bool,
    shutting_down: bool,
    /// The live WebKit view parked over the viewer pane for HTML files. One
    /// per window: only the active session's pane is ever on screen.
    web: Option<crate::webview::WebView>,
    /// What `web` currently has loaded, so switching back to a file it
    /// already holds does not reload it.
    web_path: Option<PathBuf>,
}

impl App {
    pub fn new(
        ui: &MainWindow,
        config: Config,
        recents: Vec<PathBuf>,
        team: Option<usize>,
        is_primary: bool,
    ) -> Self {
        let id = NEXT_APP_ID.fetch_add(1, Ordering::Relaxed);
        // The font database first: only with it up can a family the config
        // names be told from one this machine does not have.
        let font_system = font_system();
        let mut config = config;
        if config.resolve_families() {
            // Say so on disk, so the Settings picker and the next launch agree
            // with what is on screen.
            set_config(config.clone());
            config::save_config(&config);
        }
        let theme = theme::by_id(&config.theme);
        let theme_index = Arc::new(AtomicU8::new(theme::index_of(&config.theme)));
        let font_family = intern_font(&config.font_family);
        let term_font_family = intern_font(&config.term_font_family);
        let presets: Vec<crate::config::Preset> = config.presets_for(team).to_vec();
        let preset_items: Vec<PresetItem> = presets
            .iter()
            .map(|p| PresetItem { label: SharedString::from(p.label.as_str()) })
            .collect();
        ui.set_presets(ModelRc::new(VecModel::from(preset_items)));
        let team_names: Vec<SharedString> = config
            .teams
            .iter()
            .map(|t| SharedString::from(t.name.as_str()))
            .collect();
        ui.set_team_names(ModelRc::new(VecModel::from(team_names)));
        if let Some(team) = team.and_then(|i| config.teams.get(i)) {
            ui.set_window_title(SharedString::from(format!("Tigriden — {}", team.name)));
        }
        // Colors before the first frame, so the window never flashes the
        // built-in Slint defaults.
        push_theme(ui, &config);
        let changes_enabled = config.show_changes;
        ui.set_changes_enabled(changes_enabled);

        Self {
            id,
            is_primary,
            ui: ui.as_weak(),
            config,
            team,
            presets,
            theme,
            theme_index,
            font_family,
            term_font_family,
            sessions: Vec::new(),
            active: 0,
            recents,
            row_map: Vec::new(),
            font_system,
            swash_cache: SwashCache::new(),
            term_renderer: None,
            renderer_scale: 0.0,
            clipboard: arboard::Clipboard::new().ok(),
            term_view: (0.0, 0.0),
            editor_view: (0.0, 0.0),
            wheel_accum: 0.0,
            zoom_render_armed: false,
            last_zoom_render: std::time::Instant::now(),
            last_term_render: std::time::Instant::now(),
            term_mouse_down: false,
            term_mouse_cell: (0, 0),
            banner: Banner::None,
            pending_name: None,
            selected: None,
            cut_paths: Vec::new(),
            drop_row: None,
            drop_timer: None,
            fs_timer_armed: false,
            resize_timer_armed: false,
            changes_enabled,
            shutting_down: false,
            web: None,
            web_path: None,
        }
    }

    // ----- settings -----

    /// Tigriden → Settings…
    pub fn open_settings(&mut self) {
        self.push_settings();
        if let Some(ui) = self.ui() {
            ui.set_settings_visible(true);
        }
        self.sync_web();
    }

    pub fn close_settings(&mut self) {
        let Some(ui) = self.ui() else { return };
        ui.set_settings_visible(false);
        self.sync_web();
        // The dialog took focus from the panes; hand it back to the terminal.
        ui.invoke_focus_terminal();
    }

    /// Monospaced families the font database really holds, plus the two the
    /// config names (so a hand-written family still shows as selected).
    fn font_families(&self) -> Vec<SharedString> {
        let mut names = crate::fonts::monospace_families();
        names.push(self.config.font_family.clone());
        names.push(self.config.term_font_family.clone());
        names.sort_by_key(|n| n.to_lowercase());
        names.dedup();
        names.into_iter().map(SharedString::from).collect()
    }

    /// Mirrors the config into the dialog's properties.
    fn push_settings(&mut self) {
        let Some(ui) = self.ui() else { return };
        let theme = theme::by_id(&self.config.theme);
        ui.set_settings_mode(SharedString::from(theme.mode()));
        ui.set_settings_style(SharedString::from(theme.style));
        ui.set_settings_theme_label(SharedString::from(theme.label));
        ui.set_settings_accent(SharedString::from(self.config.accent.as_str()));

        let accents: Vec<AccentOption> = theme::ACCENTS
            .iter()
            .map(|(id, label)| AccentOption {
                id: SharedString::from(*id),
                label: SharedString::from(*label),
                color: slint_color(theme::parse_hex(id).unwrap_or(theme.ui.accent)),
            })
            .collect();
        ui.set_settings_accent_options(ModelRc::new(VecModel::from(accents)));

        // A taste of the palette: accent plus six ANSI colors.
        let mut preview = vec![slint_color(self.config.accent_rgb())];
        preview.extend((1..=6).map(|i| slint_color(theme.term[i])));
        ui.set_settings_preview_colors(ModelRc::new(VecModel::from(preview)));

        ui.set_settings_font_families(ModelRc::new(VecModel::from(self.font_families())));
        ui.set_settings_font_family(SharedString::from(self.config.font_family.as_str()));
        ui.set_settings_term_font_family(SharedString::from(self.config.term_font_family.as_str()));
        ui.set_settings_font_size(self.config.font_size);
        ui.set_settings_term_font_size(self.config.term_font_size);
        ui.set_settings_ui_font_size(self.config.ui_font_size);
        ui.set_settings_scrollback(self.config.scrollback as i32);
        ui.set_settings_snapshot_file_mb(self.config.snapshot_file_mb as i32);
        ui.set_settings_snapshot_dir_mb(self.config.snapshot_dir_mb as i32);
        ui.set_settings_show_changes(self.config.show_changes);
        ui.set_settings_term_fps(self.config.term_fps as i32);
        ui.set_settings_watch_files(self.config.watch_files);
        ui.set_settings_lean(self.config.is_lean());
        ui.set_settings_config_path(SharedString::from(
            config::config_path().map(|p| p.display().to_string()).unwrap_or_default(),
        ));
    }

    /// Adopts an edited config: chrome colors, terminal palette, editor theme
    /// and fonts all change in place, without restarting shells.
    pub fn apply_config(&mut self, config: Config) {
        let mut config = config;
        // A hand-edited config.toml can name anything; keep what is drawn to
        // fonts that exist.
        config.resolve_families();
        let theme = theme::by_id(&config.theme);
        let font_family = intern_font(&config.font_family);
        let term_font_family = intern_font(&config.term_font_family);
        let family_changed = !std::ptr::eq(font_family, self.font_family);
        let term_family_changed = !std::ptr::eq(term_font_family, self.term_font_family);
        // The terminal and the editor/viewer size independently, so each side
        // only rebuilds for the one that actually moved.
        let term_px_changed =
            (config.term_font_size - self.config.term_font_size).abs() > f32::EPSILON;
        let view_px_changed = (config.font_size - self.config.font_size).abs() > f32::EPSILON;
        let theme_changed = !std::ptr::eq(theme, self.theme);
        let scrollback_changed = config.scrollback != self.config.scrollback;
        let watch_changed = config.watch_files != self.config.watch_files;

        self.config = config;
        self.theme = theme;
        self.theme_index.store(theme::index_of(theme.id), Ordering::Relaxed);
        self.font_family = font_family;
        self.term_font_family = term_font_family;
        self.presets = self.config.presets_for(self.team).to_vec();

        if let Some(ui) = self.ui() {
            push_theme(&ui, &self.config);
        }
        self.push_settings();

        // Running shells adopt the new limit in place; already-trimmed lines
        // cannot come back, but history keeps growing from here.
        if scrollback_changed {
            for session in &self.sessions {
                for handle in &session.terms {
                    handle.term.set_scrollback(self.config.scrollback);
                }
            }
        }

        // Folders already open pick the watch up or drop it straight away, so
        // the setting is worth something without reopening anything.
        if watch_changed {
            let watch = self.config.watch_files;
            let app_id = self.id;
            for session in &mut self.sessions {
                let root = session.root.clone();
                session.set_watch(watch, Self::fs_hook(app_id, root));
            }
        }

        if !family_changed
            && !term_family_changed
            && !term_px_changed
            && !view_px_changed
            && !theme_changed
        {
            return;
        }
        if term_family_changed || term_px_changed {
            // Cell metrics moved: rebuild on the next render, then re-grid.
            self.term_renderer = None;
        }

        // Re-typesetting a viewer is the expensive part of a settings change,
        // so a change that only touches the terminal skips it.
        if family_changed || view_px_changed || theme_changed {
            let scale = self.scale();
            let font_px = self.config.font_size * scale;
            for idx in 0..self.sessions.len() {
                if let Some(editor) = self.sessions[idx].editor.as_mut() {
                    editor.restyle(&mut self.font_system.borrow_mut(), font_family, font_px, theme);
                }
            }
            // Viewers bake colors and layout into their blocks, so rebuild them.
            let viewers: Vec<(usize, PathBuf, viewer::ViewKind)> = self
                .sessions
                .iter()
                .enumerate()
                .filter_map(|(i, s)| s.viewer.as_ref().map(|v| (i, v.path.clone(), v.kind)))
                .collect();
            for (idx, path, kind) in viewers {
                self.open_viewer(idx, path, kind);
            }
        }

        self.apply_editor_size();
        self.apply_term_size();
        self.render_editor();
        self.render_term();
    }

    /// File → Show/Hide Changes Panel.
    pub fn toggle_changes(&mut self) {
        self.changes_enabled = !self.changes_enabled;
        if let Some(ui) = self.ui() {
            ui.set_changes_enabled(self.changes_enabled);
        }
        if self.changes_enabled {
            for idx in 0..self.sessions.len() {
                self.start_tracking(idx);
                // Turning the panel on is the explicit "watch from now"
                // gesture, so a shadow folder does get a fresh baseline here.
                self.refresh_changes(idx, true);
            }
        } else {
            for session in &mut self.sessions {
                session.tracking = None;
                session.git = None;
                session.changes.clear();
            }
        }
        self.rebuild_tree();
    }

    fn ui(&self) -> Option<MainWindow> {
        self.ui.upgrade()
    }

    fn scale(&self) -> f32 {
        self.ui().map(|ui| ui.window().scale_factor()).unwrap_or(1.0)
    }

    fn ensure_renderer(&mut self) -> (u32, u32) {
        let scale = self.scale();
        if self.term_renderer.is_none() || (self.renderer_scale - scale).abs() > 0.01 {
            let px = self.config.term_font_size * scale;
            let renderer =
                TermRenderer::new(self.term_font_family, px, &mut self.font_system.borrow_mut());
            self.term_renderer = Some(renderer);
            self.renderer_scale = scale;
        }
        let r = self.term_renderer.as_ref().unwrap();
        (r.cell_w, r.cell_h)
    }

    // ----- sessions -----

    /// Spawns one terminal (shell) in `root` with its own event routing id.
    fn spawn_term(&mut self, root: &Path) -> Option<TermHandle> {
        let (cell_w, cell_h) = self.ensure_renderer();
        let (cols, rows) = if self.term_view.0 > 0.0 {
            let scale = self.scale();
            self.term_renderer.as_ref().unwrap().grid_size(
                (self.term_view.0 * scale) as u32,
                (self.term_view.1 * scale) as u32,
            )
        } else {
            (80, 24)
        };

        let id = NEXT_TERM_ID.fetch_add(1, Ordering::Relaxed);
        let frame_pending = Arc::new(AtomicBool::new(false));
        let hooks = Self::make_hooks(self.id, id, frame_pending.clone());

        match TermSession::spawn(
            root,
            cols,
            rows,
            (cell_w as u16, cell_h as u16),
            self.config.scrollback,
            self.theme_index.clone(),
            hooks,
        ) {
            Ok(term) => Some(TermHandle { id, term, frame_pending }),
            Err(err) => {
                eprintln!("tigriden: {err}");
                None
            }
        }
    }

    pub fn add_session(&mut self, root: PathBuf, persist: bool) {
        let root = session_root(root);
        if persist {
            self.touch_recent(&root);
        }
        if let Some(idx) = self.sessions.iter().position(|s| s.root == root) {
            self.set_active(idx);
            return;
        }

        let Some(first_term) = self.spawn_term(&root) else { return };

        let watch = self.config.watch_files;
        let session =
            Session::new(root.clone(), first_term, watch, Self::fs_hook(self.id, root));
        self.sessions.push(session);
        let new_idx = self.sessions.len() - 1;
        if self.changes_enabled {
            self.start_tracking(new_idx);
            // Not a re-baseline: the same folder may already be open in
            // another window, and re-snapshotting would drop every change it
            // still offers to roll back. A folder with no baseline yet gets
            // one from the worker.
            self.refresh_changes(new_idx, false);
        }
        self.set_active(new_idx);
        if persist {
            self.persist();
        }

        // Test hooks: type $TIGRIDEN_TEST_INPUT into the first session's
        // terminal / open $TIGRIDEN_TEST_OPEN in its editor shortly after
        // launch (escape \r for Enter).
        #[cfg(feature = "framedump")]
        if self.sessions.len() == 1 {
            let app_id = self.id;
            if let Ok(cmds) = std::env::var("TIGRIDEN_TEST_INPUT") {
                // Stages separated by \\t are sent 3 s apart.
                for (i, stage) in cmds.split("\\t").enumerate() {
                    let bytes = stage.replace("\\r", "\r").into_bytes();
                    let delay = std::time::Duration::from_millis(1500 + i as u64 * 3000);
                    slint::Timer::single_shot(delay, move || {
                        with_app_id(app_id, |app| {
                            if let Some(handle) =
                                app.sessions.first().and_then(|s| s.terms.first())
                            {
                                handle.term.write(bytes.clone());
                            }
                        });
                    });
                }
            }
            if let Ok(mode) = std::env::var("TIGRIDEN_TEST_NEWTERM") {
                slint::Timer::single_shot(std::time::Duration::from_millis(2500), move || {
                    with_app_id(app_id, |app| app.new_terminal_active());
                });
                if mode == "back" {
                    slint::Timer::single_shot(std::time::Duration::from_millis(5000), move || {
                        with_app_id(app_id, |app| app.term_tab_clicked(0));
                    });
                }
            }
            if std::env::var("TIGRIDEN_TEST_SELECT").is_ok() {
                slint::Timer::single_shot(std::time::Duration::from_millis(3000), move || {
                    with_app_id(app_id, |app| {
                        app.term_mouse(0, 5.0, 5.0);
                        app.term_mouse(2, 300.0, 5.0);
                        app.term_mouse(1, 300.0, 5.0);
                        let copied = app
                            .sessions
                            .get(app.active)
                            .and_then(Session::active_term)
                            .and_then(|h| h.term.term.lock().selection_to_string());
                        eprintln!("TEST_SELECT: {copied:?}");
                    });
                });
            }
            // Exercises the right-click menu actions without a pointer: a
            // drag-selection followed by Copy, then Select All followed by
            // Copy, reporting what each put on the clipboard.
            if std::env::var("TIGRIDEN_TEST_CTXMENU").is_ok() {
                slint::Timer::single_shot(std::time::Duration::from_millis(3000), move || {
                    with_app_id(app_id, |app| {
                        app.term_mouse(0, 5.0, 5.0);
                        app.term_mouse(2, 300.0, 5.0);
                        app.term_mouse(1, 300.0, 5.0);
                        let armed = app.ui().is_some_and(|ui| ui.get_term_can_copy());
                        app.term_context(0);
                        let dragged = app.clipboard.as_mut().and_then(|cb| cb.get_text().ok());
                        app.term_context(2);
                        app.term_context(0);
                        let all = app.clipboard.as_mut().and_then(|cb| cb.get_text().ok());
                        eprintln!(
                            "TEST_CTXMENU can-copy={armed} copy={dragged:?} select-all-copy-len={:?}",
                            all.as_ref().map(|t| t.len())
                        );
                    });
                });
            }
            // Reports what the wheel does to the active terminal: how much
            // history exists, where the viewport sits after scrolling up, and
            // whether an alternate-screen app is being sent arrow keys.
            if let Ok(dir) = std::env::var("TIGRIDEN_TEST_SCROLLBACK") {
                let down = dir == "down";
                slint::Timer::single_shot(std::time::Duration::from_millis(4000), move || {
                    with_app_id(app_id, |app| {
                        let (history, before, alt, top) = app.scroll_probe();
                        if let Some(handle) =
                            app.sessions.get(app.active).and_then(Session::active_term)
                        {
                            eprintln!("TEST_SCROLLBACK mode={:?}", handle.term.term.lock().mode());
                        }
                        app.term_wheel(if down { -400.0 } else { 400.0 });
                        // Alternate-screen scrolling is the app's own work, so
                        // give the PTY a moment to redraw before looking.
                        slint::Timer::single_shot(
                            std::time::Duration::from_millis(600),
                            move || {
                                with_app_id(app_id, |app| {
                                    let (_, after, _, top_after) = app.scroll_probe();
                                    eprintln!(
                                        "TEST_SCROLLBACK alt_screen={alt} history={history} \
                                         offset {before} -> {after} top {top:?} -> {top_after:?}"
                                    );
                                });
                            },
                        );
                    });
                });
            }
            // Dispatches a real scroll event through Slint's own hit-testing,
            // proving wheel input still reaches the terminal from the UI and
            // is not swallowed by an overlay on the pane.
            if std::env::var("TIGRIDEN_TEST_WHEEL_UI").is_ok() {
                slint::Timer::single_shot(std::time::Duration::from_millis(4000), move || {
                    // Dispatch outside the app borrow: Slint re-enters our
                    // callbacks while delivering the event.
                    let mut before = 0;
                    let mut window = None;
                    with_app_id(app_id, |app| {
                        before = app.scroll_probe().1;
                        window = app.ui();
                    });
                    let Some(ui) = window else { return };
                    let scale = ui.window().scale_factor();
                    let size = ui.window().size();
                    let (w, h) = (size.width as f32 / scale, size.height as f32 / scale);
                    // A point inside the terminal pane, below the split.
                    let at = slint::LogicalPosition::new(w * 0.5, h * 0.85);
                    ui.window()
                        .dispatch_event(slint::platform::WindowEvent::PointerMoved { position: at });
                    ui.window().dispatch_event(slint::platform::WindowEvent::PointerScrolled {
                        position: at,
                        delta_x: 0.0,
                        delta_y: 400.0,
                    });
                    with_app_id(app_id, |app| {
                        let after = app.scroll_probe().1;
                        eprintln!(
                            "TEST_WHEEL_UI at=({:.0},{:.0}) offset {before} -> {after}",
                            at.x, at.y
                        );
                    });
                });
            }
            if std::env::var("TIGRIDEN_TEST_PASTE").is_ok() {
                slint::Timer::single_shot(std::time::Duration::from_millis(3000), move || {
                    with_app_id(app_id, |app| {
                        let handled = app.term_key(
                            "v",
                            crate::term::keys::Mods { ctrl: false, alt: false, meta: true, shift: false },
                        );
                        eprintln!("TEST_PASTE handled={handled} clipboard_ok={}", app.clipboard.is_some());
                    });
                });
            }
            if let Ok(path) = std::env::var("TIGRIDEN_TEST_DROP") {
                slint::Timer::single_shot(std::time::Duration::from_millis(3000), move || {
                    with_app_id(app_id, |app| app.file_dropped(std::path::PathBuf::from(&path)));
                });
            }
            if std::env::var("TIGRIDEN_TEST_CTX").is_ok() {
                slint::Timer::single_shot(std::time::Duration::from_millis(3000), move || {
                    with_app_id(app_id, |app| {
                        app.tree_context(1, 0); // New Folder on session header
                        app.name_dialog_accept("ctx-folder".into());
                        app.tree_context(0, 0); // New File on session header
                        app.name_dialog_accept("ctx-file.txt".into());
                        eprintln!("TEST_CTX done, editor open: {:?}",
                            app.sessions.first().and_then(|s| s.editor.as_ref().map(|e| e.path.clone())));
                    });
                });
            }
            if let Ok(path) = std::env::var("TIGRIDEN_TEST_OPEN") {
                slint::Timer::single_shot(std::time::Duration::from_millis(1500), move || {
                    with_app_id(app_id, |app| app.open_file(0, std::path::PathBuf::from(&path)));
                });
            }
            // Reports the Changes panel's tracking mode and contents before
            // and after a write into the folder.
            if std::env::var("TIGRIDEN_TEST_CHANGES").is_ok() {
                let probe = self.sessions[0].root.join("tigriden-probe.txt");
                let report = move |app: &mut App, when: &str| {
                    let session = &app.sessions[0];
                    eprintln!(
                        "TEST_CHANGES[{when}] enabled={} tracking={:?} changes={:?}",
                        app.changes_enabled, session.tracking, session.changes
                    );
                };
                slint::Timer::single_shot(std::time::Duration::from_millis(3000), move || {
                    with_app_id(app_id, |app| report(app, "baseline"));
                    let _ = std::fs::write(&probe, "probe\n");
                    slint::Timer::single_shot(std::time::Duration::from_millis(4000), move || {
                        with_app_id(app_id, |app| report(app, "after-write"));
                    });
                });
            }
            // Comma-separated "key=value" settings edits, applied like clicks
            // in the Settings dialog (e.g. "style=vivid,font-size=16").
            if let Ok(edits) = std::env::var("TIGRIDEN_TEST_SETTINGS") {
                slint::Timer::single_shot(std::time::Duration::from_millis(2500), move || {
                    for edit in edits.split(',') {
                        if let Some((key, value)) = edit.split_once('=') {
                            settings_changed(key, value);
                        }
                    }
                    eprintln!("TEST_SETTINGS applied: {:?}", config());
                });
            }
        }
    }

    fn make_hooks(app_id: u64, term_id: u64, pending: Arc<AtomicBool>) -> TermHooks {
        let repaint = Arc::new(move || {
            if !pending.swap(true, Ordering::AcqRel) {
                let _ = slint::invoke_from_event_loop(move || {
                    with_app_id(app_id, |app| app.term_repaint(term_id));
                });
            }
        });
        let exited = Arc::new(move || {
            let _ = slint::invoke_from_event_loop(move || {
                with_app_id(app_id, |app| app.term_exited(term_id));
            });
        });
        TermHooks { repaint, exited }
    }

    // ----- terminal tabs -----

    fn find_term(&self, id: u64) -> Option<(usize, usize)> {
        self.sessions.iter().enumerate().find_map(|(si, session)| {
            session.terms.iter().position(|t| t.id == id).map(|ti| (si, ti))
        })
    }

    pub fn new_terminal_active(&mut self) {
        self.new_terminal(self.active);
    }

    pub fn new_terminal(&mut self, session_idx: usize) {
        if session_idx >= self.sessions.len() {
            return;
        }
        let root = self.sessions[session_idx].root.clone();
        let Some(handle) = self.spawn_term(&root) else { return };
        let session = &mut self.sessions[session_idx];
        session.terms.push(handle);
        session.active_term = session.terms.len() - 1;
        self.active = session_idx;
        self.apply_term_size();
        self.refresh_all();
        if let Some(ui) = self.ui() {
            ui.invoke_focus_terminal();
        }
    }

    pub fn term_tab_clicked(&mut self, tab: usize) {
        let Some(session) = self.sessions.get_mut(self.active) else { return };
        if tab >= session.terms.len() || tab == session.active_term {
            return;
        }
        session.active_term = tab;
        self.apply_term_size();
        self.render_term();
        self.update_chrome();
        if let Some(ui) = self.ui() {
            ui.invoke_focus_terminal();
        }
    }

    pub fn close_terminal(&mut self, tab: usize) {
        let Some(session) = self.sessions.get_mut(self.active) else { return };
        // The last terminal of a session can only go by closing the session.
        if session.terms.len() <= 1 || tab >= session.terms.len() {
            return;
        }
        let mut handle = session.terms.remove(tab);
        handle.term.shutdown();
        if session.active_term >= session.terms.len() {
            session.active_term = session.terms.len() - 1;
        }
        self.apply_term_size();
        self.refresh_all();
    }

    // ----- recent folders -----

    /// Moves `root` to the front of the recent list (kept even after the
    /// folder is removed from the workbench).
    fn touch_recent(&mut self, root: &Path) {
        self.recents.retain(|p| p != root);
        self.recents.insert(0, root.to_path_buf());
        self.recents.truncate(10);
        self.update_recents_model();
    }

    pub fn update_recents_model(&mut self) {
        let Some(ui) = self.ui() else { return };
        let home = dirs::home_dir();
        let labels: Vec<SharedString> = self
            .recents
            .iter()
            .map(|p| {
                let shown = home
                    .as_ref()
                    .and_then(|h| p.strip_prefix(h).ok())
                    .map(|rel| format!("~/{}", rel.display()))
                    .unwrap_or_else(|| p.display().to_string());
                SharedString::from(shown)
            })
            .collect();
        ui.set_recent_folders(ModelRc::new(VecModel::from(labels)));
    }

    pub fn recent_clicked(&mut self, idx: usize) {
        let Some(path) = self.recents.get(idx).cloned() else { return };
        if !path.is_dir() {
            // Folder vanished since it was last used; drop it from the list.
            self.forget_recent(idx);
            return;
        }
        self.add_session(path, true);
    }

    pub fn forget_recent(&mut self, idx: usize) {
        if idx < self.recents.len() {
            self.recents.remove(idx);
            self.update_recents_model();
            self.persist();
        }
    }

    pub fn close_session(&mut self, idx: usize) {
        if idx >= self.sessions.len() {
            return;
        }
        if self.sessions[idx].editor.as_ref().is_some_and(|e| e.dirty) {
            self.show_banner(Banner::Unsaved(PendingAction::CloseSession(idx)));
            return;
        }
        self.really_close_session(idx);
    }

    fn really_close_session(&mut self, idx: usize) {
        let mut session = self.sessions.remove(idx);
        for handle in &mut session.terms {
            handle.term.shutdown();
        }
        if self.active >= self.sessions.len() {
            self.active = self.sessions.len().saturating_sub(1);
        }
        self.persist();
        self.refresh_all();
    }

    pub fn set_active(&mut self, idx: usize) {
        if idx >= self.sessions.len() {
            return;
        }
        self.active = idx;
        self.apply_term_size();
        self.apply_editor_size();
        self.persist();
        self.refresh_all();
    }

    // ----- tree -----

    pub fn row_clicked(&mut self, id: i32) {
        self.select_row(id);
        match self.row_map.get(id as usize).cloned() {
            Some(RowTarget::File(idx, path)) => self.open_file(idx, path),
            Some(RowTarget::Header(idx)) => self.set_active(idx),
            Some(RowTarget::Dir(idx, path)) => {
                self.sessions[idx].tree.toggle(&path);
                self.rebuild_tree();
            }
            Some(RowTarget::Change(idx, path, _)) => self.open_diff_view(idx, path),
            Some(RowTarget::ChangesHeader(idx)) => self.toggle_changes_section(idx),
            None => {}
        }
    }

    /// Marks a row as the file-panel selection and gives the panel keyboard
    /// focus, so the file commands have something to act on.
    fn select_row(&mut self, id: i32) {
        let Some((idx, path, _)) = self.row_target(id) else { return };
        self.selected = Some((idx, path));
        if let Some(ui) = self.ui() {
            ui.invoke_focus_tree();
        }
        self.rebuild_tree();
    }

    pub fn row_toggled(&mut self, id: i32) {
        self.select_row(id);
        match self.row_map.get(id as usize).cloned() {
            Some(RowTarget::Header(idx)) => {
                self.sessions[idx].tree_visible = !self.sessions[idx].tree_visible;
                self.active = idx;
                self.rebuild_tree();
            }
            Some(RowTarget::Dir(idx, path)) => {
                self.sessions[idx].tree.toggle(&path);
                self.rebuild_tree();
            }
            Some(RowTarget::File(idx, path)) => self.open_file(idx, path),
            Some(RowTarget::Change(idx, path, _)) => self.open_diff_view(idx, path),
            Some(RowTarget::ChangesHeader(idx)) => self.toggle_changes_section(idx),
            None => {}
        }
    }

    fn toggle_changes_section(&mut self, idx: usize) {
        if let Some(session) = self.sessions.get_mut(idx) {
            session.changes_visible = !session.changes_visible;
        }
        self.rebuild_tree();
    }

    fn rebuild_tree(&mut self) {
        let Some(ui) = self.ui() else { return };
        let changes_enabled = self.changes_enabled;
        let selected = self.selected.clone();
        let is_selected = |i: usize, path: &Path| {
            selected.as_ref().is_some_and(|(s, p)| *s == i && p == path)
        };
        let mut rows: Vec<TreeRow> = Vec::new();
        self.row_map.clear();
        for (i, session) in self.sessions.iter_mut().enumerate() {
            rows.push(TreeRow {
                kind: 0,
                indent: 0,
                name: SharedString::from(session.name.as_str()),
                expanded: session.tree_visible,
                session: i as i32,
                row_id: self.row_map.len() as i32,
                active: i == self.active,
                selected: is_selected(i, &session.root),
            });
            self.row_map.push(RowTarget::Header(i));
            if !session.tree_visible {
                continue;
            }
            if changes_enabled && session.tracking.is_some() {
                rows.push(TreeRow {
                    kind: 3,
                    indent: 1,
                    name: SharedString::from(format!("Changes ({})", session.changes.len())),
                    expanded: session.changes_visible,
                    session: i as i32,
                    row_id: self.row_map.len() as i32,
                    active: false,
                    selected: false,
                });
                self.row_map.push(RowTarget::ChangesHeader(i));
                if session.changes_visible {
                    for change in &session.changes {
                        let abs = change.abs(&session.root);
                        rows.push(TreeRow {
                            kind: 4,
                            indent: 2,
                            name: SharedString::from(format!("{}  {}", change.status, change.rel)),
                            expanded: false,
                            session: i as i32,
                            row_id: self.row_map.len() as i32,
                            active: false,
                            selected: is_selected(i, &abs),
                        });
                        self.row_map.push(RowTarget::Change(
                            i,
                            change.abs(&session.root),
                            change.status,
                        ));
                    }
                }
            }
            for flat in session.tree.flatten() {
                rows.push(TreeRow {
                    kind: flat.kind,
                    indent: flat.indent,
                    name: SharedString::from(flat.name.as_str()),
                    expanded: flat.expanded,
                    session: i as i32,
                    row_id: self.row_map.len() as i32,
                    active: false,
                    selected: is_selected(i, &flat.path),
                });
                self.row_map.push(if flat.kind == 1 {
                    RowTarget::Dir(i, flat.path)
                } else {
                    RowTarget::File(i, flat.path)
                });
            }
        }
        ui.set_tree_rows(ModelRc::new(VecModel::from(rows)));
    }

    // ----- file watching -----

    /// The watcher callback for one folder: gathers changed paths on the
    /// watcher thread and hands them back to this window on the event loop,
    /// at most one queued delivery at a time. Built here rather than inline so
    /// the watch can be started again later with the same wiring.
    fn fs_hook(app_id: u64, root: PathBuf) -> impl Fn(Vec<PathBuf>) + Send + 'static {
        let batch = Arc::new(std::sync::Mutex::new(crate::session::FsBatch::default()));
        move |paths| {
            let Ok(mut pending) = batch.lock() else { return };
            pending.add(paths);
            if pending.posted {
                return;
            }
            pending.posted = true;
            drop(pending);
            let (batch, root) = (batch.clone(), root.clone());
            let _ = slint::invoke_from_event_loop(move || {
                let Ok(mut pending) = batch.lock() else { return };
                let taken = std::mem::take(&mut *pending);
                drop(pending);
                with_app_id(app_id, |app| app.fs_changed(&root, taken));
            });
        }
    }

    fn fs_changed(&mut self, root: &Path, batch: crate::session::FsBatch) {
        let Some(session) = self.sessions.iter_mut().find(|s| s.root == root) else { return };
        session.pending_fs.merge(batch);
        if !self.fs_timer_armed {
            self.fs_timer_armed = true;
            let app_id = self.id;
            slint::Timer::single_shot(std::time::Duration::from_millis(250), move || {
                with_app_id(app_id, |app| app.drain_fs());
            });
        }
    }

    fn drain_fs(&mut self) {
        self.fs_timer_armed = false;
        let mut needs_tree = false;
        let mut reload_check: Vec<usize> = Vec::new();
        let mut git_refresh: Vec<usize> = Vec::new();
        for (i, session) in self.sessions.iter_mut().enumerate() {
            if session.pending_fs.is_empty() {
                continue;
            }
            if session.tracking.is_some() {
                git_refresh.push(i);
            }
            let batch = std::mem::take(&mut session.pending_fs);
            if batch.overflow {
                // Too much changed to know whether the open file did: the
                // editor checks its own mtime, the viewer is checked here so
                // a long storm does not reopen the page every drain.
                if let Some(viewer_state) = &session.viewer {
                    let mtime =
                        std::fs::metadata(&viewer_state.path).and_then(|m| m.modified()).ok();
                    if mtime != session.viewer_seen_mtime {
                        session.viewer_seen_mtime = mtime;
                        reload_check.push(i);
                    }
                } else if session.editor.is_some() {
                    reload_check.push(i);
                }
                session.tree.invalidate_all();
            } else {
                if let Some(editor) = &session.editor {
                    if batch.paths.contains(&editor.path) {
                        reload_check.push(i);
                    }
                }
                if let Some(viewer_state) = &session.viewer {
                    if batch.paths.contains(&viewer_state.path) {
                        reload_check.push(i);
                    }
                }
                session.tree.invalidate(batch.paths);
            }
            needs_tree = true;
        }
        if needs_tree {
            self.rebuild_tree();
        }
        for idx in reload_check {
            self.maybe_reload_editor(idx);
        }
        for idx in git_refresh {
            self.refresh_changes(idx, false);
        }
    }

    // ----- git changes panel -----

    /// Points a session at its repository and starts the thread that will do
    /// every git call for it.
    fn start_tracking(&mut self, idx: usize) {
        let Some(session) = self.sessions.get_mut(idx) else { return };
        let root = session.root.clone();
        let tracking = crate::git::detect(&root);
        session.tracking = tracking.clone();
        let app_id = self.id;
        session.git = tracking.map(|tracking| {
            let root = root.clone();
            crate::git::Worker::spawn(root.clone(), tracking, move |done| {
                let root = root.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    with_app_id(app_id, |app| app.git_done(&root, done));
                });
            })
        });
    }

    /// Queues a `git status` for one session. Results arrive in
    /// `changes_ready`; a generation counter drops stale ones. `rebaseline`
    /// re-snapshots shadow-tracked folders ("watch from now").
    fn refresh_changes(&mut self, idx: usize, rebaseline: bool) {
        if !self.changes_enabled {
            return;
        }
        let Some(session) = self.sessions.get_mut(idx) else { return };
        session.changes_gen += 1;
        let generation = session.changes_gen;
        if let Some(worker) = &session.git {
            worker.send(crate::git::Job::Status { generation, rebaseline });
        }
    }

    /// Queues a rollback, and the status refresh that reports what it left.
    fn revert(&mut self, idx: usize, revert: crate::git::Revert) {
        let Some(session) = self.sessions.get_mut(idx) else { return };
        session.changes_gen += 1;
        let generation = session.changes_gen;
        if let Some(worker) = &session.git {
            worker.send(crate::git::Job::Revert { revert, generation });
        }
    }

    fn git_done(&mut self, root: &Path, done: crate::git::Done) {
        match done {
            crate::git::Done::Status(generation, changes) => {
                self.changes_ready(root, generation, changes)
            }
            crate::git::Done::Diff(generation, path, text) => {
                self.diff_ready(root, generation, path, text)
            }
        }
    }

    fn changes_ready(&mut self, root: &Path, generation: u64, changes: Vec<crate::git::Change>) {
        // Look up by root — session indices may have shifted meanwhile.
        let Some(idx) = self.sessions.iter().position(|s| s.root == root) else { return };
        let session = &mut self.sessions[idx];
        if session.tracking.is_none() || session.changes_gen != generation {
            return; // panel toggled off, or a newer refresh is in flight
        }
        if session.changes == changes {
            return;
        }
        session.changes = changes;
        self.rebuild_tree();
    }

    fn maybe_reload_editor(&mut self, idx: usize) {
        let is_active = idx == self.active;
        let font_family = self.font_family;
        if let Some(viewer_state) = &self.sessions[idx].viewer {
            let (path, kind) = (viewer_state.path.clone(), viewer_state.kind);
            self.open_viewer(idx, path, kind);
            return;
        }
        // A read-only diff has no disk_mtime; re-run the diff instead of
        // letting the mtime check replace it with raw file text.
        if self.sessions[idx].editor.as_ref().is_some_and(|e| e.read_only) {
            let path = self.sessions[idx].editor.as_ref().unwrap().path.clone();
            self.open_diff_view(idx, path);
            return;
        }
        let Some(editor) = self.sessions[idx].editor.as_mut() else { return };
        let mtime = std::fs::metadata(&editor.path).and_then(|m| m.modified()).ok();
        if mtime == editor.disk_mtime {
            return; // our own save, or spurious event
        }
        if editor.dirty {
            if is_active {
                self.show_banner(Banner::DiskChanged);
            }
            return;
        }
        editor.reload(&mut self.font_system.borrow_mut(), font_family);
        if is_active {
            self.apply_editor_size();
            self.render_editor();
            self.update_chrome();
        }
    }

    // ----- editor -----

    fn open_file(&mut self, idx: usize, path: PathBuf) {
        if self.sessions[idx].editor.as_ref().is_some_and(|e| e.dirty && e.path != path) {
            self.active = idx;
            self.show_banner(Banner::Unsaved(PendingAction::OpenFile(idx, path)));
            return;
        }
        self.really_open_file(idx, path);
    }

    fn really_open_file(&mut self, idx: usize, path: PathBuf) {
        self.active = idx;
        // Opening is also how a changed file is re-read, so the page is
        // fetched again rather than kept from the last load.
        self.web_path = None;
        if let Some(kind) = viewer::classify(&path) {
            self.open_viewer(idx, path, kind);
            return;
        }
        self.open_text_editor(idx, path);
    }

    fn open_viewer(&mut self, idx: usize, path: PathBuf, kind: viewer::ViewKind) {
        let scale = self.scale();
        let width_px = (self.editor_view.0 * scale).max(200.0);
        // Repaint when the PDF worker finishes rasterizing a page.
        let app_id = self.id;
        let notify: viewer::Notify = std::sync::Arc::new(move || {
            let _ = slint::invoke_from_event_loop(move || {
                with_app_id(app_id, |app| app.render_editor());
            });
        });
        // Bound, not matched on directly: the borrow of the shared font
        // system has to end before the arms call back into `self`.
        let opened = ViewerState::open(
            &mut self.font_system.borrow_mut(),
            &path,
            kind,
            self.font_family,
            self.config.font_size * scale,
            self.theme,
            self.config.accent_rgb(),
            width_px,
            notify,
        );
        match opened {
            Ok(viewer_state) => {
                let session = &mut self.sessions[idx];
                session.viewer = Some(viewer_state);
                session.editor = None;
                self.render_editor();
                self.update_chrome();
            }
            Err(err) => {
                eprintln!("tigriden: {err}");
                if let Some(ui) = self.ui() {
                    ui.set_editor_title(SharedString::from(err));
                }
            }
        }
    }

    /// Reopens the current viewer's file in the text editor, or the current
    /// text file in its rendered view.
    pub fn toggle_view(&mut self) {
        let Some(session) = self.sessions.get_mut(self.active) else { return };
        // Diff view's "File" chip: jump to the editable file (one-way; the
        // diff is reopened from the Changes panel).
        if session.editor.as_ref().is_some_and(|e| e.read_only) {
            let path = session.editor.as_ref().unwrap().path.clone();
            session.editor = None;
            self.really_open_file(self.active, path);
            return;
        }
        if let Some((kind, path)) = session.viewer.as_ref().map(|v| (v.kind, v.path.clone())) {
            // The first step of an HTML file's cycle swaps the web view for
            // the typeset page; the same file stays open behind both.
            if kind == viewer::ViewKind::Html && session.html_web {
                session.html_web = false;
                self.render_editor();
                self.update_chrome();
                return;
            }
            session.viewer = None;
            self.open_text_editor(self.active, path);
        } else if let Some(editor) = &session.editor {
            let path = editor.path.clone();
            if let Some(kind) = viewer::classify(&path) {
                if editor.dirty {
                    self.show_banner(Banner::Unsaved(PendingAction::OpenFile(self.active, path)));
                    return;
                }
                session.editor = None;
                // Coming back from Source, an HTML file lands on the web view,
                // fetched again in case the source was edited while it showed.
                session.html_web = true;
                self.web_path = None;
                self.open_viewer(self.active, path, kind);
            }
        }
    }

    fn open_text_editor(&mut self, idx: usize, path: PathBuf) {
        self.active = idx;
        self.sessions[idx].viewer = None;
        // Binary sniff: NUL byte in the first 8 KiB.
        let is_binary = std::fs::File::open(&path)
            .and_then(|mut f| {
                use std::io::Read;
                let mut buf = [0u8; 8192];
                let n = f.read(&mut buf)?;
                Ok(buf[..n].contains(&0))
            })
            .unwrap_or(true);
        if is_binary {
            self.sessions[idx].editor = None;
            if let Some(ui) = self.ui() {
                let name = self.sessions[idx].relative_name(&path);
                ui.set_editor_title(SharedString::from(format!("{name} (binary — not opened)")));
                ui.set_editor_dirty(false);
                ui.set_editor_frame(Image::default());
            }
            return;
        }

        let scale = self.scale();
        let opened = EditorState::open(
            &mut self.font_system.borrow_mut(),
            syntax_system(),
            &path,
            self.font_family,
            self.config.font_size * scale,
            self.theme,
        );
        match opened {
            Ok(editor) => {
                self.sessions[idx].editor = Some(editor);
                self.apply_editor_size();
                self.render_editor();
                self.update_chrome();
            }
            Err(err) => eprintln!("tigriden: {err}"),
        }
    }

    /// Opens a read-only diff of `path` vs HEAD in the editor pane.
    fn open_diff_view(&mut self, idx: usize, path: PathBuf) {
        if self.sessions[idx].editor.as_ref().is_some_and(|e| e.dirty && !e.read_only) {
            self.active = idx;
            self.show_banner(Banner::Unsaved(PendingAction::OpenDiff(idx, path)));
            return;
        }
        self.active = idx;
        let session = &mut self.sessions[idx];
        session.diff_gen += 1;
        let generation = session.diff_gen;
        if let Some(worker) = &session.git {
            worker.send(crate::git::Job::Diff { generation, path });
        }
    }

    fn diff_ready(&mut self, root: &Path, generation: u64, path: PathBuf, text: String) {
        let Some(idx) = self.sessions.iter().position(|s| s.root == root) else { return };
        if self.sessions[idx].diff_gen != generation {
            return;
        }
        let scale = self.scale();
        let opened = EditorState::open_diff(
            &mut self.font_system.borrow_mut(),
            syntax_system(),
            &path,
            &text,
            self.font_family,
            self.config.font_size * scale,
            self.theme,
        );
        match opened {
            Ok(editor) => {
                self.sessions[idx].viewer = None;
                self.sessions[idx].editor = Some(editor);
                self.apply_editor_size();
                self.render_editor();
                self.update_chrome();
            }
            Err(err) => eprintln!("tigriden: {err}"),
        }
    }

    pub fn editor_key(&mut self, text: &str, mods: Mods) -> bool {
        if self.viewer_zoom_key(text, &mods) {
            return true;
        }
        if self.viewer_clipboard_key(text, &mods) {
            return true;
        }
        if self.viewer_scroll_key(text, &mods) {
            return true;
        }
        let Some(session) = self.sessions.get_mut(self.active) else { return false };
        let Some(editor) = session.editor.as_mut() else { return false };
        let outcome = editor.handle_key(
            &mut self.font_system.borrow_mut(),
            &mut self.clipboard,
            text,
            &mods,
        );
        match outcome {
            KeyOutcome::Save => {
                self.save_editor();
                true
            }
            KeyOutcome::Consumed => {
                self.render_editor();
                self.update_chrome();
                true
            }
            KeyOutcome::Ignored => false,
        }
    }

    /// Cmd+= / Cmd+- / Cmd+0 zoom the viewer (images, PDF pages and the
    /// typeset LaTeX page).
    fn viewer_zoom_key(&mut self, text: &str, mods: &Mods) -> bool {
        if !mods.meta || mods.ctrl || mods.alt {
            return false;
        }
        let Some(session) = self.sessions.get_mut(self.active) else { return false };
        let Some(viewer_state) = session.viewer.as_mut() else { return false };
        let handled = match text.chars().next() {
            Some('=') | Some('+') => {
                viewer_state.zoom_by(&mut self.font_system.borrow_mut(), 1.25);
                true
            }
            Some('-') => {
                viewer_state.zoom_by(&mut self.font_system.borrow_mut(), 0.8);
                true
            }
            Some('0') => {
                viewer_state.zoom_reset(&mut self.font_system.borrow_mut());
                true
            }
            _ => false,
        };
        if handled {
            self.render_editor();
        }
        handled
    }

    /// Cmd+C / Cmd+X copy the viewer's text selection (the view is read-only,
    /// so cut copies too); Cmd+A selects all text. Page-rendered PDFs have no
    /// selectable glyphs, so copy falls back to the whole extracted text.
    fn viewer_clipboard_key(&mut self, text: &str, mods: &Mods) -> bool {
        if !mods.meta || mods.ctrl || mods.alt {
            return false;
        }
        let Some(session) = self.sessions.get_mut(self.active) else { return false };
        let Some(viewer_state) = session.viewer.as_mut() else { return false };
        match text.chars().next().map(|c| c.to_ascii_lowercase()) {
            Some('c') | Some('x') => {
                let copied =
                    viewer_state.selected_text().or_else(|| viewer_state.whole_document_text());
                if let (Some(cb), Some(copied)) = (self.clipboard.as_mut(), copied) {
                    let _ = cb.set_text(copied);
                }
                true
            }
            Some('a') => {
                if viewer_state.select_all() {
                    self.render_editor();
                }
                true
            }
            _ => false,
        }
    }

    /// PageUp/PageDown, Home/End and arrow keys scroll the viewer; Escape
    /// drops the text selection.
    fn viewer_scroll_key(&mut self, text: &str, mods: &Mods) -> bool {
        if mods.ctrl || mods.alt || mods.meta || mods.shift {
            return false;
        }
        let scale = self.scale();
        let view_h = self.editor_view.1 * scale;
        let line = self.config.font_size * scale * 3.0;
        let Some(session) = self.sessions.get_mut(self.active) else { return false };
        let Some(viewer_state) = session.viewer.as_mut() else { return false };
        match text.chars().next() {
            Some(keys::K_PAGE_UP) => viewer_state.scroll_page(view_h, false),
            Some(keys::K_PAGE_DOWN) => viewer_state.scroll_page(view_h, true),
            Some(keys::K_HOME) => viewer_state.scroll_home(false),
            Some(keys::K_END) => viewer_state.scroll_home(true),
            Some(keys::K_UP) => viewer_state.scroll_by(0.0, line),
            Some(keys::K_DOWN) => viewer_state.scroll_by(0.0, -line),
            Some('\u{001b}') => {
                if !viewer_state.clear_selection() {
                    return true;
                }
            }
            _ => return false,
        }
        self.render_editor();
        true
    }

    /// Header magnifier buttons: same steps as Cmd+= / Cmd+-.
    pub fn viewer_zoom_in(&mut self) {
        self.viewer_zoom_step(1.25);
    }

    pub fn viewer_zoom_out(&mut self) {
        self.viewer_zoom_step(0.8);
    }

    fn viewer_zoom_step(&mut self, factor: f32) {
        let Some(session) = self.sessions.get_mut(self.active) else { return };
        let Some(viewer_state) = session.viewer.as_mut() else { return };
        viewer_state.zoom_by(&mut self.font_system.borrow_mut(), factor);
        self.render_editor();
    }

    pub fn editor_mouse(&mut self, kind: i32, x: f32, y: f32) {
        let scale = self.scale();
        let view_h = self.editor_view.1 * scale;
        let Some(session) = self.sessions.get_mut(self.active) else { return };
        if let Some(viewer_state) = session.viewer.as_mut() {
            if viewer_state.handle_mouse(kind, x * scale, y * scale, view_h) {
                self.render_editor();
            }
            return;
        }
        let Some(editor) = session.editor.as_mut() else { return };
        editor.handle_mouse(
            &mut self.font_system.borrow_mut(),
            kind,
            (x * scale) as i32,
            (y * scale) as i32,
        );
        if kind != 1 {
            self.render_editor();
        }
    }

    /// `zoom` is set while Ctrl/Cmd is held: the wheel then zooms the viewer
    /// (images and PDF pages) instead of scrolling it. Slint's own modifier
    /// bookkeeping misses ⌘ during scroll on macOS, so ask the OS directly.
    pub fn editor_wheel(&mut self, delta_x: f32, delta_y: f32, zoom: bool) {
        let zoom = zoom || zoom_modifier_down();
        // TIGRIDEN_DEBUG_WHEEL=1: trace wheel events to diagnose zoom issues.
        if std::env::var_os("TIGRIDEN_DEBUG_WHEEL").is_some() {
            let viewer = self
                .sessions
                .get(self.active)
                .and_then(|s| s.viewer.as_ref())
                .map(|v| v.zoomable())
                .map_or("none".to_string(), |z| format!("zoomable={z}"));
            #[cfg(target_os = "macos")]
            let raw = crate::mac::modifier_flags();
            #[cfg(not(target_os = "macos"))]
            let raw = 0usize;
            eprintln!(
                "wheel dx={delta_x:.1} dy={delta_y:.1} zoom-mod={zoom} native-mod={} raw=0x{raw:x} viewer:{viewer}",
                zoom_modifier_down()
            );
        }
        let scale = self.scale();
        let Some(session) = self.sessions.get_mut(self.active) else { return };
        if let Some(viewer_state) = session.viewer.as_mut() {
            if zoom {
                let factor = (1.0 + delta_y * 0.002 * scale).clamp(0.5, 2.0);
                viewer_state.zoom_by(&mut self.font_system.borrow_mut(), factor);
                self.throttled_viewer_render(std::time::Duration::from_millis(33));
            } else {
                viewer_state.scroll_by(delta_x * scale, delta_y * scale);
                self.throttled_viewer_render(std::time::Duration::from_millis(15));
            }
            return;
        }
        let Some(editor) = session.editor.as_mut() else { return };
        editor.scroll(&mut self.font_system.borrow_mut(), delta_y * scale);
        self.render_editor();
    }

    /// Wheel events arrive at up to 120/s; painting every one outruns the
    /// frame budget and backlogs the event queue, which reads as lag (and
    /// delays modifier flag changes queued behind the wheel events). Paint at
    /// most once per `frame`, with a trailing shot for the final state.
    fn throttled_viewer_render(&mut self, frame: std::time::Duration) {
        if self.last_zoom_render.elapsed() >= frame {
            self.last_zoom_render = std::time::Instant::now();
            self.render_editor();
        } else if !self.zoom_render_armed {
            self.zoom_render_armed = true;
            let app_id = self.id;
            slint::Timer::single_shot(frame, move || {
                with_app_id(app_id, |app| {
                    app.zoom_render_armed = false;
                    app.last_zoom_render = std::time::Instant::now();
                    app.render_editor();
                });
            });
        }
    }

    pub fn editor_resized(&mut self, w: f32, h: f32) {
        self.editor_view = (w, h);
        self.apply_editor_size();
        self.render_editor();
        self.sync_web();
    }

    fn apply_editor_size(&mut self) {
        let scale = self.scale();
        let (w, h) = self.editor_view;
        let Some(session) = self.sessions.get_mut(self.active) else { return };
        if let Some(editor) = session.editor.as_mut() {
            editor.set_viewport(&mut self.font_system.borrow_mut(), w * scale, h * scale);
        }
        if let Some(viewer_state) = session.viewer.as_mut() {
            viewer_state.set_viewport(&mut self.font_system.borrow_mut(), w * scale, h * scale);
        }
    }

    pub fn save_editor(&mut self) {
        let Some(session) = self.sessions.get_mut(self.active) else { return };
        let Some(editor) = session.editor.as_mut() else { return };
        if let Err(err) = editor.save() {
            eprintln!("tigriden: save failed: {err}");
        }
        self.render_editor();
        self.update_chrome();
    }

    fn render_editor(&mut self) {
        let Some(ui) = self.ui() else { return };
        let scale = self.scale();
        let (w, h) = ((self.editor_view.0 * scale) as u32, (self.editor_view.1 * scale) as u32);
        let Some(session) = self.sessions.get_mut(self.active) else { return };
        if w == 0 || h == 0 {
            return;
        }
        if let Some(viewer_state) = session.viewer.as_mut() {
            let buffer =
                viewer_state.render(&mut self.font_system.borrow_mut(), &mut self.swash_cache, w, h);
            #[cfg(feature = "framedump")]
            dump_frame("editor", &buffer);
            ui.set_editor_frame(Image::from_rgba8_premultiplied(buffer));
            // Rendered views are read-only, so the menu offers no Paste.
            ui.set_editor_can_copy(viewer_state.can_copy());
            ui.set_editor_can_paste(false);
            return;
        }
        let Some(editor) = session.editor.as_mut() else {
            ui.set_editor_frame(Image::default());
            ui.set_editor_can_copy(false);
            ui.set_editor_can_paste(false);
            return;
        };
        let (can_copy, can_paste) = (editor.has_selection(), !editor.read_only);
        let buffer = editor.render(&mut self.font_system.borrow_mut(), &mut self.swash_cache, w, h);
        #[cfg(feature = "framedump")]
        dump_frame("editor", &buffer);
        ui.set_editor_frame(Image::from_rgba8_premultiplied(buffer));
        ui.set_editor_can_copy(can_copy);
        ui.set_editor_can_paste(can_paste);
    }

    /// Right-click menu on the editor/viewer pane: 0 = copy, 1 = paste,
    /// 2 = select all. Routed through the Cmd-key path so the editor and the
    /// read-only viewer both behave exactly as they do from the keyboard.
    pub fn editor_context(&mut self, action: i32) {
        let key = match action {
            0 => "c",
            1 => "v",
            2 => "a",
            _ => return,
        };
        self.editor_key(key, Mods { ctrl: false, alt: false, meta: true, shift: false });
    }

    // ----- terminal -----

    /// A program's output arrives in as many chunks as it cares to write, and
    /// the reader arms a repaint for each one. Painting them all costs a full
    /// pane buffer per chunk, which outruns the frame budget and leaves the
    /// main thread no room to handle keys: the terminal stops echoing what is
    /// typed. Paint at most once per frame interval, and leave `frame_pending`
    /// set while the wait runs so the reader queues nothing more; the timer
    /// below paints whatever the terminal holds when it fires.
    pub fn term_repaint(&mut self, id: u64) {
        let Some((si, ti)) = self.find_term(id) else { return };
        if si != self.active || ti != self.sessions[si].active_term {
            self.sessions[si].terms[ti].frame_pending.store(false, Ordering::Release);
            return;
        }
        let frame = self.config.term_frame();
        let since = self.last_term_render.elapsed();
        if since >= frame {
            self.term_repaint_now(id);
            return;
        }
        let app_id = self.id;
        slint::Timer::single_shot(frame - since, move || {
            with_app_id(app_id, |app| app.term_repaint_now(id));
        });
    }

    /// Clears the pending flag before painting, not after, so output arriving
    /// during the paint arms the next frame instead of being dropped.
    fn term_repaint_now(&mut self, id: u64) {
        let Some((si, ti)) = self.find_term(id) else { return };
        self.last_term_render = std::time::Instant::now();
        self.sessions[si].terms[ti].frame_pending.store(false, Ordering::Release);
        if si == self.active && ti == self.sessions[si].active_term {
            self.render_term();
        }
    }

    pub fn term_exited(&mut self, id: u64) {
        let is_visible = self
            .find_term(id)
            .is_some_and(|(si, ti)| si == self.active && ti == self.sessions[si].active_term);
        if is_visible {
            self.update_chrome();
        }
    }

    pub fn term_key(&mut self, text: &str, mods: Mods) -> bool {
        if mods.meta {
            return self.term_shortcut(text);
        }
        if self.term_scroll_key(text, &mods) {
            return true;
        }
        let Some(handle) = self.sessions.get_mut(self.active).and_then(Session::active_term_mut)
        else {
            return false;
        };
        let (mode, scrolled) = {
            let term = handle.term.term.lock();
            (*term.mode(), term.grid().display_offset() != 0)
        };
        match keys::encode(text, &mods, mode) {
            Some(bytes) => {
                {
                    let mut term = handle.term.term.lock();
                    if term.selection.is_some() {
                        term.selection = None;
                    }
                    if scrolled {
                        term.scroll_display(Scroll::Bottom);
                    }
                }
                handle.term.write(bytes);
                true
            }
            None => false,
        }
    }

    fn term_shortcut(&mut self, text: &str) -> bool {
        match text.chars().next().map(|c| c.to_ascii_lowercase()) {
            Some('c') => {
                let selected = self
                    .sessions
                    .get(self.active)
                    .and_then(Session::active_term)
                    .and_then(|h| h.term.term.lock().selection_to_string());
                if let (Some(text), Some(cb)) = (selected, self.clipboard.as_mut()) {
                    if !text.is_empty() {
                        let _ = cb.set_text(text);
                    }
                }
                true
            }
            Some('v') => {
                let pasted = self.clipboard.as_mut().and_then(|cb| cb.get_text().ok());
                let handle = self.sessions.get_mut(self.active).and_then(Session::active_term_mut);
                if let (Some(text), Some(handle)) = (pasted, handle) {
                    let mode = *handle.term.term.lock().mode();
                    handle.term.write(keys::encode_paste(&text, mode));
                }
                true
            }
            _ => false,
        }
    }

    /// Right-click menu on the terminal: 0 = copy, 1 = paste, 2 = select all.
    pub fn term_context(&mut self, action: i32) {
        match action {
            0 => {
                self.term_shortcut("c");
            }
            1 => {
                self.term_shortcut("v");
            }
            2 => self.term_select_all(),
            _ => {}
        }
    }

    /// Selects the whole grid, scrollback included.
    fn term_select_all(&mut self) {
        let Some(handle) = self.sessions.get_mut(self.active).and_then(Session::active_term_mut)
        else {
            return;
        };
        {
            let mut term = handle.term.term.lock();
            let (top, bottom, last_col) = {
                let grid = term.grid();
                (
                    grid.topmost_line(),
                    grid.bottommost_line(),
                    Column(grid.columns().saturating_sub(1)),
                )
            };
            let mut selection =
                Selection::new(SelectionType::Simple, Point::new(top, Column(0)), Side::Left);
            selection.update(Point::new(bottom, last_col), Side::Right);
            term.selection = Some(selection);
        }
        self.render_term();
    }

    /// kind: 0 = down, 1 = up, 2 = move, 3 = double-click (logical px).
    pub fn term_mouse(&mut self, kind: i32, x: f32, y: f32) {
        let (cell_w, cell_h) = self.ensure_renderer();
        let scale = self.scale();
        let px = (x * scale).max(0.0) as u32;
        let py = (y * scale).max(0.0) as u32;
        let side = if px % cell_w.max(1) < cell_w / 2 { Side::Left } else { Side::Right };
        let mouse_down = &mut self.term_mouse_down;
        let Some(handle) = self.sessions.get_mut(self.active).and_then(Session::active_term_mut)
        else {
            return;
        };
        let col = ((px / cell_w.max(1)) as usize).min(handle.term.cols.saturating_sub(1) as usize);
        let row = ((py / cell_h.max(1)) as usize).min(handle.term.rows.saturating_sub(1) as usize);
        // Remembered for the wheel, which has to report where the pointer is
        // to applications that read the mouse.
        self.term_mouse_cell = (col, row);
        {
            let mut term = handle.term.term.lock();
            let point = viewport_to_point(term.grid().display_offset(), Point::new(row, Column(col)));
            match kind {
                0 => {
                    *mouse_down = true;
                    term.selection = Some(Selection::new(SelectionType::Simple, point, side));
                }
                2 if *mouse_down => {
                    if let Some(selection) = term.selection.as_mut() {
                        selection.update(point, side);
                    }
                }
                1 => {
                    *mouse_down = false;
                    let empty = match &term.selection {
                        Some(selection) => selection.to_range(&term).is_none(),
                        None => true,
                    };
                    if empty {
                        term.selection = None;
                    }
                }
                3 => {
                    term.selection = Some(Selection::new(SelectionType::Semantic, point, side));
                }
                _ => return,
            }
        }
        self.render_term();
    }

    /// Scrollback navigation, following the usual terminal convention:
    /// Shift+PageUp/PageDown page through history and Shift+Home/End jump to
    /// its ends, while the unshifted keys still reach the shell. Returns true
    /// when the key was consumed as a scroll.
    ///
    /// Full-screen apps (vim, less, the agent TUIs) manage their own
    /// scrollback, so on the alternate screen every key goes through.
    fn term_scroll_key(&mut self, text: &str, mods: &Mods) -> bool {
        if !mods.shift || mods.ctrl || mods.alt {
            return false;
        }
        let Some(key) = text.chars().next() else { return false };
        let scroll = match key {
            keys::K_PAGE_UP => Scroll::PageUp,
            keys::K_PAGE_DOWN => Scroll::PageDown,
            keys::K_HOME => Scroll::Top,
            keys::K_END => Scroll::Bottom,
            // Shift+arrows scroll a line at a time.
            keys::K_UP => Scroll::Delta(1),
            keys::K_DOWN => Scroll::Delta(-1),
            _ => return false,
        };
        let Some(handle) = self.sessions.get(self.active).and_then(Session::active_term)
        else {
            return false;
        };
        {
            let mut term = handle.term.term.lock();
            if term.mode().contains(TermMode::ALT_SCREEN) {
                return false;
            }
            term.scroll_display(scroll);
        }
        self.render_term();
        true
    }

    pub fn term_wheel(&mut self, delta: f32) {
        let Some(renderer) = self.term_renderer.as_ref() else { return };
        let cell_h_logical = renderer.cell_h as f32 / self.scale().max(0.01);
        self.wheel_accum += delta / cell_h_logical.max(1.0);
        let lines = self.wheel_accum as i32;
        if lines == 0 {
            return;
        }
        self.wheel_accum -= lines as f32;
        let Some(handle) = self.sessions.get_mut(self.active).and_then(Session::active_term_mut)
        else {
            return;
        };
        let mode = *handle.term.term.lock().mode();
        // Full-screen apps (vim, less, the agent TUIs) draw on the alternate
        // screen, which keeps no scrollback of its own — scrolling its display
        // moves nothing, so the wheel would feel dead. What the application
        // wants instead depends on what it negotiated.
        if mode.contains(TermMode::ALT_SCREEN) {
            let steps = lines.unsigned_abs().min(WHEEL_MAX_STEPS) as usize;
            let up = lines > 0;
            let bytes = if mode.intersects(TermMode::MOUSE_MODE) {
                // It asked to hear about the mouse, so report the wheel and
                // let it scroll whichever of its panes is under the pointer.
                // One notch per few lines, since an application moves several
                // lines per notch; sending one each would scroll far too fast.
                let notches = (steps / WHEEL_LINES_PER_NOTCH).max(1);
                let (col, row) = self.term_mouse_cell;
                keys::encode_wheel(up, col, row, mode).repeat(notches)
            } else if mode.contains(TermMode::ALTERNATE_SCROLL) {
                // Otherwise fall back to the arrow keys, the same answer xterm
                // gives, so the application scrolls its own view.
                let arrow = if up { keys::K_UP } else { keys::K_DOWN };
                let mods = Mods { ctrl: false, alt: false, meta: false, shift: false };
                match keys::encode(&arrow.to_string(), &mods, mode) {
                    Some(bytes) => bytes.repeat(steps),
                    None => return,
                }
            } else {
                return;
            };
            handle.term.write(bytes);
            return;
        }
        handle.term.term.lock().scroll_display(Scroll::Delta(lines));
        self.render_term();
    }

    /// Test aid: (history lines, display offset, on the alternate screen, text
    /// of the top visible row) for the active terminal.
    #[cfg(feature = "framedump")]
    fn scroll_probe(&self) -> (usize, usize, bool, String) {
        let Some(handle) = self.sessions.get(self.active).and_then(Session::active_term) else {
            return (0, 0, false, String::new());
        };
        let term = handle.term.term.lock();
        let grid = term.grid();
        // Every non-blank visible row, so a probe can look for whatever the
        // application drew in response to input.
        let screen: Vec<String> = (0..grid.screen_lines() as i32)
            .map(|line| {
                grid[alacritty_terminal::index::Line(line)]
                    .into_iter()
                    .map(|cell| cell.c)
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .filter(|row| !row.trim().is_empty())
            .collect();
        (
            grid.history_size(),
            grid.display_offset(),
            term.mode().contains(TermMode::ALT_SCREEN),
            screen.join(" ⏎ "),
        )
    }

    pub fn term_resized(&mut self, w: f32, h: f32) {
        self.term_view = (w, h);
        if !self.resize_timer_armed {
            self.resize_timer_armed = true;
            let app_id = self.id;
            slint::Timer::single_shot(std::time::Duration::from_millis(50), move || {
                with_app_id(app_id, |app| {
                    app.resize_timer_armed = false;
                    app.apply_term_size();
                    app.render_term();
                });
            });
        }
    }

    fn apply_term_size(&mut self) {
        let (cell_w, cell_h) = self.ensure_renderer();
        let scale = self.scale();
        let (w_px, h_px) = ((self.term_view.0 * scale) as u32, (self.term_view.1 * scale) as u32);
        if w_px == 0 || h_px == 0 {
            return;
        }
        let (cols, rows) = self.term_renderer.as_ref().unwrap().grid_size(w_px, h_px);
        if let Some(handle) = self.sessions.get_mut(self.active).and_then(Session::active_term_mut) {
            handle.term.resize(cols, rows, (cell_w as u16, cell_h as u16));
        }
    }

    fn render_term(&mut self) {
        let Some(ui) = self.ui() else { return };
        let scale = self.scale();
        let (w_px, h_px) = ((self.term_view.0 * scale) as u32, (self.term_view.1 * scale) as u32);
        if w_px == 0 || h_px == 0 || self.sessions.is_empty() {
            return;
        }
        self.ensure_renderer();
        let focused = ui.get_term_focused();
        let Some(handle) = self.sessions[self.active].active_term() else { return };
        let term = handle.term.term.lock();
        let renderer = self.term_renderer.as_mut().unwrap();
        let buffer = renderer.render(
            &mut self.font_system.borrow_mut(),
            &mut self.swash_cache,
            &term,
            self.theme,
            focused,
            w_px,
            h_px,
        );
        // Whether the right-click menu's Copy has anything to act on.
        let has_selection =
            term.selection.as_ref().is_some_and(|s| s.to_range(&term).is_some());
        drop(term);
        #[cfg(feature = "framedump")]
        dump_frame("term", &buffer);
        ui.set_term_frame(Image::from_rgba8_premultiplied(buffer));
        ui.set_term_can_copy(has_selection);
    }

    pub fn preset_clicked(&mut self, idx: usize) {
        let Some(preset) = self.presets.get(idx) else { return };
        let mut bytes = preset.command.clone().into_bytes();
        if preset.send_enter {
            bytes.push(b'\r');
        }
        if let Some(handle) = self.sessions.get_mut(self.active).and_then(Session::active_term_mut) {
            handle.term.write(bytes);
        }
        if let Some(ui) = self.ui() {
            ui.invoke_focus_terminal();
        }
    }

    // ----- file drop -----

    pub fn file_drop_hover(&mut self, hovering: bool) {
        if hovering && !self.sessions.is_empty() {
            self.track_drop_pointer();
            if let Some(ui) = self.ui() {
                ui.set_term_overlay(SharedString::from(
                    "release over the file panel to copy, over the terminal to insert the path",
                ));
            }
        } else {
            self.finish_drop();
            self.update_chrome();
        }
    }

    /// Polls the pointer while a Finder drag is in flight. winit reports the
    /// dragged paths but no coordinates and no motion events, so the only way
    /// to know where the drop lands is to ask AppKit where the mouse is.
    fn track_drop_pointer(&mut self) {
        self.update_drop_row();
        if self.drop_timer.is_some() {
            return;
        }
        let app_id = self.id;
        let timer = slint::Timer::default();
        timer.start(
            slint::TimerMode::Repeated,
            std::time::Duration::from_millis(40),
            move || with_app_id(app_id, |app| app.update_drop_row()),
        );
        self.drop_timer = Some(timer);
    }

    /// Stops the highlight but keeps the resolved target for a moment: a
    /// multi-file drop arrives as one `DroppedFile` event per file, and AppKit
    /// may report the drag as exited just before delivering them, so clearing
    /// the target eagerly would scatter the files.
    fn finish_drop(&mut self) {
        self.drop_timer = None;
        if let Some(ui) = self.ui() {
            ui.set_tree_drop_active(false);
            ui.set_tree_drop_row(-1);
        }
        let app_id = self.id;
        slint::Timer::single_shot(std::time::Duration::from_millis(200), move || {
            with_app_id(app_id, |app| app.drop_row = None);
        });
    }

    /// Maps the pointer onto a file-panel row and highlights it.
    fn update_drop_row(&mut self) {
        let row = self.pointer_row();
        self.drop_row = row;
        if let Some(ui) = self.ui() {
            ui.set_tree_drop_active(self.pointer_in_panel());
            ui.set_tree_drop_row(row.map(|r| r as i32).unwrap_or(-1));
        }
    }

    /// Pointer position in Slint's logical window coordinates, or None when it
    /// is outside this window.
    fn pointer_in_window(&self) -> Option<(f32, f32)> {
        let point = crate::mac::pointer_location()?;
        let ui = self.ui()?;
        let window = ui.window();
        let scale = window.scale_factor();
        let size = window.size().to_logical(scale);
        // AppKit's screen space has its origin bottom-left of the primary
        // display; winit's window position is top-left of the same space.
        let (origin, screen_height) = window.with_winit_window(|w| {
            let pos = w.inner_position().ok()?.to_logical::<f64>(scale as f64);
            // The primary display carries the menu bar and anchors AppKit's
            // global space; its height is what flips the Y axis.
            let primary = w.primary_monitor()?;
            let height = primary.size().height as f64 / primary.scale_factor();
            Some(((pos.x, pos.y), height))
        })??;
        let x = point.x - origin.0;
        let y = (screen_height - point.y) - origin.1;
        let inside = x >= 0.0 && y >= 0.0 && x < size.width as f64 && y < size.height as f64;
        inside.then_some((x as f32, y as f32))
    }

    fn pointer_in_panel(&self) -> bool {
        let Some((x, y)) = self.pointer_in_window() else { return false };
        let Some(ui) = self.ui() else { return false };
        let left = ui.get_tree_list_left();
        let top = ui.get_tree_list_top();
        x >= left
            && x < left + ui.get_tree_list_width()
            && y >= top
            && y < top + ui.get_tree_list_height()
    }

    /// Hit-tests the pointer against the row list. Rows have fixed heights
    /// (session headers are 1.2×), so the list's scroll offset plus the row
    /// kinds is enough to find the row without asking Slint.
    fn pointer_row(&self) -> Option<usize> {
        let (x, y) = self.pointer_in_window()?;
        let ui = self.ui()?;
        let left = ui.get_tree_list_left();
        let top = ui.get_tree_list_top();
        if x < left || x >= left + ui.get_tree_list_width() {
            return None;
        }
        if y < top || y >= top + ui.get_tree_list_height() {
            return None;
        }
        let theme = ui.global::<UiTheme>();
        let row_height = theme.get_row_height();
        if row_height <= 0.0 {
            return None;
        }
        let mut offset = top - ui.get_tree_scroll_y();
        for id in 0..self.row_map.len() {
            let height = self.row_height(id, row_height);
            if y >= offset && y < offset + height {
                return Some(id);
            }
            offset += height;
        }
        None
    }

    /// A drop on the file panel copies the file in; anywhere else it keeps the
    /// old behaviour of typing the (escaped) path into the active terminal,
    /// the way native terminals do.
    pub fn file_dropped(&mut self, path: PathBuf) {
        let target = self.drop_row.and_then(|id| self.row_target(id as i32)).or_else(|| {
            // Dropped on the panel but below the last row: the active
            // session's root.
            let session = self.sessions.get(self.active)?;
            self.pointer_in_panel().then(|| (self.active, session.root.clone(), true))
        });
        if let Some((idx, row_path, is_dir)) = target {
            let dir = if is_dir {
                row_path
            } else {
                row_path.parent().map(Path::to_path_buf).unwrap_or(row_path)
            };
            self.place_file(idx, &path, &dir, false);
            self.finish_drop();
            self.refresh_dir(idx, &dir);
            self.update_chrome();
            return;
        }
        self.finish_drop();
        let escaped = shell_escape(&path.display().to_string());
        let Some(handle) = self.sessions.get_mut(self.active).and_then(Session::active_term_mut)
        else {
            self.update_chrome();
            return;
        };
        let mode = *handle.term.term.lock().mode();
        handle.term.write(keys::encode_paste(&format!("{escaped} "), mode));
        if let Some(ui) = self.ui() {
            ui.invoke_focus_terminal();
        }
        self.update_chrome();
    }

    // ----- tree context menu -----

    /// Resolves a row to (session index, path, is_dir).
    fn row_target(&self, row_id: i32) -> Option<(usize, PathBuf, bool)> {
        match self.row_map.get(row_id as usize)? {
            RowTarget::Header(i) => Some((*i, self.sessions.get(*i)?.root.clone(), true)),
            RowTarget::Dir(i, p) => Some((*i, p.clone(), true)),
            RowTarget::File(i, p) => Some((*i, p.clone(), false)),
            RowTarget::ChangesHeader(i) => Some((*i, self.sessions.get(*i)?.root.clone(), true)),
            RowTarget::Change(i, p, _) => Some((*i, p.clone(), false)),
        }
    }

    /// Picks a non-clashing sibling name by appending " 2", " 3", ….
    fn unique_path(path: &Path) -> PathBuf {
        if !path.exists() {
            return path.to_path_buf();
        }
        let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let ext = path.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
        let parent = path.parent().unwrap_or(Path::new("."));
        (2..)
            .map(|n| parent.join(format!("{stem} {n}{ext}")))
            .find(|p| !p.exists())
            .unwrap()
    }

    fn copy_recursive(from: &Path, to: &Path) -> std::io::Result<()> {
        if from.is_dir() {
            std::fs::create_dir_all(to)?;
            for entry in std::fs::read_dir(from)? {
                let entry = entry?;
                Self::copy_recursive(&entry.path(), &to.join(entry.file_name()))?;
            }
        } else {
            std::fs::copy(from, to)?;
        }
        Ok(())
    }

    fn open_name_dialog(&mut self, title: String, initial: &str, action: NameAction) {
        self.pending_name = Some(action);
        if let Some(ui) = self.ui() {
            ui.set_name_dialog_title(SharedString::from(title));
            ui.set_name_dialog_value(SharedString::from(initial));
            ui.set_name_dialog_visible(true);
        }
        self.sync_web();
    }

    fn close_name_dialog(&mut self) {
        self.pending_name = None;
        if let Some(ui) = self.ui() {
            ui.set_name_dialog_visible(false);
        }
        self.sync_web();
    }

    /// Refreshes a directory listing right away instead of waiting for the
    /// watcher debounce.
    fn refresh_dir(&mut self, session_idx: usize, dir: &Path) {
        if let Some(session) = self.sessions.get_mut(session_idx) {
            session.tree.invalidate([dir.to_path_buf()]);
        }
        self.rebuild_tree();
    }

    pub fn tree_context(&mut self, action: i32, row_id: i32) {
        // Discard Changes: only meaningful on a Changes-panel row.
        if action == 9 {
            if let Some(RowTarget::Change(idx, path, status)) =
                self.row_map.get(row_id as usize).cloned()
            {
                self.active = idx;
                self.show_banner(Banner::ConfirmDiscard(idx, path, status));
            }
            return;
        }
        // Discard All: only meaningful on the Changes subheader.
        if action == 10 {
            if let Some(RowTarget::ChangesHeader(idx)) = self.row_map.get(row_id as usize).cloned()
            {
                if !self.sessions[idx].changes.is_empty() {
                    self.active = idx;
                    self.show_banner(Banner::ConfirmDiscardAll(idx));
                }
            }
            return;
        }
        let Some((idx, path, is_dir)) = self.row_target(row_id) else { return };
        // Where "New File/Folder" creates: the dir itself, or a file's parent.
        let create_dir = if is_dir {
            path.clone()
        } else {
            path.parent().map(Path::to_path_buf).unwrap_or_else(|| path.clone())
        };
        let shown_name =
            path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        match action {
            0 => self.open_name_dialog(
                format!("New file in {}", create_dir.display()),
                "",
                NameAction::NewFile(idx, create_dir),
            ),
            1 => self.open_name_dialog(
                format!("New folder in {}", create_dir.display()),
                "",
                NameAction::NewFolder(idx, create_dir),
            ),
            2 => reveal_in_file_manager(&path),
            3 => open_with_default_app(&path),
            4 => {
                if let Some(cb) = self.clipboard.as_mut() {
                    let _ = cb.set_text(path.display().to_string());
                }
            }
            5 => {
                let rel = self
                    .sessions
                    .get(idx)
                    .map(|s| s.relative_name(&path))
                    .unwrap_or_else(|| path.display().to_string());
                if let Some(cb) = self.clipboard.as_mut() {
                    let _ = cb.set_text(rel);
                }
            }
            6 => {
                let stem =
                    path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                let ext = path
                    .extension()
                    .map(|e| format!(".{}", e.to_string_lossy()))
                    .unwrap_or_default();
                let target = Self::unique_path(
                    &path.parent().unwrap_or(Path::new(".")).join(format!("{stem} copy{ext}")),
                );
                if let Err(err) = Self::copy_recursive(&path, &target) {
                    eprintln!("tigriden: duplicate failed: {err}");
                }
                let parent = path.parent().map(Path::to_path_buf).unwrap_or_default();
                self.refresh_dir(idx, &parent);
            }
            7 => self.open_name_dialog(
                format!("Rename {shown_name}"),
                &shown_name,
                NameAction::Rename(idx, path),
            ),
            8 => self.confirm_trash(idx, path),
            11 => self.clip_files(idx, path, true),
            12 => self.clip_files(idx, path, false),
            13 => self.paste_files(idx, create_dir),
            _ => {}
        }
    }

    // ----- file manager -----

    /// Asks before trashing; session roots are closed instead, since removing
    /// the folder a window is watching is never what a Delete meant.
    fn confirm_trash(&mut self, idx: usize, path: PathBuf) {
        if self.sessions.get(idx).is_some_and(|s| s.root == path) {
            self.close_session(idx);
            return;
        }
        self.show_banner(Banner::ConfirmTrash(idx, path));
    }

    fn trash_path(&mut self, idx: usize, path: PathBuf) {
        if let Err(err) = Self::move_to_trash(&path) {
            eprintln!("tigriden: trash failed: {err}");
            return;
        }
        self.forget_path(idx, &path);
        if self.selected.as_ref().is_some_and(|(_, p)| p.starts_with(&path)) {
            self.selected = None;
        }
        let parent = path.parent().map(Path::to_path_buf).unwrap_or_default();
        self.refresh_dir(idx, &parent);
        self.update_chrome();
    }

    /// Windows: the Recycle Bin, so Explorer can restore the file.
    #[cfg(windows)]
    fn move_to_trash(path: &Path) -> Result<(), String> {
        trash::delete(path).map_err(|e| e.to_string())
    }

    /// Elsewhere: ~/.Trash, under a fresh name if one is already there.
    #[cfg(not(windows))]
    fn move_to_trash(path: &Path) -> Result<(), String> {
        let trash = dirs::home_dir().map(|h| h.join(".Trash")).ok_or("no home folder")?;
        let target = Self::unique_path(&trash.join(path.file_name().unwrap_or_default()));
        Self::move_path(path, &target).map_err(|e| e.to_string())
    }

    /// Drops any editor/viewer showing `path` (or something inside it) after
    /// it moved away or vanished.
    fn forget_path(&mut self, idx: usize, path: &Path) {
        let Some(session) = self.sessions.get_mut(idx) else { return };
        if session.editor.as_ref().is_some_and(|e| e.path.starts_with(path)) {
            session.editor = None;
        }
        if session.viewer.as_ref().is_some_and(|v| v.path.starts_with(path)) {
            session.viewer = None;
        }
        if session.editor.is_none() && session.viewer.is_none() {
            if let Some(ui) = self.ui() {
                ui.set_editor_frame(Image::default());
            }
        }
    }

    /// `rename` across filesystems fails with EXDEV; fall back to copy+delete
    /// so moving onto another volume (or into ~/.Trash) still works.
    fn move_path(from: &Path, to: &Path) -> std::io::Result<()> {
        match std::fs::rename(from, to) {
            Ok(()) => Ok(()),
            Err(_) => {
                Self::copy_recursive(from, to)?;
                if from.is_dir() {
                    std::fs::remove_dir_all(from)
                } else {
                    std::fs::remove_file(from)
                }
            }
        }
    }

    /// Puts `path` on the system pasteboard as a file, so Finder and other
    /// apps can paste it; `cut` also stages it for a move on our own Paste.
    fn clip_files(&mut self, idx: usize, path: PathBuf, cut: bool) {
        let is_root = self.sessions.get(idx).is_some_and(|s| s.root == path);
        crate::mac::write_files(std::slice::from_ref(&path));
        // Cutting a session root would move the folder out from under the
        // window; copy is still fine.
        self.cut_paths = if cut && !is_root { vec![path] } else { Vec::new() };
    }

    /// Pastes whatever files the system pasteboard holds into `dir`. Paths
    /// staged by Cut move; everything else copies, so pasting a Finder copy
    /// leaves the original alone.
    fn paste_files(&mut self, idx: usize, dir: PathBuf) {
        let sources = crate::mac::read_files();
        if sources.is_empty() {
            return;
        }
        let cut: Vec<PathBuf> = std::mem::take(&mut self.cut_paths);
        let mut moved_from: Vec<PathBuf> = Vec::new();
        for source in &sources {
            let moving = cut.iter().any(|p| p == source);
            self.place_file(idx, source, &dir, moving);
            if moving {
                if let Some(parent) = source.parent() {
                    moved_from.push(parent.to_path_buf());
                }
            }
        }
        for parent in moved_from {
            self.refresh_dir(idx, &parent);
        }
        self.refresh_dir(idx, &dir);
        self.update_chrome();
    }

    /// Where `source` lands inside `dir`, or None when the move makes no
    /// sense: a folder dropped into itself (or into its own subtree) would
    /// recurse forever, and dropping something back where it already is is a
    /// no-op rather than a self-duplicate.
    fn drop_target_path(source: &Path, dir: &Path) -> Option<PathBuf> {
        let name = source.file_name()?;
        let target = dir.join(name);
        if source == target || dir.starts_with(source) {
            return None;
        }
        Some(Self::unique_path(&target))
    }

    /// Copies (or moves) one path into `dir`, never overwriting: a clashing
    /// name gets the same " 2", " 3", … suffix duplicate uses.
    fn place_file(&mut self, idx: usize, source: &Path, dir: &Path, moving: bool) {
        let Some(target) = Self::drop_target_path(source, dir) else { return };
        let result = if moving {
            Self::move_path(source, &target)
        } else {
            Self::copy_recursive(source, &target)
        };
        match result {
            Ok(()) => {
                if moving {
                    self.forget_path(idx, source);
                }
                self.selected = Some((idx, target));
            }
            Err(err) => eprintln!("tigriden: paste failed: {err}"),
        }
    }

    /// Row index of the current selection, so the arrow keys can walk the
    /// flattened tree the way the rows are drawn.
    fn selected_row_id(&self) -> Option<i32> {
        let (idx, path) = self.selected.as_ref()?;
        (0..self.row_map.len() as i32)
            .find(|id| self.row_target(*id).is_some_and(|(i, p, _)| i == *idx && p == *path))
    }

    fn select_by_id(&mut self, id: i32) {
        if let Some((idx, path, _)) = self.row_target(id) {
            self.selected = Some((idx, path));
            self.rebuild_tree();
            self.scroll_row_into_view(id);
        }
    }

    /// Height of one row, mirroring the delegate: session headers are 1.2×.
    fn row_height(&self, id: usize, base: f32) -> f32 {
        if matches!(self.row_map.get(id), Some(RowTarget::Header(_))) {
            base * 1.2
        } else {
            base
        }
    }

    /// Nudges the list so a keyboard-selected row stays on screen; the
    /// ListView has no scroll-to-item, but its viewport offset is bindable.
    fn scroll_row_into_view(&mut self, id: i32) {
        let Some(ui) = self.ui() else { return };
        let id = id as usize;
        if id >= self.row_map.len() {
            return;
        }
        let base = ui.global::<UiTheme>().get_row_height();
        let top: f32 = (0..id).map(|i| self.row_height(i, base)).sum();
        let height = self.row_height(id, base);
        let view = ui.get_tree_list_height();
        let mut offset = -ui.get_tree_viewport_y();
        if top < offset {
            offset = top;
        } else if top + height > offset + view {
            offset = top + height - view;
        } else {
            return;
        }
        ui.set_tree_viewport_y(-offset.max(0.0));
    }

    pub fn tree_focused(&self) -> bool {
        self.ui().map(|ui| ui.get_tree_focused()).unwrap_or(false)
    }

    /// Keyboard commands for the file panel. Returns whether the key was
    /// consumed; ⌘C/⌘X/⌘V arrive through the menu bar instead, since its
    /// shortcuts win over focus-scope keys.
    pub fn tree_key(&mut self, text: &str, mods: Mods) -> bool {
        let Some(ch) = text.chars().next() else { return false };
        let selected = self.selected_row_id();
        match ch {
            keys::K_UP | keys::K_DOWN => {
                let last = self.row_map.len() as i32 - 1;
                if last < 0 {
                    return true;
                }
                let next = match selected {
                    Some(id) if ch == keys::K_UP => (id - 1).max(0),
                    Some(id) => (id + 1).min(last),
                    None if ch == keys::K_UP => last,
                    None => 0,
                };
                self.select_by_id(next);
                true
            }
            keys::K_RIGHT => {
                match selected.and_then(|id| self.row_map.get(id as usize).cloned()) {
                    Some(RowTarget::Dir(idx, path)) if !self.sessions[idx].tree.is_expanded(&path) => {
                        self.sessions[idx].tree.toggle(&path);
                        self.rebuild_tree();
                    }
                    Some(RowTarget::Header(idx)) if !self.sessions[idx].tree_visible => {
                        self.sessions[idx].tree_visible = true;
                        self.rebuild_tree();
                    }
                    _ => {
                        if let Some(id) = selected {
                            let last = self.row_map.len() as i32 - 1;
                            self.select_by_id((id + 1).min(last));
                        }
                    }
                }
                true
            }
            keys::K_LEFT => {
                match selected.and_then(|id| self.row_map.get(id as usize).cloned()) {
                    Some(RowTarget::Dir(idx, path)) if self.sessions[idx].tree.is_expanded(&path) => {
                        self.sessions[idx].tree.toggle(&path);
                        self.rebuild_tree();
                    }
                    Some(RowTarget::Header(idx)) if self.sessions[idx].tree_visible => {
                        self.sessions[idx].tree_visible = false;
                        self.rebuild_tree();
                    }
                    // Otherwise jump to the enclosing folder, Finder-style.
                    Some(_) => {
                        if let Some((idx, path)) = self.selected.clone() {
                            if let Some(parent) = path.parent() {
                                self.selected = Some((idx, parent.to_path_buf()));
                                self.rebuild_tree();
                            }
                        }
                    }
                    None => {}
                }
                true
            }
            // Delete and Backspace both mean "move to Trash" here; ⌘⌫ is the
            // macOS spelling of the same thing.
            '\u{0008}' | '\u{007f}' => {
                if let Some((idx, path, _)) = selected.and_then(|id| self.row_target(id)) {
                    self.confirm_trash(idx, path);
                }
                true
            }
            '\u{000a}' | '\u{000d}' => {
                if let Some(id) = selected {
                    self.row_clicked(id);
                }
                true
            }
            // F2: rename, the shortcut every file tree uses.
            '\u{F705}' => {
                if let Some(id) = selected {
                    self.tree_context(7, id);
                }
                true
            }
            'd' | 'D' if mods.meta => {
                if let Some(id) = selected {
                    self.tree_context(6, id);
                }
                true
            }
            'r' | 'R' if mods.meta => {
                if let Some(id) = selected {
                    self.tree_context(7, id);
                }
                true
            }
            _ => false,
        }
    }

    /// Target for a file command: the selected row, falling back to the
    /// active session's root so Paste works with nothing selected.
    fn command_target(&self) -> Option<(usize, PathBuf, bool)> {
        if let Some(id) = self.selected_row_id() {
            return self.row_target(id);
        }
        let session = self.sessions.get(self.active)?;
        Some((self.active, session.root.clone(), true))
    }

    pub fn tree_cut(&mut self) {
        if let Some((idx, path, _)) = self.command_target() {
            self.clip_files(idx, path, true);
        }
    }

    pub fn tree_copy(&mut self) {
        if let Some((idx, path, _)) = self.command_target() {
            self.clip_files(idx, path, false);
        }
    }

    pub fn tree_paste(&mut self) {
        let Some((idx, path, is_dir)) = self.command_target() else { return };
        let dir = if is_dir {
            path
        } else {
            path.parent().map(Path::to_path_buf).unwrap_or(path)
        };
        self.paste_files(idx, dir);
    }

    pub fn name_dialog_accept(&mut self, name: String) {
        let name = name.trim();
        if name.is_empty() || name.contains(std::path::is_separator) {
            self.close_name_dialog();
            return;
        }
        let Some(action) = self.pending_name.take() else {
            self.close_name_dialog();
            return;
        };
        match action {
            NameAction::NewFile(idx, dir) => {
                let target = dir.join(name);
                if !target.exists() {
                    if let Err(err) = std::fs::write(&target, "") {
                        eprintln!("tigriden: create file failed: {err}");
                    } else {
                        self.refresh_dir(idx, &dir);
                        self.really_open_file(idx, target);
                    }
                }
            }
            NameAction::NewFolder(idx, dir) => {
                if let Err(err) = std::fs::create_dir_all(dir.join(name)) {
                    eprintln!("tigriden: create folder failed: {err}");
                }
                self.refresh_dir(idx, &dir);
            }
            NameAction::Rename(idx, path) => {
                let target = path.parent().unwrap_or(Path::new(".")).join(name);
                if target != path && !target.exists() {
                    if let Err(err) = std::fs::rename(&path, &target) {
                        eprintln!("tigriden: rename failed: {err}");
                    } else {
                        if let Some(editor) = self.sessions.get_mut(idx).and_then(|s| s.editor.as_mut())
                        {
                            if editor.path == path {
                                editor.path = target.clone();
                            }
                        }
                        let parent = path.parent().map(Path::to_path_buf).unwrap_or_default();
                        self.refresh_dir(idx, &parent);
                        self.update_chrome();
                    }
                }
            }
        }
        self.close_name_dialog();
    }

    pub fn name_dialog_cancel(&mut self) {
        self.close_name_dialog();
    }

    // ----- menu -----

    fn editor_focused(&self) -> bool {
        self.ui().map(|ui| ui.get_editor_focused()).unwrap_or(false)
    }

    /// Sends Ctrl+`letter` to the terminal when that is what the key press
    /// meant, and reports whether it did. Off macOS the menu shortcuts are
    /// Ctrl+letter, the same keys a shell and the programs in it rely on
    /// (Ctrl+C interrupts, Ctrl+W deletes a word, Ctrl+A goes to the start of
    /// the line), and on Windows the native menu takes them before the
    /// terminal ever sees the key. So while the terminal has focus and Ctrl
    /// alone is physically held, the press is a terminal key, not the menu
    /// command; a click on the menu item still runs the command.
    pub fn forward_ctrl_to_term(&mut self, letter: char) -> bool {
        if !self.ui().is_some_and(|ui| ui.get_term_focused()) || !ctrl_chord_held() {
            return false;
        }
        let ctrl = Mods { ctrl: true, alt: false, meta: false, shift: false };
        self.term_key(&letter.to_string(), ctrl)
    }

    fn term_selection(&self) -> Option<String> {
        self.sessions
            .get(self.active)
            .and_then(Session::active_term)
            .and_then(|h| h.term.term.lock().selection_to_string())
            .filter(|text| !text.is_empty())
    }

    pub fn menu_cut(&mut self) {
        if self.tree_focused() {
            self.tree_cut();
        } else {
            self.forward_ctrl_to_term('x');
        }
    }

    pub fn menu_copy(&mut self) {
        if self.tree_focused() {
            self.tree_copy();
        } else if self.editor_focused() {
            self.editor_key("c", Mods { ctrl: false, alt: false, meta: true, shift: false });
        } else if self.term_selection().is_none() && self.forward_ctrl_to_term('c') {
            // Nothing selected: Ctrl+C interrupts, as in Windows Terminal.
        } else {
            self.term_shortcut("c");
            // Clear the copied selection when it came from the keyboard, so
            // the next Ctrl+C interrupts instead of copying the same text.
            if ctrl_chord_held() {
                if let Some(handle) =
                    self.sessions.get_mut(self.active).and_then(Session::active_term_mut)
                {
                    handle.term.term.lock().selection = None;
                }
                self.render_term();
            }
        }
    }

    pub fn menu_paste(&mut self) {
        if self.tree_focused() {
            self.tree_paste();
        } else if self.editor_focused() {
            self.editor_key("v", Mods { ctrl: false, alt: false, meta: true, shift: false });
        } else {
            self.term_shortcut("v");
        }
    }

    pub fn menu_select_all(&mut self) {
        if self.editor_focused() {
            self.editor_key("a", Mods { ctrl: false, alt: false, meta: true, shift: false });
        } else if !self.forward_ctrl_to_term('a')
            && self.ui().is_some_and(|ui| ui.get_term_focused())
        {
            self.term_select_all();
        }
    }

    pub fn menu_save(&mut self) {
        if !self.forward_ctrl_to_term('s') {
            self.save_editor();
        }
    }

    pub fn menu_new_terminal(&mut self) {
        if !self.forward_ctrl_to_term('t') {
            self.new_terminal_active();
        }
    }

    pub fn menu_close_terminal(&mut self) {
        if self.forward_ctrl_to_term('w') {
            return;
        }
        if let Some(session) = self.sessions.get(self.active) {
            let tab = session.active_term;
            self.close_terminal(tab);
        }
    }

    pub fn menu_close_session(&mut self) {
        self.close_session(self.active);
    }

    // ----- banner -----

    fn show_banner(&mut self, banner: Banner) {
        let (text, primary, secondary) = match &banner {
            Banner::Unsaved(_) => {
                let name = self
                    .sessions
                    .get(self.active)
                    .and_then(|s| s.editor.as_ref().map(|e| s.relative_name(&e.path)))
                    .unwrap_or_default();
                (format!("Unsaved changes in {name}"), "Save", "Discard")
            }
            Banner::DiskChanged => {
                ("File changed on disk".to_string(), "Reload", "Keep mine")
            }
            Banner::ConfirmDiscard(idx, path, _) => {
                let name = self
                    .sessions
                    .get(*idx)
                    .map(|s| s.relative_name(path))
                    .unwrap_or_else(|| path.display().to_string());
                (
                    format!("Discard changes to {name}? This restores the last-committed version."),
                    "Discard",
                    "Cancel",
                )
            }
            Banner::ConfirmDiscardAll(idx) => {
                let count = self.sessions.get(*idx).map(|s| s.changes.len()).unwrap_or(0);
                (
                    format!("Discard all {count} changes? This restores every file to the baseline."),
                    "Discard All",
                    "Cancel",
                )
            }
            Banner::ConfirmTrash(idx, path) => {
                let name = self
                    .sessions
                    .get(*idx)
                    .map(|s| s.relative_name(path))
                    .unwrap_or_else(|| path.display().to_string());
                (format!("Move {name} to the Trash?"), "Move to Trash", "Cancel")
            }
            Banner::None => (String::new(), "", ""),
        };
        self.banner = banner;
        if let Some(ui) = self.ui() {
            ui.set_banner_text(SharedString::from(text));
            ui.set_banner_primary_label(SharedString::from(primary));
            ui.set_banner_secondary_label(SharedString::from(secondary));
        }
    }

    pub fn banner_primary(&mut self) {
        let banner = std::mem::replace(&mut self.banner, Banner::None);
        match banner {
            Banner::Unsaved(action) => {
                self.save_editor();
                self.run_pending(action);
            }
            Banner::DiskChanged => {
                let font_family = self.font_family;
                if let Some(editor) =
                    self.sessions.get_mut(self.active).and_then(|s| s.editor.as_mut())
                {
                    editor.reload(&mut self.font_system.borrow_mut(), font_family);
                }
                self.apply_editor_size();
                self.render_editor();
                self.update_chrome();
            }
            Banner::ConfirmDiscard(idx, path, status) => {
                self.revert(idx, crate::git::Revert::One(path, status));
            }
            Banner::ConfirmDiscardAll(idx) => {
                let Some(changes) = self.sessions.get(idx).map(|s| s.changes.clone()) else {
                    return;
                };
                self.revert(idx, crate::git::Revert::All(changes));
            }
            Banner::ConfirmTrash(idx, path) => self.trash_path(idx, path),
            Banner::None => {}
        }
        self.show_banner(Banner::None);
    }

    pub fn banner_secondary(&mut self) {
        let banner = std::mem::replace(&mut self.banner, Banner::None);
        match banner {
            Banner::Unsaved(action) => {
                if let Some(editor) =
                    self.sessions.get_mut(self.active).and_then(|s| s.editor.as_mut())
                {
                    editor.dirty = false;
                }
                self.run_pending(action);
            }
            // Keep mine: mark our version authoritative until the next save.
            Banner::DiskChanged => {
                if let Some(editor) =
                    self.sessions.get_mut(self.active).and_then(|s| s.editor.as_mut())
                {
                    editor.disk_mtime =
                        std::fs::metadata(&editor.path).and_then(|m| m.modified()).ok();
                }
            }
            Banner::ConfirmDiscard(..)
            | Banner::ConfirmDiscardAll(..)
            | Banner::ConfirmTrash(..) => {} // Cancel
            Banner::None => {}
        }
        self.show_banner(Banner::None);
    }

    fn run_pending(&mut self, action: PendingAction) {
        match action {
            PendingAction::OpenFile(idx, path) => self.really_open_file(idx, path),
            PendingAction::OpenDiff(idx, path) => self.open_diff_view(idx, path),
            PendingAction::CloseSession(idx) => self.really_close_session(idx),
        }
    }

    // ----- chrome / lifecycle -----

    fn refresh_all(&mut self) {
        self.rebuild_tree();
        self.render_term();
        self.render_editor();
        self.update_chrome();
    }

    /// Keeps the native web view in step with what the pane should show: the
    /// active session's HTML file in Rendered mode, parked over the pane and
    /// moved with it. Anything else — a reader view, another tab, a dialog —
    /// takes it off screen.
    fn sync_web(&mut self) {
        let Some(ui) = self.ui() else { return };
        let wanted = self.sessions.get(self.active).and_then(|session| {
            let viewer_state = session.viewer.as_ref()?;
            (viewer_state.kind == viewer::ViewKind::Html && session.html_web)
                .then(|| viewer_state.path.clone())
        });
        // A Slint dialog draws inside the window, and a native subview would
        // sit on top of it, so the page stands down while one is up.
        let covered = ui.get_settings_visible() || ui.get_name_dialog_visible();
        let Some(path) = wanted.filter(|_| !covered) else {
            if let Some(web) = &self.web {
                web.set_hidden(true);
            }
            return;
        };
        if self.web.is_none() {
            self.web = self.create_web();
        }
        let Some(web) = self.web.as_ref() else { return };
        if self.web_path.as_deref() != Some(path.as_path()) {
            web.load(&path);
            self.web_path = Some(path);
        }
        let window = ui.window();
        let size = window.size().to_logical(window.scale_factor());
        web.set_frame(
            size.height,
            ui.get_editor_pane_left(),
            ui.get_editor_pane_top(),
            ui.get_editor_pane_width(),
            ui.get_editor_pane_height(),
        );
        web.set_hidden(false);
    }

    /// Makes the WebKit view, parented to the window's own content view.
    fn create_web(&self) -> Option<crate::webview::WebView> {
        use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let ui = self.ui()?;
        let ns_view = ui.window().with_winit_window(|w| {
            match w.window_handle().ok()?.as_raw() {
                RawWindowHandle::AppKit(handle) => Some(handle.ns_view.as_ptr()),
                _ => None,
            }
        })??;
        // Safety: the handle is the live window's content view, and the view
        // is dropped (and unparented) with the App that owns the window.
        unsafe { crate::webview::WebView::new(ns_view) }
    }

    fn update_chrome(&mut self) {
        let Some(ui) = self.ui() else { return };
        ui.set_has_session(!self.sessions.is_empty());
        match self.sessions.get(self.active) {
            Some(session) => {
                ui.set_viewer_zoomable(
                    session.viewer.as_ref().is_some_and(|v| v.zoomable()),
                );
                match (&session.viewer, &session.editor) {
                    (Some(viewer_state), _) => {
                        ui.set_editor_title(SharedString::from(
                            session.relative_name(&viewer_state.path),
                        ));
                        ui.set_editor_dirty(false);
                        // HTML cycles Rendered -> Reader -> Source; the
                        // other rendered views are a straight pair.
                        ui.set_editor_view_toggle(SharedString::from(match viewer_state.kind {
                            viewer::ViewKind::Html if session.html_web => "Reader",
                            viewer::ViewKind::Markdown
                            | viewer::ViewKind::Csv
                            | viewer::ViewKind::Tex
                            | viewer::ViewKind::Html => "Source",
                            viewer::ViewKind::Image | viewer::ViewKind::Pdf => "",
                        }));
                    }
                    (None, Some(editor)) if editor.read_only => {
                        ui.set_editor_title(SharedString::from(format!(
                            "Diff — {}",
                            session.relative_name(&editor.path)
                        )));
                        ui.set_editor_dirty(false);
                        ui.set_editor_view_toggle(SharedString::from("File"));
                    }
                    (None, Some(editor)) => {
                        ui.set_editor_title(SharedString::from(session.relative_name(&editor.path)));
                        ui.set_editor_dirty(editor.dirty);
                        ui.set_editor_view_toggle(SharedString::from(
                            match viewer::classify(&editor.path) {
                                Some(viewer::ViewKind::Markdown)
                                | Some(viewer::ViewKind::Tex)
                                | Some(viewer::ViewKind::Html) => "Rendered",
                                Some(viewer::ViewKind::Csv) => "Table",
                                _ => "",
                            },
                        ));
                    }
                    (None, None) => {
                        ui.set_editor_title(SharedString::default());
                        ui.set_editor_dirty(false);
                        ui.set_editor_view_toggle(SharedString::default());
                    }
                }
                let exited =
                    session.active_term().is_some_and(|t| t.term.exited.load(Ordering::Acquire));
                ui.set_term_overlay(SharedString::from(if exited {
                    "shell exited — close this terminal tab or session"
                } else {
                    ""
                }));
                let tabs: Vec<SharedString> = (1..=session.terms.len())
                    .map(|n| SharedString::from(n.to_string()))
                    .collect();
                ui.set_term_tabs(ModelRc::new(VecModel::from(tabs)));
                ui.set_active_term(session.active_term as i32);
            }
            None => {
                ui.set_viewer_zoomable(false);
                ui.set_editor_title(SharedString::default());
                ui.set_editor_dirty(false);
                ui.set_term_overlay(SharedString::default());
                ui.set_term_tabs(ModelRc::new(VecModel::from(Vec::<SharedString>::new())));
                ui.set_active_term(0);
            }
        }
        // Last, so the native page follows whatever the chrome just decided.
        self.sync_web();
    }

    pub fn split_changed(&mut self) {
        self.persist();
    }

    fn persist(&mut self) {
        // Only the primary window owns state.toml; secondaries would clobber it.
        if !self.is_primary || self.shutting_down {
            return;
        }
        let state = PersistedState {
            folders: self.sessions.iter().map(|s| s.root.clone()).collect(),
            active: self.active,
            split_ratio: self.ui().map(|ui| ui.get_split_ratio()),
            recent_folders: self.recents.clone(),
        };
        config::save_state(&state);
    }

    pub fn shutdown(&mut self) {
        self.persist();
        self.shutting_down = true;
        for session in &mut self.sessions {
            for handle in &mut session.terms {
                handle.term.shutdown();
            }
        }
        self.sessions.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::App;
    use std::path::{Path, PathBuf};

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tigriden-test-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn drop_target_refuses_folder_into_itself() {
        let root = scratch("self-drop");
        let folder = root.join("src");
        std::fs::create_dir_all(folder.join("term")).unwrap();
        // Into itself, and into its own subtree.
        assert!(App::drop_target_path(&folder, &folder).is_none());
        assert!(App::drop_target_path(&folder, &folder.join("term")).is_none());
        // Back into the folder it already lives in: a no-op, not a copy.
        assert!(App::drop_target_path(&folder, &root).is_none());
        // Into a sibling is fine.
        let sibling = root.join("vendor");
        std::fs::create_dir_all(&sibling).unwrap();
        assert_eq!(App::drop_target_path(&folder, &sibling), Some(sibling.join("src")));
    }

    #[test]
    fn drop_target_sidesteps_a_name_clash() {
        let root = scratch("clash");
        let source = root.join("notes.md");
        std::fs::write(&source, "x").unwrap();
        let into = root.join("docs");
        std::fs::create_dir_all(&into).unwrap();
        assert_eq!(App::drop_target_path(&source, &into), Some(into.join("notes.md")));
        std::fs::write(into.join("notes.md"), "y").unwrap();
        assert_eq!(App::drop_target_path(&source, &into), Some(into.join("notes 2.md")));
    }

    #[test]
    fn move_path_relocates_a_whole_tree() {
        let root = scratch("move");
        let from = root.join("a");
        std::fs::create_dir_all(from.join("nested")).unwrap();
        std::fs::write(from.join("nested/file.txt"), "hello").unwrap();
        let to = root.join("b");
        App::move_path(&from, &to).unwrap();
        assert!(!from.exists());
        assert_eq!(std::fs::read_to_string(to.join("nested/file.txt")).unwrap(), "hello");
    }

    #[test]
    fn copy_recursive_leaves_the_original_in_place() {
        let root = scratch("copy");
        let from = root.join("a");
        std::fs::create_dir_all(&from).unwrap();
        std::fs::write(from.join("file.txt"), "hello").unwrap();
        let to = root.join("b");
        App::copy_recursive(&from, &to).unwrap();
        assert!(Path::new(&from.join("file.txt")).exists());
        assert_eq!(std::fs::read_to_string(to.join("file.txt")).unwrap(), "hello");
    }
}

#[cfg(test)]
mod verbatim_tests {
    use super::strip_verbatim;
    use std::path::PathBuf;

    #[test]
    fn drive_and_unc_verbatim_paths_lose_the_prefix() {
        let f = |s: &str| strip_verbatim(PathBuf::from(s));
        assert_eq!(f(r"\\?\C:\work\proj"), PathBuf::from(r"C:\work\proj"));
        assert_eq!(f(r"\\?\UNC\srv\share\p"), PathBuf::from(r"\\srv\share\p"));
        assert_eq!(f(r"\\?\Volume{abc}\p"), PathBuf::from(r"\\?\Volume{abc}\p"));
        assert_eq!(f("/Users/me/proj"), PathBuf::from("/Users/me/proj"));
    }

    #[cfg(windows)]
    #[test]
    fn dropped_paths_are_quoted_for_cmd() {
        use super::shell_escape;
        assert_eq!(shell_escape(r"C:\work\a.txt"), r"C:\work\a.txt");
        assert_eq!(shell_escape(r"C:\my work\a.txt"), r#""C:\my work\a.txt""#);
        assert_eq!(shell_escape(r"C:\it's\a&b.txt"), r#""C:\it's\a&b.txt""#);
    }

    /// The terminal a folder opens with must start in that folder, not in
    /// C:\Windows, which is where cmd.exe lands when its working directory
    /// is a form it refuses.
    #[cfg(windows)]
    #[test]
    fn first_terminal_starts_in_the_opened_folder() {
        use crate::term::{TermHooks, TermSession};
        use std::sync::atomic::AtomicU8;
        use std::sync::Arc;

        let dir = std::env::temp_dir().join(format!("tigriden start {}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let root = super::session_root(dir.clone());
        assert!(!root.to_string_lossy().starts_with(r"\\"), "{}", root.display());

        let hooks = TermHooks { repaint: Arc::new(|| {}), exited: Arc::new(|| {}) };
        let term = TermSession::spawn(&root, 80, 24, (8, 16), 100, Arc::new(AtomicU8::new(0)), hooks)
            .unwrap();
        term.write(b"cd > where.txt\r".to_vec());
        let out = dir.join("where.txt");
        let mut seen = String::new();
        for _ in 0..100 {
            seen = std::fs::read_to_string(&out).unwrap_or_default();
            if !seen.trim().is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        drop(term);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(PathBuf::from(seen.trim()), root);
    }
}
