//! Main window (egui/eframe on wgpu): action bar, subtitle
//! list, editing panel, video, waveform/spectrum and transport.
//!
//! All logic lives in [`crate::core`]; here we only draw and translate
//! gestures into operations. `searsub [video] [subtitles]` opens both on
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
use searsub_ai::cloud::CloudQueue;
use searsub_app::{AutomationQueue, ScriptLibrary};
use searsub_contracts::{
    AutomationDialog, AutomationDialogResult, AutomationKind, Cancellation, Document, SubtitleLine,
    Time, VideoFrame,
};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::workspace::{DockTab, Workspace};

mod color_editor;
mod color_pick;
mod video_region;
mod dock;
mod edit_area;
mod edit_panel;
mod font_picker;
mod grid;
mod menu;
mod palette;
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

/// Starts the application (`searsub [video] [subtitles]`).
pub fn run(args: Vec<String>) -> eframe::Result<()> {
    // A second launch hands its files to the window that is already open.
    if forward_to_running_instance(&args) {
        return Ok(());
    }
    // Initial size: the agreed one (1360×860) trimmed to the real screen, so
    // that on laptops (1280×800) the panels fit without clipping.
    let (screen_w, screen_h) = searsub_platform::monitors::monitors()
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
        width = w.max(900.0);
        height = h.max(600.0);
    }
    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([width, height])
        .with_min_inner_size([900.0, 600.0])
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
    // A window created maximized is shown by winit at once, unpainted (grey), and then hidden and shown again.
    // It is created at its restored rectangle instead and `sync_window_chrome` maximizes it after the first frame.
    let options = eframe::NativeOptions {
        viewport,
        renderer: eframe::Renderer::Wgpu,
        persist_window: false,
        ..Default::default()
    };
    eframe::run_native(
        crate::brand::FULL_NAME,
        options,
        Box::new(move |cc| Ok(Box::new(SearSubApp::new(cc, args)))),
    )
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
    let mutex_name = match std::env::var("SNAPCUE_INSTANCE_NAME") {
        Ok(name) if !name.is_empty() => format!("{}-{name}", crate::instance::MUTEX_NAME),
        _ => crate::instance::MUTEX_NAME.to_owned(),
    };
    match crate::instance::claim(crate::instance::ClaimConfig {
        mutex_name,
        port_file: crate::instance::default_port_file(),
        paths,
    }) {
        crate::instance::Role::Secondary => true,
        crate::instance::Role::Primary(primary) => {
            crate::instance::install(primary);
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
    let monitors = searsub_platform::monitors::monitors().ok()?;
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
    search_field: searsub_editor::SearchField,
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
    resample_x: String,
    resample_y: String,
}

impl Default for ToolsState {
    fn default() -> Self {
        Self {
            shift: win_shift::ShiftForm::default(),
            find_text: String::new(),
            replace_text: String::new(),
            search_field: searsub_editor::SearchField::Text,
            match_case: false,
            use_regex: false,
            skip_tags: true,
            search_selected_only: false,
            whole_word: false,
            ignore_accents: false,
            nav_scope: Vec::new(),
            nav_scope_stamp: None,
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
    searsub_platform::paths::data_dir()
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
    overlay_image: Option<searsub_contracts::OverlayImage>,
}

/// Whole application: core + window state.
pub struct SearSubApp {
    core: AppCore,
    texture: Option<egui::TextureHandle>,
    frame_size: [usize; 2],
    pending: Option<Action>,
    allow_close: bool,
    recover_prompt: Option<PathBuf>,
    migrate_prompt: Option<MigratePrompt>,
    waveform_selection: Option<(Time, Time)>,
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
    font_collect_message: Option<String>,
    /// Editing tools panel (Shift Times, Find/Replace, Styles, Resample).
    tools_open: bool,
    styles_open: bool,
    styles_ed: win_styles::StyleEditor,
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
    /// Persistent preferences (`%APPDATA%/SearSubAI/settings.json`).
    settings: SettingsStore,
    /// Keyboard shortcuts (`%APPDATA%/SearSubAI/hotkeys.json`).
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
    overlay_pending: Option<(i64, searsub_contracts::Overlay)>,
    /// Key (frame number, or the time without a video) of the picture the subtitle layer on screen was drawn for
    /// (`None`: no layer on screen).
    overlay_pts: Option<i64>,
    /// Subtitle layer over the video on the GPU: texture and rectangle `(x, y, width, height, frame width, frame height)`.
    overlay_tex: Option<egui::TextureHandle>,
    overlay_geom: Option<(i32, i32, u32, u32, u32, u32)>,
    /// Last subtitle layer (premultiplied RGBA) to burn it into GPU screenshots.
    overlay_image: Option<searsub_contracts::OverlayImage>,
    /// The layer the worker delivered last (`None` if it was empty). The worker only says «unchanged» about what it
    /// already sent, so when the layer on screen was hidden for a picture it did not belong to (a first frame that
    /// passes by while the decoder jumps to the position), the next «unchanged» brings this one back.
    overlay_latest: Option<searsub_contracts::OverlayImage>,
    /// The next subtitle layer is drawn even if its timestamp misses the picture
    /// (a video change, a resample, or the answer to the resolution question).
    overlay_force: bool,
    /// `(document uid, revision)` the overlay was last synced to.
    overlay_doc: (u64, u64),
    overlay_doc_ready: bool,
    /// A wgpu renderer with the YUV pipeline registered is available: the video can be drawn on the GPU.
    gpu_ready: bool,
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
    dock_prev: Vec<DockTab>,
    /// Per tool tab: pixels its content sticks out past the panel width in the last frame (0 = fits).
    dock_overflow: std::collections::HashMap<DockTab, f32>,
    /// Table filter, last active line seen and vertical offset.
    grid_filter: String,
    /// When set, the table lists only the selected lines. It turns itself off if the selection becomes empty.
    grid_selected_only: bool,
    grid_last_active: Option<u64>,
    /// Table view order (does not touch the document): column and whether it is descending.
    grid_sort: Option<(searsub_editor::LineSort, bool)>,
    /// `(document uid, line count)` the table saw last: a document that gains lines drops the view sort.
    grid_seen: Option<(u64, usize)>,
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
}

impl SearSubApp {
    pub fn new(cc: &eframe::CreationContext<'_>, args: Vec<String>) -> Self {
        // `--splash` forces it (screenshots); `--screenshot` and `--no-splash` skip it.
        let forced = args.iter().any(|arg| arg == "--splash");
        let skipped = args
            .iter()
            .any(|arg| arg == "--screenshot" || arg == "--no-splash");
        let mut app = Self::from_context(&cc.egui_ctx, args);
        if let Some(render_state) = cc.wgpu_render_state.as_ref() {
            crate::gpu_video::install(render_state);
            app.gpu_ready = true;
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
            frame_size: [0, 0],
            pending: None,
            allow_close: false,
            recover_prompt: None,
            migrate_prompt: None,
            waveform_selection: None,
            wave_drag_anchor: None,
            loop_selection: false,
            spectrum_open: false,
            timecodes_open: false,
            timecodes_fps: String::new(),
            fonts_open: false,
            font_audit: None,
            font_audit_rev: None,
            font_collect_message: None,
            tools_open: false,
            // Styles open with «Edit» in the editing area or from the bar.
            styles_open: false,
            styles_ed: win_styles::StyleEditor::default(),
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
            screenshot: screenshot_request,
            buf_id: None,
            buf_frames: false,
            time_frames: false,
            dur_buf: String::new(),
            margin_bufs: [String::new(), String::new(), String::new()],
            edit_area_shown: false,
            buf_revision: 0,
            typing_box: None,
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
            picker: None,
            picker_time: None,
            picker_requested: false,
            gallery,
            cloud: CloudQueue::from_environment(),
            // Sentinel so that the first `sync_gallery` dumps the list
            // persisted to the panel even if the initial revision is 0.
            gallery_rev: u64::MAX,
            ocr_context: 0,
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
            dock_prev: Vec::new(),
            dock_overflow: std::collections::HashMap::new(),
            grid_filter: String::new(),
            grid_selected_only: false,
            grid_last_active: None,
            grid_sort: None,
            grid_seen: None,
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
        // one is the subtitle (`searsub episode.ass` opens only the subtitle, and its saved video).
        // A value that follows an option (`--tab voice`) is not a file.
        let positional = positional_args(&args);
        let is_subtitle = |path: &str| {
            std::path::Path::new(path)
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "ass" | "ssa" | "srt"))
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
            searsub_ai::ocr_engine::OcrEngineKind::from_name(&app.settings.settings().ocr_engine)
        {
            app.ocr.set_engine_kind(kind);
        }
        app.voice.set_vad_enabled(app.settings.settings().voice_vad);
        app.apply_cli_options(egui_ctx, &args);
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
    fn stage_overlay(&mut self, overlay_us: i64, overlay: searsub_contracts::Overlay) {
        // «No changes» cannot overwrite a layer that is still waiting for its picture.
        let overlay = match (self.overlay_pending.take(), overlay) {
            (Some((_, pending)), searsub_contracts::Overlay::Unchanged)
                if pending != searsub_contracts::Overlay::Unchanged =>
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
                ctx.request_repaint_after(Duration::from_millis(4));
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
            eprintln!(
                "[playback] {:.1} frames/s shown ({decoder})",
                self.stats_frames as f64 / (now - since)
            );
            self.stats_since = Some(now);
            self.stats_frames = 0;
        }
    }

    /// Applies a subtitle layer to the drawing state. `picture_us` is the picture it is drawn on. «No changes» keeps
    /// the image on screen, which is then valid for that picture too.
    fn apply_overlay(&mut self, ctx: &egui::Context, overlay: searsub_contracts::Overlay, picture_us: i64) {
        let concrete = !matches!(overlay, searsub_contracts::Overlay::Unchanged);
        self.overlay_pts = Some(picture_us);
        match overlay {
            searsub_contracts::Overlay::Unchanged => {
                // Nothing new to draw, unless the layer on screen was hidden meanwhile: then the worker's last layer is
                // the one that still applies.
                if self.overlay_tex.is_none() {
                    if let Some(image) = self.overlay_latest.clone() {
                        self.show_overlay_image(ctx, image);
                    }
                }
            }
            searsub_contracts::Overlay::Empty => {
                self.overlay_latest = None;
                self.hide_overlay();
            }
            searsub_contracts::Overlay::Image(image) => {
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
    fn show_overlay_image(&mut self, ctx: &egui::Context, image: searsub_contracts::OverlayImage) {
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
            _ => self.overlay_tex = Some(ctx.load_texture("searsub-overlay", color, egui::TextureOptions::LINEAR)),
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
        let image = color_image(frame, width, height);
        match &mut self.texture {
            Some(texture) if self.frame_size == [width, height] => {
                texture.set(image, egui::TextureOptions::LINEAR);
            }
            _ => {
                self.texture =
                    Some(ctx.load_texture("searsub-frame", image, egui::TextureOptions::LINEAR));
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
        // A focused subtitle box owns Ctrl+Z / Ctrl+Y (egui's own undo). The document undo runs when that box is not focused.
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
            crate::numpad::synthesize_multiply(input);
            for (_, command, chord) in chords {
                // The subtitle box owns undo, redo and Ctrl+Enter (that chord also inserts a line).
                if text_undo
                    && matches!(
                        command,
                        Command::EditUndo | Command::EditRedo | Command::LineInsert
                    )
                {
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
        if self.swallow_f11_until > 0.0 && now > self.swallow_f11_until {
            self.swallow_f11_until = 0.0;
        }
        for command in pending {
            if swallow_f11 && command == Command::VideoPlayer {
                continue;
            }
            self.run_command(command, ctx);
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
        match command {
            Command::SubtitleNew => self.begin_action(Action::NewDocument, ctx),
            Command::SubtitleOpen => self.action_open_subtitles(ctx),
            Command::SubtitleSave => self.action_save(),
            Command::SubtitleSaveAs => self.action_save_as(),
            Command::AppExit => self.begin_action(Action::Quit, ctx),
            Command::EditUndo => {
                self.core.undo();
            }
            Command::EditRedo => {
                self.core.redo();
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
                self.tools_open = true;
                if command == Command::EditFindReplace {
                    self.tools_open = true;
                }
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
            Command::ViewToggleVideo => {
                let panels = &mut self.settings.settings_mut().panels;
                panels.video = !panels.video;
                self.settings.touch();
            }
            Command::ViewToggleSubtitles => {
                let panels = &mut self.settings.settings_mut().panels;
                panels.subtitles = !panels.subtitles;
                self.settings.touch();
            }
            Command::ViewToggleWaveform => {
                let panels = &mut self.settings.settings_mut().panels;
                panels.waveform = !panels.waveform;
                self.settings.touch();
            }
            Command::ViewToggleSpectrum => self.spectrum_open = !self.spectrum_open,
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
        let checks = self.settings.settings().checks.clone();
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

    fn enforce_selection_end(&mut self) {
        let Some((start, end)) = self.waveform_selection else {
            return;
        };
        let looping = self.loop_selection;
        let Some(video) = self.core.video.as_mut() else {
            return;
        };
        if video.is_playing() && video.position() >= end {
            if looping {
                let _ = video.seek(start);
                let _ = video.resume();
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
        if let Some(path) = rfd::FileDialog::new()
            .set_title(t!("Abrir subtítulos"))
            .add_filter(t!("Subtítulos"), &["ass", "ssa", "srt"])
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
            .save_file()
        else {
            return false;
        };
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
        let selection = self.waveform_selection;
        let Some(video) = self.core.video.as_mut() else {
            return;
        };
        match command {
            Transport::Toggle => {
                if video.is_playing() {
                    video.pause();
                } else if let Err(e) = video.resume() {
                    self.core.status = tf!("reproducción: {e}", e = e);
                }
            }
            Transport::Seek(time) => {
                let _ = video.seek(time);
            }
            Transport::Step(delta) => video.step(delta),
            Transport::PlaySelection => {
                if let Some((start, _)) = selection {
                    let _ = video.play_from(start);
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
        let (text, _warnings) = searsub_editor::write_srt(&doc);
        text.into_bytes()
    } else {
        searsub_editor::ass_file_bytes(&searsub_editor::write_ass(&doc, true))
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
fn paste_clipboard_image() -> Result<searsub_ai::ppocr::ColorImage, String> {
    let mut clipboard = arboard::Clipboard::new().map_err(|e| tf!("portapapeles: {e}", e = e))?;
    let image = clipboard
        .get_image()
        .map_err(|e| tf!("portapapeles: sin imagen ({e})", e = e))?;
    searsub_ai::ppocr::ColorImage::from_rgba8(image.width as u32, image.height as u32, &image.bytes)
        .map_err(|e| tf!("portapapeles: {e}", e = e))
}

/// Windows credential that stores the key of each cloud service.
fn cloud_secret(service: CloudService) -> &'static str {
    match service {
        CloudService::Gemini => searsub_ai::cloud::GEMINI_SECRET,
        CloudService::DeepL => searsub_ai::cloud::DEEPL_SECRET,
    }
}

impl eframe::App for SearSubApp {
    /// The preferences (window geometry included) are written when the application closes.
    fn on_exit(&mut self) {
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

/// Minimum logical window size for an interface scale: the higher the scale
/// the more height is needed for the bar, table, video and timeline to fit.
pub(crate) fn min_window_size(scale: f32) -> (f32, f32) {
    let scale = scale.clamp(0.75, 2.0);
    (900.0, 600.0 + 220.0 * (scale - 1.0).max(0.0))
}

impl SearSubApp {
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
        self.palette_hotkey(ctx);
        self.handle_shortcuts(ctx);
        self.color_pick_keys(ctx);
        self.video_region_keys(ctx);
        self.handle_drops(ctx);
        self.poll_instance(ctx);
        // Video opening (indexing, audio and analysis) runs on a
        // separate thread: here only its progress is collected.
        {
            // Language: applied every frame, so changing it in the preferences takes effect at once.
            crate::i18n::set(self.settings.settings().language.resolve());
        }
        {
            let wanted = self.settings.settings().direct_video && self.gpu_ready;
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
            self.last_doc_uid = uid;
            self.bump_ocr_context();
        }
        if self.core.poll_open_video() {
            ctx.request_repaint_after(Duration::from_millis(50));
        }
        let generation = self.core.video_generation();
        if generation != self.video_generation {
            // The previous picture and its subtitle layer belong to another file.
            if self.video_generation != 0 {
                // The video we leave may come back (its tab is still open): its last picture is kept for it.
                let incoming = self.take_stashed_picture();
                self.stash_picture_of_previous_video();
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
        if let Some(video) = self.core.video.as_mut() {
            let _ = video.request_current_frame();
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
            self.last_frame = Some(frame.clone());
            self.stats_frames += 1;
            self.update_texture(ctx, &frame);
        }
        if let Some(error) = self.core.video.as_ref().and_then(|v| v.take_error()) {
            self.core
                .say(StatusKind::Error, tf!("vídeo: {error}", error = error));
        }
        self.enforce_selection_end();

        self.voice.poll();
        self.poll_model_download(ctx);
        self.automation_pump(ctx);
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
            if self.settings.settings().workspace == Workspace::Review {
                // Review: only the video and the subtitles below, as in a video editor.
                self.edit_area_shown = false;
                self.review_panel(ctx);
            } else {
                self.panel_divider_wheel(ctx);
                self.waveform_panel(ctx);
                self.subtitle_list(ctx);
                self.edit_area_panel(ctx);
                self.dock_panel(ctx);
            }
            // Also in Review (no dock there): a live animation preview must end when its tab is not on screen,
            // or the video keeps showing it instead of the document.
            self.fx_live_preview();
            self.video_area(ctx);
        }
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
            if self.texture.is_some() && std::mem::take(&mut self.cli_edit_video) {
                self.begin_video_edit();
            }
            if (self.texture.is_some() || self.yuv.is_some())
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

        if self.core.video.is_some() {
            ctx.request_repaint_after(Duration::from_millis(33));
        }

        // After `--player`, so that request is part of this frame. Before the geometry
        // is stored, so a broken centered rect does not replace the user's window.
        self.pump_early_chrome(ctx);
        self.sync_window_chrome(ctx);
        // Preferences (panel sizes, zoom, recent…) are saved deferred, not on every frame.
        self.remember_window(ctx);
        let _ = self.settings.flush(false);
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
    let center = searsub_platform::monitors::Point {
        x: (outer.center().x * pixels_per_point) as i32,
        y: (outer.center().y * pixels_per_point) as i32,
    };
    if let Ok(monitors) = searsub_platform::monitors::monitors() {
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

impl SearSubApp {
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
        if early || self.chrome.defer_geometry_save() || self.player_mode {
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

impl SearSubApp {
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
                "inicio" | "start" => Some(searsub_editor::LineSort::Start),
                "fin" | "end" => Some(searsub_editor::LineSort::End),
                "estilo" | "style" => Some(searsub_editor::LineSort::Style),
                "texto" | "text" => Some(searsub_editor::LineSort::Text),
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
        if args.iter().any(|arg| arg == "--no-gpu") {
            self.settings.settings_mut().direct_video = false;
        }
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

impl SearSubApp {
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

/// Packs the frame RGBA respecting the decoder `stride`.
fn color_image(frame: &VideoFrame, width: usize, height: usize) -> egui::ColorImage {
    let row_bytes = width * 4;
    if frame.stride == row_bytes {
        egui::ColorImage::from_rgba_unmultiplied([width, height], &frame.rgba)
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

