use std::path::PathBuf;

use eframe::egui::{
    self, text::LayoutJob, Align, Color32, FontId, Key, Label, Layout, RichText, ScrollArea, Sense,
    TextEdit, TextFormat, Ui,
};
use featherite_build::{ansi::Color, diagnostics::Severity};
use featherite_java::syntax::Token;

use crate::{
    icons::{self, Icon},
    runner::{Line, Runner},
    theme,
};

/// What the panel at the bottom shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dock {
    Terminal,
    Console,
    Problems,
    Debugger,
    /// Only offered after something was searched for.
    Usages,
}

/// File, line and column. Both are counted from 1.
pub type Place = (PathBuf, usize, usize);

impl Dock {
    pub const ALL: [(Self, Icon, &'static str); 5] = [
        (Self::Terminal, Icon::Terminal, "Terminal"),
        (Self::Console, Icon::Console, "Console"),
        (Self::Debugger, Icon::Debug, "Debugger"),
        (Self::Problems, Icon::Problems, "Problems"),
        (Self::Usages, Icon::Usages, "Usages"),
    ];
}

/// The same title row for every panel. Returns false when it was closed.
pub fn title(ui: &mut Ui, name: &str, add: impl FnOnce(&mut Ui)) -> bool {
    let mut open = true;
    let size = egui::vec2(ui.available_width(), 28.0);
    ui.allocate_ui_with_layout(size, Layout::left_to_right(Align::Center), |ui| {
        ui.label(RichText::new(name).font(theme::strong(13.0)));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            open = !icons::small(ui, Icon::Hide, "Hide").clicked();
            add(ui);
        });
    });
    open
}

pub fn header(ui: &mut Ui, dock: Dock, problems: usize) -> bool {
    let name = Dock::ALL.iter().find(|d| d.0 == dock).map_or("", |d| d.2);
    title(ui, name, |ui| {
        if dock == Dock::Problems && problems > 0 {
            ui.colored_label(theme::muted(), problems.to_string());
        }
    })
}

fn color(color: Color) -> Color32 {
    match color {
        Color::Rgb(r, g, b) => Color32::from_rgb(r, g, b),
        Color::Red | Color::BrightRed => theme::error(),
        Color::Green | Color::BrightGreen => theme::go(),
        Color::Yellow | Color::BrightYellow => theme::icon(theme::Strong::Yellow),
        Color::Blue | Color::BrightBlue => theme::token(Token::Method),
        Color::Magenta | Color::BrightMagenta => theme::token(Token::Field),
        Color::Cyan | Color::BrightCyan => theme::token(Token::Number),
        Color::Black | Color::BrightBlack => theme::muted(),
        Color::White | Color::BrightWhite => theme::text(),
    }
}

fn show_line(ui: &mut Ui, line: &Line, size: f32) -> bool {
    let mut job = LayoutJob::default();
    for span in &line.spans {
        let text = span.color.map_or(theme::text(), color);
        let mut format = TextFormat::simple(FontId::monospace(size), text);
        if line.link.is_some() {
            format.underline = egui::Stroke::new(1.0, theme::muted());
        }
        job.append(&span.text, 0.0, format);
    }
    let sense = if line.link.is_some() { Sense::click() } else { Sense::hover() };
    ui.add(Label::new(job).extend().sense(sense)).clicked()
}

pub enum Action {
    None,
    Open(Place),
    Again,
}

/// What a program prints, with its own toolbar on the left.
pub fn console(ui: &mut Ui, runner: &mut Runner, input: &mut String, size: f32) -> Action {
    let mut action = Action::None;
    let running = runner.is_running();
    let bar = egui::Frame::new().inner_margin(egui::Margin { left: 0, right: 6, top: 2, bottom: 0 });
    egui::Panel::left("console-bar").exact_size(34.0).resizable(false).frame(bar).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        let again = ui.add_enabled_ui(runner.can_repeat().is_some(), |ui| {
            icons::small(ui, Icon::Reload, "Run again")
        });
        if again.inner.clicked() {
            action = Action::Again;
        }
        if ui.add_enabled_ui(running, |ui| icons::small(ui, Icon::Stop, "End the program")).inner.clicked() {
            runner.stop();
        }
        let any = !runner.lines.is_empty();
        if ui.add_enabled_ui(any, |ui| icons::small(ui, Icon::Copy, "Copy output")).inner.clicked() {
            ui.ctx().copy_text(runner.text(usize::MAX));
        }
        if ui.add_enabled_ui(any, |ui| icons::small(ui, Icon::Trash, "Clear")).inner.clicked() {
            runner.lines.clear();
        }
    });
    let frame = egui::Frame::new().inner_margin(egui::Margin { left: 10, right: 0, top: 0, bottom: 0 });
    egui::CentralPanel::no_frame().frame(frame).show(ui, |ui| {
        ui.horizontal(|ui| {
            let (spot, _) = ui.allocate_exact_size(egui::Vec2::splat(14.0), Sense::hover());
            match runner.ended {
                _ if running => {
                    ui.painter().circle_filled(spot.center(), 4.0, theme::go());
                }
                Some(Some(0)) => Icon::Check.paint(ui.painter(), spot.center(), 15.0, theme::go()),
                Some(_) => Icon::Problems.paint(ui.painter(), spot.center(), 15.0, theme::error()),
                None => {}
            }
            let color = match runner.ended {
                _ if running => theme::text(),
                Some(Some(0)) => theme::go(),
                Some(_) => theme::error(),
                None => theme::text(),
            };
            ui.label(RichText::new(runner.state()).color(color));
            if let Some(time) = runner.duration() {
                let text = RichText::new(format!("{:.1} s", time.as_secs_f32())).small();
                ui.label(text.color(theme::muted()));
                if running {
                    ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
                }
            }
        });
        if runner.name.is_none() {
            let text = "Start something with Run at the top, or double-click a task in the Gradle panel.";
            ui.colored_label(theme::muted(), text);
        }
        ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
            if running {
                let field = TextEdit::singleline(input)
                    .font(FontId::monospace(size))
                    .frame(egui::Frame::NONE)
                    .desired_width(f32::INFINITY);
                let field = ui.add(field);
                field.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Console input")
                });
                if field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                    runner.send_line(&std::mem::take(input));
                    field.request_focus();
                }
            }
            ui.with_layout(Layout::top_down(Align::Min), |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                let area = ScrollArea::both().auto_shrink(false).stick_to_bottom(true);
                area.show_rows(ui, 19.0, runner.lines.len(), |ui, rows| {
                    for line in runner.lines.range(rows) {
                        if show_line(ui, line, size) {
                            if let Some((path, line)) = line.link.clone() {
                                action = Action::Open((path, line, 1));
                            }
                        }
                    }
                });
            });
        });
    });
    action
}

/// Returns the place of a problem that was clicked.
pub fn problems(ui: &mut Ui, runner: &Runner) -> Option<Place> {
    if runner.problems.is_empty() {
        let text = if runner.name.is_none() {
            "Run a build to see compiler errors here."
        } else {
            "The last run reported no problems."
        };
        ui.colored_label(theme::muted(), text);
        return None;
    }
    let mut clicked = None;
    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        for p in &runner.problems {
            ui.horizontal(|ui| {
                let (word, color) = match p.severity {
                    Severity::Error => ("error", theme::error()),
                    Severity::Warning => ("warning", theme::token(Token::Method)),
                };
                ui.label(RichText::new(word).small().color(color));
                let name = p.path.file_name().unwrap_or_default().to_string_lossy();
                if ui.selectable_label(false, format!("{name}:{}", p.line)).clicked() {
                    clicked = Some((p.path.clone(), p.line, p.column.unwrap_or(1)));
                }
                let first = p.message.lines().next().unwrap_or_default();
                ui.add(Label::new(first).truncate()).on_hover_text(&p.message);
            });
        }
    });
    clicked
}
