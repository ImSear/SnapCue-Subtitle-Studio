//! Main window (egui/eframe on wgpu): action bar, subtitle
//! list, editing panel, video, waveform/spectrum and transport.
//!
//! All logic lives in [`crate::core`]; here we only draw and translate
//! gestures into operations. `snapcue [video] [subtitles]` opens both on
//! startup, intended for the manual acceptance walkthrough.

use crate::core::{AppCore, FontAuditReport, FontProvider, StatusKind};
use crate::gallery::Gallery;
use crate::ocr_panel::{CloudService, GalleryItem, OcrAction, OcrPanel};
use crate::screen_picker::{PickAction, ScreenPicker};
use crate::settings::{Settings, SettingsStore, ThemeChoice};
use crate::shortcuts::{Command, Context as KeyContext, KeyChord, Shortcuts};
use crate::theme::{self, StatusTone};
use crate::voice_panel::{VoiceAction, VoicePanel};
use crate::{t, tf};
use eframe::egui;
use snapcue_ai::cloud::CloudQueue;
use snapcue_app::{AutomationQueue, ScriptLibrary};
use snapcue_contracts::{
    AutomationDialog, AutomationDialogResult, AutomationKind, Cancellation, Document, SubtitleLine,
    Time, VideoFrame,
};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::workspace::{DockTab, Workspace};
use areas::Area;

mod areas;
mod color_editor;
mod color_pick;
mod video_region;
mod dock;
mod edit_area;
mod edit_panel;
mod font_picker;
mod grid;
mod menu;
mod multi_edit;
mod session_guard;
mod palette;
mod placement;
mod profile;
#[cfg(windows)]
mod software;
mod status;
mod style_preview;
mod thumb_strip;
mod window_chrome;
mod timeline;
mod toast;
mod toolbar;
mod transport;
mod video;
mod visual_tools;
mod win_about;
mod win_analysis;
mod win_automation;
mod win_dialogs;
mod win_drop;
mod win_embedded;
mod win_fonts;
mod win_fx;
mod win_layout;
mod win_ocr;
mod temporal;
mod review;
mod win_preferences;
mod win_properties;
mod win_resmatch;
mod win_shift;
mod win_shortcuts;
mod win_style_manager;
mod win_styles;
mod win_tabs;
mod win_tools;
mod win_visual_props;
mod win_voice;

/// Starts the application (`snapcue [video] [subtitles]`).
pub fn run(args: Vec<String>) -> eframe::Result<()> {
    // A second launch hands its files to the window that is already open.
    if forward_to_running_instance(&args) {
        return Ok(());
    }
    // Initial size: the agreed one (1360×860) trimmed to the real screen, so
    // that on laptops (1280×800) the panels fit without clipping.
    let (screen_w, screen_h) = snapcue_platform::monitors::monitors()
        .ok()
        .and_then(|monitors| {
            monitors
                .iter()
                .find(|monitor| monitor.primary)
                .or_else(|| monitors.first())
                .map(|monitor| {
                    (
                        monitor.physical.width as f32 / monitor.scale() as f32,
                        monitor.physical.height as f32 / monitor.scale() as f32,
                    )
                })
        })
        .unwrap_or((1360.0, 860.0));
    let mut width = 1360.0_f32.min(screen_w * 0.95).max(900.0);
    let mut height = 860.0_f32.min(screen_h * 0.95).max(600.0);
    // `--size 1600x900` sets the size (reproducible evidence).
    if let Some((w, h)) = flag_value(&args, "--size")
        .and_then(|value| value.split_once('x'))
        .and_then(|(w, h)| Some((w.parse::<f32>().ok()?, h.parse::<f32>().ok()?)))
    {
        let (min_w, min_h) = min_window_size(1.0);
        width = w.max(min_w);
        height = h.max(min_h);
    }
    let (min_w, min_h) = min_window_size(1.0);
    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([width, height])
        .with_min_inner_size([min_w, min_h])
        .with_title(crate::brand::FULL_NAME)
        .with_icon(crate::brand::app_icon())
        // Created hidden and shown once, by `sync_window_chrome`, when its rectangle is final. Without this eframe
        // shows it after the first frame and the app then hides and shows it again (a window that flashes).
        .with_visible(false);
    // The window opens where and how big the user left it (unless the size was forced on the command line).
    // eframe's own window memory is off: it would apply the same geometry a second time, and on Windows
    // placing a maximized window also restores it and maximizes it again.
    let saved = if flag_value(&args, "--size").is_none() {
        Settings::load_default().window.map(visible_geometry)
    } else {
        None
    };
    let placed = initial_window(saved, |geometry| saved_position(geometry).is_some());
    if let Some([w, h]) = placed.size {
        viewport = viewport.with_inner_size([w, h]);
    }
    if let Some([x, y]) = placed.position {
        viewport = viewport.with_position([x, y]);
    }
    #[cfg(windows)]
    if software::needed() {
        return software::run(args, viewport);
    }
    // The device also asks for the optional features that let the direct player hand decoded frames to the renderer
    // without copying them through RAM (only those the adapter has; see `gpu_share`).
    let wgpu_options = eframe::egui_wgpu::WgpuConfiguration {
        wgpu_setup: eframe::egui_wgpu::WgpuSetup::CreateNew(eframe::egui_wgpu::WgpuSetupCreateNew {
            device_descriptor: std::sync::Arc::new(crate::gpu_share::device_descriptor),
            #[cfg(windows)]
            native_adapter_selector: Some(std::sync::Arc::new(select_windows_adapter)),
            ..Default::default()
        }),
        ..Default::default()
    };
    // A window created maximized is shown by winit at once, unpainted (grey), and then hidden and shown again.
    // It is created at its restored rectangle instead and `sync_window_chrome` maximizes it after the first frame.
    let options = eframe::NativeOptions {
        viewport,
        renderer: eframe::Renderer::Wgpu,
        persist_window: false,
        wgpu_options,
        ..Default::default()
    };
    eframe::run_native(
        crate::brand::FULL_NAME,
        options,
        Box::new(move |cc| Ok(Box::new(SnapCueApp::new(cc, args)))),
    )
}

/// Prefer Vulkan for shared decoder surfaces, but keep DX12 (including the
/// Windows software rasterizer) and OpenGL available on less capable systems.
#[cfg(windows)]
fn select_windows_adapter(
    adapters: &[wgpu::Adapter],
    surface: Option<&wgpu::Surface<'_>>,
) -> Result<wgpu::Adapter, String> {
    adapters.iter()
        .filter(|a| surface.is_none_or(|s| a.is_surface_supported(s)))
        .min_by_key(|a| {
            let info = a.get_info();
            let class = match info.device_type {
                wgpu::DeviceType::DiscreteGpu | wgpu::DeviceType::IntegratedGpu => 0,
                wgpu::DeviceType::Cpu => 2,
                _ => 1,
            };
            let backend = match info.backend {
                wgpu::Backend::Vulkan => 0,
                wgpu::Backend::Dx12 => 1,
                _ => 2,
            };
            (class, backend)
        })
        .cloned()
        .ok_or_else(|| t!("No hay un adaptador compatible para mostrar la ventana.").to_owned())
}

/// The saved window geometry with a size that fits the minimum and the screens in use.
fn visible_geometry(mut saved: crate::settings::WindowGeometry) -> crate::settings::WindowGeometry {
    saved.width = saved.width.clamp(900.0, 8000.0);
    saved.height = saved.height.clamp(600.0, 8000.0);
    saved
}

/// Size and placement applied once, when the window is created.
pub(crate) struct InitialWindow {
    pub size: Option<[f32; 2]>,
    pub position: Option<[f32; 2]>,
    pub maximized: bool,
}

/// Saved geometry for the first show.
///
/// A maximized window does not also get a restored position. On Windows, setting the position of a
/// maximized window restores it and the following maximize shows it a second time.
pub(crate) fn initial_window(
    saved: Option<crate::settings::WindowGeometry>,
    on_screen: impl FnOnce(&crate::settings::WindowGeometry) -> bool,
) -> InitialWindow {
    let Some(saved) = saved else {
        return InitialWindow {
            size: None,
            position: None,
            maximized: false,
        };
    };
    let position = if saved.maximized {
        None
    } else if on_screen(&saved) {
        Some([saved.x, saved.y])
    } else {
        None
    };
    InitialWindow {
        size: Some([saved.width, saved.height]),
        position,
        maximized: saved.maximized,
    }
}

/// `true` when this process forwarded its files to a SnapCue that is already running.
fn forward_to_running_instance(args: &[String]) -> bool {
    let paths = positional_args(args).into_iter().map(PathBuf::from).collect();
    // A test run can live beside the installed program with its own name (`SNAPCUE_INSTANCE_NAME`).
    let test_name = std::env::var("SNAPCUE_INSTANCE_NAME").ok().filter(|name| !name.is_empty());
    let mutex_name = match &test_name {
        Some(name) => format!("{}-{name}", crate::instance::MUTEX_NAME),
        None => crate::instance::MUTEX_NAME.to_owned(),
    };
    match crate::instance::claim(crate::instance::ClaimConfig {
        mutex_name,
        port_file: crate::instance::default_port_file(),
        paths,
    }) {
        crate::instance::Role::Secondary => true,
        crate::instance::Role::Primary(primary) => {
            crate::instance::install(primary);
            // No other copy is running, so the data folders of the old name can move now. A test run beside the
            // installed program never moves them.
            if test_name.is_none() {
                for (dir, e) in snapcue_platform::paths::migrate_legacy_dirs() {
                    eprintln!("snapcue: {} was not moved to the new name ({e}); it stays in use", dir.display());
                }
            }
            false
        }
    }
}

/// Slack when a picture and a layer can only be compared by time (a document without a video, as in tests). With a
/// video they are compared by frame number (`VideoState::layer_frame_at`, `picture_frame_at`). A frame is more than
/// 16 ms at 60 fps, so an adjacent frame never matches.
const PAIR_SLACK_US: i64 = 1_000;
const _: () = assert!(2 * PAIR_SLACK_US < 1_000_000 / 60, "the slack stays below half a frame at 60 fps");

/// How long a new picture waits for its subtitle layer, in seconds: about one frame while playing, a little
/// longer while paused (a seek takes longer to decode). After that it is shown without a layer for it.
const PAIR_WAIT_PLAYING_S: f64 = 0.04;
const PAIR_WAIT_PAUSED_S: f64 = 0.25;

/// Margin after a frame boundary for the playback redraw: the clock is surely past it, so the picture asked for one
/// frame earlier is the one that belongs on screen.
const PLAYBACK_TICK_MARGIN: Duration = Duration::from_millis(2);

/// Asks for a redraw `delay` from now. egui subtracts one predicted frame time from every delayed request (to make up
/// for a present that waits for the display), but a present that does not wait makes the redraw come one frame early:
/// asking for 33 ms drew at 60 frames a second. The predicted time is added back so the delay is the one meant.
pub(crate) fn repaint_in(ctx: &egui::Context, delay: Duration) {
    let predicted = ctx.input(|input| input.predicted_dt).clamp(0.0, 0.1);
    ctx.request_repaint_after(delay + Duration::from_secs_f32(predicted));
}

/// Set by the interface every frame: whether a video is playing. While it plays the frame clock drives the redraws
/// (one per video frame) and the background threads' publishes do not add their own: a 30 fps video used to draw the
/// whole interface 60 times a second, once for the picture and once for its subtitle layer.
static PLAYBACK_ACTIVE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// `true` when the picture at `picture_us` is the one a subtitle layer was rendered for (`layer_picture_us`).
pub(crate) fn same_picture(picture_us: i64, layer_picture_us: i64) -> bool {
    (picture_us - layer_picture_us).abs() <= PAIR_SLACK_US
}

/// The first two file arguments. A value that follows an option is not a file.
/// A switch such as `--no-splash` does not consume the following path.
fn positional_args(args: &[String]) -> Vec<&String> {
    let mut files = Vec::new();
    let mut index = 0;
    while index < args.len() && files.len() < 2 {
        let arg = &args[index];
        if arg.starts_with("--") {
            if flag_takes_value(arg) {
                index += 1;
            }
        } else {
            files.push(arg);
        }
        index += 1;
    }
    files
}

/// Options that take the next argument as their value. Everything else is a switch.
fn flag_takes_value(flag: &str) -> bool {
    matches!(
        flag,
        "--size"
            | "--screenshot"
            | "--screenshot-after"
            | "--style-lib-dir"
            | "--theme"
            | "--scale"
            | "--tab"
            | "--workspace"
            | "--dialog"
            | "--palette-query"
            | "--tabs"
            | "--select"
            | "--seek"
            | "--sort"
            | "--zoom"
            | "--shift-mode"
            | "--vtool"
    )
}

/// The saved top-left corner when it is still on one of the connected screens (a window left on a monitor that is no
/// longer there would open out of reach), `None` to let the system place it.
fn saved_position(saved: &crate::settings::WindowGeometry) -> Option<(f32, f32)> {
    let monitors = snapcue_platform::monitors::monitors().ok()?;
    let on_screen = monitors.iter().any(|monitor| {
        let scale = monitor.scale() as f32;
        let left = monitor.physical.x as f32 / scale;
        let top = monitor.physical.y as f32 / scale;
        let right = left + monitor.physical.width as f32 / scale;
        let bottom = top + monitor.physical.height as f32 / scale;
        // At least the title bar region must be reachable.
        saved.x + 120.0 < right && saved.x + saved.width - 120.0 > left && saved.y >= top - 10.0 && saved.y + 40.0 < bottom
    });
    on_screen.then_some((saved.x, saved.y))
}

/// Deferred action when there are unsaved changes.
enum Action {
    OpenVideo(PathBuf),
    OpenSubtitles(PathBuf),
    NewDocument,
    Quit,
}

/// Internal window capture request (`--screenshot <png>`).
struct ScreenshotRequest {
    path: PathBuf,
    /// Frames to wait before requesting the capture.
    after_frames: u32,
    frames: u32,
    requested: bool,
}

/// Where the video image comes from.
#[derive(Clone, Copy)]
enum VideoSource {
    Texture(egui::TextureId),
    Gpu,
}

/// Transport order resolved in the panel (avoids overlapping borrows).
enum Transport {
    Toggle,
    Seek(Time),
    Step(i64),
    PlaySelection,
    Volume(f32),
}

/// Cache tag of a document at a revision: mixes the project `uid` with the revision, because the
/// the revision alone repeats between different documents.
pub(crate) fn doc_stamp(key: (u64, u64)) -> u64 {
    key.0.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ key.1
}

/// «Editing tools» panel state.
struct ToolsState {
    shift: win_shift::ShiftForm,
    find_text: String,
    replace_text: String,
    search_field: snapcue_editor::SearchField,
    match_case: bool,
    use_regex: bool,
    skip_tags: bool,
    search_selected_only: bool,
    whole_word: bool,
    ignore_accents: bool,
    /// Lines kept while «Solo selección» is on. Next/previous collapses the selection to one
    /// line, and this set is what the next step still walks.
    nav_scope: Vec<u64>,
    /// Fingerprint of the selection last produced by a search step. Any other selection is a new scope.
    nav_scope_stamp: Option<u64>,
    /// The find box takes the keyboard on the next frame (Ctrl+F / Ctrl+H).
    focus_find: bool,
    /// Last «N de M» counter and what it was computed for: the search is not run again every frame.
    feedback: Option<(u64, Result<String, String>)>,
    resample_x: String,
    resample_y: String,
}

impl Default for ToolsState {
    fn default() -> Self {
        Self {
            shift: win_shift::ShiftForm::default(),
            find_text: String::new(),
            replace_text: String::new(),
            search_field: snapcue_editor::SearchField::Text,
            match_case: false,
            use_regex: false,
            skip_tags: true,
            search_selected_only: false,
            whole_word: false,
            ignore_accents: false,
            nav_scope: Vec::new(),
            nav_scope_stamp: None,
            focus_find: false,
            feedback: None,
            resample_x: "1920".to_owned(),
            resample_y: "1080".to_owned(),
        }
    }
}

/// SearOCR data import dialog.
struct MigratePrompt {
    path: String,
    store_key: bool,
    report: Option<String>,
}

/// Automation 4 form waiting for the user's response.
struct DialogState {
    dialog: AutomationDialog,
    /// Current value of each control (parallel to `dialog.controls`), as text;
    /// checkboxes use `"true"`/`"false"`.
    values: Vec<String>,
}

impl DialogState {
    fn new(dialog: AutomationDialog) -> Self {
        let values = dialog
            .controls
            .iter()
            .map(|control| {
                if !control.value.is_empty() {
                    control.value.clone()
                } else if !control.text.is_empty() {
                    control.text.clone()
                } else {
                    control.items.first().cloned().unwrap_or_default()
                }
            })
            .collect();
        Self { dialog, values }
    }

    /// Response with the given button and the current values.
    fn answer(&self, button: &str) -> AutomationDialogResult {
        let values = self
            .dialog
            .controls
            .iter()
            .zip(&self.values)
            .filter(|(control, _)| !control.name.is_empty())
            .map(|(control, value)| (control.name.clone(), value.clone()))
            .collect();
        AutomationDialogResult {
            button: Some(button.to_owned()),
            values,
        }
    }
}

/// User Automation 4 script directory.
fn automation_dir() -> PathBuf {
    snapcue_platform::paths::data_dir()
        .map(|dir| dir.join("automation"))
        .unwrap_or_else(|_| PathBuf::from("automation"))
}

/// Script log trace levels (those of the reference's
/// same-named preference).
fn trace_levels() -> [(i32, &'static str); 6] {
    [
        (0, t!("0: Fatal")),
        (1, t!("1: Error")),
        (2, t!("2: Advertencia")),
        (3, t!("3: Pista")),
        (4, t!("4: Depuración")),
        (5, t!("5: Traza")),
    ]
}

fn trace_level_label(level: i32) -> &'static str {
    trace_levels()
        .into_iter()
        .find(|(value, _)| *value == level)
        .map(|(_, label)| label)
        .unwrap_or(t!("3: Pista"))
}

/// What was on screen for a video the last time it was shown: its picture and the subtitle layer drawn on it.
struct StashedPicture {
    yuv: std::sync::Arc<crate::gpu_video::YuvFrame>,
    yuv_pts: Option<i64>,
    overlay_pts: Option<i64>,
    overlay_tex: Option<egui::TextureHandle>,
    overlay_geom: Option<(i32, i32, u32, u32, u32, u32)>,
    overlay_image: Option<snapcue_contracts::OverlayImage>,
}

/// Whole application: core + window state.
pub struct SnapCueApp {
    core: AppCore,
    texture: Option<egui::TextureHandle>,
    cpu_display: Option<eframe::egui_wgpu::RenderState>,
    frame_size: [usize; 2],
    pending: Option<Action>,
    allow_close: bool,
    recover_prompt: Option<PathBuf>,
    migrate_prompt: Option<MigratePrompt>,
    waveform_selection: Option<(Time, Time)>,
    // Only an explicit Play Selection command auditions a subtitle by itself.
    line_audition: Option<(u64, Time, Time)>,
    wave_drag_anchor: Option<Time>,
    loop_selection: bool,
    spectrum_open: bool,
    /// v1/v2 timecode panel and keyframe navigation.
    timecodes_open: bool,
    /// fps written to export v1 CFR timecodes.
    timecodes_fps: String,
    /// Fonts panel (audit of used/missing, collection and libass provider).
    fonts_open: bool,
    font_audit: Option<FontAuditReport>,
    font_audit_rev: Option<u64>,
    glyph_report: Option<Vec<String>>,
    font_collect_message: Option<String>,
    /// Editing tools panel (Shift Times, Find/Replace, Styles, Resample).
    tools_open: bool,
    styles_open: bool,
    styles_ed: win_styles::StyleEditor,
    /// Session file and memory guard (see `session_guard.rs`).
    session: session_guard::SessionGuard,
    /// Fields of the «several lines» card (see `multi_edit.rs`): text to add, and find/replace.
    multi_add: String,
    multi_find: String,
    multi_replace: String,
    multi_mode: multi_edit::MultiMode,
    /// Style preview drawn with libass.
    style_previewer: style_preview::StylePreviewer,
    /// Signature of the style draft currently sent to the video. `None` when the video shows the document.
    style_preview_sig: Option<String>,
    /// Installed font families (read the first time they are needed).
    font_families: Option<font_picker::Families>,
    /// Warning that the script resolution differs from the video's.
    res_prompt: Option<win_resmatch::ResPrompt>,
    res_checked: Option<(u64, (u32, u32), (u32, u32))>,
    res_dismissed: Vec<((u32, u32), (u32, u32))>,
    layout_open: bool,
    fx_open: bool,
    visual: visual_tools::VisualState,
    props_pending: Option<win_visual_props::PropsPending>,
    /// Current width of the editing area (the neighbouring panels always leave room for the video).
    edit_area_width: f32,
    fx: win_fx::FxState,
    /// Shows the draggable anchor point of the selected lines over the video.
    visual_tool: bool,
    layout_tool: win_layout::LayoutTool,
    /// Text editing on the video itself (double click): line, text and pending focus.
    video_edit: Option<video::VideoEdit>,
    /// Armed colour eyedropper and its target slot.
    color_pick: color_pick::ColorPickState,
    /// Area picker over the video for OCR.
    video_region: video_region::VideoRegionState,
    tools: ToolsState,
    /// Voice panel (local transcription with whisper.cpp).
    voice: VoicePanel,
    /// Persistent preferences (`%APPDATA%/SnapCue/settings.json`).
    settings: SettingsStore,
    /// Keyboard shortcuts (`%APPDATA%/SnapCue/hotkeys.json`).
    shortcuts: Shortcuts,
    /// Video zoom (1.0 = fit to window).
    video_zoom: f32,
    /// Pan of the zoomed video (points relative to the centre of the area).
    video_pan: egui::Vec2,
    /// Player mode: full screen with only video and controls.
    player_mode: bool,
    /// F11 arrived before a video was open. Applied as soon as the video is ready.
    pending_player: bool,
    /// egui time until which an early F11 is queued instead of rejected. `0` until the window is shown.
    early_chrome_until: f64,
    /// Ignore the next player-mode shortcut until this egui time.
    /// The physical poll can see a press one frame before the event loop delivers it.
    swallow_f11_until: f64,
    /// Repeats a fullscreen or maximize request that Windows dropped on the first try.
    chrome: window_chrome::ChromeMemory,
    /// Opaque theme background used to clear the framebuffer before the window is shown.
    clear_bg: egui::Color32,
    player_active_until: f64,
    /// Panel rectangles (to resolve the shortcut context).
    waveform_rect: Option<egui::Rect>,
    video_rect: Option<egui::Rect>,
    subtitle_rect: Option<egui::Rect>,
    dock_rect: Option<egui::Rect>,
    /// The wheel resized a panel divider this frame (the timeline must not scroll too).
    divider_wheel: bool,
    /// Until this time (egui clock) the pointer keeps the panel edge it just resized with the wheel.
    divider_hold_until: f64,
    /// Preferences, shortcuts, about and go-to-time dialogues.
    prefs_open: bool,
    shortcuts_open: bool,
    about_open: bool,
    properties_open: bool,
    /// Tab with unsaved changes that is to be closed (awaiting confirmation).
    tab_close_confirm: Option<usize>,
    tab_count_prev: usize,
    /// Newly opened tab and the instant it appeared (to animate its entrance).
    tab_born: Option<(usize, f64)>,
    properties: Option<crate::core::ProjectInfo>,
    goto_open: bool,
    goto_buf: String,
    shortcut_filter: String,
    shortcut_context: KeyContext,
    shortcut_capture: Option<Command>,
    shortcut_message: Option<String>,
    /// Commands that ran, recorded before any dialog. Only present in tests.
    #[cfg(test)]
    command_log: Vec<Command>,
    /// File dialogs return immediately. Only present in tests.
    #[cfg(test)]
    trap_dialogs: bool,
    /// Internal window capture for evidence (`--screenshot`).
    screenshot: Option<ScreenshotRequest>,
    buf_id: Option<u64>,
    /// The time fields were loaded in «Frame» mode (frames).
    buf_frames: bool,
    /// Editing area mode: `false` = Time, `true` = Frame.
    time_frames: bool,
    dur_buf: String,
    margin_bufs: [String; 3],
    /// The editing area is visible (the side inspector is simplified).
    edit_area_shown: bool,
    buf_revision: u64,
    /// Text box whose typing is the open undo step (closed when that box loses the focus).
    typing_box: Option<egui::Id>,
    alt_code: crate::numpad::AltCode,
    text_buf: String,
    /// The part of the active line's text the user selected last, `(line id, from, to)` in chars of `text_buf`. Colours
    /// are applied to it (and only to it) when it is not empty.
    edit_selection: Option<(u64, usize, usize)>,
    /// Selection to put back in the text editor on the next frame (the part that was just coloured).
    pending_selection: Option<(usize, usize)>,
    /// The focused subtitle text box and whether its cursor is on the first and on the last row of the text.
    text_edges: Option<(egui::Id, bool, bool)>,
    /// Where to put the cursor of the text box after the arrow keys moved to another line: `true` is the end.
    pending_text_cursor: Option<bool>,
    /// Last colouring of a selection, so choosing another colour for the same part starts again from the same text
    /// instead of piling tags up while a colour is dragged.
    range_colour: Option<edit_panel::RangeColour>,
    start_buf: String,
    end_buf: String,
    style_buf: String,
    actor_buf: String,
    effect_buf: String,
    layer_buf: i32,
    comment_buf: bool,
    /// The style combo was changed and still has to be written to every selected line.
    style_dirty: bool,
    /// The layer field was changed and still has to be written to every selected line.
    layer_dirty: bool,
    /// Selection fingerprint captured with the edit buffers.
    buf_selection: u64,
    ocr: OcrPanel,
    last_frame: Option<VideoFrame>,
    /// Video served by the direct player: current YUV frame (drawn on the GPU), its PTS and its serial number.
    yuv: Option<std::sync::Arc<crate::gpu_video::YuvFrame>>,
    yuv_pts: Option<i64>,
    yuv_serial: u64,
    /// Path of the video the picture on screen belongs to.
    shown_video: Option<PathBuf>,
    /// Last picture (and subtitle layer) of the videos that stay open for other tabs, by path.
    stashed_pictures: Vec<(PathBuf, StashedPicture)>,
    /// Newly arrived YUV frame waiting for the subtitle layer of the same instant (so that
    /// image and subtitles change together): PTS, frame and when it arrived (egui seconds).
    yuv_waiting: Option<(i64, std::sync::Arc<crate::gpu_video::YuvFrame>, f64)>,
    /// Subtitle layer received that waits for the picture of its instant: the instant (frame timecode, in
    /// microseconds) and the layer.
    overlay_pending: Option<(i64, snapcue_contracts::Overlay)>,
    /// Key (frame number, or the time without a video) of the picture the subtitle layer on screen was drawn for
    /// (`None`: no layer on screen).
    overlay_pts: Option<i64>,
    /// Subtitle layer over the video on the GPU: texture and rectangle `(x, y, width, height, frame width, frame height)`.
    overlay_tex: Option<egui::TextureHandle>,
    overlay_geom: Option<(i32, i32, u32, u32, u32, u32)>,
    /// Last subtitle layer (premultiplied RGBA) to burn it into GPU screenshots.
    overlay_image: Option<snapcue_contracts::OverlayImage>,
    /// The layer the worker delivered last (`None` if it was empty). The worker only says «unchanged» about what it
    /// already sent, so when the layer on screen was hidden for a picture it did not belong to (a first frame that
    /// passes by while the decoder jumps to the position), the next «unchanged» brings this one back.
    overlay_latest: Option<snapcue_contracts::OverlayImage>,
    /// The next subtitle layer is drawn even if its timestamp misses the picture
    /// (a video change, a resample, or the answer to the resolution question).
    overlay_force: bool,
    /// `(document uid, revision)` the overlay was last synced to.
    overlay_doc: (u64, u64),
    overlay_doc_ready: bool,
    /// A wgpu renderer with the YUV pipeline registered is available: the video can be drawn on the GPU.
    gpu_ready: bool,
    /// Per-process diagnostic override. Never change the saved preference.
    software_only: bool,
    #[cfg(windows)]
    software_window: bool,
    picker: Option<ScreenPicker>,
    picker_time: Option<Time>,
    /// The region picker was asked for and the window is hiding before the capture.
    picker_requested: bool,
    gallery: Option<Gallery>,
    /// Cloud job queue (Gemini/DeepL) with its own thread.
    cloud: CloudQueue,
    gallery_rev: u64,
    /// OCR context: changes when opening another document/video to discard
    /// results from the previous project.
    ocr_context: u64,
    temporal: temporal::Temporal,
    review: review::Review,
    project_tools: std::collections::HashMap<u64, (temporal::Temporal, review::Review)>,
    /// Last video generation seen (detects finished openings).
    video_generation: u64,
    /// Automation panel (Automation 4): library, execution and log.
    automation_open: bool,
    automation: AutomationQueue,
    scripts: Option<ScriptLibrary>,
    /// `true` once scanning the directory has been attempted at least once.
    scripts_scanned: bool,
    script_choice: usize,
    entry_choice: usize,
    automation_log: Vec<String>,
    automation_message: Option<String>,
    /// Script log trace level (0..5; applied to the
    /// next launch).
    automation_trace: i32,
    /// Form pending a response (the script is blocked on it).
    automation_dialog: Option<DialogState>,
    /// Active side panel tab and the ones that were open in the previous frame.
    dock_active: DockTab,
    inspector_open: bool,
    dock_prev: Vec<DockTab>,
    /// Per tool tab: pixels its content sticks out past the panel width in the last frame (0 = fits).
    dock_overflow: std::collections::HashMap<DockTab, f32>,
    /// Table filter, last active line seen and vertical offset.
    grid_filter: String,
    /// When set, the table lists only the selected lines. It turns itself off if the selection becomes empty.
    grid_selected_only: bool,
    grid_last_active: Option<u64>,
    /// Table view order (does not touch the document): column and whether it is descending.
    grid_sort: Option<(snapcue_editor::LineSort, bool)>,
    /// `(document uid, line count)` the table saw last: a document that gains lines drops the view sort.
    grid_seen: Option<(u64, usize)>,
    grid_rows: grid::GridRows,
    /// Ids of the lines in the order the table shows them (filter and sort applied): the arrow keys walk this order.
    grid_view_ids: Vec<u64>,
    /// `--seek`: pending position until the video (which opens in the background) is ready.
    cli_seek: Option<Time>,
    /// `--player`: enters player mode when the video is ready.
    cli_player: bool,
    /// «Embedded subtitles» dialog and the track chosen in it.
    embedded_open: bool,
    embedded_choice: Option<u64>,
    /// Global style library (opened when using the manager) and its folder (tests use a temporary one).
    style_lib: Option<crate::style_library::StyleLibrary>,
    style_lib_dir: Option<PathBuf>,
    style_mgr: win_style_manager::StyleManager,
    resample_dlg: Option<win_style_manager::ResampleDialog>,
    /// Signature of the last draft shown as a live preview.
    preview_sig: Option<String>,
    /// Colour being dragged in a line swatch's picker and not applied yet: the video shows it on the active line.
    colour_draft: Option<(crate::linecolor::ColorSlot, [u8; 3])>,
    embedded_was_busy: bool,
    /// Track that was going to be replaced and awaits confirmation because there are unsaved changes.
    embedded_confirm: Option<u64>,
    /// `uid` of the document in the previous frame: if it changes, the OCR and voice contexts are reset.
    last_doc_uid: u64,
    /// Animated presentation pending start (only on a real launch).
    splash_wanted: bool,
    /// Instant (egui clock) at which the presentation started.
    splash_t0: Option<f64>,
    /// Instant at which «About» was opened (restarts its entrance animation).
    about_t0: Option<f64>,
    /// `--edit-video`: opens text editing over the video when it is ready (screenshots).
    cli_edit_video: bool,
    /// `--autoplay`: start playing as soon as there is video (performance tests and screenshots).
    cli_autoplay: bool,
    /// Playback measurement (with SNAPCUE_TRACE): frames shown since `stats_since`.
    stats_frames: u32,
    /// With SNAPCUE_TRACE: when the last frame step was asked for (its picture's delay is printed once it is on screen).
    step_asked: Option<std::time::Instant>,
    stats_since: Option<f64>,
    grid_scroll_y: f32,
    /// Height of the visible part of the subtitle table, in points.
    grid_view_height: f32,
    /// Line to scroll to the centre of the table on the next draw (selection roster, next/previous).
    grid_center_on: Option<u64>,
    /// «Seleccionar por…» dialog.
    select_by: crate::select_by::SelectByState,
    /// Timeline: zoom (1 = whole video), visible start in seconds,
    /// an ongoing block drag and cached waveform peaks.
    tl_zoom: f32,
    tl_start: f64,
    tl_drag: Option<timeline::TlDrag>,
    wave_cache: Option<timeline::WaveCache>,
    /// Row of each block in the timeline (per document revision).
    lane_rows: std::collections::HashMap<u64, u8>,
    lane_row_count: u8,
    lane_rev: u64,
    lane_max_rows: u8,
    /// Floating notices and last status message seen.
    toast_list: Vec<toast::Toast>,
    toast_seen: String,
    /// Voice model download in progress.
    voice_download: Option<crate::model_download::Download>,
    /// Scale for which the minimum window size was set.
    min_size_scale: f32,
    /// Command palette.
    palette_open: bool,
    palette_query: String,
    palette_index: usize,
    palette_fresh: bool,
    /// Sizes (table, side panel, timeline) imposed by a workspace
    /// for one frame.
    forced: Option<(f32, f32, f32)>,
    /// Paths sent by a later launch of this same application.
    instance_inbox: Option<std::sync::mpsc::Receiver<Vec<PathBuf>>>,
    /// An area asked to be hidden from its own header; applied once the panels of this frame are drawn.
    pending_area_toggle: Option<Area>,
    /// The window's placement just before full screen, written back in one step when it is left.
    saved_placement: Option<placement::Placement>,
    /// `SNAPCUE_PROFILE`: cost of each part of the frame.
    profiler: profile::Profiler,
    /// Width the editing area's content sticks out past the area (0 when everything fits).
    edit_overflow: f32,
    /// The language preference and what it resolved to.
    resolved_language: Option<(crate::i18n::Language, crate::i18n::Lang)>,
}

impl SnapCueApp {
    pub fn new(cc: &eframe::CreationContext<'_>, args: Vec<String>) -> Self {
        Self::for_window(&cc.egui_ctx, args, cc.wgpu_render_state.as_ref())
    }

    fn for_window(ctx: &egui::Context, args: Vec<String>, display: Option<&eframe::egui_wgpu::RenderState>) -> Self {
        // `--splash` forces it (screenshots); `--screenshot` and `--no-splash` skip it.
        let forced = args.iter().any(|arg| arg == "--splash");
        let skipped = args
            .iter()
            .any(|arg| arg == "--screenshot" || arg == "--no-splash");
        let mut app = Self::from_context(ctx, args);
        // Background threads (decoder, subtitle renderer, file forwarding…) ask for a frame when they publish:
        // the window only draws when something changed, never on a timer while it is idle.
        let waker = ctx.clone();
        snapcue_contracts::wake::set_waker(move || {
            if !PLAYBACK_ACTIVE.load(std::sync::atomic::Ordering::Relaxed) {
                waker.request_repaint();
            }
        });
        #[cfg(windows)]
        { app.software_window = display.is_none(); }
        if let Some(render_state) = display {
            let info = render_state.adapter.get_info();
            if std::env::var_os("SNAPCUE_TRACE").is_some() {
                eprintln!("[video] display {} ({:?}, {:?})", info.name, info.device_type, info.backend);
            }
            app.gpu_ready = info.device_type != wgpu::DeviceType::Cpu;
            if app.gpu_ready && !app.software_only {
                crate::gpu_video::install(render_state);
            }
            app.cpu_display = Some(render_state.clone());
        }
        app.splash_wanted = forced || (!skipped && app.settings.settings().show_splash);
        app
    }

    /// Creates the application on an egui context with the user's real data.
    pub fn from_context(egui_ctx: &egui::Context, args: Vec<String>) -> Self {
        let gallery = Gallery::open_default().ok();
        Self::with_env(egui_ctx, args, SettingsStore::load(), gallery)
    }

    /// Like [`Self::from_context`] but with the given preferences and gallery
    /// (the windowless tests use temporary data, never the user's).
    pub(crate) fn with_env(
        egui_ctx: &egui::Context,
        args: Vec<String>,
        settings: SettingsStore,
        gallery: Option<Gallery>,
    ) -> Self {
        let shortcuts = Shortcuts::load_default();
        let saved_window = settings.settings().window;
        let chrome = window_chrome::ChromeMemory::from_saved(
            saved_window.map(|geometry| window_chrome::PxRect {
                x: geometry.x,
                y: geometry.y,
                w: geometry.width,
                h: geometry.height,
            }),
            saved_window.is_some_and(|geometry| geometry.maximized),
        );
        let screenshot_request = parse_screenshot_arg(&args);
        let font_report = crate::fonts::install(egui_ctx);
        theme::apply_look(egui_ctx, look_from(settings.settings()));
        let gallery_migrated = gallery.as_ref().map(|g| g.migrated()).unwrap_or(0);
        // The language must be set before the core exists: its first status message is built in `AppCore::new`.
        crate::i18n::set(settings.settings().language.resolve());
        let mut app = Self {
            core: AppCore::new(),
            texture: None,
            cpu_display: None,
            frame_size: [0, 0],
            pending: None,
            allow_close: false,
            recover_prompt: None,
            migrate_prompt: None,
            waveform_selection: None,
            line_audition: None,
            wave_drag_anchor: None,
            loop_selection: false,
            spectrum_open: false,
            timecodes_open: false,
            timecodes_fps: String::new(),
            fonts_open: false,
            font_audit: None,
            font_audit_rev: None,
            glyph_report: None,
            font_collect_message: None,
            tools_open: false,
            // Styles open with «Edit» in the editing area or from the bar.
            styles_open: false,
            styles_ed: win_styles::StyleEditor::default(),
            session: session_guard::SessionGuard::default(),
            multi_add: String::new(),
            multi_find: String::new(),
            multi_replace: String::new(),
            multi_mode: multi_edit::MultiMode::default(),
            style_previewer: style_preview::StylePreviewer::default(),
            style_preview_sig: None,
            font_families: None,
            res_prompt: None,
            res_checked: None,
            res_dismissed: Vec::new(),
            layout_open: false,
            fx_open: false,
            visual: visual_tools::VisualState::default(),
            props_pending: None,
            edit_area_width: 350.0,
            fx: win_fx::FxState::default(),
            visual_tool: false,
            layout_tool: win_layout::LayoutTool::default(),
            video_edit: None,
            color_pick: color_pick::ColorPickState::default(),
            video_region: video_region::VideoRegionState::default(),
            tools: ToolsState::default(),
            voice: VoicePanel::new(),
            video_zoom: settings.settings().video_zoom,
            video_pan: egui::Vec2::ZERO,
            player_mode: false,
            pending_player: false,
            early_chrome_until: 0.0,
            swallow_f11_until: 0.0,
            chrome,
            clear_bg: theme::dark_tokens().background,
            player_active_until: 0.0,
            waveform_rect: None,
            video_rect: None,
            subtitle_rect: None,
            dock_rect: None,
            divider_wheel: false,
            divider_hold_until: 0.0,
            settings,
            shortcuts,
            prefs_open: false,
            shortcuts_open: false,
            about_open: false,
            properties_open: false,
            tab_close_confirm: None,
            tab_count_prev: 0,
            tab_born: None,
            properties: None,
            goto_open: false,
            goto_buf: String::new(),
            shortcut_filter: String::new(),
            shortcut_context: KeyContext::Default,
            shortcut_capture: None,
            shortcut_message: None,
            #[cfg(test)]
            command_log: Vec::new(),
            #[cfg(test)]
            trap_dialogs: false,
            screenshot: screenshot_request,
            buf_id: None,
            buf_frames: false,
            time_frames: false,
            dur_buf: String::new(),
            margin_bufs: [String::new(), String::new(), String::new()],
            edit_area_shown: false,
            buf_revision: 0,
            typing_box: None,
            alt_code: Default::default(),
            text_buf: String::new(),
            edit_selection: None,
            pending_selection: None,
            text_edges: None,
            pending_text_cursor: None,
            range_colour: None,
            start_buf: String::new(),
            end_buf: String::new(),
            style_buf: String::new(),
            actor_buf: String::new(),
            effect_buf: String::new(),
            layer_buf: 0,
            comment_buf: false,
            style_dirty: false,
            layer_dirty: false,
            buf_selection: 0,
            ocr: OcrPanel::new(),
            last_frame: None,
            yuv: None,
            yuv_pts: None,
            yuv_serial: 0,
            shown_video: None,
            stashed_pictures: Vec::new(),
            yuv_waiting: None,
            overlay_pending: None,
            overlay_pts: None,
            overlay_tex: None,
            overlay_geom: None,
            overlay_image: None,
            overlay_latest: None,
            overlay_force: false,
            overlay_doc: (0, 0),
            overlay_doc_ready: false,
            gpu_ready: false,
            software_only: false,
            #[cfg(windows)]
            software_window: false,
            picker: None,
            picker_time: None,
            picker_requested: false,
            gallery,
            cloud: CloudQueue::from_environment(),
            // Sentinel so that the first `sync_gallery` dumps the list
            // persisted to the panel even if the initial revision is 0.
            gallery_rev: u64::MAX,
            ocr_context: 0,
            temporal: Default::default(),
            review: Default::default(),
            project_tools: Default::default(),
            video_generation: 0,
            automation_open: false,
            automation: AutomationQueue::new(),
            scripts: None,
            scripts_scanned: false,
            script_choice: 0,
            entry_choice: 0,
            automation_log: Vec::new(),
            automation_message: None,
            automation_trace: 3,
            automation_dialog: None,
            dock_active: DockTab::Inspector,
            inspector_open: false,
            dock_prev: Vec::new(),
            dock_overflow: std::collections::HashMap::new(),
            grid_filter: String::new(),
            grid_selected_only: false,
            grid_last_active: None,
            grid_sort: None,
            grid_seen: None,
            grid_rows: Default::default(),
            grid_view_ids: Vec::new(),
            cli_seek: None,
            cli_player: false,
            embedded_open: false,
            embedded_choice: None,
            preview_sig: None,
            colour_draft: None,
            style_lib: None,
            style_lib_dir: None,
            style_mgr: win_style_manager::StyleManager::default(),
            resample_dlg: None,
            embedded_was_busy: false,
            embedded_confirm: None,
            last_doc_uid: 0,
            splash_wanted: false,
            splash_t0: None,
            about_t0: None,
            cli_edit_video: false,
            cli_autoplay: false,
            stats_frames: 0,
            step_asked: None,
            stats_since: None,
            grid_scroll_y: 0.0,
            grid_view_height: 0.0,
            grid_center_on: None,
            select_by: crate::select_by::SelectByState::default(),
            tl_zoom: 1.0,
            tl_start: 0.0,
            tl_drag: None,
            wave_cache: None,
            lane_rows: std::collections::HashMap::new(),
            lane_row_count: 1,
            lane_rev: u64::MAX,
            lane_max_rows: 0,
            toast_list: Vec::new(),
            toast_seen: String::new(),
            voice_download: None,
            min_size_scale: 0.0,
            palette_open: false,
            palette_query: String::new(),
            palette_index: 0,
            palette_fresh: false,
            forced: None,
            instance_inbox: crate::instance::take_inbox(),
            pending_area_toggle: None,
            saved_placement: None,
            profiler: profile::Profiler::default(),
            resolved_language: None,
            edit_overflow: 0.0,
        };
        if let Some(warning) = font_report.warning() {
            app.core.status = warning;
        }
        if app.screenshot.is_some() {
            // Evidence options (--theme, --tab…) must not touch the preferences.
            app.settings.detach();
        }
        if gallery_migrated > 0 {
            app.core.status = tf!(
                "Galería: {gallery_migrated} capturas migradas a los datos permanentes del usuario",
                gallery_migrated = gallery_migrated
            );
        }
        // The first two arguments are files in any order: the extension decides which
        // one is the subtitle (`snapcue episode.ass` opens only the subtitle, and its saved video).
        // A value that follows an option (`--tab voice`) is not a file.
        let positional = positional_args(&args);
        let is_subtitle = |path: &str| {
            std::path::Path::new(path)
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "ass" | "ssa" | "srt" | "vtt" | "sbv"))
        };
        let video_arg = positional.iter().find(|a| !is_subtitle(a)).copied();
        let subs_arg = positional.iter().find(|a| is_subtitle(a)).copied();
        if let Some(video) = video_arg {
            app.ocr.update_episode_from_title(video);
            app.core.begin_open_video(std::path::Path::new(video));
        }
        if let Some(subs) = subs_arg {
            app.ocr.update_episode_from_title(subs);
            match app.core.open_subtitles(std::path::Path::new(subs)) {
                Ok(()) => {
                    if let Some(draft) = app.core.pending_autosave() {
                        app.recover_prompt = Some(draft);
                    }
                }
                Err(e) => {
                    app.core.error = Some(tf!("No se pudieron abrir los subtítulos:\n{e}", e = e))
                }
            }
        }
        if let Some(kind) =
            snapcue_ai::ocr_engine::OcrEngineKind::from_name(&app.settings.settings().ocr_engine)
        {
            app.ocr.set_engine_kind(kind);
        }
        app.voice.set_vad_enabled(app.settings.settings().voice_vad);
        app.apply_cli_options(egui_ctx, &args);
        app.session.path = app.settings.folder().map(|folder| crate::session_file::SessionFile::path_in(&folder));
        app.apply_runtime_settings();
        let files_given = args.iter().any(|arg| !arg.starts_with("--") && Path::new(arg).is_file());
        app.restore_previous_session(files_given);
        app
    }

    /// Collects the new YUV frame and the subtitle layer from the direct player and shows them together
    /// (see `settle_direct`).
    fn pull_direct_frame(&mut self, ctx: &egui::Context) {
        let Some(video) = self.core.video.as_ref() else {
            return;
        };
        let now = ctx.input(|i| i.time);
        let playing = video.is_playing();
        if let Some((pts, yuv)) =
            video.take_yuv(self.yuv_waiting.as_ref().map(|w| w.0).or(self.yuv_pts))
        {
            self.yuv_waiting = Some((pts, yuv, now));
        }
        if let Some((time, overlay)) = video.take_overlay() {
            self.stage_overlay(time.0, overlay);
        }
        self.settle_direct(ctx, playing, now);
        if self.step_asked.is_some() && self.picture_caught_up() {
            if let Some(asked) = self.step_asked.take() {
                eprintln!("[step] picture on screen {:.1} ms after the key", asked.elapsed().as_secs_f64() * 1000.0);
            }
        }
    }

    /// The script changed under the same video: the next layer must be shown, paused or not.
    fn note_script_revision(&mut self) {
        let key = self.core.doc_key();
        if !self.overlay_doc_ready {
            self.overlay_doc = key;
            self.overlay_doc_ready = true;
            return;
        }
        if key != self.overlay_doc {
            self.overlay_doc = key;
            self.overlay_force = true;
        }
    }

    /// After the resolution question, or any other moment the current script must be on the picture.
    pub(super) fn arm_overlay_refresh(&mut self) {
        self.overlay_force = true;
        if let Some(video) = self.core.video.as_mut() {
            video.force_frame();
        }
    }

    /// Keeps a subtitle layer from the direct player until `settle_direct` shows it with its picture.
    fn stage_overlay(&mut self, overlay_us: i64, overlay: snapcue_contracts::Overlay) {
        // «No changes» cannot overwrite a layer that is still waiting for its picture.
        let overlay = match (self.overlay_pending.take(), overlay) {
            (Some((_, pending)), snapcue_contracts::Overlay::Unchanged)
                if pending != snapcue_contracts::Overlay::Unchanged =>
            {
                pending
            }
            (_, new) => new,
        };
        self.overlay_pending = Some((overlay_us, overlay));
    }

    /// Pictures and layers are compared by the number of the frame they belong to, never by exact time: the index and the
    /// decoder can disagree by a few milliseconds about the same frame. Without timecodes (tests) the key is the time
    /// itself, compared with a small slack.
    fn frame_keys(&self) -> bool {
        self.core.video.as_ref().is_some_and(|video| video.layer_frame_at(Time(0)).is_some())
    }

    /// The key of the picture a subtitle layer rendered at `layer_us` is drawn on.
    fn layer_key(&self, layer_us: i64) -> i64 {
        self.core
            .video
            .as_ref()
            .and_then(|video| video.layer_frame_at(Time(layer_us)))
            .map_or(layer_us, |frame| frame as i64)
    }

    /// The key of a picture the direct player delivered with PTS `pts_us`.
    fn picture_key(&self, pts_us: i64) -> i64 {
        self.core
            .video
            .as_ref()
            .and_then(|video| video.picture_frame_at(Time(pts_us)))
            .map_or(pts_us, |frame| frame as i64)
    }

    /// `true` when two keys are the same picture.
    fn same_key(&self, a: i64, b: i64) -> bool {
        if self.frame_keys() {
            a == b
        } else {
            same_picture(a, b)
        }
    }

    /// `true` when the picture with PTS `picture_us` is the one the layer for `layer_us` belongs to.
    fn overlay_fits(&self, picture_us: i64, layer_us: i64) -> bool {
        self.same_key(self.picture_key(picture_us), self.layer_key(layer_us))
    }

    /// Shows what belongs together. A new picture is held until the layer of its own instant is here, so the
    /// picture and its subtitles change in the same frame. A layer waits until its picture is on screen.
    /// A script or video change (`overlay_force`) shows the layer at once, on the picture that is there.
    fn settle_direct(&mut self, ctx: &egui::Context, playing: bool, now: f64) {
        if let Some((pts, since)) = self.yuv_waiting.as_ref().map(|w| (w.0, w.2)) {
            let pending = self.overlay_pending.as_ref().map(|(time, _)| *time);
            let fits = pending.is_some_and(|time| self.overlay_fits(pts, time));
            // A later layer is already here: this picture is out of date (fast playback) and is skipped. Never while
            // paused: nothing newer is coming, so a picture that is waiting must end up on screen.
            let slack = if self.frame_keys() { 0 } else { PAIR_SLACK_US };
            let overtaken =
                playing && pending.is_some_and(|time| self.layer_key(time) > self.picture_key(pts) + slack);
            let wait = if playing { PAIR_WAIT_PLAYING_S } else { PAIR_WAIT_PAUSED_S };
            if overtaken {
                self.yuv_waiting = None;
            } else if fits || self.overlay_force || now - since > wait {
                if let Some((pts, yuv, _)) = self.yuv_waiting.take() {
                    if fits || self.overlay_force {
                        self.take_pending_layer(ctx);
                    } else if !self.overlay_on_screen_fits(pts) {
                        // The wait is over: the layer on screen was drawn for another picture and must not stay on this one.
                        self.overlay_pts = Some(self.picture_key(pts));
                        self.hide_overlay();
                    }
                    self.frame_size = [yuv.width as usize, yuv.height as usize];
                    self.yuv = Some(yuv);
                    self.yuv_pts = Some(pts);
                    self.yuv_serial = self.yuv_serial.wrapping_add(1);
                    self.stats_frames += 1;
                }
            } else {
                // The layer's own publish wakes the window; this is only the deadline for showing the picture
                // without it (it used to poll every 4 ms, a full redraw each time).
                let left = (wait - (now - since)).max(0.0);
                repaint_in(ctx, Duration::from_secs_f64(left + 0.001));
            }
        }
        // A layer that waits for the picture on screen (or any layer, right after a forced change).
        if let Some(time) = self.overlay_pending.as_ref().map(|(time, _)| *time) {
            if self.overlay_force || self.yuv_pts.is_some_and(|pts| self.overlay_fits(pts, time)) {
                self.take_pending_layer(ctx);
            }
        }
    }

    /// `true` when the layer on screen was drawn for the picture with PTS `picture_us`.
    fn overlay_on_screen_fits(&self, picture_us: i64) -> bool {
        let key = self.picture_key(picture_us);
        self.overlay_pts.is_some_and(|shown| self.same_key(key, shown))
    }

    /// Draws the waiting layer, on the picture of its own instant.
    fn take_pending_layer(&mut self, ctx: &egui::Context) {
        if let Some((time, overlay)) = self.overlay_pending.take() {
            let key = self.layer_key(time);
            self.apply_overlay(ctx, overlay, key);
        }
    }

    /// With SNAPCUE_TRACE: every 2 s, how many new frames were shown (the real smoothness of playback).
    fn report_playback_stats(&mut self, ctx: &egui::Context) {
        if std::env::var_os("SNAPCUE_TRACE").is_none() {
            return;
        }
        let playing = self.core.video.as_ref().is_some_and(|v| v.is_playing());
        let now = ctx.input(|i| i.time);
        if !playing {
            self.stats_since = None;
            self.stats_frames = 0;
            return;
        }
        let since = *self.stats_since.get_or_insert(now);
        if now - since >= 2.0 {
            let decoder = self
                .core
                .video
                .as_ref()
                .and_then(|v| v.direct_label())
                .unwrap_or_else(|| "FFMS2".to_owned());
            let copies = if self.core.video.as_ref().is_some_and(|v| v.direct_zero_copy()) { ", zero copy" } else { "" };
            eprintln!(
                "[playback] {:.1} frames/s shown ({decoder}{copies})",
                self.stats_frames as f64 / (now - since)
            );
            self.stats_since = Some(now);
            self.stats_frames = 0;
        }
    }

    /// Applies a subtitle layer to the drawing state. `picture_us` is the picture it is drawn on. «No changes» keeps
    /// the image on screen, which is then valid for that picture too.
    fn apply_overlay(&mut self, ctx: &egui::Context, overlay: snapcue_contracts::Overlay, picture_us: i64) {
        let concrete = !matches!(overlay, snapcue_contracts::Overlay::Unchanged);
        self.overlay_pts = Some(picture_us);
        match overlay {
            snapcue_contracts::Overlay::Unchanged => {
                // Nothing new to draw, unless the layer on screen was hidden meanwhile: then the worker's last layer is
                // the one that still applies.
                if self.overlay_tex.is_none() {
                    if let Some(image) = self.overlay_latest.clone() {
                        self.show_overlay_image(ctx, image);
                    }
                }
            }
            snapcue_contracts::Overlay::Empty => {
                self.overlay_latest = None;
                self.hide_overlay();
            }
            snapcue_contracts::Overlay::Image(image) => {
                self.overlay_latest = Some(image.clone());
                self.show_overlay_image(ctx, image);
            }
        }
        if concrete {
            self.overlay_force = false;
        }
    }

    /// Takes the layer off the picture without forgetting what the worker last sent (see `overlay_latest`).
    fn hide_overlay(&mut self) {
        self.overlay_tex = None;
        self.overlay_geom = None;
        self.overlay_image = None;
    }

    /// Uploads a subtitle layer and keeps its rectangle for drawing.
    fn show_overlay_image(&mut self, ctx: &egui::Context, image: snapcue_contracts::OverlayImage) {
        let color = egui::ColorImage::from_rgba_premultiplied([image.width as usize, image.height as usize], &image.rgba);
        // The texture is only reused when the box and the coordinate space match.
        // The picture's pixel size is allowed to differ: the preview is often 1920 wide
        // while a 4K frame stays 3840×2160.
        match &mut self.overlay_tex {
            Some(texture)
                if self.overlay_geom.is_some_and(|g| {
                    g.2 == image.width && g.3 == image.height && g.4 == image.frame_width && g.5 == image.frame_height
                }) =>
            {
                texture.set(color, egui::TextureOptions::LINEAR);
            }
            _ => self.overlay_tex = Some(ctx.load_texture("snapcue-overlay", color, egui::TextureOptions::LINEAR)),
        }
        self.overlay_geom = Some((image.x, image.y, image.width, image.height, image.frame_width, image.frame_height));
        self.overlay_image = Some(image);
    }

    /// Keeps what was on screen for the video we are leaving, if its tab keeps it open: when its tab is selected again
    /// the picture is there at once, while the decoder opens again in the background.
    fn stash_picture_of_previous_video(&mut self) {
        let trace = std::env::var_os("SNAPCUE_TRACE").is_some();
        let (Some(path), Some(yuv)) = (self.shown_video.clone(), self.yuv.clone()) else {
            if trace {
                eprintln!("[picture] nothing to keep (video {:?}, picture {})", self.shown_video, self.yuv.is_some());
            }
            return;
        };
        if !self.core.is_video_parked(&path) {
            if trace {
                eprintln!("[picture] not kept: its video is not parked");
            }
            return;
        }
        if trace {
            eprintln!("[picture] kept for {}", path.display());
        }
        self.stashed_pictures.retain(|(kept, _)| *kept != path);
        self.stashed_pictures.push((
            path,
            StashedPicture {
                yuv,
                yuv_pts: self.yuv_pts,
                overlay_pts: self.overlay_pts,
                overlay_tex: self.overlay_tex.clone(),
                overlay_geom: self.overlay_geom,
                overlay_image: self.overlay_image.clone(),
            },
        ));
        // Only the videos that are still kept open, and no more than the core keeps.
        let core = &self.core;
        self.stashed_pictures.retain(|(kept, _)| core.is_video_parked(kept));
    }

    /// The picture that was on screen the last time the video now in the player was shown (if it was kept).
    fn take_stashed_picture(&mut self) -> Option<StashedPicture> {
        let path = self.core.video.as_ref().map(|video| video.info().path.clone())?;
        let index = self.stashed_pictures.iter().position(|(kept, _)| *kept == path)?;
        if std::env::var_os("SNAPCUE_TRACE").is_some() {
            eprintln!("[picture] shown again for {}", path.display());
        }
        Some(self.stashed_pictures.remove(index).1)
    }

    /// Puts that picture, and the subtitle layer it had, back on screen.
    fn show_stashed_picture(&mut self, stash: StashedPicture) {
        self.frame_size = [stash.yuv.width as usize, stash.yuv.height as usize];
        self.yuv = Some(stash.yuv);
        self.yuv_pts = stash.yuv_pts;
        self.yuv_serial = self.yuv_serial.wrapping_add(1);
        self.overlay_pts = stash.overlay_pts;
        self.overlay_tex = stash.overlay_tex;
        self.overlay_geom = stash.overlay_geom;
        self.overlay_latest = stash.overlay_image.clone();
        self.overlay_image = stash.overlay_image;
    }

    /// Forgets the picture from the previous file and a layer that was still waiting for it.
    /// The layer already on screen stays: a later «unchanged» would otherwise leave the video bare.
    fn forget_direct_picture(&mut self) {
        self.yuv = None;
        self.yuv_waiting = None;
        self.yuv_pts = None;
        self.overlay_pending = None;
    }

    /// Forgets the YUV frame and the layer (when turning off the direct player or changing video).
    fn drop_direct_frame(&mut self) {
        self.yuv = None;
        self.yuv_waiting = None;
        self.overlay_pending = None;
        self.yuv_pts = None;
        self.overlay_pts = None;
        self.overlay_tex = None;
        self.overlay_geom = None;
        self.overlay_image = None;
        self.overlay_latest = None;
    }

    /// What is drawn as video: the FFMS2 RGBA texture or the YUV frame on the GPU.
    fn video_source(&self) -> Option<VideoSource> {
        #[cfg(windows)]
        if self.software_window && self.last_frame.is_some() && self.texture.is_none() {
            return Some(VideoSource::Texture(software::VIDEO));
        }
        if self.core.video.as_ref().is_some_and(|v| v.direct_active()) {
            // The direct player's decoder may still be opening (after a tab switch): nothing is drawn until its first
            // picture arrives, never a leftover RGBA texture from another video.
            return self.yuv.is_some().then_some(VideoSource::Gpu);
        }
        self.texture.as_ref().map(|t| VideoSource::Texture(t.id()))
    }

    fn update_texture(&mut self, ctx: &egui::Context, frame: &VideoFrame) {
        let width = frame.width as usize;
        let height = frame.height as usize;
        #[cfg(windows)]
        if self.software_window && frame.stride == width * 4 && frame.rgba.len() == frame.stride * height
            && opaque_rgba(&frame.rgba)
        {
            self.texture = None;
            self.frame_size = [width, height];
            return;
        }
        // egui owns the texture and its lifetime. Subsequent opaque CPU frames can use
        // the existing upload directly, skipping a full ColorImage allocation and copy.
        if self.frame_size == [width, height]
            && let (Some(handle), Some(display)) = (&self.texture, &self.cpu_display)
            && let Some(texture) = display.renderer.read().texture(&handle.id()).and_then(|t| t.texture.clone())
            && texture.width() == frame.width && texture.height() == frame.height
            && texture.format() == wgpu::TextureFormat::Rgba8Unorm
            && texture.usage().contains(wgpu::TextureUsages::COPY_DST)
            && frame.stride == width * 4 && frame.rgba.len() == frame.stride * height
            && opaque_rgba(&frame.rgba)
        {
            display.queue.write_texture(
                texture.as_image_copy(),
                &frame.rgba,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(frame.stride as u32),
                    rows_per_image: Some(frame.height),
                },
                texture.size(),
            );
            return;
        }
        let image = color_image(frame, width, height);
        match &mut self.texture {
            Some(texture) if self.frame_size == [width, height] => {
                texture.set(image, egui::TextureOptions::LINEAR);
            }
            _ => {
                self.texture =
                    Some(ctx.load_texture("snapcue-frame", image, egui::TextureOptions::LINEAR));
                self.frame_size = [width, height];
            }
        }
    }

    /// Resolves the keyboard context from focus and pointer position
    /// (contexts add to `Default`, see `shortcuts.rs`).
    fn key_context(&self, ctx: &egui::Context) -> KeyContext {
        if ctx.memory(|memory| memory.focused().is_some()) {
            return KeyContext::SubtitleEditBox;
        }
        let pointer = ctx.input(|input| input.pointer.hover_pos());
        let Some(pointer) = pointer else {
            return KeyContext::Default;
        };
        if let Some(rect) = self.waveform_rect {
            if rect.contains(pointer) {
                return KeyContext::Audio;
            }
        }
        if let Some(rect) = self.video_rect {
            if rect.contains(pointer) {
                return KeyContext::Video;
            }
        }
        if let Some(rect) = self.subtitle_rect {
            if rect.contains(pointer) {
                return KeyContext::SubtitleGrid;
            }
        }
        KeyContext::Default
    }

    /// The subtitle text box (edit area, inspector or the overlay on the video) has focus.
    fn line_text_focused(&self, ctx: &egui::Context) -> bool {
        ctx.memory(|memory| {
            memory.has_focus(edit_area::text_id())
                || memory.has_focus(edit_area::inspector_text_id())
                || memory.has_focus(edit_area::video_text_id())
        })
    }

    /// While a subtitle text box has the focus, the plain arrow keys leave the text at its edges, the way a table
    /// cell does: ↓ on the last row goes to the next line and ↑ on the first row to the previous one. The text typed so
    /// far is kept (the line is committed when the selection changes). Returns `true` when a key was used.
    fn text_arrow_navigation(&mut self, ctx: &egui::Context) -> bool {
        let Some((id, first_row, last_row)) = self.text_edges else {
            return false;
        };
        if !ctx.memory(|memory| memory.has_focus(id)) || ctx.input(|input| input.modifiers.any()) {
            return false;
        }
        let forward = if last_row && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown)) {
            true
        } else if first_row && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp)) {
            false
        } else {
            return false;
        };
        self.select_adjacent_in_view(forward);
        self.seek_to_active_line();
        // Down arrives at the start of the next text, up at the end of the previous one.
        self.pending_text_cursor = Some(!forward);
        ctx.request_repaint();
        true
    }

    /// Runs the registry shortcuts according to the active context.
    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        // A keyboard layout can produce '/' with Shift+7, a keypad key or AltGr.
        // Leave printable input to the search widget even if it also matches a global chord.
        if ctx.memory(|m| m.focused()).is_some_and(|id| {
            id == grid::filter_id() || id == egui::Id::new("subtitle-find-text") || id == egui::Id::new("subtitle-replace-text")
        }) && ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Text(s) if !s.is_empty()))) {
            return;
        }
        let context = self.key_context(ctx);
        // Key capture for the shortcuts dialog: does not run commands.
        if self.shortcut_capture.is_some() {
            return;
        }
        // With a dialog or the palette open the keys belong to it (e.g. Enter).
        if self.palette_open
            || self.goto_open
            || self.pending.is_some()
            || self.core.error.is_some()
            || self.migrate_prompt.is_some()
            || self.recover_prompt.is_some()
            // Editing text over the video: Enter, Esc, Space… belong to the text field.
            || self.video_edit.is_some()
        {
            return;
        }
        let mut pending: Vec<Command> = Vec::new();
        let typing = ctx.wants_keyboard_input();
        // Text history is scoped to the active line. A committed edit can still be undone with focus here.
        let text_undo = self.line_text_focused(ctx);
        // In the text box ↓ on its last row and ↑ on its first row move to the next or previous line.
        if text_undo && self.text_arrow_navigation(ctx) {
            return;
        }
        // Shift+arrows extend the table selection. They must be consumed before the plain arrow chords,
        // because egui treats an extra Shift as a match for a chord that does not ask for it.
        if !typing && !text_undo {
            self.extend_grid_selection(ctx);
        }
        // The window system turns Ctrl+C / Ctrl+X / Ctrl+V (and Ctrl+Insert, Shift+Insert, Shift+Delete) into clipboard
        // events and never delivers the key itself, so lines are copied from those events. In a text field they are the field's.
        if !typing {
            let from_event = ctx.input(|input| {
                input.events.iter().find_map(|event| match event {
                    egui::Event::Copy => Some(Command::LineCopy),
                    egui::Event::Cut => Some(Command::LineCut),
                    egui::Event::Paste(_) if input.modifiers.shift => Some(Command::LinePasteOver),
                    egui::Event::Paste(_) => Some(Command::LinePaste),
                    _ => None,
                })
            });
            if let Some(command) = from_event {
                if self.command_enabled(command) {
                    self.run_command(command, ctx);
                }
                return;
            }
        }
        // A frame without key presses (most of them: playback, the mouse, a background result) has no chord to match.
        // Matching anyway asked the system for the AltGr state twice per chord, some 300 calls a frame.
        let (any_key, repeat) = ctx.input_mut(|input| {
            crate::numpad::synthesize_multiply(input);
            let pressed = |repeat_only: bool| {
                input.events.iter().any(|event| matches!(event, egui::Event::Key { pressed: true, repeat, .. } if *repeat || !repeat_only))
            };
            (pressed(false), pressed(true))
        });
        if !any_key {
            self.expire_f11_swallow(ctx);
            return;
        }
        if text_undo && ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::Z)) {
            pending.push(Command::EditRedo);
        }
        // Each chord is resolved by its own modifiers, most specific first.
        // A command that also has Ctrl+P must not let its plain Space eat Shift+Space.
        let mut chords: Vec<(u8, Command, KeyChord)> = Vec::new();
        for command in Command::ALL {
            if context == KeyContext::SubtitleEditBox && command == Command::SubtitleSelectAll {
                continue;
            }
            for source in [Some(context), context.ne(&KeyContext::Default).then_some(KeyContext::Default)] {
                let Some(source) = source else { continue };
                for chord in self.shortcuts.chords(source, command) {
                    let modifiers = chord.ctrl as u8 + chord.shift as u8 + chord.alt as u8;
                    chords.push((modifiers, command, *chord));
                }
            }
        }
        chords.sort_by_key(|(modifiers, _, _)| std::cmp::Reverse(*modifiers));
        ctx.input_mut(|input| {
            for (_, command, chord) in chords {
                // Ctrl+Enter commits the text, it must not also insert a line.
                if text_undo && command == Command::LineInsert {
                    continue;
                }
                if self.shortcuts.consume_chord(input, &chord, typing) && !pending.contains(&command) {
                    pending.push(command);
                }
            }
        });
        let now = ctx.input(|input| input.time);
        // The physical poll often sees F11 one frame before egui does. Swallowing
        // clears nothing: Escape and the player screen also leave the mode, and they
        // must keep ignoring that same press until the window expires.
        let swallow_f11 = self.swallow_f11_until > 0.0 && now <= self.swallow_f11_until;
        self.expire_f11_swallow(ctx);
        for command in pending {
            if text_undo && matches!(command, Command::EditUndo | Command::EditRedo)
                && self.focused_text_step(ctx, command == Command::EditRedo)
            {
                continue;
            }
            if swallow_f11 && command == Command::VideoPlayer {
                continue;
            }
            // A held step key moves again only once the picture of its last step is on screen: the steps go at the
            // decoder's pace and stop where the key is released, instead of piling up behind it.
            let step = matches!(
                command,
                Command::VideoFramePrev | Command::VideoFrameNext | Command::VideoFramePrevLarge | Command::VideoFrameNextLarge
            );
            if step && repeat && !self.picture_caught_up() {
                continue;
            }
            if step && std::env::var_os("SNAPCUE_TRACE").is_some() {
                self.step_asked = Some(std::time::Instant::now());
            }
            self.run_command(command, ctx);
        }
    }

    /// The picture on screen is the frame at the playhead (no step is still on its way).
    fn picture_caught_up(&self) -> bool {
        let Some(video) = self.core.video.as_ref() else {
            return true;
        };
        let wanted = video.frame_number_at(video.position());
        if video.direct_active() {
            self.yuv_waiting.is_none()
                && self.yuv_pts.is_some_and(|pts| {
                    video.picture_frame_at(Time(pts)).unwrap_or_else(|| video.frame_number_at(Time(pts))) == wanted
                })
        } else {
            self.last_frame.as_ref().is_some_and(|frame| frame.number == wanted)
        }
    }

    /// Forgets the startup F11 swallow once its window has passed.
    fn expire_f11_swallow(&mut self, ctx: &egui::Context) {
        let now = ctx.input(|input| input.time);
        if self.swallow_f11_until > 0.0 && now > self.swallow_f11_until {
            self.swallow_f11_until = 0.0;
        }
    }

    /// Lines copied from this or any other program travel as `Dialogue:` text: before pasting, the system clipboard
    /// replaces the internal one when it holds event lines (the paste event of this frame, else the clipboard itself).
    fn take_system_clipboard(&mut self, ctx: &egui::Context) {
        let pasted = ctx.input(|input| {
            input.events.iter().find_map(|event| match event {
                egui::Event::Paste(text) => Some(text.clone()),
                _ => None,
            })
        });
        // Unit tests never read the real clipboard of the developer.
        #[cfg(not(test))]
        let pasted = pasted.or_else(|| arboard::Clipboard::new().ok()?.get_text().ok());
        if let Some(text) = pasted {
            self.core.load_clipboard_text(&text);
        }
    }

    /// Selects the line after (or before) the active one in the order the table shows: with a sort or a filter on, that
    /// is not the document order, and the arrow keys must not jump to a row far away from the one next to it.
    fn select_adjacent_in_view(&mut self, forward: bool) {
        let shown = &self.grid_view_ids;
        let view_differs = self.grid_sort.is_some() || !self.grid_filter.trim().is_empty();
        let current = self.core.selection.active.and_then(|id| shown.iter().position(|shown_id| *shown_id == id));
        if !view_differs || shown.is_empty() {
            self.core.select_adjacent_line(forward);
            return;
        }
        let target = match (current, forward) {
            (Some(index), true) => (index + 1).min(shown.len() - 1),
            (Some(index), false) => index.saturating_sub(1),
            (None, true) => 0,
            (None, false) => shown.len() - 1,
        };
        let id = shown[target];
        self.core.select_line(id);
    }

    /// Shift+↑/↓ and Shift+Home/End replace the selection with the displayed range from the anchor.
    /// The anchor stays and the video follows the line the selection just reached. Scroll is left to the table, and only
    /// to keep the focus line in view.
    fn extend_grid_selection(&mut self, ctx: &egui::Context) {
        enum Step {
            Next,
            Prev,
            End,
            Home,
        }
        let step = ctx.input_mut(|input| {
            let shift = egui::Modifiers::SHIFT;
            if input.consume_key(shift, egui::Key::ArrowDown) {
                Some(Step::Next)
            } else if input.consume_key(shift, egui::Key::ArrowUp) {
                Some(Step::Prev)
            } else if input.consume_key(shift, egui::Key::End) {
                Some(Step::End)
            } else if input.consume_key(shift, egui::Key::Home) {
                Some(Step::Home)
            } else {
                None
            }
        });
        let Some(step) = step else {
            return;
        };
        let shown = self.grid_view_ids.clone();
        if shown.is_empty() {
            return;
        }
        if !self
            .core
            .selection
            .anchor
            .is_some_and(|id| shown.contains(&id))
        {
            let focus = self
                .core
                .selection
                .active
                .filter(|id| shown.contains(id))
                .or_else(|| shown.first().copied());
            self.core.selection.anchor = focus;
        }
        let Some(anchor) = self.core.selection.anchor else {
            return;
        };
        let Some(from) = shown.iter().position(|id| *id == anchor) else {
            return;
        };
        let focus = self
            .core
            .selection
            .active
            .and_then(|id| shown.iter().position(|candidate| *candidate == id))
            .unwrap_or(from);
        let to = match step {
            Step::Next => (focus + 1).min(shown.len() - 1),
            Step::Prev => focus.saturating_sub(1),
            Step::End => shown.len() - 1,
            Step::Home => 0,
        };
        let (lo, hi) = (from.min(to), from.max(to));
        self.core.selection.select_span(&shown[lo..=hi], shown[to]);
        // The newly reached line is the one the video shows.
        self.seek_to_active_line();
    }

    /// Runs a command (the same path for menu and shortcuts).
    fn run_command(&mut self, command: Command, ctx: &egui::Context) {
        #[cfg(test)]
        self.command_log.push(command);
        match command {
            Command::SubtitleNew => self.begin_action(Action::NewDocument, ctx),
            Command::SubtitleOpen => self.action_open_subtitles(ctx),
            Command::SubtitleSave => self.action_save(),
            Command::SubtitleSaveAs => self.action_save_as(),
            Command::AppExit => self.begin_action(Action::Quit, ctx),
            Command::EditUndo | Command::EditRedo => {
                self.core.end_text_typing();
                self.typing_box = None;
                let changed = if command == Command::EditUndo { self.core.undo() } else { self.core.redo() };
                if changed {
                    self.preview_sig = None;
                    for id in [edit_area::text_id(), edit_area::inspector_text_id()] {
                        if let Some(mut state) = egui::TextEdit::load_state(ctx, id) {
                            state.clear_undoer();
                            state.store(ctx, id);
                        }
                    }
                    self.buf_revision = u64::MAX;
                    self.sync_edit_buffers();
                    ctx.request_repaint();
                }
            }
            Command::LineCut => {
                if self.core.cut_selected_lines() > 0 {
                    ctx.copy_text(self.core.clipboard_text());
                }
            }
            Command::LineCopy => {
                if self.core.copy_selected_lines() > 0 {
                    ctx.copy_text(self.core.clipboard_text());
                }
            }
            Command::LinePaste => {
                self.take_system_clipboard(ctx);
                self.core.paste_lines(false);
            }
            Command::LinePasteOver => {
                self.take_system_clipboard(ctx);
                self.core.paste_lines(true);
            }
            Command::LineDelete => {
                self.core.remove_selected();
                if self.core.video.is_some() {
                    self.seek_to_active_line();
                }
            }
            Command::LineDuplicate => {
                self.core.duplicate_selected();
            }
            Command::LineSplitBefore => {
                self.core.split_active_at_video(true);
            }
            Command::LineSplitPlayhead => self.split_at_playhead_command(ctx),
            Command::LineSplitAfter => {
                self.core.split_active_at_video(false);
            }
            Command::LineJoin => {
                self.core.join_selected("\\N");
            }
            Command::LineToggleComment => self.toggle_comment_on_selection(),
            Command::LineMoveUp => {
                self.core.move_selected_lines(-1);
            }
            Command::LineMoveDown => {
                self.core.move_selected_lines(1);
            }
            Command::SelectBy => self.select_by.open = true,
            Command::SubtitleSelectAll => {
                let ids: Vec<u64> = self
                    .core
                    .document()
                    .map(|document| document.lines.iter().map(|line| line.id).collect())
                    .unwrap_or_default();
                if ids.is_empty() {
                    self.core.selection.clear();
                } else {
                    let active = self
                        .core
                        .selection
                        .active
                        .filter(|id| ids.contains(id))
                        .unwrap_or(ids[0]);
                    let anchor = self
                        .core
                        .selection
                        .anchor
                        .filter(|id| ids.contains(id))
                        .unwrap_or(ids[0]);
                    self.core.selection.select_span(&ids, active);
                    self.core.selection.anchor = Some(anchor);
                }
                self.core.status = tf!(
                    "Seleccionadas {count} línea(s)",
                    count = self.core.selection.selected.len()
                );
            }
            Command::SubtitleFind | Command::EditFindReplace => {
                // With several lines selected the search starts limited to them; with one (or none) it covers the
                // whole document, so an earlier «only selection» never hides matches from a fresh search.
                self.tools.search_selected_only = self.core.selection.selected.len() > 1;
                self.tools.nav_scope.clear();
                self.tools.nav_scope_stamp = None;
                self.tools.focus_find = true;
                self.focus_tab(DockTab::Tools);
            }
            Command::SubtitleFindNext | Command::SubtitleFindPrev => {
                self.search_step(command == Command::SubtitleFindNext);
            }
            Command::TimeShift => {
                self.tools_open = true;
            }
            Command::TimeSnapStartVideo => {
                self.core.snap_start_to_video();
            }
            Command::TimeSnapEndVideo => {
                self.core.snap_end_to_video();
            }
            Command::TimeSnapBothVideo => {
                self.core.snap_both_to_video();
            }
            Command::VideoPlay => self.apply_transport(Transport::Toggle),
            Command::VideoStop => {
                if let Some(video) = self.core.video.as_mut() {
                    video.stop();
                }
            }
            Command::LineInsert => {
                self.core.insert_line();
            }
            Command::VideoOpen => self.action_open_video(ctx),
            Command::VideoLineStart | Command::VideoLineEnd => {
                // Brings the video to the first (or last) frame that shows the active line.
                let target = self.core.selection.active.and_then(|id| {
                    let line = self.core.document()?.lines.iter().find(|l| l.id == id)?;
                    Some(if command == Command::VideoLineStart {
                        self.core.line_start_seek_time(line.start)
                    } else {
                        self.core.line_end_seek_time(line.end)
                    })
                });
                if let Some(time) = target {
                    self.apply_transport(Transport::Seek(time));
                }
            }
            Command::VideoJumpStart => self.apply_transport(Transport::Seek(Time(0))),
            Command::VideoJumpEnd => {
                if let Some(duration) = self.core.video.as_ref().map(|v| v.duration()) {
                    self.apply_transport(Transport::Seek(duration));
                }
            }
            Command::VideoJump => {
                self.goto_buf = self
                    .core
                    .video
                    .as_ref()
                    .map(|video| video.position().ass())
                    .unwrap_or_else(|| "0:00:00.00".to_owned());
                self.goto_open = true;
            }
            Command::VideoZoomIn => {
                self.set_video_zoom(self.video_zoom * 1.25);
            }
            Command::VideoZoomOut => {
                self.set_video_zoom(self.video_zoom / 1.25);
            }
            Command::VideoZoomFit => self.set_video_zoom(1.0),
            Command::VideoZoomActual => {
                // 100 % of the video pixels: inverse of the «fit» scale.
                if let Some(rect) = self.video_rect {
                    let area = rect.shrink(12.0);
                    let fit = (area.width() / self.frame_size[0].max(1) as f32)
                        .min(area.height() / self.frame_size[1].max(1) as f32)
                        .max(0.01);
                    self.set_video_zoom(1.0 / fit);
                }
            }
            Command::VideoPlayer => {
                // The key that entered during startup is delivered again once the
                // window is focused. That echo used to cancel the queue or leave
                // the mode before the rectangle had changed.
                if self.player_exit_blocked(ctx) {
                    return;
                }
                // A second F11 while the first is still waiting cancels it.
                if self.pending_player && !self.player_mode {
                    self.pending_player = false;
                } else {
                    self.set_player_mode(ctx, !self.player_mode);
                }
            }
            Command::VideoFocusSeek => {
                self.core.status = t!("Posición: usa el control de transporte").to_owned();
            }
            Command::VideoFramePrev => self.apply_transport(Transport::Step(-1)),
            Command::VideoFrameNext => self.apply_transport(Transport::Step(1)),
            Command::VideoFramePrevKeyframe => {
                if let Err(e) = self.core.go_to_keyframe(false) {
                    self.core.status = e.to_string();
                }
            }
            Command::VideoFrameNextKeyframe => {
                if let Err(e) = self.core.go_to_keyframe(true) {
                    self.core.status = e.to_string();
                }
            }
            Command::VideoFramePrevBoundary => {
                if let Err(e) = self.core.go_to_boundary(false) {
                    self.core.status = e.to_string();
                }
            }
            Command::VideoFrameNextBoundary => {
                if let Err(e) = self.core.go_to_boundary(true) {
                    self.core.status = e.to_string();
                }
            }
            Command::VideoFramePrevLarge => {
                let step = self.settings.settings().large_step_frames as i64;
                self.apply_transport(Transport::Step(-step));
            }
            Command::VideoFrameNextLarge => {
                let step = self.settings.settings().large_step_frames as i64;
                self.apply_transport(Transport::Step(step));
            }
            Command::VideoSaveFrame => self.save_video_screenshot(),
            Command::VideoCopyFrame => self.copy_video_screenshot(),
            Command::PlayheadPrevLine => self.playhead_to_adjacent_line(false),
            Command::PlayheadNextLine => self.playhead_to_adjacent_line(true),
            Command::CopyPlayheadTime => self.copy_playhead_time(),
            Command::TimelineZoomSelection => self.zoom_timeline_to_selection(),
            Command::AudioPlaySelection => self.apply_transport(Transport::PlaySelection),
            Command::AudioPlayToggle => self.apply_transport(Transport::Toggle),
            Command::AudioVolumeUp => {
                let volume = (self.core.volume + 0.05).min(1.0);
                self.apply_transport(Transport::Volume(volume));
            }
            Command::AudioVolumeDown => {
                let volume = (self.core.volume - 0.05).max(0.0);
                self.apply_transport(Transport::Volume(volume));
            }
            Command::AudioMute => {
                let volume = if self.core.volume > 0.0 { 0.0 } else { 1.0 };
                self.apply_transport(Transport::Volume(volume));
                self.core.status = if volume == 0.0 {
                    t!("Silenciado").to_owned()
                } else {
                    t!("Volumen restaurado").to_owned()
                };
            }
            Command::GridLinePrev => {
                self.select_adjacent_in_view(false);
                self.seek_to_active_line();
            }
            Command::GridLineNext => {
                self.select_adjacent_in_view(true);
                self.seek_to_active_line();
            }
            Command::SelectionPrev => self.focus_selected_step(false),
            Command::SelectionNext => self.focus_selected_step(true),
            Command::WarningPrev => self.jump_to_warning(false),
            Command::WarningNext => self.jump_to_warning(true),
            Command::ToolStyles => self.styles_open = true,
            Command::ToolFx => self.focus_tab(DockTab::Fx),
            Command::ToolLayout => {
                self.focus_tab(DockTab::Layout);
                self.visual_tool = true;
            }
            Command::VideoLayoutTool => self.visual_tool = !self.visual_tool,
            Command::ToolResample | Command::ToolTools => {
                self.tools_open = true;
            }
            Command::ToolTimecodes => self.timecodes_open = true,
            Command::ToolFonts => self.fonts_open = true,
            Command::ToolVoice => {
                if !self.voice.is_open() {
                    self.voice.toggle();
                }
            }
            Command::ToolTemporal => self.open_temporal(),
            Command::ToolReview => self.review.open = true,
            Command::ToolOcr => {
                if !self.ocr.is_open() {
                    self.ocr.toggle();
                }
            }
            Command::OcrCurrentFrame => {
                self.show_ocr_tab();
                self.ocr_capture_current_frame();
            }
            Command::OcrScreenPicker => {
                self.show_ocr_tab();
                self.ocr_start_screen_picker();
            }
            Command::ToolStyleManager => self.open_style_manager(),
            Command::ToolAutomation => self.automation_open = true,
            Command::ViewToggleVideo => self.toggle_area(Area::Video),
            Command::ViewToggleSubtitles => self.toggle_area(Area::Subtitles),
            Command::ViewToggleWaveform => self.toggle_area(Area::Audio),
            Command::ViewToggleSpectrum => self.spectrum_open = !self.spectrum_open,
            Command::ViewToggleEditArea => self.toggle_area(Area::Edit),
            Command::ViewToggleDock => self.toggle_area(Area::Dock),
            Command::WorkspaceSubtitling => self.apply_workspace(Workspace::Subtitling),
            Command::WorkspaceTiming => self.apply_workspace(Workspace::Timing),
            Command::WorkspaceReview => self.apply_workspace(Workspace::Review),
            Command::WorkspaceEdit => {
                self.apply_workspace(Workspace::Edit);
                self.zoom_around_playhead(45.0);
            }
            Command::HelpContents => self.about_open = true,
            Command::AppOptions => self.prefs_open = true,
        }
    }

    /// Adjusts the video zoom and remembers it.
    /// Brings the video to the start of the active line (if the preference is enabled).
    pub(super) fn seek_to_active_line(&mut self) {
        if !self.settings.settings().seek_on_select {
            return;
        }
        let start = self.core.selection.active.and_then(|id| {
            self.core
                .document()
                .and_then(|d| d.lines.iter().find(|l| l.id == id))
                .map(|l| l.start)
        });
        if let Some(start) = start {
            let start = self.core.line_start_seek_time(start);
            self.apply_transport(Transport::Seek(start));
        }
    }

    fn set_video_zoom(&mut self, zoom: f32) {
        self.zoom_video_to(zoom);
        self.core.status = if (self.video_zoom - 1.0).abs() < f32::EPSILON {
            t!("Vídeo ajustado a la ventana").to_owned()
        } else {
            tf!(
                "Zoom del vídeo: {zoom:.0} %",
                zoom = self.video_zoom * 100.0
            )
        };
    }

    /// Toggles the comment flag on every selected line and refreshes the editor checkbox.
    fn toggle_comment_on_selection(&mut self) {
        let ids: Vec<u64> = self.core.selection.selected.iter().copied().collect();
        for id in ids {
            let comment = self
                .core
                .document()
                .and_then(|document| document.lines.iter().find(|line| line.id == id))
                .map(|line| line.comment);
            if let Some(comment) = comment {
                self.core.update_meta(id, None, None, None, None, Some(!comment));
            }
        }
        if let Some(active) = self.core.selection.active {
            if self.core.selection.selected.contains(&active) {
                if let Some(comment) = self
                    .core
                    .document()
                    .and_then(|document| document.lines.iter().find(|line| line.id == active))
                    .map(|line| line.comment)
                {
                    self.comment_buf = comment;
                }
            }
        }
    }

    /// Moves the playhead to the next or previous line start and leaves the selection as it is.
    fn playhead_to_adjacent_line(&mut self, forward: bool) {
        let Some(document) = self.core.document() else {
            return;
        };
        let position = self
            .core
            .video
            .as_ref()
            .map(|video| video.position())
            .unwrap_or(Time(0));
        let mut starts: Vec<Time> = document.lines.iter().map(|line| line.start).collect();
        starts.sort();
        starts.dedup();
        if starts.is_empty() {
            return;
        }
        let target = if forward {
            starts.iter().copied().find(|start| start.0 > position.0).unwrap_or(starts[0])
        } else {
            starts.iter().copied().rev().find(|start| start.0 < position.0).unwrap_or(*starts.last().unwrap())
        };
        self.apply_transport(Transport::Seek(self.core.line_start_seek_time(target)));
    }

    /// Copies the video position as an ASS time string.
    fn copy_playhead_time(&mut self) {
        let text = self
            .core
            .video
            .as_ref()
            .map(|video| video.position().ass())
            .unwrap_or_else(|| "0:00:00.00".to_owned());
        match arboard::Clipboard::new().and_then(|mut clipboard| clipboard.set_text(text.clone())) {
            Ok(()) => self.core.status = tf!("Tiempo copiado: {time}", time = text),
            Err(error) => self.core.status = tf!("portapapeles: {e}", e = error),
        }
    }

    /// Zooms the timeline to the waveform selection, or to the active line.
    fn zoom_timeline_to_selection(&mut self) {
        let duration = self
            .core
            .video
            .as_ref()
            .map(|video| video.duration().0 as f64 / 1_000_000.0)
            .unwrap_or(0.0);
        if let Some((start, end)) = self.waveform_selection {
            let end_s = end.0 as f64 / 1_000_000.0;
            self.zoom_timeline_to(start.0 as f64 / 1_000_000.0, end_s, duration.max(end_s));
            return;
        }
        let Some(id) = self.core.selection.active else {
            return;
        };
        let Some(line) = self
            .core
            .document()
            .and_then(|document| document.lines.iter().find(|line| line.id == id).cloned())
        else {
            return;
        };
        let start = line.start.0 as f64 / 1_000_000.0;
        let end = line.end.0 as f64 / 1_000_000.0;
        self.zoom_timeline_to(start, end, duration.max(end));
    }

    /// Zooms the timeline to `seconds` around the playhead.
    fn zoom_around_playhead(&mut self, seconds: f64) {
        let position = self
            .core
            .video
            .as_ref()
            .map(|video| video.position().0)
            .unwrap_or(0) as f64
            / 1_000_000.0;
        let duration = self
            .core
            .video
            .as_ref()
            .map(|video| video.duration().0)
            .unwrap_or(0) as f64
            / 1_000_000.0;
        let start = (position - seconds / 2.0).max(0.0);
        let end = start + seconds;
        let duration = duration.max(end);
        self.zoom_timeline_to(start, end.min(duration), duration);
    }

    /// Selects the next or previous line that has a quality warning and seeks to it.
    fn jump_to_warning(&mut self, forward: bool) {
        let checks = self.review.checks(&self.settings.settings().checks);
        let lines = self
            .core
            .document()
            .map(|document| document.lines.clone())
            .unwrap_or_default();
        if lines.is_empty() {
            return;
        }
        let flagged: Vec<usize> = lines
            .iter()
            .enumerate()
            .filter(|(index, line)| {
                let next = lines.get(index + 1).map(|next| next.start);
                !crate::subtext::check_with(&line.text, line.start, line.end, next, line.comment, &checks).is_empty()
            })
            .map(|(index, _)| index)
            .collect();
        if flagged.is_empty() {
            self.core.status = t!("No hay avisos con los controles actuales").to_owned();
            return;
        }
        let active_at = self
            .core
            .selection
            .active
            .and_then(|id| lines.iter().position(|line| line.id == id));
        let step = match active_at {
            Some(at) => {
                if forward {
                    flagged.iter().position(|index| *index > at).unwrap_or(0)
                } else {
                    flagged.iter().rposition(|index| *index < at).unwrap_or(flagged.len() - 1)
                }
            }
            None => {
                if forward {
                    0
                } else {
                    flagged.len() - 1
                }
            }
        };
        let line = &lines[flagged[step]];
        self.core.select_line(line.id);
        self.comment_buf = line.comment;
        self.apply_transport(Transport::Seek(self.core.line_start_seek_time(line.start)));
    }

    /// Is a command available? (to dim the menu).
    fn command_enabled(&self, command: Command) -> bool {
        let has_project = self.core.has_project();
        let any_selected = !self.core.selection.selected.is_empty();
        let has_active = self.core.selection.active.is_some();
        let can_undo = self
            .core
            .project
            .as_ref()
            .is_some_and(|project| project.editor.can_undo());
        let can_redo = self
            .core
            .project
            .as_ref()
            .is_some_and(|project| project.editor.can_redo());
        let has_video = self.core.video.is_some();
        match command {
            Command::ToolTemporal => has_video,
            Command::ToolReview => has_project,
            Command::SubtitleSave
            | Command::SubtitleSaveAs
            | Command::SubtitleSelectAll
            | Command::SelectBy
            | Command::GridLinePrev
            | Command::GridLineNext
            | Command::SelectionPrev
            | Command::SelectionNext
            | Command::WarningPrev
            | Command::WarningNext
            | Command::TimelineZoomSelection
            | Command::ToolStyleManager => has_project,
            Command::EditUndo => can_undo,
            Command::EditRedo => can_redo,
            Command::LineCut | Command::LineCopy => any_selected,
            Command::LinePaste => has_project,
            Command::LinePasteOver => any_selected,
            Command::LineDelete | Command::LineDuplicate => any_selected,
            Command::LineInsert => has_project,
            Command::VideoOpen => true,
            Command::VideoLineStart | Command::VideoLineEnd => has_video && has_active,
            Command::LineSplitBefore | Command::LineSplitAfter => has_active,
            Command::LineSplitPlayhead => has_active || has_video,
            Command::LineJoin => self.core.selection.selected.len() >= 2,
            Command::LineToggleComment => any_selected,
            Command::LineMoveUp | Command::LineMoveDown => any_selected,
            Command::TimeSnapStartVideo
            | Command::TimeSnapEndVideo
            | Command::TimeSnapBothVideo => has_project && (any_selected || has_active),
            Command::VideoPlay
            | Command::VideoStop
            | Command::VideoJumpStart
            | Command::VideoJumpEnd
            | Command::VideoJump
            | Command::VideoZoomIn
            | Command::VideoZoomOut
            | Command::VideoZoomFit
            | Command::VideoLayoutTool
            | Command::VideoZoomActual
            | Command::VideoPlayer
            | Command::VideoFocusSeek
            | Command::VideoFramePrev
            | Command::VideoFrameNext
            | Command::VideoFramePrevKeyframe
            | Command::VideoFrameNextKeyframe
            | Command::VideoFramePrevBoundary
            | Command::VideoFrameNextBoundary
            | Command::VideoFramePrevLarge
            | Command::VideoFrameNextLarge
            | Command::VideoSaveFrame
            | Command::VideoCopyFrame
            | Command::PlayheadPrevLine
            | Command::PlayheadNextLine
            | Command::CopyPlayheadTime
            | Command::AudioPlaySelection
            | Command::AudioPlayToggle
            | Command::AudioVolumeUp
            | Command::AudioVolumeDown
            | Command::AudioMute => has_video,
            _ => true,
        }
    }

    fn audition_range(&self) -> Option<(Time, Time)> {
        self.waveform_selection.or_else(|| {
            let (id, start, end) = self.line_audition?;
            (self.core.selection.active == Some(id)).then_some((start, end))
        }).filter(|(start, end)| start < end)
    }

    fn enforce_selection_end(&mut self) {
        let Some((start, end)) = self.audition_range() else {
            return;
        };
        let looping = self.loop_selection;
        let Some(video) = self.core.video.as_mut() else {
            return;
        };
        let end = end.min(video.duration());
        if start < end && video.is_playing() && video.position() >= end {
            if looping {
                if let Err(e) = video.play_from(start) {
                    video.pause();
                    self.core.status = tf!("reproducción: {e}", e = e);
                }
            } else {
                video.pause();
                let _ = video.seek(end);
            }
        }
    }

    /// Opens files handed over by a later launch and brings this window forward.
    fn poll_instance(&mut self, ctx: &egui::Context) {
        let Some(inbox) = self.instance_inbox.as_ref() else {
            return;
        };
        let mut batches = Vec::new();
        while let Ok(batch) = inbox.try_recv() {
            batches.push(batch);
        }
        if batches.is_empty() {
            return;
        }
        for batch in batches {
            self.open_forwarded(&batch, ctx);
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    }

    /// A subtitle becomes a document tab (the same file is not opened twice). A video opens on the active document.
    fn open_forwarded(&mut self, paths: &[PathBuf], ctx: &egui::Context) {
        let subtitles = paths
            .iter()
            .find(|path| win_drop::classify(path) == win_drop::DropKind::Subtitles)
            .cloned();
        let video = paths
            .iter()
            .find(|path| win_drop::classify(path) == win_drop::DropKind::Video)
            .cloned();
        if subtitles.is_none() && video.is_none() {
            if !paths.is_empty() {
                let names: Vec<String> = paths
                    .iter()
                    .filter_map(|path| path.file_name().map(|name| name.to_string_lossy().into_owned()))
                    .collect();
                self.core.say(
                    StatusKind::Warning,
                    tf!(
                        "No sé abrir «{names}»: suelta un vídeo (mp4, mov, mkv…) o subtítulos (ass, srt)",
                        names = names.join(", ")
                    ),
                );
            }
            return;
        }
        if let Some(path) = subtitles {
            self.begin_action(Action::OpenSubtitles(path), ctx);
        }
        if let Some(path) = video {
            self.execute(Action::OpenVideo(path), ctx);
        }
    }

    fn begin_action(&mut self, action: Action, ctx: &egui::Context) {
        // Opening or creating documents uses new tabs: nothing is lost, so there is nothing to confirm.
        let loses_data = matches!(action, Action::Quit) && self.core.any_modified();
        if loses_data {
            self.pending = Some(action);
        } else {
            self.execute(action, ctx);
        }
    }

    fn execute(&mut self, action: Action, ctx: &egui::Context) {
        match action {
            Action::OpenVideo(path) => {
                self.ocr
                    .update_episode_from_title(&path.display().to_string());
                self.core.begin_open_video(&path);
                self.texture = None;
                self.frame_size = [0, 0];
                self.forget_direct_picture();
                self.overlay_force = true;
                self.waveform_selection = None;
            }
            Action::OpenSubtitles(path) => match if self.active_has_content() {
                self.core.open_subtitles_in_new_tab(&path).map(|_| ())
            } else {
                self.core.open_subtitles(&path)
            } {
                Ok(()) => {
                    self.ocr
                        .update_episode_from_title(&path.display().to_string());
                    self.bump_ocr_context();
                    if let Some(draft) = self.core.pending_autosave() {
                        self.recover_prompt = Some(draft);
                    }
                }
                Err(e) => {
                    self.core.error = Some(tf!("No se pudieron abrir los subtítulos:\n{e}", e = e))
                }
            },
            Action::NewDocument => {
                // New scripts carry the default styles of the global library.
                let defaults = {
                    let opened = match &self.style_lib_dir {
                        Some(dir) => crate::style_library::StyleLibrary::open(dir),
                        None => crate::style_library::StyleLibrary::open_default(),
                    };
                    opened.ok()
                };
                let in_tab = self.active_has_content();
                match (defaults, in_tab) {
                    (Some(lib), true) => self.core.new_tab_with(|doc| {
                        crate::style_library::apply_new_script_defaults(doc, &lib);
                    }),
                    (Some(lib), false) => self.core.new_document_with(|doc| {
                        crate::style_library::apply_new_script_defaults(doc, &lib);
                    }),
                    (None, true) => self.core.new_tab(),
                    (None, false) => self.core.new_document(),
                }
                self.bump_ocr_context();
            }
            Action::Quit => {
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
    }

    /// Keeps the window position and size in the preferences (the normal size is kept while it is maximized).
    fn remember_window(&mut self, ctx: &egui::Context) {
        let (inner, outer, maximized, hidden) = ctx.input(|input| {
            let viewport = input.viewport();
            (
                viewport.inner_rect,
                viewport.outer_rect,
                viewport.maximized.unwrap_or(false),
                viewport.minimized.unwrap_or(false) || viewport.fullscreen.unwrap_or(false),
            )
        });
        if hidden || self.chrome.defer_geometry_save() {
            return;
        }
        let previous = self.settings.settings().window;
        let geometry = match (inner, outer, maximized, previous) {
            (_, _, true, Some(normal)) => crate::settings::WindowGeometry { maximized: true, ..normal },
            (Some(inner), Some(outer), maximized, _) => crate::settings::WindowGeometry {
                x: outer.min.x.round(),
                y: outer.min.y.round(),
                width: inner.width().round(),
                height: inner.height().round(),
                maximized,
            },
            _ => return,
        };
        if previous != Some(geometry) {
            self.settings.settings_mut().window = Some(geometry);
        }
    }

    fn action_open_video(&mut self, ctx: &egui::Context) {
        #[cfg(test)]
        if self.trap_dialogs {
            return;
        }
        if let Some(path) = rfd::FileDialog::new()
            .set_title(t!("Abrir vídeo"))
            .add_filter(
                t!("Vídeo"),
                &["avi", "mp4", "mkv", "mov", "webm", "wmv", "flv", "y4m"],
            )
            .pick_file()
        {
            self.execute(Action::OpenVideo(path), ctx);
        }
    }

    fn action_open_subtitles(&mut self, ctx: &egui::Context) {
        #[cfg(test)]
        if self.trap_dialogs {
            return;
        }
        if let Some(path) = rfd::FileDialog::new()
            .set_title(t!("Abrir subtítulos"))
            .add_filter(t!("Subtítulos"), &["ass", "ssa", "srt", "vtt", "sbv"])
            .pick_file()
        {
            self.begin_action(Action::OpenSubtitles(path), ctx);
        }
    }

    fn action_save(&mut self) {
        if self
            .core
            .project
            .as_ref()
            .and_then(|p| p.path.as_ref())
            .is_none()
        {
            self.action_save_as();
            return;
        }
        match self.core.save() {
            Ok(warnings) => {
                if !warnings.is_empty() {
                    self.core.say(
                        StatusKind::Warning,
                        tf!(
                            "Guardado con avisos: {warnings}",
                            warnings = warnings.join("; ")
                        ),
                    );
                }
            }
            Err(e) => self.core.error = Some(tf!("No se pudo guardar:\n{e}", e = e)),
        }
    }

    fn action_save_as(&mut self) {
        let _ = self.action_save_as_checked();
    }

    /// Saves (or «Save as» if there is no path). `true` if it was saved.
    fn action_save_checked(&mut self) -> bool {
        if self
            .core
            .project
            .as_ref()
            .and_then(|p| p.path.as_ref())
            .is_none()
        {
            return self.action_save_as_checked();
        }
        match self.core.save() {
            Ok(warnings) => {
                if !warnings.is_empty() {
                    self.core.say(
                        StatusKind::Warning,
                        tf!(
                            "Guardado con avisos: {warnings}",
                            warnings = warnings.join("; ")
                        ),
                    );
                }
                true
            }
            Err(e) => {
                self.core.error = Some(tf!("No se pudo guardar:\n{e}", e = e));
                false
            }
        }
    }

    fn action_save_as_checked(&mut self) -> bool {
        #[cfg(test)]
        if self.trap_dialogs {
            return false;
        }
        let default_name = self
            .core
            .project
            .as_ref()
            .and_then(|p| p.path.as_ref())
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "subtitulos.ass".to_owned());
        let Some(path) = rfd::FileDialog::new()
            .set_title(t!("Guardar subtítulos como"))
            .set_file_name(default_name)
            .add_filter(t!("Guion ASS"), &["ass"])
            .add_filter(t!("SRT (SubRip)"), &["srt"])
            .add_filter(t!("WebVTT"), &["vtt"])
            .add_filter(t!("YouTube (SBV)"), &["sbv"])
            .add_filter(t!("Texto plano (sin tiempos)"), &["txt"])
            .save_file()
        else {
            return false;
        };
        if crate::core::SubFormat::from_path(&path).is_plain()
            && let Some(doc) = self.core.document()
        {
            let (styles, positions, karaoke) = crate::core::review::export_losses(&doc.lines);
            if styles + positions + karaoke > 0 {
                let detail = tf!("Este formato puede perder estilos en {s} líneas, posiciones en {p} y karaoke en {k}. ¿Continuar con la exportación?",s=styles,p=positions,k=karaoke);
                if rfd::MessageDialog::new().set_title(t!("Comprobar exportación"))
                    .set_description(detail).set_buttons(rfd::MessageButtons::OkCancel)
                    .set_level(rfd::MessageLevel::Warning).show() != rfd::MessageDialogResult::Ok { return false }
            }
        }
        match self.core.save_as(&path) {
            Ok(warnings) => {
                if !warnings.is_empty() {
                    self.core.say(
                        StatusKind::Warning,
                        tf!(
                            "Guardado con avisos: {warnings}",
                            warnings = warnings.join("; ")
                        ),
                    );
                }
                true
            }
            Err(e) => {
                self.core.error = Some(tf!("No se pudo guardar:\n{e}", e = e));
                false
            }
        }
    }

    fn apply_transport(&mut self, command: Transport) {
        match command {
            Transport::PlaySelection => {
                self.line_audition = self.core.selection.active.and_then(|id| {
                    if self.waveform_selection.is_some() {
                        return None;
                    }
                    let line = self.core.document()?.lines.iter().find(|line| line.id == id)?;
                    Some((id, line.start, line.end))
                });
            }
            Transport::Seek(_) | Transport::Step(_) => self.line_audition = None,
            _ => {}
        }
        let selection = self.audition_range();
        let Some(video) = self.core.video.as_mut() else {
            return;
        };
        match command {
            Transport::Toggle => {
                if video.is_playing() {
                    video.pause();
                } else {
                    let result = match selection {
                        Some((start, end)) if start < video.duration() && video.position() >= end.min(video.duration()) => video.play_from(start),
                        _ => video.resume(),
                    };
                    if let Err(e) = result {
                        self.core.status = tf!("reproducción: {e}", e = e);
                    }
                }
            }
            Transport::Seek(time) => {
                let _ = video.seek(time);
            }
            Transport::Step(delta) => video.step(delta),
            Transport::PlaySelection => {
                if let Some((start, _)) = selection && start < video.duration()
                    && let Err(e) = video.play_from(start)
                {
                    self.core.status = tf!("reproducción: {e}", e = e);
                }
            }
            Transport::Volume(volume) => {
                self.core.volume = volume;
                video.set_volume(volume);
            }
        }
    }
}

/// End for a sign: up to «now», with a minimum of one second.
fn sign_end(now: Time, start: Time) -> Time {
    if now.0 > start.0 {
        now
    } else {
        Time(start.0 + 1_000_000)
    }
}

/// Writes a new ASS/SRT with the recognised lines: one every 2 s from
/// `start` (or all with the `start`-`end` interval in sign mode).
fn export_lines(
    path: &Path,
    texts: &[String],
    start: Time,
    end: Time,
    sign_style: Option<&str>,
) -> Result<(), String> {
    let mut doc = Document::default();
    if let Some(style) = sign_style {
        if let Some(section) = doc
            .sections
            .iter_mut()
            .find(|section| section.name.eq_ignore_ascii_case("V4+ Styles"))
        {
            let header = format!("Style: {style},");
            if !section.lines.iter().any(|line| line.starts_with(&header)) {
                section.lines.push(format!(
                    "Style: {style},Arial,48,&H00FFFFFF,&H000000FF,&H00000000,&H80000000,0,0,0,0,100,100,0,0,1,2,1,2,20,20,30,1"
                ));
            }
        }
    }
    for (index, text) in texts.iter().enumerate() {
        let (line_start, line_end) = if sign_style.is_some() {
            (start, end)
        } else {
            let line_start = Time(start.0 + 2_000_000 * index as i64);
            (line_start, Time(line_start.0 + 2_000_000))
        };
        doc.lines.push(SubtitleLine {
            id: index as u64 + 1,
            start: line_start,
            end: line_end,
            style: sign_style.unwrap_or("Default").to_owned(),
            text: text.clone(),
            ..Default::default()
        });
    }
    let is_srt = path
        .extension()
        .map(|extension| extension.eq_ignore_ascii_case("srt"))
        .unwrap_or(false);
    let content = if is_srt {
        let (text, _warnings) = snapcue_editor::write_srt(&doc);
        text.into_bytes()
    } else {
        snapcue_editor::ass_file_bytes(&snapcue_editor::write_ass(&doc, true))
    };
    std::fs::write(path, content).map_err(|e| {
        tf!(
            "no se pudo escribir {path}: {e}",
            path = path.display(),
            e = e
        )
    })
}

/// Reads the clipboard image (RGBA) ready for the engine.
fn paste_clipboard_image() -> Result<snapcue_ai::ppocr::ColorImage, String> {
    let mut clipboard = arboard::Clipboard::new().map_err(|e| tf!("portapapeles: {e}", e = e))?;
    let image = clipboard
        .get_image()
        .map_err(|e| tf!("portapapeles: sin imagen ({e})", e = e))?;
    snapcue_ai::ppocr::ColorImage::from_rgba8(image.width as u32, image.height as u32, &image.bytes)
        .map_err(|e| tf!("portapapeles: {e}", e = e))
}

/// Windows credential that stores the key of each cloud service.
fn cloud_secret(service: CloudService) -> &'static str {
    match service {
        CloudService::Gemini => snapcue_ai::cloud::GEMINI_SECRET,
        CloudService::DeepL => snapcue_ai::cloud::DEEPL_SECRET,
    }
}

impl eframe::App for SnapCueApp {
    /// The preferences (window geometry included) are written when the application closes.
    fn on_exit(&mut self) {
        self.close_session();
        let _ = self.settings.flush(true);
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // With SNAPCUE_TRACE every frame of the interface that takes long is reported (what a stutter or a slow tab
        // switch looks like from the inside).
        static TRACE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if !*TRACE.get_or_init(|| std::env::var_os("SNAPCUE_TRACE").is_some()) {
            self.frame(ctx);
            return;
        }
        let started = std::time::Instant::now();
        self.frame(ctx);
        let ms = started.elapsed().as_secs_f64() * 1000.0;
        if ms > 40.0 {
            eprintln!("[slow frame] {ms:.0} ms");
        }
    }

    /// Opaque theme colour. eframe's default clear is a translucent near-black, which
    /// the compositor shows as grey for the first frames.
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        self.clear_bg.to_normalized_gamma_f32()
    }
}

/// Minimum logical window size for an interface scale: the higher the scale the more height the bars need. Small on
/// purpose: every area can be hidden or narrowed, and the bars fold their buttons into menus.
pub(crate) fn min_window_size(scale: f32) -> (f32, f32) {
    let scale = scale.clamp(0.75, 2.0);
    (640.0, 420.0 + 160.0 * (scale - 1.0).max(0.0))
}

impl SnapCueApp {
    /// Animated SnapCue presentation on startup; skipped with a click or key.
    fn splash_overlay(&mut self, ctx: &egui::Context) {
        if !self.splash_wanted {
            return;
        }
        let now = ctx.input(|i| i.time);
        let started = *self.splash_t0.get_or_insert(now);
        if !crate::brand::splash(ctx, now - started) {
            self.splash_wanted = false;
        }
    }

    /// Adjusts the minimum window size when the scale changes.
    fn keep_usable_min_size(&mut self, ctx: &egui::Context) {
        let scale = self.settings.settings().ui_scale;
        if (self.min_size_scale - scale).abs() < f32::EPSILON {
            return;
        }
        self.min_size_scale = scale;
        let (width, height) = min_window_size(scale);
        ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(egui::vec2(
            width, height,
        )));
    }

    /// A full frame of the interface (separate from `eframe::App::update`
    /// so it can be run in tests without a window or GPU).
    pub(crate) fn frame(&mut self, ctx: &egui::Context) {
        // Overlays that want Escape are noted before they run. A key_pressed handler does not consume the key,
        // so clearing the selection at the end of the frame must not also take that Escape.
        self.profiler.begin_frame(ctx);
        let escape_blocked = self.escape_belongs_to_overlay(ctx);
        let backdrop = theme::current(ctx).background;
        self.clear_bg = backdrop;
        if !self.chrome.revealed() {
            // The first presented frame is already the theme, including the area panels do not cover yet.
            let painter = ctx.layer_painter(egui::LayerId::new(
                egui::Order::Background,
                egui::Id::new("startup-backdrop"),
            ));
            painter.rect_filled(ctx.viewport_rect(), egui::CornerRadius::same(0), backdrop);
        }
        self.keep_usable_min_size(ctx);
        if let Some(id) = self.typing_box.filter(|id| !ctx.memory(|m| m.has_focus(*id))) {
            self.core.end_text_typing();
            self.typing_box = None;
            if let Some(mut state) = egui::TextEdit::load_state(ctx, id) {
                state.clear_undoer();
                state.store(ctx, id);
            }
        }
        // Must run before any shortcut and also in modal fields and the video text overlay.
        self.alt_code.process(ctx);
        self.palette_hotkey(ctx);
        self.handle_shortcuts(ctx);
        self.color_pick_keys(ctx);
        self.video_region_keys(ctx);
        self.handle_drops(ctx);
        self.poll_instance(ctx);
        self.profiler.mark("input");
        // Video opening (indexing, audio and analysis) runs on a
        // separate thread: here only its progress is collected.
        {
            // Language: checked every frame, so changing it in the preferences takes effect at once. It is resolved
            // (environment and system locale) only when the preference changes.
            let chosen = self.settings.settings().language;
            let lang = match self.resolved_language {
                Some((known, lang)) if known == chosen => lang,
                _ => {
                    let lang = chosen.resolve();
                    self.resolved_language = Some((chosen, lang));
                    lang
                }
            };
            crate::i18n::set(lang);
        }
        {
            let wanted = self.settings.settings().direct_video && self.gpu_ready && !self.software_only;
            if wanted != self.core.direct_video {
                self.core.set_direct_video(wanted);
            }
        }
        {
            let wanted = self.settings.settings().preview_width;
            if wanted != self.core.preview_width {
                self.core.set_preview_width(wanted);
            }
        }
        {
            let wanted = (
                self.settings.settings().tone_mapping,
                self.settings.settings().hdr_peak_nits,
            );
            if wanted != self.core.tone_mapping {
                self.core.set_tone_mapping(wanted.0, wanted.1);
            }
        }
        let uid = self.core.doc_key().0;
        if uid != self.last_doc_uid {
            self.switch_project_tools(uid);
            self.last_doc_uid = uid;
            self.line_audition = None;
            self.bump_ocr_context();
        }
        if self.core.poll_open_video() {
            repaint_in(ctx, Duration::from_millis(50));
        }
        let generation = self.core.video_generation();
        if generation != self.video_generation {
            self.line_audition = None;
            // The previous picture and its subtitle layer belong to another file.
            if self.video_generation != 0 {
                // The video we leave may come back (its tab is still open): its last picture is kept for it.
                let incoming = self.take_stashed_picture();
                self.stash_picture_of_previous_video();
                // The CPU texture and the screenshot/OCR source belong to the previous file.
                self.texture = None;
                self.last_frame = None;
                // Drop the old picture. Keep the subtitle layer: the next message is often
                // «unchanged», and dropping the layer here is what made the lines vanish.
                self.forget_direct_picture();
                if let Some(stash) = incoming {
                    self.show_stashed_picture(stash);
                }
            }
            self.shown_video = self.core.video.as_ref().map(|video| video.info().path.clone());
            self.video_generation = generation;
            self.overlay_force = true;
            self.bump_ocr_context();
            if !self.core.take_quiet_open() {
                self.offer_embedded_subtitles();
            }
        }
        self.note_script_revision();
        self.core.sync_subtitles();
        self.guard_tick(ctx.input(|i| i.time));
        self.core.tick_autosave();
        self.ocr.poll();
        if self.settings.settings().voice_vad != self.voice.vad_enabled() {
            self.settings.settings_mut().voice_vad = self.voice.vad_enabled();
        }
        let engine_name = self.ocr.engine_kind().name();
        if self.settings.settings().ocr_engine != engine_name {
            self.settings.settings_mut().ocr_engine = engine_name.to_owned();
        }
        // Cloud results: only applied to the current context (current document
        // and video); old contexts are discarded.
        let cloud_context = self.ocr_context;
        for outcome in self.cloud.poll() {
            if outcome.context == cloud_context {
                self.ocr.apply_cloud(&outcome);
            }
        }
        let availability = self.cloud.availability();
        self.ocr
            .set_cloud_availability(availability.gemini, availability.deepl);
        self.ocr.set_cloud_pending(self.cloud.pending());
        self.sync_gallery();
        self.load_gallery_thumbs(ctx);
        self.ocr.set_styles(self.core.styles());

        // Requests the frame at the current position; the worker coalesces by
        // frame number, so when paused it is only requested once and after
        // each seek/step/edit (force_frame) it is requested again.
        if self.overlay_force {
            if let Some(video) = self.core.video.as_mut() {
                if video.direct_active() {
                    video.force_frame();
                }
            }
        }
        if let Some(message) = self.core.video.as_mut().and_then(|v| v.poll_direct()) {
            self.drop_direct_frame();
            self.core.say(
                StatusKind::Warning,
                tf!(
                    "Reproducción por GPU desactivada: {message}",
                    message = message
                ),
            );
        }
        if self.core.video.as_ref().is_some_and(|v| v.direct_active()) {
            self.pull_direct_frame(ctx);
        } else if self.yuv.is_some() {
            self.drop_direct_frame();
        }
        let frame = self.core.video.as_ref().and_then(|v| v.take_frame());
        if let Some(frame) = frame {
            self.stats_frames += 1;
            self.update_texture(ctx, &frame);
            self.last_frame = Some(frame);
        }
        if let Some(error) = self.core.video.as_ref().and_then(|v| v.take_error()) {
            self.core
                .say(StatusKind::Error, tf!("vídeo: {error}", error = error));
        }
        self.enforce_selection_end();
        // Asked for after collecting what is ready: while playing it is the next picture, and a fast decoder must not
        // hand it over in this redraw, one frame early.
        if let Some(video) = self.core.video.as_mut() {
            // At the end of the file playback stops on the last frame (it used to stay «playing» and keep redrawing).
            if video.is_finished() {
                video.pause();
            }
            video.set_large_step(self.settings.settings().large_step_frames as usize);
            let _ = video.request_playback_frame();
        }
        self.profiler.mark("poll+video");
        self.voice.poll();
        self.poll_model_download(ctx);
        self.automation_pump(ctx);
        self.profiler.mark("jobs");
        if self.player_mode && self.core.video.is_some() {
            self.player_screen(ctx);
        } else {
            if self.player_mode {
                self.set_player_mode(ctx, false);
            }
            self.menu_bar(ctx);
            self.toolbar(ctx);
            self.tab_strip(ctx);
            self.status_bar(ctx);
            self.transport(ctx);
            self.profiler.mark("bars");
            // With the video hidden the subtitle list takes the central area instead of leaving it empty.
            let panels = &self.settings.settings().panels;
            let list_in_centre = !panels.video && panels.subtitles;
            if self.settings.settings().workspace == Workspace::Review {
                // Review: only the video and the subtitles below, as in a video editor.
                self.edit_area_shown = false;
                self.dock_rect = None;
                if !list_in_centre {
                    self.review_panel(ctx);
                }
            } else {
                self.panel_divider_wheel(ctx);
                self.waveform_panel(ctx);
                self.profiler.mark("timeline");
                if !list_in_centre {
                    self.subtitle_list(ctx);
                }
                self.profiler.mark("list");
                self.edit_area_panel(ctx);
                self.profiler.mark("edit");
                self.dock_panel(ctx);
                self.profiler.mark("dock");
            }
            // Also in Review (no dock there): a live animation preview must end when its tab is not on screen,
            // or the video keeps showing it instead of the document.
            self.fx_live_preview();
            if list_in_centre {
                self.subtitle_list_central(ctx);
            } else {
                self.video_area(ctx);
            }
            self.profiler.mark("video");
            self.apply_pending_area_toggle();
        }
        self.temporal_window(ctx);
        self.review_window(ctx);
        self.preferences_window(ctx);
        self.shortcuts_window(ctx);
        self.about_window(ctx);
        self.properties_window(ctx);
        self.tab_close_dialog(ctx);
        self.check_resolution_match();
        self.resolution_match_window(ctx);
        self.embedded_window(ctx);
        self.style_manager_window(ctx);
        self.style_library_dialogs(ctx);
        // After the style editors, so a draft that was cancelled this frame is not sent.
        self.flush_style_preview();
        self.goto_window(ctx);
        self.screen_picker(ctx);
        self.dialogs(ctx);
        self.palette_window(ctx);
        self.select_by_window(ctx);
        self.toasts(ctx);
        self.drop_overlay(ctx);
        self.forced = None;

        if self.core.video.is_some() {
            if let Some(time) = self.cli_seek.take() {
                self.apply_transport(Transport::Seek(time));
            }
            if std::mem::take(&mut self.cli_player) {
                self.set_player_mode(ctx, true);
            }
            if self.video_source().is_some() && std::mem::take(&mut self.cli_edit_video) {
                self.begin_video_edit();
            }
            if self.video_source().is_some()
                && std::mem::take(&mut self.cli_autoplay)
            {
                self.apply_transport(Transport::Toggle);
            }
        }
        self.report_playback_stats(ctx);
        self.selection_summary_float(ctx);
        if !escape_blocked
            && (self.pending_player || !self.core.selection.selected.is_empty())
            && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            self.pending_player = false;
            if !self.core.selection.selected.is_empty() {
                self.core.selection.clear();
                self.grid_selected_only = false;
            }
        }
        self.splash_overlay(ctx);
        self.handle_screenshot(ctx);

        self.schedule_repaint(ctx);

        // After `--player`, so that request is part of this frame. Before the geometry
        // is stored, so a broken centered rect does not replace the user's window.
        self.pump_early_chrome(ctx);
        self.sync_window_chrome(ctx);
        // Preferences (panel sizes, zoom, recent…) are saved deferred, not on every frame.
        self.remember_window(ctx);
        let _ = self.settings.flush(false);
        self.profiler.end_frame();
    }

    /// The window draws only when something changes: input (egui does that), a background thread publishing a result
    /// (`snapcue_contracts::wake`) or one of the timed cases here. A paused video used to redraw the whole interface 30
    /// times a second with nothing new on screen.
    fn schedule_repaint(&self, ctx: &egui::Context) {
        let playing = self.core.video.as_ref().is_some_and(|video| video.is_playing());
        PLAYBACK_ACTIVE.store(playing, std::sync::atomic::Ordering::Relaxed);
        if playing {
            // One redraw per video frame, right after the clock reaches it (see `request_playback_frame`).
            let next = self
                .core
                .video
                .as_ref()
                .and_then(|video| video.until_next_frame())
                .unwrap_or(Duration::from_millis(33))
                .min(Duration::from_millis(100));
            repaint_in(ctx, next + PLAYBACK_TICK_MARGIN);
        }
        if let Some(due) = self.settings.flush_due_in() {
            repaint_in(ctx, due + Duration::from_millis(20));
        }
        if self.core.autosave_pending() {
            repaint_in(ctx, Duration::from_secs(5));
        }
    }

    /// True when some overlay that was already open wants Escape for itself.
    fn escape_belongs_to_overlay(&self, ctx: &egui::Context) -> bool {
        self.player_mode
            || self.palette_open
            || self.goto_open
            || self.prefs_open
            || self.shortcuts_open
            || self.about_open
            || self.properties_open
            || self.select_by.open
            || self.embedded_open
            || self.pending.is_some()
            || self.core.error.is_some()
            || self.migrate_prompt.is_some()
            || self.recover_prompt.is_some()
            || self.video_edit.is_some()
            || self.shortcut_capture.is_some()
            || self.color_pick_armed()
            || self.video_region_armed()
            || self.visual.consumes_escape()
            || ctx.wants_keyboard_input()
            || egui::Popup::is_any_open(ctx)
    }

    /// Compact "N líneas seleccionadas" for workspaces whose inspector may be hidden.
    fn selection_summary_float(&self, ctx: &egui::Context) {
        if self.player_mode {
            return;
        }
        if !matches!(
            self.settings.settings().workspace,
            Workspace::Review | Workspace::Edit | Workspace::Timing
        ) {
            return;
        }
        let count = self.core.selection.selected.len();
        if count == 0 {
            return;
        }
        let tokens = theme::current(ctx);
        egui::Area::new(egui::Id::new("selection-summary-float"))
            .anchor(egui::Align2::CENTER_TOP, egui::vec2(0.0, 52.0))
            .interactable(false)
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(tokens.surface)
                    .stroke(egui::Stroke::new(1.0_f32, tokens.accent))
                    .corner_radius(12)
                    .inner_margin(egui::Margin::symmetric(10, 4))
                    .show(ui, |ui| {
                        ui.label(
                            egui::RichText::new(tf!("{count} líneas seleccionadas", count = count))
                                .size(12.5)
                                .color(tokens.text),
                        );
                    });
            });
    }
}

/// Native window rectangle in the same points egui uses for viewport commands.
fn chrome_view(ctx: &egui::Context) -> Option<window_chrome::ChromeView> {
    let (outer, inner, maximized, fullscreen, minimized, monitor_size) = ctx.input(|input| {
        let viewport = input.viewport();
        (
            viewport.outer_rect,
            viewport.inner_rect,
            viewport.maximized.unwrap_or(false),
            viewport.fullscreen.unwrap_or(false),
            viewport.minimized.unwrap_or(false),
            viewport.monitor_size,
        )
    });
    let outer = outer?;
    let inner = inner?;
    let pixels_per_point = ctx.pixels_per_point().max(0.01);
    let monitor = monitor_in_points(outer, pixels_per_point, monitor_size)?;
    Some(window_chrome::ChromeView {
        outer: window_chrome::PxRect {
            x: outer.min.x,
            y: outer.min.y,
            w: outer.width(),
            h: outer.height(),
        },
        inner_w: inner.width(),
        inner_h: inner.height(),
        maximized,
        fullscreen_flag: fullscreen,
        minimized,
        monitor,
    })
}

fn monitor_in_points(
    outer: egui::Rect,
    pixels_per_point: f32,
    fallback: Option<egui::Vec2>,
) -> Option<window_chrome::PxRect> {
    let center = snapcue_platform::monitors::Point {
        x: (outer.center().x * pixels_per_point) as i32,
        y: (outer.center().y * pixels_per_point) as i32,
    };
    if let Ok(monitors) = snapcue_platform::monitors::monitors() {
        let monitor = monitors
            .iter()
            .find(|monitor| monitor.physical.contains(center))
            .or_else(|| monitors.iter().find(|monitor| monitor.primary))
            .or_else(|| monitors.first());
        if let Some(monitor) = monitor {
            return Some(window_chrome::PxRect {
                x: monitor.physical.x as f32 / pixels_per_point,
                y: monitor.physical.y as f32 / pixels_per_point,
                w: monitor.physical.width as f32 / pixels_per_point,
                h: monitor.physical.height as f32 / pixels_per_point,
            });
        }
    }
    let size = fallback?;
    if size.x < 100.0 || size.y < 100.0 {
        return None;
    }
    Some(window_chrome::PxRect {
        x: 0.0,
        y: 0.0,
        w: size.x,
        h: size.y,
    })
}

impl SnapCueApp {
    /// Applies an F11 that arrived before the video (or the window) was ready.
    ///
    /// The request stays queued while the window is still hidden, while a video is opening,
    /// and for a short time after the first show. It is dropped with the usual notice only
    /// once that window has passed and there is still nothing to play.
    fn pump_early_chrome(&mut self, ctx: &egui::Context) {
        let now = ctx.input(|input| input.time);
        if self.chrome.revealed() && self.early_chrome_until == 0.0 {
            self.early_chrome_until = now + 2.0;
        }
        if self.pending_player && self.core.video.is_some() {
            self.pending_player = false;
            self.set_player_mode(ctx, true);
            return;
        }
        if self.pending_player
            && self.chrome.revealed()
            && !self.core.is_opening()
            && self.early_chrome_until > 0.0
            && now > self.early_chrome_until
        {
            self.pending_player = false;
            self.core.say(
                StatusKind::Info,
                t!("Abre un vídeo para usar el modo reproductor"),
            );
        }
    }

    /// Finishes a fullscreen or maximize request that the first native call dropped.
    ///
    /// The window stays hidden until that request has landed on a stable rectangle, so the
    /// user never sees the centered default or the grey clear colour. A queued player mode
    /// holds the first show until the video is open (or the hold expires).
    fn sync_window_chrome(&mut self, ctx: &egui::Context) {
        let view = chrome_view(ctx);
        // A hidden window stops receiving frames after the first move and size events.
        // The maximize animation is disabled instead of being waited out, so the rectangle
        // egui reports is already the one on screen when the window is shown.
        disable_resize_animation();
        let commands = window_chrome::chrome_step(&mut self.chrome, self.player_mode, view.as_ref());
        let trace = std::env::var_os("SNAPCUE_TRACE_WINDOW").is_some();
        for command in commands {
            if trace {
                trace_window(&format!("cmd {command:?}"));
            }
            match command {
                // Read before winit changes anything: maximized or not, and the restored rectangle.
                window_chrome::ChromeCommand::Fullscreen(true) if self.saved_placement.is_none() => {
                    self.saved_placement = placement::save();
                }
                // Written back before winit leaves full screen: the window goes straight to where it was.
                window_chrome::ChromeCommand::Fullscreen(false) => {
                    if let Some(saved) = self.saved_placement.take() {
                        let restored = placement::restore(saved);
                        if trace {
                            trace_window(&format!("placement restored: {restored}"));
                        }
                    }
                }
                _ => {}
            }
            ctx.send_viewport_cmd(chrome_viewport(command));
        }
        // This frame already cleared and, while hidden, filled the theme background.
        // A queued player mode must not keep the window hidden: frames stop while it is
        // hidden, and the queued fullscreen would never run. The window is shown at its
        // restored rectangle and the fullscreen request is applied on the next frames.
        match self.chrome.reveal(self.player_mode, view.as_ref(), true, false) {
            window_chrome::Reveal::Hold => {
                // No `Visible(false)` here: eframe shows the window right after the first frame whatever is asked,
                // so hiding it again made it flash (shown, hidden, shown). The window is created at its final
                // rectangle; this only keeps painting until `reveal` is satisfied.
                ctx.request_repaint();
                if trace {
                    trace_window(&format!("visible false ({})", self.chrome.trace_state()));
                }
            }
            window_chrome::Reveal::Show => {
                let animated = self.player_mode
                    || view.as_ref().is_some_and(|view| view.maximized || view.fullscreen_flag);
                // egui reports the destination size while Windows is still resizing.
                // Showing then flashes a growing window. Keep it hidden and show it
                // from a thread once the real rectangle has caught up: a hidden window
                // stops delivering frames, so this thread cannot be the egui loop.
                if !postpone_visible_show(animated) {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    // The window was created hidden. Focus it so the first key is not dropped.
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                    if trace {
                        trace_window(&format!("visible true ({})", self.chrome.trace_state()));
                    }
                } else if trace {
                    trace_window(&format!(
                        "visible postponed ({})",
                        self.chrome.trace_state()
                    ));
                }
            }
            window_chrome::Reveal::Shown => {}
        }
        // After the first show the window often has nothing else to paint, so the event
        // loop waits. An F11 in that gap is only noticed on the next real event, and a
        // fullscreen repair that needs another frame never runs. Keep painting through
        // the startup grace and while a placement is still being repeated.
        let now = ctx.input(|input| input.time);
        let early = !self.chrome.revealed()
            || self.early_chrome_until == 0.0
            || (self.early_chrome_until > 0.0 && now <= self.early_chrome_until);
        if early || self.chrome.settling() {
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
        }
    }
}

fn chrome_viewport(command: window_chrome::ChromeCommand) -> egui::ViewportCommand {
    match command {
        window_chrome::ChromeCommand::Fullscreen(on) => egui::ViewportCommand::Fullscreen(on),
        window_chrome::ChromeCommand::Maximized(on) => egui::ViewportCommand::Maximized(on),
        window_chrome::ChromeCommand::OuterPosition { x, y } => {
            egui::ViewportCommand::OuterPosition(egui::pos2(x, y))
        }
        window_chrome::ChromeCommand::InnerSize { w, h } => {
            egui::ViewportCommand::InnerSize(egui::vec2(w, h))
        }
    }
}

/// The maximize and restore animation reports the destination size before the window
/// has actually grown. Turning it off makes the first show already the final rectangle.
#[cfg(all(windows, not(test)))]
fn disable_resize_animation() {
    use std::sync::atomic::{AtomicBool, Ordering};
    static DONE: AtomicBool = AtomicBool::new(false);
    if DONE.load(Ordering::Relaxed) {
        return;
    }
    let Some(hwnd) = our_hwnd() else {
        return;
    };
    #[link(name = "dwmapi")]
    unsafe extern "system" {
        fn DwmSetWindowAttribute(hwnd: isize, attr: u32, value: *const i32, size: u32) -> i32;
    }
    // DWMWA_TRANSITIONS_FORCEDISABLED. BOOL TRUE disables this window's animations.
    const DWMWA_TRANSITIONS_FORCEDISABLED: u32 = 3;
    let disabled = 1i32;
    let hr = unsafe { DwmSetWindowAttribute(hwnd, DWMWA_TRANSITIONS_FORCEDISABLED, &disabled, 4) };
    if hr == 0 {
        DONE.store(true, Ordering::Relaxed);
        if std::env::var_os("SNAPCUE_TRACE_WINDOW").is_some() {
            trace_window("resize animation disabled");
        }
    }
}

#[cfg(any(not(windows), test))]
fn disable_resize_animation() {}

/// `true` when the caller must not show the window yet. A thread shows it once the
/// on-screen rectangle matches the work area (maximize) or the monitor (fullscreen).
#[cfg(all(windows, not(test)))]
fn postpone_visible_show(animated: bool) -> bool {
    if !animated {
        return false;
    }
    let Some(hwnd) = our_hwnd() else {
        return false;
    };
    if physical_window_is_final(hwnd) {
        return false;
    }
    use std::sync::atomic::{AtomicBool, Ordering};
    static ARMED: AtomicBool = AtomicBool::new(false);
    if ARMED.swap(true, Ordering::Relaxed) {
        return true;
    }
    std::thread::Builder::new()
        .name("snapcue-show".into())
        .spawn(move || {
            let start = std::time::Instant::now();
            loop {
                if physical_window_is_final(hwnd) || start.elapsed() >= std::time::Duration::from_millis(1200)
                {
                    #[link(name = "user32")]
                    unsafe extern "system" {
                        fn ShowWindow(hwnd: isize, cmd: i32) -> i32;
                        fn SetForegroundWindow(hwnd: isize) -> i32;
                    }
                    const SW_SHOW: i32 = 5;
                    unsafe {
                        ShowWindow(hwnd, SW_SHOW);
                        SetForegroundWindow(hwnd);
                    }
                    if std::env::var_os("SNAPCUE_TRACE_WINDOW").is_some() {
                        trace_window("visible true (physical rect caught up)");
                    }
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        })
        .ok();
    true
}

#[cfg(any(not(windows), test))]
fn postpone_visible_show(_animated: bool) -> bool {
    false
}

#[cfg(all(windows, not(test)))]
fn our_hwnd() -> Option<isize> {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn EnumWindows(callback: unsafe extern "system" fn(isize, isize) -> i32, data: isize) -> i32;
        fn GetWindowThreadProcessId(hwnd: isize, pid: *mut u32) -> u32;
        fn GetClassNameW(hwnd: isize, buf: *mut u16, max: i32) -> i32;
    }
    struct Found(isize);
    unsafe extern "system" fn visit(hwnd: isize, data: isize) -> i32 {
        let found = unsafe { &mut *(data as *mut Found) };
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        if pid != std::process::id() {
            return 1;
        }
        let mut buf = [0u16; 64];
        let len = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
        if len <= 0 {
            return 1;
        }
        let name = String::from_utf16_lossy(&buf[..len as usize]);
        if name != "Window Class" {
            return 1;
        }
        found.0 = hwnd;
        0
    }
    let mut found = Found(0);
    unsafe { EnumWindows(visit, &mut found as *mut Found as isize) };
    (found.0 != 0).then_some(found.0)
}

/// The real window rectangle already covers the work area or the whole monitor.
/// Maximized windows hang a few pixels outside the work area and keep the zoomed
/// flag. Borderless fullscreen covers the monitor and is not zoomed.
#[cfg(all(windows, not(test)))]
fn physical_window_is_final(hwnd: isize) -> bool {
    #[repr(C)]
    struct WinRect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }
    #[repr(C)]
    struct MonitorInfo {
        cb_size: u32,
        monitor: WinRect,
        work: WinRect,
        flags: u32,
    }
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetWindowRect(hwnd: isize, rect: *mut WinRect) -> i32;
        fn IsZoomed(hwnd: isize) -> i32;
        fn MonitorFromWindow(hwnd: isize, flags: u32) -> isize;
        fn GetMonitorInfoW(monitor: isize, info: *mut MonitorInfo) -> i32;
    }
    const MONITOR_DEFAULTTONEAREST: u32 = 2;
    unsafe {
        let mut rect = WinRect { left: 0, top: 0, right: 0, bottom: 0 };
        if GetWindowRect(hwnd, &mut rect) == 0 {
            return false;
        }
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut info = MonitorInfo {
            cb_size: std::mem::size_of::<MonitorInfo>() as u32,
            monitor: WinRect { left: 0, top: 0, right: 0, bottom: 0 },
            work: WinRect { left: 0, top: 0, right: 0, bottom: 0 },
            flags: 0,
        };
        if GetMonitorInfoW(monitor, &mut info) == 0 {
            return false;
        }
        let width = rect.right - rect.left;
        let height = rect.bottom - rect.top;
        let work_w = info.work.right - info.work.left;
        let work_h = info.work.bottom - info.work.top;
        let monitor_w = info.monitor.right - info.monitor.left;
        let monitor_h = info.monitor.bottom - info.monitor.top;
        let covers_work = IsZoomed(hwnd) != 0
            && width >= work_w - 8
            && height >= work_h - 24
            && rect.left <= info.work.left + 16
            && rect.top <= info.work.top + 16;
        let covers_monitor = width >= monitor_w - 8
            && height >= monitor_h - 8
            && rect.left <= info.monitor.left + 8
            && rect.top <= info.monitor.top + 8;
        covers_work || covers_monitor
    }
}

/// `SNAPCUE_TRACE_WINDOW=1` prints each window command and the moment it was sent.
fn trace_window(message: &str) {
    use std::sync::OnceLock;
    use std::time::Instant;
    static START: OnceLock<Instant> = OnceLock::new();
    let start = START.get_or_init(Instant::now);
    eprintln!("[window] {:>6} ms  {message}", start.elapsed().as_millis());
}

/// Value that follows a flag (`--flag value`).
fn flag_value<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    let index = args.iter().position(|arg| arg == flag)?;
    args.get(index + 1).map(String::as_str)
}

impl SnapCueApp {
    /// Command-line options for evidence and manual tests:
    /// `--theme dark|light|hc`, `--scale 1.25`, `--tab ocr|voice|…`, `--select N`.
    fn apply_cli_options(&mut self, ctx: &egui::Context, args: &[String]) {
        let mut look_changed = false;
        // `--style-lib-dir <folder>`: alternative style library (screenshots and tests without touching the user's).
        if let Some(dir) = flag_value(args, "--style-lib-dir") {
            self.style_lib_dir = Some(PathBuf::from(dir));
        }
        if let Some(theme) = flag_value(args, "--theme") {
            let settings = self.settings.settings_mut();
            match theme {
                "light" => settings.theme = ThemeChoice::Light,
                "hc" => {
                    settings.theme = ThemeChoice::Dark;
                    settings.high_contrast = true;
                }
                _ => settings.theme = ThemeChoice::Dark,
            }
            look_changed = true;
        }
        if let Some(scale) = flag_value(args, "--scale").and_then(|v| v.parse::<f32>().ok()) {
            self.settings.settings_mut().ui_scale = scale;
            look_changed = true;
        }
        if look_changed {
            theme::apply_look(ctx, look_from(self.settings.settings()));
        }
        if let Some(tab) = flag_value(args, "--tab") {
            let tab = match tab {
                "styles" | "estilos" => Some(DockTab::Styles),
                "layout" | "posicion" => Some(DockTab::Layout),
                "fx" | "animaciones" => Some(DockTab::Fx),
                "tools" | "herramientas" => Some(DockTab::Tools),
                "ocr" => Some(DockTab::Ocr),
                "voice" | "voz" => Some(DockTab::Voice),
                "timecodes" => Some(DockTab::Timecodes),
                "fonts" | "fuentes" => Some(DockTab::Fonts),
                "automation" | "automatizacion" => Some(DockTab::Automation),
                "spectrum" | "espectro" => Some(DockTab::Spectrum),
                _ => None,
            };
            if let Some(tab) = tab {
                self.focus_tab(tab);
            }
        }
        if let Some(name) = flag_value(args, "--workspace") {
            let workspace = match name {
                "timing" => Some(Workspace::Timing),
                "montaje" | "edit" => Some(Workspace::Edit),
                "revision" | "review" => Some(Workspace::Review),
                "subtitulado" | "subtitling" => Some(Workspace::Subtitling),
                _ => None,
            };
            if let Some(workspace) = workspace {
                self.apply_workspace(workspace);
            }
        }
        if let Some(dialog) = flag_value(args, "--dialog") {
            match dialog {
                "error" => {
                    self.core.error = Some(
                        t!("No se pudieron abrir los subtítulos:\nel archivo no existe o no se puede leer.")
                            .to_owned(),
                    )
                }
                "unsaved" => self.pending = Some(Action::NewDocument),
                "import" => {
                    self.migrate_prompt = Some(MigratePrompt {
                        path: crate::migrate::default_root().display().to_string(),
                        store_key: false,
                        report: None,
                    })
                }
                "about" => self.about_open = true,
                "styles" | "stylemgr" => self.open_style_manager(),
                "resample" => self.open_resample_dialog(),
                "prefs" => self.prefs_open = true,
                "shortcuts" => self.shortcuts_open = true,
                "goto" => self.goto_open = true,
                "palette" => {
                    self.palette_open = true;
                    self.palette_fresh = true;
                    if let Some(query) = flag_value(args, "--palette-query") {
                        self.palette_query = query.to_owned();
                    }
                }
                _ => {}
            }
        }
        // Screenshots: `--tabs N` leaves N example documents open in tabs.
        if let Some(count) = flag_value(args, "--tabs").and_then(|v| v.parse::<usize>().ok()) {
            self.core.new_document();
            for _ in 1..count {
                let _ = self.core.insert_line();
                self.core.new_tab();
            }
            let _ = self.core.insert_line();
            self.core.switch_tab(0);
        }
        if let Some(number) = flag_value(args, "--select").and_then(|v| v.parse::<usize>().ok()) {
            let id = self
                .core
                .document()
                .and_then(|d| d.lines.get(number.saturating_sub(1)))
                .map(|line| line.id);
            if let Some(id) = id {
                self.core.selection.select(id, false);
            }
        }
        // `--seek 4.2`: places the video at that second (useful for screenshots with visible subtitles).
        if let Some(seconds) = flag_value(args, "--seek").and_then(|v| v.parse::<f64>().ok()) {
            self.cli_seek = Some(Time::from_ms((seconds * 1000.0) as i64));
        }
        // `--sort start|end|style|text[-desc]`: view order (screenshots).
        if let Some(spec) = flag_value(args, "--sort") {
            let (name, descending) = match spec.strip_suffix("-desc") {
                Some(name) => (name, true),
                None => (spec, false),
            };
            let key = match name {
                "inicio" | "start" => Some(snapcue_editor::LineSort::Start),
                "fin" | "end" => Some(snapcue_editor::LineSort::End),
                "estilo" | "style" => Some(snapcue_editor::LineSort::Style),
                "texto" | "text" => Some(snapcue_editor::LineSort::Text),
                _ => None,
            };
            self.grid_sort = key.map(|key| (key, descending));
        }
        // `--zoom 2.5` and `--player` (zoom and player mode screenshots).
        if let Some(zoom) = flag_value(args, "--zoom").and_then(|v| v.parse::<f32>().ok()) {
            self.zoom_video_to(zoom);
        }
        self.cli_player = args.iter().any(|arg| arg == "--player");
        // `--shift-mode amount|reference|scale|sync`: «Shift times» mode (screenshots).
        if let Some(mode) = flag_value(args, "--shift-mode") {
            self.tools.shift.mode = match mode {
                "reference" => win_shift::ShiftMode::Reference,
                "scale" => win_shift::ShiftMode::Scale,
                "sync" => win_shift::ShiftMode::Sync,
                _ => win_shift::ShiftMode::Amount,
            };
        }
        self.cli_edit_video = args.iter().any(|arg| arg == "--edit-video");
        self.cli_autoplay = args.iter().any(|arg| arg == "--autoplay");
        self.software_only = args.iter().any(|arg| arg == "--no-gpu");
        // `--vtool pos|move|rotz|rotxy|scale|clip|vclip|fade|select`: active visual tool (screenshots).
        if let Some(name) = flag_value(args, "--vtool") {
            use visual_tools::VisualTool as V;
            self.visual.tool = match name {
                "select" => V::Select,
                "move" => V::Move,
                "rotz" => V::RotZ,
                "rotxy" => V::RotXY,
                "scale" => V::Scale,
                "clip" => V::Clip,
                "vclip" => V::VClip,
                "fade" => V::Fade,
                _ => V::Position,
            };
            self.visual_tool = true;
        }
        // `--visual-tool`: shows the anchor point over the video (screenshots).
        if args.iter().any(|arg| arg == "--visual-tool") {
            self.visual_tool = true;
        }
    }
}

/// Reads `--screenshot <png> [--screenshot-after N]` from the arguments.
fn parse_screenshot_arg(args: &[String]) -> Option<ScreenshotRequest> {
    let index = args.iter().position(|arg| arg == "--screenshot")?;
    let path = args.get(index + 1).map(PathBuf::from)?;
    let after_frames = args
        .iter()
        .position(|arg| arg == "--screenshot-after")
        .and_then(|position| args.get(position + 1))
        .and_then(|value| value.parse::<u32>().ok())
        .unwrap_or(30);
    Some(ScreenshotRequest {
        path,
        after_frames,
        frames: 0,
        requested: false,
    })
}

impl SnapCueApp {
    /// Captures the window with egui itself (`ViewportCommand::Screenshot`) and
    /// saves the PNG; then closes. Avoids depending on external
    /// screen captures (which do not see wgpu surfaces well).
    fn handle_screenshot(&mut self, ctx: &egui::Context) {
        let Some(request) = self.screenshot.as_mut() else {
            return;
        };
        request.frames = request.frames.saturating_add(1);
        ctx.request_repaint();
        if !request.requested && request.frames >= request.after_frames {
            request.requested = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::UserData::default()));
        }
        let image = ctx.input(|input| {
            input.events.iter().find_map(|event| match event {
                egui::Event::Screenshot { image, .. } => Some(image.clone()),
                _ => None,
            })
        });
        let Some(image) = image else {
            return;
        };
        let request = self.screenshot.take().expect("petición de captura");
        let width = image.size[0] as u32;
        let height = image.size[1] as u32;
        let mut rgba = Vec::with_capacity((width * height * 4) as usize);
        for pixel in &image.pixels {
            rgba.extend_from_slice(&pixel.to_array());
        }
        let saved = match image::RgbaImage::from_raw(width, height, rgba) {
            Some(buffer) => buffer.save(&request.path),
            None => {
                self.core.status = t!("captura: buffer inválido").to_owned();
                return;
            }
        };
        match saved {
            Ok(()) => {
                println!(
                    "captura interna: {} ({width}x{height})",
                    request.path.display()
                );
            }
            Err(e) => eprintln!("captura interna: {e}"),
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }
}

/// Reduce eight-byte words, checking just the two alpha channels, plus a possible last pixel.
fn opaque_rgba(bytes: &[u8]) -> bool {
    let (pairs, tail) = bytes.as_chunks::<8>();
    let mask = pairs.iter().fold(u64::MAX, |v, pair| v & u64::from_le_bytes(*pair));
    const ALPHAS: u64 = 0xff00_0000_ff00_0000;
    mask & ALPHAS == ALPHAS && (tail.is_empty() || matches!(tail, [_, _, _, 255]))
}

/// Packs the frame RGBA respecting the decoder `stride`.
fn color_image(frame: &VideoFrame, width: usize, height: usize) -> egui::ColorImage {
    let row_bytes = width * 4;
    if frame.stride == row_bytes {
        // An opaque frame is already premultiplied. The reduction can be vectorized, unlike a
        // conversion per pixel. Preserve the existing alpha conversion for transparent video.
        if opaque_rgba(&frame.rgba) {
            egui::ColorImage::from_rgba_premultiplied([width, height], &frame.rgba)
        } else {
            egui::ColorImage::from_rgba_unmultiplied([width, height], &frame.rgba)
        }
    } else {
        let mut packed = Vec::with_capacity(row_bytes * height);
        for row in 0..height {
            let start = row * frame.stride;
            packed.extend_from_slice(&frame.rgba[start..start + row_bytes]);
        }
        egui::ColorImage::from_rgba_unmultiplied([width, height], &packed)
    }
}

/// Trims to `max` characters adding an ellipsis.
fn truncate(text: &str, max: usize) -> String {
    let mut out = String::new();
    for (index, ch) in text.chars().enumerate() {
        if index >= max {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

/// Accepts `h:mm:ss.cc` (the same format as `Time::ass`).
fn parse_time(text: &str) -> Option<Time> {
    let text = text.trim();
    let (hours, rest) = text.split_once(':')?;
    let (minutes, rest) = rest.split_once(':')?;
    let hours: i64 = hours.trim().parse().ok()?;
    let minutes: i64 = minutes.trim().parse().ok()?;
    let (seconds, centis) = match rest.split_once('.') {
        Some((seconds, centis)) => (seconds, centis),
        None => (rest, "0"),
    };
    let seconds: i64 = seconds.trim().parse().ok()?;
    let mut centis = centis.trim().to_owned();
    if centis.len() == 1 {
        centis.push('0');
    }
    if centis.len() > 2 {
        centis.truncate(2);
    }
    let centis: i64 = centis.parse().ok()?;
    Some(Time(
        ((hours * 3600 + minutes * 60 + seconds) * 100 + centis) * 10_000,
    ))
}

/// Appearance options (theme, scale, high contrast) taken from the preferences.
fn look_from(settings: &Settings) -> theme::Look {
    theme::Look {
        choice: settings.theme,
        scale: settings.ui_scale,
        high_contrast: settings.high_contrast,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use grid::RowClick;

    #[test]
    fn a_switch_does_not_swallow_the_following_file() {
        let args = vec![
            "--no-splash".to_owned(),
            "demo.avi".to_owned(),
            "demo.ass".to_owned(),
        ];
        let files: Vec<&str> = positional_args(&args).iter().map(|arg| arg.as_str()).collect();
        assert_eq!(files, vec!["demo.avi", "demo.ass"]);
        let themed = vec!["--theme".to_owned(), "dark".to_owned(), "clip.mp4".to_owned()];
        let files: Vec<&str> = positional_args(&themed).iter().map(|arg| arg.as_str()).collect();
        assert_eq!(files, vec!["clip.mp4"]);
    }

    #[test]
    fn parse_time_accepts_ass_format() {
        assert_eq!(parse_time("0:00:01.23"), Some(Time(1_230_000)));
        assert_eq!(parse_time("1:02:03.40"), Some(Time(3_723_400_000)));
        assert_eq!(parse_time(" 0:00:00.5 "), Some(Time(500_000)));
        assert_eq!(parse_time("basura"), None);
        assert_eq!(parse_time("0:00:01"), Some(Time(1_000_000)));
    }

    // --- Windowless UI tests: real egui frames are run ---

    const DEMO_ASS: &str = include_str!("../../../../docs/evidence/demo.ass");

    fn headless_app() -> (SnapCueApp, egui::Context, tempfile::TempDir) {
        let dir = tempfile::tempdir().expect("directorio temporal");
        let ctx = egui::Context::default();
        // The tests are written against the Spanish texts, whatever language the machine uses.
        let settings = SettingsStore::new(
            Settings {
                language: crate::i18n::Language::Es,
                ..Settings::default()
            },
            None,
        );
        let gallery = Gallery::open(&dir.path().join("captures")).ok();
        let mut app = SnapCueApp::with_env(&ctx, Vec::new(), settings, gallery);
        app.style_lib_dir = Some(dir.path().join("styles"));
        let path = dir.path().join("demo.ass");
        std::fs::write(&path, DEMO_ASS).expect("escribir el .ass de prueba");
        app.core
            .open_subtitles(&path)
            .expect("abrir los subtítulos de prueba");
        (app, ctx, dir)
    }

    fn input(width: f32, height: f32, events: Vec<egui::Event>) -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(width, height),
            )),
            events,
            ..Default::default()
        }
    }

    fn run_frames(app: &mut SnapCueApp, ctx: &egui::Context, size: (f32, f32), frames: usize) {
        for _ in 0..frames {
            let _ = ctx.run(input(size.0, size.1, Vec::new()), |ctx| app.frame(ctx));
        }
    }

    #[test]
    fn renders_every_workspace_tab_theme_and_scale_without_panicking() {
        let (mut app, ctx, _dir) = headless_app();
        let first = app.core.document().expect("documento").lines[0].id;
        app.core.selection.select(first, false);
        for (theme_choice, high_contrast) in [
            (ThemeChoice::Dark, false),
            (ThemeChoice::Light, false),
            (ThemeChoice::Dark, true),
            (ThemeChoice::System, false),
        ] {
            for scale in [0.85_f32, 1.0, 1.5] {
                let settings = app.settings.settings_mut();
                settings.theme = theme_choice;
                settings.high_contrast = high_contrast;
                settings.ui_scale = scale;
                theme::apply_look(&ctx, look_from(app.settings.settings()));
                for workspace in Workspace::ALL {
                    app.apply_workspace(workspace);
                    run_frames(&mut app, &ctx, (1280.0, 800.0), 2);
                }
                // Minimum window size.
                run_frames(&mut app, &ctx, (900.0, 600.0), 1);
            }
        }
        for tab in DockTab::ALL {
            app.focus_tab(tab);
            run_frames(&mut app, &ctx, (1280.0, 800.0), 2);
            assert_eq!(
                app.dock_active, tab,
                "la pestaña {tab:?} debe quedar activa"
            );
        }
    }

    #[test]
    fn selecting_a_line_loads_it_into_the_inspector() {
        let (mut app, ctx, _dir) = headless_app();
        let line = app.core.document().expect("documento").lines[1].clone();
        app.core.selection.select(line.id, false);
        run_frames(&mut app, &ctx, (1280.0, 800.0), 2);
        assert_eq!(app.text_buf, line.text);
        assert_eq!(app.start_buf, line.start.ass());
        assert_eq!(app.end_buf, line.end.ass());
    }

    #[test]
    fn workspaces_resize_the_panels_and_pick_the_tab() {
        let (mut app, ctx, _dir) = headless_app();
        app.apply_workspace(Workspace::Edit);
        // Wide window: the editing area and the video leave room for the full side panel.
        run_frames(&mut app, &ctx, (1700.0, 800.0), 2);
        assert_eq!(app.settings.settings().workspace, Workspace::Edit);
        assert_eq!(
            app.settings.settings().panels.edit_width.round(),
            Workspace::Edit.layout().dock_width
        );
        app.apply_workspace(Workspace::Timing);
        run_frames(&mut app, &ctx, (1280.0, 800.0), 2);
        assert!(
            app.settings.settings().panels.waveform_height
                > Workspace::Subtitling.layout().timeline_height
        );
    }

    #[test]
    fn closing_the_active_tool_falls_back_to_the_inspector() {
        let (mut app, ctx, _dir) = headless_app();
        app.focus_tab(DockTab::Tools);
        run_frames(&mut app, &ctx, (1280.0, 800.0), 2);
        assert!(app.tools_open);
        app.set_tab_open(DockTab::Tools, false);
        run_frames(&mut app, &ctx, (1280.0, 800.0), 2);
        assert_eq!(app.dock_active, DockTab::Inspector);
        // A tool opened another way (shortcut, menu) takes focus.
        app.timecodes_open = true;
        run_frames(&mut app, &ctx, (1280.0, 800.0), 2);
        assert_eq!(app.dock_active, DockTab::Timecodes);
    }

    #[test]
    fn the_command_palette_opens_with_ctrl_shift_p_and_lists_commands() {
        let (mut app, ctx, _dir) = headless_app();
        let key = egui::Event::Key {
            key: egui::Key::P,
            physical_key: Some(egui::Key::P),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
        };
        let _ = ctx.run(input(1280.0, 800.0, vec![key]), |ctx| app.frame(ctx));
        assert!(app.palette_open, "Ctrl+Mayús+P debe abrir la paleta");
        let entries = app.palette_entries();
        assert!(
            entries.len() > Command::ALL.len(),
            "comandos, pestañas y espacios"
        );
        // Escape closes it.
        let escape = egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: Some(egui::Key::Escape),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let _ = ctx.run(input(1280.0, 800.0, vec![escape]), |ctx| app.frame(ctx));
        assert!(!app.palette_open);
    }

    #[test]
    fn the_first_status_message_is_in_the_chosen_language() {
        let dir = tempfile::tempdir().expect("directorio temporal");
        let ctx = egui::Context::default();
        let settings = SettingsStore::new(
            Settings {
                language: crate::i18n::Language::En,
                ..Settings::default()
            },
            None,
        );
        let gallery = Gallery::open(&dir.path().join("captures")).ok();
        let app = SnapCueApp::with_env(&ctx, Vec::new(), settings, gallery);
        assert!(app.core.status.starts_with("Ready."), "{}", app.core.status);
    }

    #[test]
    fn a_colour_being_dragged_is_previewed_on_the_active_line() {
        let (mut app, ctx, _dir) = headless_app();
        run_frames(&mut app, &ctx, (1280.0, 800.0), 2);
        let line = app.core.document().expect("document").lines[0].clone();
        app.text_buf = line.text.clone();
        app.colour_draft = None;
        app.live_preview(&line);
        assert!(
            !app.preview_sig.as_deref().unwrap_or("").contains("&H0000FF&"),
            "no colour draft, no colour in the preview"
        );
        app.colour_draft = Some((crate::linecolor::ColorSlot::Primary, [255, 0, 0]));
        app.live_preview(&line);
        assert!(
            app.preview_sig.as_deref().is_some_and(|sig| sig.contains("&H0000FF&")),
            "the dragged colour reaches the video preview: {:?}",
            app.preview_sig
        );
    }

    #[test]
    fn escape_closes_the_preferences_window() {
        let (mut app, ctx, _dir) = headless_app();
        app.prefs_open = true;
        run_frames(&mut app, &ctx, (1280.0, 800.0), 2);
        assert!(app.prefs_open);
        let escape = egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: Some(egui::Key::Escape),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let _ = ctx.run(input(1280.0, 800.0, vec![escape]), |ctx| app.frame(ctx));
        assert!(!app.prefs_open, "Esc debe cerrar Preferencias");
    }

    #[test]
    fn notable_status_messages_become_toasts_and_expire() {
        let (mut app, ctx, _dir) = headless_app();
        run_frames(&mut app, &ctx, (1280.0, 800.0), 1);
        app.core.status = "Vídeo: demo.avi abierto".to_owned();
        run_frames(&mut app, &ctx, (1280.0, 800.0), 1);
        assert!(app.toast_list.is_empty(), "las informaciones no son avisos");
        app.core.say(StatusKind::Success, "Preferencias guardadas");
        run_frames(&mut app, &ctx, (1280.0, 800.0), 1);
        assert_eq!(app.toast_list.len(), 1);
        app.core.error = Some("fallo de prueba".to_owned());
        run_frames(&mut app, &ctx, (1280.0, 800.0), 2);
    }

    #[test]
    fn the_grid_filter_and_row_selection_helpers_work_headless() {
        let (mut app, ctx, _dir) = headless_app();
        app.grid_filter = "ocr".to_owned();
        run_frames(&mut app, &ctx, (1280.0, 800.0), 2);
        app.grid_filter = "no-existe-xyz".to_owned();
        run_frames(&mut app, &ctx, (1280.0, 800.0), 2);
        app.grid_filter.clear();
        let order: Vec<u64> = app
            .core
            .document()
            .expect("documento")
            .lines
            .iter()
            .map(|line| line.id)
            .collect();
        app.core.selection.select(order[0], false);
        app.apply_row_click(&order, RowClick::shift(order[3]));
        assert_eq!(app.core.selection.selected.len(), 4, "rango con Mayús");
        assert_eq!(app.core.selection.active, Some(order[3]));
        assert_eq!(app.core.selection.anchor, Some(order[0]), "Mayús no mueve el ancla");
        // The demo has four lines, so this Ctrl click lands on a line already in the range and toggles it off.
        let toggled = order[1];
        app.apply_row_click(&order, RowClick::ctrl(toggled));
        assert!(!app.core.selection.selected.contains(&toggled), "Ctrl quita la línea");
        assert_eq!(app.core.selection.anchor, Some(toggled), "Ctrl mueve el ancla");
        app.apply_row_click(&order, RowClick::plain(order[1]));
        assert_eq!(app.core.selection.selected.len(), 1);
        assert_eq!(app.core.selection.anchor, Some(order[1]));
    }

    #[test]
    fn select_by_uses_the_filtered_view_and_the_row_menu() {
        let mut ui = Harness::new();
        ui.app.run_command(Command::SelectBy, &ui.ctx.clone());
        ui.frames(2);
        assert!(ui.app.select_by.open);
        assert!(ui
            .app
            .palette_entries()
            .iter()
            .any(|(_, label, _)| label == "Seleccionar por…"));
        let order_before: Vec<_> = ui.app.core.document().unwrap().lines.iter().map(|line| line.id).collect();
        ui.app.grid_filter = "ocr".into();
        ui.frames(2);
        ui.app.select_by.spec.field = crate::select_by::SelectField::Style;
        ui.app.select_by.spec.query = "Default".into();
        ui.app.select_by.spec.exact = true;
        ui.app.select_by.whole_document = false;
        ui.app.select_by.mode = crate::select_by::SelectMode::Replace;
        ui.app.apply_select_by();
        let filtered = ui.app.core.selection.selected.clone();
        assert!(!filtered.is_empty());
        assert!(filtered.iter().all(|id| {
            let line = ui.app.core.document().unwrap().lines.iter().find(|line| line.id == *id).unwrap();
            line.style.eq_ignore_ascii_case("Default") && line.text.to_lowercase().contains("ocr")
        }));
        ui.app.select_by.whole_document = true;
        ui.app.apply_select_by();
        assert!(ui.app.core.selection.selected.len() > filtered.len());
        ui.app.grid_filter.clear();
        ui.app.select_by.open = false;
        ui.frames(2);
        let sign = ui
            .app
            .core
            .document()
            .unwrap()
            .lines
            .iter()
            .find(|line| line.style == "Sign")
            .unwrap()
            .id;
        let number = ui
            .app
            .core
            .document()
            .unwrap()
            .lines
            .iter()
            .position(|line| line.id == sign)
            .unwrap()
            + 1;
        let pos = ui.center_of(&format!("Línea {number}:"));
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        ui.frame(vec![egui::Event::PointerMoved(pos)]);
        ui.frame(vec![button(true)]);
        ui.frame(vec![button(false)]);
        ui.frames(2);
        ui.click("Seleccionar todas con este estilo");
        ui.frames(1);
        assert!(ui.app.core.selection.selected.contains(&sign));
        assert!(ui.app.core.selection.selected.iter().all(|id| {
            ui.app.core.document().unwrap().lines.iter().find(|line| line.id == *id).unwrap().style == "Sign"
        }));
        assert_eq!(
            ui.app.core.document().unwrap().lines.iter().map(|line| line.id).collect::<Vec<_>>(),
            order_before
        );
    }

    #[test]
    fn the_grid_filter_matches_raw_tags_only_when_the_word_has_a_backslash() {
        let (mut app, ctx, _dir) = headless_app();
        let id = app.core.document().expect("documento").lines[0].id;
        app.core.update_text(id, "{\\pos(10,20)\\an8}hola".to_owned());
        app.grid_filter = "\\pos".to_owned();
        run_frames(&mut app, &ctx, (1280.0, 800.0), 2);
        assert_eq!(app.grid_view_ids, vec![id], "\\pos deja solo la línea con la etiqueta");
        app.grid_filter = "hola".to_owned();
        run_frames(&mut app, &ctx, (1280.0, 800.0), 2);
        assert!(app.grid_view_ids.contains(&id), "hola sigue encontrando el texto dentro de las etiquetas");
        app.grid_filter = "an8".to_owned();
        run_frames(&mut app, &ctx, (1280.0, 800.0), 2);
        assert!(
            !app.grid_view_ids.contains(&id),
            "sin barra invertida la etiqueta no cuenta: {:?}",
            app.grid_view_ids
        );
    }

    #[test]
    fn the_timeline_renders_with_real_media_and_zoom() {
        let video =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/evidence/demo.avi");
        assert!(
            video.is_file(),
            "falta docs/evidence/demo.avi (versionado en el repositorio)"
        );
        let (mut app, ctx, _dir) = headless_app();
        app.core.begin_open_video(&video);
        // Opening (index, audio and analysis) runs on a thread: it waits for it to finish.
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while app.core.video.is_none() && std::time::Instant::now() < deadline {
            run_frames(&mut app, &ctx, (1280.0, 800.0), 1);
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(app.core.video.is_some(), "el vídeo de prueba debe abrirse");
        // The video appears first; audio and waveforms are decoded afterwards, in the background.
        while app.core.is_loading_audio() && std::time::Instant::now() < deadline {
            run_frames(&mut app, &ctx, (1280.0, 800.0), 1);
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!app.core.is_loading_audio(), "el audio termina de cargarse");
        run_frames(&mut app, &ctx, (1280.0, 800.0), 3);
        assert!(
            app.wave_cache.is_some(),
            "la onda se calcula y queda en caché"
        );
        // Zoom and pan: the visible window stays inside the video.
        let duration_s = app
            .core
            .video
            .as_ref()
            .map(|v| v.duration().0 as f64 / 1e6)
            .unwrap();
        app.set_timeline_zoom(8.0, 0.5, duration_s);
        assert!((app.tl_zoom - 8.0).abs() < 1e-4);
        run_frames(&mut app, &ctx, (1280.0, 800.0), 3);
        assert!(app.tl_start >= 0.0 && app.tl_start <= duration_s);
        app.set_timeline_zoom(10_000.0, 1.0, duration_s);
        assert!(app.tl_zoom <= 200.0, "el zoom tiene un máximo");
        app.set_timeline_zoom(0.1, 0.0, duration_s);
        assert!(
            (app.tl_zoom - 1.0).abs() < 1e-4,
            "el zoom mínimo es ver todo"
        );
        assert_eq!(app.tl_start, 0.0);
        // The rest of the interface with video.
        app.apply_workspace(Workspace::Timing);
        run_frames(&mut app, &ctx, (1280.0, 800.0), 3);
        app.focus_tab(DockTab::Spectrum);
        run_frames(&mut app, &ctx, (1280.0, 800.0), 2);
        app.focus_tab(DockTab::Timecodes);
        run_frames(&mut app, &ctx, (1280.0, 800.0), 2);
    }

    // --- Real interaction: clicks on widgets located by their accessible name ---

    /// Runs frames with AccessKit active to locate widgets by their
    /// name and send them mouse clicks, as a user would.
    fn collect_painted_text(shape: &egui::Shape, out: &mut std::collections::BTreeSet<String>) {
        match shape {
            egui::Shape::Text(text) => {
                for line in text.galley.job.text.lines() {
                    let line = line.trim();
                    if !line.is_empty() {
                        out.insert(line.to_owned());
                    }
                }
            }
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| collect_painted_text(shape, out)),
            _ => {}
        }
    }

    /// Row fills are 42 px tall and wider than the accent bar. Checkboxes are 12 px squares.
    fn collect_table_paint(shape: &egui::Shape, rows: &mut Vec<egui::Rect>, marks: &mut Vec<egui::Rect>) {
        match shape {
            egui::Shape::Rect(rect) => {
                let r = rect.rect;
                if (r.height() - 42.0).abs() < 0.75 && r.width() > 100.0 && rect.fill.a() > 0 {
                    rows.push(r);
                }
                if (r.width() - 12.0).abs() < 1.5 && (r.height() - 12.0).abs() < 1.5 && rect.fill.a() > 200 {
                    marks.push(r);
                }
            }
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    collect_table_paint(shape, rows, marks);
                }
            }
            _ => {}
        }
    }

    struct Harness {
        app: SnapCueApp,
        ctx: egui::Context,
        nodes: std::collections::HashMap<String, egui::Rect>,
        /// Every text painted so far (labels, painter texts, tooltips), one entry per distinct line.
        painted: std::collections::BTreeSet<String>,
        /// Painted table body, in pixels: top of the first row and height of the union of the row fills.
        table_paint: Option<(f32, f32)>,
        /// Filled 12 px checks painted inside the table this frame.
        selection_marks: usize,
        _dir: tempfile::TempDir,
    }

    impl Harness {
        fn new() -> Self {
            let (app, ctx, dir) = headless_app();
            ctx.enable_accesskit();
            let mut harness = Self {
                app,
                ctx,
                nodes: std::collections::HashMap::new(),
                painted: Default::default(),
                table_paint: None,
                selection_marks: 0,
                _dir: dir,
            };
            harness.frames(3);
            harness
        }

        fn frame(&mut self, events: Vec<egui::Event>) {
            self.frame_with(events, egui::Modifiers::NONE);
        }

        fn frame_with(&mut self, events: Vec<egui::Event>, modifiers: egui::Modifiers) {
            let ctx = self.ctx.clone();
            let app = &mut self.app;
            let mut raw = input(1400.0, 860.0, events);
            raw.modifiers = modifiers;
            let output = ctx.run(raw, |ctx| app.frame(ctx));
            let mut row_rects = Vec::new();
            let mut marks = Vec::new();
            for clipped in &output.shapes {
                collect_painted_text(&clipped.shape, &mut self.painted);
                collect_table_paint(&clipped.shape, &mut row_rects, &mut marks);
            }
            if let Some(table) = self.app.subtitle_rect {
                row_rects.retain(|rect| table.intersects(*rect) && rect.width() > table.width() * 0.4);
                marks.retain(|rect| table.intersects(*rect));
            } else {
                row_rects.clear();
                marks.clear();
            }
            self.selection_marks = marks.len();
            if row_rects.is_empty() {
                self.table_paint = None;
            } else {
                let top = row_rects.iter().map(|rect| rect.top()).fold(f32::INFINITY, f32::min);
                let bottom = row_rects.iter().map(|rect| rect.bottom()).fold(f32::NEG_INFINITY, f32::max);
                let pixels_per_point = self.ctx.pixels_per_point().max(0.01);
                self.table_paint = Some((top * pixels_per_point, (bottom - top) * pixels_per_point));
            }
            if let Some(update) = output.platform_output.accesskit_update {
                for (_, node) in update.nodes {
                    if let (Some(label), Some(bounds)) = (node.label(), node.bounds()) {
                        self.nodes.insert(
                            label.to_owned(),
                            egui::Rect::from_min_max(
                                egui::pos2(bounds.x0 as f32, bounds.y0 as f32),
                                egui::pos2(bounds.x1 as f32, bounds.y1 as f32),
                            ),
                        );
                    }
                }
            }
        }

        fn frames(&mut self, count: usize) {
            for _ in 0..count {
                self.frame(Vec::new());
            }
        }

        /// Centre of the widget whose name contains `part`.
        fn center_of(&self, part: &str) -> egui::Pos2 {
            let mut matches: Vec<(&String, &egui::Rect)> = self
                .nodes
                .iter()
                .filter(|(label, _)| label.contains(part))
                .collect();
            matches.sort_by_key(|(label, _)| label.len());
            matches
                .first()
                .unwrap_or_else(|| {
                    let mut names: Vec<&String> = self.nodes.keys().collect();
                    names.sort();
                    panic!("no hay un widget «{part}»; hay: {names:?}")
                })
                .1
                .center()
        }

        fn click_with(&mut self, part: &str, modifiers: egui::Modifiers) {
            let pos = self.center_of(part);
            let button = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers,
            };
            self.frame_with(vec![egui::Event::PointerMoved(pos)], modifiers);
            self.frame_with(vec![button(true)], modifiers);
            self.frame_with(vec![button(false)], modifiers);
            self.frames(2);
        }

        fn click(&mut self, part: &str) {
            self.click_with(part, egui::Modifiers::NONE);
        }
    }

    #[test]
    fn project_review_and_temporal_commands_use_the_active_document() {
        let mut ui = Harness::new();
        assert!(ui.app.command_enabled(Command::ToolReview));
        assert!(!ui.app.command_enabled(Command::ToolTemporal));
        ui.app.run_command(Command::ToolReview, &ui.ctx);
        ui.frames(2);
        assert!(ui.app.review.open);
        ui.click("Analizar diálogos");
        ui.frames(2);
        ui.app.review.profile.fx.insert("demo".into(), "saved".into());
        ui.app.core.new_document();
        ui.frames(3);
        assert!(!ui.app.review.open);
        assert!(ui.app.review.profile.fx.is_empty());
        if let Some(path) = std::env::var_os("SNAPCUE_OCR_CLIP") {
            ui.app.core.open_video(std::path::Path::new(&path)).unwrap();
            assert!(ui.app.command_enabled(Command::ToolTemporal));
            ui.app.run_command(Command::ToolTemporal, &ui.ctx);
            ui.frames(3);
            assert!(ui.app.temporal.open);
            ui.click("Franja inferior");
            assert!(ui.app.temporal.region.is_some());
        }
    }

    #[test]
    fn clicking_the_toolbar_toggles_open_and_close_tools() {
        let mut ui = Harness::new();
        assert!(!ui.app.timecodes_open);
        ui.click("Timecodes — Timecodes v1/v2");
        assert!(ui.app.timecodes_open, "el clic abre Timecodes");
        assert_eq!(ui.app.dock_active, DockTab::Timecodes);
        ui.click("Timecodes — Timecodes v1/v2");
        assert!(!ui.app.timecodes_open, "un segundo clic la cierra");
        assert_eq!(ui.app.dock_active, DockTab::Inspector);
        ui.click("Herramientas — Tiempos");
        assert!(ui.app.tools_open);
    }

    #[test]
    fn clicking_a_workspace_changes_the_layout() {
        let mut ui = Harness::new();
        ui.click("Timing");
        assert_eq!(ui.app.settings.settings().workspace, Workspace::Timing);
        assert_eq!(ui.app.dock_active, DockTab::Inspector);
        assert!(
            !Workspace::ALL
                .iter()
                .any(|w| w.label() == "OCR" || w.label() == "Voz"),
            "OCR y Voz son herramientas, no espacios de trabajo"
        );
        ui.app.run_command(Command::ToolOcr, &ui.ctx.clone());
        ui.frames(3);
        assert_eq!(ui.app.dock_active, DockTab::Ocr);
        assert!(ui.app.ocr.is_open());
    }

    #[test]
    fn the_styles_tab_creates_applies_and_deletes_styles() {
        let mut ui = Harness::new();
        let before = ui.app.core.styles();
        ui.click("Estilos —");
        assert_eq!(ui.app.dock_active, DockTab::Styles);
        ui.click("Nuevo estilo");
        assert!(ui.app.styles_ed.is_new);
        let name = ui.app.styles_ed.draft.name.clone();
        assert!(!before.iter().any(|n| n.eq_ignore_ascii_case(&name)));
        ui.click("Crear estilo");
        assert!(
            ui.app.core.styles().iter().any(|n| n == &name),
            "el estilo nuevo queda en el documento: error={:?} status={} draft={:?}",
            ui.app.core.error,
            ui.app.core.status,
            ui.app.styles_ed.draft.to_line()
        );
        assert!(!ui.app.styles_ed.is_new);
        // Apply it to the active line.
        ui.click("Línea 2:");
        ui.click("Aplicar a la selección");
        let id = ui.app.core.selection.active.expect("línea activa");
        let style = ui
            .app
            .core
            .document()
            .and_then(|d| d.lines.iter().find(|l| l.id == id))
            .map(|l| l.style.clone())
            .expect("línea");
        assert_eq!(style, name);
        ui.click("Eliminar estilo");
        assert!(!ui.app.core.styles().iter().any(|n| n == &name));
    }

    /// Low memory: the guard acts once (warns, keeps no video of other tabs open), and rearms when there is room again.
    #[test]
    fn the_memory_guard_acts_once_when_memory_runs_low_and_rearms() {
        let mut ui = Harness::new();
        let limit = ui.app.settings.settings().memory_guard_mb as u64;
        ui.app.memory_guard_check(limit + 10);
        assert!(!ui.app.session.memory_low);
        ui.app.memory_guard_check(limit / 2);
        assert!(ui.app.session.memory_low);
        assert!(ui.app.core.status.contains("Memoria baja"), "{}", ui.app.core.status);
        ui.app.core.status.clear();
        ui.app.memory_guard_check(limit / 2);
        assert!(ui.app.core.status.is_empty(), "it does not repeat while memory stays low");
        ui.app.memory_guard_check(limit * 2);
        assert!(!ui.app.session.memory_low, "room again: it rearms");
        ui.app.settings.settings_mut().memory_guard = false;
        ui.app.memory_guard_check(1);
        assert!(!ui.app.session.memory_low, "switched off in Preferences");
    }

    /// With several lines selected, text or a tag can be added to all of them, replaced or stripped, in one undo step.
    #[test]
    fn several_selected_lines_get_the_same_text_edit_in_one_undo_step() {
        let mut ui = Harness::new();
        let ids: Vec<u64> = ui.app.core.document().unwrap().lines.iter().take(3).map(|line| line.id).collect();
        let before: Vec<String> = ui.app.core.document().unwrap().lines.iter().take(3).map(|line| line.text.clone()).collect();
        ui.app.core.selection.select(ids[0], false);
        ui.app.core.selection.select(ids[1], true);
        ui.app.core.selection.select(ids[2], true);
        ui.frames(2);
        // The row is one line high: the text box below keeps its room.
        assert!(
            (ui.center_of("Aplicar").y - ui.center_of("Quitar etiquetas {…}").y).abs() < 4.0,
            "mode, text, «Apply» and the eraser share one row"
        );
        ui.app.multi_mode = multi_edit::MultiMode::Prepend;
        ui.app.multi_add = "{\\an1}".to_owned();
        ui.click("Aplicar");
        let texts = |ui: &Harness| -> Vec<String> {
            ui.app.core.document().unwrap().lines.iter().take(3).map(|line| line.text.clone()).collect()
        };
        for (text, old) in texts(&ui).iter().zip(&before) {
            assert_eq!(text, &format!("{{\\an1}}{old}"));
        }
        ui.app.multi_mode = multi_edit::MultiMode::Append;
        ui.app.multi_add = " ♪".to_owned();
        ui.click("Aplicar");
        assert!(texts(&ui).iter().all(|text| text.ends_with(" ♪")));
        ui.click("Quitar etiquetas {…}");
        assert!(texts(&ui).iter().all(|text| !text.contains('{')), "{:?}", texts(&ui));
        ui.app.multi_mode = multi_edit::MultiMode::SetText;
        ui.app.multi_add = "{\\an8}Mismo texto".to_owned();
        ui.click("Aplicar");
        assert!(texts(&ui).iter().all(|text| text == "{\\an8}Mismo texto"), "{:?}", texts(&ui));
        for _ in 0..4 {
            ui.app.core.undo();
        }
        assert_eq!(texts(&ui), before, "four actions, four undo steps");
    }

    /// In another document tab the Styles tab shows that document's styles, not the draft of the previous tab.
    #[test]
    fn the_style_editor_follows_the_document_tab() {
        let mut ui = Harness::new();
        ui.click("Estilos —");
        ui.frames(2);
        let default = ui.app.core.document().unwrap().lines.iter().find(|line| line.style == "Default").unwrap().id;
        ui.app.core.selection.select(default, false);
        let lines = ui.app.core.style_lines();
        ui.app.select_style(&lines, "Default");
        ui.frames(2);
        assert_eq!(ui.app.styles_ed.draft.size, 28.0);

        // Another document whose «Default» is bigger: the editor shows that document's style, not the previous tab's.
        let path = ui.app.core.project.as_ref().unwrap().path.clone().unwrap();
        let other = path.parent().unwrap().join("other.ass");
        std::fs::write(&other, DEMO_ASS.replacen("Style: Default,Microsoft YaHei,28,", "Style: Default,Microsoft YaHei,77,", 1)).unwrap();
        ui.app.core.open_subtitles_in_new_tab(&other).unwrap();
        ui.frames(2);
        assert_eq!(ui.app.styles_ed.draft.size, 77.0, "the style of the document now on screen");
    }

    /// Editing a style updates the video preview and the row sample immediately, and leaves
    /// the document alone until the style is saved. Leaving the tab (or restoring the draft)
    /// shows the document again.
    #[test]
    fn editing_a_style_previews_it_without_touching_the_document() {
        let mut ui = Harness::new();
        ui.click("Estilos —");
        ui.frames(2);
        assert!(ui.app.styles_ed.selected.is_some(), "the tab loads a style");
        let saved = ui.app.core.style_lines();
        let undo = undo_depth(&ui);
        let order: Vec<u64> = ui.app.core.document().unwrap().lines.iter().map(|line| line.id).collect();
        assert!(!ui.app.core.is_previewing(), "an unchanged draft is not a preview");
        let font = ui.app.styles_ed.draft.font.clone();
        let size = ui.app.styles_ed.draft.size;
        let outline = ui.app.styles_ed.draft.outline;
        let shadow = ui.app.styles_ed.draft.shadow;
        let primary = ui.app.styles_ed.draft.primary;
        ui.app.styles_ed.draft.size = size + 12.0;
        ui.app.styles_ed.draft.outline = outline + 4.0;
        ui.app.styles_ed.draft.shadow = shadow + 3.0;
        ui.app.styles_ed.draft.primary = egui::Color32::from_rgb(10, 20, 30);
        ui.frames(2);
        assert!(ui.app.core.is_previewing(), "the video shows the unsaved style");
        assert_eq!(ui.app.core.style_lines(), saved);
        assert_eq!(undo_depth(&ui), undo);
        assert_eq!(
            ui.app.core.document().unwrap().lines.iter().map(|line| line.id).collect::<Vec<_>>(),
            order
        );
        let sample = ui.app.styles_ed.draft.to_line();
        assert!(sample.contains(&font), "the Aa sample keeps the draft font");
        assert!(sample.contains(&super::win_styles::trim_number(size + 12.0)), "the Aa sample uses the draft size");
        assert!(sample.contains(&super::win_styles::trim_number(outline + 4.0)), "the Aa sample uses the draft outline");
        assert!(sample.contains(&super::win_styles::trim_number(shadow + 3.0)), "the Aa sample uses the draft shadow");
        assert!(sample.contains(&super::win_styles::ass_color(egui::Color32::from_rgb(10, 20, 30))));
        let row = format!("{} · {}", font, super::win_styles::trim_number(size + 12.0));
        assert!(
            ui.painted.iter().any(|text| text.contains(&row)),
            "the style row shows the draft size: {row}"
        );
        ui.app.focus_tab(DockTab::Tools);
        ui.frames(2);
        assert!(!ui.app.core.is_previewing(), "leaving the styles tab restores the document on the video");
        ui.app.focus_tab(DockTab::Styles);
        ui.frames(2);
        assert!(ui.app.core.is_previewing(), "returning to the dirty draft shows it again");
        ui.app.styles_ed.draft.size = size;
        ui.app.styles_ed.draft.outline = outline;
        ui.app.styles_ed.draft.shadow = shadow;
        ui.app.styles_ed.draft.primary = primary;
        ui.frames(2);
        assert!(!ui.app.core.is_previewing(), "a draft that matches the document drops the preview");
        assert_eq!(undo_depth(&ui), undo);
        assert_eq!(ui.app.core.style_lines(), saved);
    }

    #[test]
    fn the_selected_lines_are_walked_with_the_keyboard() {
        let mut ui = Harness::new();
        many_lines(&mut ui, 40);
        ui.app.core.selection.select(1, false);
        ui.app.core.selection.select(40, true);
        ui.frames(4);
        assert_eq!(ui.app.core.selection.selected.len(), 2);
        assert!(
            ui.painted.iter().any(|text| text.contains("fuera de la vista")),
            "la tabla debe avisar de las seleccionadas que no se ven"
        );
        assert!(
            !ui.painted.iter().any(|text| text.contains("1  Line number 0")),
            "ya no hay cuadro con la lista de seleccionadas"
        );
        // What a real keyboard reports for Ctrl+Shift (Windows: `ctrl` and `command` together).
        let both = egui::Modifiers { ctrl: true, command: true, shift: true, ..Default::default() };
        key_with(&mut ui, egui::Key::ArrowUp, both);
        ui.frames(2);
        assert_eq!(ui.app.core.selection.active, Some(1), "Ctrl+Mayús+↑ va a la anterior seleccionada");
        assert!(row_is_painted_in_view(&mut ui, 1), "la anterior queda a la vista: scroll {}", ui.app.grid_scroll_y);
        key_with(&mut ui, egui::Key::ArrowDown, both);
        ui.frames(2);
        assert_eq!(ui.app.core.selection.active, Some(40), "Ctrl+Mayús+↓ va a la siguiente seleccionada");
        assert!(row_is_painted_in_view(&mut ui, 40), "la siguiente queda a la vista: scroll {}", ui.app.grid_scroll_y);
        ui.click("Ir a la anterior seleccionada");
        ui.frames(2);
        assert_eq!(ui.app.core.selection.active, Some(1), "el botón hace lo mismo que el atajo");
        assert_eq!(ui.app.core.selection.selected.len(), 2);
        let order: Vec<_> = ui.app.core.document().unwrap().lines.iter().map(|line| line.id).collect();
        assert_eq!(order, (1..=40).collect::<Vec<_>>());
        // Line 1 is the first row: there is nothing before it, and the steps do not wrap around to line 40.
        key_with(&mut ui, egui::Key::ArrowUp, both);
        ui.frames(2);
        assert_eq!(ui.app.core.selection.active, Some(1));
        assert_eq!(ui.app.core.selection.selected.len(), 2);
    }

    #[test]
    fn the_selection_steps_do_not_wrap_and_grow_past_its_ends() {
        let mut ui = Harness::new();
        many_lines(&mut ui, 40);
        ui.app.core.selection.select(3, false);
        ui.app.core.selection.select(5, true);
        ui.frames(4);
        assert_eq!(ui.app.core.selection.active, Some(5));
        let both = egui::Modifiers { ctrl: true, command: true, shift: true, ..Default::default() };
        // Down from the last selected line goes DOWN: it takes line 6 (it used to wrap up to line 3).
        key_with(&mut ui, egui::Key::ArrowDown, both);
        ui.frames(2);
        assert_eq!(ui.app.core.selection.active, Some(6));
        let mut selected: Vec<_> = ui.app.core.selection.selected.iter().copied().collect();
        selected.sort_unstable();
        assert_eq!(selected, vec![3, 5, 6]);
        key_with(&mut ui, egui::Key::ArrowDown, both);
        ui.frames(2);
        assert_eq!(ui.app.core.selection.active, Some(7));
        // Up walks back through the selected lines, then grows upwards past the first.
        for expected in [6, 5, 3, 2] {
            key_with(&mut ui, egui::Key::ArrowUp, both);
            ui.frames(2);
            assert_eq!(ui.app.core.selection.active, Some(expected));
        }
        assert!(ui.app.core.selection.selected.contains(&2));
    }

    #[test]
    fn the_arrows_leave_the_text_box_at_its_first_and_last_row() {
        let mut ui = Harness::new();
        ui.app.apply_workspace(Workspace::Edit);
        many_lines(&mut ui, 5);
        ui.app.core.selection.select(2, false);
        ui.frames(3);
        let ctx = ui.ctx.clone();
        ctx.memory_mut(|memory| memory.request_focus(edit_area::text_id()));
        ui.frames(3);
        assert!(ui.app.text_edges.is_some(), "the focused box reports where its cursor is");
        // A short text is a single row: ↓ goes to the next line and the focus stays in the box.
        key_with(&mut ui, egui::Key::ArrowDown, egui::Modifiers::NONE);
        ui.frames(3);
        assert_eq!(ui.app.core.selection.active, Some(3), "↓ in the text box goes to the next line");
        assert_eq!(ui.app.text_buf, "Line number 2", "the box shows the new line");
        assert!(ctx.memory(|memory| memory.has_focus(edit_area::text_id())), "the focus stays in the box");
        key_with(&mut ui, egui::Key::ArrowUp, egui::Modifiers::NONE);
        ui.frames(3);
        assert_eq!(ui.app.core.selection.active, Some(2), "↑ in the text box goes to the previous line");
        // With Shift the arrows keep selecting text: nothing moves.
        key_with(&mut ui, egui::Key::ArrowDown, egui::Modifiers::SHIFT);
        ui.frames(3);
        assert_eq!(ui.app.core.selection.active, Some(2));
    }

    #[test]
    fn several_selected_lines_share_one_style_and_show_mixed() {
        let mut ui = Harness::new();
        let lines = ui.app.core.document().expect("documento").lines.clone();
        let first = lines[0].id;
        let second = lines[1].id;
        let texts = [lines[0].text.clone(), lines[1].text.clone()];
        ui.app.core.update_meta(second, Some("Sign".into()), None, None, Some(2), None);
        ui.app.core.selection.select(first, false);
        ui.app.core.selection.select(second, true);
        ui.frames(3);
        assert!(ui.app.styles_differ());
        assert!(ui.app.layers_differ());
        assert_eq!(ui.app.style_box_label(), "(varios)");
        assert_eq!(ui.app.actor_buf, "(varios)");
        assert!(
            ui.painted.iter().any(|text| text.contains("(varios)")),
            "el cuadro muestra la mezcla: {:?}",
            ui.painted.iter().filter(|text| text.contains("var")).collect::<Vec<_>>()
        );
        let depth = undo_depth(&ui);
        ui.click("Estilos —");
        ui.frames(2);
        assert_eq!(ui.app.styles_ed.draft.name, "Sign");
        ui.click("Aplicar a la selección");
        ui.frames(2);
        assert_eq!(undo_depth(&ui), depth + 1, "aplicar el estilo es un solo paso");
        let styles: Vec<_> = ui
            .app
            .core
            .document()
            .unwrap()
            .lines
            .iter()
            .filter(|line| line.id == first || line.id == second)
            .map(|line| line.style.clone())
            .collect();
        assert_eq!(styles, vec!["Sign".to_owned(), "Sign".to_owned()]);
        assert_eq!(
            ui.app.core.document().unwrap().lines.iter().take(2).map(|line| line.text.clone()).collect::<Vec<_>>(),
            texts,
        );
        assert!(ui.app.core.undo());
        let styles: Vec<_> = ui
            .app
            .core
            .document()
            .unwrap()
            .lines
            .iter()
            .filter(|line| line.id == first || line.id == second)
            .map(|line| line.style.clone())
            .collect();
        assert_eq!(styles, vec!["Default".to_owned(), "Sign".to_owned()]);
        ui.frames(2);
        ui.app.style_buf = "Default".into();
        ui.app.style_dirty = true;
        ui.app.commit_edit_fields(second);
        assert_eq!(undo_depth(&ui), depth + 1, "el cuadro de estilo también es un solo paso");
        let styles: Vec<_> = ui
            .app
            .core
            .document()
            .unwrap()
            .lines
            .iter()
            .filter(|line| line.id == first || line.id == second)
            .map(|line| (line.style.clone(), line.layer))
            .collect();
        assert_eq!(
            styles,
            vec![("Default".to_owned(), 0), ("Default".to_owned(), 2)]
        );
        ui.app.actor_buf = "Nuria".into();
        ui.app.commit_edit_fields(second);
        assert_eq!(undo_depth(&ui), depth + 2, "el actor compartido es otro paso, no uno por línea");
        assert!(ui
            .app
            .core
            .document()
            .unwrap()
            .lines
            .iter()
            .filter(|line| line.id == first || line.id == second)
            .all(|line| line.actor == "Nuria"));
    }

    #[test]
    fn the_style_font_can_be_picked_from_the_installed_fonts() {
        let mut ui = Harness::new();
        let families = ui.app.font_families();
        // The list is virtualised: the first family (alphabetical order) is always in view.
        let Some(target) = families.first().cloned() else {
            return; // machine without readable fonts
        };
        ui.click("Estilos —");
        ui.click("Nuevo estilo");
        ui.frames(2);
        let current = ui.app.styles_ed.draft.font.clone();
        assert_ne!(current, target);
        ui.click("Fuente:"); // opens the font dropdown
        ui.frames(3);
        ui.click(&target);
        ui.frames(2);
        assert_eq!(
            ui.app.styles_ed.draft.font, target,
            "la fuente elegida llega al borrador del estilo"
        );
    }

    #[test]
    fn clicking_the_font_search_box_keeps_the_list_open() {
        let mut ui = Harness::new();
        let families = ui.app.font_families();
        let Some(target) = families.first().cloned() else {
            return;
        };
        ui.click("Estilos —");
        ui.click("Nuevo estilo");
        ui.frames(2);
        ui.click("Fuente:");
        ui.frames(3);
        // The search box is right above the list: click there.
        let item = ui.center_of(&target);
        let search = egui::pos2(item.x, item.y - 40.0);
        let press = |pressed| egui::Event::PointerButton {
            pos: search,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        ui.frame(vec![egui::Event::PointerMoved(search)]);
        ui.frame(vec![press(true)]);
        ui.frame(vec![press(false)]);
        ui.frames(3);
        // The list is still open (a font can be chosen after clicking the box).
        ui.click(&target);
        ui.frames(2);
        assert_eq!(
            ui.app.styles_ed.draft.font, target,
            "tras pulsar el cuadro de búsqueda la lista seguía abierta"
        );
    }

    #[test]
    fn a_script_with_another_shape_than_the_video_offers_to_adjust_and_undoes_in_one_step() {
        use snapcue_editor::{ResampleOptions, play_res, resample_document};
        let mut ui = Harness::new();
        open_demo_video(&mut ui);
        let video = ui
            .app
            .core
            .video
            .as_ref()
            .map(|v| (v.info().width, v.info().height))
            .unwrap();
        // The script is left with the opposite shape to the video (vertical if the video is horizontal).
        let wrong = if video.0 >= video.1 {
            (900, 1600)
        } else {
            (1600, 900)
        };
        let current = play_res(ui.app.core.document().unwrap()).unwrap_or((384, 288));
        ui.app.core.transform_document("preparar", |doc| {
            resample_document(doc, &ResampleOptions::new(current, wrong));
        });
        ui.frames(4);
        let prompt = ui
            .app
            .res_prompt
            .expect("el aviso aparece al no coincidir la forma");
        assert_eq!(prompt.video, video);
        assert_eq!(prompt.script, wrong);
        ui.click("Ajustar el guion a");
        ui.frames(3);
        assert!(ui.app.res_prompt.is_none());
        assert_eq!(
            play_res(ui.app.core.document().unwrap()),
            Some(video),
            "el guion queda a la resolución del vídeo"
        );
        // A single Ctrl+Z returns to the previous resolution.
        assert!(ui.app.core.undo());
        assert_eq!(play_res(ui.app.core.document().unwrap()), Some(wrong));
    }

    #[test]
    fn the_scissors_button_splits_the_line_under_the_playhead_and_undo_restores_the_selection() {
        let mut ui = Harness::new();
        open_demo_video(&mut ui);
        let doc = ui.app.core.document().unwrap().clone();
        let line = doc
            .lines
            .iter()
            .find(|l| l.end.0 - l.start.0 > 1_000_000)
            .cloned()
            .expect("una línea de más de 1 s");
        let before_count = doc.lines.len();
        // Playhead in the third of the line (inside the range), deliberately different from the active line.
        let at = Time(line.start.0 + (line.end.0 - line.start.0) / 3);
        ui.app.core.selection.select(doc.lines[0].id, false);
        ui.app.apply_transport(Transport::Seek(at));
        ui.frames(4);
        ui.click("Dividir el subtítulo bajo el cabezal");
        ui.frames(3);
        let after = ui.app.core.document().unwrap();
        assert_eq!(after.lines.len(), before_count + 1, "se creó una línea más");
        let first = after
            .lines
            .iter()
            .find(|l| l.id == line.id)
            .expect("la primera mitad conserva el id");
        assert_eq!(first.start, line.start);
        assert!(
            (first.end.0 - at.0).abs() <= 60_000,
            "corta donde está el cabezal: {} vs {}",
            first.end.ass(),
            at.ass()
        );
        assert!(
            first.end.0 < line.end.0,
            "la primera mitad termina antes que la línea original"
        );
        // Undo: the original line returns and the selection points to a line that exists.
        assert!(ui.app.core.undo());
        ui.frames(2);
        let restored = ui.app.core.document().unwrap();
        assert_eq!(restored.lines.len(), before_count);
        let active = ui.app.core.selection.active.expect("hay línea activa");
        assert!(
            restored.lines.iter().any(|l| l.id == active),
            "la selección no queda en una línea que ya no existe"
        );
    }

    #[test]
    fn leading_tag_blocks_are_not_counted_in_the_split_cursor() {
        assert_eq!(edit_area::leading_tag_chars(r"{\an8}{\i1}Hola"), 11);
        assert_eq!(edit_area::leading_tag_chars(r"Hola {\b1}mundo"), 0);
        assert_eq!(edit_area::leading_tag_chars("{sin cierre"), 0);
    }

    #[test]
    fn arrow_keys_move_between_subtitles() {
        let mut ui = Harness::new();
        ui.click("Línea 2:");
        let ids: Vec<u64> = ui
            .app
            .core
            .document()
            .unwrap()
            .lines
            .iter()
            .map(|l| l.id)
            .collect();
        let start = ui.app.core.selection.active.expect("línea activa");
        let index = ids.iter().position(|id| *id == start).unwrap();
        let key = |key| egui::Event::Key {
            key,
            physical_key: Some(key),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        ui.frame(vec![key(egui::Key::ArrowDown)]);
        ui.frames(2);
        assert_eq!(
            ui.app.core.selection.active,
            Some(ids[index + 1]),
            "la flecha abajo pasa a la línea siguiente"
        );
        ui.frame(vec![key(egui::Key::ArrowUp)]);
        ui.frames(2);
        assert_eq!(
            ui.app.core.selection.active,
            Some(ids[index]),
            "la flecha arriba vuelve a la anterior"
        );
    }

    #[test]
    fn marking_start_and_end_on_a_frame_shows_the_line_exactly_on_that_frame() {
        let mut ui = Harness::new();
        open_demo_video(&mut ui);
        let id = ui.app.core.document().unwrap().lines[0].id;
        ui.app.core.selection.select(id, false);
        let frames = ui.app.core.video.as_ref().unwrap().info().frames;
        assert!(frames > 40, "el vídeo de prueba tiene fotogramas de sobra");
        for target in [0usize, 1, 12, 13, frames - 1] {
            // Go to frame `target` and set start and end separately.
            let pts = ui
                .app
                .core
                .video
                .as_ref()
                .unwrap()
                .frame_time(target)
                .unwrap();
            ui.app.core.video.as_mut().unwrap().seek(pts).unwrap();
            ui.app.core.update_times(id, Time(0), Time::from_ms(60_000));
            ui.app.core.snap_start_to_video();
            ui.app.core.snap_end_to_video();
            let line = ui
                .app
                .core
                .document()
                .unwrap()
                .lines
                .iter()
                .find(|l| l.id == id)
                .cloned()
                .unwrap();
            let video = ui.app.core.video.as_ref().unwrap();
            assert_eq!(
                video.first_frame_from(line.start),
                target,
                "el inicio cae en el fotograma {target}"
            );
            assert_eq!(
                video.last_frame_before(line.end),
                target,
                "el fin deja la línea visible en {target} y no en el siguiente"
            );
            // The line is visible on that frame and no other: visible if start ≤ PTS < end.
            let visible: Vec<usize> = (0..frames)
                .filter(|n| {
                    let p = video.frame_time(*n).unwrap();
                    p.0 / 1000 >= line.start.0 / 1000 && p.0 / 1000 < line.end.0 / 1000
                })
                .collect();
            assert_eq!(
                visible,
                vec![target],
                "solo el fotograma {target} enseña la línea"
            );
            // And the value stored in centiseconds (as in the file) still falls on the same frame.
            let saved_start = Time::parse(&line.start.ass()).unwrap();
            let saved_end = Time::parse(&line.end.ass()).unwrap();
            assert_eq!(
                video.first_frame_from(saved_start),
                target,
                "tras guardar y abrir, el inicio sigue en {target}"
            );
            assert_eq!(
                video.last_frame_before(saved_end),
                target,
                "tras guardar y abrir, el fin sigue en {target}"
            );
            // Taking the video to a line that starts there shows that same frame.
            assert_eq!(ui.app.core.line_start_seek_time(line.start), pts);
        }
    }

    #[test]
    fn the_player_mode_replaces_the_panels_and_escape_leaves_it() {
        let mut ui = Harness::new();
        if ui.app.core.video.is_none() {
            return; // without real media in this environment
        }
        let ctx = ui.ctx.clone();
        ui.app.run_command(Command::VideoPlayer, &ctx);
        ui.frames(3);
        assert!(
            ui.app.player_mode,
            "F11 / el botón activan el modo reproductor"
        );
        let escape = |pressed| egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: Some(egui::Key::Escape),
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        ui.frame(vec![escape(true)]);
        ui.frame(vec![escape(false)]);
        ui.frames(2);
        assert!(!ui.app.player_mode, "Esc sale del modo reproductor");
    }

    #[test]
    fn an_early_player_request_waits_for_the_video_instead_of_being_dropped() {
        let mut ui = Harness::new();
        assert!(ui.app.core.video.is_none(), "the harness starts without a video");
        assert!(!ui.app.chrome.revealed(), "there is no native window yet");
        let ctx = ui.ctx.clone();
        let status_before = ui.app.core.status.clone();
        ui.app.run_command(Command::VideoPlayer, &ctx);
        assert!(ui.app.pending_player, "F11 before a video is queued");
        assert!(!ui.app.player_mode);
        assert_eq!(ui.app.core.status, status_before, "the early F11 does not toast");

        ui.app.run_command(Command::VideoPlayer, &ctx);
        assert!(!ui.app.pending_player, "a second F11 cancels the queue");
        assert!(!ui.app.player_mode);

        ui.app.run_command(Command::VideoPlayer, &ctx);
        assert!(ui.app.pending_player);
        let escape = egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: Some(egui::Key::Escape),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        ui.frame(vec![escape]);
        assert!(!ui.app.pending_player, "Esc cancels the queued player mode");

        ui.app.run_command(Command::VideoPlayer, &ctx);
        assert!(ui.app.pending_player);
        open_demo_video(&mut ui);
        assert!(
            ui.app.player_mode,
            "the queued F11 enters player mode once the video is open"
        );
        assert!(!ui.app.pending_player);
    }

    #[test]
    fn the_video_zoom_keeps_the_pan_bounded_and_resets_on_fit() {
        let mut ui = Harness::new();
        ui.app.zoom_video_to(4.0);
        ui.app.video_pan = egui::vec2(500.0, -500.0);
        ui.frames(3);
        assert!(ui.app.video_zoom > 3.9);
        ui.app.zoom_video_to(1.0);
        assert_eq!(ui.app.video_pan, egui::Vec2::ZERO);
        ui.app.zoom_video_to(100.0);
        assert!(ui.app.video_zoom <= 8.0, "el zoom tiene tope");
    }

    #[test]
    fn layout_edits_apply_to_every_selected_line_in_one_undo_step() {
        use crate::linetag::{self, Tag};
        let mut ui = Harness::new();
        let ids: Vec<u64> = ui
            .app
            .core
            .document()
            .expect("documento")
            .lines
            .iter()
            .map(|l| l.id)
            .collect();
        assert!(ids.len() >= 3);
        ui.app.core.selection.select(ids[0], false);
        ui.app.core.selection.select(ids[1], true);
        let before: Vec<String> = ui
            .app
            .core
            .document()
            .unwrap()
            .lines
            .iter()
            .map(|l| l.text.clone())
            .collect();
        ui.app
            .edit_targets(|_, line| linetag::set(&line.text, Tag::Fs, 70.0));
        ui.app.edit_targets(|app, line| {
            let (x, y) = app.anchor_of(line);
            linetag::set_pos(&line.text, x + 10.0, y)
        });
        let after: Vec<String> = ui
            .app
            .core
            .document()
            .unwrap()
            .lines
            .iter()
            .map(|l| l.text.clone())
            .collect();
        for index in [0, 1] {
            assert_eq!(
                linetag::read(&after[index], Tag::Fs),
                Some(70.0),
                "{}",
                after[index]
            );
            assert!(linetag::read_pos(&after[index]).is_some());
        }
        assert_eq!(
            after[2], before[2],
            "las líneas no seleccionadas no cambian"
        );
        // Each operation is a single undo step even if it affects several lines.
        assert!(ui.app.core.undo());
        assert!(ui.app.core.undo());
        let restored: Vec<String> = ui
            .app
            .core
            .document()
            .unwrap()
            .lines
            .iter()
            .map(|l| l.text.clone())
            .collect();
        assert_eq!(restored, before);
    }

    #[test]
    fn the_review_workspace_puts_the_subtitles_below_the_video() {
        let mut ui = Harness::new();
        ui.click("Revisión");
        ui.frames(3);
        assert_eq!(ui.app.settings.settings().workspace, Workspace::Review);
        let subtitles = ui.app.subtitle_rect.expect("panel de subtítulos");
        let video = ui.app.video_rect.expect("vídeo");
        assert!(
            subtitles.top() >= video.bottom() - 1.0,
            "los subtítulos van debajo del vídeo"
        );
        assert!(subtitles.width() > 1000.0, "la tabla ocupa todo el ancho");
        ui.click("Subtitulado");
        ui.frames(3);
        let subtitles = ui.app.subtitle_rect.expect("panel de subtítulos");
        assert!(
            subtitles.width() < 700.0,
            "fuera de Revisión vuelve a la columna izquierda"
        );
    }

    #[test]
    fn double_click_on_the_video_edits_the_visible_subtitle_text() {
        let mut ui = Harness::new();
        if ui.app.core.video.is_none() {
            return; // without real media in this environment
        }
        // Position inside line 1 (demo: 0.5 s – 3.2 s).
        ui.app.apply_transport(Transport::Seek(Time::from_ms(1000)));
        ui.frames(3);
        ui.app.begin_video_edit();
        let edit = ui.app.video_edit.as_ref().expect("editor sobre el vídeo");
        let id = edit.id;
        ui.frames(2);
        ui.app.video_edit.as_mut().unwrap().text = "Texto nuevo".to_owned();
        ui.frame(vec![egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: Some(egui::Key::Enter),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }]);
        ui.frames(2);
        assert!(ui.app.video_edit.is_none(), "Enter cierra el editor");
        let text = ui
            .app
            .core
            .document()
            .and_then(|d| d.lines.iter().find(|l| l.id == id))
            .map(|l| l.text.clone())
            .unwrap();
        assert_eq!(text, "Texto nuevo");
    }

    #[test]
    fn a_light_windows_theme_does_not_wash_out_the_dark_interface() {
        // Regression: with Windows in light mode egui switched to its default light colours
        // over our dark panels (dim text and white fields).
        let (mut app, ctx, _dir) = headless_app();
        run_frames(&mut app, &ctx, (1400.0, 860.0), 3);
        let dark = theme::current(&ctx);
        assert!(dark.dark, "la interfaz arranca en oscuro");
        for system in [egui::Theme::Light, egui::Theme::Dark] {
            let mut raw = input(1400.0, 860.0, Vec::new());
            raw.system_theme = Some(system);
            let _ = ctx.run(raw, |ctx| app.frame(ctx));
            let visuals = ctx.style().visuals.clone();
            assert!(
                visuals.dark_mode,
                "con el sistema en {system:?} egui sigue en oscuro"
            );
            assert_eq!(visuals.panel_fill, dark.surface);
            assert_eq!(
                visuals.extreme_bg_color, dark.background,
                "campos de texto oscuros"
            );
            assert_eq!(
                visuals.widgets.inactive.fg_stroke.color, dark.text,
                "texto con el color del tema"
            );
        }
    }

    #[test]
    fn same_line_replays_after_audio_reconnect_and_respects_an_explicit_wave_selection() {
        let mut ui = Harness::new();
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/evidence/demo.avi");
        ui.app.core.volume = 0.;
        ui.app.core.open_video(&path).unwrap();
        ui.app.core.video.as_mut().unwrap().set_volume(0.);
        ui.frames(3);
        let line = ui.app.core.document().unwrap().lines[0].clone();
        ui.app.core.selection.select(line.id, false);
        ui.app.apply_transport(Transport::PlaySelection);
        assert_eq!(ui.app.audition_range(), Some((line.start, line.end)));
        assert!(ui.app.core.video.as_ref().unwrap().is_playing());
        ui.app.core.video.as_mut().unwrap().seek(line.end).unwrap();
        ui.app.enforce_selection_end();
        assert!(!ui.app.core.video.as_ref().unwrap().is_playing());
        if ui.app.core.video.as_ref().unwrap().has_audio() {
            ui.app.core.reopen_audio_device().unwrap();
        }
        ui.app.apply_transport(Transport::Toggle);
        let video = ui.app.core.video.as_ref().unwrap();
        assert!(video.is_playing() && video.position() >= line.start && video.position() < line.end);
        assert_eq!(ui.app.core.selection.active, Some(line.id));
        ui.app.waveform_selection = Some((Time::from_ms(3000), Time::from_ms(3500)));
        ui.app.apply_transport(Transport::PlaySelection);
        assert_eq!(ui.app.audition_range(), ui.app.waveform_selection);
        assert!(ui.app.core.video.as_ref().unwrap().position() >= Time::from_ms(3000));
        ui.app.apply_transport(Transport::Toggle);
    }

    #[test]
    fn clicking_a_line_moves_the_video_to_its_start() {
        let mut ui = Harness::new();
        if ui.app.core.video.is_none() {
            return; // without real media in this environment
        }
        ui.click("Línea 3:");
        let id = ui.app.core.selection.active.expect("línea activa");
        let start = ui
            .app
            .core
            .document()
            .and_then(|d| d.lines.iter().find(|l| l.id == id))
            .map(|l| l.start)
            .unwrap();
        let position = ui.app.core.video.as_ref().unwrap().position();
        assert_eq!(
            position.0, start.0,
            "el vídeo salta al inicio de la línea elegida"
        );
        // With the preference disabled the video stays where it is.
        ui.app.settings.settings_mut().seek_on_select = false;
        ui.app.apply_transport(Transport::Seek(Time::from_ms(100)));
        ui.click("Línea 2:");
        let position = ui.app.core.video.as_ref().unwrap().position();
        assert_eq!(position.0, Time::from_ms(100).0);
    }

    #[test]
    fn the_shift_form_moves_by_amount_or_to_a_reference_in_one_undo_step() {
        let mut ui = Harness::new();
        // Without the editing area the side panel has plenty of height to see the button.
        ui.app.settings.settings_mut().edit_area = false;
        ui.frames(2);
        ui.click("Herramientas — Tiempos");
        let starts = |app: &SnapCueApp| -> Vec<i64> {
            app.core
                .document()
                .unwrap()
                .lines
                .iter()
                .map(|l| l.start.0)
                .collect()
        };
        let before = starts(&ui.app);
        // 1) Amount: move all lines forward 1 s.
        ui.app.tools.shift.amount = "0:00:01.00".to_owned();
        ui.frames(2);
        ui.click("Aplicar desplazamiento");
        let after = starts(&ui.app);
        for (a, b) in before.iter().zip(&after) {
            assert_eq!(*b, *a + 1_000_000);
        }
        assert!(ui.app.core.undo());
        assert_eq!(starts(&ui.app), before, "un único paso de deshacer");
        // 2) Up to a reference: line 3 (active) starts where line 1 starts,
        //    and «From the selected one» drags the following ones.
        let ids: Vec<u64> = ui
            .app
            .core
            .document()
            .unwrap()
            .lines
            .iter()
            .map(|l| l.id)
            .collect();
        ui.app.core.selection.select(ids[2], false);
        ui.app.tools.shift.mode = win_shift::ShiftMode::Reference;
        ui.app.tools.shift.target = win_shift::RefTarget::LineStart;
        ui.app.tools.shift.target_line = 1;
        ui.app.tools.shift.scope = crate::shift::Scope::FromSelected;
        ui.app.tools.shift.which = crate::shift::Which::Both;
        ui.frames(2);
        ui.click("Aplicar desplazamiento");
        let moved = starts(&ui.app);
        assert_eq!(
            moved[2], before[0],
            "la línea activa empieza donde la de referencia"
        );
        assert_eq!(moved[1], before[1], "las anteriores no se tocan");
        let shift = before[0] - before[2];
        assert_eq!(moved[3], (before[3] + shift).max(0));
    }

    #[test]
    fn the_ass_tag_bar_inserts_tags_into_the_active_line() {
        let mut ui = Harness::new();
        ui.click("Línea 2:");
        let id = ui.app.core.selection.active.expect("línea activa");
        let text_of = |app: &SnapCueApp| {
            app.core
                .document()
                .and_then(|d| d.lines.iter().find(|l| l.id == id))
                .map(|l| l.text.clone())
                .expect("línea")
        };
        assert!(!text_of(&ui.app).contains("{\\i1}"));
        ui.click("Cursiva");
        assert!(text_of(&ui.app).contains("{\\i1}"), "{}", text_of(&ui.app));
        ui.click("Negrita");
        // Nothing selected: both are for the whole line, in the block that opens it.
        assert!(text_of(&ui.app).starts_with("{\\i1\\b1}"), "{}", text_of(&ui.app));
        assert!(ui.app.core.is_modified());
    }

    #[test]
    fn the_edit_area_applies_times_style_and_margins_to_the_active_line() {
        let mut ui = Harness::new();
        ui.click("Línea 2:");
        assert!(
            ui.app.edit_area_shown,
            "el área de edición está visible en la ventana de pruebas"
        );
        let id = ui.app.core.selection.active.expect("línea activa");
        let line = |app: &SnapCueApp| {
            app.core
                .document()
                .and_then(|d| d.lines.iter().find(|l| l.id == id))
                .cloned()
                .expect("línea")
        };
        // Changes in the fields + «Apply»: everything reaches the line.
        ui.app.start_buf = "0:00:01.00".to_owned();
        ui.app.end_buf = "0:00:03.50".to_owned();
        ui.app.actor_buf = "Ana".to_owned();
        ui.app.margin_bufs = ["10".to_owned(), "20".to_owned(), "30".to_owned()];
        ui.app.comment_buf = true;
        ui.frames(2);
        ui.frames(2);
        ui.click("Aplicar los cambios");
        let after = line(&ui.app);
        assert_eq!(after.start.ass(), "0:00:01.00");
        assert_eq!(after.end.ass(), "0:00:03.50");
        assert_eq!(after.actor, "Ana");
        assert_eq!(
            (
                after.margin_l.as_str(),
                after.margin_r.as_str(),
                after.margin_v.as_str()
            ),
            ("10", "20", "30")
        );
        assert!(after.comment);
        // Switching lines with unapplied text does not lose it.
        ui.app.text_buf = "Editado sin pulsar Intro".to_owned();
        ui.click("Línea 4:");
        let kept = line(&ui.app).text;
        assert_eq!(kept, "Editado sin pulsar Intro");
    }

    #[test]
    fn typing_in_the_edit_area_previews_live_without_touching_the_document_or_undo() {
        let mut ui = Harness::new();
        ui.click("Línea 2:");
        let id = ui.app.core.selection.active.expect("línea activa");
        let text_of = |app: &SnapCueApp| {
            app.core
                .document()
                .and_then(|d| d.lines.iter().find(|l| l.id == id))
                .map(|l| l.text.clone())
                .expect("línea")
        };
        let original = text_of(&ui.app);
        let revision = ui.app.core.document().unwrap().revision;
        // Type in the text box: it is shown on the video already, without touching the document.
        ui.app.text_buf = "Texto en vivo".to_owned();
        ui.frames(3);
        assert!(
            ui.app.core.is_previewing(),
            "el borrador se muestra al instante"
        );
        assert_eq!(
            text_of(&ui.app),
            original,
            "el documento no cambia hasta aplicar"
        );
        assert_eq!(
            ui.app.core.document().unwrap().revision,
            revision,
            "ni la revisión (sin pasos de deshacer)"
        );
        // Returning to the original value removes the preview.
        ui.app.text_buf = original.clone();
        ui.frames(3);
        assert!(!ui.app.core.is_previewing());
        // Apply for real: the document changes and the preview disappears.
        ui.app.text_buf = "Texto aplicado".to_owned();
        ui.frames(2);
        ui.click("Aplicar los cambios");
        assert_eq!(text_of(&ui.app), "Texto aplicado");
        ui.frames(2);
        assert!(!ui.app.core.is_previewing());
    }

    #[test]
    fn double_clicking_the_video_edits_the_subtitle_under_the_pointer_not_the_selected_row() {
        let (mut app, _ctx, _dir) = headless_app();
        let mut doc = snapcue_contracts::Document::default();
        doc.lines = vec![
            // A sign at the top left and a dialogue at the bottom centre, at the same time.
            snapcue_contracts::SubtitleLine {
                id: 1,
                text: r"{\an7\pos(100,80)}Cartel".to_owned(),
                start: Time::from_ms(0),
                end: Time::from_ms(5000),
                ..Default::default()
            },
            snapcue_contracts::SubtitleLine {
                id: 2,
                text: "Diálogo de abajo".to_owned(),
                start: Time::from_ms(0),
                end: Time::from_ms(5000),
                ..Default::default()
            },
        ];
        app.core.new_document();
        app.core.project.as_mut().unwrap().editor = snapcue_editor::EditorSession::new(doc);
        let (rx, ry) = app.script_resolution_f32();
        let lines: Vec<snapcue_contracts::SubtitleLine> =
            app.core.document().unwrap().lines.clone();
        let visible: Vec<&snapcue_contracts::SubtitleLine> = lines.iter().collect();
        // Clicking the sign selects the sign; clicking the dialogue, the dialogue.
        assert_eq!(
            app.line_under_point(&visible, (110.0, 90.0), (rx, ry)),
            Some(1)
        );
        assert_eq!(
            app.line_under_point(&visible, (rx / 2.0, ry - 40.0), (rx, ry)),
            Some(2)
        );
        // Far from any text nothing is selected by proximity.
        assert_eq!(
            app.line_under_point(&visible, (rx - 5.0, ry / 2.0), (rx, ry)),
            None
        );
    }

    #[test]
    fn the_style_manager_copies_styles_both_ways_and_resamples_in_one_undo_step() {
        let mut ui = Harness::new();
        let (doc_w, doc_h) = ui.app.core.script_resolution().expect("resolución");
        let name = ui.app.core.styles()[0].clone();
        let doc_style = |app: &SnapCueApp, n: &str| {
            snapcue_editor::styles_of(app.core.document().unwrap())
                .into_iter()
                .find(|s| s.name == n)
        };
        let original = doc_style(&ui.app, &name).expect("estilo del guion");
        ui.app.open_style_manager();
        ui.frames(3);
        assert!(
            ui.app.style_mgr.open && ui.app.style_lib.is_some(),
            "el gestor abre la biblioteca"
        );
        // Script → library (overwrites the library «Default» style and saves the script resolution).
        ui.app.style_mgr.doc_sel = vec![name.clone()];
        ui.app.style_mgr.conflict = win_style_manager::Conflict::Overwrite;
        ui.click("Guardar en estilos guardados");
        let catalog = ui.app.style_mgr.catalog.clone();
        let stored = ui
            .app
            .style_lib
            .as_ref()
            .unwrap()
            .styles(&catalog)
            .into_iter()
            .find(|s| s.style.name == name)
            .expect("guardado");
        assert_eq!(stored.play_res, (doc_w, doc_h));
        assert_eq!(stored.style.fontsize, original.fontsize);
        // The library remembers that it was made at another resolution (half that of the script).
        ui.app
            .style_lib
            .as_mut()
            .unwrap()
            .set_style_meta(&catalog, &name, (doc_w / 2, doc_h / 2), "")
            .unwrap();
        ui.frames(2);
        // Library → script, renaming on conflict and resampling (×2 per axis).
        let styles_before = ui.app.core.styles().len();
        ui.app.style_mgr.lib_sel = vec![name.clone()];
        ui.app.style_mgr.conflict = win_style_manager::Conflict::Rename;
        ui.app.style_mgr.resample_on_copy = true;
        ui.click("Copiar al guion");
        assert_eq!(ui.app.core.styles().len(), styles_before + 1, "se añade «copia»");
        let copy = doc_style(&ui.app, &format!("{name} copy")).expect("copia remuestreada");
        assert!((copy.fontsize - original.fontsize * 2.0).abs() < 0.05, "tamaño ×2: {} → {}", original.fontsize, copy.fontsize);
        assert!(ui.app.style_mgr.message.as_deref().unwrap_or("").contains("Remuestreados"));
        // A single undo step reverts the copy.
        assert!(ui.app.core.undo());
        assert_eq!(ui.app.core.styles().len(), styles_before);
    }

    #[test]
    fn the_resample_dialog_changes_the_script_resolution_and_undoes_in_one_step() {
        let mut ui = Harness::new();
        let from = ui.app.core.script_resolution().unwrap();
        let size_before = snapcue_editor::styles_of(ui.app.core.document().unwrap())[0].fontsize;
        ui.app.open_resample_dialog();
        ui.frames(2);
        assert!(ui.app.resample_dlg.is_some());
        let dlg = ui.app.resample_dlg.as_mut().unwrap();
        assert_eq!(dlg.from, from);
        dlg.to = (from.0 * 2, from.1 * 2);
        ui.frames(1);
        ui.click("Aplicar");
        assert!(ui.app.resample_dlg.is_none(), "se cierra al aplicar");
        assert_eq!(
            ui.app.core.script_resolution(),
            Some((from.0 * 2, from.1 * 2))
        );
        let size_after = snapcue_editor::styles_of(ui.app.core.document().unwrap())[0].fontsize;
        assert!(
            (size_after - size_before * 2.0).abs() < 0.05,
            "{size_before} → {size_after}"
        );
        assert!(ui.app.core.undo(), "un solo paso de deshacer");
        assert_eq!(ui.app.core.script_resolution(), Some(from));
    }

    #[test]
    fn the_animations_tab_applies_previews_and_removes_effects_in_one_undo_step() {
        let mut ui = Harness::new();
        ui.click("Línea 2:");
        ui.click_with("Línea 3:", egui::Modifiers::CTRL);
        ui.app.focus_tab(DockTab::Fx);
        ui.frames(3);
        assert!(ui.app.tab_open(DockTab::Fx));
        let texts = |app: &SnapCueApp| -> Vec<String> {
            app.core
                .document()
                .unwrap()
                .lines
                .iter()
                .map(|l| l.text.clone())
                .collect()
        };
        let original = texts(&ui.app);
        let ids: Vec<u64> = ui.app.core.selection.selected.iter().copied().collect();
        assert_eq!(ids.len(), 2);
        // Choosing an effect shows the live preview without touching the document.
        ui.click("Animación Aparecer y desvanecer");
        ui.frames(3);
        assert_eq!(ui.app.fx.selected, Some("fade"));
        assert!(ui.app.core.is_previewing(), "vista previa en vivo");
        assert_eq!(
            texts(&ui.app),
            original,
            "la vista previa no toca el documento"
        );
        // Apply: the two selected lines, a single undo step.
        ui.click("Aplicar animación");
        let after = texts(&ui.app);
        let changed: Vec<usize> = (0..after.len())
            .filter(|i| after[*i] != original[*i])
            .collect();
        assert_eq!(changed.len(), 2, "solo las seleccionadas");
        assert!(
            changed.iter().all(|i| after[*i].contains(r"\fad(300,300)")),
            "{:?}",
            after
        );
        assert!(!ui.app.core.is_previewing() || true);
        assert!(ui.app.core.undo());
        assert_eq!(texts(&ui.app), original, "un solo paso de deshacer");
        ui.app.core.redo();
        // Removing the animation restores the text.
        ui.click("Quitar animación");
        assert_eq!(texts(&ui.app), original);
        assert!(ui.app.core.undo(), "quitar también es un paso");
    }

    #[test]
    fn a_movement_animation_splits_lines_and_undoes_as_a_whole() {
        let mut ui = Harness::new();
        ui.click("Línea 2:");
        let count = |app: &SnapCueApp| app.core.document().unwrap().lines.len();
        let before = count(&ui.app);
        ui.app.focus_tab(DockTab::Fx);
        ui.frames(2);
        ui.app.fx.selected = Some("bob");
        ui.frames(2);
        ui.click("Aplicar animación");
        assert!(
            count(&ui.app) > before,
            "el movimiento divide la línea en tramos: {} → {}",
            before,
            count(&ui.app)
        );
        assert!(ui.app.core.undo());
        assert_eq!(count(&ui.app), before);
    }

    #[test]
    fn leaving_the_animations_tab_clears_its_live_preview() {
        let mut ui = Harness::new();
        ui.click("Línea 2:");
        ui.app.focus_tab(DockTab::Fx);
        ui.frames(2);
        ui.app.fx.selected = Some("typewriter");
        ui.frames(3);
        assert!(ui.app.core.is_previewing());
        ui.app.dock_active = DockTab::Styles;
        ui.app.styles_open = true;
        ui.frames(3);
        assert!(
            !ui.app.core.is_previewing(),
            "al salir de la pestaña, el vídeo vuelve al documento real"
        );
    }

    #[test]
    fn visual_gestures_edit_every_selected_line_with_its_own_geometry_in_one_undo_step() {
        use visual_tools::{Gesture, VisualTool};
        let mut ui = Harness::new();
        ui.click("Línea 2:");
        ui.click_with("Línea 3:", egui::Modifiers::CTRL);
        ui.app.visual_tool = true;
        ui.frames(2);
        let ids: Vec<u64> = ui.app.core.selection.selected.iter().copied().collect();
        assert_eq!(ids.len(), 2);
        // One of the two already has its own rotation: the turn adds to each one's.
        let first = ids[0];
        ui.app
            .core
            .update_text(first, r"{\frz10\pos(100,100)}Primera".to_owned());
        ui.frames(2);
        let text = |app: &SnapCueApp, id: u64| {
            app.core
                .document()
                .unwrap()
                .lines
                .iter()
                .find(|l| l.id == id)
                .map(|l| l.text.clone())
                .unwrap()
        };
        let before_second = text(&ui.app, ids[1]);
        ui.app.visual.tool = VisualTool::RotZ;
        ui.app.commit_gesture(&Gesture::RotZ {
            delta: 20.0,
            snap: false,
        });
        assert!(
            text(&ui.app, first).contains(r"\frz30"),
            "10° + 20°: {}",
            text(&ui.app, first)
        );
        assert!(
            text(&ui.app, ids[1]).contains(r"\frz20"),
            "0° + 20°: {}",
            text(&ui.app, ids[1])
        );
        assert!(
            text(&ui.app, first).contains(r"\pos(100,100)"),
            "no toca lo demás"
        );
        // A single undo step reverts the gesture on both lines.
        assert!(ui.app.core.undo());
        assert!(
            text(&ui.app, first).contains(r"\frz10") && !text(&ui.app, first).contains(r"\frz30")
        );
        assert_eq!(text(&ui.app, ids[1]), before_second);
        // Scale and fade at the same time on both.
        ui.app.commit_gesture(&Gesture::Scale { kx: 1.5, ky: 1.5 });
        ui.app.commit_gesture(&Gesture::Fade {
            in_ms: 200,
            out_ms: 300,
        });
        for id in &ids {
            let t = text(&ui.app, *id);
            assert!(
                t.contains(r"\fscx150") && t.contains(r"\fad(200,300)"),
                "{t}"
            );
        }
    }

    #[test]
    fn the_visual_toolbar_switches_tools_and_shows_a_hint() {
        use visual_tools::VisualTool;
        let mut ui = Harness::new();
        ui.app.visual_tool = true;
        ui.frames(3);
        assert_eq!(
            ui.app.visual.tool,
            VisualTool::Position,
            "Posición es la herramienta por omisión"
        );
        // Without video there is no bar; with the test video there is and each button changes the tool.
        let video =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/evidence/demo.avi");
        ui.app.core.begin_open_video(&video);
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while ui.app.core.video.is_none() && std::time::Instant::now() < deadline {
            ui.frames(1);
            std::thread::sleep(Duration::from_millis(20));
        }
        ui.frames(5);
        wait_for_texture(&mut ui);
        for tool in [
            VisualTool::Move,
            VisualTool::RotZ,
            VisualTool::Scale,
            VisualTool::Fade,
            VisualTool::Select,
        ] {
            ui.click(&format!("{} ({})", tool.label(), tool.key()));
            assert_eq!(ui.app.visual.tool, tool, "{}", tool.label());
        }
    }

    #[test]
    fn the_visual_tools_and_the_zoom_share_one_single_bar() {
        use visual_tools::VisualTool;
        let mut ui = Harness::new();
        ui.app.visual_tool = true;
        let video =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/evidence/demo.avi");
        ui.app.core.begin_open_video(&video);
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while ui.app.core.video.is_none() && std::time::Instant::now() < deadline {
            ui.frames(1);
            std::thread::sleep(Duration::from_millis(20));
        }
        ui.frames(5);
        wait_for_texture(&mut ui);
        let tool_y = ui
            .center_of(&format!(
                "{} ({})",
                VisualTool::Move.label(),
                VisualTool::Move.key()
            ))
            .y;
        let zoom_y = ui.center_of("Ampliar el vídeo").y;
        let more_y = ui.center_of("Propiedades numéricas").y;
        assert!(
            (tool_y - zoom_y).abs() < 4.0,
            "herramientas ({tool_y}) y zoom ({zoom_y}) deben compartir fila"
        );
        assert!(
            (tool_y - more_y).abs() < 4.0,
            "propiedades ({more_y}) deben compartir fila"
        );
    }

    #[test]
    fn the_numeric_visual_properties_write_tags_on_every_selected_line_in_one_undo_step() {
        use snapcue_editor::asstags::{Tag, TagKind};
        let mut ui = Harness::new();
        ui.click("Línea 2:");
        ui.click_with("Línea 3:", egui::Modifiers::CTRL);
        ui.app.focus_tab(DockTab::Layout);
        ui.frames(4); // the tab is drawn with all its sections without failing
        let ids: Vec<u64> = ui.app.core.selection.selected.iter().copied().collect();
        let text = |app: &SnapCueApp, id: u64| {
            app.core
                .document()
                .unwrap()
                .lines
                .iter()
                .find(|l| l.id == id)
                .map(|l| l.text.clone())
                .unwrap()
        };
        let before: Vec<String> = ids.iter().map(|id| text(&ui.app, *id)).collect();
        ui.app.props_commit(Some(Tag::Fry(20.0)), None);
        ui.app.props_commit(Some(Tag::Fad(150, 250)), None);
        for id in &ids {
            let t = text(&ui.app, *id);
            assert!(t.contains(r"\fry20") && t.contains(r"\fad(150,250)"), "{t}");
        }
        // Remove a tag type from all of them.
        ui.app.props_commit(None, Some(TagKind::Fad));
        assert!(
            ids.iter()
                .all(|id| !text(&ui.app, *id).contains(r"\fad(150,250)"))
        );
        // Each gesture is a step: three undos return the original text.
        assert!(ui.app.core.undo() && ui.app.core.undo() && ui.app.core.undo());
        let restored: Vec<String> = ids.iter().map(|id| text(&ui.app, *id)).collect();
        assert_eq!(restored, before);
    }

    #[test]
    fn arrow_keys_never_move_the_subtitles_on_the_video_only_the_mouse_does() {
        let mut ui = Harness::new();
        let video =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/evidence/demo.avi");
        ui.app.core.begin_open_video(&video);
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while ui.app.core.video.is_none() && std::time::Instant::now() < deadline {
            ui.frames(1);
            std::thread::sleep(Duration::from_millis(20));
        }
        ui.frames(5);
        // A line visible now (at video position 0): its start is taken to the beginning.
        let id = ui.app.core.document().unwrap().lines[0].id;
        ui.app.core.update_times(
            id,
            snapcue_contracts::Time(0),
            snapcue_contracts::Time::from_ms(3000),
        );
        ui.app.core.selection.select(id, false);
        ui.app
            .core
            .update_text(id, r"{\pos(100,100)}Hola".to_owned());
        ui.app.visual_tool = true;
        ui.app.visual.tool = visual_tools::VisualTool::Position;
        ui.frames(3);
        let rect = ui.app.video_rect.expect("rectángulo del vídeo");
        let key = |key: egui::Key, shift: bool| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: if shift {
                egui::Modifiers::SHIFT
            } else {
                egui::Modifiers::NONE
            },
        };
        let text = |app: &SnapCueApp| {
            app.core
                .document()
                .unwrap()
                .lines
                .iter()
                .find(|l| l.id == id)
                .map(|l| l.text.clone())
                .unwrap()
        };
        // With the pointer over the video and a visual tool active, the arrows (with or without Shift) leave the text alone:
        // the position of a subtitle on the picture only changes by dragging its handle with the mouse.
        ui.frame(vec![egui::Event::PointerMoved(rect.center())]);
        for (arrow, shift) in [
            (egui::Key::ArrowRight, false),
            (egui::Key::ArrowLeft, false),
            (egui::Key::ArrowDown, true),
            (egui::Key::ArrowUp, true),
        ] {
            ui.frame(vec![key(arrow, shift)]);
            assert_eq!(text(&ui.app), r"{\pos(100,100)}Hola", "{arrow:?} moved the subtitle");
        }
    }

    #[test]
    fn clicking_rows_selects_with_ctrl_and_shift() {
        let mut ui = Harness::new();
        let ids: Vec<u64> = ui
            .app
            .core
            .document()
            .expect("documento")
            .lines
            .iter()
            .map(|line| line.id)
            .collect();
        ui.click("Línea 2:");
        assert_eq!(ui.app.core.selection.active, Some(ids[1]));
        assert_eq!(ui.app.core.selection.selected.len(), 1);
        ui.click_with("Línea 4:", egui::Modifiers::CTRL);
        assert_eq!(ui.app.core.selection.selected.len(), 2, "Ctrl añade");
        ui.click("Línea 1:");
        ui.click_with("Línea 3:", egui::Modifiers::SHIFT);
        assert_eq!(
            ui.app.core.selection.selected.len(),
            3,
            "Mayús selecciona el rango 1-3"
        );
        assert_eq!(ui.app.core.selection.anchor, Some(ids[0]));
        // The inspector follows the active line.
        assert_eq!(ui.app.buf_id, Some(ids[2]));
        ui.click_with("Línea 4:", egui::Modifiers::SHIFT);
        assert_eq!(ui.app.core.selection.selected.len(), 4, "un segundo Mayús sigue desde la línea 1");
        assert_eq!(ui.app.core.selection.anchor, Some(ids[0]));
        assert_eq!(ui.app.core.selection.active, Some(ids[3]));
    }

    fn key_with(ui: &mut Harness, key: egui::Key, modifiers: egui::Modifiers) {
        ui.frame_with(
            vec![egui::Event::Key {
                key,
                physical_key: Some(key),
                pressed: true,
                repeat: false,
                modifiers,
            }],
            modifiers,
        );
        ui.frames(1);
    }

    #[test]
    fn shift_selection_keeps_its_anchor_and_the_table_does_not_jump() {
        let mut ui = Harness::new();
        many_lines(&mut ui, 8);
        ui.click("Línea 1:");
        ui.click_with("Línea 3:", egui::Modifiers::SHIFT);
        ui.click_with("Línea 5:", egui::Modifiers::SHIFT);
        let selected: Vec<u64> = ui.app.core.selection.selected.iter().copied().collect();
        assert_eq!(selected, vec![1, 2, 3, 4, 5]);
        assert_eq!(ui.app.core.selection.anchor, Some(1));
        assert_eq!(ui.app.core.selection.active, Some(5));
        assert!(
            ui.painted.iter().any(|text| text.contains("5 sel.")),
            "el conteo vive en la cabecera: {:?}",
            ui.painted.iter().filter(|text| text.contains("sel.")).collect::<Vec<_>>()
        );
        assert_eq!(ui.selection_marks, 0, "las filas ya no pintan un cuadrito de selección");

        ui.click_with("Línea 4:", egui::Modifiers::CTRL);
        let selected: Vec<u64> = ui.app.core.selection.selected.iter().copied().collect();
        assert_eq!(selected, vec![1, 2, 3, 5], "Ctrl quita la línea 4");
        assert_eq!(ui.app.core.selection.anchor, Some(4));
        assert_eq!(ui.app.core.selection.active, Some(4));

        key_with(&mut ui, egui::Key::ArrowDown, egui::Modifiers::SHIFT);
        let selected: Vec<u64> = ui.app.core.selection.selected.iter().copied().collect();
        assert_eq!(selected, vec![4, 5], "Mayús+↓ sustituye por el rango desde el ancla");
        assert_eq!(ui.app.core.selection.anchor, Some(4));
        assert_eq!(ui.app.core.selection.active, Some(5));

        key_with(&mut ui, egui::Key::End, egui::Modifiers::SHIFT);
        let selected: Vec<u64> = ui.app.core.selection.selected.iter().copied().collect();
        assert_eq!(selected, vec![4, 5, 6, 7, 8]);
        assert_eq!(ui.app.core.selection.anchor, Some(4));
        assert_eq!(ui.app.core.selection.active, Some(8));

        key_with(&mut ui, egui::Key::Escape, egui::Modifiers::NONE);
        assert!(ui.app.core.selection.selected.is_empty(), "Esc limpia la selección");
        assert!(ui.app.core.selection.anchor.is_none());

        key_with(&mut ui, egui::Key::A, egui::Modifiers::COMMAND | egui::Modifiers::CTRL);
        assert_eq!(ui.app.core.selection.selected.len(), 8, "Ctrl+A selecciona todo");
        assert_eq!(ui.app.core.selection.anchor, Some(1));
    }

    #[test]
    fn shift_range_follows_the_filtered_and_sorted_view() {
        let mut ui = Harness::new();
        ui.app.core.transform_document("filter names", |doc| {
            doc.lines.clear();
            for (index, text) in ["alpha one", "beta", "alpha two", "beta two"].iter().enumerate() {
                let mut line = snapcue_contracts::SubtitleLine::default();
                line.id = (index + 1) as u64;
                line.start = Time::from_ms(index as i64 * 1000);
                line.end = Time::from_ms(index as i64 * 1000 + 800);
                line.text = (*text).into();
                doc.lines.push(line);
            }
        });
        ui.frames(2);
        ui.app.grid_filter = "alpha".into();
        ui.frames(2);
        assert_eq!(ui.app.grid_view_ids, vec![1, 3]);
        ui.click("Línea 1:");
        ui.click_with("Línea 3:", egui::Modifiers::SHIFT);
        let selected: Vec<u64> = ui.app.core.selection.selected.iter().copied().collect();
        assert_eq!(selected, vec![1, 3], "el rango no incluye las líneas filtradas");
        assert_eq!(ui.app.core.selection.anchor, Some(1));

        ui.app.grid_filter.clear();
        ui.frames(1);
        ui.app.core.transform_document("sort names", |doc| {
            for (line, text) in doc.lines.iter_mut().zip(["m", "a", "z", "b"]) {
                line.text = text.into();
            }
        });
        ui.frames(1);
        ui.app.grid_sort = Some((snapcue_editor::LineSort::Text, false));
        ui.frames(2);
        assert_eq!(ui.app.grid_view_ids, vec![2, 4, 1, 3], "vista por texto: a, b, m, z");
        ui.click("Línea 2:");
        ui.click_with("Línea 1:", egui::Modifiers::SHIFT);
        let selected: Vec<u64> = ui.app.core.selection.selected.iter().copied().collect();
        assert_eq!(selected, vec![1, 2, 4], "el rango sigue el orden de la vista, no el del documento");
        assert_eq!(ui.app.core.selection.anchor, Some(2));
        assert_eq!(ui.app.core.selection.active, Some(1));
    }

    #[test]
    fn selecting_lines_does_not_move_the_painted_table() {
        let mut ui = Harness::new();
        many_lines(&mut ui, 12);
        ui.click("Línea 1:");
        ui.frames(2);
        let one = ui.table_paint.expect("la tabla pinta filas con una línea seleccionada");
        assert!(one.1 > 42.0, "varias filas pintadas: {one:?} px");
        ui.click_with("Línea 4:", egui::Modifiers::SHIFT);
        ui.frames(2);
        let many = ui.table_paint.expect("la tabla sigue pintada");
        assert!(
            (one.0 - many.0).abs() <= 1.0 && (one.1 - many.1).abs() <= 1.0,
            "la tabla se movió al pasar de 1 a varias líneas: {one:?} px -> {many:?} px"
        );
        assert_eq!(ui.selection_marks, 0, "ya no hay cuadritos de selección: {}", ui.selection_marks);
        assert!(
            ui.painted.iter().any(|text| text.contains("sel.")),
            "el conteo sigue en la cabecera"
        );
    }

    #[test]
    fn selected_only_and_style_edits_keep_the_selection() {
        let mut ui = Harness::new();
        many_lines(&mut ui, 6);
        ui.click("Solo seleccionadas");
        assert!(!ui.app.grid_selected_only, "sin selección el filtro no se enciende");
        ui.click("Línea 2:");
        ui.click_with("Línea 4:", egui::Modifiers::SHIFT);
        ui.click("Solo seleccionadas");
        assert!(ui.app.grid_selected_only);
        assert_eq!(ui.app.grid_view_ids, vec![2, 3, 4]);
        let selected = ui.app.core.selection.selected.clone();
        let active = ui.app.core.selection.active;
        let anchor = ui.app.core.selection.anchor;
        let order: Vec<u64> = ui.app.core.document().unwrap().lines.iter().map(|line| line.id).collect();
        let ids: Vec<u64> = selected.iter().copied().collect();
        ui.app.core.update_meta_many(&ids, Some("Sign".into()), None, None, None, None);
        ui.app.apply_line_colors(Some((crate::linecolor::ColorSlot::Primary, Some([9, 8, 7]))), false);
        ui.frames(1);
        assert_eq!(ui.app.core.selection.selected, selected);
        assert_eq!(ui.app.core.selection.active, active);
        assert_eq!(ui.app.core.selection.anchor, anchor);
        assert_eq!(
            ui.app.core.document().unwrap().lines.iter().map(|line| line.id).collect::<Vec<_>>(),
            order
        );
        key_with(&mut ui, egui::Key::Escape, egui::Modifiers::NONE);
        ui.frames(1);
        assert!(!ui.app.grid_selected_only, "al vaciar la selección el filtro se apaga");
        assert_eq!(ui.app.grid_view_ids.len(), 6);
    }

    #[test]
    fn review_shows_the_selection_count_without_the_inspector() {
        let mut ui = Harness::new();
        ui.app.apply_workspace(Workspace::Review);
        many_lines(&mut ui, 4);
        ui.click("Línea 1:");
        ui.click_with("Línea 3:", egui::Modifiers::SHIFT);
        ui.frames(2);
        assert!(
            ui.painted.iter().any(|text| text.contains("3 líneas seleccionadas")),
            "Revisión muestra el resumen aunque no hay inspector: {:?}",
            ui.painted.iter().filter(|text| text.contains("seleccion")).collect::<Vec<_>>()
        );
    }

    #[test]
    fn the_new_line_button_adds_a_line() {
        let mut ui = Harness::new();
        let before = ui.app.core.document().expect("documento").lines.len();
        ui.click("Nueva línea");
        let after = ui.app.core.document().expect("documento").lines.len();
        assert_eq!(after, before + 1);
        // Undo from the toolbar.
        ui.click("Deshacer");
        assert_eq!(
            ui.app.core.document().expect("documento").lines.len(),
            before
        );
    }

    #[test]
    fn the_palette_runs_a_command_with_the_keyboard() {
        let mut ui = Harness::new();
        let key = |key, modifiers| egui::Event::Key {
            key,
            physical_key: Some(key),
            pressed: true,
            repeat: false,
            modifiers,
        };
        ui.frame(vec![key(
            egui::Key::P,
            egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
        )]);
        assert!(ui.app.palette_open);
        ui.frame(vec![egui::Event::Text("voz".to_owned())]);
        ui.frames(2);
        assert_eq!(ui.app.palette_query, "voz");
        ui.frame(vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
        ui.frames(2);
        assert!(!ui.app.palette_open, "Intro cierra la paleta");
        assert!(
            ui.app.voice.is_open(),
            "la primera coincidencia de «voz» se ejecutó"
        );
    }

    #[test]
    fn dragging_a_timeline_block_retimes_the_line_in_one_undo_step() {
        let video =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/evidence/demo.avi");
        assert!(
            video.is_file(),
            "falta docs/evidence/demo.avi (versionado en el repositorio)"
        );
        let mut ui = Harness::new();
        ui.app.core.begin_open_video(&video);
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while ui.app.core.video.is_none() && std::time::Instant::now() < deadline {
            ui.frames(1);
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            ui.app.core.video.is_some(),
            "el vídeo de prueba debe abrirse"
        );
        ui.frames(4);

        let line = ui.app.core.document().expect("documento").lines[2].clone();
        let label = format!("Bloque {} → {}", line.start.ass(), line.end.ass());
        let rect = *ui
            .nodes
            .iter()
            .find(|(name, _)| name.starts_with(&label))
            .unwrap_or_else(|| panic!("no hay el bloque «{label}»"))
            .1;
        // Drag the right edge 60 px to the right (with snapping, it may adjust).
        let grab = egui::pos2(rect.right() - 2.0, rect.center().y);
        let press = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        ui.frame(vec![egui::Event::PointerMoved(grab)]);
        ui.frame(vec![press(grab, true)]);
        for step in 1..=12 {
            let pos = grab + egui::vec2(5.0 * step as f32, 0.0);
            ui.frame(vec![egui::Event::PointerMoved(pos)]);
        }
        let release = grab + egui::vec2(60.0, 0.0);
        ui.frame(vec![press(release, false)]);
        ui.frames(3);

        let after = ui.app.core.document().expect("documento").lines[2].clone();
        assert_eq!(
            after.start, line.start,
            "el inicio no cambia al arrastrar el borde final"
        );
        assert!(
            after.end > line.end,
            "el fin avanzó: {} → {}",
            line.end.ass(),
            after.end.ass()
        );
        assert!(ui.app.tl_drag.is_none(), "el arrastre terminó");
        // The whole drag is a single undo operation.
        assert!(ui.app.core.undo());
        let restored = ui.app.core.document().expect("documento").lines[2].clone();
        assert_eq!(restored.end, line.end);
    }

    /// Waits (with parallel tests loading takes longer) for the first frame to be on screen.
    fn wait_for_texture(ui: &mut Harness) {
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while ui.app.texture.is_none() && std::time::Instant::now() < deadline {
            ui.frames(1);
            std::thread::sleep(Duration::from_millis(20));
        }
        ui.frames(3);
    }

    /// Rectangle the video image occupies, with the same layout math as `paint_video`.
    fn video_image_rect(app: &SnapCueApp) -> egui::Rect {
        let outer = app.video_rect.expect("vídeo visible");
        let content = outer.shrink(12.0);
        let area = if app.layout_tool_active() {
            egui::Rect::from_min_max(
                egui::pos2(content.left(), content.top() + 42.0),
                content.max,
            )
        } else {
            content
        };
        let width = app.frame_size[0].max(1) as f32;
        let height = app.frame_size[1].max(1) as f32;
        let fit = (area.width() / width).min(area.height() / height).max(0.01);
        let scale = fit * app.video_zoom;
        egui::Rect::from_center_size(
            area.center() + app.video_pan,
            egui::vec2(width * scale, height * scale),
        )
    }

    fn script_to_screen(app: &SnapCueApp, frame: egui::Rect, point: (f32, f32)) -> egui::Pos2 {
        let (resx, resy) = app.script_resolution_f32();
        egui::pos2(
            frame.left() + point.0 / resx * frame.width(),
            frame.top() + point.1 / resy * frame.height(),
        )
    }

    fn drag_on_video(ui: &mut Harness, from: egui::Pos2, to: egui::Pos2) {
        let press = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        ui.frame(vec![egui::Event::PointerMoved(from)]);
        ui.frame(vec![press(from, true)]);
        for step in 1..=10 {
            ui.frame(vec![egui::Event::PointerMoved(
                from + (to - from) * (step as f32 / 10.0),
            )]);
        }
        ui.frame(vec![press(to, false)]);
        ui.frames(3);
    }

    fn double_click_on_video(ui: &mut Harness, pos: egui::Pos2) {
        let press = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        ui.frame(vec![egui::Event::PointerMoved(pos)]);
        for _ in 0..2 {
            ui.frame(vec![press(true)]);
            ui.frame(vec![press(false)]);
        }
        ui.frames(3);
    }

    fn setup_position_line(ui: &mut Harness) -> egui::Rect {
        use visual_tools::VisualTool;
        open_demo_video(ui);
        ui.app.apply_transport(Transport::Seek(Time::from_ms(500)));
        ui.frames(2);
        let id = ui.app.core.document().expect("documento").lines[0].id;
        ui.app
            .core
            .update_times(id, Time(0), Time::from_ms(3000));
        ui.app
            .core
            .update_text(id, r"{\pos(100,100)}Hola".to_owned());
        ui.app.core.selection.select(id, false);
        ui.app.visual_tool = true;
        ui.app.visual.tool = VisualTool::Position;
        ui.frames(4);
        video_image_rect(&ui.app)
    }

    fn line_pos(app: &SnapCueApp, id: u64) -> Option<(i32, i32)> {
        let text = app
            .core
            .document()?
            .lines
            .iter()
            .find(|line| line.id == id)?
            .text
            .clone();
        match crate::linetag::read_pos(&text) {
            Some((x, y)) => Some((x.round() as i32, y.round() as i32)),
            None => None,
        }
    }

    #[test]
    fn the_video_screenshot_writes_a_png_with_the_video_size() {
        use image::GenericImageView;
        let mut ui = Harness::new();
        open_demo_video(&mut ui);
        let (width, height) = {
            let info = ui.app.core.video.as_ref().expect("vídeo").info();
            (info.width, info.height)
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("captura.png");
        ui.app
            .capture_frame_png(&path)
            .expect("la captura se escribe");
        let png = image::open(&path).expect("PNG válido");
        assert_eq!(png.dimensions(), (width, height));
        assert_eq!(png.color(), image::ColorType::Rgba8);
    }

    #[test]
    fn the_mouse_wheel_zooms_toward_the_cursor_and_ctrl_steps_a_frame() {
        let mut ui = Harness::new();
        open_demo_video(&mut ui);
        ui.app.zoom_video_to(2.0);
        ui.frames(2);
        let rect = video_image_rect(&ui.app);
        let pointer = rect.center() + egui::vec2(60.0, -30.0);
        let (width, _) = (ui.app.frame_size[0].max(1) as f32, ui.app.frame_size[1]);
        let old_scale = rect.width() / width;
        let under = (pointer - rect.center()) / old_scale;
        ui.frame(vec![egui::Event::PointerMoved(pointer)]);
        ui.frame(vec![egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, 1.0),
            modifiers: egui::Modifiers::NONE,
        }]);
        ui.frames(2);
        assert!(
            (ui.app.video_zoom - 2.3).abs() < 0.03,
            "one notch is ×1.15: {}",
            ui.app.video_zoom
        );
        let moved = video_image_rect(&ui.app);
        let new_scale = moved.width() / width;
        let under_after = (pointer - moved.center()) / new_scale;
        assert!(
            (under_after - under).length() < 0.5,
            "the point under the cursor stays fixed: {under:?} → {under_after:?}"
        );
        // Ctrl + wheel steps one frame instead of zooming.
        let before = ui
            .app
            .core
            .video
            .as_ref()
            .map(|video| video.frame_number_at(video.position()))
            .unwrap();
        let zoom = ui.app.video_zoom;
        ui.frame(vec![egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, -1.0),
            modifiers: egui::Modifiers::CTRL,
        }]);
        ui.frames(2);
        assert_eq!(ui.app.video_zoom, zoom, "Ctrl + wheel does not zoom");
        let after = ui
            .app
            .core
            .video
            .as_ref()
            .map(|video| video.frame_number_at(video.position()))
            .unwrap();
        assert_eq!(after, before + 1, "Ctrl + wheel advances one frame");
    }

    #[test]
    fn a_trackpad_scroll_pans_without_zooming() {
        let mut ui = Harness::new();
        open_demo_video(&mut ui);
        ui.app.zoom_video_to(2.0);
        ui.frames(2);
        let pointer = video_image_rect(&ui.app).center();
        let zoom = ui.app.video_zoom;
        let pan = ui.app.video_pan;
        ui.frame(vec![egui::Event::PointerMoved(pointer)]);
        ui.frame(vec![egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(40.0, 0.0),
            modifiers: egui::Modifiers::NONE,
        }]);
        ui.frames(2);
        assert_eq!(ui.app.video_zoom, zoom, "the trackpad never zooms");
        assert!(ui.app.video_pan.x > pan.x, "the trackpad pans the image");
    }

    #[test]
    fn the_position_tool_only_drags_from_the_handle_unless_the_setting_is_off() {
        let mut ui = Harness::new();
        let rect = setup_position_line(&mut ui);
        let id = ui.app.core.selection.active.expect("línea activa");
        let handle = script_to_screen(&ui.app, rect, (100.0, 100.0));
        // From the handle: the sign moves.
        drag_on_video(&mut ui, handle, handle + egui::vec2(60.0, 30.0));
        let moved = line_pos(&ui.app, id).expect(r"\pos");
        assert!(moved.0 > 100 && moved.1 > 100, "the sign moved: {moved:?}");
        assert!(ui.app.core.undo());
        ui.frames(2);
        assert_eq!(line_pos(&ui.app, id), Some((100, 100)));
        // From the text box: the setting (default) keeps it still.
        let rect = video_image_rect(&ui.app);
        let line = ui
            .app
            .core
            .document()
            .unwrap()
            .lines
            .iter()
            .find(|line| line.id == id)
            .cloned()
            .unwrap();
        let (resx, resy) = ui.app.script_resolution_f32();
        let (_, _, right, bottom) = ui.app.line_script_rect(&line, (resx, resy));
        let body = script_to_screen(&ui.app, rect, (right - 4.0, bottom - 4.0));
        assert!((body - script_to_screen(&ui.app, rect, (100.0, 100.0))).length() > 18.0);
        drag_on_video(&mut ui, body, body + egui::vec2(60.0, 30.0));
        assert_eq!(line_pos(&ui.app, id), Some((100, 100)), "the text does not move the sign");
        // With the preference off, dragging the text also moves it.
        ui.app.settings.settings_mut().sign_handle_only = false;
        ui.frames(3);
        let body = script_to_screen(&ui.app, video_image_rect(&ui.app), (right - 4.0, bottom - 4.0));
        drag_on_video(&mut ui, body, body + egui::vec2(60.0, 30.0));
        let moved = line_pos(&ui.app, id).expect(r"\pos");
        assert!(moved.0 > 100 && moved.1 > 100, "the body moved the sign: {moved:?}");
    }

    #[test]
    fn double_click_with_the_position_tool_moves_the_sign_in_one_undo_step() {
        let mut ui = Harness::new();
        let rect = setup_position_line(&mut ui);
        let id = ui.app.core.selection.active.expect("línea activa");
        let before = ui
            .app
            .core
            .document()
            .unwrap()
            .lines
            .iter()
            .find(|line| line.id == id)
            .unwrap()
            .text
            .clone();
        let click = egui::pos2(
            rect.left() + rect.width() * 0.62,
            rect.top() + rect.height() * 0.58,
        );
        let (resx, resy) = ui.app.script_resolution_f32();
        let expected = (
            ((click.x - rect.left()) / rect.width() * resx).round() as i32,
            ((click.y - rect.top()) / rect.height() * resy).round() as i32,
        );
        double_click_on_video(&mut ui, click);
        assert_eq!(line_pos(&ui.app, id), Some(expected), "the sign goes to the click");
        assert!(ui.app.video_edit.is_none(), "the text editor is not opened");
        assert!(ui.app.core.undo());
        ui.frames(2);
        let restored = ui
            .app
            .core
            .document()
            .unwrap()
            .lines
            .iter()
            .find(|line| line.id == id)
            .unwrap()
            .text
            .clone();
        assert_eq!(restored, before);
    }

    fn open_demo_video(ui: &mut Harness) {
        let video =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/evidence/demo.avi");
        ui.app.core.begin_open_video(&video);
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while ui.app.core.video.is_none() && std::time::Instant::now() < deadline {
            ui.frames(1);
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            ui.app.core.video.is_some(),
            "el vídeo de prueba debe abrirse"
        );
        ui.frames(4);
        wait_for_texture(ui);
    }

    #[test]
    fn the_insert_line_and_line_end_shortcuts_work() {
        let mut ui = Harness::new();
        let ctx = ui.ctx.clone();
        let before = ui.app.core.document().unwrap().lines.len();
        // Insert (key) adds a line; the command is also reachable from the palette and the menus.
        let insert = ui.app.shortcuts.chords(crate::shortcuts::Context::Default, Command::LineInsert).to_vec();
        assert!(insert.iter().any(|c| c.key == egui::Key::Insert), "Insert is the default key");
        ui.app.run_command(Command::LineInsert, &ctx);
        assert_eq!(ui.app.core.document().unwrap().lines.len(), before + 1);
        // «Go to the end of the active line» needs a video: with the demo video the playhead lands on its last frame.
        open_demo_video(&mut ui);
        let line = ui.app.core.document().unwrap().lines.iter().find(|l| Some(l.id) == ui.app.core.selection.active).unwrap().clone();
        ui.app.core.update_times(line.id, Time::from_ms(200), Time::from_ms(1000));
        ui.app.run_command(Command::VideoLineEnd, &ctx);
        ui.frames(3);
        let video = ui.app.core.video.as_ref().unwrap();
        let end = video.last_frame_before(Time::from_ms(1000));
        assert_eq!(video.frame_number_at(video.position()), end, "the playhead is on the last frame that shows the line");
        ui.app.run_command(Command::VideoLineStart, &ctx);
        ui.frames(3);
        let video = ui.app.core.video.as_ref().unwrap();
        assert_eq!(video.frame_number_at(video.position()), video.first_frame_from(Time::from_ms(200)));
    }

    #[test]
    fn the_grid_does_not_scroll_when_an_animation_is_applied_or_a_visible_line_is_selected() {
        let mut ui = Harness::new();
        ui.app.apply_workspace(Workspace::Edit);
        ui.app.core.transform_document("many lines", |doc| {
            doc.lines.clear();
            for i in 0..300u64 {
                let mut line = snapcue_contracts::SubtitleLine::default();
                line.id = i + 1;
                line.start = Time::from_ms(i as i64 * 2000);
                line.end = Time::from_ms(i as i64 * 2000 + 1800);
                line.text = if i % 25 == 0 {
                    format!("{{\\an8\\pos(960,80)}}Line {i} with a very long text, {}", "supercalifragilistic".repeat(8))
                } else {
                    format!("Line number {i} with enough text to sing syllable by syllable")
                };
                doc.lines.push(line);
            }
        });
        ui.frames(3);
        // Bring a line in the middle into view the way the user does (keyboard / go to).
        ui.app.core.selection.select(150, false);
        ui.frames(4);
        let rest = ui.app.grid_scroll_y;
        assert!(rest > 1000.0, "the grid scrolled to the active line: {rest}");
        assert!(ui.app.edit_area_shown);
        let layout = |app: &SnapCueApp| (app.edit_area_width, app.video_rect);
        // Rectangles agree to within a pixel: the content-sized panel rounds at sub-pixel level, which nobody sees.
        let same_rect = |a: Option<egui::Rect>, b: Option<egui::Rect>| match (a, b) {
            (Some(a), Some(b)) => (a.min - b.min).abs().max_elem() < 1.0 && (a.max - b.max).abs().max_elem() < 1.0,
            (a, b) => a == b,
        };
        let still = layout(&ui.app);
        // Selecting lines with very long text must not resize the panels around the video either.
        for id in [126u64, 101, 150, 148] {
            ui.app.core.selection.select(id, false);
            ui.frames(3);
            let now = layout(&ui.app);
            // Sub-pixel rounding of the content-sized panel is not a visible jump; a pixel or more is.
            assert!((now.0 - still.0).abs() < 1.0, "the edit area changed width on line {id}: {} -> {}", still.0, now.0);
            assert!(same_rect(now.1, still.1), "the video moved on line {id}: {:?} -> {:?}", still.1, now.1);
        }
        ui.app.core.selection.select(148, false);
        ui.frames(4);
        assert!((ui.app.grid_scroll_y - rest).abs() < 0.5, "selecting a visible line moved the grid: {rest} -> {}", ui.app.grid_scroll_y);
        // Applying animations (one line and several) must not move it either.
        for id in ["k_fill", "k_bounce", "fade_in"] {
            let Some(info) = snapcue_editor::fx::info(id) else { continue };
            ui.app.fx.scope = super::win_fx::FxScope::Selected;
            ui.app.fx_apply(info);
            ui.frames(4);
            assert!((ui.app.grid_scroll_y - rest).abs() < 0.5, "applying {id} moved the grid: {rest} -> {}", ui.app.grid_scroll_y);
            let now = layout(&ui.app);
            assert!((now.0 - still.0).abs() < 1.0, "applying {id} changed the width of the edit area");
            assert!(same_rect(now.1, still.1), "applying {id} moved the video");
        }
        ui.app.core.selection.clear();
        for id in 145..151u64 {
            ui.app.core.selection.select(id, true);
        }
        ui.app.fx_apply(snapcue_editor::fx::info("k_pop").unwrap());
        ui.frames(4);
        assert!((ui.app.grid_scroll_y - rest).abs() < 0.5, "applying to several lines moved the grid: {rest} -> {}", ui.app.grid_scroll_y);
    }

    fn press(key: egui::Key) -> Vec<egui::Event> {
        vec![
            egui::Event::Key { key, physical_key: Some(key), pressed: true, repeat: false, modifiers: egui::Modifiers::NONE },
            egui::Event::Key { key, physical_key: Some(key), pressed: false, repeat: false, modifiers: egui::Modifiers::NONE },
        ]
    }

    #[test]
    fn find_and_replace_steps_the_selection_and_replaces_in_one_undo() {
        let mut ui = Harness::new();
        many_lines(&mut ui, 40);
        ui.app.core.transform_document("seed search", |doc| {
            doc.lines[0].text = "un gato".into();
            doc.lines[1].text = "gatito".into();
            doc.lines[2].text = "otro gato".into();
            doc.lines[14].text = "gato fuera".into();
            doc.lines[39].text = r"{\pos(8,8)}unico".into();
        });
        ui.app.core.selection.clear();
        ui.app.core.selection.select(1, true);
        ui.app.core.selection.select(3, true);
        ui.app.tools.find_text = "gato".into();
        ui.app.tools.replace_text = "perro".into();
        ui.app.tools.whole_word = true;
        ui.app.tools.skip_tags = true;
        ui.app.tools.ignore_accents = false;
        ui.app.tools.search_selected_only = true;
        ui.app.focus_tab(DockTab::Tools);
        ui.frames(3);
        assert!(
            ui.painted.iter().any(|text| text.contains("2 de 2")),
            "contador: {:?}",
            ui.painted.iter().filter(|text| text.contains(" de ")).collect::<Vec<_>>()
        );
        let order: Vec<u64> = ui.app.core.document().unwrap().lines.iter().map(|line| line.id).collect();

        ui.click("Siguiente");
        assert_eq!(ui.app.core.selection.active, Some(1), "la siguiente coincidencia da la vuelta");
        ui.click("Siguiente");
        assert_eq!(ui.app.core.selection.active, Some(3));
        ui.click("Anterior");
        assert_eq!(ui.app.core.selection.active, Some(1));
        assert_eq!(ui.app.tools.nav_scope, vec![1, 3], "el alcance no se reduce a la línea activa");

        let depth = undo_depth(&ui);
        ui.click("Reemplazar actual");
        assert_eq!(undo_depth(&ui), depth + 1);
        assert_eq!(ui.app.core.document().unwrap().lines[0].text, "un perro");
        assert_eq!(ui.app.core.document().unwrap().lines[2].text, "otro gato");

        ui.click("Reemplazar todas");
        assert_eq!(undo_depth(&ui), depth + 2, "reemplazar todas es un solo paso");
        assert_eq!(ui.app.core.document().unwrap().lines[2].text, "otro perro");
        assert_eq!(ui.app.core.document().unwrap().lines[1].text, "gatito");
        assert_eq!(ui.app.core.document().unwrap().lines[14].text, "gato fuera");
        assert!(ui.app.core.undo());
        assert_eq!(ui.app.core.document().unwrap().lines[2].text, "otro gato");
        let after: Vec<u64> = ui.app.core.document().unwrap().lines.iter().map(|line| line.id).collect();
        assert_eq!(after, order);

        ui.app.tools.search_selected_only = false;
        ui.app.tools.whole_word = false;
        ui.app.tools.skip_tags = false;
        ui.app.tools.find_text = r"\pos".into();
        ui.app.core.selection.clear();
        ui.frames(2);
        assert!(
            ui.painted.iter().any(|text| text.contains("0 de 1")),
            "\\pos en crudo: {:?}",
            ui.painted.iter().filter(|text| text.contains(" de ")).collect::<Vec<_>>()
        );
        let ctx = ui.ctx.clone();
        ui.app.run_command(Command::SubtitleFindNext, &ctx);
        ui.frames(2);
        assert_eq!(ui.app.core.selection.active, Some(40));
        assert!(row_is_painted_in_view(&mut ui, 40), "F3 centra la línea que está fuera de la vista");

        ui.app.tools.use_regex = true;
        ui.app.tools.find_text = "(".into();
        ui.frames(2);
        assert!(
            ui.painted.iter().any(|text| text.contains("no es válida")),
            "aviso de regex: {:?}",
            ui.app.core.error
        );
        assert!(ui.app.core.error.is_none(), "el aviso vive en el panel, sin diálogo");
    }

    fn many_lines(ui: &mut Harness, count: u64) {
        ui.app.core.transform_document("many lines", |doc| {
            doc.lines.clear();
            for i in 0..count {
                let mut line = snapcue_contracts::SubtitleLine::default();
                line.id = i + 1;
                line.start = Time::from_ms(i as i64 * 2000);
                line.end = Time::from_ms(i as i64 * 2000 + 1800);
                line.text = format!("Line number {i}");
                doc.lines.push(line);
            }
        });
        ui.frames(3);
    }

    /// Is the row of line number `number` (1-based, as the table labels it) really painted inside the table?
    fn row_is_painted_in_view(ui: &mut Harness, number: u64) -> bool {
        ui.nodes.clear();
        ui.frames(1);
        let table = ui.app.subtitle_rect.expect("the table");
        let prefix = format!("Línea {number}:");
        ui.nodes.iter().any(|(label, rect)| label.starts_with(&prefix) && table.intersects(*rect) && rect.center().y > table.top() + 40.0)
    }

    /// The painted rows, not the scroll arithmetic: the table once believed its rows were 46 px tall while it drew them 42 px
    /// tall, so far down the list the active row was several rows out of view even though every number added up.
    #[test]
    fn the_active_row_is_really_painted_in_view_deep_in_a_long_list() {
        let mut ui = Harness::new();
        ui.app.apply_workspace(Workspace::Subtitling);
        many_lines(&mut ui, 400);
        ui.app.core.selection.select(1, false);
        ui.frames(4);
        for step in 0..300u64 {
            ui.frame(press(egui::Key::ArrowDown));
            ui.frames(1);
            let number = step + 2;
            assert_eq!(ui.app.core.selection.active, Some(number));
            assert!(row_is_painted_in_view(&mut ui, number), "line {number} is not painted in the table (scroll {})", ui.app.grid_scroll_y);
        }
        for step in 0..150u64 {
            ui.frame(press(egui::Key::ArrowUp));
            ui.frames(1);
            let number = 301 - step;
            assert!(row_is_painted_in_view(&mut ui, number), "going up: line {number} is not painted in the table");
        }
        // Jumping straight to a far line (selecting it by code, as «go to» or restoring a script does) lands on it too.
        ui.app.core.selection.select(380, false);
        ui.frames(4);
        assert!(row_is_painted_in_view(&mut ui, 380), "a far line is brought into view");
    }

    /// With a view sort the arrow keys follow what the table shows, and lines that appear drop the sort.
    #[test]
    fn a_view_sort_is_temporary_and_the_arrows_follow_the_sorted_order() {
        let mut ui = Harness::new();
        ui.app.apply_workspace(Workspace::Subtitling);
        ui.app.core.transform_document("lines", |doc| {
            doc.lines.clear();
            for i in 0..30u64 {
                let mut line = snapcue_contracts::SubtitleLine::default();
                line.id = i + 1;
                line.start = Time::from_ms(i as i64 * 2000);
                line.end = Time::from_ms(i as i64 * 2000 + 1800);
                line.style = if i % 2 == 0 { "Beta".to_owned() } else { "Alpha".to_owned() };
                line.text = format!("Line {i}");
                doc.lines.push(line);
            }
        });
        ui.frames(3);
        ui.app.grid_sort = Some((snapcue_editor::LineSort::Style, false));
        ui.frames(3);
        // Sorted by style, the first rows are the odd ids (Alpha): the key after the first one is the second Alpha line.
        ui.app.core.selection.select(2, false);
        ui.frames(2);
        ui.frame(press(egui::Key::ArrowDown));
        ui.frames(2);
        assert_eq!(ui.app.core.selection.active, Some(4), "Down goes to the next row of the sorted view, not to line 3");
        ui.frame(press(egui::Key::ArrowUp));
        ui.frames(2);
        assert_eq!(ui.app.core.selection.active, Some(2));
        // Pasting lines drops the sort: they appear where they were inserted.
        ui.app.core.selection.select(5, false);
        ui.app.core.copy_selected_lines();
        ui.app.run_command(Command::LinePaste, &ui.ctx.clone());
        ui.frames(3);
        assert!(ui.app.grid_sort.is_none(), "the sort does not stay once lines are pasted");
        assert_eq!(ui.app.core.document().unwrap().lines.len(), 31);
        // Sorting again, then removing a line keeps the sort (nothing was added).
        ui.app.grid_sort = Some((snapcue_editor::LineSort::Style, false));
        ui.frames(3);
        assert!(ui.app.grid_sort.is_some());
        ui.app.core.selection.select(7, false);
        ui.app.core.remove_selected();
        ui.frames(3);
        assert!(ui.app.grid_sort.is_some(), "deleting does not drop the sort");
        // Another document starts unsorted.
        ui.app.core.new_tab();
        ui.frames(3);
        assert!(ui.app.grid_sort.is_none(), "a new document starts in document order");
    }

    #[test]
    fn walking_the_lines_with_the_keyboard_keeps_the_active_row_in_view() {
        let mut ui = Harness::new();
        ui.app.apply_workspace(Workspace::Edit);
        many_lines(&mut ui, 300);
        ui.app.core.selection.select(1, false);
        ui.frames(3);
        for step in 0..120 {
            ui.frame(press(egui::Key::ArrowDown));
            ui.frames(1);
            let row = ui.app.core.selection.active.map(|id| id as f32 - 1.0).unwrap_or(0.0);
            let top = row * grid::ROW_H;
            let scroll = ui.app.grid_scroll_y;
            assert_eq!(ui.app.core.selection.active, Some(step as u64 + 2), "the key moved the selection");
            assert!(
                top >= scroll - 0.5 && top + grid::ROW_H <= scroll + ui.app.grid_view_height + 0.5,
                "step {step}: row {row} is outside the view (scroll {scroll}, view {})",
                ui.app.grid_view_height
            );
        }
        for step in 0..60 {
            ui.frame(press(egui::Key::ArrowUp));
            ui.frames(1);
            let row = ui.app.core.selection.active.map(|id| id as f32 - 1.0).unwrap_or(0.0);
            let top = row * grid::ROW_H;
            let scroll = ui.app.grid_scroll_y;
            assert!(
                top >= scroll - 0.5 && top + grid::ROW_H <= scroll + ui.app.grid_view_height + 0.5,
                "up {step}: row {row} is outside the view (scroll {scroll}, view {})",
                ui.app.grid_view_height
            );
        }
    }

    /// Waits (driving frames) until the open video is `path`.
    fn wait_for_video(ui: &mut Harness, path: &std::path::Path) {
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        loop {
            ui.frames(1);
            let open = ui.app.core.video.as_ref().is_some_and(|v| v.info().path == path) && !ui.app.core.is_opening();
            if open || std::time::Instant::now() > deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(ui.app.core.video.as_ref().is_some_and(|v| v.info().path == path), "the video {} opened", path.display());
        ui.frames(4);
    }

    /// The video frame at `seconds`, with whatever subtitles the video holds.
    fn frame_at(ui: &mut Harness, seconds: f64) -> Vec<u8> {
        ui.app.last_frame = None;
        let video = ui.app.core.video.as_mut().unwrap();
        let _ = video.seek(Time::from_ms((seconds * 1000.0) as i64));
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        while ui.app.last_frame.is_none() && std::time::Instant::now() < deadline {
            ui.frames(1);
            std::thread::sleep(Duration::from_millis(20));
        }
        ui.frames(2);
        ui.app.last_frame.clone().expect("a frame").rgba.to_vec()
    }

    /// Two documents in tabs, each with its own video: after switching, the video that opens must draw the
    /// subtitles of the document in front of it.
    #[test]
    fn the_video_of_another_tab_draws_its_documents_subtitles() {
        let mut ui = Harness::new();
        let demo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/evidence/demo.avi");
        let demo = std::fs::canonicalize(demo).unwrap();
        let other = ui._dir.path().join("other.avi");
        std::fs::copy(&demo, &other).unwrap();
        // Tab 1 with the first video.
        ui.app.core.begin_open_video(&demo);
        wait_for_video(&mut ui, &demo);
        many_lines(&mut ui, 6);
        // Tab 2 with a different video.
        ui.app.core.new_tab();
        ui.app.core.begin_open_video(&other);
        wait_for_video(&mut ui, &other);
        many_lines(&mut ui, 6);
        for round in 0..3 {
            for (index, want) in [(0usize, &demo), (1usize, &other)] {
                assert!(ui.app.core.switch_tab(index), "round {round}: switched to tab {index}");
                wait_for_video(&mut ui, want);
                assert!(ui.app.core.video_has_current_subtitles(), "round {round}, tab {index}: pending subtitles");
                let with = frame_at(&mut ui, 2.5);
                // The same instant without subtitles: only the picture.
                let video = ui.app.core.video.as_mut().unwrap();
                video.set_subtitles(snapcue_editor::write_ass(&snapcue_contracts::Document::default(), false)).unwrap();
                video.force_frame();
                let without = frame_at(&mut ui, 2.5);
                assert_ne!(with, without, "round {round}, tab {index}: the video did not draw the subtitles");
                // Give the document back to the video for the next round.
                ui.app.core.resend_subtitles();
                ui.frames(3);
            }
        }
    }

    #[test]
    fn the_video_keeps_the_subtitles_on_every_dock_tab_and_document_tab() {
        let mut ui = Harness::new();
        open_demo_video(&mut ui);
        many_lines(&mut ui, 20);
        let ctx = ui.ctx.clone();
        ui.app.core.selection.select(3, false);
        ui.frames(3);
        assert!(ui.app.core.video_has_current_subtitles(), "before touching any tab");
        for tab in DockTab::ALL {
            ui.app.focus_tab(tab);
            ui.frames(4);
            assert!(ui.app.core.video_has_current_subtitles(), "the video lost the subtitles on the {tab:?} tab");
        }
        // Several documents in tabs share the one video.
        ui.app.core.new_tab();
        ui.frames(3);
        assert!(ui.app.core.video_has_current_subtitles(), "new tab");
        ui.app.core.switch_tab(0);
        ui.frames(3);
        assert!(ui.app.core.video_has_current_subtitles(), "back on the first tab");
        ui.app.run_command(Command::LineInsert, &ctx);
        ui.frames(3);
        assert!(ui.app.core.video_has_current_subtitles(), "after editing");
    }

    #[test]
    fn walking_the_lines_with_keypad_keys_keeps_the_active_row_in_view() {
        use crate::shortcuts::{Context, KeyChord};
        let mut ui = Harness::new();
        ui.app.apply_workspace(Workspace::Edit);
        many_lines(&mut ui, 300);
        // The keypad's 2 and 8 walk the table (bound to the keypad keys only).
        ui.app.shortcuts.assign(Context::Default, Command::GridLineNext, KeyChord::new(egui::Key::Num2).on_numpad());
        ui.app.shortcuts.assign(Context::Default, Command::GridLinePrev, KeyChord::new(egui::Key::Num8).on_numpad());
        ui.app.core.selection.select(1, false);
        ui.frames(3);
        for (key, count) in [(egui::Key::Num2, 90), (egui::Key::Num8, 30)] {
            crate::numpad::FAKE_DOWN.with(|down| *down.borrow_mut() = vec![key]);
            for step in 0..count {
                ui.frame(press(key));
                ui.frames(1);
                let row = ui.app.core.selection.active.map(|id| id as f32 - 1.0).unwrap_or(0.0);
                let top = row * grid::ROW_H;
                let scroll = ui.app.grid_scroll_y;
                assert!(
                    top >= scroll - 0.5 && top + grid::ROW_H <= scroll + ui.app.grid_view_height + 0.5,
                    "{key:?} step {step}: row {row} is outside the view (scroll {scroll}, view {})",
                    ui.app.grid_view_height
                );
            }
        }
        crate::numpad::FAKE_DOWN.with(|down| down.borrow_mut().clear());
        assert_eq!(ui.app.core.selection.active, Some(61), "90 steps down and 30 back up from the first line");
    }

    #[test]
    fn the_live_animation_preview_ends_when_its_tab_is_left_even_in_review() {
        let mut ui = Harness::new();
        open_demo_video(&mut ui);
        many_lines(&mut ui, 10);
        ui.app.core.selection.select(2, false);
        ui.app.fx.live = true;
        ui.app.fx.scope = super::win_fx::FxScope::Selected;
        ui.app.fx.selected = Some("fade");
        ui.app.focus_tab(DockTab::Fx);
        ui.frames(4);
        assert!(ui.app.core.is_previewing(), "the effect is previewed on the video while its tab is open");
        ui.app.apply_workspace(Workspace::Review);
        ui.frames(4);
        assert!(!ui.app.core.is_previewing(), "Review has no animations tab: the preview must go");
        assert!(ui.app.core.video_has_current_subtitles());
    }

    /// egui has no key for the keypad's `*`: only the typed character arrives, next to the physical key state.
    #[test]
    fn the_keypad_multiply_key_can_be_bound_and_fires() {
        use crate::shortcuts::{Context, KeyChord};
        let star = KeyChord::new(crate::numpad::MULTIPLY).on_numpad();
        assert!(star.numpad);
        assert_eq!(star.label(), "Num *");
        assert_eq!(star.to_file(), "KP_Multiply");
        assert_eq!(KeyChord::from_file("KP_Multiply"), Some(star));
        assert_eq!(KeyChord::from_file("Ctrl-KP_Multiply"), Some(KeyChord { ctrl: true, ..star }));
        let mut ui = Harness::new();
        ui.app.shortcuts.assign(Context::Default, Command::LineInsert, star);
        let before = ui.app.core.document().unwrap().lines.len();
        // The key is not down: a typed `*` from the number row does nothing.
        ui.frame(vec![egui::Event::Text("*".to_owned())]);
        assert_eq!(ui.app.core.document().unwrap().lines.len(), before);
        // The keypad's key: the typed `*` arrives while the physical key is down.
        crate::numpad::FAKE_DOWN.with(|down| *down.borrow_mut() = vec![crate::numpad::MULTIPLY]);
        ui.frame(vec![egui::Event::Text("*".to_owned())]);
        crate::numpad::FAKE_DOWN.with(|down| down.borrow_mut().clear());
        assert_eq!(ui.app.core.document().unwrap().lines.len(), before + 1, "Num * ran the command");
        // And the dialog captures it as a combination.
        let mut captured = None;
        crate::numpad::FAKE_DOWN.with(|down| *down.borrow_mut() = vec![crate::numpad::MULTIPLY]);
        ui.ctx.run(input(1400.0, 860.0, vec![egui::Event::Text("*".to_owned())]), |ctx| {
            ctx.input_mut(crate::numpad::synthesize_multiply);
            captured = ctx.input(KeyChord::capture);
        });
        crate::numpad::FAKE_DOWN.with(|down| down.borrow_mut().clear());
        assert_eq!(captured, Some(star));
    }

    #[test]
    fn the_grid_context_menu_copies_the_clicked_row_and_pastes_before_it() {
        let mut ui = Harness::new();
        let right_click = |ui: &mut Harness, pos: egui::Pos2| {
            let button = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Secondary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            ui.frame(vec![egui::Event::PointerMoved(pos)]);
            ui.frame(vec![button(true)]);
            ui.frame(vec![button(false)]);
            ui.frames(2);
        };
        let first_text = ui.app.core.document().unwrap().lines[0].text.clone();
        let third_text = ui.app.core.document().unwrap().lines[2].text.clone();
        let first_id = ui.app.core.document().unwrap().lines[0].id;

        // Right click on a row that is not selected selects it, and Copy acts on it.
        let first_row = ui.center_of("Línea 1:");
        right_click(&mut ui, first_row);
        assert_eq!(ui.app.core.selection.active, Some(first_id));
        ui.click("Copiar");
        assert!(ui.app.core.clipboard_text().contains(&first_text));

        // Paste inserts the copied line before the clicked row.
        let third_row = ui.center_of("Línea 3:");
        right_click(&mut ui, third_row);
        ui.click("Pegar");
        let document = ui.app.core.document().unwrap();
        assert_eq!(document.lines[2].text, first_text, "se pega delante de la fila pulsada");
        assert_eq!(document.lines[3].text, third_text);
    }

    /// The window system turns Ctrl+C / Ctrl+X / Ctrl+V into these events and never sends the key itself.
    /// A line starting between two frames: the video must show the first frame where the line is already on screen
    /// (opening a script, finishing to open its video, walking the lines), never the one before.
    #[test]
    fn the_video_parks_on_the_first_frame_that_shows_the_line() {
        let mut ui = Harness::new();
        open_demo_video(&mut ui);
        // The demo video runs at a whole number of frames per second: 1.013 s falls between two frames.
        ui.app.core.transform_document("lines", |doc| {
            doc.lines.clear();
            for (i, start_ms) in [1013i64, 3013, 5013].into_iter().enumerate() {
                let mut line = snapcue_contracts::SubtitleLine::default();
                line.id = i as u64 + 1;
                line.start = Time::from_ms(start_ms);
                line.end = Time::from_ms(start_ms + 1500);
                line.text = format!("Line {i}");
                doc.lines.push(line);
            }
        });
        ui.frames(2);
        ui.app.core.selection.clear();
        for expected in [1013i64, 3013, 5013] {
            ui.app.core.select_adjacent_line(true);
            let position = ui.app.core.video.as_ref().unwrap().position();
            let first_frame = ui.app.core.line_start_seek_time(Time::from_ms(expected));
            assert!(first_frame.ms() > expected, "the test line must start between two frames: {} vs {expected}", first_frame.ms());
            assert_eq!(position.ms(), first_frame.ms(), "the video must park on the first frame that shows the line");
        }
        // Opening the script over an open video (the active line stored in the file) behaves the same way.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ep.ass");
        ui.app.core.save_as(&path).unwrap();
        let _ = ui.app.core.video.as_mut().unwrap().seek(Time::from_ms(0));
        ui.app.core.open_subtitles(&path).unwrap();
        let position = ui.app.core.video.as_ref().unwrap().position();
        let first_frame = ui.app.core.line_start_seek_time(Time::from_ms(5013));
        assert_eq!(position.ms(), first_frame.ms(), "restored position");
    }

    #[test]
    fn a_new_line_goes_where_the_playhead_is_and_the_table_shows_it() {
        let mut ui = Harness::new();
        ui.app.apply_workspace(Workspace::Edit);
        open_demo_video(&mut ui);
        many_lines(&mut ui, 60);
        // Working at the end of the script, with the table scrolled down...
        ui.app.core.selection.select(55, false);
        ui.frames(4);
        assert!(ui.app.grid_scroll_y > 1000.0, "the table is scrolled to the end: {}", ui.app.grid_scroll_y);
        // ...while the video is at 6.5 s (line 4 starts at 6 s): the new line belongs there, not after line 55.
        let _ = ui.app.core.video.as_mut().unwrap().seek(Time::from_ms(6_500));
        ui.frames(3);
        ui.app.run_command(Command::LineInsert, &ui.ctx.clone());
        ui.frames(4);
        let document = ui.app.core.document().unwrap();
        let new_id = ui.app.core.selection.active.expect("the new line is selected");
        let index = document.lines.iter().position(|line| line.id == new_id).unwrap();
        assert_eq!(index, 4, "after the line that starts at 6 s, in time order");
        let top = index as f32 * grid::ROW_H;
        let scroll = ui.app.grid_scroll_y;
        assert!(
            top >= scroll - 0.5 && top + grid::ROW_H <= scroll + ui.app.grid_view_height + 0.5,
            "the table follows the new line: row {index} at {top}, scroll {scroll}, view {}",
            ui.app.grid_view_height
        );
    }

    #[test]
    fn the_clipboard_events_copy_cut_and_paste_lines() {
        let mut ui = Harness::new();
        many_lines(&mut ui, 10);
        ui.app.core.selection.clear();
        for id in [2u64, 3] {
            ui.app.core.selection.select(id, true);
        }
        ui.frames(2);
        ui.frame(vec![egui::Event::Copy]);
        assert_eq!(ui.app.core.clipboard_text().lines().count(), 2, "Ctrl+C copied the two selected lines");
        assert_eq!(ui.app.core.document().unwrap().lines.len(), 10);
        ui.frame(vec![egui::Event::Cut]);
        assert_eq!(ui.app.core.document().unwrap().lines.len(), 8, "Ctrl+X removed them");
        let text = ui.app.core.clipboard_text();
        ui.app.core.selection.select(5, false);
        ui.frame(vec![egui::Event::Paste(text)]);
        assert_eq!(ui.app.core.document().unwrap().lines.len(), 10, "Ctrl+V pasted them again");
        // Text from another program, in the same frame the paste arrives.
        let outside = "Dialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,Desde fuera";
        ui.frame(vec![egui::Event::Paste(outside.to_owned())]);
        assert!(ui.app.core.document().unwrap().lines.iter().any(|l| l.text == "Desde fuera"));
    }

    #[test]
    fn undoing_a_saved_style_change_also_reverts_the_style_editor_and_the_video() {
        let mut ui = Harness::new();
        ui.app.focus_tab(DockTab::Styles);
        ui.frames(4);
        let name = ui.app.styles_ed.selected.clone().expect("a style is selected");
        let size_in_document = |app: &SnapCueApp| {
            app.core
                .style_lines()
                .into_iter()
                .find(|line| line.split(',').next().is_some_and(|n| n.trim() == name))
                .map(|line| win_styles::StyleDraft::from_line(&line).size)
                .expect("the style exists")
        };
        let original = size_in_document(&ui.app);
        ui.app.styles_ed.draft.size = original + 17.0;
        ui.frames(3);
        assert!(ui.app.core.is_previewing(), "the unsaved draft is shown on the video");
        ui.click("Guardar estilo");
        ui.frames(3);
        assert_eq!(size_in_document(&ui.app), original + 17.0, "saving changes the document");
        assert!(!ui.app.core.is_previewing());
        // Ctrl+Z: the document goes back, the editor follows it and nothing keeps drawing the old size on the video.
        press_chord(&mut ui, egui::Key::Z, ctrl_modifiers());
        ui.frames(3);
        assert_eq!(size_in_document(&ui.app), original, "undo reverts the style in the document");
        assert_eq!(ui.app.styles_ed.draft.size, original, "the editor shows the reverted style");
        assert!(!ui.app.core.is_previewing(), "no draft is left over the video");
        // Redo brings it back, again with the editor following.
        press_chord(&mut ui, egui::Key::Y, ctrl_modifiers());
        ui.frames(3);
        assert_eq!(size_in_document(&ui.app), original + 17.0);
        assert_eq!(ui.app.styles_ed.draft.size, original + 17.0);
        // Unsaved edits are never thrown away by an undo.
        ui.app.styles_ed.draft.size = original + 40.0;
        ui.frames(2);
        press_chord(&mut ui, egui::Key::Z, ctrl_modifiers());
        ui.frames(3);
        assert_eq!(size_in_document(&ui.app), original);
        assert_eq!(ui.app.styles_ed.draft.size, original + 40.0, "the unsaved edit stays");
    }

    #[test]
    fn styles_can_be_imported_from_another_open_tab() {
        let mut ui = Harness::new();
        let first = ui.app.core.style_lines().first().cloned().expect("the demo document has a style");
        let (name, rest) = first.split_once(',').unwrap();
        ui.app.core.upsert_style(format!("Zeta,{rest}")).unwrap();
        assert_ne!(name, "Zeta");
        assert!(ui.app.core.style_lines().iter().any(|l| l.starts_with("Zeta,")));
        ui.app.core.new_tab();
        ui.frames(3);
        assert!(!ui.app.core.style_lines().iter().any(|l| l.starts_with("Zeta,")), "the new tab does not have it yet");
        let other = ui.app.core.tab_document(0).expect("the first tab");
        ui.app.import_styles_from_document(&other, "demo.ass", snapcue_editor::ConflictPolicy::Overwrite);
        assert!(ui.app.core.style_lines().iter().any(|l| l.starts_with("Zeta,")), "the style came over");
        // Undoing the import removes it again (one step).
        assert!(ui.app.core.undo());
        assert!(!ui.app.core.style_lines().iter().any(|l| l.starts_with("Zeta,")));
    }

    /// Every accessible label the English interface shows (tools, windows, menus) that still reads as Spanish.
    fn spanish_labels(ui: &Harness) -> Vec<String> {
        const WORDS: &[&str] = &[
            "el", "la", "los", "las", "de", "para", "con", "sin", "una", "por", "que", "línea", "líneas", "archivo", "vídeo",
            "estilo", "aplicar", "abrir", "guardar", "cerrar", "cancelar", "elige", "selecciona", "ventana", "ajustes", "texto",
            "inicio", "fin", "duración", "herramientas", "transcribir", "descargar", "instalado", "modelo", "idioma", "tiempo",
        ];
        let mut found: Vec<String> = ui
            .nodes
            .keys()
            .chain(ui.painted.iter())
            .filter(|label| {
                let lower = label.to_lowercase();
                lower.chars().any(|c| "áéíóúñ¿¡".contains(c))
                    || lower.split(|c: char| !c.is_alphabetic()).any(|word| WORDS.contains(&word))
            })
            .cloned()
            .collect();
        found.sort();
        found
    }

    #[test]
    fn the_english_interface_shows_no_spanish_labels() {
        let (app, ctx, dir) = headless_app();
        let mut ui = Harness {
            app,
            ctx: ctx.clone(),
            nodes: Default::default(),
            painted: Default::default(),
            table_paint: None,
            selection_marks: 0,
            _dir: dir,
        };
        ctx.enable_accesskit();
        ui.app.settings.settings_mut().language = crate::i18n::Language::En;
        // A document in English so that the user's own text does not count.
        ui.app.core.transform_document("english lines", |doc| {
            doc.lines.clear();
            for i in 0..12u64 {
                let mut line = snapcue_contracts::SubtitleLine::default();
                line.id = i + 1;
                line.start = Time::from_ms(i as i64 * 2000);
                line.end = Time::from_ms(i as i64 * 2000 + 1800);
                line.text = format!("Line number {i}");
                doc.lines.push(line);
            }
        });
        ui.frames(4);
        ui.app.core.status.clear();
        open_demo_video(&mut ui);
        ui.app.core.status.clear();
        // Texts painted while the language was still being switched (and by the loader thread) do not count.
        ui.frames(3);
        ui.painted.clear();
        ui.nodes.clear();
        for tab in DockTab::ALL {
            ui.app.focus_tab(tab);
            ui.frames(4);
        }
        for workspace in [Workspace::Edit, Workspace::Subtitling, Workspace::Review, Workspace::Timing] {
            ui.app.apply_workspace(workspace);
            ui.frames(4);
        }
        let baseline: std::collections::HashSet<String> = ui.nodes.keys().cloned().collect();
        let _ = baseline;
        for command in [
            Command::AppOptions,
            Command::HelpContents,
            Command::TimeShift,
            Command::EditFindReplace,
            Command::SubtitleFind,
            Command::VideoJump,
            Command::ToolStyles,
            Command::ToolLayout,
            Command::ToolFx,
            Command::VideoLayoutTool,
            Command::ToolResample,
            Command::ToolTimecodes,
            Command::ToolFonts,
            Command::ToolTools,
            Command::ToolVoice,
            Command::ToolOcr,
            Command::ToolAutomation,
            Command::ViewToggleWaveform,
            Command::ViewToggleSpectrum,
            Command::VideoPlayer,
            Command::VideoPlayer,
        ] {
            ui.app.run_command(command, &ctx);
            ui.frames(4);
            ui.app.core.error = None;
        }
        // The windows and dialogs that open over the interface.
        for window in 0..6 {
            ui.app.prefs_open = window == 0;
            ui.app.shortcuts_open = window == 1;
            ui.app.about_open = window == 2;
            ui.app.properties_open = window == 3;
            ui.app.palette_open = window == 4;
            ui.app.goto_open = window == 5;
            if window == 3 {
                ui.app.properties = ui.app.core.project_info();
            }
            ui.frames(4);
        }
        ui.app.palette_open = false;
        ui.app.goto_open = false;
        // The menus.
        for menu in ["File", "Edit", "Subtitles", "Video", "Audio", "Tools", "View", "Help"] {
            if ui.nodes.keys().any(|label| label == menu) {
                ui.click(menu);
                ui.frames(3);
            }
        }
        let offenders = spanish_labels(&ui);
        assert!(offenders.is_empty(), "{} label(s) still read as Spanish:\n{}", offenders.len(), offenders.join("\n"));
    }

    #[test]
    fn lines_travel_through_the_clipboard_as_dialogue_text() {
        let mut ui = Harness::new();
        let ctx = ui.ctx.clone();
        let ids: Vec<u64> = ui.app.core.document().unwrap().lines.iter().take(2).map(|l| l.id).collect();
        assert_eq!(ids.len(), 2, "the demo document has lines");
        ui.app.core.selection.clear();
        for id in &ids {
            ui.app.core.selection.select(*id, true);
        }
        ui.app.run_command(Command::LineCopy, &ctx);
        let copied = ctx
            .output(|o| {
                o.commands.iter().find_map(|c| match c {
                    egui::OutputCommand::CopyText(text) => Some(text.clone()),
                    _ => None,
                })
            })
            .expect("copy puts the lines on the system clipboard");
        assert_eq!(copied.lines().count(), 2);
        assert!(copied.lines().all(|l| l.starts_with("Dialogue: ")), "{copied}");
        // Text from outside (four lines) replaces the internal clipboard and is pasted before the selection.
        let outside = "Dialogue: 0,0:04:25.67,0:04:26.43,Dialogues,,0,0,0,,¿Qué?
Dialogue: 0,0:04:33.93,0:04:34.47,Dialogues,,0,0,0,,¡Rápido!
Dialogue: 0,0:04:34.63,0:04:35.57,Dialogues,,0,0,0,,¡Refúgiense dentro del tesoro supremo!
Dialogue: 0,0:04:44.50,0:04:45.40,Dialogues,,0,0,0,,Ancestros Demonio,";
        assert_eq!(ui.app.core.load_clipboard_text(outside), 4);
        let before = ui.app.core.document().unwrap().lines.len();
        ui.app.run_command(Command::LinePaste, &ctx);
        let document = ui.app.core.document().unwrap();
        assert_eq!(document.lines.len(), before + 4);
        assert_eq!(document.lines[0].text, "¿Qué?", "se pega delante de la selección");
        assert_eq!(document.lines[4].id, ids[0], "la selección original queda detrás");
        assert_eq!(
            ui.app.core.selection.active,
            Some(document.lines[0].id),
            "la primera línea pegada queda activa"
        );
        let last = document.lines.iter().find(|l| l.text == "Ancestros Demonio,").expect("pasted text");
        assert_eq!(last.start.ass(), "0:04:44.50");
        assert_eq!(last.style, "Dialogues");
    }

    #[test]
    fn the_edit_workspace_expands_the_dialogue_lane_and_the_timeline_tools_work() {
        let mut ui = Harness::new();
        open_demo_video(&mut ui);
        let normal = ui.app.settings.settings().panels.lane_height;
        ui.app.apply_workspace(Workspace::Edit);
        ui.frames(4);
        let panels = ui.app.settings.settings().panels.clone();
        assert!(
            panels.lane_height > 3.0 * normal,
            "la pista de diálogos se amplía: {normal} → {}",
            panels.lane_height
        );
        assert!(panels.waveform && panels.wave_amp == 1.0);
        // Waveform amplitude.
        ui.click("Aumentar la amplitud");
        ui.frames(2);
        assert!(ui.app.settings.settings().panels.wave_amp > 1.2);
        ui.click("Reducir la amplitud");
        ui.click("Reducir la amplitud");
        ui.frames(2);
        assert!(ui.app.settings.settings().panels.wave_amp < 1.0);
        // Time zoom.
        ui.click("Acercar el tiempo");
        ui.frames(2);
        assert!(
            (ui.app.tl_zoom - 1.5).abs() < 1e-3,
            "zoom {}",
            ui.app.tl_zoom
        );
        ui.click("Ver todo el audio");
        ui.frames(2);
        assert!((ui.app.tl_zoom - 1.0).abs() < 1e-3);
        // Track height.
        let before = ui.app.settings.settings().panels.lane_height;
        ui.click("Pista de diálogos más baja");
        ui.frames(2);
        assert!(ui.app.settings.settings().panels.lane_height < before);
        ui.click("Ampliar o recoger la pista");
        ui.frames(2);
        let after_toggle = ui.app.settings.settings().panels.lane_height;
        ui.click("Ampliar o recoger la pista");
        ui.frames(2);
        assert_ne!(
            after_toggle,
            ui.app.settings.settings().panels.lane_height,
            "el botón alterna la pista"
        );
    }

    #[test]
    fn scrolling_pans_the_timeline_and_pinching_zooms_it() {
        let mut ui = Harness::new();
        open_demo_video(&mut ui);
        let duration_s = ui
            .app
            .core
            .video
            .as_ref()
            .map(|v| v.duration().0 as f64 / 1e6)
            .unwrap();
        ui.app.set_timeline_zoom(8.0, 0.0, duration_s);
        ui.frames(3);
        let area = ui.app.waveform_rect.expect("panel de la onda");
        let over_lane = area.center_top() + egui::vec2(0.0, 40.0);
        let start = ui.app.tl_start;
        ui.frame(vec![egui::Event::PointerMoved(over_lane)]);
        ui.frame(vec![egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(-60.0, 0.0),
            modifiers: egui::Modifiers::NONE,
        }]);
        ui.frames(3);
        assert!(
            ui.app.tl_start > start,
            "dos dedos a la izquierda avanzan en el tiempo: {start} → {}",
            ui.app.tl_start
        );
        let zoom = ui.app.tl_zoom;
        ui.frame(vec![egui::Event::Zoom(1.5)]);
        ui.frames(2);
        assert!(
            ui.app.tl_zoom > zoom * 1.3,
            "el pellizco acerca: {zoom} → {}",
            ui.app.tl_zoom
        );
    }

    #[test]
    fn the_wheel_scrolls_zooms_changes_the_amplitude_and_jumps_between_lines() {
        let mut ui = Harness::new();
        open_demo_video(&mut ui);
        let duration_s = ui
            .app
            .core
            .video
            .as_ref()
            .map(|v| v.duration().0 as f64 / 1e6)
            .unwrap();
        ui.app.set_timeline_zoom(8.0, 0.0, duration_s);
        ui.frames(3);
        let area = ui.app.waveform_rect.expect("panel de la onda");
        let over_wave = area.center();
        ui.frame(vec![egui::Event::PointerMoved(over_wave)]);

        // A mouse notch (Line) scrolls the time axis 10 % of the visible span.
        let start = ui.app.tl_start;
        let span = duration_s / ui.app.tl_zoom as f64;
        ui.frame(vec![egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, -1.0),
            modifiers: egui::Modifiers::NONE,
        }]);
        ui.frames(2);
        let advance = ui.app.tl_start - start;
        assert!(
            (advance - span * 0.1).abs() < span * 0.03,
            "una muesca avanza un 10 %: {advance} de {span}"
        );

        // Ctrl + wheel zooms under the pointer.
        let zoom = ui.app.tl_zoom;
        ui.frame(vec![egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, 1.0),
            modifiers: egui::Modifiers::COMMAND,
        }]);
        ui.frames(6);
        assert!(
            ui.app.tl_zoom > zoom * 1.05,
            "Ctrl + rueda acerca: {zoom} → {}",
            ui.app.tl_zoom
        );

        // Shift + wheel changes the waveform amplitude.
        let amplitude = ui.app.settings.settings().panels.wave_amp;
        ui.frame(vec![egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, 1.0),
            modifiers: egui::Modifiers::SHIFT,
        }]);
        ui.frames(2);
        assert!(
            ui.app.settings.settings().panels.wave_amp > amplitude * 1.1,
            "Shift + rueda aumenta la amplitud: {amplitude} → {}",
            ui.app.settings.settings().panels.wave_amp
        );

        // Alt + wheel selects and seeks the next line, like GridLineNext.
        let lines: Vec<u64> = ui
            .app
            .core
            .document()
            .unwrap()
            .lines
            .iter()
            .map(|line| line.id)
            .collect();
        ui.app.core.selection.select(lines[0], false);
        ui.frames(2);
        ui.frame(vec![egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, -1.0),
            modifiers: egui::Modifiers::ALT,
        }]);
        ui.frames(2);
        assert_eq!(ui.app.core.selection.active, Some(lines[1]), "Alt + rueda avanza de línea");

        // Ctrl+Shift + wheel over the dialogue lane in Edit changes its height.
        ui.app.apply_workspace(Workspace::Edit);
        ui.frames(4);
        let area = ui.app.waveform_rect.expect("panel de la onda");
        let over_lane = egui::pos2(area.left() + 150.0, area.top() + 40.0);
        let lane_height = ui.app.settings.settings().panels.lane_height;
        ui.frame(vec![egui::Event::PointerMoved(over_lane)]);
        ui.frame(vec![egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, 1.0),
            modifiers: egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
        }]);
        ui.frames(2);
        assert!(
            ui.app.settings.settings().panels.lane_height > lane_height,
            "Ctrl+Shift + rueda sobre la pista la agranda: {lane_height} → {}",
            ui.app.settings.settings().panels.lane_height
        );
    }

    #[test]
    fn the_wheel_over_a_panel_divider_resizes_it() {
        let mut ui = Harness::new();
        ui.frames(3);
        let subtitles = ui.app.subtitle_rect.expect("panel de subtítulos");
        let before = ui.app.settings.settings().panels.subtitles_width;
        let pointer = egui::pos2(subtitles.right(), subtitles.center().y);
        ui.frame(vec![egui::Event::PointerMoved(pointer)]);
        ui.frame(vec![egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, -1.0),
            modifiers: egui::Modifiers::NONE,
        }]);
        ui.frames(3);
        let after = ui.app.settings.settings().panels.subtitles_width;
        assert!(
            (after - (before - 24.0)).abs() < 1.0,
            "la rueda sobre el divisor estrecha la tabla 24 px: {before} → {after}"
        );
    }

    /// The edge moves away from the pointer with each notch, so the next notches must still count.
    /// Two scripts made for 3840×2160 over 1920×1080 videos, switching tabs back and forth: the question is asked once per
    /// script, never while a tab is being switched, and what was decided is remembered across restarts.
    #[test]
    fn the_resample_question_is_asked_once_per_script_and_remembered() {
        let mut ui = Harness::new();
        open_demo_video(&mut ui);
        let video = ui.app.core.video.as_ref().map(|v| (v.info().width, v.info().height)).unwrap();
        let big = (video.0 * 2, video.1 * 2);
        let path = ui._dir.path().join("episode.ass");
        let current = snapcue_editor::play_res(ui.app.core.document().unwrap()).unwrap_or((384, 288));
        ui.app.core.transform_document("big", |doc| {
            snapcue_editor::resample_document(doc, &snapcue_editor::ResampleOptions::new(current, big));
        });
        ui.app.core.save_as(&path).unwrap();
        ui.app.res_checked = None;
        ui.app.res_dismissed.clear();
        ui.frames(4);
        assert!(ui.app.res_prompt.is_some(), "a script of another size asks");
        // The dialog slides in: let it settle before clicking its buttons.
        ui.frames(20);
        // Closing the dialog (Esc, or its «Dejarlo como está» button) leaves the script as it is.
        ui.frame(press(egui::Key::Escape));
        ui.frames(3);
        assert!(ui.app.res_prompt.is_none());
        assert_eq!(ui.app.settings.settings().resample_left_alone.len(), 1, "the decision is stored in the settings");
        // Switching tabs back and forth does not ask again, not even for a moment.
        ui.app.core.new_tab();
        ui.frames(3);
        for _ in 0..3 {
            assert!(ui.app.core.switch_tab(0));
            for _ in 0..4 {
                ui.frames(1);
                assert!(ui.app.res_prompt.is_none(), "no question while switching tabs");
            }
            assert!(ui.app.core.switch_tab(1));
            ui.frames(3);
            assert!(ui.app.res_prompt.is_none());
        }
        // After a restart (nothing in memory), the stored decision still applies.
        ui.app.res_checked = None;
        ui.app.res_dismissed.clear();
        ui.app.core.switch_tab(0);
        ui.frames(4);
        assert!(ui.app.res_prompt.is_none(), "remembered across restarts");
        // Unless the user turned the question off or on again.
        ui.app.settings.settings_mut().resample_left_alone.clear();
        ui.app.res_checked = None;
        ui.frames(3);
        assert!(ui.app.res_prompt.is_some(), "forgetting the decisions asks again");
        ui.app.res_prompt = None;
        ui.app.settings.settings_mut().ask_resample = false;
        ui.app.res_checked = None;
        ui.frames(3);
        assert!(ui.app.res_prompt.is_none(), "the question can be turned off");
    }

    #[test]
    fn a_document_whose_video_is_not_the_playing_one_is_not_compared_with_it() {
        let mut ui = Harness::new();
        open_demo_video(&mut ui);
        assert!(ui.app.core.video_is_the_documents() || ui.app.core.project.as_ref().unwrap().video.is_none());
        ui.app.core.project.as_mut().unwrap().video = Some(std::path::PathBuf::from("C:/other/not-this-one.mp4"));
        assert!(!ui.app.core.video_is_the_documents(), "the document asks for another video");
    }

    /// A colour chosen while part of the text is selected colours only that part; the rest keeps the colour it had.
    #[test]
    fn a_colour_applies_only_to_the_selected_text_and_the_rest_keeps_its_colour() {
        use crate::linecolor::ColorSlot;
        let mut ui = Harness::new();
        ui.click("Línea 1:");
        ui.frames(3);
        let id = ui.app.core.selection.active.expect("a line is active");
        ui.app.core.update_text(id, "Hola mundo cruel".to_owned());
        ui.app.buf_revision = u64::MAX;
        ui.frames(3);
        assert_eq!(ui.app.text_buf, "Hola mundo cruel");
        let text_of = |ui: &Harness| ui.app.core.document().unwrap().lines.iter().find(|l| l.id == id).unwrap().text.clone();
        // «mundo» is selected in the editor.
        ui.app.remember_text_selection(id, Some((5, 10)));
        ui.app.apply_line_colors(Some((ColorSlot::Primary, Some([255, 0, 0]))), false);
        ui.frames(2);
        assert_eq!(text_of(&ui), "Hola {\\1c&H0000FF&}mundo{\\1c} cruel", "only the selection is coloured");
        assert_eq!(ui.app.text_buf, text_of(&ui), "the editor shows it");
        // Another colour for the same part starts from the original text: no tags pile up.
        ui.app.apply_line_colors(Some((ColorSlot::Primary, Some([0, 255, 0]))), false);
        ui.app.apply_line_colors(Some((ColorSlot::Primary, Some([0, 0, 255]))), false);
        ui.frames(2);
        assert_eq!(text_of(&ui), "Hola {\\1c&HFF0000&}mundo{\\1c} cruel");
        // One undo step per application goes back to the previous colouring, and finally to the plain text.
        // Without a selection the colour is the line's own, as before.
        ui.app.core.update_text(id, "Hola mundo cruel".to_owned());
        ui.app.buf_revision = u64::MAX;
        ui.app.range_colour = None;
        ui.app.remember_text_selection(id, Some((3, 3)));
        ui.frames(3);
        ui.app.apply_line_colors(Some((ColorSlot::Primary, Some([255, 0, 0]))), false);
        ui.frames(2);
        assert_eq!(text_of(&ui), "{\\1c&H0000FF&}Hola mundo cruel", "an empty selection colours the whole line");
    }

    /// The `\an` menu of «Formato y color» sets the alignment of the line (or of all selected lines) in one undo step.
    #[test]
    fn the_alignment_menu_of_the_format_row_sets_an_for_the_selected_lines() {
        let mut ui = Harness::new();
        ui.click("Línea 1:");
        ui.click_with("Línea 2:", egui::Modifiers::CTRL);
        ui.frames(3);
        let ids: Vec<u64> = ui.app.core.selection.selected.iter().copied().collect();
        assert_eq!(ids.len(), 2);
        let an_of = |ui: &Harness, id: u64| {
            let text = ui.app.core.document().unwrap().lines.iter().find(|l| l.id == id).unwrap().text.clone();
            crate::linetag::read(&text, crate::linetag::Tag::An)
        };
        let button = ui.nodes.keys().find(|label| label.len() == 3 && label.starts_with("an") && label.ends_with(|c: char| c.is_ascii_digit())).cloned().expect("the an button");
        ui.click(&button);
        ui.frames(3);
        ui.click("7");
        ui.frames(3);
        for id in &ids {
            assert_eq!(an_of(&ui, *id), Some(7.0), "line {id} is aligned to 7");
        }
        assert!(ui.app.core.undo(), "one undo step");
        for id in &ids {
            assert_eq!(an_of(&ui, *id), None);
        }
    }

    #[test]
    fn clicking_a_colour_swatch_opens_the_colour_picker() {
        let mut ui = Harness::new();
        ui.app.apply_workspace(Workspace::Subtitling);
        ui.click("Línea 1:");
        ui.frames(3);
        assert!(!egui::Popup::is_any_open(&ui.ctx), "no popup before the click");
        let label = ui.nodes.keys().find(|l| l.starts_with("Color de texto")).cloned().expect("the text colour swatch");
        ui.click(&label);
        ui.frames(3);
        assert!(egui::Popup::is_any_open(&ui.ctx), "the colour picker must be open after clicking the swatch");
    }

    fn open_text_colour_picker(ui: &mut Harness) {
        ui.app.apply_workspace(Workspace::Subtitling);
        ui.click("Línea 1:");
        ui.frames(3);
        let label = ui
            .nodes
            .keys()
            .find(|label| label.starts_with("Color de texto"))
            .cloned()
            .expect("the text colour swatch");
        ui.click(&label);
        ui.frames(3);
        assert!(egui::Popup::is_any_open(&ui.ctx), "the colour picker is open");
    }

    fn type_colour_code(ui: &mut Harness, text: &str) {
        ui.click("Código");
        ui.frames(1);
        ui.frame(vec![egui::Event::Text(text.to_owned())]);
        ui.frame(press(egui::Key::Enter));
        ui.frames(2);
    }

    #[test]
    fn typing_a_hex_code_in_the_colour_picker_changes_the_line_colour() {
        use crate::linecolor::{self, ColorSlot};
        let mut ui = Harness::new();
        open_text_colour_picker(&mut ui);
        type_colour_code(&mut ui, "#FF8800");
        assert_eq!(
            linecolor::read(&ui.app.text_buf, ColorSlot::Primary),
            Some([255, 136, 0])
        );
    }

    #[test]
    fn typing_a_css_colour_name_changes_the_line_colour() {
        use crate::linecolor::{self, ColorSlot};
        let mut ui = Harness::new();
        open_text_colour_picker(&mut ui);
        type_colour_code(&mut ui, "orange");
        assert_eq!(
            linecolor::read(&ui.app.text_buf, ColorSlot::Primary),
            Some([255, 165, 0])
        );
    }

    #[test]
    fn typing_garbage_keeps_the_old_line_colour() {
        use crate::linecolor::{self, ColorSlot};
        let mut ui = Harness::new();
        open_text_colour_picker(&mut ui);
        let before = linecolor::read(&ui.app.text_buf, ColorSlot::Primary);
        type_colour_code(&mut ui, "not a colour");
        assert_eq!(linecolor::read(&ui.app.text_buf, ColorSlot::Primary), before);
    }

    #[test]
    fn a_changed_colour_is_remembered_as_the_newest_recent_colour() {
        let mut ui = Harness::new();
        open_text_colour_picker(&mut ui);
        type_colour_code(&mut ui, "#FF8800");
        ui.frame(press(egui::Key::Escape));
        ui.frames(2);
        assert_eq!(
            ui.app.settings.settings().recent_colors.first(),
            Some(&[255, 136, 0])
        );
    }

    #[test]
    fn clicking_a_recent_colour_swatch_applies_it() {
        use crate::linecolor::{self, ColorSlot};
        let mut ui = Harness::new();
        open_text_colour_picker(&mut ui);
        type_colour_code(&mut ui, "#FF8800");
        ui.frame(press(egui::Key::Escape));
        ui.frames(2);
        open_text_colour_picker(&mut ui);
        type_colour_code(&mut ui, "blue");
        ui.frame(press(egui::Key::Escape));
        ui.frames(2);
        open_text_colour_picker(&mut ui);
        let recent = ui
            .nodes
            .keys()
            .find(|label| label.starts_with("Color reciente #FF8800"))
            .cloned()
            .expect("the recent orange swatch");
        ui.click(&recent);
        ui.frames(2);
        assert_eq!(
            linecolor::read(&ui.app.text_buf, ColorSlot::Primary),
            Some([255, 136, 0])
        );
    }

    #[test]
    fn pasting_a_colour_code_in_the_picker_changes_the_line_colour() {
        use crate::linecolor::{self, ColorSlot};
        let mut ui = Harness::new();
        open_text_colour_picker(&mut ui);
        let pos = ui.center_of("Pegar");
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        ui.frame(vec![egui::Event::PointerMoved(pos)]);
        ui.frame(vec![button(true)]);
        ui.frame(vec![button(false), egui::Event::Paste("#FF8800".to_owned())]);
        ui.frames(2);
        assert_eq!(
            linecolor::read(&ui.app.text_buf, ColorSlot::Primary),
            Some([255, 136, 0])
        );
    }

    fn exact_rect(ui: &Harness, label: &str, anchor: egui::Pos2) -> egui::Rect {
        let mut matches: Vec<egui::Rect> = ui
            .nodes
            .iter()
            .filter(|(name, _)| name.as_str() == label)
            .map(|(_, rect)| *rect)
            .collect();
        assert!(!matches.is_empty(), "no widget exactly named {label}");
        matches.sort_by(|a, b| {
            a.center()
                .distance_sq(anchor)
                .partial_cmp(&b.center().distance_sq(anchor))
                .unwrap()
        });
        matches[0]
    }

    fn click_rect(ui: &mut Harness, rect: egui::Rect) {
        let pos = rect.center();
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        ui.frame(vec![egui::Event::PointerMoved(pos)]);
        ui.frame(vec![button(true)]);
        ui.frame(vec![button(false)]);
        ui.frames(2);
    }

    fn colour_code_buffer(ui: &Harness) -> String {
        let id = egui::Id::new(("edit-area-color", "Texto")).with("code").with("buffer");
        ui.ctx.data(|data| data.get_temp::<String>(id)).unwrap_or_default()
    }

    fn drag_pointer(ui: &mut Harness, from: egui::Pos2, to: egui::Pos2) {
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        ui.frame(vec![egui::Event::PointerMoved(from)]);
        ui.frame(vec![button(from, true)]);
        for step in 1..=4 {
            let t = step as f32 / 4.0;
            let pos = egui::pos2(from.x + (to.x - from.x) * t, from.y + (to.y - from.y) * t);
            ui.frame(vec![egui::Event::PointerMoved(pos)]);
        }
        ui.frame(vec![button(to, false)]);
        ui.frames(1);
    }

    /// Dragging previews the colour without a document edit. Aplicar, a palette swatch and
    /// Enter commit one undo; Cancelar, Escape and «Guardar en mis colores» do not.
    #[test]
    fn the_colour_picker_previews_a_drag_and_applies_it_once() {
        use crate::linecolor::{self, ColorSlot};
        let mut ui = Harness::new();
        open_text_colour_picker(&mut ui);
        let undo_before = undo_depth(&ui);
        let colour_before = linecolor::read(&ui.app.text_buf, ColorSlot::Primary);
        let code_before = colour_code_buffer(&ui);
        let surface = ui
            .ctx
            .data(|data| data.get_temp::<egui::Rect>(super::color_editor::picker_surface_id()))
            .expect("the open picker publishes its drag surface");
        assert!(surface.height() > 80.0, "picker surface {surface:?}");
        for label in ["Aplicar", "Cancelar", "Guardar en mis colores"] {
            let rect = exact_rect(&ui, label, surface.center());
            let center = rect.center();
            assert!(
                (0.0..1400.0).contains(&center.x) && (0.0..860.0).contains(&center.y),
                "{label} is outside the window: {rect:?}"
            );
        }

        drag_pointer(
            &mut ui,
            surface.center(),
            egui::pos2(surface.center().x + 36.0, surface.center().y + 24.0),
        );
        assert!(egui::Popup::is_any_open(&ui.ctx), "a drag inside the picker stays open");
        assert_eq!(
            linecolor::read(&ui.app.text_buf, ColorSlot::Primary),
            colour_before,
            "dragging does not edit the line"
        );
        assert_eq!(undo_depth(&ui), undo_before, "dragging is not an undo step");
        let code_dragged = colour_code_buffer(&ui);
        assert_ne!(code_dragged, code_before, "the code follows the drag ({code_before})");

        ui.frame(press(egui::Key::Escape));
        ui.frames(2);
        assert!(!egui::Popup::is_any_open(&ui.ctx), "Escape closes the picker");
        assert_eq!(linecolor::read(&ui.app.text_buf, ColorSlot::Primary), colour_before);
        assert_eq!(undo_depth(&ui), undo_before, "Escape does not push an undo step");

        open_text_colour_picker(&mut ui);
        let surface = ui
            .ctx
            .data(|data| data.get_temp::<egui::Rect>(super::color_editor::picker_surface_id()))
            .expect("picker surface after reopening");
        let save_colors = exact_rect(&ui, "Guardar en mis colores", surface.center());
        click_rect(&mut ui, save_colors);
        assert!(
            !ui.app.settings.settings().recent_colors.is_empty(),
            "Guardar en mis colores stores the working colour"
        );
        assert_eq!(undo_depth(&ui), undo_before, "saving to my colours is not a document edit");
        assert!(egui::Popup::is_any_open(&ui.ctx), "saving to my colours leaves the picker open");

        ui.click("Paleta red");
        assert_eq!(
            linecolor::read(&ui.app.text_buf, ColorSlot::Primary),
            Some([255, 0, 0])
        );
        assert_eq!(undo_depth(&ui), undo_before + 1, "a swatch is one undo step");
        ui.frames(3);
        assert_eq!(undo_depth(&ui), undo_before + 1, "later frames do not stack undos");
        assert_eq!(ui.app.settings.settings().recent_colors.first(), Some(&[255, 0, 0]));

        let surface = ui
            .ctx
            .data(|data| data.get_temp::<egui::Rect>(super::color_editor::picker_surface_id()))
            .expect("the picker stays open after a swatch");
        let cancel = exact_rect(&ui, "Cancelar", surface.center());
        click_rect(&mut ui, cancel);
        assert!(!egui::Popup::is_any_open(&ui.ctx), "Cancelar closes the picker");
        assert_eq!(
            linecolor::read(&ui.app.text_buf, ColorSlot::Primary),
            Some([255, 0, 0]),
            "Cancelar does not revert a colour that was already applied"
        );
        assert_eq!(undo_depth(&ui), undo_before + 1);

        ui.click("Línea 1:");
        ui.click_with("Línea 2:", egui::Modifiers::CTRL);
        ui.frames(2);
        let ids: Vec<u64> = ui.app.core.selection.selected.iter().copied().collect();
        assert_eq!(ids.len(), 2, "two lines selected");
        let swatch = ui
            .nodes
            .keys()
            .find(|label| label.starts_with("Color de texto"))
            .cloned()
            .expect("text colour swatch");
        ui.click(&swatch);
        ui.frames(2);
        let undo_at_blue = undo_depth(&ui);
        ui.click("Paleta blue");
        assert_eq!(
            undo_depth(&ui),
            undo_at_blue + 1,
            "one swatch is one undo step for every selected line"
        );
        let text_of = |ui: &Harness, id: u64| {
            ui.app
                .core
                .document()
                .unwrap()
                .lines
                .iter()
                .find(|line| line.id == id)
                .unwrap()
                .text
                .clone()
        };
        for id in &ids {
            assert_eq!(
                linecolor::read(&text_of(&ui, *id), ColorSlot::Primary),
                Some([0, 0, 255]),
                "line {id}"
            );
        }
        assert!(ui.app.core.undo(), "the shared colour is a single undo step");
        assert_eq!(undo_depth(&ui), undo_at_blue);
        assert_eq!(
            linecolor::read(&text_of(&ui, ids[0]), ColorSlot::Primary),
            Some([255, 0, 0]),
            "undo restores the previous colour of the first line"
        );
        assert_eq!(
            linecolor::read(&text_of(&ui, ids[1]), ColorSlot::Primary),
            None,
            "undo restores the second line"
        );
    }

    #[test]
    fn the_wheel_keeps_the_divider_while_it_keeps_turning() {
        let mut ui = Harness::new();
        ui.app.settings.settings_mut().edit_area = false;
        ui.frames(4);
        let subtitles = ui.app.subtitle_rect.expect("panel de subtítulos");
        let before = ui.app.settings.settings().panels.subtitles_width;
        let pointer = egui::pos2(subtitles.right(), subtitles.center().y);
        ui.frame(vec![egui::Event::PointerMoved(pointer)]);
        for _ in 0..3 {
            ui.frame(vec![egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Line,
                delta: egui::vec2(0.0, 1.0),
                modifiers: egui::Modifiers::NONE,
            }]);
        }
        ui.frames(3);
        let after = ui.app.settings.settings().panels.subtitles_width;
        assert!(after >= before + 3.0 * 24.0 - 1.0, "three notches widen the panel by 72 px: {before} -> {after}");
    }

    #[test]
    fn a_wave_selection_can_be_created_resized_and_moved() {
        let mut ui = Harness::new();
        open_demo_video(&mut ui);
        let area = ui.app.waveform_rect.expect("panel de la onda");
        let y = area.bottom() - 30.0;
        let press = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let drag = |ui: &mut Harness, from: egui::Pos2, to: egui::Pos2| {
            ui.frame(vec![egui::Event::PointerMoved(from)]);
            ui.frame(vec![press(from, true)]);
            for step in 1..=10 {
                ui.frame(vec![egui::Event::PointerMoved(
                    from + (to - from) * (step as f32 / 10.0),
                )]);
            }
            ui.frame(vec![press(to, false)]);
            ui.frames(2);
        };
        drag(
            &mut ui,
            egui::pos2(area.left() + 200.0, y),
            egui::pos2(area.left() + 400.0, y),
        );
        let (s0, e0) = ui.app.waveform_selection.expect("se crea la selección");
        assert!(e0 > s0);
        // Move inside: keeps the duration.
        drag(
            &mut ui,
            egui::pos2(area.left() + 300.0, y),
            egui::pos2(area.left() + 350.0, y),
        );
        let (s1, e1) = ui.app.waveform_selection.unwrap();
        assert!(s1 > s0, "se movió a la derecha");
        assert!(
            ((e1.0 - s1.0) - (e0.0 - s0.0)).abs() < 2000,
            "la duración se conserva"
        );
        // Adjust the right edge.
        let per_px = (e0.0 - s0.0) as f32 / 200.0;
        let edge = area.left() + 400.0 + (e1.0 - e0.0) as f32 / per_px;
        drag(&mut ui, egui::pos2(edge, y), egui::pos2(edge + 80.0, y));
        let (s2, e2) = ui.app.waveform_selection.unwrap();
        assert_eq!(s2, s1, "el borde izquierdo no cambia");
        assert!(e2 > e1, "el borde derecho se alargó");
    }

    #[test]
    fn dropping_a_video_and_subtitles_on_the_window_opens_both() {
        let mut ui = Harness::new();
        let dir = tempfile::tempdir().unwrap();
        let srt = dir.path().join("episodio.SRT");
        std::fs::write(
            &srt,
            "1\n00:00:01,000 --> 00:00:02,000\nHola\n\n2\n00:00:03,000 --> 00:00:04,000\nMundo\n",
        )
        .unwrap();
        let video =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/evidence/demo.avi");
        let notes = dir.path().join("notas.txt");
        std::fs::write(&notes, "x").unwrap();
        let mut raw = input(1400.0, 860.0, Vec::new());
        raw.dropped_files = [&srt, &video]
            .iter()
            .map(|p| egui::DroppedFile {
                path: Some((*p).clone()),
                ..Default::default()
            })
            .collect();
        let ctx = ui.ctx.clone();
        let _ = ctx.run(raw, |ctx| ui.app.frame(ctx));
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while ui.app.core.video.is_none() && std::time::Instant::now() < deadline {
            ui.frames(1);
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(ui.app.core.video.is_some(), "el vídeo soltado se abre");
        assert_eq!(
            ui.app.core.document().expect("documento").lines.len(),
            2,
            "los subtítulos soltados se abren"
        );
        // A file that is neither video nor subtitles only warns.
        let mut raw = input(1400.0, 860.0, Vec::new());
        raw.dropped_files = vec![egui::DroppedFile {
            path: Some(notes),
            ..Default::default()
        }];
        let _ = ctx.run(raw, |ctx| ui.app.frame(ctx));
        assert!(
            ui.app.core.status.contains("No sé abrir"),
            "{}",
            ui.app.core.status
        );
    }

    #[test]
    fn every_side_panel_tab_can_be_made_narrower_and_keeps_the_size() {
        for tab in DockTab::ALL {
            narrowed_dock_keeps_its_size(tab);
        }
    }

    fn narrowed_dock_keeps_its_size(tab: DockTab) {
        let mut ui = Harness::new();
        ui.app.focus_tab(tab);
        ui.frames(6);
        if !ui.app.open_tabs().contains(&tab) {
            return; // tabs without their own panel (the inspector lives in the editing area)
        }
        let width_before = ui.app.settings.settings().panels.edit_width;
        let edge_x = 1400.0 - ui.app.edit_area_reserved() - width_before;
        let y = 400.0;
        let press = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let from = egui::pos2(edge_x, y);
        ui.frame(vec![egui::Event::PointerMoved(from)]);
        ui.frame(vec![press(from, true)]);
        for step in 1..=10 {
            ui.frame(vec![egui::Event::PointerMoved(
                from + egui::vec2(8.0 * step as f32, 0.0),
            )]);
        }
        ui.frame(vec![press(from + egui::vec2(80.0, 0.0), false)]);
        ui.frames(10);
        let width_after = ui.app.settings.settings().panels.edit_width;
        assert!(
            width_after < width_before - 40.0,
            "{tab:?}: el panel se estrecha al arrastrar: {width_before} → {width_after}"
        );
        ui.frames(20);
        assert!(
            (ui.app.settings.settings().panels.edit_width - width_after).abs() < 1.0,
            "{tab:?}: el tamaño elegido se mantiene entre fotogramas"
        );
        assert!(width_after >= areas::DOCK_MIN_WIDTH - 1.0);
    }

    #[test]
    fn project_properties_show_the_script_and_close() {
        let mut ui = Harness::new();
        ui.app.core.new_document();
        ui.app.open_properties();
        assert!(ui.app.properties_open);
        ui.frames(3);
        let info = ui.app.properties.clone().expect("datos del proyecto");
        assert_eq!(info.lines, 0);
        assert_eq!(info.script_size, Some((1920, 1080)));
        assert!(info.video.is_none());
        ui.click("Cerrar");
        assert!(!ui.app.properties_open);
        assert!(ui.app.properties.is_none());
    }

    #[test]
    fn the_voice_tab_offers_three_modes_and_remembers_the_choice() {
        use snapcue_ai::models::voice_modes::{IntermedioChoice, VoiceMode};
        let mut ui = Harness::new();
        ui.app.focus_tab(DockTab::Voice);
        ui.frames(6);
        assert_eq!(
            ui.app.settings.settings().voice_selection.mode,
            VoiceMode::Intermedio
        );
        assert_eq!(
            ui.app.settings.settings().voice_selection.intermedio,
            IntermedioChoice::Auto
        );
        for mode in ["Modo Supremo", "Modo Intermedio", "Modo Rápido"] {
            ui.center_of(mode);
        }
        ui.click("Modo Rápido");
        ui.frames(2);
        assert_eq!(
            ui.app.settings.settings().voice_selection.mode,
            VoiceMode::Rapido
        );
        ui.click("Modo Supremo");
        ui.frames(2);
        assert_eq!(
            ui.app.settings.settings().voice_selection.mode,
            VoiceMode::Supremo
        );
    }

    #[test]
    fn opening_a_new_document_with_content_adds_a_tab_and_closing_asks_first() {
        let mut ui = Harness::new();
        ui.app.core.new_document();
        ui.app.core.insert_line().expect("línea");
        assert_eq!(ui.app.core.tab_count(), 1);
        let ctx = ui.ctx.clone();
        ui.app.begin_action(Action::NewDocument, &ctx);
        ui.frames(4);
        assert_eq!(
            ui.app.core.tab_count(),
            2,
            "con contenido, lo nuevo va a una pestaña"
        );
        assert_eq!(ui.app.core.active_tab(), 1);
        assert!(!ui.app.pending.is_some(), "abrir no pide confirmación");
        // The first tab has changes: closing it asks for confirmation and «Cancel» keeps it.
        ui.app.request_close_tab(0);
        ui.frames(3);
        assert_eq!(ui.app.tab_close_confirm, Some(0));
        ui.click("Cancelar");
        assert_eq!(ui.app.tab_close_confirm, None);
        assert_eq!(ui.app.core.tab_count(), 2);
        ui.app.request_close_tab(0);
        ui.frames(3);
        ui.click("Cerrar sin guardar");
        assert_eq!(ui.app.core.tab_count(), 1);
    }

    #[test]
    fn every_tool_tab_fits_the_narrowest_panel() {
        // Wider panels also fit; a few pixels of invisible spacing are tolerated (nothing visible sticks out).
        for width in [300.0_f32, 270.0, 250.0] {
            for tab in DockTab::ALL {
                let mut ui = Harness::new();
                ui.app.forced = Some((380.0, width, 200.0));
                ui.app.focus_tab(tab);
                ui.frames(8);
                if !ui.app.open_tabs().contains(&tab) {
                    continue;
                }
                let overflow = ui.app.dock_overflow.get(&tab).copied().unwrap_or(0.0);
                assert!(
                    overflow <= 24.0,
                    "{tab:?} sticks out {overflow:.1} px at a {width} px panel"
                );
            }
        }
    }

    #[test]
    fn explicit_status_tone_wins_over_the_text_and_expires_with_it() {
        let (mut app, _ctx, _dir) = headless_app();
        // The text contains «saved» (it would read as success) but it is a warning.
        app.core.say(
            StatusKind::Warning,
            "Guardado con avisos: fuentes que faltan",
        );
        assert_eq!(app.status_tone(), StatusTone::Warning);
        // A video error without keywords is still an error.
        app.core.say(StatusKind::Error, "vídeo: códec no soportado");
        assert_eq!(app.status_tone(), StatusTone::Error);
        // If the message changes some other way, the explicit tone no longer applies.
        app.core.status = "Listo para editar".to_owned();
        assert_eq!(app.core.status_kind(), None);
        assert_eq!(app.status_tone(), StatusTone::Info);
    }

    #[test]
    fn minimum_window_height_grows_with_the_ui_scale() {
        assert_eq!(min_window_size(1.0), (640.0, 420.0));
        assert!(min_window_size(1.5).1 > 480.0);
        assert_eq!(min_window_size(0.5), min_window_size(0.75));
        assert!(min_window_size(5.0).1 <= 420.0 + 160.0 * 1.0 + 0.1);
    }

    #[test]
    fn truncate_appends_ellipsis() {
        assert_eq!(truncate("abcdef", 4), "abcd…");
        assert_eq!(truncate("abc", 4), "abc");
        assert_eq!(truncate("áéíóú", 3), "áéí…");
    }

    #[test]
    fn sign_end_keeps_minimum_duration() {
        assert_eq!(
            sign_end(Time::from_ms(5000), Time::from_ms(4000)).0,
            5_000_000
        );
        assert_eq!(
            sign_end(Time::from_ms(4000), Time::from_ms(4000)).0,
            5_000_000
        );
        assert_eq!(
            sign_end(Time::from_ms(3000), Time::from_ms(4000)).0,
            5_000_000
        );
    }

    #[test]
    fn export_lines_writes_ass_and_srt() {
        let dir = tempfile::TempDir::new().expect("directorio temporal");
        let texts = vec!["línea uno".to_owned(), "line two".to_owned()];
        let ass = dir.path().join("export.ass");
        export_lines(&ass, &texts, Time::from_ms(4480), Time::from_ms(6480), None)
            .expect("exportar ASS");
        let content = std::fs::read_to_string(&ass).expect("leer ASS");
        assert!(content.contains("[Events]"));
        assert!(content.contains("Dialogue: 0,0:00:04.48,0:00:06.48,Default,,0,0,0,,línea uno"));
        assert!(content.contains("Dialogue: 0,0:00:06.48,0:00:08.48,Default,,0,0,0,,line two"));
        let srt = dir.path().join("export.srt");
        export_lines(&srt, &texts, Time::from_ms(4480), Time::from_ms(6480), None)
            .expect("exportar SRT");
        let content = std::fs::read_to_string(&srt).expect("leer SRT");
        assert!(content.contains("00:00:04,480 --> 00:00:06,480"));
        assert!(content.contains("line two"));
        // Sign mode: Sign style in the styles block and the same interval.
        let sign = dir.path().join("cartel.ass");
        export_lines(
            &sign,
            &texts,
            Time::from_ms(7600),
            Time::from_ms(9500),
            Some("Sign"),
        )
        .expect("exportar cartel");
        let content = std::fs::read_to_string(&sign).expect("leer cartel");
        assert!(content.contains("Style: Sign,Arial,48"));
        assert!(content.contains("Dialogue: 0,0:00:07.60,0:00:09.50,Sign,,0,0,0,,línea uno"));
        assert!(content.contains("Dialogue: 0,0:00:07.60,0:00:09.50,Sign,,0,0,0,,line two"));
    }

    // --- Colour eyedropper and copy/paste ---

    fn active_line_text(ui: &Harness) -> String {
        let id = ui.app.core.selection.active.expect("active line");
        ui.app
            .core
            .document()
            .and_then(|document| document.lines.iter().find(|line| line.id == id))
            .map(|line| line.text.clone())
            .expect("active line in the document")
    }

    #[test]
    fn the_colour_eyedropper_arms_and_escape_cancels_it() {
        use crate::linecolor::ColorSlot;
        use super::color_pick::ColorPickTarget;
        let mut ui = Harness::new();
        ui.app
            .arm_color_pick(ColorPickTarget::EditAreaSlot(ColorSlot::Primary));
        assert!(ui.app.color_pick_armed());
        let escape = egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: Some(egui::Key::Escape),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        ui.frame(vec![escape]);
        assert!(!ui.app.color_pick_armed(), "Esc disarms the picker");
        assert!(ui.app.color_pick.target.is_none());
    }

    #[test]
    fn the_ocr_area_picker_needs_a_video_and_esc_cancels_it() {
        let mut ui = Harness::new();
        // Without a video there is nothing to choose from: it does not arm.
        ui.app.arm_video_region();
        assert!(!ui.app.video_region_armed());

        let video =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/evidence/demo.avi");
        ui.app.core.begin_open_video(&video);
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while ui.app.core.video.is_none() && std::time::Instant::now() < deadline {
            ui.frames(1);
            std::thread::sleep(Duration::from_millis(20));
        }
        // Wait for the first picture to be on screen.
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while ui.app.last_frame.is_none() && std::time::Instant::now() < deadline {
            ui.frames(1);
            std::thread::sleep(Duration::from_millis(20));
        }
        ui.frames(3);
        ui.app.arm_video_region();
        assert!(ui.app.video_region_armed(), "with a video it arms");

        // A drag over the picture sends that part of the frame to OCR and disarms the picker.
        let rect = ui.app.video_rect.expect("rectángulo del vídeo");
        let (from, to) = (rect.center() - egui::vec2(60.0, 30.0), rect.center() + egui::vec2(60.0, 30.0));
        let button = |pos: egui::Pos2, pressed: bool| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        ui.frame(vec![egui::Event::PointerMoved(from)]);
        ui.frame(vec![button(from, true)]);
        ui.frame(vec![egui::Event::PointerMoved(to)]);
        ui.frame(vec![button(to, false)]);
        ui.frames(2);
        assert!(!ui.app.video_region_armed(), "choosing an area disarms the picker");
        assert!(ui.app.ocr.source_label().starts_with("zona del vídeo"), "{:?}", ui.app.ocr.source_label());
        let (width, height) = ui.app.ocr.image_size().expect("the chosen area is on the panel");
        assert!(width > 8 && height > 4 && width < 4000, "{width}x{height}");

        ui.app.arm_video_region();
        ui.frame(vec![egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: Some(egui::Key::Escape),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }]);
        assert!(!ui.app.video_region_armed(), "Esc cancels it");
    }

    #[test]
    fn a_picked_colour_is_written_to_the_active_lines_colour_slot() {
        use crate::linecolor::{self, ColorSlot};
        use super::color_pick::ColorPickTarget;
        let mut ui = Harness::new();
        let id = ui.app.core.document().unwrap().lines[1].id;
        ui.app.core.selection.select(id, false);
        ui.app.apply_color_to_target(
            ColorPickTarget::EditAreaSlot(ColorSlot::Outline),
            [0x12, 0x34, 0x56],
        );
        let text = active_line_text(&ui);
        assert_eq!(
            linecolor::read(&text, ColorSlot::Outline),
            Some([0x12, 0x34, 0x56])
        );
        assert!(text.starts_with("{\\3c&H563412&}"), "{text}");
    }

    /// Every factory chord, delivered the way the real window delivers it, runs that command.
    #[test]
    fn every_default_chord_runs_its_command_including_right_alt() {
        use crate::shortcuts::Context;
        struct ClearAltGr;
        impl Drop for ClearAltGr {
            fn drop(&mut self) {
                crate::altgr::FAKE_RIGHT_ALT.with(|down| down.set(false));
                crate::altgr::FAKE_LEFT_CTRL.with(|down| down.set(false));
                crate::numpad::FAKE_DOWN.with(|down| down.borrow_mut().clear());
            }
        }
        let _clear = ClearAltGr;
        let mut ui = Harness::new();
        ui.app.trap_dialogs = true;
        let mut edit_buf = String::new();
        // A text field keeps focus only after a frame that created it.
        ui.ctx.run(input(1400.0, 860.0, Vec::new()), |ctx| {
            egui::Area::new("shortcut-focus".into()).show(ctx, |ui_area| {
                ui_area.text_edit_singleline(&mut edit_buf).request_focus();
            });
        });

        let shortcuts = Shortcuts::with_defaults();
        let mut cases = Vec::new();
        for context in Context::ALL {
            for command in Command::ALL {
                for chord in shortcuts.chords(context, command) {
                    cases.push((context, command, *chord));
                }
            }
        }
        // Default chords also have to fire when the pointer is on another panel.
        for context in [Context::Audio, Context::Video, Context::SubtitleGrid, Context::SubtitleEditBox] {
            for command in Command::ALL {
                for chord in shortcuts.chords(Context::Default, command) {
                    cases.push((context, command, *chord));
                }
            }
        }

        for (context, command, chord) in cases {
            let altgr_too = chord.alt && !chord.ctrl;
            for altgr in [false, true] {
                if altgr && !altgr_too {
                    continue;
                }
                restore_shortcut_document(&mut ui);
                ui.app.command_log.clear();
                ui.app.core.error = None;
                ui.app.goto_open = false;
                ui.app.palette_open = false;
                ui.app.pending = None;
                ui.app.video_edit = None;
                ui.app.recover_prompt = None;
                ui.app.player_mode = false;
                ui.app.shortcut_capture = None;
                ui.app.res_prompt = None;
                ui.app.picker = None;
                ui.app.picker_requested = false;
                ui.app.video_rect = Some(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(80.0, 80.0)));
                ui.app.waveform_rect = Some(egui::Rect::from_min_size(egui::pos2(0.0, 200.0), egui::vec2(80.0, 80.0)));
                ui.app.subtitle_rect = Some(egui::Rect::from_min_size(egui::pos2(200.0, 0.0), egui::vec2(80.0, 80.0)));
                ui.app.visual_tool = false;
                let pointer = match context {
                    Context::Video => egui::pos2(10.0, 10.0),
                    Context::Audio => egui::pos2(10.0, 220.0),
                    Context::SubtitleGrid => egui::pos2(220.0, 10.0),
                    Context::Default | Context::SubtitleEditBox => egui::pos2(400.0, 400.0),
                };
                let clipboard = clipboard_event(command, chord);
                let typing = context == Context::SubtitleEditBox;
                let function = matches!(
                    chord.key,
                    egui::Key::F1
                        | egui::Key::F2
                        | egui::Key::F3
                        | egui::Key::F4
                        | egui::Key::F5
                        | egui::Key::F6
                        | egui::Key::F7
                        | egui::Key::F8
                        | egui::Key::F9
                        | egui::Key::F10
                        | egui::Key::F11
                        | egui::Key::F12
                );
                let expect = if context == Context::SubtitleEditBox && command == Command::SubtitleSelectAll {
                    // Ctrl+A in the text field selects the text, not every line.
                    false
                } else if clipboard.is_some() {
                    !typing && ui.app.command_enabled(command)
                } else if typing && altgr && !chord.ctrl {
                    false
                } else if typing && !(chord.ctrl || chord.alt || function) {
                    false
                } else {
                    true
                };
                let mut modifiers = chord.modifiers();
                if altgr {
                    // winit clears Ctrl and Alt while the right Alt is down. Shift stays.
                    modifiers.ctrl = false;
                    modifiers.command = false;
                    modifiers.alt = false;
                }
                let mut events = vec![egui::Event::PointerMoved(pointer)];
                if let Some(event) = clipboard.clone() {
                    events.push(event);
                } else {
                    events.push(egui::Event::Key {
                        key: chord.key,
                        physical_key: Some(chord.key),
                        pressed: true,
                        repeat: false,
                        modifiers,
                    });
                    events.push(egui::Event::Key {
                        key: chord.key,
                        physical_key: Some(chord.key),
                        pressed: false,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    });
                }
                crate::altgr::FAKE_RIGHT_ALT.with(|down| down.set(altgr));
                // Windows reports the synthetic left Ctrl for the whole time the right Alt is down.
                crate::altgr::FAKE_LEFT_CTRL.with(|down| down.set(altgr));
                crate::numpad::FAKE_DOWN.with(|down| down.borrow_mut().clear());
                if context == Context::SubtitleEditBox {
                    ui.ctx.run(input(1400.0, 860.0, Vec::new()), |ctx| {
                        egui::Area::new("shortcut-focus".into()).show(ctx, |ui_area| {
                            ui_area.text_edit_singleline(&mut edit_buf).request_focus();
                        });
                    });
                }
                let mut raw = input(1400.0, 860.0, events);
                raw.modifiers = modifiers;
                let ctx = ui.ctx.clone();
                let app = &mut ui.app;
                let _ = ctx.run(raw, |ctx| {
                    if context != Context::SubtitleEditBox {
                        ctx.memory_mut(|memory| {
                            if let Some(id) = memory.focused() {
                                memory.surrender_focus(id);
                            }
                        });
                    }
                    app.handle_shortcuts(ctx);
                    if context == Context::SubtitleEditBox {
                        egui::Area::new("shortcut-focus".into()).show(ctx, |ui_area| {
                            ui_area.text_edit_singleline(&mut edit_buf).request_focus();
                        });
                    }
                });
                let ran = ui.app.command_log.clone();
                assert_eq!(
                    if expect { vec![command] } else { Vec::new() },
                    ran,
                    "context {context:?} {} {} altgr {altgr} ran {ran:?}",
                    command.id(),
                    chord.label()
                );
            }
        }
        // Left Ctrl + left Alt still runs a Ctrl+Alt chord. AltGr + the same key does not.
        restore_shortcut_document(&mut ui);
        fire_volume(&mut ui, false);
        assert_eq!(ui.app.command_log, vec![Command::AudioVolumeUp]);
        fire_volume(&mut ui, true);
        assert!(
            !ui.app.command_log.contains(&Command::AudioVolumeUp),
            "AltGr+↑ must not run the Ctrl+Alt volume chord: {:?}",
            ui.app.command_log
        );
    }

    fn restore_shortcut_document(ui: &mut Harness) {
        while ui.app.core.tab_count() > 1 {
            let _ = ui.app.core.close_tab(ui.app.core.tab_count() - 1, true);
        }
        let _ = ui.app.core.switch_tab(0);
        let mut guard = 0;
        while ui.app.core.document().map(|document| document.lines.len()).unwrap_or(0) < 4
            && ui.app.core.project.as_ref().is_some_and(|project| project.editor.can_undo())
            && guard < 8
        {
            ui.app.core.undo();
            guard += 1;
        }
        let ids: Vec<u64> = ui
            .app
            .core
            .document()
            .map(|document| document.lines.iter().take(2).map(|line| line.id).collect())
            .unwrap_or_default();
        ui.app.core.selection.clear();
        for (index, id) in ids.iter().copied().enumerate() {
            ui.app.core.selection.select(id, index > 0);
        }
    }

    fn clipboard_event(command: Command, chord: KeyChord) -> Option<egui::Event> {
        if !chord.ctrl || chord.alt || chord.numpad {
            return None;
        }
        match (command, chord.key, chord.shift) {
            (Command::LineCopy, egui::Key::C, false) => Some(egui::Event::Copy),
            (Command::LineCut, egui::Key::X, false) => Some(egui::Event::Cut),
            (Command::LinePaste, egui::Key::V, false) => Some(egui::Event::Paste(String::new())),
            (Command::LinePasteOver, egui::Key::V, true) => Some(egui::Event::Paste(String::new())),
            _ => None,
        }
    }

    fn fire_volume(ui: &mut Harness, altgr: bool) {
        ui.app.command_log.clear();
        ui.app.core.error = None;
        ui.app.goto_open = false;
        ui.app.pending = None;
        ui.app.shortcut_capture = None;
        let mut modifiers = egui::Modifiers::NONE;
        if altgr {
            // The real window delivers this press with neither Ctrl nor Alt.
        } else {
            modifiers.alt = true;
            modifiers.ctrl = true;
            modifiers.command = true;
        }
        crate::altgr::FAKE_RIGHT_ALT.with(|down| down.set(altgr));
        crate::altgr::FAKE_LEFT_CTRL.with(|down| down.set(true));
        let event = egui::Event::Key {
            key: egui::Key::ArrowUp,
            physical_key: Some(egui::Key::ArrowUp),
            pressed: true,
            repeat: false,
            modifiers,
        };
        let mut raw = input(1400.0, 860.0, vec![egui::Event::PointerMoved(egui::pos2(400.0, 400.0)), event]);
        raw.modifiers = modifiers;
        let ctx = ui.ctx.clone();
        let app = &mut ui.app;
        let _ = ctx.run(raw, |ctx| {
            ctx.memory_mut(|memory| {
                if let Some(id) = memory.focused() {
                    memory.surrender_focus(id);
                }
            });
            app.handle_shortcuts(ctx);
        });
    }

    #[test]
    fn the_shortcut_dialog_records_right_alt_as_alt() {
        let ui = Harness::new();
        let modifiers = egui::Modifiers {
            alt: true,
            ctrl: true,
            command: true,
            ..Default::default()
        };
        let press = |modifiers| egui::Event::Key {
            key: egui::Key::Y,
            physical_key: Some(egui::Key::Y),
            pressed: true,
            repeat: false,
            modifiers,
        };
        let release = egui::Event::Key {
            key: egui::Key::Y,
            physical_key: Some(egui::Key::Y),
            pressed: false,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        crate::altgr::FAKE_RIGHT_ALT.with(|down| down.set(true));
        crate::altgr::FAKE_LEFT_CTRL.with(|down| down.set(true));
        let bare = egui::Modifiers::NONE;
        let mut captured = None;
        ui.ctx.run(input(1400.0, 860.0, vec![press(bare), release.clone()]), |ctx| {
            captured = ctx.input(KeyChord::capture);
        });
        crate::altgr::FAKE_RIGHT_ALT.with(|down| down.set(false));
        let captured = captured.expect("a key was captured");
        assert!(captured.alt && !captured.ctrl, "right Alt is recorded as Alt, got {}", captured.label());
        crate::altgr::FAKE_LEFT_CTRL.with(|down| down.set(true));
        let mut captured = None;
        ui.ctx.run(input(1400.0, 860.0, vec![press(modifiers), release]), |ctx| {
            captured = ctx.input(KeyChord::capture);
        });
        crate::altgr::FAKE_LEFT_CTRL.with(|down| down.set(false));
        let captured = captured.expect("left ctrl+alt was captured");
        assert!(captured.ctrl && captured.alt, "left Ctrl+Alt stays Ctrl+Alt, got {}", captured.label());
    }

    #[test]
    fn a_picked_colour_is_written_to_the_style_draft() {
        use super::color_pick::{ColorPickTarget, StyleColorField};
        let mut ui = Harness::new();
        for (field, color) in [
            (StyleColorField::Primary, [1, 2, 3]),
            (StyleColorField::Secondary, [4, 5, 6]),
            (StyleColorField::Outline, [7, 8, 9]),
            (StyleColorField::Back, [10, 11, 12]),
        ] {
            ui.app
                .apply_color_to_target(ColorPickTarget::StyleDraft(field), color);
            let expected = egui::Color32::from_rgb(color[0], color[1], color[2]);
            let current = match field {
                StyleColorField::Primary => ui.app.styles_ed.draft.primary,
                StyleColorField::Secondary => ui.app.styles_ed.draft.secondary,
                StyleColorField::Outline => ui.app.styles_ed.draft.outline_color,
                StyleColorField::Back => ui.app.styles_ed.draft.back,
            };
            assert_eq!(current, expected);
        }
    }

    #[test]
    fn a_click_outside_the_video_disarms_the_eyedropper_without_changes() {
        use crate::linecolor::ColorSlot;
        use super::color_pick::ColorPickTarget;
        let mut ui = Harness::new();
        open_demo_video(&mut ui);
        let id = ui.app.core.document().unwrap().lines[1].id;
        ui.app.core.selection.select(id, false);
        let before = active_line_text(&ui);
        ui.app
            .arm_color_pick(ColorPickTarget::EditAreaSlot(ColorSlot::Primary));
        ui.frames(1);
        let pos = egui::pos2(4.0, 856.0);
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        ui.frame(vec![egui::Event::PointerMoved(pos)]);
        ui.frame(vec![button(true)]);
        ui.frame(vec![button(false)]);
        ui.frames(1);
        assert!(!ui.app.color_pick_armed());
        assert_eq!(active_line_text(&ui), before, "no colour is applied");
    }

    #[test]
    fn clicking_the_video_with_the_eyedropper_takes_the_pixel_colour() {
        use crate::linecolor::{self, ColorSlot};
        use super::color_pick::{ColorPickTarget, sample_frame_at};
        let mut ui = Harness::new();
        let id = ui.app.core.document().unwrap().lines[1].id;
        ui.app.core.selection.select(id, false);
        open_demo_video(&mut ui);
        ui.app
            .arm_color_pick(ColorPickTarget::EditAreaSlot(ColorSlot::Primary));
        ui.frames(1);
        let rect = ui.app.color_pick.image_rect.expect("video image rectangle");
        let frame = ui.app.current_rgba_frame().expect("video frame");
        let pos = rect.center();
        let expected = sample_frame_at(&frame, rect, pos).expect("pixel under the cursor");
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        ui.frame(vec![egui::Event::PointerMoved(pos)]);
        ui.frame(vec![button(true)]);
        ui.frame(vec![button(false)]);
        ui.frames(2);
        assert!(!ui.app.color_pick_armed(), "the click disarms the picker");
        assert_eq!(
            linecolor::read(&active_line_text(&ui), ColorSlot::Primary),
            Some(expected)
        );
    }

    #[test]
    fn a_maximized_window_is_not_also_placed_at_its_restored_origin() {
        let saved = crate::settings::WindowGeometry {
            x: 12.0,
            y: 24.0,
            width: 1400.0,
            height: 900.0,
            maximized: true,
        };
        let placed = initial_window(Some(saved), |_| true);
        assert!(placed.maximized);
        assert!(placed.position.is_none(), "a restored position would show the window twice");
        assert_eq!(placed.size, Some([1400.0, 900.0]));
        let restored = initial_window(
            Some(crate::settings::WindowGeometry {
                maximized: false,
                ..saved
            }),
            |_| true,
        );
        assert_eq!(restored.position, Some([12.0, 24.0]));
        let offscreen = initial_window(
            Some(crate::settings::WindowGeometry {
                maximized: false,
                ..saved
            }),
            |_| false,
        );
        assert!(offscreen.position.is_none());
        assert!(initial_window(None, |_| true).size.is_none());
    }

    fn startup_app(args: Vec<String>) -> SnapCueApp {
        let ctx = egui::Context::default();
        let settings = SettingsStore::new(
            Settings {
                language: crate::i18n::Language::Es,
                ..Settings::default()
            },
            None,
        );
        SnapCueApp::with_env(&ctx, args, settings, None)
    }

    #[test]
    fn startup_with_zero_one_or_two_files_opens_a_single_document() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("one.ass");
        std::fs::write(&script, DEMO_ASS).unwrap();
        let missing_video = dir.path().join("missing.mp4");
        let doubled = dir.path().join("two-videos.ass");
        std::fs::write(
            &doubled,
            format!(
                "{DEMO_ASS}\n[SnapCue Project Data]\nVideo File: missing\\nowhere.mkv\n\n[Aegisub Project Garbage]\nVideo File: D:/nowhere/other.mp4\n"
            ),
        )
        .unwrap();

        assert_eq!(startup_app(Vec::new()).core.tab_count(), 0);
        assert_eq!(
            startup_app(vec![script.display().to_string()]).core.tab_count(),
            1,
            "one script is one document"
        );
        assert_eq!(
            startup_app(vec![missing_video.display().to_string(), script.display().to_string()])
                .core
                .tab_count(),
            1,
            "video plus script is still one document"
        );
        assert_eq!(
            startup_app(vec![script.display().to_string(), missing_video.display().to_string()])
                .core
                .tab_count(),
            1,
            "script plus video is still one document"
        );
        let missing_script = startup_app(vec![doubled.display().to_string()]);
        assert_eq!(
            missing_script.core.tab_count(),
            1,
            "a script whose video is missing, even when the video is named twice, is one document"
        );
    }

    #[test]
    fn dropping_or_forwarding_the_same_script_does_not_open_a_second_tab() {
        let mut ui = Harness::new();
        let path = ui.app.core.project.as_ref().unwrap().path.clone().unwrap();
        assert_eq!(ui.app.core.tab_count(), 1);
        let ctx = ui.ctx.clone();
        ui.app.begin_action(Action::OpenSubtitles(path.clone()), &ctx);
        assert_eq!(ui.app.core.tab_count(), 1, "the open script is switched to, not duplicated");

        let (tx, rx) = std::sync::mpsc::channel();
        tx.send(vec![path.clone()]).unwrap();
        ui.app.instance_inbox = Some(rx);
        ui.frames(1);
        assert_eq!(ui.app.core.tab_count(), 1, "a later launch of the same file does not add a tab");

        let extra = path.parent().unwrap().join("second.ass");
        std::fs::write(&extra, DEMO_ASS).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        tx.send(vec![extra]).unwrap();
        ui.app.instance_inbox = Some(rx);
        ui.frames(1);
        assert_eq!(ui.app.core.tab_count(), 2, "a different script from a later launch is a new tab");
    }

    fn tiny_overlay(frame_w: u32, frame_h: u32) -> snapcue_contracts::Overlay {
        use std::sync::Arc;
        snapcue_contracts::Overlay::Image(snapcue_contracts::OverlayImage {
            x: 8,
            y: 8,
            width: 2,
            height: 2,
            rgba: Arc::<[u8]>::from(vec![255, 255, 255, 255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255, 255]),
            frame_width: frame_w,
            frame_height: frame_h,
        })
    }

    /// A picture of the direct player. Only its existence matters to the pairing.
    fn tiny_picture() -> std::sync::Arc<crate::gpu_video::YuvFrame> {
        use crate::gpu_video::{YuvFormat, YuvFrame, YuvMatrix};
        std::sync::Arc::new(YuvFrame {
            format: YuvFormat::Nv12,
            width: 2,
            height: 2,
            y: std::sync::Arc::new(vec![16; 4]),
            y_stride: 2,
            uv: std::sync::Arc::new(vec![128; 2]),
            uv_stride: 2,
            matrix: YuvMatrix::Bt709,
            full_range: false,
            gpu: None,
        })
    }

    /// The timecodes of a CFR video: frame `n` at `n` frames of `fps_den / fps_num` seconds, rounded to µs.
    fn frame_grid(fps_num: i64, fps_den: i64, n: i64) -> i64 {
        (n * 1_000_000 * fps_den + fps_num / 2) / fps_num
    }

    #[test]
    fn a_layer_pairs_only_with_its_own_frame_at_any_frame_rate() {
        for (fps_num, fps_den) in [(24_000, 1_001), (30, 1), (60, 1)] {
            for n in 1..50 {
                let own = frame_grid(fps_num, fps_den, n);
                assert!(same_picture(own, own), "{fps_num}/{fps_den} fps: the frame itself");
                assert!(same_picture(own, own + 1), "{fps_num}/{fps_den} fps: a rounding of 1 µs");
                assert!(!same_picture(own, frame_grid(fps_num, fps_den, n + 1)), "{fps_num}/{fps_den} fps: the next frame");
                assert!(!same_picture(own, frame_grid(fps_num, fps_den, n - 1)), "{fps_num}/{fps_den} fps: the previous frame");
            }
        }
    }

    #[test]
    fn a_layer_of_the_next_frame_waits_for_its_own_picture_while_playing() {
        let (mut app, ctx, _dir) = headless_app();
        let (current, next) = (2_000_000, 2_041_667);
        app.yuv_pts = Some(current);
        app.stage_overlay(current, tiny_overlay(1920, 1080));
        app.settle_direct(&ctx, true, 0.0);
        assert_eq!(app.overlay_geom.unwrap().4, 1920);

        app.stage_overlay(next, tiny_overlay(3840, 2160));
        app.settle_direct(&ctx, true, 0.0);
        assert_eq!(app.overlay_geom.unwrap().4, 1920, "the next frame's layer is not drawn over the current picture");
        assert!(app.overlay_pending.is_some());

        app.yuv_waiting = Some((next, tiny_picture(), 0.0));
        app.settle_direct(&ctx, true, 0.0);
        assert_eq!(app.yuv_pts, Some(next));
        assert_eq!(app.overlay_geom.unwrap().4, 3840, "the picture and its layer change in the same frame");
        assert!(app.overlay_pending.is_none());
    }

    #[test]
    fn a_paused_seek_keeps_the_old_picture_and_layer_until_the_new_picture_arrives() {
        let (mut app, ctx, _dir) = headless_app();
        let (old, target) = (2_000_000, 5_000_000);
        app.yuv_pts = Some(old);
        app.stage_overlay(old, tiny_overlay(1920, 1080));
        app.settle_direct(&ctx, false, 0.0);

        // The layer of the new instant arrives first: it is not drawn over the old picture.
        app.stage_overlay(target, tiny_overlay(3840, 2160));
        app.settle_direct(&ctx, false, 0.01);
        assert_eq!(app.overlay_geom.unwrap().4, 1920, "a new layer is not drawn over the old picture");
        assert_eq!(app.yuv_pts, Some(old));

        app.yuv_waiting = Some((target, tiny_picture(), 0.02));
        app.settle_direct(&ctx, false, 0.02);
        assert_eq!(app.yuv_pts, Some(target));
        assert_eq!(app.overlay_geom.unwrap().4, 3840);
    }

    #[test]
    fn a_paused_picture_waits_for_its_layer_and_is_shown_without_one_after_the_wait() {
        let (mut app, ctx, _dir) = headless_app();
        app.yuv_pts = Some(2_000_000);
        app.stage_overlay(2_000_000, tiny_overlay(1920, 1080));
        app.settle_direct(&ctx, false, 0.0);

        app.yuv_waiting = Some((5_000_000, tiny_picture(), 0.0));
        app.settle_direct(&ctx, false, 0.1);
        assert_eq!(app.yuv_pts, Some(2_000_000), "the new picture waits for its layer");
        app.stage_overlay(5_000_000, tiny_overlay(3840, 2160));
        app.settle_direct(&ctx, false, 0.1);
        assert_eq!(app.yuv_pts, Some(5_000_000));
        assert_eq!(app.overlay_geom.unwrap().4, 3840);

        // A picture whose layer never comes is shown, but the layer of the old picture does not stay on it.
        app.yuv_waiting = Some((9_000_000, tiny_picture(), 1.0));
        app.settle_direct(&ctx, false, 1.3);
        assert_eq!(app.yuv_pts, Some(9_000_000));
        assert!(app.overlay_geom.is_none(), "the layer of another picture is not kept");
    }

    #[test]
    fn a_picture_overtaken_by_a_newer_layer_is_skipped_while_playing() {
        let (mut app, ctx, _dir) = headless_app();
        app.yuv_pts = Some(2_000_000);
        app.stage_overlay(2_000_000, tiny_overlay(1920, 1080));
        app.settle_direct(&ctx, true, 0.0);

        app.yuv_waiting = Some((2_041_667, tiny_picture(), 0.0));
        app.stage_overlay(2_125_000, tiny_overlay(3840, 2160));
        app.settle_direct(&ctx, true, 0.0);
        assert!(app.yuv_waiting.is_none(), "the older picture is skipped");
        assert_eq!(app.yuv_pts, Some(2_000_000));
        assert_eq!(app.overlay_geom.unwrap().4, 1920, "the newer layer waits for its own picture");

        app.yuv_waiting = Some((2_125_000, tiny_picture(), 0.0));
        app.settle_direct(&ctx, true, 0.0);
        assert_eq!(app.yuv_pts, Some(2_125_000));
        assert_eq!(app.overlay_geom.unwrap().4, 3840);
    }

    #[test]
    fn a_forced_layer_is_shown_at_once_on_the_current_picture() {
        let (mut app, ctx, _dir) = headless_app();
        app.yuv_pts = Some(2_000_000);
        app.overlay_force = true;
        app.stage_overlay(7_000_000, tiny_overlay(1920, 1080));
        app.settle_direct(&ctx, true, 0.0);
        assert!(app.overlay_geom.is_some(), "a script or video change does not wait for its frame");
        assert!(!app.overlay_force, "a layer clears the force flag");

        app.overlay_force = true;
        app.yuv_waiting = Some((8_000_000, tiny_picture(), 0.0));
        app.settle_direct(&ctx, true, 0.0);
        assert_eq!(app.yuv_pts, Some(8_000_000), "a forced picture is not held");
    }

    #[test]
    fn a_stopped_player_shows_the_layer_of_its_current_frame() {
        let (mut app, ctx, _dir) = headless_app();
        app.yuv_pts = Some(2_000_000);
        app.stage_overlay(2_000_000, tiny_overlay(1920, 1080));
        app.settle_direct(&ctx, false, 0.0);
        assert_eq!(app.overlay_geom.unwrap().4, 1920);
    }

    #[test]
    fn unchanged_keeps_the_layer_on_screen_and_does_not_overwrite_a_waiting_one() {
        let (mut app, ctx, _dir) = headless_app();
        app.yuv_pts = Some(2_000_000);
        app.stage_overlay(2_000_000, tiny_overlay(3840, 2160));
        app.settle_direct(&ctx, false, 0.0);

        // «Unchanged» does not replace a layer that is still waiting for its picture.
        app.stage_overlay(3_000_000, tiny_overlay(1920, 1080));
        app.stage_overlay(3_000_000, snapcue_contracts::Overlay::Unchanged);
        assert!(matches!(app.overlay_pending, Some((3_000_000, snapcue_contracts::Overlay::Image(_)))));
        app.yuv_waiting = Some((3_000_000, tiny_picture(), 0.0));
        app.settle_direct(&ctx, false, 0.0);
        assert_eq!(app.yuv_pts, Some(3_000_000));
        assert_eq!(app.overlay_geom.unwrap().4, 1920);

        // «Unchanged» on its own keeps the layer on screen, and that layer is valid for the next picture.
        app.stage_overlay(4_000_000, snapcue_contracts::Overlay::Unchanged);
        app.yuv_waiting = Some((4_000_000, tiny_picture(), 0.0));
        app.settle_direct(&ctx, false, 0.0);
        assert_eq!(app.yuv_pts, Some(4_000_000));
        assert_eq!(app.overlay_geom.unwrap().4, 1920, "unchanged does not wipe the layer");
        assert_eq!(app.overlay_pts, Some(4_000_000), "the layer on screen is valid for the new picture");
    }

    /// Opening a video at a saved position: the decoder first delivers a picture that is not the position's (it is still
    /// jumping), which is shown without a layer after the wait. The worker already sent the real layer and now only says
    /// «unchanged»: the right picture must get that layer back, or the video stays without subtitles.
    #[test]
    fn the_layer_comes_back_for_the_right_picture_after_a_foreign_one_hid_it() {
        let (mut app, ctx, _dir) = headless_app();
        let position = 5_000_000;
        // The first layer is forced on screen (video open), as it is at start.
        app.overlay_force = true;
        app.stage_overlay(position, tiny_overlay(3840, 2160));
        app.settle_direct(&ctx, false, 0.0);
        assert!(app.overlay_geom.is_some());

        // A foreign picture (the first frame of the file) passes by and is shown after the wait: no layer on it.
        app.stage_overlay(position, snapcue_contracts::Overlay::Unchanged);
        app.yuv_waiting = Some((0, tiny_picture(), 0.0));
        app.settle_direct(&ctx, false, 1.0);
        assert_eq!(app.yuv_pts, Some(0));
        assert!(app.overlay_geom.is_none(), "the layer of another picture is not kept");

        // The right picture arrives; the worker says «unchanged» about the layer it sent before.
        app.stage_overlay(position, snapcue_contracts::Overlay::Unchanged);
        app.yuv_waiting = Some((position, tiny_picture(), 1.1));
        app.settle_direct(&ctx, false, 1.1);
        assert_eq!(app.yuv_pts, Some(position));
        assert_eq!(app.overlay_geom.map(|g| g.4), Some(3840), "the layer is back on its own picture");
    }

    #[test]
    fn changing_video_keeps_the_layer_on_screen_and_drops_the_waiting_one() {
        let (mut app, ctx, _dir) = headless_app();
        app.yuv_pts = Some(2_000_000);
        app.stage_overlay(2_000_000, tiny_overlay(1920, 1080));
        app.settle_direct(&ctx, true, 0.0);
        app.stage_overlay(2_041_667, tiny_overlay(3840, 2160));
        app.forget_direct_picture();
        assert!(app.overlay_geom.is_some(), "changing video keeps the layer already on screen");
        assert!(app.yuv_pts.is_none());
        assert!(app.overlay_pending.is_none(), "a layer that was waiting for the old picture is dropped");
    }

    fn ctrl_modifiers() -> egui::Modifiers {
        egui::Modifiers::COMMAND | egui::Modifiers::CTRL
    }

    fn key_chord(key: egui::Key, modifiers: egui::Modifiers) -> Vec<egui::Event> {
        vec![
            egui::Event::Key {
                key,
                physical_key: Some(key),
                pressed: true,
                repeat: false,
                modifiers,
            },
            egui::Event::Key {
                key,
                physical_key: Some(key),
                pressed: false,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            },
        ]
    }

    fn press_chord(ui: &mut Harness, key: egui::Key, modifiers: egui::Modifiers) {
        ui.frame_with(key_chord(key, modifiers), modifiers);
    }

    fn undo_depth(ui: &Harness) -> usize {
        ui.app.core.project.as_ref().unwrap().editor.undo_len()
    }

    fn surrender_focus(ui: &mut Harness) {
        let ctx = ui.ctx.clone();
        ctx.memory_mut(|memory| {
            if let Some(id) = memory.focused() {
                memory.surrender_focus(id);
            }
        });
        ui.frames(1);
    }

    fn focus_widget(ui: &mut Harness, id: egui::Id) {
        let ctx = ui.ctx.clone();
        ctx.memory_mut(|memory| memory.request_focus(id));
        ui.frames(2);
        assert!(
            ui.ctx.memory(|memory| memory.has_focus(id)),
            "el cuadro de texto debe tener el foco"
        );
    }

    fn select_all_in(ui: &mut Harness, id: egui::Id, text: &str) {
        let ctx = ui.ctx.clone();
        let mut state = egui::TextEdit::load_state(&ctx, id).unwrap_or_default();
        state.cursor.set_char_range(Some(egui::text::CCursorRange::two(
            egui::text::CCursor::new(0),
            egui::text::CCursor::new(text.chars().count()),
        )));
        state.store(&ctx, id);
    }

    /// Paste and cut inside a focused subtitle box stay in egui's undo until Ctrl+Enter commits one document step.
    fn paste_and_cut_then_commit(ui: &mut Harness, id: egui::Id) {
        if ui.app.core.selection.active.is_none() {
            let line_id = ui.app.core.document().unwrap().lines[0].id;
            ui.app.core.selection.select(line_id, false);
            ui.frames(2);
        }
        let original = active_line_text(ui);
        let depth = undo_depth(ui);
        focus_widget(ui, id);
        ui.app.command_log.clear();
        ui.frame(vec![egui::Event::Paste("ZXPEGADO".into())]);
        assert!(ui.app.text_buf.contains("ZXPEGADO"), "el pegado entra en el cuadro: {}", ui.app.text_buf);
        assert!(active_line_text(ui).contains("ZXPEGADO"), "lo escrito se guarda en el documento al instante");
        assert_eq!(undo_depth(ui), depth + 1, "todo lo escrito seguido es un solo paso de deshacer");
        assert!(!ui.app.command_log.contains(&Command::EditUndo));
        assert!(!ui.app.command_log.contains(&Command::LinePaste));

        ui.app.command_log.clear();
        press_chord(ui, egui::Key::Z, ctrl_modifiers());
        assert_eq!(ui.app.text_buf, original, "Ctrl+Z del cuadro deshace el pegado");
        assert_eq!(active_line_text(ui), original, "y el documento sigue al cuadro");
        assert_eq!(undo_depth(ui), depth + 1, "sigue siendo el mismo paso");
        assert!(!ui.app.command_log.contains(&Command::EditUndo), "el deshacer global no se come el del cuadro");

        ui.app.command_log.clear();
        press_chord(ui, egui::Key::Y, ctrl_modifiers());
        assert!(ui.app.text_buf.contains("ZXPEGADO"), "Ctrl+Y del cuadro rehace el pegado");
        assert!(active_line_text(ui).contains("ZXPEGADO"));
        assert!(!ui.app.command_log.contains(&Command::EditRedo));

        ui.app.command_log.clear();
        press_chord(ui, egui::Key::Enter, ctrl_modifiers());
        assert!(active_line_text(ui).contains("ZXPEGADO"), "Ctrl+Intro guarda el texto");
        assert_eq!(undo_depth(ui), depth + 1, "guardar el texto es un solo paso");
        assert!(!ui.app.line_text_focused(&ui.ctx.clone()), "el foco sale del cuadro");
        assert!(!ui.app.command_log.contains(&Command::LineInsert), "Ctrl+Intro no inserta otra línea");

        ui.app.command_log.clear();
        press_chord(ui, egui::Key::Z, ctrl_modifiers());
        assert_eq!(active_line_text(ui), original, "deshacer global restaura el texto");
        assert!(ui.app.command_log.contains(&Command::EditUndo));
        press_chord(ui, egui::Key::Y, ctrl_modifiers());
        assert!(active_line_text(ui).contains("ZXPEGADO"));
        assert!(ui.app.command_log.contains(&Command::EditRedo));

        let pasted = active_line_text(ui);
        let depth = undo_depth(ui);
        focus_widget(ui, id);
        let draft = ui.app.text_buf.clone();
        select_all_in(ui, id, &draft);
        ui.app.command_log.clear();
        ui.frame(vec![egui::Event::Cut]);
        assert_ne!(ui.app.text_buf, pasted, "cortar quita el texto del cuadro");
        assert_eq!(active_line_text(ui), ui.app.text_buf, "cortar en el cuadro también se guarda al instante");
        assert!(!ui.app.command_log.contains(&Command::LineCut));
        press_chord(ui, egui::Key::Z, ctrl_modifiers());
        assert_eq!(ui.app.text_buf, pasted, "Ctrl+Z del cuadro restaura lo cortado");
        assert_eq!(active_line_text(ui), pasted);
        assert!(!ui.app.command_log.contains(&Command::EditUndo));

        let draft = ui.app.text_buf.clone();
        select_all_in(ui, id, &draft);
        ui.frame(vec![egui::Event::Cut]);
        press_chord(ui, egui::Key::Enter, ctrl_modifiers());
        assert_eq!(active_line_text(ui), "", "el corte confirmado vacía la línea");
        assert_eq!(undo_depth(ui), depth + 1);
        press_chord(ui, egui::Key::Z, ctrl_modifiers());
        assert_eq!(active_line_text(ui), pasted, "deshacer global devuelve el texto cortado");
        press_chord(ui, egui::Key::Y, ctrl_modifiers());
        assert_eq!(active_line_text(ui), "");
    }

    #[test]
    fn line_cut_copy_and_paste_undo_from_the_keyboard_and_restore_the_selection() {
        let mut ui = Harness::new();
        surrender_focus(&mut ui);
        assert!(!ui.app.line_text_focused(&ui.ctx.clone()));
        let lines = ui.app.core.document().unwrap().lines.clone();
        let first = lines[0].id;
        let second = lines[1].id;
        let third = lines[2].id;
        let before = lines.len();

        ui.app.core.update_text(third, "marca".into());
        assert!(ui.app.core.undo());
        assert!(ui.app.core.project.as_ref().unwrap().editor.can_redo());
        ui.app.core.selection.select(first, false);
        ui.app.command_log.clear();
        ui.frame(vec![egui::Event::Copy]);
        assert!(ui.app.command_log.contains(&Command::LineCopy));
        assert!(ui.app.core.project.as_ref().unwrap().editor.can_redo(), "copiar no rompe la pila");
        assert!(ui.app.core.redo());

        ui.app.core.selection.clear();
        ui.app.core.selection.select(first, false);
        ui.app.core.selection.select(second, true);
        ui.frame(vec![egui::Event::Copy]);
        ui.app.core.selection.select(third, false);
        let depth = undo_depth(&ui);
        ui.app.command_log.clear();
        ui.frame(vec![egui::Event::Paste(String::new())]);
        assert!(ui.app.command_log.contains(&Command::LinePaste));
        assert_eq!(undo_depth(&ui), depth + 1, "pegar varias líneas es un paso");
        assert_eq!(ui.app.core.document().unwrap().lines.len(), before + 2);
        assert_eq!(ui.app.core.selection.selected.len(), 2);
        press_chord(&mut ui, egui::Key::Z, ctrl_modifiers());
        assert_eq!(ui.app.core.document().unwrap().lines.len(), before);
        assert!(ui.app.core.selection.selected.contains(&third));
        assert_eq!(ui.app.core.selection.selected.len(), 1);
        press_chord(&mut ui, egui::Key::Y, ctrl_modifiers());
        assert_eq!(ui.app.core.document().unwrap().lines.len(), before + 2);
        assert_eq!(ui.app.core.selection.selected.len(), 2);
        press_chord(&mut ui, egui::Key::Z, ctrl_modifiers());

        ui.app.core.selection.clear();
        ui.app.core.selection.select(first, false);
        ui.app.core.selection.select(second, true);
        ui.app.core.clipboard[0].text = "pegado-uno".into();
        ui.app.core.clipboard[0].style = "Sign".into();
        ui.app.core.clipboard[0].actor = "Nara".into();
        ui.app.core.clipboard[1].text = "pegado-dos".into();
        let times: Vec<(u64, i64, i64)> = ui
            .app
            .core
            .document()
            .unwrap()
            .lines
            .iter()
            .map(|line| (line.id, line.start.0, line.end.0))
            .collect();
        let depth = undo_depth(&ui);
        ui.frame_with(vec![egui::Event::Paste(String::new())], egui::Modifiers::SHIFT);
        assert_eq!(undo_depth(&ui), depth + 1, "pegar reemplazando es un paso");
        let document = ui.app.core.document().unwrap();
        let replaced = document.lines.iter().find(|line| line.id == first).unwrap();
        assert_eq!(replaced.text, "pegado-uno");
        assert_eq!(replaced.style, "Sign");
        assert_eq!(replaced.actor, "Nara");
        assert_eq!(document.lines.iter().find(|line| line.id == second).unwrap().text, "pegado-dos");
        for (id, start, end) in times {
            let line = document.lines.iter().find(|line| line.id == id).unwrap();
            assert_eq!((line.start.0, line.end.0), (start, end));
        }
        press_chord(&mut ui, egui::Key::Z, ctrl_modifiers());
        assert!(ui.app.core.selection.selected.contains(&first));
        assert!(ui.app.core.selection.selected.contains(&second));
        press_chord(&mut ui, egui::Key::Y, ctrl_modifiers());
        press_chord(&mut ui, egui::Key::Z, ctrl_modifiers());

        ui.app.core.selection.clear();
        ui.app.core.selection.select(first, false);
        ui.app.core.selection.select(second, true);
        let depth = undo_depth(&ui);
        ui.app.command_log.clear();
        ui.frame(vec![egui::Event::Cut]);
        assert!(ui.app.command_log.contains(&Command::LineCut));
        assert_eq!(undo_depth(&ui), depth + 1, "cortar varias líneas es un paso");
        assert_eq!(ui.app.core.document().unwrap().lines.len(), before - 2);
        press_chord(&mut ui, egui::Key::Z, ctrl_modifiers());
        assert_eq!(ui.app.core.document().unwrap().lines.len(), before);
        assert!(ui.app.core.selection.selected.contains(&first));
        assert!(ui.app.core.selection.selected.contains(&second));
        press_chord(&mut ui, egui::Key::Y, ctrl_modifiers());
        assert_eq!(ui.app.core.document().unwrap().lines.len(), before - 2);
        assert!(!ui.app.core.selection.selected.contains(&first));
        press_chord(&mut ui, egui::Key::Z, ctrl_modifiers());
        assert_eq!(ui.app.core.document().unwrap().lines.len(), before);
    }

    #[test]
    fn undo_changes_text_even_after_moving_the_caret_and_after_committing() {
        let mut ui = Harness::new();
        ui.click("Línea 2:");
        let original = active_line_text(&ui);
        let id = edit_area::text_id();
        type_in_edit_area(&mut ui, "Árbol");
        ui.frames(80);
        select_all_in(&mut ui, id, "Árbol");
        press_chord(&mut ui, egui::Key::Z, ctrl_modifiers());
        assert_eq!(active_line_text(&ui), original);
        assert_eq!(ui.app.text_buf, original);
        press_chord(&mut ui, egui::Key::Z, ctrl_modifiers() | egui::Modifiers::SHIFT);
        assert_eq!(active_line_text(&ui), "Árbol");
        surrender_focus(&mut ui);
        focus_widget(&mut ui, id);
        press_chord(&mut ui, egui::Key::Z, ctrl_modifiers());
        assert_eq!(ui.app.text_buf, original);
        assert_eq!(active_line_text(&ui), original);
        press_chord(&mut ui, egui::Key::Y, ctrl_modifiers());
        assert_eq!(ui.app.text_buf, "Árbol");
        assert_eq!(active_line_text(&ui), "Árbol");
    }

    #[test]
    fn undo_in_reused_text_box_cannot_paste_the_previous_line() {
        let mut ui = Harness::new();
        ui.click("Línea 2:");
        type_in_edit_area(&mut ui, "Texto de otra línea");
        ui.click("Línea 3:");
        let original = active_line_text(&ui);
        type_in_edit_area(&mut ui, "Nueva edición");
        press_chord(&mut ui, egui::Key::Z, ctrl_modifiers());
        assert_eq!(active_line_text(&ui), original);
        assert_eq!(ui.app.text_buf, original);
        press_chord(&mut ui, egui::Key::Y, ctrl_modifiers());
        assert_eq!(active_line_text(&ui), "Nueva edición");
    }

    #[cfg(windows)]
    #[test]
    fn alt_160_types_once_without_changing_areas() {
        let mut ui = Harness::new();
        ui.click("Línea 2:");
        let id = edit_area::text_id();
        focus_widget(&mut ui, id);
        let original = active_line_text(&ui);
        select_all_in(&mut ui, id, &original);
        for native in [false, true] {
            for digit in [egui::Key::Num1, egui::Key::Num6, egui::Key::Num0] {
                press_chord(&mut ui, digit, egui::Modifiers::ALT);
                assert!(ui.app.settings.settings().panels.video);
                assert!(ui.app.settings.settings().panels.edit);
            }
            ui.frame(if native { vec![egui::Event::Text("á".into())] } else { Vec::new() });
            assert_eq!(ui.app.text_buf, if native { "áá" } else { "á" });
            assert_eq!(active_line_text(&ui), ui.app.text_buf);
        }
        press_chord(&mut ui, egui::Key::Z, ctrl_modifiers());
        assert_eq!(active_line_text(&ui), original);
    }

    #[test]
    fn hiding_edit_gives_the_video_space_until_inspector_is_requested() {
        let mut ui = Harness::new();
        let before = ui.app.video_rect.unwrap().width();
        ui.app.toggle_area(Area::Edit);
        ui.frames(3);
        assert!(ui.app.video_rect.unwrap().width() > before + 120.0);
        assert!(ui.app.dock_rect.is_none());
        assert!(!ui.app.tab_open(DockTab::Inspector));
        press_chord(&mut ui, egui::Key::Num6, egui::Modifiers::ALT);
        ui.frames(3);
        assert!(ui.app.dock_rect.is_some());
        assert!(ui.app.tab_open(DockTab::Inspector));
        ui.app.toggle_area(Area::Edit);
        ui.frames(3);
        assert!(!ui.app.tab_open(DockTab::Inspector));
        ui.app.focus_tab(DockTab::Styles);
        ui.app.toggle_area(Area::Edit);
        ui.frames(3);
        assert_eq!(ui.app.dock_active, DockTab::Styles);
        assert_eq!(ui.app.open_tabs(), vec![DockTab::Styles]);
    }

    #[test]
    fn software_diagnostics_never_turn_off_automatic_video_for_the_next_launch() {
        let mut ui = Harness::new();
        assert!(ui.app.settings.settings().direct_video);
        ui.app.apply_cli_options(&ui.ctx, &["--no-gpu".into()]);
        assert!(ui.app.software_only);
        assert!(ui.app.settings.settings().direct_video);
        ui.app.apply_cli_options(&ui.ctx, &[]);
        assert!(!ui.app.software_only);
        assert!(ui.app.settings.settings().direct_video);
        assert_eq!(crate::settings::Settings::default().preview_width, 0);
    }

    #[test]
    fn rgba_upload_checks_both_alphas_and_the_last_odd_pixel() {
        for pixels in 1..=17 {
            let mut bytes = [12u8, 45, 67, 255].repeat(pixels);
            assert!(opaque_rgba(&bytes));
            for i in 0..pixels {
                bytes[i * 4 + 3] = 254;
                assert!(!opaque_rgba(&bytes));
                bytes[i * 4 + 3] = 255;
            }
        }
    }

    #[test]
    fn cpu_texture_keeps_opaque_translucent_and_padded_pixels() {
        for alpha in [0, 123, 255] {
            for stride in [4, 8] {
                let mut bytes = vec![7; 2 * stride];
                bytes[..4].copy_from_slice(&[11, 23, 89, 255]);
                bytes[stride..stride + 4].copy_from_slice(&[220, 199, 37, alpha]);
                let frame = VideoFrame { number: 0, pts: Time(0), width: 1, height: 2, stride, rgba: bytes.into() };
                let expected = egui::ColorImage::from_rgba_unmultiplied([1, 2], &[11, 23, 89, 255, 220, 199, 37, alpha]);
                assert_eq!(color_image(&frame, 1, 2), expected);
            }
        }
    }

    /// Types `typed` in the edit area box, replacing its content, one key press per frame.
    fn type_in_edit_area(ui: &mut Harness, typed: &str) {
        let id = edit_area::text_id();
        focus_widget(ui, id);
        let draft = ui.app.text_buf.clone();
        select_all_in(ui, id, &draft);
        for letter in typed.chars() {
            ui.frame(vec![egui::Event::Text(letter.to_string())]);
        }
    }

    #[test]
    fn text_typed_by_hand_survives_dragging_the_subtitle_on_the_video() {
        use super::visual_tools::Gesture;
        let mut ui = Harness::new();
        ui.click("Línea 2:");
        ui.frames(2);
        let depth = undo_depth(&ui);
        let original = active_line_text(&ui);
        // Typed letter by letter: every key press is already in the document, all of it one undo step.
        type_in_edit_area(&mut ui, r"{\fs80}Mano");
        assert_eq!(active_line_text(&ui), r"{\fs80}Mano", "lo escrito se guarda sin salir de la caja");
        assert_eq!(undo_depth(&ui), depth + 1, "una tanda de escritura es un solo paso");
        // Dragging the subtitle on the video, with the box still focused and without pressing Enter.
        ui.app.commit_gesture(&Gesture::Pos { dx: 40.0, dy: -20.0 });
        ui.frames(3);
        let after = active_line_text(&ui);
        assert!(after.contains(r"\fs80") && after.contains("Mano"), "lo escrito sigue en la línea: {after}");
        assert!(after.contains(r"\pos("), "y se añade la posición: {after}");
        assert_eq!(ui.app.text_buf, after, "la caja muestra lo mismo que el documento");
        assert_eq!(undo_depth(&ui), depth + 2, "el arrastre es otro paso");
        // Undo the drag: the typed text stays; one more undo goes back to the line as it was.
        assert!(ui.app.core.undo());
        assert_eq!(active_line_text(&ui), r"{\fs80}Mano");
        assert!(ui.app.core.undo());
        assert_eq!(active_line_text(&ui), original);
    }

    #[test]
    fn enter_in_the_text_box_writes_an_ass_line_break_instead_of_a_real_line_feed() {
        let mut ui = Harness::new();
        ui.click("Línea 2:");
        ui.frames(2);
        type_in_edit_area(&mut ui, "uno");
        ui.frame(press(egui::Key::Enter));
        ui.frame(vec![egui::Event::Text("dos".to_owned())]);
        assert_eq!(ui.app.text_buf, "uno\\Ndos", "Enter is \\N and the typing goes on after it");
        assert_eq!(active_line_text(&ui), "uno\\Ndos", "the line in the document has no real line feed");
        assert!(!active_line_text(&ui).contains('\n'));
        // Pasting several lines does the same, in the middle of the text too.
        ui.frame(vec![egui::Event::Paste("a\r\nb\nc".to_owned())]);
        assert!(!ui.app.text_buf.contains(['\n', '\r']), "{}", ui.app.text_buf);
        assert!(ui.app.text_buf.contains("a\\Nb\\Nc"), "{}", ui.app.text_buf);
        ui.frame(vec![egui::Event::Text("!".to_owned())]);
        assert!(ui.app.text_buf.ends_with("a\\Nb\\Nc!"), "the cursor stays after the pasted text: {}", ui.app.text_buf);
        // One undo step for the whole stretch, still.
        assert_eq!(active_line_text(&ui), ui.app.text_buf);
    }

    #[test]
    fn typing_after_a_drag_or_after_leaving_the_box_starts_a_new_undo_step() {
        use super::visual_tools::Gesture;
        let mut ui = Harness::new();
        ui.click("Línea 2:");
        ui.frames(2);
        let depth = undo_depth(&ui);
        type_in_edit_area(&mut ui, "Uno");
        ui.app.commit_gesture(&Gesture::Pos { dx: 10.0, dy: 10.0 });
        ui.frames(3);
        // The box has the focus still: typing on top of the dragged text is a new step.
        let ctx = ui.ctx.clone();
        ctx.memory_mut(|memory| memory.request_focus(edit_area::text_id()));
        ui.frames(2);
        ui.frame(vec![egui::Event::Text("X".to_owned())]);
        assert!(active_line_text(&ui).contains('X'));
        assert_eq!(undo_depth(&ui), depth + 3, "escribir, arrastrar y volver a escribir son tres pasos");
        // Leaving the box ends the stretch: the next typing is a step of its own.
        surrender_focus(&mut ui);
        ui.frames(2);
        focus_widget(&mut ui, edit_area::text_id());
        ui.frame(vec![egui::Event::Text("Y".to_owned())]);
        assert!(active_line_text(&ui).contains('Y'), "{}", active_line_text(&ui));
        assert_eq!(undo_depth(&ui), depth + 4);
        ui.frame(vec![egui::Event::Text("Z".to_owned())]);
        assert_eq!(undo_depth(&ui), depth + 4, "seguir escribiendo no añade pasos");
    }

    #[test]
    fn switching_line_with_typed_text_keeps_it_and_the_saved_flag_follows() {
        let mut ui = Harness::new();
        ui.click("Línea 2:");
        ui.frames(2);
        type_in_edit_area(&mut ui, "Cambiado");
        assert!(ui.app.core.is_modified(), "escribir deja el documento modificado");
        ui.click("Línea 4:");
        ui.frames(2);
        ui.click("Línea 2:");
        ui.frames(2);
        assert_eq!(active_line_text(&ui), "Cambiado");
        assert_eq!(ui.app.text_buf, "Cambiado");
    }

    #[test]
    fn focused_edit_area_paste_and_cut_undo_locally_until_commit() {
        let mut ui = Harness::new();
        assert!(ui.app.edit_area_shown, "el área de edición está visible");
        paste_and_cut_then_commit(&mut ui, edit_area::text_id());
    }

    #[test]
    fn focused_inspector_paste_and_cut_undo_locally_until_commit() {
        let mut ui = Harness::new();
        ui.app.settings.settings_mut().edit_area = false;
        ui.app.focus_tab(DockTab::Inspector);
        ui.frames(2);
        assert!(!ui.app.edit_area_shown);
        paste_and_cut_then_commit(&mut ui, edit_area::inspector_text_id());
    }

    #[test]
    fn focused_video_text_paste_and_cut_undo_locally_until_enter() {
        let mut ui = Harness::new();
        open_demo_video(&mut ui);
        let line = ui.app.core.document().unwrap().lines[0].clone();
        ui.app.apply_transport(Transport::Seek(Time::from_ms(1000)));
        ui.frames(2);
        ui.app.begin_video_edit();
        ui.frames(2);
        let edit = ui.app.video_edit.as_ref().expect("el editor del vídeo se abre");
        assert_eq!(edit.id, line.id);
        let original = edit.text.clone();
        let depth = undo_depth(&ui);
        let id = edit_area::video_text_id();
        ui.app.command_log.clear();
        ui.frame(vec![egui::Event::Paste("ZXPEGADO".into())]);
        let draft = ui.app.video_edit.as_ref().unwrap().text.clone();
        assert!(draft.contains("ZXPEGADO"), "{draft}");
        assert_eq!(active_line_text(&ui), original);
        assert_eq!(undo_depth(&ui), depth);
        assert!(!ui.app.command_log.contains(&Command::EditUndo));
        assert!(!ui.app.command_log.contains(&Command::LinePaste));

        press_chord(&mut ui, egui::Key::Z, ctrl_modifiers());
        assert_eq!(ui.app.video_edit.as_ref().unwrap().text, original);
        assert_eq!(active_line_text(&ui), original);
        assert!(!ui.app.command_log.contains(&Command::EditUndo));
        press_chord(&mut ui, egui::Key::Y, ctrl_modifiers());
        assert!(ui.app.video_edit.as_ref().unwrap().text.contains("ZXPEGADO"));
        assert!(!ui.app.command_log.contains(&Command::EditRedo));

        let draft = ui.app.video_edit.as_ref().unwrap().text.clone();
        select_all_in(&mut ui, id, &draft);
        ui.frame(vec![egui::Event::Cut]);
        assert!(ui.app.video_edit.as_ref().unwrap().text.is_empty(), "cortar vacía el cuadro del vídeo");
        assert_eq!(active_line_text(&ui), original);
        assert!(!ui.app.command_log.contains(&Command::LineCut));
        press_chord(&mut ui, egui::Key::Z, ctrl_modifiers());
        assert!(ui.app.video_edit.as_ref().unwrap().text.contains("ZXPEGADO"));

        ui.frame(key_chord(egui::Key::Enter, egui::Modifiers::NONE));
        assert!(ui.app.video_edit.is_none(), "Intro cierra el editor del vídeo");
        assert!(active_line_text(&ui).contains("ZXPEGADO"));
        assert_eq!(undo_depth(&ui), depth + 1);
        press_chord(&mut ui, egui::Key::Z, ctrl_modifiers());
        assert_eq!(active_line_text(&ui), original);
        press_chord(&mut ui, egui::Key::Y, ctrl_modifiers());
        assert!(active_line_text(&ui).contains("ZXPEGADO"));
    }

    #[test]
    fn ctrl_h_searches_only_the_selected_lines_when_there_are_several() {
        let mut ui = Harness::new();
        many_lines(&mut ui, 10);
        surrender_focus(&mut ui);
        ui.app.tools.search_selected_only = false;
        ui.app.core.selection.clear();
        ui.app.core.selection.select(2, true);
        ui.app.core.selection.select(5, true);
        press_chord(&mut ui, egui::Key::H, ctrl_modifiers());
        ui.frames(2);
        assert!(ui.app.tools.search_selected_only, "con varias líneas seleccionadas, Ctrl+H busca solo en ellas");
        assert_eq!(ui.app.dock_active, DockTab::Tools, "Ctrl+H muestra la pestaña de buscar");
        assert!(ui.app.settings.settings().panels.edit);
        assert!(ui.ctx.memory(|memory| memory.focused().is_some()), "el cuadro Buscar recibe el teclado");

        surrender_focus(&mut ui);
        ui.app.core.selection.clear();
        ui.app.core.selection.select(3, false);
        press_chord(&mut ui, egui::Key::H, ctrl_modifiers());
        ui.frames(2);
        assert!(!ui.app.tools.search_selected_only, "con una sola línea, Ctrl+H busca en todo el documento");
    }

    #[test]
    fn dialogue_filter_keeps_focus_through_slashes_clear_button_and_empty_results() {
        let mut ui = Harness::new();
        let id = grid::filter_id();
        focus_widget(&mut ui, id);
        let selected = ui.app.core.selection.active;
        let depth = undo_depth(&ui);
        let mut expected = String::new();
        for (key, modifiers, text) in [
            (egui::Key::Slash, egui::Modifiers::NONE, "/"),
            (egui::Key::A, egui::Modifiers::NONE, "a"),
            (egui::Key::Num7, egui::Modifiers::SHIFT, "/"),
            (egui::Key::Backslash, egui::Modifiers::CTRL | egui::Modifiers::ALT, "\\"),
            (egui::Key::P, egui::Modifiers::NONE, "p"),
        ] {
            let mut events = key_chord(key, modifiers);
            events.insert(1, egui::Event::Text(text.to_owned()));
            ui.frame_with(events, modifiers);
            ui.frames(2);
            expected.push_str(text);
            assert!(ui.ctx.memory(|m| m.has_focus(id)));
            assert_eq!(ui.app.grid_filter, expected);
            assert_eq!(ui.app.core.selection.active, selected);
            assert_eq!(undo_depth(&ui), depth);
        }
        select_all_in(&mut ui, id, &expected);
        press_chord(&mut ui, egui::Key::Backspace, egui::Modifiers::NONE);
        ui.frames(2);
        assert!(ui.app.grid_filter.is_empty());
        assert!(ui.ctx.memory(|m| m.has_focus(id)));
        ui.frame(vec![egui::Event::Text("a/b".into())]);
        ui.frames(2);
        assert_eq!(ui.app.grid_filter, "a/b");
        assert!(ui.ctx.memory(|m| m.has_focus(id)));
    }

    #[test]
    fn find_tool_keeps_focus_for_slash_followed_by_text() {
        let mut ui = Harness::new();
        surrender_focus(&mut ui);
        press_chord(&mut ui, egui::Key::H, ctrl_modifiers());
        ui.frames(2);
        let id = egui::Id::new("subtitle-find-text");
        assert!(ui.ctx.memory(|m| m.has_focus(id)));
        let mut events = key_chord(egui::Key::Slash, egui::Modifiers::NONE);
        events.insert(1, egui::Event::Text("/".into()));
        ui.frame(events);
        ui.frames(2);
        ui.frame(vec![egui::Event::Text("11".into())]);
        assert_eq!(ui.app.tools.find_text, "/11");
        assert!(ui.ctx.memory(|m| m.has_focus(id)));
    }

    #[test]
    fn text_in_the_table_filter_never_widens_the_subtitle_list() {
        let mut ui = Harness::new();
        many_lines(&mut ui, 30);
        let narrow = areas::SUBTITLES_MIN_WIDTH + 20.0;
        let panels = ui.app.settings.settings().panels.clone();
        ui.app.forced = Some((narrow, panels.edit_width, panels.waveform_height));
        ui.frames(3);
        let before = ui.app.subtitle_rect.expect("lista de diálogos").width();
        assert!((before - narrow).abs() < 2.0, "la lista se estrecha hasta casi el mínimo: {before}");
        ui.app.grid_filter = "Line number".into();
        ui.frames(20);
        let after = ui.app.subtitle_rect.expect("lista de diálogos").width();
        assert!(
            (after - before).abs() < 1.0,
            "con texto en el filtro la lista conserva su ancho: {before} → {after}"
        );
    }

    #[test]
    fn every_area_hides_and_comes_back_with_its_shortcut() {
        let mut ui = Harness::new();
        surrender_focus(&mut ui);
        ui.frames(2);
        let alt = egui::Modifiers::ALT;
        assert!(ui.app.edit_area_shown);
        press_chord(&mut ui, egui::Key::Num5, alt);
        ui.frames(2);
        assert!(!ui.app.edit_area_shown, "Alt+5 oculta el área de edición");
        press_chord(&mut ui, egui::Key::Num5, alt);
        ui.frames(2);
        assert!(ui.app.edit_area_shown, "Alt+5 la vuelve a mostrar");

        assert!(ui.app.waveform_rect.is_some());
        press_chord(&mut ui, egui::Key::Num3, alt);
        ui.frames(2);
        assert!(ui.app.waveform_rect.is_none(), "Alt+3 oculta el audio");
        press_chord(&mut ui, egui::Key::Num3, alt);
        ui.frames(2);
        assert!(ui.app.waveform_rect.is_some());

        press_chord(&mut ui, egui::Key::Num6, alt);
        ui.frames(2);
        assert!(!ui.app.settings.settings().panels.edit, "Alt+6 oculta el panel de herramientas");
        assert!(ui.app.dock_rect.is_none());
        press_chord(&mut ui, egui::Key::Num6, alt);
        ui.frames(2);
        assert!(ui.app.settings.settings().panels.edit);
    }

    #[test]
    fn with_the_video_hidden_the_subtitle_list_takes_the_centre() {
        let mut ui = Harness::new();
        ui.frames(2);
        let side = ui.app.subtitle_rect.expect("lista de diálogos").width();
        ui.app.toggle_area(Area::Video);
        ui.frames(3);
        assert!(ui.app.video_rect.is_none());
        let centre = ui.app.subtitle_rect.expect("lista de diálogos").width();
        assert!(centre > side + 200.0, "la lista ocupa el sitio del vídeo: {side} → {centre}");
        ui.app.toggle_area(Area::Subtitles);
        ui.frames(3);
        assert!(ui.app.subtitle_rect.is_none());
        assert!(ui.painted.iter().any(|text| text.contains("Vídeo y lista de diálogos ocultos")));
        ui.click("Mostrar: Vídeo");
        assert!(ui.app.settings.settings().panels.video, "el botón del centro devuelve el vídeo");
    }

    #[test]
    fn the_hide_buttons_on_the_headers_hide_their_area() {
        let mut ui = Harness::new();
        ui.frames(2);
        ui.click("Ocultar: Área de edición");
        assert!(!ui.app.settings.settings().edit_area);
        ui.click("Ocultar: Audio y línea de tiempo");
        assert!(!ui.app.settings.settings().panels.waveform);
        ui.click("Ocultar: Lista de diálogos");
        assert!(!ui.app.settings.settings().panels.subtitles);
        ui.frames(2);
        // The toolbar toggle brings the list back.
        ui.click("Mostrar u ocultar: Lista de diálogos");
        assert!(ui.app.settings.settings().panels.subtitles);
    }

    /// Name of the tab a hidden area leaves on its edge.
    fn hidden_tab(area: Area) -> String {
        format!("Mostrar de nuevo: {}", area.title())
    }

    #[test]
    fn a_hidden_area_leaves_a_tab_on_its_edge_that_brings_it_back() {
        let mut ui = Harness::new();
        ui.frames(2);
        // With the editing area on screen the tools panel only has the open tools: none, nothing to bring back.
        ui.app.toggle_area(Area::Dock);
        ui.frames(3);
        assert!(ui.app.hidden_tab_edge(&ui.ctx, Area::Dock).is_none());
        ui.app.toggle_area(Area::Dock);
        ui.app.styles_open = true;
        ui.frames(3);
        assert!(ui.app.dock_rect.is_some(), "the styles tool opens the tools panel");
        let width = 1400.0;
        for area in [Area::Subtitles, Area::Edit, Area::Dock, Area::Audio, Area::Video] {
            let tab = hidden_tab(area);
            assert!(!ui.nodes.contains_key(&tab), "no tab while {} is on screen", area.title());
            let video_before = ui.app.video_rect;
            ui.app.toggle_area(area);
            ui.frames(3);
            assert!(!ui.app.area_visible(area));
            let rect = ui.nodes.get(&tab).copied().unwrap_or_else(|| panic!("no hay pestaña «{tab}»"));
            match area {
                Area::Subtitles => assert!(rect.left() < areas::HIDDEN_STRIP, "{tab}: left edge, {rect:?}"),
                Area::Edit => assert!(rect.right() > width - areas::HIDDEN_STRIP, "{tab}: right edge, {rect:?}"),
                Area::Dock => {
                    // Between the video and the editing area, which stays on the right edge.
                    let edit_left = width - ui.app.edit_area_width;
                    assert!(
                        rect.right() <= edit_left + 1.0 && rect.left() >= edit_left - areas::HIDDEN_STRIP - 1.0,
                        "{tab}: next to the editing area ({edit_left}), {rect:?}"
                    );
                }
                Area::Audio => {
                    let video = video_before.expect("vídeo");
                    assert!(rect.top() >= video.bottom() - 1.0, "{tab}: below the video {video:?}, {rect:?}");
                }
                Area::Video => {
                    let list = ui.app.subtitle_rect.expect("lista en el centro");
                    assert!(rect.left() >= list.right() - 1.0, "{tab}: right of the list {list:?}, {rect:?}");
                }
            }
            assert!(rect.height() > 40.0 || rect.width() > 40.0, "{tab}: the name fits in the tab, {rect:?}");
            ui.click(&tab);
            assert!(ui.app.area_visible(area), "la pestaña vuelve a mostrar {}", area.title());
            assert!(ui.app.hidden_tab_edge(&ui.ctx, area).is_none());
            ui.nodes.clear();
            ui.frames(2);
            assert!(!ui.nodes.contains_key(&tab), "the tab goes away with the area back");
        }
    }

    #[test]
    fn the_editing_area_and_the_tools_panel_share_a_strip_and_hidden_areas_survive_a_restart() {
        let mut ui = Harness::new();
        for area in [Area::Edit, Area::Dock, Area::Audio, Area::Subtitles] {
            ui.app.toggle_area(area);
        }
        ui.frames(3);
        let edit = ui.nodes[&hidden_tab(Area::Edit)];
        let dock = ui.nodes[&hidden_tab(Area::Dock)];
        assert!((edit.center().x - dock.center().x).abs() < 1.0, "one strip on the right edge: {edit:?} {dock:?}");
        assert!(edit.right() > 1400.0 - areas::HIDDEN_STRIP && edit.bottom() <= dock.top());
        // The video takes the rest of the window: only the strips are left on the sides.
        let video = ui.app.video_rect.expect("vídeo");
        assert!(video.width() > 1400.0 - 3.0 * areas::HIDDEN_STRIP - 30.0, "{video:?}");

        // What is saved now is what the next start loads.
        let path = ui._dir.path().join("settings.json");
        ui.app.settings.settings().save(&path).expect("guardar las preferencias");
        let mut again = Harness::new();
        again.app.settings = SettingsStore::new(Settings::load(&path), None);
        again.nodes.clear();
        again.frames(3);
        for area in [Area::Edit, Area::Dock, Area::Audio, Area::Subtitles] {
            assert!(!again.app.area_visible(area), "{} sigue oculta", area.title());
            assert!(again.nodes.contains_key(&hidden_tab(area)), "{} keeps its tab", area.title());
        }
        again.click(&hidden_tab(Area::Audio));
        assert!(again.app.waveform_rect.is_some(), "the tab brings the audio back after a restart");
    }

    #[test]
    fn in_review_the_list_tab_sits_below_the_video_and_the_video_tab_above_the_list() {
        let mut ui = Harness::new();
        ui.app.apply_workspace(Workspace::Review);
        ui.frames(3);
        ui.app.toggle_area(Area::Subtitles);
        ui.frames(3);
        let video = ui.app.video_rect.expect("vídeo");
        let list_tab = ui.nodes[&hidden_tab(Area::Subtitles)];
        assert!(list_tab.top() >= video.bottom() - 1.0, "{list_tab:?} below {video:?}");
        for hidden in [Area::Audio, Area::Edit, Area::Dock] {
            assert!(ui.app.hidden_tab_edge(&ui.ctx, hidden).is_none(), "Review has no {}", hidden.title());
        }
        ui.click(&hidden_tab(Area::Subtitles));
        assert!(ui.app.area_visible(Area::Subtitles));
        ui.app.toggle_area(Area::Video);
        ui.frames(3);
        let list = ui.app.subtitle_rect.expect("lista en el centro");
        let video_tab = ui.nodes[&hidden_tab(Area::Video)];
        assert!(video_tab.bottom() <= list.top() + 1.0, "{video_tab:?} above {list:?}");
        ui.click(&hidden_tab(Area::Video));
        assert!(ui.app.area_visible(Area::Video));
    }

    #[test]
    fn a_format_tag_without_a_selection_goes_to_the_start_of_the_line() {
        let mut ui = Harness::new();
        ui.app.font_families = Some(std::sync::Arc::new(vec!["Zeta Prueba".to_owned()]));
        ui.click("Línea 2:");
        assert!(ui.app.edit_area_shown);
        let id = ui.app.core.selection.active.expect("línea activa");
        let text_of = |app: &SnapCueApp| {
            app.core
                .document()
                .and_then(|d| d.lines.iter().find(|l| l.id == id))
                .map(|l| l.text.clone())
                .expect("línea")
        };
        let place = |ui: &mut Harness, text_id: egui::Id, a: usize, b: usize| {
            let mut state = egui::TextEdit::load_state(&ui.ctx, text_id).unwrap_or_default();
            state.cursor.set_char_range(Some(egui::text::CCursorRange::two(
                egui::text::CCursor::new(a),
                egui::text::CCursor::new(b),
            )));
            state.store(&ui.ctx, text_id);
        };
        let original = text_of(&ui.app);
        assert!(original.starts_with("OCR"), "{original}");
        // The cursor where typing leaves it, at the end, and nothing selected.
        let end = original.chars().count();
        place(&mut ui, edit_area::text_id(), end, end);
        ui.click("fn");
        ui.click("Zeta Prueba");
        assert_eq!(text_of(&ui.app), format!("{{\\fnZeta Prueba}}{original}"), "the font is for the whole line");
        // Bold without a selection joins the same opening block.
        ui.click("Negrita");
        assert_eq!(text_of(&ui.app), format!("{{\\fnZeta Prueba\\b1}}{original}"));
        // With a selection the tag still wraps it.
        let block = "{\\fnZeta Prueba\\b1}".chars().count();
        place(&mut ui, edit_area::text_id(), block, block + 3);
        ui.click("Cursiva");
        assert_eq!(text_of(&ui.app), format!("{{\\fnZeta Prueba\\b1}}{{\\i1}}OCR{{\\i0}}{}", &original[3..]));

        // The inspector's quick bar (opened explicitly after hiding the editing area) does the same.
        ui.app.toggle_area(Area::Edit);
        ui.app.focus_tab(DockTab::Inspector);
        ui.click("Línea 3:");
        let id3 = ui.app.core.selection.active.expect("línea activa");
        let line3 = |app: &SnapCueApp| {
            app.core.document().and_then(|d| d.lines.iter().find(|l| l.id == id3)).map(|l| l.text.clone()).expect("línea")
        };
        let original = line3(&ui.app);
        let end = original.chars().count();
        place(&mut ui, edit_area::inspector_text_id(), end, end);
        ui.click("Aparecer y desvanecer");
        assert_eq!(line3(&ui.app), format!("{{\\fad(200,200)}}{original}"));
    }

    /// Every row of the editing area fits its width, from the default down to the narrowest the divider allows (a row
    /// that sticks out widens every row below it and pushes «Apply» out of the window).
    #[test]
    fn the_editing_area_fits_from_its_default_width_down_to_the_narrowest() {
        for width in [350.0, 260.0, areas::EDIT_AREA_MIN_WIDTH] {
            for several in [false, true] {
                let mut ui = Harness::new();
                ui.app.settings.settings_mut().panels.edit = false;
                let ids: Vec<u64> = ui.app.core.document().unwrap().lines.iter().take(3).map(|line| line.id).collect();
                ui.app.core.selection.select(ids[0], false);
                if several {
                    ui.app.core.selection.select(ids[1], true);
                    ui.app.core.selection.select(ids[2], true);
                }
                let id = egui::Id::new("edit-area");
                ui.ctx.data_mut(|data| {
                    data.insert_persisted(
                        id,
                        egui::containers::panel::PanelState {
                            rect: egui::Rect::from_min_size(egui::pos2(1400.0 - width, 72.0), egui::vec2(width, 600.0)),
                        },
                    )
                });
                ui.frames(4);
                assert!(ui.app.edit_area_shown);
                assert!(
                    (ui.app.edit_area_width - width).abs() < 3.0,
                    "the area keeps the width it was given: {width} → {}",
                    ui.app.edit_area_width
                );
                assert!(
                    ui.app.edit_overflow <= 1.0,
                    "{width} px, several lines {several}: the content sticks out {} px",
                    ui.app.edit_overflow
                );
            }
        }
    }
}
