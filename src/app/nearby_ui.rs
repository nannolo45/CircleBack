//! The Nearby window: devices on the same network, sending to them, what is
//! under way, and how this computer receives. Also the two questions that
//! can come up at any time: files offered to us, and a pairing code.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use egui::{Align, Align2, Color32, FontId, Id, Key, Layout, Modifiers, Rect, RichText, Sense, Ui, vec2};

use super::{Action, App, close_x, primary_button, thin_bar};
use crate::fs;
use crate::share::{Answer, Peer, Share, State, Transfer, View};
use crate::theme::{self, Glyph, Palette, paint_glyph};

/// Where eframe keeps the settings, too.
pub(super) const APP_ID: &str = "io.github.nannolo45.CircleBack";

#[derive(Default)]
pub(super) struct Nearby {
    /// Made on first use: without it, CircleBack stays off the network.
    share: Option<Share>,
    win: Option<Win>,
    /// "Always accept from this device" in the question on screen.
    trust: bool,
    /// The question on screen, and since when (keys count a moment later, so
    /// typing doesn't answer it).
    asked: Option<(u64, Instant)>,
    /// Transfers whose end was already told in the status bar.
    told: HashSet<u64>,
}

struct Win {
    files: Vec<PathBuf>,
    cursor: usize,
    opened: Instant,
    searched: bool,
    address: Option<String>,
    name: Option<String>,
    pins: HashMap<u64, String>,
}

fn small(t: impl Into<String>, c: Color32) -> RichText {
    RichText::new(t).size(theme::TEXT_S).color(c)
}

impl App {
    /// Starts receiving at once when "always" is on.
    pub(super) fn nearby_startup(&mut self) {
        let on = eframe::storage_dir(APP_ID).is_some_and(|d| d.join("nearby.json").exists());
        if on {
            let _ = self.nearby_share();
        }
    }

    fn nearby_share(&mut self) -> Result<&Share, String> {
        if self.nearby.share.is_none() {
            let dir = eframe::storage_dir(APP_ID).ok_or(tr!("no settings folder"))?;
            self.nearby.share = Some(Share::new(dir, &self.ctx)?);
        }
        self.nearby.share.as_ref().ok_or_else(String::new)
    }

    /// Opens the window; with `files`, to send them.
    pub(super) fn nearby_open(&mut self, files: Vec<PathBuf>) {
        match self.nearby_share() {
            Ok(s) => {
                s.start();
                s.set_looking(true);
                s.search(false);
                self.nearby.win = Some(Win {
                    files,
                    cursor: 0,
                    opened: Instant::now(),
                    searched: false,
                    address: None,
                    name: None,
                    pins: HashMap::new(),
                });
            }
            Err(e) => self.status = Some((trf!("Can't use the network: {e}"), true)),
        }
    }

    pub(super) fn nearby_close(&mut self) {
        self.nearby.win = None;
        if let Some(s) = &self.nearby.share {
            s.set_looking(false);
        }
    }

    pub(super) fn nearby_is_open(&self) -> bool {
        self.nearby.win.is_some()
    }

    /// A device waits for the user's answer.
    pub(super) fn nearby_asking(&self) -> bool {
        self.nearby.asked.is_some()
    }

    pub(super) fn nearby_always(&self) -> bool {
        self.nearby.share.as_ref().is_some_and(|s| s.config().always)
    }

    /// Every frame: tells what ended, and leaves the network when done.
    pub(super) fn nearby_poll(&mut self) {
        let Some(s) = &self.nearby.share else { return };
        if self.nearby.win.is_none() && s.receiving() && !s.config().always && s.idle() {
            s.stop();
        }
        if let Some(n) = s.take_notice() {
            self.status = Some(n);
        }
        let v = s.view();
        for t in &v.transfers {
            let st = t.state();
            if !st.over() || !self.nearby.told.insert(t.id) {
                continue;
            }
            let note = t.note();
            let note = if note.is_empty() { String::new() } else { format!(" ({note})") };
            self.status = Some(match st {
                State::Done if t.outgoing => (trf!("Sent {} to {}{note}", t.title, t.peer), false),
                State::Done => {
                    let dir = t.results.lock().ok().and_then(|r| r.first().and_then(|p| p.parent().map(fs::display_name))).unwrap_or_default();
                    (trf!("{} from {} is in {dir}", t.title, t.peer), false)
                }
                State::Cancelled => (trf!("Stopped sending {}{note}", t.title), false),
                State::Failed(e) => (format!("{}: {e}", t.title), true),
                _ => continue,
            });
        }
        if s.active() {
            self.ctx.request_repaint_after(Duration::from_millis(200));
        }
    }

    /// Keys of the questions and the window. True: nothing else gets keys.
    pub(super) fn nearby_keys(&mut self, ctx: &egui::Context) -> bool {
        let Some(s) = &self.nearby.share else { return false };
        let v = s.view();
        let ready = self.nearby.asked.is_some_and(|(_, t)| t.elapsed() > Duration::from_millis(700));
        let key = |k| ctx.input_mut(|i| i.consume_key(Modifiers::NONE, k));
        if v.pairing.as_ref().is_some_and(|p| p.ours || p.code.is_some()) {
            let (yes, no) = (key(Key::Enter), key(Key::Escape));
            let code = v.pairing.as_ref().is_some_and(|p| p.code.is_some());
            if no {
                // Twice: also gives up waiting for the other side.
                s.answer_pairing(false);
            } else if yes && ready && code {
                s.answer_pairing(true);
            }
            return true;
        }
        if let Some(i) = v.incoming.first() {
            let (yes, no) = (key(Key::Enter), key(Key::Escape));
            if ready && no {
                s.answer(i.id, Answer::Decline, false);
            } else if ready && yes {
                let a = if i.message.is_some() { Answer::Read } else { Answer::Accept(s.config().inbox()) };
                s.answer(i.id, a, self.nearby.trust);
            }
            return true;
        }
        let Some(w) = &mut self.nearby.win else { return false };
        if super::text_has_focus(ctx) {
            return true;
        }
        if key(Key::Escape) {
            self.nearby.win = None;
            s.set_looking(false);
            return true;
        }
        let n = v.peers.len();
        if key(Key::ArrowDown) && n > 0 {
            w.cursor = (w.cursor + 1).min(n - 1);
        }
        if key(Key::ArrowUp) {
            w.cursor = w.cursor.saturating_sub(1);
        }
        if key(Key::Enter)
            && !w.files.is_empty()
            && let Some(p) = v.peers.get(w.cursor)
        {
            s.send(std::mem::take(&mut w.files), p);
        }
        true
    }

    /// Transfers at the bottom of the window, while the Nearby window is closed.
    pub(super) fn nearby_panel_shown(&self) -> bool {
        self.nearby.win.is_none() && self.nearby.share.as_ref().is_some_and(|s| s.active())
    }

    pub(super) fn nearby_panel(&mut self, ui: &mut Ui) {
        let pal = self.pal;
        let Some(s) = &self.nearby.share else { return };
        let v = s.view();
        ui.horizontal(|ui| {
            ui.label(RichText::new(tr!("Nearby")).strong().size(theme::TEXT_M).color(pal.text));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if super::mini_button(ui, tr!("Open")).clicked() {
                    self.actions.push(Action::Nearby);
                }
            });
        });
        for t in v.transfers.iter().filter(|t| !t.state().over()).take(4) {
            transfer_row(ui, &pal, s, t, None, &mut self.actions);
        }
    }

    pub(super) fn nearby_windows(&mut self, ctx: &egui::Context) {
        let Some(s) = &self.nearby.share else { return };
        let v = s.view();
        let question = v.pairing.as_ref().filter(|p| p.code.is_some()).map(|_| 0).or(v.incoming.first().map(|i| i.id));
        if question != self.nearby.asked.map(|a| a.0) {
            self.nearby.asked = question.map(|q| (q, Instant::now()));
            self.nearby.trust = false;
            if question.is_some() && !ctx.input(|i| i.viewport().focused.unwrap_or(true)) {
                ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(egui::UserAttentionType::Critical));
            }
        }
        if let Some(mut w) = self.nearby.win.take() {
            if !w.searched && v.peers.is_empty() && w.opened.elapsed() > Duration::from_secs(4) {
                // Some routers don't pass the hello on: ask one by one.
                w.searched = true;
                s.search(true);
            }
            ctx.request_repaint_after(Duration::from_secs(1));
            if window(ctx, &self.pal, s, &v, &mut w, self.buttons_left, &self.columns[self.active].dir, &mut self.actions) {
                self.nearby.win = Some(w);
            } else {
                s.set_looking(false);
            }
        }
        if v.pairing.is_some() {
            pairing(ctx, &self.pal, s, &v);
        } else if !v.incoming.is_empty() {
            let here = self.columns[self.active].dir.clone();
            incoming(ctx, &self.pal, s, &v, here, &mut self.nearby.trust);
        }
    }
}

fn frame(ctx: &egui::Context) -> egui::Frame {
    egui::Frame::window(&ctx.global_style()).inner_margin(egui::Margin::symmetric(theme::SP_XL as i8, theme::SP_L as i8))
}

/// Files offered by another device.
fn incoming(ctx: &egui::Context, pal: &Palette, s: &Share, v: &View, here: PathBuf, trust: &mut bool) {
    let Some(i) = v.incoming.first() else { return };
    let c = s.config();
    let inbox = c.inbox();
    let mut answer = None;
    egui::Modal::new(Id::unique("nearby-in")).frame(frame(ctx)).show(ctx, |ui| {
        ui.set_width(440.0);
        ui.spacing_mut().item_spacing.y = 6.0;
        let known = i.fingerprint.as_deref().is_some_and(|f| c.trusts(f));
        ui.label(small(if known { tr!("From a trusted device") } else { tr!("From a device on your network") }, pal.muted));
        let what = match (&i.message, i.files) {
            (Some(_), _) => tr!("a message").to_owned(),
            (None, 0 | 1) => tr!("a file").to_owned(),
            (None, n) => trf!("{n} files"),
        };
        ui.add(egui::Label::new(RichText::new(trf!("\u{201c}{}\u{201d} wants to send you {what}", i.from)).size(theme::TEXT_L).strong().color(pal.text)).wrap());
        ui.add_space(theme::SP_XS);
        if let Some(m) = &i.message {
            egui::ScrollArea::vertical().max_height(180.0).show(ui, |ui| {
                ui.add(egui::Label::new(RichText::new(m).color(pal.text)).wrap().selectable(true));
            });
        } else {
            for n in i.names.iter().take(6) {
                ui.add(egui::Label::new(RichText::new(crate::share::label(n)).color(pal.text)).truncate());
            }
            if i.names.len() > 6 {
                ui.label(small(trf!("and {} more", i.names.len() - 6), pal.muted));
            }
            ui.label(small(trf!("{} in total", fs::format_size(i.bytes)), pal.muted));
        }
        ui.add_space(theme::SP_S);
        if i.fingerprint.is_some() && !known && i.message.is_none() {
            ui.checkbox(trust, tr!("Always accept files from this device"));
        }
        ui.add_space(theme::SP_S);
        ui.horizontal(|ui| {
            ui.spacing_mut().button_padding = vec2(theme::SP_M, 5.0);
            if let Some(m) = &i.message {
                if ui.add(primary_button(ui, tr!("Copy"))).clicked() {
                    ui.ctx().copy_text(m.clone());
                    answer = Some(Answer::Read);
                }
                if ui.button(tr!("Close  Enter")).clicked() {
                    answer = Some(Answer::Read);
                }
                return;
            }
            let to = trf!("Save to {}  Enter", fs::display_name(&inbox));
            if ui.add(primary_button(ui, &to)).on_hover_text(inbox.display().to_string()).clicked() {
                answer = Some(Answer::Accept(inbox.clone()));
            }
            let can = here != inbox && !fs::is_drives(&here);
            if can && ui.button(tr!("Save here")).on_hover_text(here.display().to_string()).clicked() {
                answer = Some(Answer::Accept(here.clone()));
            }
            if ui.button(tr!("Decline  Esc")).clicked() {
                answer = Some(Answer::Decline);
            }
        });
    });
    if let Some(a) = answer {
        s.answer(i.id, a, *trust);
    }
}

/// The six digits, on both screens.
fn pairing(ctx: &egui::Context, pal: &Palette, s: &Share, v: &View) {
    let Some(p) = &v.pairing else { return };
    // The other side has only knocked so far.
    if p.code.is_none() && !p.ours {
        return;
    }
    ctx.request_repaint_after(Duration::from_millis(300));
    egui::Modal::new(Id::unique("nearby-pair")).frame(frame(ctx)).show(ctx, |ui| {
        ui.set_width(380.0);
        ui.spacing_mut().item_spacing.y = 6.0;
        ui.add(egui::Label::new(RichText::new(trf!("Pair with \u{201c}{}\u{201d}", p.name)).size(theme::TEXT_L).strong().color(pal.text)).wrap());
        let Some(code) = &p.code else {
            ui.label(tr!("Connecting\u{2026}"));
            if ui.button(tr!("Cancel  Esc")).clicked() {
                s.answer_pairing(false);
            }
            return;
        };
        ui.vertical_centered(|ui| {
            ui.add_space(theme::SP_S);
            ui.label(RichText::new(format!("{} {}", &code[..3], &code[3..])).size(38.0).strong().color(pal.accent));
            ui.add_space(theme::SP_S);
        });
        if p.mine == Some(true) {
            ui.label(tr!("Waiting for the other device\u{2026}"));
            if ui.button(tr!("Cancel  Esc")).clicked() {
                s.answer_pairing(false);
            }
            return;
        }
        ui.add(egui::Label::new(tr!("Does the other screen show the same number? Paired devices send each other files without asking.")).wrap());
        ui.add_space(theme::SP_S);
        ui.horizontal(|ui| {
            ui.spacing_mut().button_padding = vec2(theme::SP_M, 5.0);
            if ui.add(primary_button(ui, tr!("Same number  Enter"))).clicked() {
                s.answer_pairing(true);
            }
            if ui.button(tr!("Cancel  Esc")).clicked() {
                s.answer_pairing(false);
            }
        });
    });
}

/// False: closed.
#[allow(clippy::too_many_arguments)]
fn window(ctx: &egui::Context, pal: &Palette, s: &Share, v: &View, w: &mut Win, buttons_left: bool, here: &std::path::Path, actions: &mut Vec<Action>) -> bool {
    let mut open = true;
    let max = (ctx.content_rect().height() - 120.0).clamp(240.0, 640.0);
    egui::Window::new(tr!("Nearby"))
        .id(Id::unique("nearby_window"))
        .title_bar(false)
        .collapsible(false)
        .resizable(false)
        .frame(frame(ctx))
        .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
        .show(ctx, |ui| {
            ui.set_width(520.0);
            ui.spacing_mut().interact_size.y = 24.0;
            ui.spacing_mut().item_spacing.y = 6.0;
            let title = if w.files.is_empty() { tr!("Nearby devices") } else { tr!("Send to a nearby device") };
            ui.horizontal(|ui| {
                if buttons_left && close_x(ui, pal).on_hover_text(tr!("Close (Esc)")).clicked() {
                    open = false;
                }
                ui.label(RichText::new(title).size(theme::TEXT_XL).strong().color(pal.text));
                if !buttons_left {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if close_x(ui, pal).on_hover_text(tr!("Close (Esc)")).clicked() {
                            open = false;
                        }
                    });
                }
            });
            egui::ScrollArea::vertical().max_height(max).min_scrolled_height(max).auto_shrink([false, true]).show(ui, |ui| {
                let hint = match w.files.as_slice() {
                    [] => tr!("Select files and press Alt+S to send them.").to_owned(),
                    [one] => trf!("To send: {}", fs::display_name(one)),
                    many => trf!("To send: {} and {} more", fs::display_name(&many[0]), many.len() - 1),
                };
                ui.add(egui::Label::new(small(hint, pal.muted)).truncate());
                ui.add_space(theme::SP_XS);
                devices(ui, pal, s, v, w);
                let recent: Vec<_> = v.transfers.iter().rev().take(8).collect();
                if !recent.is_empty() {
                    ui.add_space(theme::SP_M);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(tr!("Transfers")).size(theme::TEXT_L).strong());
                        if recent.iter().any(|t| t.state().over()) {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if super::mini_button(ui, tr!("Clear finished")).clicked() {
                                    s.clear(None);
                                }
                            });
                        }
                    });
                    for t in recent {
                        let pin = w.pins.entry(t.id).or_default();
                        if transfer_row(ui, pal, s, t, Some(pin), actions) {
                            open = false;
                        }
                    }
                }
                ui.add_space(theme::SP_M);
                receiving(ui, pal, s, v, w, here);
            });
        });
    open
}

fn devices(ui: &mut Ui, pal: &Palette, s: &Share, v: &View, w: &mut Win) {
    if let Some(p) = &v.problem {
        ui.label(RichText::new(p).color(ui.visuals().error_fg_color));
    }
    if v.peers.is_empty() {
        // No spinner: it would redraw the whole app at full speed for as long
        // as the window stays open with nobody around.
        ui.label(tr!("Looking for devices\u{2026}"));
        ui.add(
            egui::Label::new(small(
                tr!("Both devices need to be on the same network. On the other computer, open Nearby in CircleBack. On a phone, open the free LocalSend app."),
                pal.muted,
            ))
            .wrap(),
        );
    }
    w.cursor = w.cursor.min(v.peers.len().saturating_sub(1));
    let mut send_to: Option<&Peer> = None;
    for (k, p) in v.peers.iter().enumerate() {
        let (rect, row) = ui.allocate_exact_size(vec2(ui.available_width(), 44.0), Sense::click());
        let on = !w.files.is_empty() && k == w.cursor;
        if on {
            ui.painter().rect_filled(rect, 6.0, pal.tint(0.16));
        } else if row.hovered() {
            ui.painter().rect_filled(rect, 6.0, pal.hover);
        }
        let icon = Rect::from_center_size(rect.left_center() + vec2(22.0, 0.0), vec2(20.0, 20.0));
        paint_glyph(ui.painter(), icon, if p.phone { Glyph::Phone } else { Glyph::Desktop }, if p.trusted { pal.accent } else { pal.muted });
        let mut sub = if p.circleback { "CircleBack".to_owned() } else { "LocalSend".to_owned() };
        if !p.model.is_empty() {
            sub = trf!("{sub} on {}", p.model);
        }
        if p.trusted {
            sub.push_str(tr!(" \u{b7} trusted"));
        }
        let inner = Rect::from_min_max(egui::pos2(rect.left() + 120.0, rect.top()), rect.max - vec2(8.0, 0.0));
        let buttons = {
            // Doesn't move the list's own cursor, also when there is no button.
            let ui = &mut ui.new_child(egui::UiBuilder::new().max_rect(inner).layout(Layout::right_to_left(Align::Center)));
            if !w.files.is_empty() && ui.add(primary_button(ui, tr!("Send"))).clicked() {
                send_to = Some(p);
            }
            if p.trusted {
                if super::mini_button(ui, tr!("Stop trusting")).on_hover_text(tr!("Ask again before taking its files")).clicked() {
                    s.untrust(&p.fingerprint);
                }
            } else if p.circleback && ui.button(tr!("Pair\u{2026}")).on_hover_text(tr!("Compare a number on both screens; then files arrive without asking")).clicked() {
                s.pair(p);
            }
            ui.min_rect().left()
        };
        // The name gets the room that the buttons leave.
        let room = (buttons - theme::SP_S - (rect.left() + 44.0)).max(0.0);
        for (y, text, size, color) in [(5.0, &p.name, theme::TEXT_M, pal.text), (24.0, &sub, theme::TEXT_S, pal.muted)] {
            let mut job = egui::text::LayoutJob::simple_singleline(text.clone(), FontId::proportional(size), color);
            job.wrap = egui::text::TextWrapping::truncate_at_width(room);
            let g = ui.painter().layout_job(job);
            ui.painter().galley(rect.left_top() + vec2(44.0, y), g, color);
        }
        let row = row.on_hover_text(trf!("{}\nFingerprint {}", p.addr.ip(), &p.fingerprint[..16.min(p.fingerprint.len())]));
        if row.clicked() {
            w.cursor = k;
            if !w.files.is_empty() {
                send_to = Some(p);
            }
        }
    }
    if let Some(p) = send_to {
        s.send(std::mem::take(&mut w.files), p);
    }
    ui.horizontal(|ui| {
        if v.searching {
            ui.add_enabled(false, egui::Button::new(tr!("Searching\u{2026}")));
        } else if ui.button(tr!("Search again")).on_hover_text(tr!("Asks every address on your network")).clicked() {
            s.search(true);
        }
        match &mut w.address {
            None => {
                if ui.button(tr!("Add by address\u{2026}")).clicked() {
                    w.address = Some(String::new());
                }
            }
            Some(a) => {
                let r = ui.add(egui::TextEdit::singleline(a).hint_text("192.168.1.20").desired_width(130.0));
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                if ui.button(tr!("Find")).clicked() || enter {
                    s.find(a);
                }
            }
        }
    });
}

pub(super) fn time_left(secs: f64) -> String {
    let m = (secs / 60.0).ceil() as u64;
    match secs {
        s if s < 5.0 => tr!("A few seconds left").to_owned(),
        s if s < 60.0 => trf!("{:.0} s left", (s / 5.0).ceil() * 5.0),
        _ if m < 60 => trf!("{m} min left"),
        _ if m < 48 * 60 => trf!("{} h {} min left", m / 60, m % 60),
        _ => tr!("More than 2 days left").to_owned(),
    }
}

/// One transfer. True: the window closes, to show the files.
fn transfer_row(ui: &mut Ui, pal: &Palette, s: &Share, t: &Transfer, pin: Option<&mut String>, actions: &mut Vec<Action>) -> bool {
    let mut close = false;
    let st = t.state();
    let (done, total) = (t.done.load(Ordering::Relaxed), t.total.load(Ordering::Relaxed));
    ui.push_id(t.id, |ui| {
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(14.0, 14.0), Sense::hover());
            paint_glyph(ui.painter(), r, if t.outgoing { Glyph::Send } else { Glyph::Download }, pal.muted);
            let name = {
                let (title, peer) = (crate::share::label(&t.title), &t.peer);
                if t.outgoing { trf!("{title} to {peer}") } else { trf!("{title} from {peer}") }
            };
            let w = ui.available_width() - 170.0;
            ui.allocate_ui_with_layout(vec2(w, 20.0), Layout::left_to_right(Align::Center), |ui| {
                ui.set_min_width(w);
                ui.add(egui::Label::new(RichText::new(name).size(theme::TEXT_M).color(pal.text)).truncate());
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if !st.over() {
                    if super::mini_button(ui, tr!("Cancel")).clicked() {
                        s.cancel(t.id);
                    }
                } else if t.can_retry() {
                    if super::mini_button(ui, tr!("Send again")).clicked() {
                        s.retry(t.id);
                    }
                } else if st == State::Done && !t.outgoing {
                    let first = t.results.lock().ok().and_then(|r| r.first().cloned());
                    if let Some(p) = first
                        && super::mini_button(ui, tr!("Show")).clicked()
                    {
                        actions.push(Action::ShowFile(p));
                        close = true;
                    }
                }
            });
        });
        let pace = if st == State::Running { t.pace() } else { None };
        let line = match &st {
            State::Preparing => tr!("Reading the files\u{2026}").to_owned(),
            State::Asking => trf!("Waiting for {} to accept", t.peer),
            State::Pin(false) => trf!("{} asks for its PIN", t.peer),
            State::Pin(true) => tr!("Wrong PIN, try again").to_owned(),
            State::Running if t.untouched() && total > 0 => {
                if t.outgoing { tr!("Starting\u{2026}").to_owned() } else { trf!("Accepted. Waiting for {} to start sending\u{2026}", t.peer) }
            }
            State::Running => {
                let sizes = trf!("{} of {}", fs::format_size(done), fs::format_size(total));
                match pace {
                    Some((rate, _)) => format!("{sizes} \u{b7} {}/s", fs::format_size(rate as u64)),
                    None => sizes,
                }
            }
            State::Reconnecting => tr!("The connection broke. Trying again, it goes on where it stopped\u{2026}").to_owned(),
            State::Interrupted => trf!("The connection broke. Waiting for {} to go on\u{2026}", t.peer),
            State::Done => trf!("Done \u{b7} {}", fs::format_size(total)),
            State::Cancelled => tr!("Cancelled").to_owned(),
            State::Failed(e) => e.clone(),
        };
        let note = t.note();
        let line = if note.is_empty() { line } else { format!("{line} \u{b7} {note}") };
        if matches!(st, State::Running | State::Reconnecting | State::Interrupted) {
            let f = if total > 0 { done as f32 / total as f32 } else { 0.0 };
            let w = ui.available_width();
            thin_bar(ui, pal, f, w, if st == State::Running { pal.accent } else { pal.faint });
        }
        let color = if matches!(st, State::Failed(_)) { ui.visuals().error_fg_color } else { pal.muted };
        match pace {
            Some((_, left)) => {
                ui.horizontal(|ui| {
                    ui.label(small(line, color));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(RichText::new(time_left(left)).size(theme::TEXT_M).strong().color(pal.text));
                    });
                });
            }
            None => {
                ui.add(egui::Label::new(small(line, color)).wrap());
            }
        }
        if let (State::Pin(_), Some(pin)) = (&st, pin) {
            ui.horizontal(|ui| {
                let r = ui.add(egui::TextEdit::singleline(pin).hint_text("PIN").desired_width(90.0));
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                if (ui.button(tr!("Send")).clicked() || enter) && !pin.is_empty() {
                    s.pin(t.id, std::mem::take(pin));
                }
            });
        }
        ui.add_space(theme::SP_XS);
    });
    close
}

fn receiving(ui: &mut Ui, pal: &Palette, s: &Share, v: &View, w: &mut Win, here: &std::path::Path) {
    let c = s.config();
    ui.label(RichText::new(tr!("Receiving")).size(theme::TEXT_L).strong());
    ui.horizontal(|ui| {
        ui.label(tr!("This computer shows up as"));
        let text = w.name.get_or_insert_with(|| c.name.clone());
        let r = ui.add(egui::TextEdit::singleline(text).desired_width(200.0));
        if r.lost_focus() {
            let t = text.trim().to_owned();
            if !t.is_empty() && t != c.name {
                s.change(|c| c.name = t);
                s.search(false);
            }
            w.name = None;
        }
    });
    let mut always = c.always;
    if ui.checkbox(&mut always, tr!("Receive whenever CircleBack is open")).changed() {
        s.change(|c| c.always = always);
    }
    let mut ask = c.ask_trusted;
    if ui.checkbox(&mut ask, tr!("Ask before taking files from trusted devices too")).changed() {
        s.change(|c| c.ask_trusted = ask);
    }
    let inbox = c.inbox();
    ui.horizontal(|ui| {
        ui.label(tr!("Files are saved in"));
        ui.label(RichText::new(fs::display_name(&inbox)).strong()).on_hover_text(inbox.display().to_string());
        if inbox != here && !fs::is_drives(here) && super::mini_button(ui, trf!("Use {}", fs::display_name(here))).on_hover_text(here.display().to_string()).clicked() {
            let d = here.to_owned();
            s.change(|c| c.inbox = Some(d));
        }
        if c.inbox.is_some() && super::mini_button(ui, tr!("Use Downloads")).clicked() {
            s.change(|c| c.inbox = None);
        }
    });
    let away: Vec<_> = c.trusted.iter().filter(|t| !v.peers.iter().any(|p| p.fingerprint.eq_ignore_ascii_case(&t.fingerprint))).collect();
    for t in away {
        ui.horizontal(|ui| {
            ui.label(small(trf!("Trusted, not here now: {}", t.name), pal.muted));
            if super::mini_button(ui, tr!("Stop trusting")).clicked() {
                s.untrust(&t.fingerprint);
            }
        });
    }
    let mut hint = if always {
        tr!("Devices on your network can see this computer while CircleBack is open.")
    } else {
        tr!("Devices on your network can see this computer only while this window is open.")
    }
    .to_owned();
    if let Some(p) = v.port.filter(|p| *p != crate::share::PORT) {
        hint.push_str(&trf!(" Using port {p}, because another program has the usual one."));
    }
    super::set_hint(ui, pal, &hint);
}

#[cfg(test)]
mod tests {
    use super::time_left;

    #[test]
    fn time_left_in_words() {
        let got = [0.0, 12.0, 58.0, 61.0, 3599.0, 3660.0, 1e12].map(time_left);
        assert_eq!(
            got,
            ["A few seconds left", "15 s left", "60 s left", "2 min left", "1 h 0 min left", "1 h 1 min left", "More than 2 days left"]
        );
    }
}
