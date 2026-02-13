use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use enigo::{
    Button, Coordinate,
    Direction::{Press, Release},
    Enigo, Mouse, Settings,
};
use rdev::{Event, EventType, Key, grab};

// ──────────────────────────────────────────────────────────────
//  Physics constants
// ──────────────────────────────────────────────────────────────
const ACCEL: f64 = 1200.0; // pixels / sec²
const MAX_SPEED: f64 = 1800.0; // pixels / sec  (normal)
const SLOW_SPEED: f64 = 120.0; // pixels / sec  (shift held)
const SLOW_ACCEL_SCALE: f64 = 0.3; // acceleration scale when shift held
const FRICTION: f64 = 8.0; // exponential‐decay coefficient
const VEL_EPSILON: f64 = 0.5; // dead‐zone to snap velocity to 0

const TICK: Duration = Duration::from_millis(8); // ~120 FPS
const DBL_SPACE_MS: u128 = 300; // double‐space detection window

// ──────────────────────────────────────────────────────────────
//  Types
// ──────────────────────────────────────────────────────────────
enum BtnCmd {
    Down(Button),
    Up(Button),
}

struct State {
    active: bool,

    // WASD held flags
    w: bool,
    a: bool,
    s: bool,
    d: bool,

    // Modifiers
    shift: bool,
    alt: bool,

    // Velocity & sub‐pixel accumulator
    vx: f64,
    vy: f64,
    acc_x: f64,
    acc_y: f64,

    // Double‐space timing
    last_space: Option<Instant>,

    // Queued mouse‐button actions (grab → mover thread)
    btn_q: Vec<BtnCmd>,

    // Track held mouse buttons for clean release on deactivate
    held_l: bool,
    held_m: bool,
    held_r: bool,
}

impl State {
    fn new() -> Self {
        Self {
            active: false,
            w: false,
            a: false,
            s: false,
            d: false,
            shift: false,
            alt: false,
            vx: 0.0,
            vy: 0.0,
            acc_x: 0.0,
            acc_y: 0.0,
            last_space: None,
            btn_q: Vec::new(),
            held_l: false,
            held_m: false,
            held_r: false,
        }
    }

    fn deactivate(&mut self) {
        self.active = false;
        self.w = false;
        self.a = false;
        self.s = false;
        self.d = false;
        self.vx = 0.0;
        self.vy = 0.0;
        self.acc_x = 0.0;
        self.acc_y = 0.0;
        self.last_space = None;
        // release any held mouse buttons
        if self.held_l {
            self.btn_q.push(BtnCmd::Up(Button::Left));
            self.held_l = false;
        }
        if self.held_m {
            self.btn_q.push(BtnCmd::Up(Button::Middle));
            self.held_m = false;
        }
        if self.held_r {
            self.btn_q.push(BtnCmd::Up(Button::Right));
            self.held_r = false;
        }
    }
}

// ──────────────────────────────────────────────────────────────
//  Main
// ──────────────────────────────────────────────────────────────
fn main() {
    println!("╔══════════════════════════════════════╗");
    println!("║   ⌨️  Keyboard → Mouse Controller    ║");
    println!("╠══════════════════════════════════════╣");
    println!("║  Alt+Shift+I      Activate           ║");
    println!("║  Double Space     Deactivate         ║");
    println!("║  W/A/S/D          Move mouse         ║");
    println!("║  Shift + WASD     Slow / precise     ║");
    println!("║  J / K / L        Left / Mid / Right ║");
    println!("╚══════════════════════════════════════╝");
    println!();
    println!("⚠️  macOS requires Accessibility permission:");
    println!("   System Settings → Privacy & Security → Accessibility");
    println!();

    let state = Arc::new(Mutex::new(State::new()));

    // ── Mouse‐mover thread ──────────────────────────────────
    let st = Arc::clone(&state);
    thread::spawn(move || mouse_mover_loop(st));

    // ── Grab (main thread – blocks) ─────────────────────────
    println!("🔄  Listening for keyboard events …");
    let cb = make_grab_callback(state);
    if let Err(e) = grab(cb) {
        eprintln!("❌  grab error: {:?}", e);
        eprintln!("   Make sure Accessibility permission is granted.");
    }
}

// ──────────────────────────────────────────────────────────────
//  Mouse‐mover loop  (runs on a spawned thread)
// ──────────────────────────────────────────────────────────────
fn mouse_mover_loop(st: Arc<Mutex<State>>) {
    let mut enigo = Enigo::new(&Settings::default()).expect("failed to init Enigo");
    let mut last = Instant::now();

    loop {
        thread::sleep(TICK);
        let now = Instant::now();
        let dt = now.duration_since(last).as_secs_f64();
        last = now;

        let mut s = st.lock().unwrap();

        // drain button commands first
        let cmds: Vec<BtnCmd> = s.btn_q.drain(..).collect();

        if !s.active {
            drop(s);
            exec_btns(&mut enigo, cmds);
            continue;
        }

        // ── physics ──
        let max_spd = if s.shift { SLOW_SPEED } else { MAX_SPEED };
        let acc = if s.shift {
            ACCEL * SLOW_ACCEL_SCALE
        } else {
            ACCEL
        };

        // X‑axis
        let ix: f64 = bool_f(s.d) - bool_f(s.a);
        if ix != 0.0 {
            s.vx += ix * acc * dt;
        } else {
            s.vx *= (-FRICTION * dt).exp();
            if s.vx.abs() < VEL_EPSILON {
                s.vx = 0.0;
            }
        }

        // Y‑axis  (down = +Y)
        let iy: f64 = bool_f(s.s) - bool_f(s.w);
        if iy != 0.0 {
            s.vy += iy * acc * dt;
        } else {
            s.vy *= (-FRICTION * dt).exp();
            if s.vy.abs() < VEL_EPSILON {
                s.vy = 0.0;
            }
        }

        // clamp magnitude
        let spd = (s.vx * s.vx + s.vy * s.vy).sqrt();
        if spd > max_spd {
            let k = max_spd / spd;
            s.vx *= k;
            s.vy *= k;
        }

        // accumulate sub‐pixel
        s.acc_x += s.vx * dt;
        s.acc_y += s.vy * dt;
        let dx = s.acc_x as i32;
        let dy = s.acc_y as i32;
        s.acc_x -= dx as f64;
        s.acc_y -= dy as f64;

        drop(s);

        exec_btns(&mut enigo, cmds);
        if dx != 0 || dy != 0 {
            let _ = enigo.move_mouse(dx, dy, Coordinate::Rel);
        }
    }
}

#[inline]
fn bool_f(b: bool) -> f64 {
    if b { 1.0 } else { 0.0 }
}

fn exec_btns(enigo: &mut Enigo, cmds: Vec<BtnCmd>) {
    for c in cmds {
        match c {
            BtnCmd::Down(b) => {
                let _ = enigo.button(b, Press);
            }
            BtnCmd::Up(b) => {
                let _ = enigo.button(b, Release);
            }
        }
    }
}

// ──────────────────────────────────────────────────────────────
//  Grab callback  (runs on main thread via CGEventTap on macOS)
// ──────────────────────────────────────────────────────────────
fn make_grab_callback(state: Arc<Mutex<State>>) -> impl Fn(Event) -> Option<Event> {
    move |event: Event| -> Option<Event> {
        // fast path – only care about key events
        match event.event_type {
            EventType::KeyPress(_) | EventType::KeyRelease(_) => {}
            _ => return Some(event),
        }

        let mut s = state.lock().unwrap();

        match event.event_type {
            // ── modifier tracking (always pass through) ──
            EventType::KeyPress(Key::ShiftLeft | Key::ShiftRight) => {
                s.shift = true;
                Some(event)
            }
            EventType::KeyRelease(Key::ShiftLeft | Key::ShiftRight) => {
                s.shift = false;
                Some(event)
            }
            EventType::KeyPress(Key::Alt | Key::AltGr) => {
                s.alt = true;
                Some(event)
            }
            EventType::KeyRelease(Key::Alt | Key::AltGr) => {
                s.alt = false;
                Some(event)
            }

            // ── activation shortcut: Alt + Shift + I ──
            EventType::KeyPress(Key::KeyI) if s.alt && s.shift && !s.active => {
                s.active = true;
                s.vx = 0.0;
                s.vy = 0.0;
                s.acc_x = 0.0;
                s.acc_y = 0.0;
                s.last_space = None;
                println!("🟢  ACTIVATED — mouse mode ON");
                None // consume
            }

            // ── active‐mode key handling ──
            EventType::KeyPress(key) if s.active => match key {
                Key::KeyW => {
                    s.w = true;
                    None
                }
                Key::KeyA => {
                    s.a = true;
                    None
                }
                Key::KeyS => {
                    s.s = true;
                    None
                }
                Key::KeyD => {
                    s.d = true;
                    None
                }
                Key::KeyJ => {
                    s.held_l = true;
                    s.btn_q.push(BtnCmd::Down(Button::Left));
                    None
                }
                Key::KeyK => {
                    s.held_m = true;
                    s.btn_q.push(BtnCmd::Down(Button::Middle));
                    None
                }
                Key::KeyL => {
                    s.held_r = true;
                    s.btn_q.push(BtnCmd::Down(Button::Right));
                    None
                }
                Key::Space => {
                    let now = Instant::now();
                    if let Some(prev) = s.last_space {
                        if now.duration_since(prev).as_millis() < DBL_SPACE_MS {
                            s.deactivate();
                            println!("🔴  DEACTIVATED — mouse mode OFF");
                            return None;
                        }
                    }
                    s.last_space = Some(now);
                    None
                }
                _ => Some(event), // other keys pass through
            },

            EventType::KeyRelease(key) if s.active => match key {
                Key::KeyW => {
                    s.w = false;
                    None
                }
                Key::KeyA => {
                    s.a = false;
                    None
                }
                Key::KeyS => {
                    s.s = false;
                    None
                }
                Key::KeyD => {
                    s.d = false;
                    None
                }
                Key::KeyJ => {
                    s.held_l = false;
                    s.btn_q.push(BtnCmd::Up(Button::Left));
                    None
                }
                Key::KeyK => {
                    s.held_m = false;
                    s.btn_q.push(BtnCmd::Up(Button::Middle));
                    None
                }
                Key::KeyL => {
                    s.held_r = false;
                    s.btn_q.push(BtnCmd::Up(Button::Right));
                    None
                }
                Key::Space => None,
                _ => Some(event),
            },

            // ── inactive – pass everything ──
            _ => Some(event),
        }
    }
}
