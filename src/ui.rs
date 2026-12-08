//! The window: an FM-synth front panel with the flash map, drawn with egui on
//! a fixed 1536 x 1024 board scaled to the window. All state comes from the
//! controller; this module only draws it and turns clicks into actions.

use crate::controller::{AlertKind, BootSource, Controller, FileKind, Mark, Mode, Phase, PlanKind, Shared, Stage};
use crate::sectormap::{Region, region_ranges};
use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontFamily, FontId, Mesh, Pos2, Rect, Response,
    Sense, Shape, Stroke, StrokeKind, TextureHandle, TextureOptions, TextureWrapMode,
    WidgetInfo, WidgetType, pos2, vec2,
};
use eframe::egui::text::{LayoutJob, TextFormat};
use std::cell::RefCell;
use std::{fmt::Debug, hash::Hash};

const W: f32 = 1536.0;
const H: f32 = 1024.0;

const fn hex(c: u32) -> Color32 {
    Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8)
}
const BG: Color32 = hex(0x28221f);
const BG2: Color32 = hex(0x221d1a);
const INK: Color32 = hex(0xe9e4dc);
const DIM: Color32 = hex(0x8d837b);
const LAV: Color32 = hex(0xb6a2e6);
const LAVLINE: Color32 = hex(0x5d5172);
const MINT: Color32 = hex(0x7be8bb);
const KEY_TOP: Color32 = hex(0x23706f);
const KEY_BOT: Color32 = hex(0x174b4d);
const KEYLINE: Color32 = hex(0x2f8888);
const KEYINK: Color32 = hex(0xd6efe8);
const LCD1: Color32 = hex(0xb8cf66);
const LCD2: Color32 = hex(0xa1b94f);
const LCDINK: Color32 = hex(0x1d2710);
const NOW: Color32 = hex(0xff4a2a);
const WARN: Color32 = hex(0xf2b44c);
const BAD: Color32 = hex(0xff6a5a);

fn region_color(r: Region) -> Color32 {
    match r {
        Region::Boot => hex(0xa2405a),
        Region::Firmware => hex(0x5ed4bf),
        Region::Settings => hex(0xdcc395),
        Region::Pairings => hex(0x6f97cf),
        Region::Calibration => hex(0xf0e8d2),
        Region::Presets => hex(0xbd6e2a),
        Region::Sequences => hex(0x9e85c5),
        Region::Sounds => hex(0xc6717a),
        Region::Mac => hex(0x8f8b86),
        Region::Free => hex(0x3a3532),
    }
}

#[derive(PartialEq)]
enum Dialog {
    None,
    Review,
    About,
    Model,
    /// The MIDI port of a unit whose name isn't recognised.
    Port,
}

pub struct App {
    ctl: Controller,
    dialog: Dialog,
    noise: Option<TextureHandle>,
    /// When an inactive key was last pressed: the LCD's bottom line, which
    /// says what is needed, flashes for a moment.
    nudged: f64,
    /// When the operation log was last copied: COPY says COPIED for a moment.
    log_copied: f64,
    /// m-bootloader was accepted when recommended: its review opens once planned.
    review_when_planned: bool,
    /// The port chosen in the Port dialog.
    port_pick: String,
    /// The dialog whose accessible text received focus. This prevents focus
    /// from being pulled back from its buttons on every frame.
    focused_dialog: Option<String>,
    /// Control that had focus before the current modal opened.
    dialog_return_focus: Option<egui::Id>,
    /// Whether focus handling has been prepared for the current modal session.
    dialog_focus_prepared: bool,
    /// Pointer-opened dialogs should not steal or restore keyboard focus.
    last_input_was_pointer: bool,
    /// Cached operation log: joining it on every animated repaint is wasteful.
    log_lines: Vec<String>,
    log_text: String,
    /// A dialog was drawn in the last frame: its arrow keys are not passed on.
    dialog_open: bool,
    /// The input of the last frame a dialog was drawn in, the one that closed it,
    /// was the pointer's.
    dialog_input_was_pointer: bool,
    /// The dialog closed while an operation ran: focus goes back when it ends.
    restore_after_busy: bool,
    /// The selected operation key: focus goes there when the control that had it
    /// before a dialog can no longer take it.
    selected_operation: Option<egui::Id>,
    /// A file dialog was open in the last frame.
    was_picking: bool,
    /// The key that opened the file dialog with the keyboard: focus goes back to
    /// it when the dialog closes, unless the user moved on meanwhile.
    picker_return_focus: Option<egui::Id>,
    fonts: crate::fonts::Fonts,
}

/// Where donations for code signing go (the About dialog).
const SPONSORS: &str = "https://github.com/sponsors/jvitkauskas";
const KO_FI: &str = "https://ko-fi.com/jvitkauskas";

/// How long COPY says COPIED after the operation log is copied (s).
const LOG_COPIED: f64 = 1.5;

/// How long the LCD's bottom line flashes after an inactive key is pressed (s).
const NUDGE: f64 = 1.2;

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let fonts = crate::fonts::Fonts::default();
        fonts.install(&cc.egui_ctx);
        // MFLASHER_DIALOG=about opens the About dialog at start (for screenshots)
        let dialog = if std::env::var("MFLASHER_DIALOG").as_deref() == Ok("about") { Dialog::About } else { Dialog::None };
        App {
            ctl: Controller::new(cc.egui_ctx.clone()),
            dialog,
            noise: None,
            nudged: f64::NEG_INFINITY,
            log_copied: f64::NEG_INFINITY,
            review_when_planned: false,
            port_pick: String::new(),
            focused_dialog: None,
            dialog_return_focus: None,
            dialog_focus_prepared: false,
            last_input_was_pointer: false,
            log_lines: vec![],
            log_text: String::new(),
            dialog_open: false,
            dialog_input_was_pointer: false,
            restore_after_busy: false,
            selected_operation: None,
            was_picking: false,
            picker_return_focus: None,
            fonts,
        }
    }
}

/// A custom-painted control with the semantics expected by the platform's
/// accessibility API. `Sense::click` also gives it Tab focus and lets egui
/// turn Enter, Space and an AccessKit click action into `Response::clicked`.
#[derive(Clone, Copy)]
struct ControlState {
    enabled: bool,
    exposed: bool,
}

fn accessible_control(
    ui: &egui::Ui,
    rect: Rect,
    id: impl Hash + Debug,
    typ: WidgetType,
    label: impl Into<String>,
    state: ControlState,
    selected: Option<bool>,
) -> Response {
    let response = accessible_key(ui, rect, id, typ, label, state, selected);
    if state.exposed && response.has_focus() {
        ui.painter().rect_stroke(
            rect.expand(3.0),
            CornerRadius::same(3),
            Stroke::new(2.0, INK),
            StrokeKind::Outside,
        );
    }
    response
}

/// An `accessible_control` drawn with `key()`, which draws its focus ring.
fn accessible_key(
    ui: &egui::Ui,
    rect: Rect,
    id: impl Hash + Debug,
    typ: WidgetType,
    label: impl Into<String>,
    state: ControlState,
    selected: Option<bool>,
) -> Response {
    let response = ui.interact(rect, ui.id().with(id), if state.enabled { Sense::click() } else { Sense::hover() });
    let label = label.into();
    response.widget_info(|| match selected {
        Some(selected) => WidgetInfo::selected(typ, state.enabled, selected, &label),
        None => WidgetInfo::labeled(typ, state.enabled, &label),
    });
    if !state.exposed {
        ui.ctx().accesskit_node_builder(response.id, |node| node.set_hidden());
    }
    response
}

/// Expose custom-painted text as one concise item instead of one node per
/// visual line. It is intentionally not a live region: frequent unsolicited
/// announcements duplicate information already available in the window and
/// interrupt a screen-reader user's workflow.
fn accessible_text(ui: &egui::Ui, rect: Rect, id: impl Hash + Debug, text: impl Into<String>) -> Response {
    let response = ui.interact(rect, ui.id().with(id), Sense::focusable_noninteractive());
    let text = text.into();
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, &text));
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect.expand(3.0),
            CornerRadius::same(3),
            Stroke::new(2.0, LAV),
            StrokeKind::Outside,
        );
    }
    response
}

/// A real multiline text control gives screen readers the text ranges and
/// line boundaries they need for cursor navigation. The immutable `&str`
/// buffer keeps it read-only while still allowing selection and copying.
fn accessible_readonly_text(
    ui: &mut egui::Ui,
    rect: Rect,
    id: impl Hash + Debug,
    label: &str,
    text: &str,
    font: FontId,
) -> Response {
    let id = ui.id().with(id);
    let mut buffer = text;
    let rows = text.lines().count().max(4);
    let mut layouter = |ui: &egui::Ui, text: &dyn egui::TextBuffer, wrap_width: f32| {
        let mut job = LayoutJob::default();
        job.wrap.max_width = wrap_width;
        for line in text.as_str().split_inclusive('\n') {
            let color = if line.contains("Refused") || line.contains("error") || line.contains("gone") {
                WARN
            } else {
                hex(0xcfeee2)
            };
            job.append(
                line,
                0.0,
                TextFormat {
                    font_id: font.clone(),
                    line_height: Some(font.size * 19.0 / 13.0),
                    color,
                    ..Default::default()
                },
            );
        }
        ui.fonts_mut(|fonts| fonts.layout_job(job))
    };
    let response = ui
        .scope_builder(
            egui::UiBuilder::new()
                .max_rect(rect)
                .layout(egui::Layout::top_down(egui::Align::Min)),
            |ui| {
                egui::ScrollArea::vertical()
                    .id_salt(id.with("scroll"))
                    .max_width(rect.width())
                    .max_height(rect.height())
                    .min_scrolled_height(rect.height())
                    .auto_shrink([false, false])
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        egui::TextEdit::multiline(&mut buffer)
                            .id(id)
                            .font(font.clone())
                            .layouter(&mut layouter)
                            .desired_width(ui.available_width())
                            .desired_rows(rows)
                            .frame(egui::Frame::NONE)
                            .show(ui)
                            .response
                            .response
                    })
                    .inner
            },
        )
        .inner;
    ui.ctx().accesskit_node_builder(response.id, |node| {
        node.set_label(label);
        node.set_read_only();
    });
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect.expand(3.0),
            CornerRadius::same(3),
            Stroke::new(2.0, LAV),
            StrokeKind::Outside,
        );
    }
    response
}

fn accessible_progress(ui: &egui::Ui, rect: Rect, value: f32, label: impl Into<String>) {
    let response = ui.interact(rect, ui.id().with("transfer-progress"), Sense::focusable_noninteractive());
    let label = label.into();
    let percent = f64::from(value.clamp(0.0, 1.0) * 100.0);
    response.widget_info(|| {
        let mut info = WidgetInfo::labeled(WidgetType::ProgressIndicator, true, &label);
        info.value = Some(percent);
        info
    });
    ui.ctx().accesskit_node_builder(response.id, |node| {
        node.set_min_numeric_value(0.0);
        node.set_max_numeric_value(100.0);
    });
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect.expand(3.0),
            CornerRadius::same(3),
            Stroke::new(2.0, LAV),
            StrokeKind::Outside,
        );
    }
}

fn accessible_radio_group(ui: &egui::Ui, rect: Rect, id: impl Hash + Debug, label: &str) -> Response {
    let response = ui.interact(rect, ui.id().with(id), Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, label));
    ui.ctx().accesskit_node_builder(response.id, |node| {
        node.set_role(egui::accesskit::Role::RadioGroup);
        node.clear_value();
        node.set_label(label);
    });
    response
}

fn dialog_accessible_text(title: &str, body: &str, review_line: Option<&str>) -> String {
    match review_line {
        Some(line) => format!("{title}. {line}. {body}"),
        None => format!("{title}. {body}"),
    }
}

fn right_aligned_button_layout(widths: &[f32], right: f32, gap: f32) -> Vec<(f32, f32)> {
    let mut x = right;
    let mut layout = Vec::with_capacity(widths.len());
    for &width in widths.iter().rev() {
        x -= width;
        layout.push((x, width));
        x -= gap;
    }
    layout.reverse();
    layout
}

fn restore_focus_after_dialog(ui: &egui::Ui, previous: &mut Option<egui::Id>, fallback: Option<egui::Id>) {
    let Some(previous) = previous.take() else {
        return;
    };
    let focusable = |id: &egui::Id| {
        ui.ctx()
            .read_response(*id)
            .is_some_and(|response| response.enabled() && response.sense.is_focusable())
    };
    let focus = [Some(previous), fallback]
        .into_iter()
        .flatten()
        .find(focusable)
        .unwrap_or_else(|| ui.id().with("about"));
    ui.memory_mut(|memory| memory.request_focus(focus));
}

fn remember_dialog_focus(
    ui: &egui::Ui,
    prepared: &mut bool,
    previous: &mut Option<egui::Id>,
    pointer: bool,
) {
    if !*prepared {
        *previous = (!pointer).then(|| ui.memory(|memory| memory.focused())).flatten();
        *prepared = true;
    }
}

/// egui moves focus with the arrow keys to the nearest control in that
/// direction. In a dialog that is the lit key (WRITE, YES, the model), so ↓
/// then Enter from the dialog's text would confirm it: dialogs are moved
/// through with Tab only.
fn drop_arrow_keys(raw_input: &mut egui::RawInput) {
    raw_input.events.retain(|event| {
        !matches!(
            event,
            egui::Event::Key {
                key: egui::Key::ArrowUp | egui::Key::ArrowDown | egui::Key::ArrowLeft | egui::Key::ArrowRight,
                ..
            }
        )
    });
}

/// `drop_arrow_keys` only knows of a dialog drawn in the frame before: on the
/// frame a dialog opens (Enter and ↓ in one batch, or a dialog the program
/// opens), egui would still move focus with an arrow key to the nearest
/// control among those drawn in this frame, the dialog's keys included.
fn hold_arrow_focus(ui: &egui::Ui) {
    let arrow_last = ui.input(|input| {
        input.events.iter().rev().find_map(|event| match event {
            egui::Event::Key { key, pressed: true, modifiers, .. } => match key {
                egui::Key::ArrowUp | egui::Key::ArrowDown | egui::Key::ArrowLeft | egui::Key::ArrowRight
                    if !modifiers.any() => Some(true),
                // (as egui: Tab, Shift+Tab and Escape move focus, with other modifiers they don't)
                egui::Key::Tab if !modifiers.any() || modifiers.shift_only() => Some(false),
                egui::Key::Escape if !modifiers.any() => Some(false),
                _ => None,
            },
            _ => None,
        })
    });
    if arrow_last == Some(true) {
        ui.memory_mut(|memory| memory.move_focus(egui::FocusDirection::None));
    }
}

fn should_focus_dialog(pointer_input: bool, focused_dialog: Option<&str>, dialog: &str) -> bool {
    !pointer_input && focused_dialog != Some(dialog)
}

/// The LCD's bottom line for the current state.
fn prompt(s: &Shared) -> String {
    let n_done = s.marks.values().filter(|m| matches!(m, Mark::Written | Mark::Verified)).count();
    match (&s.device, s.phase) {
        (None, Phase::Connecting) => "DO NOT UNPLUG OR SWITCH OFF".into(),
        (None, _) if s.multiple => "CONNECT ONLY ONE UNIT".into(),
        (None, _) if s.midi.is_some() => format!("{} RUNNING · PRESS DOWNLOAD MODE", s.midi.clone().unwrap_or_default().to_uppercase()),
        (None, _) => "HOLD SEQ REC (SMK-37) OR REC (FM-1) WHILE SWITCHING ON".into(),
        (Some(_), Phase::Working) if s.mode == Mode::Backup => "SAVING FULL BACKUP · 1 MiB".into(),
        (Some(_), Phase::Working) if s.stage[2] == Stage::Idle => "SAVING A BACKUP FIRST · DO NOT SWITCH OFF".into(),
        (Some(_), Phase::Working) => {
            let total = s.plan.as_ref().map(|p| p.count).unwrap_or(0);
            let verb = if s.stage[3] == Stage::Active { "VERIFYING" } else { "WRITING" };
            format!("{verb} 0x{:05X} · {n_done} / {total} · DO NOT SWITCH OFF", s.cur.unwrap_or(0))
        }
        (Some(_), Phase::Done) if s.mode == Mode::Backup => format!("BACKUP SAVED · {}", s.backup_saved.clone().unwrap_or_default()),
        (Some(_), Phase::Done) => format!("DONE · {} SECTORS VERIFIED · SWITCH OFF AND ON", s.plan.as_ref().map(|p| p.count).unwrap_or(0)),
        (Some(_), _) => match &s.plan {
            None => "CHOOSE AN OPERATION BELOW".into(),
            Some(p) => match p.kind {
                PlanKind::Refused => format!("REFUSED · {}", p.title.to_uppercase()),
                PlanKind::Need => p.title.to_uppercase(),
                PlanKind::Backup => "SAVE FULL BACKUP · 1 MiB · WRITES NOTHING".into(),
                PlanKind::Write if p.count == 0 => "NOTHING TO WRITE · ALREADY ON THE UNIT".into(),
                PlanKind::Write => {
                    let what = match s.mode {
                        Mode::Firmware => format!("INSTALL {}", s.file(FileKind::Firmware).unwrap_or_default().trim_end_matches(".fwsc")),
                        Mode::Restore => format!("RESTORE {}", s.file(FileKind::Restore).unwrap_or_default().trim_end_matches(".bin")),
                        _ => match s.boot_source {
                            BootSource::Open => format!("M-BOOTLOADER {}", s.open_version),
                            BootSource::Stock => "STOCK BOOTLOADER".into(),
                            BootSource::File => format!("BOOTLOADER {}", s.file(FileKind::BootFile).unwrap_or_default()),
                        },
                    };
                    let line = format!("{what} · {} SECTORS ({} KiB) · {}", p.count, p.count * 4, p.short);
                    if line.chars().count() <= 60 { line } else { format!("{what} · {} SECTORS · {}", p.count, p.short) }
                }
            },
        },
    }
}

impl eframe::App for App {
    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        if self.dialog_open {
            drop_arrow_keys(raw_input);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let st = self.ctl.snapshot();
        let ctx = ui.ctx().clone();
        let (pointer_clicked, non_pointer_input) = ctx.input(|input| {
            (
                input.pointer.primary_clicked(),
                input.events.iter().any(|event| {
                    matches!(
                        event,
                        egui::Event::Key { pressed: true, .. } | egui::Event::AccessKitActionRequest(_)
                    )
                }),
            )
        });
        if pointer_clicked {
            self.last_input_was_pointer = true;
        } else if non_pointer_input {
            self.last_input_was_pointer = false;
        }
        if self.picker_return_focus.is_some()
            && (pointer_clicked || ctx.memory(|memory| memory.focused()).is_some_and(|f| Some(f) != self.picker_return_focus))
        {
            // the user moved on while the file dialog was open, or clicked
            self.picker_return_focus = None;
        }
        let screen = ctx.content_rect();
        let s = (screen.width() / W).min(screen.height() / H);
        let board = Board { s, o: screen.center() - vec2(W * s, H * s) / 2.0 };
        let painter = ui.painter().clone();
        // letters the fonts lack, from the texts drawn: looked for after the frame
        let fonts = std::mem::take(&mut self.fonts);
        let missing = RefCell::new(vec![]);
        let p = Painter { p: &painter, b: &board, fonts: &fonts, missing: &missing };
        let noise = self.noise.get_or_insert_with(|| noise_texture(&ctx)).clone();
        let dev = st.device.as_ref();
        let busy = st.busy;
        if self.review_when_planned && !st.busy {
            // planned (installing m-bootloader, chosen when it was recommended): review it as any write
            if st.mode == Mode::Bootloader && st.phase == Phase::Ready && st.alert.is_none()
                && st.plan.as_ref().is_some_and(|p| p.ready) && self.dialog == Dialog::None {
                self.dialog = Dialog::Review;
            }
            self.review_when_planned = false;
        }
        let modal = self.dialog != Dialog::None || st.alert.is_some() || st.suggest_boot.is_some();
        let picking = st.picking;
        self.was_picking = picking;
        if modal && !self.dialog_focus_prepared {
            // (an alert while the file dialog is open or as it closes: focus goes back
            // to its key after the alert, and after the file dialog)
            if let Some(id) = self.picker_return_focus.take() {
                self.dialog_return_focus = Some(id);
                self.dialog_focus_prepared = true;
            }
        }
        if modal {
            remember_dialog_focus(
                ui,
                &mut self.dialog_focus_prepared,
                &mut self.dialog_return_focus,
                self.last_input_was_pointer,
            );
        }
        let active = !modal && !busy && !picking; // clicks allowed
        let button = |id: &str, label: &str, r: Rect, enabled: bool| {
            accessible_control(ui, r, id, WidgetType::Button, label, ControlState { enabled, exposed: !modal }, None)
        };
        let key_button = |id: &str, label: &str, r: Rect, enabled: bool| {
            accessible_key(ui, r, id, WidgetType::Button, label, ControlState { enabled, exposed: !modal }, None)
        };

        // ---- background ----
        p.rect(screen, BG2);
        let board_rect = board.r(0.0, 0.0, W, H);
        p.vgrad(board_rect, hex(0x2d2622), BG2);
        let mut m = Mesh::with_texture(noise.id());
        m.add_rect_with_uv(board_rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(W / 160.0, H / 160.0)), Color32::WHITE);
        painter.add(Shape::mesh(m));

        // ---- masthead ----
        let origin = board.p(40.0, 116.0);
        let ww = crate::wordmark::draw(&painter, origin.x, origin.y, 72.0 * s, MINT) / s;
        p.text(38.0 + ww + 24.0, 70.0, Align2::LEFT_CENTER, "USB FIRMWARE UTILITY", "tech", 21.0, LAV, 2.4);
        p.text(38.0 + ww + 24.0, 96.0, Align2::LEFT_CENTER, "FOR THE FM-1 AND SMK-37", "tech", 14.0, hex(0x8f80b6), 3.0);
        p.text(1500.0, 80.0, Align2::RIGHT_CENTER, &format!("v{}", env!("CARGO_PKG_VERSION")), "tech", 14.0, LAV, 1.0);
        let aw = p.text(1420.0, 80.0, Align2::RIGHT_CENTER, "ABOUT", "tech", 17.0, hex(0xa9d8e6), 2.0);
        p.text(1420.0 - aw - 14.0, 80.0, Align2::RIGHT_CENTER, "|", "tech", 17.0, LAVLINE, 0.0);
        let bw = p.text(1420.0 - aw - 34.0, 80.0, Align2::RIGHT_CENTER, "BACKUPS", "tech", 17.0, hex(0xa9d8e6), 2.0);
        if button("about", "About M-Flasher", board.r(1420.0 - aw, 68.0, aw, 24.0), !modal).clicked() {
            self.dialog = Dialog::About;
        }
        if button("backups", "Open backups folder", board.r(1420.0 - aw - 34.0 - bw, 68.0, bw, 24.0), !modal).clicked() {
            self.ctl.open_backups();
        }
        p.hline(36.0, 1500.0, 128.0, LAVLINE);
        p.vline(913.0, 142.0, 988.0, LAVLINE);

        // ---- LCD ----
        p.label(38.0, 148.0, "CONNECTED DEVICE", None);
        let bezel = board.r(38.0, 158.0, 853.0, 212.0);
        p.rect(bezel, hex(0x141110));
        p.frame(bezel, hex(0x3a322d), 1.0);
        let lcd = board.r(62.0, 173.0, 805.0, 182.0);
        p.vgrad(lcd, LCD1, LCD2);
        p.frame(lcd, hex(0x77913a), 2.0);
        for y in (0..182).step_by(4) {
            p.hline(62.0, 867.0, 173.0 + y as f32, Color32::from_black_alpha(9));
        }
        lcd_icon(&p, 92.0, 196.0, dev.is_some());
        p.vline(346.0, 185.0, 312.0, LCDINK);
        p.hline(84.0, 845.0, 317.0, LCDINK);
        let (l1, l2, l3) = match dev {
            Some(d) => (d.model.replace(" (probably)", "").to_uppercase(),
                        if d.certain { "USB CONNECTED · DOWNLOAD MODE".to_string() } else { "MODEL NOT CERTAIN · CHECK BELOW".into() },
                        "FLASH 1 MiB".to_string()),
            None if st.phase == Phase::Connecting => ("READING".into(), "FLASH READ · CHECKING".into(), format!("{}%", (st.pct * 100.0) as u32)),
            None => ("NO UNIT".into(), if st.multiple { "MORE THAN ONE UNIT".into() } else { "WAITING FOR DOWNLOAD MODE".into() }, "USB".into()),
        };
        p.text_fit(372.0, 214.0, &l1, "lcd", 58.0, 470.0, LCDINK, 2.0);
        p.text_fit(372.0, 254.0, &l2, "lcd", 30.0, 470.0, LCDINK, 1.5);
        p.hline(372.0, 845.0, 272.0, LCDINK);
        p.text(372.0, 293.0, Align2::LEFT_CENTER, &l3, "lcd", 30.0, LCDINK, 1.5);
        let line = prompt(&st);
        let alert_ink = st.plan.as_ref().is_some_and(|p| p.kind == PlanKind::Refused);
        let mut ink = if alert_ink { hex(0x5b1206) } else { LCDINK };
        // after an inactive key: the line shakes, and flashes inverted three times
        let now = ctx.input(|i| i.time);
        let t = now - self.nudged;
        let mut dx = 0.0;
        if (0.0..NUDGE).contains(&t) {
            dx = (t * 45.0).sin() as f32 * 5.0 * (1.0 - t as f32 / 0.45).max(0.0);
            if ((t / 0.2) as i64) % 2 == 0 {
                p.rect(board.r(76.0, 323.0, 784.0, 28.0), ink);
                ink = LCD1;
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
        }
        let pw = p.text_fit(84.0 + dx, 337.0, &line, "lcd", 29.0, 740.0, ink, 1.4);
        if (now * 2.0) as i64 % 2 == 0 {
            p.rect(board.r(84.0 + dx + pw + 8.0, 326.0, 13.0, 22.0), ink);
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(500));

        let device_summary = match dev {
            Some(d) => format!(
                "Connected device. Model: {}. Firmware: {}. Firmware check: {}. Bootloader: {}. Flash chip: {}. Chip key: {}",
                d.model, d.firmware, d.app, d.bootloader, d.flash, d.chip_key
            ),
            None if st.phase == Phase::Connecting => "Connecting to device".to_string(),
            None if st.multiple => "More than one device found".to_string(),
            None if let Some(name) = &st.midi => format!("{name} is running over USB MIDI"),
            None => {
                let mut summary = concat!(
                    "No device connected. If M-VAVE firmware or Felucca is running, connect it and use Download Mode. ",
                    "If Felucca, SLOOP, or Snoop37 is running, hold Octave minus and Octave plus for 5 seconds. ",
                    "Then connect USB with a data cable and no hub."
                )
                .to_string();
                if cfg!(target_os = "macos") {
                    summary.push_str(" At the removable volume prompt, choose Allow; that volume is the unit.");
                }
                summary
            }
        };
        if !modal {
            accessible_text(ui, board.r(62.0, 173.0, 805.0, 142.0), "device-summary", device_summary);
        }
        let spoken_status = match (st.phase, st.mode, st.stage[2], st.stage[3]) {
            (Phase::Working, Mode::Backup, _, _) => "Saving full backup. Do not unplug or switch off".to_string(),
            (Phase::Working, _, Stage::Idle, _) => "Saving a backup before writing. Do not unplug or switch off".to_string(),
            (Phase::Working, _, _, Stage::Active) => "Verifying. Do not unplug or switch off".to_string(),
            (Phase::Working, _, _, _) => "Writing. Do not unplug or switch off".to_string(),
            _ => line.clone(),
        };
        if !modal {
            accessible_text(ui, board.r(76.0, 323.0, 784.0, 28.0), "device-status", spoken_status);
        }

        // ---- device info ----
        p.label(38.0, 388.0, "DEVICE INFO", Some(891.0));
        let dash = "–".to_string();
        let rows: [[(&str, String, Color32); 2]; 3] = match dev {
            Some(d) => [
                [("MODEL", d.model.to_uppercase(), if d.certain { INK } else { WARN }), ("BOOTLOADER", d.bootloader.clone(), INK)],
                [("FIRMWARE", d.firmware.clone(), INK), ("FLASH CHIP", format!("{} · 1 MiB", d.flash), INK)],
                [("FIRMWARE CHECK", d.app.clone(), if d.app_ok { MINT } else { BAD }), ("CHIP KEY", d.chip_key.clone(), if d.chip_key_ok { INK } else { WARN })],
            ],
            None => [
                [("MODEL", dash.clone(), INK), ("BOOTLOADER", dash.clone(), INK)],
                [("FIRMWARE", dash.clone(), INK), ("FLASH CHIP", dash.clone(), INK)],
                [("FIRMWARE CHECK", dash.clone(), INK), ("CHIP KEY", dash.clone(), INK)],
            ],
        };
        for (i, row) in rows.iter().enumerate() {
            let y = 413.0 + i as f32 * 29.0;
            for (j, (k, v, c)) in row.iter().enumerate() {
                let x = if j == 0 { 38.0 } else { 484.0 };
                p.text(x + 10.0, y, Align2::LEFT_CENTER, k, "tech", 14.0, LAV, 1.6);
                p.text_fit(x + 160.0, y, v, "plex", 15.0, 240.0, *c, 0.0);
                p.hline(x, x + 407.0, y + 14.5, hex(0x3c3433));
            }
        }
        p.vline(465.0, 402.0, 484.0, LAVLINE);
        if let Some(d) = dev {
            if !d.certain {
                let r = board.r(48.0, 400.0, 400.0, 26.0);
                let response = button("model", "Choose device model", r, active);
                if response.hovered() && active {
                    painter.rect_stroke(r, CornerRadius::ZERO, Stroke::new(s, WARN), StrokeKind::Inside);
                }
                p.text(440.0, 413.0, Align2::RIGHT_CENTER, "CHOOSE ▸", "tech", 12.0, WARN, 1.0);
                if response.clicked() {
                    self.dialog = Dialog::Model;
                }
            }
        }

        // ---- operation keys ----
        self.selected_operation = None;
        p.label(38.0, 510.0, "OPERATIONS", Some(891.0));
        let keys = [
            (Mode::Backup, "BACKUP", "FULL FLASH", Icon::Backup),
            (Mode::Restore, "RESTORE", "FULL FLASH", Icon::Restore),
            (Mode::Firmware, "FLASH", "FIRMWARE", Icon::Chip),
            (Mode::Bootloader, "FLASH", "BOOTLOADER", Icon::Boot),
        ];
        let kw = (853.0 - 3.0 * 14.0) / 4.0;
        for (i, (mode, t1, t2, icon)) in keys.iter().enumerate() {
            let x = 38.0 + i as f32 * (kw + 14.0);
            let r = board.r(x, 524.0, kw, 72.0);
            let on = dev.is_some() && st.mode == *mode;
            let enabled = dev.is_some() && active;
            let label = format!("{t1} {t2}");
            let response = accessible_key(
                ui,
                r,
                format!("op{i}"),
                WidgetType::RadioButton,
                label,
                ControlState { enabled, exposed: !modal },
                Some(on),
            );
            key(&p, r, on, response.hovered() && enabled, !enabled && !on, response.has_focus());
            if on {
                self.selected_operation = Some(response.id);
            }
            draw_icon(&p, *icon, x + 22.0, 543.0, 34.0, KEYINK);
            p.text(x + 70.0, 549.0, Align2::LEFT_CENTER, t1, "cond", 21.0, KEYINK, 1.6);
            p.text(x + 70.0, 571.0, Align2::LEFT_CENTER, t2, "cond", 21.0, KEYINK, 1.6);
            led(&p, board.p(x + kw - 18.0, 542.0), on);
            if response.clicked() {
                self.ctl.select_mode(*mode);
            } else if response.hovered() && !modal && ui.input(|i| i.pointer.primary_clicked()) {
                self.nudged = now;
            }
        }

        // ---- operation panel ----
        let title = match (dev, st.mode) {
            (None, _) => "HOW TO CONNECT",
            (_, Mode::Backup) => "BACKUP DESTINATION",
            (_, Mode::Restore) => "BACKUP FILE",
            (_, Mode::Firmware) => "FIRMWARE FILE",
            (_, Mode::Bootloader) => "BOOTLOADER SOURCE",
        };
        p.label(38.0, 630.0, title, Some(891.0));
        p.frame(board.r(38.0, 640.0, 853.0, 146.0), LAVLINE, 1.0);
        let file_row = |p: &Painter, label: &str, value: Option<String>, button: &str, id: &str| -> bool {
            p.text(56.0, 674.0, Align2::LEFT_CENTER, label, "tech", 14.0, LAV, 1.5);
            let field = board.r(200.0, 655.0, 514.0, 38.0);
            p.rect(field, hex(0x1d1917));
            p.frame(field, hex(0x5a5060), 1.0);
            let (txt, col) = match value { Some(v) => (v, INK), None => ("no file chosen".into(), hex(0x5c534d)) };
            p.text_fit(214.0, 674.0, &txt, "plex", 17.0, 490.0, col, 0.0);
            let br = board.r(728.0, 655.0, 146.0, 38.0);
            let choosing = picking && button == "CHOOSE FILE";
            let accessible_label = format!("{}. {label}: {txt}", if choosing { "CHOOSING FILE" } else { button });
            let button = if choosing { "CHOOSING…" } else { button };
            let response = accessible_key(
                ui,
                br,
                id,
                WidgetType::Button,
                accessible_label,
                ControlState { enabled: active, exposed: !modal },
                None,
            );
            key(p, br, false, response.hovered() && active, !active, response.has_focus());
            p.text(801.0, 674.0, Align2::CENTER_CENTER, button, "cond", 18.0, KEYINK, 1.6);
            response.clicked()
        };
        let auto_line = match &st.backup_saved {
            Some(n) => format!("AUTO BACKUP SAVED · {n}"),
            None => "AUTO BACKUP BEFORE EVERY WRITE".into(),
        };
        match (dev, st.mode) {
            (None, _) if st.midi.is_some() => {
                let name = st.midi.clone().unwrap_or_default();
                if file_row(&p, "USB MIDI", Some(format!("{name} · running")), "DOWNLOAD MODE", "softkey") {
                    self.ctl.enter_download_mode();
                }
                p.text(56.0, 720.0, Align2::LEFT_CENTER,
                    "Restarts it into download mode with a MIDI message: no keys, whichever bootloader it has.",
                    "tech", 15.0, DIM, 0.3);
                p.text(56.0, 744.0, Align2::LEFT_CENTER,
                    "Nothing is written. Switching it off and on leaves download mode.", "tech", 15.0, DIM, 0.3);
            }
            (None, _) => {
                let mut rows = vec![
                    ("M-VAVE firmware or Felucca running", "connect it: DOWNLOAD MODE appears here"),
                    ("SMK-37 with m-bootloader", "hold SEQ REC while switching on"),
                    ("FM-1 with m-bootloader", "hold REC while switching on"),
                    ("Felucca, SLOOP, Snoop37 running", "hold OCT- and OCT+ for 5 s"),
                    ("Then", "connect USB: a data cable, no hub"),
                ];
                if cfg!(target_os = "macos") {
                    rows.push(("Removable volume prompt", "choose Allow: that is the unit"));
                }
                // a firmware whose MIDI name isn't recognised: the user says which port is the unit
                let other = !st.other_midi.is_empty();
                if other {
                    rows.insert(1, ("Another firmware running", "CHOOSE ITS MIDI PORT"));
                }
                let step = if rows.len() > 5 { 105.0 / (rows.len() - 1) as f32 } else { 25.0 };
                for (i, (a, b)) in rows.iter().enumerate() {
                    let y = 662.0 + i as f32 * step;
                    p.text(56.0, y, Align2::LEFT_CENTER, a, "tech", 15.5, LAV, 0.0);
                    if other && i == 1 {
                        let w = p.measure(b, "tech", 15.5, 0.0);
                        let r = board.r(350.0, y - step / 2.0, w + 20.0, step);
                        let response = button("otherport", "Choose the unit's MIDI port", r, active);
                        if response.hovered() && active {
                            painter.rect_stroke(r, CornerRadius::ZERO, Stroke::new(s, MINT), StrokeKind::Inside);
                        }
                        p.text(360.0, y, Align2::LEFT_CENTER, b, "tech", 15.5, MINT, 0.0);
                        p.hline(360.0, 360.0 + w, y + 9.0, MINT);
                        if response.clicked() {
                            if !st.other_midi.contains(&self.port_pick) {
                                self.port_pick = st.other_midi[0].clone();
                            }
                            self.dialog = Dialog::Port;
                        }
                    } else {
                        p.text(360.0, y, Align2::LEFT_CENTER, b, "tech", 15.5, INK, 0.0);
                    }
                }
            }
            (_, Mode::Backup) => {
                let dir = st.backup_dir.display().to_string();
                if file_row(&p, "FOLDER", Some(dir), "OPEN FOLDER", "openfolder") {
                    self.ctl.open_backups();
                }
                p.text(56.0, 720.0, Align2::LEFT_CENTER,
                    "Saves the whole flash (1 MiB, read and checked when the unit connected) with a .json describing it.",
                    "tech", 15.0, DIM, 0.3);
                p.text(56.0, 744.0, Align2::LEFT_CENTER, "Nothing is written to the unit.", "tech", 15.0, DIM, 0.3);
            }
            (_, Mode::Restore) => {
                if file_row(&p, "BACKUP FILE", st.file(FileKind::Restore), "CHOOSE FILE", "chooserestore") {
                    self.picker_opened(ui, ui.id().with("chooserestore"));
                    self.ctl.choose_file(FileKind::Restore, rfd::FileDialog::new().set_parent(frame));
                }
                let chosen = st.file(FileKind::Restore);
                for (i, b) in st.backups.iter().take(2).enumerate() {
                    let y = 706.0 + i as f32 * 20.0;
                    let r = board.r(50.0, y - 10.0, 820.0, 20.0);
                    let sel = chosen.as_deref() == Some(b.name.as_str());
                    let label = format!("Backup {}, {}, firmware {}", b.name, b.time, b.firmware);
                    let response = accessible_control(
                        ui,
                        r,
                        ("backup", &b.name),
                        WidgetType::RadioButton,
                        label,
                        ControlState { enabled: active, exposed: !modal },
                        Some(sel),
                    );
                    if response.hovered() && active {
                        p.rect(r, hex(0x312a26));
                    }
                    if sel || (response.hovered() && active) {
                        p.rect(board.r(50.0, y - 10.0, 2.0, 20.0), MINT);
                    }
                    let col = if sel { MINT } else { INK };
                    p.text(58.0, y, Align2::LEFT_CENTER, &b.name, "plex", 14.0, col, 0.0);
                    p.text(370.0, y, Align2::LEFT_CENTER, &b.time, "plex", 14.0, DIM, 0.0);
                    p.text_fit(530.0, y, &b.firmware, "plex", 14.0, 330.0, DIM, 0.0);
                    if response.clicked() {
                        self.ctl.pick_backup(b.path.clone());
                    }
                }
                if checkbox(
                    ui,
                    &p,
                    56.0,
                    748.0,
                    "Keep this unit's bootloader (don't restore the boot area)",
                    st.keep_boot,
                    ControlState { enabled: active, exposed: !modal },
                ) {
                    self.ctl.set_keep_boot(!st.keep_boot);
                }
                p.text(56.0, 772.0, Align2::LEFT_CENTER, &auto_line, "tech", 13.5, LAV, 2.0);
            }
            (_, Mode::Firmware) => {
                if file_row(&p, "FIRMWARE FILE", st.file(FileKind::Firmware), "CHOOSE FILE", "choosefw") {
                    self.picker_opened(ui, ui.id().with("choosefw"));
                    self.ctl.choose_file(FileKind::Firmware, rfd::FileDialog::new().set_parent(frame));
                }
                p.text(56.0, 743.0, Align2::LEFT_CENTER, "The unit's bootloader is kept. To change it, use FLASH BOOTLOADER.", "plex", 14.0, DIM, 0.0);
                p.text(56.0, 772.0, Align2::LEFT_CENTER, &auto_line, "tech", 13.5, LAV, 2.0);
            }
            (_, Mode::Bootloader) => {
                p.text(56.0, 674.0, Align2::LEFT_CENTER, "SOURCE", "tech", 14.0, LAV, 1.5);
                let mut x = 200.0;
                let opts = [
                    (BootSource::Open, format!("M-BOOTLOADER {}", st.open_version).to_uppercase()),
                    (BootSource::Stock, "STOCK (FROM .FWSC)".into()),
                    (BootSource::File, "FILE (.BOOT)".into()),
                ];
                for (src, t) in opts.iter() {
                    let w = t.len() as f32 * 9.5 + 36.0;
                    let r = board.r(x, 655.0, w, 38.0);
                    let selected = st.boot_source == *src;
                    let response = accessible_key(
                        ui,
                        r,
                        ("boot-source", t),
                        WidgetType::RadioButton,
                        t,
                        ControlState { enabled: active, exposed: !modal },
                        Some(selected),
                    );
                    key(&p, r, selected, response.hovered() && active, !active, response.has_focus());
                    p.text(x + w / 2.0, 674.0, Align2::CENTER_CENTER, t, "cond", 17.0, KEYINK, 1.4);
                    if response.clicked() {
                        self.ctl.set_boot_source(*src);
                    }
                    x += w + 10.0;
                }
                match st.boot_source {
                    BootSource::Open => {
                        p.text(56.0, 722.0, Align2::LEFT_CENTER,
                            &format!("The bundled m-bootloader {} for the identified model.", st.open_version), "tech", 15.0, DIM, 0.3);
                        p.text(56.0, 746.0, Align2::LEFT_CENTER, "Writes the boot area only (16 KiB).", "tech", 15.0, DIM, 0.3);
                    }
                    src => {
                        let (lab, kind) = if src == BootSource::Stock { ("PACKAGE", FileKind::Stock) } else { ("BOOTLOADER", FileKind::BootFile) };
                        let v = st.file(kind);
                        p.text(56.0, 727.0, Align2::LEFT_CENTER, lab, "tech", 14.0, LAV, 1.5);
                        let field = board.r(200.0, 708.0, 514.0, 38.0);
                        p.rect(field, hex(0x1d1917));
                        p.frame(field, hex(0x5a5060), 1.0);
                        let (txt, col) = match v { Some(v) => (v, INK), None => ("no file chosen".into(), hex(0x5c534d)) };
                        p.text_fit(214.0, 727.0, &txt, "plex", 17.0, 490.0, col, 0.0);
                        let br = board.r(728.0, 708.0, 146.0, 38.0);
                        let (choose_label, value_label) = if picking {
                            ("Choosing file", if src == BootSource::Stock { "Firmware package" } else { "Bootloader file" })
                        } else if src == BootSource::Stock {
                            ("Choose firmware package", "Firmware package")
                        } else {
                            ("Choose bootloader file", "Bootloader file")
                        };
                        let accessible_label = format!("{choose_label}. {value_label}: {txt}");
                        let response = key_button("choosebootfile", &accessible_label, br, active);
                        key(&p, br, false, response.hovered() && active, !active, response.has_focus());
                        p.text(801.0, 727.0, Align2::CENTER_CENTER, if picking { "CHOOSING…" } else { "CHOOSE FILE" }, "cond", 18.0, KEYINK, 1.6);
                        if response.clicked() {
                            self.picker_opened(ui, response.id);
                            self.ctl.choose_file(kind, rfd::FileDialog::new().set_parent(frame));
                        }
                    }
                }
                p.text(56.0, 772.0, Align2::LEFT_CENTER, &auto_line, "tech", 13.5, LAV, 2.0);
            }
        }

        // ---- primary key ----
        let pr = board.r(38.0, 796.0, 853.0, 62.0);
        let ready = dev.is_some() && st.plan.as_ref().is_some_and(|p| p.ready) && st.phase != Phase::Done;
        let label = match (st.phase, st.mode) {
            (Phase::Connecting, _) => "READING…",
            (Phase::Working, Mode::Backup) => "SAVING…",
            (Phase::Working, _) => "WRITING…",
            (Phase::Done, _) => "DONE",
            (_, Mode::Backup) => "SAVE FULL BACKUP",
            (_, Mode::Restore) => "REVIEW & RESTORE",
            _ => "REVIEW & FLASH",
        };
        let primary = key_button("primary", label, pr, active && ready);
        key(&p, pr, false, primary.hovered() && active && ready, !(active && ready), primary.has_focus());
        let lw = p.measure(label, "cond", 32.0, 3.0);
        let lx = 38.0 + (853.0 - lw - 48.0) / 2.0;
        draw_icon(&p, Icon::Bolt, lx, 812.0, 30.0, MINT);
        p.text(lx + 48.0, 827.0, Align2::LEFT_CENTER, label, "cond", 32.0, KEYINK, 3.0);
        if primary.clicked() {
            if st.mode == Mode::Backup {
                self.ctl.save_backup();
            } else {
                self.dialog = Dialog::Review;
            }
        } else if primary.hovered() && !modal && ui.input(|i| i.pointer.primary_clicked()) {
            self.nudged = now;
        }

        // ---- transfer progress ----
        p.label(38.0, 884.0, "TRANSFER PROGRESS", Some(470.0));
        p.frame(board.r(38.0, 900.0, 432.0, 96.0), hex(0x50465a), 1.0);
        let sw = 408.0 / 4.0;
        for (i, name) in ["READ", "BACKUP", "WRITE", "VERIFY"].iter().enumerate() {
            let x = 50.0 + i as f32 * sw;
            let pts: Vec<Pos2> = [(0.0, 0.0), (sw - 12.0, 0.0), (sw, 16.0), (sw - 12.0, 32.0), (0.0, 32.0), (if i == 0 { 0.0 } else { 12.0 }, 16.0)]
                .iter().map(|(dx, dy)| board.p(x + dx, 912.0 + dy)).collect();
            let (fill, ink) = match st.stage[i] {
                Stage::Done => (hex(0x2b4d3f), MINT),
                Stage::Active => (MINT, hex(0x102a20)),
                Stage::Idle => (hex(0x2a2a28), hex(0xb7b0aa)),
            };
            painter.add(Shape::convex_polygon(pts, fill, Stroke::NONE));
            let tw = p.text(x + sw / 2.0 + 3.0, 928.0, Align2::CENTER_CENTER, name, "cond", 15.0, ink, 1.6);
            if st.stage[i] == Stage::Done {
                let cx = x + sw / 2.0 + 3.0 - tw / 2.0 - 15.0;
                painter.add(Shape::line(vec![board.p(cx, 928.0), board.p(cx + 4.0, 932.0), board.p(cx + 11.0, 923.0)], Stroke::new(2.0 * s, ink)));
            }
        }
        let bar = board.r(50.0, 958.0, 348.0, 20.0);
        p.frame(bar, hex(0x6c6464), 1.0);
        p.rect(board.r(52.0, 960.0, 344.0 * st.pct.clamp(0.0, 1.0), 16.0), MINT);
        p.text(458.0, 968.0, Align2::RIGHT_CENTER, &format!("{}%", (st.pct * 100.0) as u32), "tech", 19.0, MINT, 0.0);
        let progress_phase = st.stage.iter().zip(["Reading", "Saving backup", "Writing", "Verifying"]).rev()
            .find_map(|(stage, name)| (*stage == Stage::Active).then_some(name))
            .unwrap_or(if st.phase == Phase::Done { "Completed" } else { "Transfer" });
        if !modal {
            accessible_progress(ui, board.r(38.0, 900.0, 432.0, 96.0), st.pct, progress_phase);
        }

        // ---- log ----
        p.label(496.0, 884.0, "OPERATION LOG", Some(774.0));
        // the whole log to the clipboard, to paste into an issue (#79)
        let copied = now - self.log_copied < LOG_COPIED;
        let (copy_text, copy_label) = if copied { ("COPIED", "Operation log copied") } else { ("COPY", "Copy operation log") };
        let copy_ink = if copied { MINT } else if st.log.is_empty() { DIM } else { hex(0xa9d8e6) };
        p.text(836.0, 884.0, Align2::RIGHT_CENTER, copy_text, "tech", 12.0, copy_ink, 1.5);
        // nothing to copy after CLEAR: the clipboard is left alone
        if button("copylog", copy_label, board.r(784.0, 874.0, 56.0, 20.0), !modal && !st.log.is_empty()).clicked() {
            ctx.copy_text(st.log.join("\n"));
            self.log_copied = now;
        }
        if copied {
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(LOG_COPIED - (now - self.log_copied)));
        }
        p.text(891.0, 884.0, Align2::RIGHT_CENTER, "CLEAR", "tech", 12.0, hex(0xa9d8e6), 1.5);
        if button("clearlog", "Clear operation log", board.r(850.0, 874.0, 42.0, 20.0), !modal).clicked() {
            self.ctl.clear_log();
        }
        p.frame(board.r(496.0, 900.0, 395.0, 96.0), hex(0x50465a), 1.0);
        if self.log_lines != st.log {
            self.log_lines.clone_from(&st.log);
            self.log_text = self.log_lines.join("\n");
            p.note("plex", &self.log_text);
        }
        if modal {
            // Keep the original painted log visible below the dimmed overlay.
            // The editable accessibility control remains hidden with the rest of
            // the background while a modal is active.
            let clip = painter.with_clip_rect(board.r(506.0, 900.0, 378.0, 96.0));
            for (i, line) in st.log.iter().skip(st.log.len().saturating_sub(4)).enumerate() {
                let color = if line.contains("Refused") || line.contains("error") || line.contains("gone") {
                    WARN
                } else {
                    hex(0xcfeee2)
                };
                clip.text(
                    board.p(508.0, 920.0 + i as f32 * 19.0),
                    Align2::LEFT_CENTER,
                    line.as_str(),
                    board.f("plex", 13.0),
                    color,
                );
            }
        } else {
            accessible_readonly_text(
                ui,
                board.r(504.0, 908.0, 383.0, 86.0),
                "operation-log",
                "Operation log",
                &self.log_text,
                board.f("plex", 13.0),
            );
        }

        // ---- flash map ----
        self.flash_map(ui, &p, &st, !modal);

        // ---- dialogs ----
        self.dialogs(ui, &p, &st, &line);

        let mut fonts = fonts;
        let missing = missing.into_inner();
        if !missing.is_empty() && fonts.search(&missing) {
            fonts.install(&ctx);
            ctx.request_repaint();
        }
        self.fonts = fonts;
    }
}

impl App {
    /// A file dialog is opened from the key `id`: with the keyboard (or a screen
    /// reader's action), focus goes back to it when the dialog closes, as the key
    /// is disabled, and loses focus, while the dialog is open.
    fn picker_opened(&mut self, ui: &egui::Ui, id: egui::Id) {
        self.picker_return_focus = (!self.last_input_was_pointer).then_some(id);
        if !self.last_input_was_pointer {
            // (a screen reader's click can activate it while focus is elsewhere:
            // focus moves to it, as a key press there would have it)
            ui.memory_mut(|memory| memory.request_focus(id));
        }
        // (the dialog is open from this frame on: no return in this frame)
        self.was_picking = true;
    }

    fn flash_map(&mut self, ui: &egui::Ui, p: &Painter, st: &Shared, accessible: bool) {
        let (board, s, painter) = (p.b, p.b.s, p.p);
        let dev = st.device.as_ref();
        p.label(938.0, 148.0, "FLASH MAP", Some(1310.0));
        p.text(1500.0, 148.0, Align2::RIGHT_CENTER, "1 MiB = 256 × 4 KiB", "tech", 15.0, LAV, 1.0);
        let (gx, gy, gw, gh, pad, gap) = (972.0, 198.0, 528.0, 532.0, 4.0, 5.0);
        let cw = (gw - 2.0 * pad - 15.0 * gap) / 16.0;
        let ch = (gh - 2.0 * pad - 15.0 * gap) / 16.0;
        for c in 0..16 {
            p.text(gx + pad + c as f32 * (cw + gap) + cw / 2.0, 187.0, Align2::CENTER_CENTER, &format!("{c:X}"), "tech", 16.0, INK, 0.0);
        }
        let writing = st.phase == Phase::Working && st.mode != Mode::Backup;
        let dimmed = !st.marks.is_empty();
        let mut hovered = None;
        for i in 0..256 {
            let (row, col) = (i / 16, i % 16);
            if col == 0 {
                p.text(938.0, gy + pad + row as f32 * (ch + gap) + ch / 2.0, Align2::LEFT_CENTER, &format!("{:02X}", row * 16), "tech", 15.0, INK, 0.0);
            }
            let r = board.r(gx + pad + col as f32 * (cw + gap), gy + pad + row as f32 * (ch + gap), cw, ch);
            if ui.rect_contains_pointer(r) {
                hovered = Some(i);
            }
            let region = st.map[i];
            let mut mark = st.marks.get(&i).copied();
            let fade = if dev.is_none() { 0.38 } else if dimmed && mark.is_none() { 0.42 } else { 1.0 };
            let mut outline = None;
            let mut fill = region_color(region);
            let mut solid = region != Region::Free;
            if writing && mark == Some(Mark::Change) {
                mark = None;
                fill = hex(0x26302d);
                outline = Some(hex(0x4f6a62));
                solid = true;
            }
            match mark {
                Some(Mark::Change) => outline = Some(hex(0xf4efe4)),
                Some(Mark::Now) => {
                    fill = NOW;
                    solid = true;
                    painter.rect_filled(r.expand(4.0 * s), CornerRadius::same(3), NOW.gamma_multiply(0.25));
                }
                Some(Mark::Written) => {
                    fill = hex(0xb7fff0);
                    solid = true;
                }
                Some(Mark::Verified) => {
                    fill = hex(0x8ff5df);
                    outline = Some(hex(0x2c8f78));
                    solid = true;
                }
                None => {}
            }
            if solid {
                p.rect(r, fill.gamma_multiply(fade));
                painter.line_segment([r.left_top(), r.right_top()], Stroke::new(s, Color32::from_white_alpha((40.0 * fade) as u8)));
            } else {
                hatch(p, r, fade);
            }
            if region == Region::Calibration && mark.is_none() {
                lock(p, r);
            }
            if let Some(c) = outline {
                painter.rect_stroke(r.expand(1.5 * s), CornerRadius::ZERO, Stroke::new(2.0 * s, c), StrokeKind::Outside);
            }
            if hovered == Some(i) && dev.is_some() {
                painter.rect_stroke(r.expand(2.0 * s), CornerRadius::ZERO, Stroke::new(2.0 * s, LAV), StrokeKind::Outside);
            }
        }

        // legend: the regions this unit has, with their sectors
        let mut idx = 0;
        for reg in Region::LEGEND {
            let ranges = region_ranges(&st.map, reg);
            if dev.is_some() && ranges.is_empty() {
                continue;
            }
            let x = 938.0 + (idx % 3) as f32 * 190.0;
            let y = 762.0 + (idx / 3) as f32 * 24.0;
            idx += 1;
            let sq = board.r(x, y - 9.5, 19.0, 19.0);
            if reg == Region::Free { hatch(p, sq, 1.4) } else { p.rect(sq, region_color(reg)) }
            let w = p.text(x + 29.0, y, Align2::LEFT_CENTER, reg.name(), "tech", 15.0, INK, 1.2);
            if dev.is_some() {
                p.text_fit(x + 29.0 + w + 8.0, y, &ranges, "tech", 13.5, 150.0 - w, DIM, 0.0);
            }
        }
        p.hline(938.0, 1500.0, 848.0, LAVLINE);
        let n = st.marks.len();
        let marks: Vec<(Color32, Option<Color32>, String)> = if writing {
            vec![(hex(0xb7fff0), None, "WRITTEN".into()), (NOW, None, "NOW".into()),
                 (hex(0x26302d), Some(hex(0x4f6a62)), "PENDING".into()), (hex(0x8ff5df), Some(hex(0x2c8f78)), "VERIFIED".into())]
        } else if st.phase == Phase::Done && n > 0 {
            vec![(hex(0x8ff5df), Some(hex(0x2c8f78)), format!("WRITTEN AND VERIFIED · {n}"))]
        } else if n > 0 {
            vec![(Color32::TRANSPARENT, Some(hex(0xf4efe4)), format!("WILL CHANGE · {n}")), (hex(0x3b4a45), None, "UNTOUCHED".into())]
        } else {
            vec![]
        };
        let mut x = 938.0;
        for (fill, ol, t) in &marks {
            let sq = board.r(x, 862.0, 19.0, 19.0);
            p.rect(sq, *fill);
            if let Some(c) = ol { p.frame(sq, *c, 2.0) }
            let w = p.text(x + 29.0, 872.0, Align2::LEFT_CENTER, t, "tech", 15.0, INK, 1.5);
            x += 29.0 + w + 36.0;
        }
        if marks.is_empty() && dev.is_some() {
            let t = if st.mode == Mode::Backup { "A BACKUP READS ALL 256 SECTORS" } else { "NOTHING MARKED: CHOOSE A FILE TO SEE WHAT CHANGES" };
            p.text(938.0, 872.0, Align2::LEFT_CENTER, t, "tech", 14.0, DIM, 1.2);
        }
        if let (Some(i), Some(_)) = (hovered, dev) {
            let what = match st.marks.get(&i) {
                Some(Mark::Change) => " · will change",
                Some(Mark::Written) => " · written",
                Some(Mark::Verified) => " · written and verified",
                Some(Mark::Now) => " · writing now",
                None => "",
            };
            p.text(938.0, 906.0, Align2::LEFT_CENTER,
                &format!("SECTOR {:02X} · 0x{:05X}-0x{:05X} · {}{what}", i, i * 0x1000, i * 0x1000 + 0xFFF, st.map[i].name()),
                "plex", 14.0, DIM, 0.0);
        }

        if dev.is_some() && accessible {
            let regions = Region::LEGEND
                .iter()
                .filter_map(|&region| {
                    let ranges = region_ranges(&st.map, region);
                    (!ranges.is_empty()).then(|| format!("{} sectors {ranges}", region.name()))
                })
                .collect::<Vec<_>>()
                .join("; ");
            let change = match (st.phase, st.marks.len()) {
                (_, 0) if st.mode == Mode::Backup => "A backup reads all 256 sectors".to_string(),
                (_, 0) => "No sectors are marked to change".to_string(),
                (Phase::Done, count) => format!("{count} sectors were written and verified"),
                (Phase::Working, count) => format!("Writing or verifying {count} sectors"),
                (_, count) => format!("{count} sectors will change"),
            };
            accessible_text(
                ui,
                board.r(938.0, 158.0, 562.0, 748.0),
                "flash-map-summary",
                format!("Flash map, 256 sectors of 4 KiB. {regions}. {change}."),
            );
        }
    }

    fn dialogs(&mut self, ui: &mut egui::Ui, p: &Painter, st: &Shared, line: &str) {
        let (board, painter) = (p.b, p.p);
        self.dialog_open = false;
        let ctl = self.ctl.clone();
        // lines to choose one of, under the text (the Port dialog's ports)
        let mut choices: Vec<String> = vec![];
        // an alert from the controller wins over the user's dialogs
        let (title, body, keys): (&str, Vec<(String, Color32)>, Vec<(&str, u8)>) = if let Some((kind, text)) = &st.alert {
            let (t, c) = match kind {
                AlertKind::Done => ("DONE", MINT),
                AlertKind::Refused => ("REFUSED", BAD),
                AlertKind::Error => ("ERROR", BAD),
            };
            let mut t2 = text.clone();
            if let Some(f) = t2.get_mut(0..1) { f.make_ascii_uppercase(); }
            (t, t2.split('\n').map(|l| (l.to_string(), c)).collect(), vec![("OK", 1)])
        } else if let (Some(menu_key), Dialog::None) = (st.suggest_boot, &self.dialog) {
            ("INSTALL M-BOOTLOADER?", vec![
                ("This unit has M-VAVE's stock bootloader. We recommend installing m-bootloader: if a firmware ever \
                  fails to start, you can still reinstall one without buying extra hardware to force download mode.".into(), INK),
                (format!("For its recovery menu, hold {menu_key} while switching the unit on."), INK),
                ("Only the bootloader is replaced. You review the change before anything is written, and a full \
                  backup is saved first.".into(), DIM),
            ], vec![("NO", 6), ("YES", 5)])
        } else {
            match self.dialog {
                Dialog::None => {
                    self.focused_dialog = None;
                    // (checked here, after the controls are drawn: egui moves focus for Tab
                    // as it draws them)
                    let moved = self.restore_after_busy && ui.memory(|memory| memory.focused()).is_some();
                    if self.dialog_focus_prepared
                        && (self.dialog_input_was_pointer || self.last_input_was_pointer || moved)
                    {
                        // closed with the pointer (or clicked while waiting): no focus ring
                        // appears for a mouse user, as for a dialog opened with the pointer.
                        // Focus moved while the operation ran (nothing has focus while
                        // waiting: the dialog's key went with it): it stays where the user put it.
                        self.dialog_return_focus = None;
                        self.dialog_focus_prepared = false;
                        self.restore_after_busy = false;
                    }
                    if self.dialog_focus_prepared {
                        if st.busy || self.was_picking {
                            // (a write started from the review, planning after an alert, or
                            // a file dialog still open): the control that had focus is
                            // disabled until it ends, so focus goes back then rather than
                            // to another control
                            self.restore_after_busy = true;
                            return;
                        }
                        restore_focus_after_dialog(ui, &mut self.dialog_return_focus, self.selected_operation);
                        self.dialog_focus_prepared = false;
                        self.restore_after_busy = false;
                    }
                    if !self.was_picking && let Some(id) = self.picker_return_focus {
                        match ui.ctx().read_response(id) {
                            // the key is gone (the unit was unplugged, another operation
                            // chosen), or focus is somewhere already
                            None => self.picker_return_focus = None,
                            Some(_) if ui.memory(|memory| memory.focused()).is_some() => self.picker_return_focus = None,
                            Some(response) if response.enabled() && response.sense.is_focusable() => {
                                ui.memory_mut(|memory| memory.request_focus(id));
                                self.picker_return_focus = None;
                            }
                            // planning the chosen file: the key comes back after it
                            Some(_) => {}
                        }
                    }
                    return;
                }
                Dialog::Review => {
                    let Some(plan) = st.plan.as_ref().filter(|p| p.ready && st.phase == Phase::Ready) else {
                        self.dialog = Dialog::None;
                        return;
                    };
                    let mut b = vec![(format!("{}: writes {} sectors ({} KiB): {}", plan.title, plan.count, plan.count * 4, plan.ranges), INK)];
                    b.extend(plan.notes.iter().filter(|n| !n.starts_with("Installs ")).map(|n| (n.clone(), INK)));
                    b.extend(plan.warnings.iter().map(|w| (format!("⚠ {w}"), WARN)));
                    b.push((match &st.backup_saved {
                        Some(n) => format!("Backup of this session: {n}; everything written is read back and verified."),
                        None => "A full backup of the unit is saved first; everything written is read back and verified.".into(),
                    }, MINT));
                    b.push(("Do not unplug or switch off the unit while it writes.".into(), BAD));
                    ("REVIEW", b, vec![("CANCEL", 0), ("WRITE", 2)])
                }
                Dialog::About => ("ABOUT", vec![
                    (format!("M-Flasher {}: back up, restore and reinstall the firmware of the M-VAVE FM-1 and SMK-37 \
                              Pro / Elite through the chip's USB download mode, and install m-bootloader.",
                             env!("CARGO_PKG_VERSION")), INK),
                    (String::new(), INK),
                    ("Bootloader and flash loader: m-bootloader (MIT). Protocol after jl-uboot-tool by \
                      kagaimiq (MIT). Fonts: Saira, Barlow Condensed, Share Tech Mono, IBM Plex Mono, VT323 \
                      (OFL).".into(), DIM),
                    (String::new(), INK),
                    ("Unofficial: not affiliated with M-VAVE or JieLi.".into(), DIM),
                    (String::new(), INK),
                    ("M-Flasher is free. The macOS app is signed and notarized through Apple's developer program, \
                      which costs money every year: donations pay for it first. The Windows app isn't signed yet, \
                      which is why Windows asks before it first starts.".into(), INK),
                ], vec![("GITHUB SPONSORS", 7), ("KO-FI", 8), ("CLOSE", 0)]),
                Dialog::Model => {
                    let mut b = vec![
                        ("The model could not be identified for certain. Writing the wrong model's firmware or".to_string(), INK),
                        ("bootloader can make the unit unusable: choose only if you are sure. Found:".into(), WARN),
                    ];
                    let ev = st.device.as_ref().map(|d| d.evidence.clone()).unwrap_or_default();
                    b.extend(ev.into_iter().map(|e| (format!("· {e}"), DIM)));
                    ("WHICH MODEL IS THIS?", b, vec![("CANCEL", 0), ("FM-1", 3), ("SMK-37", 4)])
                }
                Dialog::Port => {
                    if st.other_midi.is_empty() || st.device.is_some() || st.midi.is_some() {
                        self.dialog = Dialog::None;
                        return;
                    }
                    // (the choice is never moved to another port: one unplugged stays chosen, and is refused)
                    choices = st.other_midi.iter().take(8).cloned().collect();
                    let more = st.other_midi.len() - choices.len();
                    let mut b = vec![
                        ("M-Flasher doesn't recognise a unit by these names. Choose the unit's port and M-Flasher sends it \
                          the download-mode message, as DOWNLOAD MODE does: a firmware that knows it restarts into \
                          download mode. Other devices are expected to ignore it.".into(), INK),
                        ("Nothing is written. If no unit shows up in download mode within 20 s, use its keys instead.".into(), DIM),
                    ];
                    if more > 0 {
                        b.push((format!("{more} more ports: `m-flasher find` lists them all."), DIM));
                    }
                    ("WHICH MIDI PORT IS THE UNIT?", b, vec![("CANCEL", 0), ("SEND MESSAGE", 9)])
                }
            }
        };
        self.dialog_open = true;
        self.dialog_input_was_pointer = self.last_input_was_pointer;
        hold_arrow_focus(ui);
        let screen = painter.clip_rect();
        painter.rect_filled(screen, CornerRadius::ZERO, Color32::from_black_alpha(160));
        let accessible_body = body.iter().map(|(text, _)| text.as_str()).filter(|text| !text.is_empty()).collect::<Vec<_>>().join(" ");
        // wrapped to the dialog's text width, measured in the font itself
        let fits = |l: &str| p.measure(l, "tech", 16.5, 0.2) <= 690.0;
        let wrapped: Vec<(String, Color32)> = body.into_iter().flat_map(|(t, c)| wrap(&t, &fits).into_iter().map(move |l| (l, c))).collect();
        let review = self.dialog == Dialog::Review && st.alert.is_none();
        let h = 150.0 + wrapped.len() as f32 * 27.0 + if review { 66.0 } else { 0.0 }
            + if choices.is_empty() { 0.0 } else { 12.0 + choices.len() as f32 * 30.0 };
        let top = (H - h) / 2.0;
        let d = board.r(388.0, top, 760.0, h);
        p.vgrad(d, hex(0x302925), hex(0x241f1c));
        p.frame(d, hex(0x6d5f85), 1.0);
        p.label(420.0, top + 32.0, title, Some(1116.0));
        let mut y = top + 64.0;
        if review {
            let lcd = board.r(420.0, y, 696.0, 52.0);
            p.vgrad(lcd, LCD1, LCD2);
            p.text_fit(436.0, y + 26.0, line, "lcd", 28.0, 664.0, LCDINK, 1.0);
            y += 66.0;
        }
        for (l, c) in &wrapped {
            p.text(420.0, y + 12.0, Align2::LEFT_CENTER, l, "tech", 16.5, *c, 0.2);
            y += 27.0;
        }
        let dialog_accessible = dialog_accessible_text(title, &accessible_body, review.then_some(line));
        let dialog_text = accessible_text(
            ui,
            board.r(420.0, top + 24.0, 696.0, h - 112.0),
            ("dialog-text", title),
            &dialog_accessible,
        );
        // A dialog opened after pointer input isn't focused (no focus ring for
        // mouse users), so an alert the program raises then would go unheard:
        // it is announced instead. With the keyboard, focusing it announces it.
        let announce = st.alert.is_some() && self.last_input_was_pointer;
        ui.ctx().accesskit_node_builder(dialog_text.id, |node| {
            node.set_role(egui::accesskit::Role::Dialog);
            node.clear_value();
            node.set_label(dialog_accessible.clone());
            node.set_modal();
            if announce {
                node.set_live(egui::accesskit::Live::Assertive);
                // (macOS announces a live region's value)
                node.set_value(dialog_accessible.clone());
            }
        });
        remember_dialog_focus(
            ui,
            &mut self.dialog_focus_prepared,
            &mut self.dialog_return_focus,
            self.last_input_was_pointer,
        );
        if should_focus_dialog(
            self.last_input_was_pointer,
            self.focused_dialog.as_deref(),
            &dialog_accessible,
        ) {
            dialog_text.request_focus();
            self.focused_dialog = Some(dialog_accessible.clone());
        }
        let mut dialog_ui = ui.new_child(
            egui::UiBuilder::new()
                .id_salt(("dialog-controls", title))
                .max_rect(d)
                .accessibility_parent(dialog_text.id),
        );
        if !choices.is_empty() {
            y += 12.0;
            let group_rect = board.r(420.0, y, 696.0, choices.len() as f32 * 30.0);
            let group = accessible_radio_group(&dialog_ui, group_rect, "midi-port-group", "MIDI ports");
            let choice_ui = dialog_ui.new_child(
                egui::UiBuilder::new()
                    .id_salt("midi-port-choices")
                    .max_rect(group_rect)
                    .accessibility_parent(group.id),
            );
            for name in &choices {
                let r = board.r(420.0, y, 696.0, 28.0);
                let sel = *name == self.port_pick;
                let resp = accessible_control(
                    &choice_ui,
                    r,
                    ("choice", name.as_str()),
                    WidgetType::RadioButton,
                    format!("MIDI port {name}"),
                    ControlState { enabled: true, exposed: true },
                    Some(sel),
                );
                if resp.hovered() {
                    p.rect(r, hex(0x312a26));
                }
                if sel || resp.hovered() {
                    p.rect(board.r(420.0, y, 2.0, 28.0), MINT);
                }
                p.text_fit(432.0, y + 14.0, name, "plex", 16.0, 670.0, if sel { MINT } else { INK }, 0.0);
                if resp.clicked() {
                    self.port_pick = name.clone();
                }
                y += 30.0;
            }
        }
        // Compute right-aligned positions separately, then create the controls
        // in visual left-to-right order so Tab reaches the safe action first.
        let widths = keys
            .iter()
            .map(|(label, code)| {
                if matches!(code, 2 | 5 | 9) {
                    254.0
                } else {
                    (p.measure(label, "cond", 22.0, 1.6) + 48.0).max(150.0)
                }
            })
            .collect::<Vec<_>>();
        let button_layout = right_aligned_button_layout(&widths, 1116.0, 16.0);
        for ((label, code), (x, w)) in keys.iter().zip(button_layout) {
            // the key we recommend: lit
            let primary = matches!(code, 2 | 5 | 9);
            let r = board.r(x, top + h - 78.0, w, 52.0);
            let typ = if matches!(code, 7 | 8) { WidgetType::Link } else { WidgetType::Button };
            let spoken = if *code == 2 { format!("Write {} sectors", st.plan.as_ref().map(|p| p.count).unwrap_or(0)) } else { label.to_string() };
            let resp = accessible_key(
                &dialog_ui,
                r,
                ("dlg", *label),
                typ,
                spoken,
                ControlState { enabled: true, exposed: true },
                None,
            );
            if announce {
                // the keys would inherit the dialog's live region and be announced too
                ui.ctx().accesskit_node_builder(resp.id, |node| node.set_live(egui::accesskit::Live::Off));
            }
            key(p, r, primary, resp.hovered(), false, resp.has_focus());
            let t = if *code == 2 { format!("WRITE {} SECTORS", st.plan.as_ref().map(|p| p.count).unwrap_or(0)) } else { label.to_string() };
            p.text(x + w / 2.0, top + h - 52.0, Align2::CENTER_CENTER, &t, "cond", 22.0, KEYINK, 1.6);
            if resp.clicked() {
                if st.alert.is_some() {
                    ctl.dismiss();
                } else if matches!(code, 7 | 8) {
                    // a link: the dialog stays
                    ctl.open_link(if *code == 7 { SPONSORS } else { KO_FI });
                } else {
                    match code {
                        2 => ctl.confirm(),
                        3 => ctl.set_model("fm1"),
                        4 => ctl.set_model("smk37"),
                        5 => self.review_when_planned = ctl.answer_boot_suggestion(true),
                        6 => {
                            ctl.answer_boot_suggestion(false);
                        }
                        9 => ctl.enter_download_mode_by(self.port_pick.clone()),
                        _ => {}
                    }
                    self.dialog = Dialog::None;
                }
            }
        }
        if dialog_ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            if st.alert.is_some() {
                ctl.dismiss();
            } else {
                if self.dialog == Dialog::None && st.suggest_boot.is_some() {
                    ctl.answer_boot_suggestion(false);
                }
                self.dialog = Dialog::None;
            }
        }
    }
}

/// Lines of text, broken at spaces so that each one fits; an empty text is one
/// empty line.
fn wrap(text: &str, fits: &dyn Fn(&str) -> bool) -> Vec<String> {
    if text.is_empty() {
        return vec![String::new()];
    }
    let mut out = vec![];
    let mut line = String::new();
    for word in text.split(' ') {
        if !line.is_empty() && !fits(&format!("{line} {word}")) {
            out.push(std::mem::take(&mut line));
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
    }
    if !line.is_empty() {
        out.push(line);
    }
    out
}

/// The window's icon: macOS's with the margin its icons have, the others' without.
const ICON: &[u8] = if cfg!(target_os = "macos") {
    include_bytes!("../assets/icon-256.png")
} else {
    include_bytes!("../linux/m-flasher.png")
};

/// Why the window could not open.
pub struct WindowError {
    pub error: eframe::Error,
    /// Windows: the graphics driver's Direct3D 12 error, when WARP was tried after it.
    pub driver: Option<String>,
    /// Windows: whether WARP was used, after the driver's failed or chosen.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub software: bool,
}

impl std::fmt::Display for WindowError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.driver {
            Some(driver) => write!(f, "{driver}; with Windows' software Direct3D 12 (WARP): {}", self.error),
            None => write!(f, "{}", self.error),
        }
    }
}

/// Opens the window and runs until it is closed. Windows: when the graphics
/// driver's Direct3D 12 fails to open it (#71: "Parent device is lost"), it is
/// opened again with WARP, Windows' own software Direct3D 12. eframe keeps the
/// event loop, so this works within the process; the app isn't created before
/// the device is, so nothing of the first attempt is left running.
pub fn run() -> Result<(), WindowError> {
    #[cfg(windows)]
    {
        let chosen = software_drawing_chosen();
        match run_with(chosen) {
            Err(driver @ eframe::Error::Wgpu(_)) if !chosen => {
                eprintln!("the graphics driver's Direct3D 12 failed ({driver}): drawing with WARP");
                run_with(true).map_err(|error| WindowError { error, driver: Some(driver.to_string()), software: true })
            }
            r => r.map_err(|error| WindowError { error, driver: None, software: chosen }),
        }
    }
    #[cfg(not(windows))]
    run_with(false).map_err(|error| WindowError { error, driver: None, software: false })
}

#[cfg_attr(not(windows), allow(unused_variables))]
fn run_with(software: bool) -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("M-Flasher")
            // Linux: matches the installed launcher, for the dock's icon
            .with_app_id("io.github.jvitkauskas.m-flasher")
            .with_inner_size(vec2(1280.0, 853.0))
            .with_min_inner_size(vec2(900.0, 600.0))
            // ours (macos/icon.svg), not egui's: the Dock and taskbars show it
            .with_icon(eframe::icon_data::from_png_bytes(ICON).unwrap_or_default()),
        #[cfg(windows)]
        wgpu_options: wgpu_options(software),
        ..Default::default()
    };
    eframe::run_native("M-Flasher", options, Box::new(|cc| Ok(Box::new(App::new(cc)))))
}

/// Set to 1: the window is drawn with WARP, Windows' own software Direct3D 12,
/// from the start, not with the graphics driver's (unset, or 0: only after the
/// driver's fails).
#[cfg(windows)]
const SOFTWARE_DRAWING: &str = "MFLASHER_SOFTWARE_DRAWING";

#[cfg(windows)]
fn software_drawing_chosen() -> bool {
    std::env::var(SOFTWARE_DRAWING).is_ok_and(|v| !v.is_empty() && v != "0")
}

/// Windows: Direct3D 12 (the only backend built in); on a laptop with two
/// GPUs, the integrated one, which drives the display (a panel needs no more),
/// or WARP (`software`); and Windows' own shader compiler, so that no
/// dxcompiler.dll is looked for. The WGPU_* environment variables still override
/// each.
#[cfg(windows)]
fn wgpu_options(software: bool) -> eframe::egui_wgpu::WgpuConfiguration {
    use eframe::egui_wgpu::{WgpuConfiguration, WgpuSetup, WgpuSetupCreateNew};
    use eframe::wgpu;
    let mut setup = WgpuSetupCreateNew::without_display_handle();
    setup.instance_descriptor.backends = wgpu::Backends::from_env().unwrap_or(wgpu::Backends::DX12);
    setup.instance_descriptor.backend_options.dx12.shader_compiler =
        wgpu::Dx12Compiler::from_env().unwrap_or(wgpu::Dx12Compiler::Fxc);
    setup.power_preference = wgpu::PowerPreference::from_env().unwrap_or(wgpu::PowerPreference::LowPower);
    if software {
        // Windows 10 (1709 or newer) and 11 have it, listed as a CPU adapter
        setup.native_adapter_selector = Some(std::sync::Arc::new(|adapters: &[wgpu::Adapter], _: Option<&wgpu::Surface<'_>>| {
            adapters.iter().find(|a| a.get_info().device_type == wgpu::DeviceType::Cpu).cloned()
                .ok_or_else(|| "Windows' software Direct3D 12 (WARP) was not found".to_string())
        }));
    }
    WgpuConfiguration { wgpu_setup: WgpuSetup::CreateNew(setup), ..Default::default() }
}

// ---- drawing helpers (board coordinates, text, keys, icons) ----

/// Board coordinates -> screen.
struct Board {
    s: f32,
    o: Pos2,
}

impl Board {
    fn p(&self, x: f32, y: f32) -> Pos2 {
        pos2(self.o.x + x * self.s, self.o.y + y * self.s)
    }
    fn r(&self, x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect::from_min_size(self.p(x, y), vec2(w * self.s, h * self.s))
    }
    fn f(&self, family: &str, size: f32) -> FontId {
        FontId::new(size * self.s, FontFamily::Name(family.into()))
    }
}

struct Painter<'a> {
    p: &'a egui::Painter,
    b: &'a Board,
    fonts: &'a crate::fonts::Fonts,
    missing: &'a RefCell<Vec<char>>,
}

impl Painter<'_> {
    /// Notes the letters of a text that the fonts lack.
    fn note(&self, family: &str, s: &str) {
        self.fonts.missing(family, s, &mut self.missing.borrow_mut());
    }
    fn rect(&self, r: Rect, fill: Color32) {
        self.p.rect_filled(r, CornerRadius::ZERO, fill);
    }
    fn frame(&self, r: Rect, color: Color32, width: f32) {
        self.p.rect_stroke(r, CornerRadius::ZERO, Stroke::new(width * self.b.s, color), StrokeKind::Inside);
    }
    fn vgrad(&self, r: Rect, top: Color32, bottom: Color32) {
        let mut m = Mesh::default();
        let i = m.vertices.len() as u32;
        m.colored_vertex(r.left_top(), top);
        m.colored_vertex(r.right_top(), top);
        m.colored_vertex(r.right_bottom(), bottom);
        m.colored_vertex(r.left_bottom(), bottom);
        m.add_triangle(i, i + 1, i + 2);
        m.add_triangle(i, i + 2, i + 3);
        self.p.add(Shape::mesh(m));
    }
    fn hline(&self, x0: f32, x1: f32, y: f32, color: Color32) {
        let b = self.b;
        self.p.line_segment([b.p(x0, y), b.p(x1, y)], Stroke::new(b.s.max(1.0), color));
    }
    fn vline(&self, x: f32, y0: f32, y1: f32, color: Color32) {
        let b = self.b;
        self.p.line_segment([b.p(x, y0), b.p(x, y1)], Stroke::new(b.s.max(1.0), color));
    }
    /// Text at board (x, y) with letter spacing; returns its width in board units.
    #[allow(clippy::too_many_arguments)]
    fn text(&self, x: f32, y: f32, anchor: Align2, s: &str, family: &str, size: f32, color: Color32, spacing: f32) -> f32 {
        let b = self.b;
        self.note(family, s);
        let mut job = egui::text::LayoutJob::default();
        job.append(
            s,
            0.0,
            egui::TextFormat { font_id: b.f(family, size), color, extra_letter_spacing: spacing * b.s, ..Default::default() },
        );
        let galley = self.p.layout_job(job);
        let size = galley.size();
        let rect = anchor.anchor_size(b.p(x, y), size);
        self.p.galley(rect.min, galley, color);
        size.x / b.s
    }
    /// Width of a text in board units.
    fn measure(&self, s: &str, family: &str, size: f32, spacing: f32) -> f32 {
        let b = self.b;
        let mut job = egui::text::LayoutJob::default();
        job.append(s, 0.0, egui::TextFormat { font_id: b.f(family, size), extra_letter_spacing: spacing * b.s, ..Default::default() });
        self.p.layout_job(job).size().x / b.s
    }
    /// Text left-aligned at (x, y), its size reduced (to 60% at most) to fit max_w.
    #[allow(clippy::too_many_arguments)]
    fn text_fit(&self, x: f32, y: f32, s: &str, family: &str, size: f32, max_w: f32, color: Color32, spacing: f32) -> f32 {
        let mut z = size;
        while z > size * 0.6 && self.measure(s, family, z, spacing) > max_w {
            z -= 1.0;
        }
        self.text(x, y, Align2::LEFT_CENTER, s, family, z, color, spacing)
    }
    /// A section label in lavender, optionally with a rule to `rule_to`.
    fn label(&self, x: f32, y: f32, s: &str, rule_to: Option<f32>) {
        let w = self.text(x, y, Align2::LEFT_CENTER, s, "tech", 16.0, LAV, 2.6);
        if let Some(x1) = rule_to {
            self.hline(x + w + 14.0, x1, y, LAVLINE);
        }
    }
}


fn key(p: &Painter, r: Rect, on: bool, hover: bool, disabled: bool, focused: bool) {
    let s = p.b.s;
    p.rect(Rect::from_min_max(r.left_bottom() - vec2(0.0, 1.0), r.right_bottom() + vec2(0.0, 3.0 * s)), hex(0x0d2a2b));
    let (mut top, mut bot) = (KEY_TOP, KEY_BOT);
    if hover {
        top = top.lerp_to_gamma(Color32::WHITE, 0.08);
        bot = bot.lerp_to_gamma(Color32::WHITE, 0.08);
    }
    if disabled {
        top = top.lerp_to_gamma(BG, 0.55);
        bot = bot.lerp_to_gamma(BG, 0.55);
    }
    p.vgrad(r, top, bot);
    if on {
        p.p.rect_stroke(r.expand(3.0 * s), CornerRadius::same(3), Stroke::new(3.0 * s, MINT.gamma_multiply(0.18)), StrokeKind::Outside);
        p.p.rect_stroke(r, CornerRadius::same(2), Stroke::new(2.0 * s, hex(0x8ff0c8)), StrokeKind::Inside);
    } else {
        p.p.rect_stroke(r, CornerRadius::same(2), Stroke::new(2.0 * s, KEYLINE), StrokeKind::Inside);
    }
    p.p.line_segment([r.left_top() + vec2(2.0 * s, 2.0 * s), r.right_top() + vec2(-2.0 * s, 2.0 * s)], Stroke::new(s, Color32::from_white_alpha(30)));
    if focused {
        p.p.rect_stroke(
            r.expand(3.0 * s),
            CornerRadius::same(3),
            Stroke::new(2.0 * s, INK),
            StrokeKind::Outside,
        );
    }
}

fn led(p: &Painter, c: Pos2, on: bool) {
    let s = p.b.s;
    if on {
        p.p.circle_filled(c, 10.0 * s, hex(0x6fe46f).gamma_multiply(0.18));
        p.p.circle_filled(c, 6.5 * s, hex(0x2e8e33));
        p.p.circle_filled(c, 5.0 * s, hex(0x6fe46f));
        p.p.circle_filled(c - vec2(1.5 * s, 1.5 * s), 2.0 * s, hex(0xe8ffe9));
    } else {
        p.p.circle_filled(c, 6.5 * s, hex(0x0b1515));
        p.p.circle_filled(c, 5.5 * s, hex(0x1e2422));
    }
}

fn checkbox(ui: &egui::Ui, p: &Painter, x: f32, y: f32, text: &str, on: bool, state: ControlState) -> bool {
    let b = p.b;
    let box_r = b.r(x, y - 10.0, 20.0, 20.0);
    p.frame(box_r, hex(0xcfc7bf), 2.0);
    if on {
        let pts = [b.p(x + 4.0, y), b.p(x + 8.5, y + 5.0), b.p(x + 16.0, y - 6.0)];
        p.p.line(pts.to_vec(), Stroke::new(3.0 * b.s, MINT));
    }
    let w = p.text(x + 34.0, y, Align2::LEFT_CENTER, text, "tech", 16.0, INK, 0.4);
    let resp = accessible_control(
        ui,
        b.r(x, y - 12.0, 34.0 + w, 24.0),
        text,
        WidgetType::Checkbox,
        text,
        state,
        Some(on),
    );
    resp.clicked()
}

fn hatch(p: &Painter, r: Rect, strength: f32) {
    p.rect(r, hex(0x2b2725));
    let clip = p.p.with_clip_rect(r);
    let step = 6.0 * p.b.s;
    let mut x = r.left() - r.height();
    while x < r.right() {
        clip.line_segment([pos2(x, r.bottom()), pos2(x + r.height(), r.top())], Stroke::new(2.0 * p.b.s, hex(0x3d3835).gamma_multiply(strength.min(1.0))));
        x += step;
    }
    p.p.rect_stroke(r, CornerRadius::ZERO, Stroke::new(p.b.s, hex(0x4d4643)), StrokeKind::Inside);
}

fn lock(p: &Painter, r: Rect) {
    let c = r.center();
    let u = r.width() / 16.0;
    let body = Rect::from_center_size(c + vec2(0.0, 2.5 * u), vec2(8.0 * u, 6.0 * u));
    p.p.rect_filled(body, CornerRadius::ZERO, hex(0x1d1917));
    p.p.circle_stroke(c + vec2(0.0, -1.0 * u), 2.6 * u, Stroke::new(1.6 * u, hex(0x1d1917)));
}

fn lcd_icon(p: &Painter, x: f32, y: f32, synth: bool) {
    // a dot-matrix keyboard (or an empty frame), 32 x 12 "pixels" of 7.4 board units
    let px = 7.4;
    let dot = |cx: usize, cy: usize| p.rect(p.b.r(x + cx as f32 * px, y + cy as f32 * px, px * 0.8, px * 0.8), LCDINK);
    for cx in 0..32 { dot(cx, 0); dot(cx, 11); }
    for cy in 0..12 { dot(0, cy); dot(31, cy); }
    if !synth {
        for cx in (3..29).step_by(2) { dot(cx, 6); }
        return;
    }
    for cx in (3..12).step_by(2) { dot(cx, 3); }
    for cx in (18..29).step_by(3) { dot(cx, 2); dot(cx, 3); }
    for cx in (2..30).step_by(2) { for cy in 6..10 { dot(cx, cy); } }
}

#[derive(Clone, Copy)]
enum Icon { Backup, Restore, Chip, Boot, Bolt }

fn draw_icon(p: &Painter, icon: Icon, x: f32, y: f32, size: f32, color: Color32) {
    let b = p.b;
    let u = size / 32.0;
    let pt = |a: f32, c: f32| b.p(x + a * u, y + c * u);
    let st = Stroke::new(2.0 * u * b.s, color);
    let line = |pts: &[(f32, f32)]| p.p.add(Shape::line(pts.iter().map(|&(a, c)| pt(a, c)).collect(), st));
    match icon {
        Icon::Backup => {
            line(&[(9.0, 3.0), (19.0, 3.0), (25.0, 9.0), (25.0, 29.0), (9.0, 29.0), (9.0, 3.0)]);
            line(&[(19.0, 3.0), (19.0, 9.0), (25.0, 9.0)]);
            line(&[(3.0, 18.0), (15.0, 18.0)]);
            line(&[(11.0, 14.0), (15.0, 18.0), (11.0, 22.0)]);
        }
        Icon::Restore => {
            line(&[(13.0, 3.0), (23.0, 3.0), (29.0, 9.0), (29.0, 29.0), (13.0, 29.0), (13.0, 3.0)]);
            line(&[(23.0, 3.0), (23.0, 9.0), (29.0, 9.0)]);
            line(&[(19.0, 18.0), (5.0, 18.0)]);
            line(&[(9.0, 14.0), (5.0, 18.0), (9.0, 22.0)]);
        }
        Icon::Chip | Icon::Boot => {
            line(&[(8.0, 8.0), (24.0, 8.0), (24.0, 24.0), (8.0, 24.0), (8.0, 8.0)]);
            for k in [12.0, 16.0, 20.0] {
                line(&[(k, 4.0), (k, 8.0)]);
                line(&[(k, 24.0), (k, 28.0)]);
                line(&[(4.0, k), (8.0, k)]);
                line(&[(24.0, k), (28.0, k)]);
            }
            if let Icon::Boot = icon {
                p.p.circle_filled(pt(23.0, 23.0), 6.0 * u * b.s, KEY_BOT);
                p.p.circle_stroke(pt(23.0, 23.0), 3.2 * u * b.s, st);
            }
        }
        Icon::Bolt => {
            let pts = [(18.0, 2.0), (7.0, 18.0), (15.0, 18.0), (13.0, 30.0), (25.0, 13.0), (17.0, 13.0)];
            p.p.add(Shape::convex_polygon(vec![pt(18.0, 2.0), pt(7.0, 18.0), pt(15.0, 18.0)], color, Stroke::NONE));
            p.p.add(Shape::convex_polygon(vec![pt(15.0, 18.0), pt(13.0, 30.0), pt(25.0, 13.0), pt(17.0, 13.0)], color, Stroke::NONE));
            p.p.add(Shape::convex_polygon(vec![pt(18.0, 2.0), pt(15.0, 18.0), pt(17.0, 13.0)], color, Stroke::NONE));
            let _ = pts;
        }
    }
}

/// A tileable grain texture for the panel.
fn noise_texture(ctx: &egui::Context) -> TextureHandle {
    let n = 160;
    let mut seed: u32 = 0x9E3779B9;
    let pixels: Vec<Color32> = (0..n * n)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            Color32::from_white_alpha((seed % 14) as u8)
        })
        .collect();
    let image = egui::ColorImage::new([n, n], pixels);
    let opts = TextureOptions { wrap_mode: TextureWrapMode::Repeat, ..TextureOptions::NEAREST };
    ctx.load_texture("noise", image, opts)
}

#[cfg(test)]
mod accessibility_tests {
    use super::*;
    use egui::accesskit::{Action, Role, Toggled};

    fn node<'a>(nodes: &'a [(egui::accesskit::NodeId, egui::accesskit::Node)], label: &str) -> &'a egui::accesskit::Node {
        nodes
            .iter()
            .find_map(|(_, node)| (node.label() == Some(label) || node.value() == Some(label)).then_some(node))
            .unwrap()
    }

    fn node_id(nodes: &[(egui::accesskit::NodeId, egui::accesskit::Node)], label: &str) -> egui::accesskit::NodeId {
        nodes
            .iter()
            .find_map(|(id, node)| (node.label() == Some(label) || node.value() == Some(label)).then_some(*id))
            .unwrap()
    }

    fn is_descendant(
        nodes: &[(egui::accesskit::NodeId, egui::accesskit::Node)],
        parent: egui::accesskit::NodeId,
        target: egui::accesskit::NodeId,
    ) -> bool {
        nodes.iter().find(|(id, _)| *id == parent).is_some_and(|(_, node)| {
            node.children().iter().any(|child| *child == target || is_descendant(nodes, *child, target))
        })
    }

    #[test]
    fn custom_painted_widgets_export_accesskit_semantics() {
        let context = egui::Context::default();
        context.enable_accesskit();
        let mut output = context.run_ui(Default::default(), |ui| {
                accessible_control(
                    ui,
                    Rect::from_min_size(pos2(10.0, 10.0), vec2(120.0, 30.0)),
                    "test-button",
                    WidgetType::Button,
                    "Save full backup",
                    ControlState { enabled: true, exposed: true },
                    None,
                );
                accessible_control(
                    ui,
                    Rect::from_min_size(pos2(10.0, 50.0), vec2(180.0, 30.0)),
                    "test-checkbox",
                    WidgetType::Checkbox,
                    "Keep this unit's bootloader",
                    ControlState { enabled: true, exposed: true },
                    Some(true),
                );
                let radio_group = accessible_radio_group(
                    ui,
                    Rect::from_min_size(pos2(10.0, 85.0), vec2(190.0, 40.0)),
                    "test-radio-group",
                    "MIDI ports",
                );
                let radio_ui = ui.new_child(
                    egui::UiBuilder::new()
                        .id_salt("test-radio-choices")
                        .max_rect(Rect::from_min_size(pos2(10.0, 85.0), vec2(190.0, 40.0)))
                        .accessibility_parent(radio_group.id),
                );
                accessible_control(
                    &radio_ui,
                    Rect::from_min_size(pos2(10.0, 90.0), vec2(180.0, 30.0)),
                    "test-radio",
                    WidgetType::RadioButton,
                    "MIDI port FM-1",
                    ControlState { enabled: true, exposed: true },
                    Some(true),
                );
                accessible_progress(
                    ui,
                    Rect::from_min_size(pos2(10.0, 130.0), vec2(200.0, 30.0)),
                    0.42,
                    "Writing",
                );
                accessible_text(
                    ui,
                    Rect::from_min_size(pos2(10.0, 170.0), vec2(200.0, 30.0)),
                    "test-status",
                    "Backup saved",
                );
                accessible_readonly_text(
                    ui,
                    Rect::from_min_size(pos2(10.0, 210.0), vec2(300.0, 80.0)),
                    "test-log",
                    "Operation log",
                    "[10:00:00] First line\n[10:00:01] Second line",
                    FontId::monospace(13.0),
                );
                let dialog = accessible_text(
                    ui,
                    Rect::from_min_size(pos2(10.0, 300.0), vec2(300.0, 100.0)),
                    "test-dialog",
                    "Test dialog",
                );
                ui.ctx().accesskit_node_builder(dialog.id, |node| node.set_role(Role::Dialog));
                let dialog_ui = ui.new_child(
                    egui::UiBuilder::new()
                        .id_salt("test-dialog-controls")
                        .max_rect(Rect::from_min_size(pos2(10.0, 300.0), vec2(300.0, 100.0)))
                        .accessibility_parent(dialog.id),
                );
                accessible_control(
                    &dialog_ui,
                    Rect::from_min_size(pos2(20.0, 350.0), vec2(120.0, 30.0)),
                    "test-dialog-action",
                    WidgetType::Button,
                    "Dialog action",
                    ControlState { enabled: true, exposed: true },
                    None,
                );
                accessible_control(
                    ui,
                    Rect::from_min_size(pos2(10.0, 410.0), vec2(180.0, 30.0)),
                    "test-hidden-background",
                    WidgetType::Button,
                    "Hidden background action",
                    ControlState { enabled: false, exposed: false },
                    None,
                );
        });
        let update = output.platform_output.accesskit_update.take().unwrap();
        output.textures_delta.clear();

        let button = node(&update.nodes, "Save full backup");
        assert_eq!(button.role(), Role::Button);
        assert!(button.supports_action(Action::Focus));
        assert!(button.supports_action(Action::Click));

        let checkbox = node(&update.nodes, "Keep this unit's bootloader");
        assert_eq!(checkbox.role(), Role::CheckBox);
        assert_eq!(checkbox.toggled(), Some(Toggled::True));

        let radio = node(&update.nodes, "MIDI port FM-1");
        assert_eq!(radio.role(), Role::RadioButton);
        assert_eq!(radio.toggled(), Some(Toggled::True));
        let radio_group = node_id(&update.nodes, "MIDI ports");
        let radio = node_id(&update.nodes, "MIDI port FM-1");
        assert_eq!(node(&update.nodes, "MIDI ports").role(), Role::RadioGroup);
        assert!(is_descendant(&update.nodes, radio_group, radio));

        let progress = node(&update.nodes, "Writing");
        assert_eq!(progress.role(), Role::ProgressIndicator);
        assert_eq!(progress.numeric_value(), Some(42.0));
        assert_eq!(progress.min_numeric_value(), Some(0.0));
        assert_eq!(progress.max_numeric_value(), Some(100.0));

        let status = node(&update.nodes, "Backup saved");
        assert_eq!(status.role(), Role::Label);
        assert_eq!(status.live(), None);

        let log = node(&update.nodes, "Operation log");
        assert_eq!(log.role(), Role::MultilineTextInput);
        assert!(log.is_read_only());
        assert!(log.supports_action(Action::Focus));

        let dialog = node_id(&update.nodes, "Test dialog");
        let dialog_action = node_id(&update.nodes, "Dialog action");
        assert!(is_descendant(&update.nodes, dialog, dialog_action));

        let hidden = node(&update.nodes, "Hidden background action");
        assert!(hidden.is_hidden());
    }

    #[test]
    fn dialog_focus_returns_to_the_opener_or_a_safe_fallback() {
        let context = egui::Context::default();
        let mut output = context.run_ui(Default::default(), |ui| {
            let about = accessible_control(
                ui,
                Rect::from_min_size(pos2(10.0, 10.0), vec2(120.0, 30.0)),
                "about",
                WidgetType::Button,
                "About M-Flasher",
                ControlState { enabled: true, exposed: true },
                None,
            );
            let opener = accessible_control(
                ui,
                Rect::from_min_size(pos2(10.0, 50.0), vec2(180.0, 30.0)),
                "focus-opener",
                WidgetType::Button,
                "Review and flash",
                ControlState { enabled: true, exposed: true },
                None,
            );

            let mut previous = Some(opener.id);
            restore_focus_after_dialog(ui, &mut previous, None);
            assert!(ui.memory(|memory| memory.has_focus(opener.id)));

            let selected = accessible_control(
                ui,
                Rect::from_min_size(pos2(10.0, 90.0), vec2(180.0, 30.0)),
                "selected-operation",
                WidgetType::RadioButton,
                "Restore full flash",
                ControlState { enabled: true, exposed: true },
                Some(true),
            );
            let mut missing = Some(egui::Id::new("missing-dialog-opener"));
            restore_focus_after_dialog(ui, &mut missing, Some(selected.id));
            assert!(ui.memory(|memory| memory.has_focus(selected.id)));

            let mut missing = Some(egui::Id::new("missing-dialog-opener"));
            restore_focus_after_dialog(ui, &mut missing, None);
            assert!(ui.memory(|memory| memory.has_focus(about.id)));

            ui.memory_mut(|memory| memory.surrender_focus(about.id));
            let mut mouse_opened = None;
            restore_focus_after_dialog(ui, &mut mouse_opened, None);
            assert!(ui.memory(|memory| memory.focused()).is_none());
        });
        output.textures_delta.clear();
    }

    #[test]
    fn arrow_keys_do_not_move_focus_in_a_dialog() {
        // the dialog's text, with the lit key below it
        // `dialog`: drawn in the frame before (the input hook drops arrows), or
        // opening in this frame (`hold_arrow_focus`)
        #[derive(Clone, Copy, PartialEq)]
        enum Dialog { None, Shown, Opening }
        fn frame(context: &egui::Context, events: Vec<egui::Event>, dialog: Dialog) -> (egui::Id, egui::Id) {
            let mut input = egui::RawInput { events, ..Default::default() };
            if dialog == Dialog::Shown {
                drop_arrow_keys(&mut input);
            }
            let mut ids = (egui::Id::NULL, egui::Id::NULL);
            let mut output = context.run_ui(input, |ui| {
                let text = accessible_text(ui, Rect::from_min_size(pos2(10.0, 10.0), vec2(300.0, 60.0)), "dialog-text", "REVIEW");
                let write = accessible_key(
                    ui,
                    Rect::from_min_size(pos2(160.0, 90.0), vec2(150.0, 40.0)),
                    "write",
                    WidgetType::Button,
                    "Write 12 sectors",
                    ControlState { enabled: true, exposed: true },
                    None,
                );
                ids = (text.id, write.id);
                if dialog == Dialog::Opening {
                    hold_arrow_focus(ui);
                }
            });
            output.textures_delta.clear();
            ids
        }
        let key = |key, modifiers| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
        let down = || vec![key(egui::Key::ArrowDown, egui::Modifiers::NONE)];
        // a Tab with another modifier doesn't move focus in egui, so ↓ still does
        let down_ctrl_tab = || vec![key(egui::Key::ArrowDown, egui::Modifiers::NONE), key(egui::Key::Tab, egui::Modifiers::CTRL)];
        for (dialog, events) in [
            (Dialog::None, down()),
            (Dialog::None, down_ctrl_tab()),
            (Dialog::Shown, down()),
            (Dialog::Opening, down()),
            (Dialog::Opening, down_ctrl_tab()),
        ] {
            let context = egui::Context::default();
            let (text, write) = frame(&context, vec![], dialog);
            context.memory_mut(|memory| memory.request_focus(text));
            frame(&context, vec![], dialog);
            assert!(context.memory(|memory| memory.has_focus(text)));
            frame(&context, events, dialog);
            frame(&context, vec![], dialog);
            // egui's own behaviour, which a dialog must not have
            assert_eq!(context.memory(|memory| memory.has_focus(write)), dialog == Dialog::None);
        }
    }

    #[test]
    fn review_text_names_the_exact_write_and_safe_button_is_first() {
        let text = dialog_accessible_text(
            "REVIEW",
            "A full backup is saved first.",
            Some("RESTORE community-backup.bin · 12 SECTORS"),
        );
        assert!(text.contains("RESTORE community-backup.bin · 12 SECTORS"));

        let labels = ["CANCEL", "WRITE"];
        let layout = right_aligned_button_layout(&[150.0, 254.0], 1116.0, 16.0);
        let ordered = labels.into_iter().zip(layout).collect::<Vec<_>>();
        assert_eq!(ordered[0].0, "CANCEL");
        assert!(ordered[0].1.0 < ordered[1].1.0);

        assert!(should_focus_dialog(false, None, "ERROR. Device disconnected"));
        assert!(!should_focus_dialog(true, None, "ABOUT. M-Flasher"));
        assert!(!should_focus_dialog(false, Some("REVIEW. Firmware"), "REVIEW. Firmware"));
        assert!(should_focus_dialog(false, Some("ERROR. First"), "ERROR. Second"));
    }
}
