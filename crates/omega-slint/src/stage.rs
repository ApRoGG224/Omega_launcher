// The UI requests the next frame only after presenting the previous one.
use crate::character_3d::{RoamState, StageCharacter};
use crate::stage_gpu::StageGpu;
use crate::{HudActions, HudState, MainWindow};
use slint::winit_030::{winit::event::WindowEvent, EventResult, WinitWindowAccessor};
use slint::{ComponentHandle, Image, Rgba8Pixel, SharedPixelBuffer};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

const FPS: u32 = 60;
const FRAME_TIME: Duration = Duration::from_nanos(1_000_000_000 / FPS as u64);
type PressOrigin = Rc<Cell<Option<(f32, f32, Instant)>>>;

thread_local! {
    static PLAYBACK: RefCell<Option<Playback>> = const { RefCell::new(None) };
    static FOCUSED: Cell<bool> = const { Cell::new(false) };
    static OCCLUDED: Cell<bool> = const { Cell::new(false) };
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    Running,
    Paused,
    Hidden,
}

impl Mode {
    fn for_window(home: bool, visible: bool, minimized: bool, focused: bool) -> Self {
        if !home || !visible || minimized {
            Self::Hidden
        } else if focused {
            Self::Running
        } else {
            Self::Paused
        }
    }
}

struct FrameRequest {
    generation: u64,
    width: f32,
    height: f32,
    alignment: slint::SharedString,
}

struct Playback {
    mode: Mode,
    generation: Arc<AtomicU64>,
    sender: mpsc::Sender<Option<FrameRequest>>,
    character: Arc<Mutex<StageCharacter>>,
    press: PressOrigin,
}

impl Playback {
    fn request_frame(&self, ui: &MainWindow) {
        let size = ui.window().size().to_logical(ui.window().scale_factor());
        let _ = self.sender.send(Some(FrameRequest {
            generation: self.generation.load(Ordering::Relaxed),
            width: size.width.max(640.0),
            height: size.height.max(440.0),
            alignment: ui.global::<HudState>().get_bottombar_alignment(),
        }));
    }

    fn transition(&mut self, ui: &MainWindow, mode: Mode) {
        if self.mode == mode {
            return;
        }
        self.mode = mode;
        self.generation.fetch_add(1, Ordering::Release);
        if mode == Mode::Running {
            self.request_frame(ui);
            return;
        }

        let hud = ui.global::<HudState>();
        if self.press.take().is_some() {
            self.character.lock().unwrap().end_drag();
        }
        hud.set_stage_cursor_grabbing(false);
        hud.set_stage_cursor_hover(false);
        if mode == Mode::Hidden {
            hud.set_stage_char_image(Image::default());
            hud.set_stage_shadow_opacity(0.0);
            let _ = self.sender.send(None);
        }
    }
}

pub fn window_active(ui: &MainWindow) -> bool {
    FOCUSED.get() && !OCCLUDED.get() && ui.window().is_visible() && !ui.window().is_minimized()
}

pub fn sync(ui: &MainWindow) -> bool {
    let mode = Mode::for_window(
        ui.get_active_screen() == "home",
        ui.window().is_visible(),
        ui.window().is_minimized(),
        FOCUSED.get() && !OCCLUDED.get() && !ui.global::<HudState>().get_add_account_open(),
    );
    PLAYBACK.with_borrow_mut(|slot| {
        if let Some(playback) = slot {
            playback.transition(ui, mode);
        }
    });
    mode == Mode::Running
}

pub fn wire(ui: &MainWindow, character: Arc<Mutex<StageCharacter>>, gpu: Option<StageGpu>) {
    let press = Rc::new(Cell::new(None));
    wire_pointer(ui, &character, &press);
    let gpu = StageGpu::attach(ui, gpu);
    let (sender, receiver) = mpsc::channel();
    let generation = Arc::new(AtomicU64::new(0));
    PLAYBACK.with_borrow_mut(|slot| {
        *slot = Some(Playback {
            mode: Mode::Hidden,
            generation: generation.clone(),
            sender,
            character: character.clone(),
            press,
        });
    });

    let weak = ui.as_weak();
    ui.global::<HudActions>().on_sync_renderers(move || {
        if let Some(ui) = weak.upgrade() {
            crate::state::sync_renderers(&ui);
        }
    });
    let weak = ui.as_weak();
    ui.window().on_winit_window_event(move |_, event| {
        match *event {
            WindowEvent::Focused(focused) => FOCUSED.set(focused),
            WindowEvent::Occluded(occluded) => OCCLUDED.set(occluded),
            _ => return EventResult::Propagate,
        }
        if let Some(ui) = weak.upgrade() {
            crate::state::sync_renderers(&ui);
        }
        EventResult::Propagate
    });

    let weak = ui.as_weak();
    std::thread::Builder::new()
        .name("omega-stage3d".into())
        .spawn(move || render_loop(weak, receiver, generation, character, gpu))
        .expect("start the character renderer");
}

fn wire_pointer(ui: &MainWindow, character: &Arc<Mutex<StageCharacter>>, press: &PressOrigin) {
    let actions = ui.global::<HudActions>();
    let weak = ui.as_weak();
    let stage = character.clone();
    actions.on_stage_pointer_move(move |px, py, ww, wh| {
        let Some(ui) = weak.upgrade() else { return };
        let hud = ui.global::<HudState>();
        let mut stage = stage.lock().unwrap();
        let (wx, wy) = stage.screen_to_world(px, py, ww, wh);
        stage.cursor_world_x = Some(wx);
        stage.cursor_world_y = Some(wy);
        let hovering = if stage.is_dragging {
            stage.update_drag(wx, wy);
            false
        } else {
            py >= wh * 0.25 && stage.is_pointer_over(wx, wy)
        };
        drop(stage);
        if hud.get_stage_cursor_hover() != hovering {
            hud.set_stage_cursor_hover(hovering);
        }
    });

    let weak = ui.as_weak();
    let stage = character.clone();
    let origin = press.clone();
    actions.on_stage_pointer_down(move |px, py, ww, wh| {
        let Some(ui) = weak.upgrade() else { return };
        if py < wh * 0.25 || !window_active(&ui) {
            return;
        }
        let hud = ui.global::<HudState>();
        let mut stage = stage.lock().unwrap();
        stage.update_window_bounds(ww, wh, hud.get_bottombar_alignment().as_str());
        let (wx, wy) = stage.screen_to_world(px, py, ww, wh);
        if !matches!(stage.state, RoamState::Unconscious | RoamState::WakingUp)
            && stage.is_pointer_over(wx, wy)
        {
            origin.set(Some((px, py, Instant::now())));
            stage.start_drag(wx, wy);
            drop(stage);
            hud.set_stage_cursor_grabbing(true);
            hud.set_stage_cursor_hover(false);
        }
    });

    let weak = ui.as_weak();
    let stage = character.clone();
    let origin = press.clone();
    actions.on_stage_pointer_up(move |px, py, ww, wh| {
        let Some((sx, sy, start)) = origin.take() else {
            return;
        };
        let mut stage = stage.lock().unwrap();
        if (px - sx).hypot(py - sy) < 8.0 && start.elapsed() < Duration::from_millis(350) {
            let (wx, _) = stage.screen_to_world(px, py, ww, wh);
            stage.punch(wx);
        } else {
            stage.end_drag();
        }
        drop(stage);
        if let Some(ui) = weak.upgrade() {
            ui.global::<HudState>().set_stage_cursor_grabbing(false);
        }
    });
}

enum Frame {
    Gpu(slint::wgpu_30::wgpu::Texture),
    Software(SharedPixelBuffer<Rgba8Pixel>),
}

// Advance physics on the same fixed grid as the frame clock. A slightly early
// wake-up followed by a late one should not produce a duplicate pose and a jump.
fn advance_clock(deadline: &mut Instant, now: Instant) -> f32 {
    let late = now.saturating_duration_since(*deadline);
    let missed = (late.as_nanos() / FRAME_TIME.as_nanos()).min(6) as u32;
    *deadline += FRAME_TIME * (missed + 1);
    if *deadline <= now {
        *deadline = now + FRAME_TIME;
    }
    (missed + 1) as f32 / FPS as f32
}

fn render_loop(
    ui: slint::Weak<MainWindow>,
    receiver: mpsc::Receiver<Option<FrameRequest>>,
    generation: Arc<AtomicU64>,
    character: Arc<Mutex<StageCharacter>>,
    gpu: StageGpu,
) {
    let mut last_generation = 0;
    let mut deadline = Instant::now();
    while let Ok(request) = receiver.recv() {
        let Some(request) = request else {
            gpu.release_renderer();
            let mut stage = character.lock().unwrap();
            stage.ras.color = Vec::new();
            stage.ras.zbuf = Vec::new();
            drop(stage);
            crate::memory::trim_process_heap();
            continue;
        };
        let resuming = last_generation != request.generation;
        if resuming {
            // Resume from the frozen pose without simulating the time spent away.
            last_generation = request.generation;
            deadline = Instant::now();
        }
        std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
        if request.generation != generation.load(Ordering::Acquire) {
            continue;
        }
        let dt = advance_clock(&mut deadline, Instant::now());

        let mut stage = character.lock().unwrap();
        let FrameRequest {
            width,
            height,
            alignment,
            ..
        } = request;
        stage.update_window_bounds(width, height, alignment.as_str());
        if !resuming {
            stage.update(dt);
        }
        let (feet_x, feet_y) = stage.world_to_screen(stage.cur_x, stage.cur_y, width, height);
        let (_, floor_y) = stage.world_to_screen(stage.cur_x, stage.surface_y, width, height);
        let elevation = (stage.cur_y - stage.surface_y).max(0.0);
        let shadow_width = 92.0 * (1.0 - elevation * 0.02).max(0.35);
        let shadow_opacity = (0.55 - elevation * 0.018).max(0.0);
        let frame = match gpu.render(&stage) {
            Some(texture) => Frame::Gpu(texture),
            None => Frame::Software(SharedPixelBuffer::clone_from_slice(
                stage.render_sprite(),
                StageCharacter::SPRITE_W,
                StageCharacter::SPRITE_H,
            )),
        };
        drop(stage);

        let presenter = gpu.clone();
        let weak = ui.clone();
        if slint::invoke_from_event_loop(move || {
            let Some(ui) = weak.upgrade() else { return };
            PLAYBACK.with_borrow(|slot| {
                let Some(playback) = slot else { return };
                if playback.generation.load(Ordering::Relaxed) != request.generation {
                    return;
                }
                let hud = ui.global::<HudState>();
                match frame {
                    Frame::Gpu(texture) => presenter.present_texture(&ui, texture),
                    Frame::Software(pixels) => hud.set_stage_char_image(Image::from_rgba8(pixels)),
                }
                hud.set_stage_char_x(feet_x - StageCharacter::SPRITE_W as f32 * 0.5);
                hud.set_stage_char_y(
                    feet_y - StageCharacter::SPRITE_H as f32
                        + StageCharacter::FEET_OFFSET_FROM_BOTTOM_PX,
                );
                hud.set_stage_shadow_x(feet_x - shadow_width * 0.5);
                hud.set_stage_shadow_y(floor_y - 7.0);
                hud.set_stage_shadow_w(shadow_width);
                hud.set_stage_shadow_opacity(shadow_opacity);
                playback.request_frame(&ui);
            });
        })
        .is_err()
        {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_active_visible_home_animates() {
        assert_eq!(Mode::for_window(true, true, false, true), Mode::Running);
        assert_eq!(Mode::for_window(true, true, false, false), Mode::Paused);
        assert_eq!(Mode::for_window(true, true, true, true), Mode::Hidden);
        assert_eq!(Mode::for_window(true, false, false, true), Mode::Hidden);
        assert_eq!(Mode::for_window(false, true, false, true), Mode::Hidden);
    }

    #[test]
    fn frame_clock_ignores_jitter_and_skips_missed_deadlines() {
        let start = Instant::now();
        let mut deadline = start;
        assert_eq!(
            advance_clock(&mut deadline, start + Duration::from_millis(2)),
            1.0 / 60.0
        );
        assert_eq!(deadline, start + FRAME_TIME);
        assert_eq!(
            advance_clock(&mut deadline, start + FRAME_TIME * 2),
            2.0 / 60.0
        );
        assert_eq!(deadline, start + FRAME_TIME * 3);
        let later = start + Duration::from_secs(2);
        advance_clock(&mut deadline, later);
        assert_eq!(deadline, later + FRAME_TIME);
    }
}
