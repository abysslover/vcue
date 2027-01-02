//! Native desktop window host using `winit = "=0.30.13"` and `softbuffer = "=0.4.8"`.
//!
//! - Uses `ControlFlow::WaitUntil` during active playback or background `ffmpeg` jobs, and
//!   `ControlFlow::Wait` when idle (0% idle CPU).
//! - Supports pointer dragging on both the timeline scrub bar and defect start/end handles.
//! - Supports native Korean IME (`WindowEvent::Ime(Preedit/Commit/Disabled)`) and suppresses
//!   single-key shortcuts whenever a text input or IME composition is active.

use crate::click_hints::{handle_click_hint_key, HintKeyOutcome};
use crate::paint::render_to_buffer;
use crate::read_self_rss_kib;
pub use crate::shortcuts::{
    map_non_text_ime_shortcut, map_non_text_shortcut_key, map_workbench_shortcut_key,
    NonTextImeShortcutGate,
};
use crate::state::{WorkbenchState, WorkbenchTab};
use cosmic_text::{FontSystem, SwashCache};
use softbuffer::{Context, Surface};
use std::num::NonZeroU32;
use std::rc::Rc;
use std::time::{Duration, Instant};
use vcue_gui_primitives::controls::{Action, Controls, TextInputTarget, TextMoveKind};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, Ime, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, KeyCode, ModifiersState, NamedKey, PhysicalKey};
use winit::window::{Window, WindowAttributes, WindowId};

#[derive(Clone, Copy, Debug, PartialEq)]
enum TimelineDrag {
    None,
    Scrub,
    ScrubGlobal,
    WaveformGlobal {
        start_x: f32,
        start_frame: u32,
        is_range: bool,
    },
    DefectStart,
    DefectEnd,
    StageChar(usize),
    StageCamera,
    StageTarget,
    TextSelect { target: TextInputTarget, start_x: f32, start_y: f32, dragging: bool },
}

struct VcueApp {
    state: WorkbenchState,
    window: Option<Rc<Window>>,
    surface: Option<Surface<Rc<Window>, Rc<Window>>>,
    font_system: FontSystem,
    swash_cache: SwashCache,
    controls: Controls,
    cursor_x: f32,
    cursor_y: f32,
    drag_mode: TimelineDrag,
    modifiers: ModifiersState,
    last_tick: Instant,
    ime_allowed: bool,
    ime_shortcut_gate: NonTextImeShortcutGate,
}

impl VcueApp {
    fn new(mut state: WorkbenchState) -> Self {
        state.set_async_io_enabled(true);
        if !state.is_demo && !state.v0.startup_loading { state.request_diag_advisor_probe_async(); }
        if state.active_tab != WorkbenchTab::Main && !state.review.explicit_loop_mode_in_video {
            state.set_initial_tab(state.active_tab);
        }
        Self {
            state,
            window: None,
            surface: None,
            font_system: FontSystem::new(),
            swash_cache: SwashCache::new(),
            controls: Controls::default(),
            cursor_x: 0.0,
            cursor_y: 0.0,
            drag_mode: TimelineDrag::None,
            modifiers: ModifiersState::empty(),
            last_tick: Instant::now(),
            ime_allowed: false,
            ime_shortcut_gate: NonTextImeShortcutGate::default(),
        }
    }

    fn frame_duration(&self) -> Duration {
        let fps = self.state.project.chapter.fps.max(1) as f64;
        Duration::from_secs_f64(1.0 / fps)
    }

    fn sync_os_ime_allowed(&mut self) {
        let want = self.state.focused_text_input.is_some();
        if want != self.ime_allowed {
            if let Some(w) = &self.window {
                w.set_ime_allowed(want);
            }
            self.ime_allowed = want;
        }
    }

    fn reset_os_ime(&mut self) {
        let want = self.state.focused_text_input.is_some();
        if let Some(w) = &self.window {
            w.set_ime_allowed(false);
            if want {
                w.set_ime_allowed(true);
            }
        }
        self.ime_allowed = want;
    }

    fn redraw(&mut self) {
        let (Some(window), Some(surface)) = (self.window.as_ref(), self.surface.as_mut()) else {
            return;
        };
        let size = window.inner_size();
        let (Some(nw), Some(nh)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height))
        else {
            return;
        };
        if surface.resize(nw, nh).is_err() {
            return;
        }
        let Ok(mut buffer) = surface.buffer_mut() else {
            return;
        };
        self.state.rss_kib = read_self_rss_kib();
        render_to_buffer(
            &self.state,
            &mut self.controls,
            &mut self.font_system,
            &mut self.swash_cache,
            &mut buffer,
            size.width as usize,
            size.height as usize,
        );
        if self.state.focused_text_input == Some(TextInputTarget::ReviewJumpInput)
            && self.state.v0.review_jump_visible.get() == Some(false)
        {
            self.state.apply_action(Action::BlurTextInput);
        }
        let _ = buffer.present();
        self.sync_os_ime_allowed();
    }
}

/// Shared `WindowEvent::CloseRequested` handler: flushes pending saves up to 5 s and ONLY
/// exits when `ForceQuit` returns `true`, so failed saves keep the window open with the error
/// notice visible instead of silently dropping unsaved changes.
pub fn handle_close_requested(state: &mut WorkbenchState) -> bool {
    state.apply_action(Action::ForceQuit)
}

impl ApplicationHandler for VcueApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attrs = WindowAttributes::default()
            .with_title(vcue_core::build_ident::window_title())
            .with_inner_size(LogicalSize::new(1366.0, 840.0));
        let Ok(win) = event_loop.create_window(attrs) else {
            event_loop.exit();
            return;
        };
        let want_ime = self.state.focused_text_input.is_some();
        win.set_ime_allowed(want_ime);
        self.ime_allowed = want_ime;
        let win = Rc::new(win);
        let Ok(context) = Context::new(win.clone()) else {
            event_loop.exit();
            return;
        };
        let Ok(surface) = Surface::new(&context, win.clone()) else {
            event_loop.exit();
            return;
        };
        win.request_redraw();
        self.window = Some(win);
        self.surface = Some(surface);
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.state.poll_background_tasks() {
            if let Some(w) = &self.window {
                w.request_redraw();
            }
        }
        if self.state.poll_external_disk_changes_throttled() {
            if let Some(w) = &self.window {
                w.request_redraw();
            }
        }
        if self.state.playing || self.state.bgm_preview_playing {
            let now = Instant::now();
            let frame_dur = self.frame_duration();
            let elapsed = now.saturating_duration_since(self.last_tick);
            if elapsed >= frame_dur {
                self.last_tick = now;
                if self.state.tick_playback(elapsed.as_secs_f64() * 1000.0) {
                    if let Some(w) = &self.window {
                        w.request_redraw();
                    }
                }
            }
            event_loop.set_control_flow(ControlFlow::WaitUntil(self.last_tick + frame_dur));
        } else if self.state.has_active_bg_job()
            || self.state.proxy_prefetcher.is_busy()
            || self.state.has_pending_async_ui()
        {
            event_loop.set_control_flow(ControlFlow::WaitUntil(
                Instant::now() + Duration::from_millis(25),
            ));
        } else if !self.state.is_demo && self.state.project_loaded {
            event_loop.set_control_flow(ControlFlow::WaitUntil(
                Instant::now() + Duration::from_secs(1),
            ));
        } else {
            event_loop.set_control_flow(ControlFlow::Wait);
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => {
                if handle_close_requested(&mut self.state) {
                    event_loop.exit();
                } else if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }
            WindowEvent::Resized(_) => {
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }
            WindowEvent::Focused(false) => {
                if self.state.commit_active_ime_preedit_before_transition() {
                    self.reset_os_ime();
                    if let Some(w) = &self.window {
                        w.request_redraw();
                    }
                }
                self.sync_os_ime_allowed();
            }
            WindowEvent::Focused(true) => {
                self.sync_os_ime_allowed();
            }
            WindowEvent::RedrawRequested => self.redraw(),
            WindowEvent::ModifiersChanged(mods) => {
                self.modifiers = mods.state();
            }
            WindowEvent::Ime(ime) => {
                if self.state.focused_text_input.is_none() {
                    let prev_hints_active = self.state.ux_keys.hints.active;
                    let prev_hints_typed = self.state.ux_keys.hints.typed.clone();
                    let act = self.ime_shortcut_gate.handle_ime(
                        &mut self.state,
                        &ime,
                        self.modifiers.control_key(),
                        self.modifiers.alt_key(),
                    );
                    self.state.ime_preedit = None;
                    if let Some(a) = act {
                        let was_playing = self.state.playing;
                        let should_exit = self.state.apply_action(a);
                        self.reset_os_ime();
                        if should_exit {
                            event_loop.exit();
                            return;
                        }
                        if !was_playing && self.state.playing {
                            self.last_tick = Instant::now();
                        }
                        if let Some(w) = &self.window {
                            w.request_redraw();
                        }
                    } else {
                        self.sync_os_ime_allowed();
                        if self.state.ux_keys.hints.active != prev_hints_active
                            || self.state.ux_keys.hints.typed != prev_hints_typed
                        {
                            if let Some(w) = &self.window { w.request_redraw(); }
                        }
                    }
                    return;
                }
                self.ime_shortcut_gate.clear();
                let act = match ime {
                    Ime::Preedit(txt, _) => {
                        let pre = if txt.is_empty() { None } else { Some(txt) };
                        Some(Action::SetImePreedit(pre))
                    }
                    Ime::Commit(txt) => Some(Action::CommitText(txt)),
                    Ime::Disabled => Some(Action::SetImePreedit(None)),
                    Ime::Enabled => None,
                };
                if let Some(a) = act {
                    self.state.apply_action(a);
                    self.sync_os_ime_allowed();
                    if let Some(w) = &self.window {
                        w.request_redraw();
                    }
                }
            }
            WindowEvent::CursorLeft { .. } => {
                if self.state.v0.hover_pos.take().is_some() {
                    if let Some(w) = &self.window {
                        w.request_redraw();
                    }
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                let prev_hover = self.state.v0.hover_pos;
                self.cursor_x = position.x as f32;
                self.cursor_y = position.y as f32;
                self.state.v0.hover_pos = Some((self.cursor_x, self.cursor_y));
                match self.drag_mode {
                    TimelineDrag::None => {
                        if self.state.active_tab == WorkbenchTab::Main {
                            if let Some(vr) = self.state.v0.voice_lane_rect.get() {
                                let in_rect = |p: (f32, f32)| {
                                    p.0 >= vr[0] && p.0 <= vr[2] && p.1 >= vr[1] && p.1 <= vr[3]
                                };
                                let was_in = prev_hover.is_some_and(in_rect);
                                let now_in = in_rect((self.cursor_x, self.cursor_y));
                                if was_in || now_in {
                                    if let Some(w) = &self.window {
                                        w.request_redraw();
                                    }
                                }
                            }
                        }
                    }
                    TimelineDrag::Scrub => {
                        if let Some(frame) = self.controls.frame_at_x(self.cursor_x) {
                            self.state.apply_action(Action::ScrubFrame(frame));
                            if let Some(w) = &self.window {
                                w.request_redraw();
                            }
                        }
                    }
                    TimelineDrag::ScrubGlobal => {
                        if let Some(frame) = self.controls.global_frame_at_x(self.cursor_x) {
                            self.state.apply_action(Action::ScrubGlobalFrame(frame));
                            if let Some(w) = &self.window {
                                w.request_redraw();
                            }
                        }
                    }
                    TimelineDrag::WaveformGlobal {
                        start_x,
                        start_frame,
                        is_range,
                    } => {
                        if is_range || (self.cursor_x - start_x).abs() >= 6.0 {
                            self.drag_mode = TimelineDrag::WaveformGlobal {
                                start_x,
                                start_frame,
                                is_range: true,
                            };
                            if let Some(end_frame) = self.controls.global_frame_at_x(self.cursor_x)
                            {
                                self.state
                                    .apply_action(Action::SetReviewGlobalRange(start_frame, end_frame));
                                if let Some(w) = &self.window {
                                    w.request_redraw();
                                }
                            }
                        }
                    }
                    TimelineDrag::DefectStart => {
                        if let Some(frame) = self.controls.frame_at_x(self.cursor_x) {
                            self.state.apply_action(Action::DragDefectStart(frame));
                            if let Some(w) = &self.window {
                                w.request_redraw();
                            }
                        }
                    }
                    TimelineDrag::DefectEnd => {
                        if let Some(frame) = self.controls.frame_at_x(self.cursor_x) {
                            self.state.apply_action(Action::DragDefectEnd(frame));
                            if let Some(w) = &self.window {
                                w.request_redraw();
                            }
                        }
                    }
                    TimelineDrag::StageChar(idx) => {
                        if let Some((x_cm, z_cm)) =
                            self.controls.stage_world_cm_at(self.cursor_x, self.cursor_y)
                        {
                            self.state
                                .apply_action(Action::MoveBlockingCharTo(idx, x_cm, z_cm));
                            if let Some(w) = &self.window {
                                w.request_redraw();
                            }
                        }
                    }
                    TimelineDrag::StageCamera => {
                        if let Some((x_cm, z_cm)) =
                            self.controls.stage_world_cm_at(self.cursor_x, self.cursor_y)
                        {
                            self.state
                                .apply_action(Action::MoveBlockingCameraTo(x_cm, z_cm));
                            if let Some(w) = &self.window {
                                w.request_redraw();
                            }
                        }
                    }
                    TimelineDrag::StageTarget => {
                        if let Some((x_cm, z_cm)) =
                            self.controls.stage_world_cm_at(self.cursor_x, self.cursor_y)
                        {
                            self.state
                                .apply_action(Action::MoveBlockingTargetTo(x_cm, z_cm));
                            if let Some(w) = &self.window {
                                w.request_redraw();
                            }
                        }
                    }
                    TimelineDrag::TextSelect { target, start_x, start_y, dragging } => {
                        if dragging || (self.cursor_x - start_x).hypot(self.cursor_y - start_y) >= 5.0 {
                            self.drag_mode = TimelineDrag::TextSelect { target, start_x, start_y, dragging: true };
                            if let Some(act) = self.controls.resolve_text_drag(
                                &mut self.font_system, target, self.cursor_x, self.cursor_y,
                            ) {
                                self.state.apply_action(act);
                                if let Some(w) = &self.window {
                                    w.request_redraw();
                                }
                            }
                        }
                    }
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let dy = match delta {
                    MouseScrollDelta::LineDelta(_, y) => y,
                    MouseScrollDelta::PixelDelta(pos) => (pos.y as f32) / 24.0,
                };
                if dy.abs() > 0.01 {
                    let step = if dy > 0.0 { -1 } else { 1 };
                    let act = map_mouse_wheel_action(&self.state, self.cursor_y, step);
                    if let Some(a) = act {
                        self.state.apply_action(a);
                        if let Some(w) = &self.window {
                            w.request_redraw();
                        }
                    }
                }
            }
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button: MouseButton::Left,
                ..
            } => {
                let was_stage = matches!(
                    self.drag_mode,
                    TimelineDrag::StageChar(_)
                        | TimelineDrag::StageCamera
                        | TimelineDrag::StageTarget
                );
                self.drag_mode = TimelineDrag::None;
                if was_stage {
                    self.state.apply_action(Action::CommitBlockingDrag);
                    if let Some(w) = &self.window {
                        w.request_redraw();
                    }
                }
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } => {
                let resolved_hit = self.controls.hit_at(self.cursor_x, self.cursor_y).map(|raw| match raw {
                    Action::FocusTextInput(target) => self.controls.resolve_text_click(
                        &mut self.font_system, target, self.cursor_x, self.cursor_y, self.modifiers.shift_key(),
                    ),
                    other => other,
                });
                if self.state.commit_active_ime_preedit_before_transition() {
                    self.reset_os_ime();
                }
                if let Some(action) = resolved_hit {
                    let Some(resolved) = self.state.resolve_click_with_blur(action) else {
                        self.drag_mode = TimelineDrag::None;
                        self.sync_os_ime_allowed();
                        if let Some(w) = &self.window {
                            w.request_redraw();
                        }
                        return;
                    };
                    self.drag_mode = match resolved {
                        Action::ScrubFrame(_) => TimelineDrag::Scrub,
                        Action::ScrubGlobalFrame(frame)
                            if self.state.active_tab == WorkbenchTab::Main =>
                        {
                            TimelineDrag::WaveformGlobal {
                                start_x: self.cursor_x,
                                start_frame: frame,
                                is_range: false,
                            }
                        }
                        Action::ScrubGlobalFrame(_) => TimelineDrag::ScrubGlobal,
                        Action::DragDefectStart(_) => TimelineDrag::DefectStart,
                        Action::DragDefectEnd(_) => TimelineDrag::DefectEnd,
                        Action::SelectStageHandle(0, idx) => TimelineDrag::StageChar(idx),
                        Action::SelectStageHandle(1, _) => TimelineDrag::StageCamera,
                        Action::SelectStageHandle(2, _) => TimelineDrag::StageTarget,
                        Action::FocusTextInput(target) | Action::FocusTextInputAt(target, _, _) => {
                            TimelineDrag::TextSelect {
                                target, start_x: self.cursor_x, start_y: self.cursor_y, dragging: false,
                            }
                        }
                        _ => TimelineDrag::None,
                    };
                    let was_playing = self.state.playing || self.state.bgm_preview_playing;
                    let is_version_switch = matches!(
                        resolved,
                        Action::PreviewShotTake(_)
                            | Action::SelectTake(_)
                            | Action::SelectCompareTake(_)
                    );
                    if self.state.apply_action(resolved) {
                        event_loop.exit();
                        return;
                    }
                    self.sync_os_ime_allowed();
                    if (!was_playing || is_version_switch)
                        && (self.state.playing || self.state.bgm_preview_playing)
                    {
                        self.last_tick = Instant::now();
                    }
                    if let Some(w) = &self.window {
                        w.request_redraw();
                    }
                } else if self.state.focused_text_input.is_some() {
                    self.state.apply_action(Action::BlurTextInput);
                    self.sync_os_ime_allowed();
                    if let Some(w) = &self.window {
                        w.request_redraw();
                    }
                }
            }
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                let ctrl = self.modifiers.control_key();
                let alt = self.modifiers.alt_key();

                // Pressing Tab from anywhere jumps directly into the always-visible Remark input.
                if !ctrl && !alt && matches!(event.logical_key.as_ref(), Key::Named(NamedKey::Tab)) {
                    let overlay_closed =
                        self.state.ux_keys.hints.active || self.state.ux_keys.show_shortcut_help;
                    self.state.ux_keys.hints.deactivate();
                    self.state.ux_keys.show_shortcut_help = false;
                    if (self.state.project_loaded || self.state.is_demo)
                        && self.state.focused_text_input != Some(TextInputTarget::RemarkInput)
                    {
                        if self.state.commit_active_ime_preedit_before_transition() {
                            self.reset_os_ime();
                        }
                        let _ = self.state.dispatch_click_with_blur_remap(
                            Action::FocusTextInput(TextInputTarget::RemarkInput),
                        );
                    } else if overlay_closed {
                        self.state.status_line = self.state.i18n.t("status.ready").to_string();
                    }
                    self.sync_os_ime_allowed();
                    if let Some(w) = &self.window { w.request_redraw(); }
                    return;
                }

                // Suppress single-key shortcuts whenever a text input or Korean IME preedit is active.
                if self.state.is_text_input_active() {
                    let shift = self.modifiers.shift_key();
                    if self.state.focused_text_input == Some(TextInputTarget::ReviewJumpInput)
                        && !ctrl
                        && !alt
                        && matches!(event.logical_key.as_ref(), Key::Named(NamedKey::Enter))
                    {
                        if self.state.commit_active_ime_preedit_before_transition() {
                            self.reset_os_ime();
                        }
                        self.state.apply_action(Action::ApplyReviewJump);
                        self.state.apply_action(Action::BlurTextInput);
                        self.sync_os_ime_allowed();
                        if let Some(w) = &self.window { w.request_redraw(); }
                        return;
                    }
                    if self.state.focused_text_input == Some(TextInputTarget::RemarkInput)
                        && !alt
                        && matches!(event.logical_key.as_ref(), Key::Named(NamedKey::Enter))
                    {
                        if shift && !ctrl {
                            if self.state.ime_preedit.is_some() { return; }
                            self.state.apply_action(Action::CommitText("\n".to_string()));
                        } else if ctrl {
                            if self.state.commit_active_ime_preedit_before_transition() {
                                self.reset_os_ime();
                            }
                            self.state.apply_action(Action::SubmitRemark);
                            self.state.apply_action(Action::BlurTextInput);
                        } else {
                            if self.state.ime_preedit.is_some() { return; }
                            self.state.apply_action(Action::SubmitRemark);
                            self.state.apply_action(Action::BlurTextInput);
                        }
                        self.sync_os_ime_allowed();
                        if let Some(w) = &self.window { w.request_redraw(); }
                        return;
                    }
                    if self.state.focused_text_input == Some(TextInputTarget::ShotPrompt)
                        && shift
                        && !ctrl
                        && !alt
                        && matches!(event.logical_key.as_ref(), Key::Named(NamedKey::Enter))
                    {
                        if self.state.ime_preedit.is_some() { return; }
                        self.state.apply_action(Action::CommitText("\n".to_string()));
                        if let Some(w) = &self.window { w.request_redraw(); }
                        return;
                    }
                    let act = if ctrl && !alt {
                        match (event.logical_key.as_ref(), event.physical_key) {
                            (Key::Character("a" | "A" | "\u{01}"), _) | (_, PhysicalKey::Code(KeyCode::KeyA)) => Some(Action::SelectAllText),
                            (Key::Character("c" | "C" | "\u{03}"), _) | (_, PhysicalKey::Code(KeyCode::KeyC)) => Some(Action::CopyText),
                            (Key::Character("x" | "X" | "\u{18}"), _) | (_, PhysicalKey::Code(KeyCode::KeyX)) => Some(Action::CutText),
                            (Key::Character("v" | "V" | "\u{16}"), _) | (_, PhysicalKey::Code(KeyCode::KeyV)) => Some(Action::PasteText),
                            (Key::Character("z" | "Z" | "\u{1a}"), _) | (_, PhysicalKey::Code(KeyCode::KeyZ)) => {
                                Some(if shift { Action::TextRedo } else { Action::TextUndo })
                            }
                            (Key::Character("y" | "Y" | "\u{19}"), _) | (_, PhysicalKey::Code(KeyCode::KeyY)) => Some(Action::TextRedo),
                            (Key::Named(NamedKey::Backspace), _) => Some(Action::DeleteTextWord { forward: false }),
                            (Key::Named(NamedKey::Delete), _) => Some(Action::DeleteTextWord { forward: true }),
                            (Key::Named(NamedKey::ArrowLeft), _) => Some(Action::MoveTextCursor { kind: TextMoveKind::WordLeft, extend: shift }),
                            (Key::Named(NamedKey::ArrowRight), _) => Some(Action::MoveTextCursor { kind: TextMoveKind::WordRight, extend: shift }),
                            (Key::Named(NamedKey::Home), _) => Some(Action::MoveTextCursor { kind: TextMoveKind::DocHome, extend: shift }),
                            (Key::Named(NamedKey::End), _) => Some(Action::MoveTextCursor { kind: TextMoveKind::DocEnd, extend: shift }),
                            _ => None,
                        }
                    } else if !alt {
                        let nav_kind = match event.logical_key.as_ref() {
                            Key::Named(NamedKey::ArrowUp) => Some(TextMoveKind::Up),
                            Key::Named(NamedKey::ArrowDown) => Some(TextMoveKind::Down),
                            Key::Named(NamedKey::Home) => Some(TextMoveKind::Home),
                            Key::Named(NamedKey::End) => Some(TextMoveKind::End),
                            _ => None,
                        };
                        if let Some(kind) = nav_kind {
                            let visual = self.state.focused_text_input.and_then(|target| {
                                let text = self.state.active_text_for_target(target)?;
                                let pos = self.state.text_cursor.byte_pos;
                                let origin = if !shift {
                                    match (kind, self.state.text_cursor.anchor) {
                                        (TextMoveKind::Up, Some(a)) if a != pos => a.min(pos),
                                        (TextMoveKind::Down, Some(a)) if a != pos => a.max(pos),
                                        _ => pos,
                                    }
                                } else { pos };
                                let aff = (origin == pos) && self.state.text_cursor.affinity_before;
                                self.controls.resolve_visual_text_move(
                                    &mut self.font_system, target, &text, origin, aff, self.state.text_cursor.preferred_x, kind,
                                )
                            });
                            if let Some((byte_pos, preferred_x, affinity_before)) = visual {
                                Some(Action::MoveTextCursorTo { byte_pos, preferred_x, affinity_before, extend: shift })
                            } else {
                                Some(Action::MoveTextCursor { kind, extend: shift })
                            }
                        } else {
                            match event.logical_key.as_ref() {
                                Key::Named(NamedKey::Escape | NamedKey::Enter) => {
                                    if self.state.commit_active_ime_preedit_before_transition() {
                                        self.reset_os_ime();
                                    }
                                    Some(Action::BlurTextInput)
                                }
                                Key::Named(NamedKey::Backspace) => Some(Action::BackspaceText),
                                Key::Named(NamedKey::Delete) => Some(Action::DeleteTextForward),
                                Key::Named(NamedKey::ArrowLeft) => Some(Action::MoveTextCursor { kind: TextMoveKind::Left, extend: shift }),
                                Key::Named(NamedKey::ArrowRight) => Some(Action::MoveTextCursor { kind: TextMoveKind::Right, extend: shift }),
                                _ => event.text.as_ref().and_then(|t| {
                                    let s = t.as_str();
                                    if !s.is_empty() && !s.chars().all(|c| c.is_control()) {
                                        Some(Action::CommitText(s.to_string()))
                                    } else { None }
                                }),
                            }
                        }
                    } else {
                        None
                    };
                    if let Some(a) = act {
                        self.state.apply_action(a);
                        self.sync_os_ime_allowed();
                        if let Some(w) = &self.window {
                            w.request_redraw();
                        }
                    }
                    return;
                }

                if matches!(event.logical_key.as_ref(), Key::Named(NamedKey::Escape)) {
                    self.drag_mode = TimelineDrag::None;
                }
                let maybe_action = match handle_click_hint_key(
                    &mut self.state,
                    event.logical_key.as_ref(),
                    event.physical_key,
                ) {
                    HintKeyOutcome::Dispatch(a) => Some(a),
                    HintKeyOutcome::Consumed => {
                        if let Some(w) = &self.window {
                            w.request_redraw();
                        }
                        return;
                    }
                    HintKeyOutcome::NotActive => map_workbench_shortcut_key(
                        &self.state,
                        event.logical_key.as_ref(),
                        event.physical_key,
                        ctrl,
                        alt,
                    ),
                };
                if let Some(act) = maybe_action {
                    let was_playing = self.state.playing;
                    if self.state.apply_action(act) {
                        event_loop.exit();
                        return;
                    }
                    self.sync_os_ime_allowed();
                    if !was_playing && self.state.playing {
                        self.last_tick = Instant::now();
                    }
                    if let Some(w) = &self.window {
                        w.request_redraw();
                    }
                }
            }
            _ => {}
        }
    }
}

/// Map a mouse wheel step to a scroll `Action`.
///
/// While in expanded video mode (`is_video_expanded()`), ONLY visible overlays (the Remarks
/// drawer and File Picker) receive scroll events so hidden background strips/lists never drift.
pub fn map_mouse_wheel_action(
    state: &WorkbenchState,
    cursor_y: f32,
    step: i32,
) -> Option<Action> {
    if state.remarks.show_lico_picker {
        return Some(Action::ScrollLicoSessions(step));
    }
    if state.remarks.show_drawer {
        return Some(Action::ScrollRemarks(step));
    }
    if state.file_picker.is_some() {
        return Some(Action::ScrollPicker(step * 3));
    }
    if state.is_video_expanded() {
        return None;
    }
    match state.active_tab {
        WorkbenchTab::Main => Some(Action::ScrollV0Script(step * 2)),
        WorkbenchTab::Chapter => Some(Action::ScrollShotList(step)),
        WorkbenchTab::Characters => Some(Action::ScrollSheetList(step)),
        WorkbenchTab::Objects => Some(Action::ScrollObjectList(step)),
        WorkbenchTab::Blocking => Some(Action::ScrollBlockingShots(step)),
        WorkbenchTab::Sound => Some(Action::ScrollLineList(step)),
        WorkbenchTab::Video => {
            if cursor_y < 130.0 {
                Some(Action::ScrollReviewStrip(step * 4))
            } else {
                Some(Action::ScrollCandidates(step))
            }
        }
        WorkbenchTab::Export => None,
    }
}

/// Launch the interactive native desktop VCUE workbench window.
pub fn run_native_window(state: WorkbenchState) -> Result<(), String> {
    let event_loop = EventLoop::new().map_err(|e| format!("winit event loop failed: {e}"))?;
    event_loop.set_control_flow(ControlFlow::Wait);
    let mut app = VcueApp::new(state);
    event_loop
        .run_app(&mut app)
        .map_err(|e| format!("winit run_app failed: {e}"))
}
