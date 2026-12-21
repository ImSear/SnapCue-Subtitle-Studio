//! Windows without a usable graphics adapter. Reuse the same app, egui
//! platform integration, input, clipboard and accessibility. Present one
//! top-down DIB to the window instead of running a GPU emulator.
use super::{SnapCueApp, egui};
use eframe::App as _;
use egui_winit::{ActionRequested, accesskit_winit, winit};
use std::time::{Duration, Instant};
use windows_hal::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIFactory1,
};
use winit::{
    application::ApplicationHandler,
    event::{StartCause, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy},
    window::{Window, WindowId},
};

mod paint;

pub(super) const VIDEO: egui::TextureId = egui::TextureId::User(u64::MAX);

pub(super) fn needed() -> bool {
    if std::env::var_os("SNAPCUE_TEST_SOFTWARE_DISPLAY").is_some_and(|v| v == "1") {
        return true;
    }
    // SAFETY: DXGI returns owned COM references and a by-value adapter description.
    unsafe {
        let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else {
            return true;
        };
        let mut index = 0;
        while let Ok(adapter) = factory.EnumAdapters1(index) {
            if let Ok(desc) = adapter.GetDesc1()
                && desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 == 0
            {
                return false;
            }
            index += 1;
        }
    }
    true
}

enum Wake {
    Paint(Instant),
    Access(accesskit_winit::Event),
}

impl From<accesskit_winit::Event> for Wake {
    fn from(event: accesskit_winit::Event) -> Self {
        Self::Access(event)
    }
}

struct Editor {
    app: SnapCueApp,
    input: egui_winit::State,
    viewport: egui::ViewportInfo,
    canvas: paint::Canvas,
    window: Window,
    pending: Vec<egui::Event>,
    profile: Option<(Instant, u32, Duration, Duration)>,
}

impl Editor {
    fn draw(&mut self, events: &ActiveEventLoop) {
        let size = self.window.inner_size();
        if size.width == 0 || size.height == 0 {
            return;
        }
        let ctx = self.input.egui_ctx().clone();
        egui_winit::update_viewport_info(&mut self.viewport, &ctx, &self.window, false);
        let mut input = self.input.take_egui_input(&self.window);
        input.events.append(&mut self.pending);
        input
            .viewports
            .insert(egui::ViewportId::ROOT, self.viewport.clone());
        let close = self.viewport.close_requested();
        self.viewport.events.clear();
        let output = ctx.run(input, |ctx| self.app.frame(ctx));
        self.input
            .handle_platform_output(&self.window, output.platform_output);
        let mut actions = Vec::new();
        if let Some(root) = output.viewport_output.get(&egui::ViewportId::ROOT) {
            let cancel = root
                .commands
                .iter()
                .any(|c| matches!(c, egui::ViewportCommand::CancelClose));
            if close && !cancel {
                events.exit();
                return;
            }
            egui_winit::process_viewport_commands(
                &ctx,
                &mut self.viewport,
                root.commands.iter().cloned(),
                &self.window,
                &mut actions,
            );
        }
        let start = Instant::now();
        let meshes = ctx.tessellate(output.shapes, output.pixels_per_point);
        self.canvas.draw(
            [size.width as usize, size.height as usize],
            output.pixels_per_point,
            self.app.clear_bg,
            output.textures_delta,
            &meshes,
            self.app.last_frame.as_ref(),
        );
        let painted = Instant::now();
        self.canvas.present(&self.window);
        if let Some((since, n, draw, gdi)) = &mut self.profile {
            *n += 1;
            *draw += painted - start;
            *gdi += painted.elapsed();
            if since.elapsed() >= Duration::from_secs(2) {
                eprintln!(
                    "[profile] CPU display {} draws, raster {:.2} ms, present {:.2} ms",
                    n,
                    draw.as_secs_f64() * 1000.0 / *n as f64,
                    gdi.as_secs_f64() * 1000.0 / *n as f64
                );
                (*since, *n, *draw, *gdi) = (Instant::now(), 0, Duration::ZERO, Duration::ZERO);
            }
        }
        for action in actions {
            match action {
                ActionRequested::Screenshot(user_data) => {
                    self.pending.push(egui::Event::Screenshot {
                        viewport_id: egui::ViewportId::ROOT,
                        user_data,
                        image: self.canvas.image().into(),
                    })
                }
                ActionRequested::Cut => self.pending.push(egui::Event::Cut),
                ActionRequested::Copy => self.pending.push(egui::Event::Copy),
                ActionRequested::Paste => {
                    if let Some(text) = self.input.clipboard_text() {
                        self.pending.push(egui::Event::Paste(text));
                    }
                }
            }
        }
        if !self.pending.is_empty() || self.viewport.close_requested() {
            self.window.request_redraw();
        }
    }
}

struct Driver {
    args: Vec<String>,
    builder: egui::ViewportBuilder,
    proxy: EventLoopProxy<Wake>,
    editor: Option<Editor>,
    error: Option<eframe::Error>,
}

impl ApplicationHandler<Wake> for Driver {
    fn resumed(&mut self, events: &ActiveEventLoop) {
        if self.editor.is_some() {
            return;
        }
        let ctx = egui::Context::default();
        let window = match egui_winit::create_window(&ctx, events, &self.builder) {
            Ok(window) => window,
            Err(err) => {
                self.error = Some(err.into());
                events.exit();
                return;
            }
        };
        let mut viewport = egui::ViewportInfo::default();
        egui_winit::update_viewport_info(&mut viewport, &ctx, &window, true);
        let mut input = egui_winit::State::new(
            ctx.clone(),
            egui::ViewportId::ROOT,
            events,
            Some(window.scale_factor() as f32),
            window.theme(),
            Some(16384),
        );
        input.init_accesskit(events, &window, self.proxy.clone());
        let wake = self.proxy.clone();
        ctx.set_request_repaint_callback(move |request| {
            if let Some(when) = Instant::now().checked_add(request.delay) {
                let _ = wake.send_event(Wake::Paint(when));
            }
        });
        let app = SnapCueApp::for_window(&ctx, std::mem::take(&mut self.args), None);
        let mut editor = Editor {
            window,
            input,
            app,
            viewport,
            canvas: Default::default(),
            pending: vec![],
            profile: std::env::var_os("SNAPCUE_PROFILE")
                .map(|_| (Instant::now(), 0, Duration::ZERO, Duration::ZERO)),
        };
        // Windows can discard the first WM_PAINT for a hidden window. Draw
        // the initial theme and apply placement before making it visible.
        if std::env::var_os("SNAPCUE_TRACE_WINDOW").is_some() {
            super::trace_window("first CPU frame");
        }
        editor.draw(events);
        if editor.window.is_visible() == Some(false) && !editor.app.chrome.revealed() {
            editor.window.set_visible(true);
        }
        editor.window.request_redraw();
        self.editor = Some(editor);
    }

    fn new_events(&mut self, events: &ActiveEventLoop, cause: StartCause) {
        if matches!(cause, StartCause::ResumeTimeReached { .. }) {
            events.set_control_flow(ControlFlow::Wait);
            if let Some(editor) = &self.editor {
                editor.window.request_redraw();
            }
        }
    }

    fn user_event(&mut self, events: &ActiveEventLoop, event: Wake) {
        let Some(editor) = &mut self.editor else {
            return;
        };
        match event {
            Wake::Paint(when) => {
                if when <= Instant::now() {
                    editor.window.request_redraw();
                } else if !matches!(events.control_flow(), ControlFlow::WaitUntil(old) if old <= when)
                {
                    events.set_control_flow(ControlFlow::WaitUntil(when));
                }
            }
            Wake::Access(event) => {
                use accesskit_winit::WindowEvent as Action;
                match event.window_event {
                    Action::InitialTreeRequested => editor.input.egui_ctx().enable_accesskit(),
                    Action::ActionRequested(request) => {
                        editor.input.on_accesskit_action_request(request)
                    }
                    Action::AccessibilityDeactivated => editor.input.egui_ctx().disable_accesskit(),
                }
                editor.window.request_redraw();
            }
        }
    }

    fn window_event(&mut self, events: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        let Some(editor) = &mut self.editor else {
            return;
        };
        let response = editor.input.on_window_event(&editor.window, &event);
        match event {
            WindowEvent::RedrawRequested => {
                events.set_control_flow(ControlFlow::Wait);
                editor.draw(events);
            }
            WindowEvent::CloseRequested => {
                editor.viewport.events.push(egui::ViewportEvent::Close);
                editor.window.request_redraw();
            }
            WindowEvent::Destroyed => events.exit(),
            _ if response.repaint => editor.window.request_redraw(),
            _ => {}
        }
    }

    fn exiting(&mut self, _: &ActiveEventLoop) {
        if let Some(editor) = &mut self.editor {
            editor.app.on_exit();
        }
    }
}

pub(super) fn run(args: Vec<String>, builder: egui::ViewportBuilder) -> eframe::Result<()> {
    if std::env::var_os("SNAPCUE_TRACE").is_some() {
        eprintln!("[video] display Windows GDI (CPU rasterizer)");
    }
    let events = EventLoop::<Wake>::with_user_event().build()?;
    let mut driver = Driver {
        args,
        builder,
        proxy: events.create_proxy(),
        editor: None,
        error: None,
    };
    events.run_app(&mut driver)?;
    driver.error.map_or(Ok(()), Err)
}
