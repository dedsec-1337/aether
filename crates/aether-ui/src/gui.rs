//! The iced front end. Drawing and message plumbing only; every rule lives in `model` and every
//! blocking operation in `backend`, which runs on the blocking pool so the window never stalls.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use aether_core::settings::{Accent, Settings, UserMode};
use aether_platform::a11y::prefers_reduced_motion;
use aether_semantic::Hit;
use iced::widget::{button, column, container, row, rule, scrollable, slider, text, text_input, toggler};
use iced::{Alignment, Color, Element, Length, Subscription, Task, Theme};

use crate::backend::{now_ms, Backend};
use crate::model::{human_size, visible, Feature, Location, Row, Timeline};

#[derive(Debug, Clone)]
pub struct Config {
    pub data: PathBuf,
    pub start: PathBuf,
    pub helper_exe: PathBuf,
}

pub fn run(cfg: Config) -> iced::Result {
    iced::application(move || App::boot(cfg.clone()), App::update, App::view)
        .title("Aether")
        .theme(App::theme)
        .subscription(App::subscription)
        .window_size((1120.0, 740.0))
        .run()
}

type Shared = Arc<Mutex<Backend>>;

#[derive(Debug, Clone)]
struct Listing {
    rows: Vec<Row>,
    bounds: Option<(u64, u64)>,
    events: Vec<String>,
    event_count: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Flag {
    ReduceMotion,
    FollowSystem,
    ArchiveFolder,
    ShowHidden,
    Semantic,
    AutoTag,
    Sandbox,
    Devices,
}

#[derive(Debug, Clone)]
enum Message {
    Listed(u64, Result<Listing, String>),
    Select(usize),
    Open(usize),
    Up,
    Refresh,
    Query(String),
    Search,
    Searched(Result<Vec<Hit>, String>),
    ClearSearch,
    GoTo(PathBuf),
    Embed,
    Embedded(Result<String, String>),
    Previewed(u64, Result<String, String>),
    Scrub(f64),
    Replay,
    Tick,
    ToggleSettings,
    SetMode(UserMode),
    AccentInput(String),
    Toggle(Flag, bool),
    Saved(Result<(), String>),
}

#[derive(PartialEq)]
enum Page {
    Files,
    Settings,
}

struct App {
    backend: Option<Shared>,
    fatal: Option<String>,
    settings: Settings,
    system_reduced: bool,
    loc: Location,
    rows: Vec<Row>,
    selected: Option<usize>,
    last_click: Option<(usize, Instant)>,
    preview: String,
    query: String,
    hits: Option<Vec<Hit>>,
    timeline: Timeline,
    events: Vec<String>,
    event_count: usize,
    page: Page,
    accent_input: String,
    status: String,
    list_seq: u64,
    preview_seq: u64,
    loading: bool,
    clock: Instant,
}

async fn blocking<T: Send + 'static>(
    b: Shared,
    f: impl FnOnce(&mut Backend) -> anyhow::Result<T> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(move || {
        let mut guard = b.lock().map_err(|_| "backend lock poisoned".to_owned())?;
        f(&mut guard).map_err(|e| format!("{e:#}"))
    })
    .await
    .map_err(|e| e.to_string())?
}

impl App {
    fn boot(cfg: Config) -> (Self, Task<Message>) {
        let (backend, fatal, settings) = match Backend::open(&cfg.data, cfg.helper_exe.clone()) {
            Ok(b) => {
                let s = b.settings().clone();
                (Some(Arc::new(Mutex::new(b))), None, s)
            }
            Err(e) => (None, Some(format!("{e:#}")), Settings::default()),
        };
        let app = Self {
            accent_input: settings.ui.accent.as_hex().to_owned(),
            backend,
            fatal,
            settings,
            system_reduced: prefers_reduced_motion(),
            loc: Location::Dir(cfg.start),
            rows: Vec::new(),
            selected: None,
            last_click: None,
            preview: String::new(),
            query: String::new(),
            hits: None,
            timeline: Timeline::new(0, 0),
            events: Vec::new(),
            event_count: 0,
            page: Page::Files,
            status: String::new(),
            list_seq: 0,
            preview_seq: 0,
            loading: false,
            clock: Instant::now(),
        };
        let task = Task::done(Message::Refresh);
        (app, task)
    }

    fn motion_on(&self) -> bool {
        self.settings.ui.motion.effective(self.system_reduced)
    }

    fn at(&self) -> Option<u64> {
        self.timeline.at
    }

    fn reload(&mut self) -> Task<Message> {
        let Some(b) = self.backend.clone() else {
            return Task::none();
        };
        self.list_seq += 1;
        self.loading = true;
        let (seq, loc, at) = (self.list_seq, self.loc.clone(), self.at());
        Task::perform(
            blocking(b, move |be| {
                let rows = be.list(&loc, at)?;
                Ok(Listing {
                    rows,
                    bounds: be.timeline_bounds(),
                    events: be.recent_events(12),
                    event_count: be.event_count(),
                })
            }),
            move |r| Message::Listed(seq, r),
        )
    }

    fn save_settings(&self) -> Task<Message> {
        let Some(b) = self.backend.clone() else {
            return Task::none();
        };
        let s = self.settings.clone();
        Task::perform(blocking(b, move |be| be.set_settings(s)), Message::Saved)
    }

    fn preview_selected(&mut self) -> Task<Message> {
        let (Some(b), Some(i)) = (self.backend.clone(), self.selected) else {
            return Task::none();
        };
        let Some(row) = self.rows.get(i).cloned() else {
            return Task::none();
        };
        self.preview_seq += 1;
        self.preview = "Loading preview...".to_owned();
        let (seq, loc) = (self.preview_seq, self.loc.clone());
        let tags = visible(self.settings.ui.mode, Feature::Tags);
        Task::perform(
            blocking(b, move |be| {
                let mut out = be.preview(&loc, &row)?;
                if tags && matches!(loc, Location::Dir(_)) {
                    let t = be.tags(&row.path).unwrap_or_default();
                    if !t.is_empty() {
                        let labels: Vec<_> = t.iter().map(|t| t.label.as_str()).collect();
                        out.push_str(&format!("\n\nTags: {}", labels.join(", ")));
                    }
                }
                Ok(out)
            }),
            move |r| Message::Previewed(seq, r),
        )
    }

    fn navigate(&mut self, loc: Location) -> Task<Message> {
        self.loc = loc;
        self.selected = None;
        self.preview.clear();
        self.timeline.at = None;
        self.timeline.stop_replay();
        self.hits = None;
        self.reload()
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Refresh => return self.reload(),
            Message::Listed(seq, result) => {
                if seq != self.list_seq {
                    return Task::none();
                }
                self.loading = false;
                match result {
                    Ok(l) => {
                        let keep = self.selected.and_then(|i| self.rows.get(i)).map(|r| r.name.clone());
                        self.rows = l.rows;
                        self.selected = keep.and_then(|n| self.rows.iter().position(|r| r.name == n));
                        if self.selected.is_none() {
                            self.preview.clear();
                        }
                        if let Some((lo, hi)) = l.bounds {
                            let at = self.timeline.at;
                            let replay = self.timeline.is_replaying();
                            let mut t = Timeline::new(lo, hi);
                            t.at = at;
                            if replay {
                                // Keep the running animation; only the bounds moved.
                                t = self.timeline.clone();
                                t.min_ms = lo;
                                t.max_ms = hi.max(lo);
                            }
                            self.timeline = t;
                        }
                        self.events = l.events;
                        self.event_count = l.event_count;
                        self.status = format!("{} items", self.rows.len());
                    }
                    Err(e) => self.status = format!("Could not list: {e}"),
                }
            }
            Message::Select(i) => {
                let double = self
                    .last_click
                    .is_some_and(|(j, t)| j == i && t.elapsed() < Duration::from_millis(450));
                self.last_click = Some((i, Instant::now()));
                self.selected = Some(i);
                if double {
                    return self.update(Message::Open(i));
                }
                return self.preview_selected();
            }
            Message::Open(i) => {
                let target = self
                    .rows
                    .get(i)
                    .zip(self.backend.as_ref())
                    .and_then(|(row, b)| b.lock().ok().and_then(|be| be.open_target(&self.loc, row)));
                if let Some(t) = target {
                    return self.navigate(t);
                }
            }
            Message::Up => {
                if let Some(p) = self.loc.parent() {
                    return self.navigate(p);
                }
            }
            Message::GoTo(file) => {
                self.query.clear();
                let Some(dir) = file.parent().map(PathBuf::from) else {
                    return Task::none();
                };
                let name = file.file_name().map(|n| n.to_string_lossy().into_owned());
                let t = self.navigate(Location::Dir(dir));
                if let Some(n) = name {
                    self.status = format!("Opened the folder containing {n}");
                }
                return t;
            }
            Message::Query(q) => self.query = q,
            Message::Search => {
                let (Some(b), false) = (self.backend.clone(), self.query.trim().is_empty()) else {
                    return Task::none();
                };
                let q = self.query.clone();
                self.status = "Searching...".to_owned();
                return Task::perform(blocking(b, move |be| be.search(&q, 25)), Message::Searched);
            }
            Message::Searched(r) => match r {
                Ok(h) => {
                    self.status = format!("{} matches", h.len());
                    self.hits = Some(h);
                }
                Err(e) => self.status = format!("Search failed: {e}"),
            },
            Message::ClearSearch => {
                self.hits = None;
                self.query.clear();
            }
            Message::Embed => {
                let (Some(b), Location::Dir(dir)) = (self.backend.clone(), self.loc.clone()) else {
                    return Task::none();
                };
                self.status = "Indexing this folder for search...".to_owned();
                return Task::perform(blocking(b, move |be| be.embed(&dir)), Message::Embedded);
            }
            Message::Embedded(r) => {
                self.status = r.unwrap_or_else(|e| format!("Could not index: {e}"));
                return self.reload();
            }
            Message::Previewed(seq, r) => {
                if seq == self.preview_seq {
                    self.preview = r.unwrap_or_else(|e| format!("No preview: {e}"));
                }
            }
            Message::Scrub(f) => {
                self.timeline.set_fraction(f);
                return self.reload();
            }
            Message::Replay => {
                let now = self.clock.elapsed().as_secs_f64();
                self.timeline.start_replay(self.motion_on(), now);
                return self.reload();
            }
            Message::Tick => {
                if self.timeline.tick(self.clock.elapsed().as_secs_f64()) && !self.loading {
                    return self.reload();
                }
            }
            Message::ToggleSettings => {
                self.page = if self.page == Page::Files {
                    Page::Settings
                } else {
                    Page::Files
                };
            }
            Message::SetMode(m) => {
                self.settings.ui.mode = m;
                return self.save_settings();
            }
            Message::AccentInput(s) => {
                if let Ok(a) = Accent::parse(&s) {
                    self.settings.ui.accent = a;
                    self.accent_input = s;
                    return self.save_settings();
                }
                self.accent_input = s;
            }
            Message::Toggle(flag, on) => {
                let s = &mut self.settings;
                match flag {
                    Flag::ReduceMotion => s.ui.motion.reduce_motion = on,
                    Flag::FollowSystem => s.ui.motion.follow_system = on,
                    Flag::ArchiveFolder => s.files.archive_as_folder = on,
                    Flag::ShowHidden => s.files.show_hidden = on,
                    Flag::Semantic => s.semantic.enabled = on,
                    Flag::AutoTag => s.semantic.auto_tag = on,
                    Flag::Sandbox => s.security.sandbox_previews = on,
                    Flag::Devices => s.devices.enabled = on,
                }
                let save = self.save_settings();
                // Listing depends on hidden-files and archive settings.
                let reload = if matches!(flag, Flag::ShowHidden | Flag::ArchiveFolder) {
                    Task::perform(async {}, |()| Message::Refresh)
                } else {
                    Task::none()
                };
                return Task::batch([save, reload]);
            }
            Message::Saved(r) => {
                if let Err(e) = r {
                    self.status = format!("Could not save settings: {e}");
                }
            }
        }
        Task::none()
    }

    fn subscription(&self) -> Subscription<Message> {
        let mut subs = Vec::new();
        if self.timeline.is_replaying() {
            subs.push(iced::time::every(Duration::from_millis(33)).map(|_| Message::Tick));
        } else if self.page == Page::Files && self.at().is_none() && self.hits.is_none() {
            // Keep the current folder fresh. Slow on purpose; a real watcher comes later.
            subs.push(iced::time::every(Duration::from_secs(3)).map(|_| Message::Refresh));
        }
        Subscription::batch(subs)
    }

    fn theme(&self) -> Theme {
        let c = self.settings.ui.accent.rgb();
        let accent = Color::from_rgb8(c[0], c[1], c[2]);
        let mut p = iced::theme::Palette::DARK;
        p.background = Color::from_rgb8(0x15, 0x17, 0x1b);
        p.text = Color::from_rgb8(0xe4, 0xe6, 0xea);
        // The accent drives primary only: buttons, sliders, toggles and focus rings.
        p.primary = accent;
        Theme::custom("Aether", p)
    }

    fn view(&self) -> Element<'_, Message> {
        if let Some(e) = &self.fatal {
            return container(text(format!("Aether could not start:\n{e}")).size(18))
                .padding(32)
                .into();
        }
        let body: Element<'_, Message> = match self.page {
            Page::Settings => self.settings_view(),
            Page::Files => self.files_view(),
        };
        column![
            self.top_bar(),
            rule::horizontal(1),
            body,
            rule::horizontal(1),
            self.status_bar()
        ]
        .spacing(0)
        .into()
    }

    fn top_bar(&self) -> Element<'_, Message> {
        let mode = self.settings.ui.mode;
        let up = button("Up").on_press_maybe(self.loc.parent().map(|_| Message::Up));
        let mut bar = row![up, text(self.loc.display()).width(Length::Fill)]
            .spacing(10)
            .align_y(Alignment::Center);
        if self.page == Page::Files && visible(mode, Feature::Search) {
            bar = bar
                .push(
                    text_input("Search by meaning...", &self.query)
                        .on_input(Message::Query)
                        .on_submit(Message::Search)
                        .width(260),
                )
                .push(button("Find").on_press(Message::Search));
            if matches!(self.loc, Location::Dir(_)) {
                bar = bar.push(button("Index this folder").on_press(Message::Embed));
            }
        }
        let label = if self.page == Page::Settings {
            "Back"
        } else {
            "Settings"
        };
        bar = bar.push(button(label).on_press(Message::ToggleSettings));
        container(bar).padding(10).into()
    }

    fn files_view(&self) -> Element<'_, Message> {
        let mode = self.settings.ui.mode;
        let list: Element<'_, Message> = match &self.hits {
            Some(h) => self.hits_view(h),
            None => self.list_view(),
        };
        let mut main = row![container(list).width(Length::FillPortion(3)).height(Length::Fill)].spacing(0);
        if visible(mode, Feature::Preview) {
            let pane = scrollable(container(text(&self.preview).size(14)).padding(14).width(Length::Fill));
            main = main
                .push(rule::vertical(1))
                .push(container(pane).width(Length::FillPortion(2)).height(Length::Fill));
        }
        let mut page = column![main.height(Length::Fill)];
        if visible(mode, Feature::Timeline) && matches!(self.loc, Location::Dir(_)) {
            page = page.push(rule::horizontal(1)).push(self.timeline_view());
        }
        if visible(mode, Feature::EventLog) {
            page = page.push(rule::horizontal(1)).push(self.event_log_view());
        }
        page.into()
    }

    fn list_view(&self) -> Element<'_, Message> {
        let advanced = visible(self.settings.ui.mode, Feature::NodeDetails);
        let mut col = column![].spacing(2).padding(8);
        if self.at().is_some() {
            col = col.push(text("Viewing history. This is a read-only past state.").size(13));
        }
        if self.rows.is_empty() && !self.loading {
            col = col.push(text("This folder is empty.").size(14));
        }
        for (i, r) in self.rows.iter().enumerate() {
            let name = if r.is_dir() {
                format!("{}/", r.name)
            } else {
                r.name.clone()
            };
            let size = if r.is_dir() { String::new() } else { human_size(r.size) };
            let mut line = row![text(name).width(Length::Fill), text(size).size(13)].spacing(12);
            if advanced {
                let h = r.hash.as_deref().map_or(String::new(), |h| h.chars().take(8).collect());
                let n = r.node.map_or(String::new(), |n| format!("#{}", n.0));
                line = line.push(text(format!("{n} {h}")).size(12));
            }
            let style = if self.selected == Some(i) {
                button::primary
            } else {
                button::text
            };
            col = col.push(
                button(line)
                    .width(Length::Fill)
                    .style(style)
                    .on_press(Message::Select(i)),
            );
        }
        scrollable(col).height(Length::Fill).into()
    }

    fn hits_view<'a>(&'a self, hits: &'a [Hit]) -> Element<'a, Message> {
        let mut col = column![row![
            text("Search results").size(16).width(Length::Fill),
            button("Back to folder").on_press(Message::ClearSearch)
        ]
        .align_y(Alignment::Center)]
        .spacing(6)
        .padding(8);
        if hits.is_empty() {
            col = col.push(text("No matches. Use \"Index this folder\" first so its files can be searched.").size(14));
        }
        for h in hits {
            let line = row![text(format!("{:.0}%", h.score * 100.0)).width(48), text(h.path.clone())].spacing(8);
            col = col.push(
                button(line)
                    .width(Length::Fill)
                    .style(button::text)
                    .on_press(Message::GoTo(PathBuf::from(&h.path))),
            );
        }
        scrollable(col).height(Length::Fill).into()
    }

    fn timeline_view(&self) -> Element<'_, Message> {
        let mode = self.settings.ui.mode;
        let t = &self.timeline;
        let mut bar = row![
            text("History").size(14),
            slider(0.0..=1.0, t.fraction(), Message::Scrub)
                .step(0.001)
                .width(Length::Fill),
            text(t.label(now_ms())).size(14).width(110),
        ]
        .spacing(12)
        .align_y(Alignment::Center);
        if visible(mode, Feature::Replay) {
            let label = if self.motion_on() { "Replay" } else { "Jump to start" };
            bar = bar.push(button(label).on_press_maybe((t.span() > 0).then_some(Message::Replay)));
        }
        container(bar).padding(10).into()
    }

    fn event_log_view(&self) -> Element<'_, Message> {
        let mut col =
            column![text(format!("Event log ({} events), newest first", self.event_count)).size(13)].spacing(2);
        for e in &self.events {
            col = col.push(text(e.clone()).size(12));
        }
        container(scrollable(col)).padding(10).height(150).into()
    }

    fn status_bar(&self) -> Element<'_, Message> {
        let busy = if self.loading { "  (working...)" } else { "" };
        container(text(format!("{}{busy}", self.status)).size(13))
            .padding([6, 12])
            .into()
    }

    fn settings_view(&self) -> Element<'_, Message> {
        let s = &self.settings;
        let mode_btn = |label: &'static str, m: UserMode| {
            let style = if s.ui.mode == m {
                button::primary
            } else {
                button::secondary
            };
            button(label).style(style).on_press(Message::SetMode(m))
        };
        let toggle = |label: &'static str, on: bool, flag: Flag| {
            toggler(on).label(label).on_toggle(move |v| Message::Toggle(flag, v))
        };
        let accent_ok = Accent::parse(&self.accent_input).is_ok();
        let hint = if accent_ok {
            "Used only for buttons, sliders and toggles."
        } else {
            "Use #rrggbb, for example #7c9cff."
        };
        let motion_note = if self.system_reduced && s.ui.motion.follow_system {
            "Your system asks for reduced motion, so animations are off."
        } else {
            "Replay animates the timeline. With reduced motion it jumps instead."
        };
        let col = column![
            text("Experience").size(18),
            row![mode_btn("Beginner", UserMode::Beginner), mode_btn("Intermediate", UserMode::Intermediate), mode_btn("Advanced", UserMode::Advanced)].spacing(8),
            text("Beginner shows folders, search and preview. Intermediate adds history and tags. Advanced adds node ids, hashes and the event log.").size(13),
            rule::horizontal(1),
            text("Appearance").size(18),
            row![text("Accent colour"), text_input("#7c9cff", &self.accent_input).on_input(Message::AccentInput).width(120)]
                .spacing(12)
                .align_y(Alignment::Center),
            text(hint).size(13),
            toggle("Reduce motion", s.ui.motion.reduce_motion, Flag::ReduceMotion),
            toggle("Follow the system's reduce-motion setting", s.ui.motion.follow_system, Flag::FollowSystem),
            text(motion_note).size(13),
            rule::horizontal(1),
            text("Files").size(18),
            toggle("Open archives as folders", s.files.archive_as_folder, Flag::ArchiveFolder),
            toggle("Show hidden files", s.files.show_hidden, Flag::ShowHidden),
            rule::horizontal(1),
            text("Intelligence and safety").size(18),
            toggle("Semantic search", s.semantic.enabled, Flag::Semantic),
            toggle("Automatic tags", s.semantic.auto_tag, Flag::AutoTag),
            toggle("Sandbox previews (turning this off runs untrusted files unisolated)", s.security.sandbox_previews, Flag::Sandbox),
            toggle("Phones and devices", s.devices.enabled, Flag::Devices),
        ]
        .spacing(12)
        .padding(24)
        .max_width(760);
        scrollable(col).height(Length::Fill).into()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn app() -> (tempfile::TempDir, App) {
        let d = tempfile::tempdir().unwrap();
        let cfg = Config {
            data: d.path().join("data"),
            start: d.path().to_path_buf(),
            helper_exe: PathBuf::from("/nonexistent"),
        };
        let (app, _task) = App::boot(cfg);
        (d, app)
    }

    #[test]
    fn boots_with_a_bad_data_dir_into_an_error_screen_not_a_crash() {
        let cfg = Config {
            data: PathBuf::from("/proc/aether-cannot-exist-here"),
            start: PathBuf::from("/"),
            helper_exe: PathBuf::from("/nonexistent"),
        };
        let (app, _task) = App::boot(cfg);
        assert!(app.fatal.is_some() && app.backend.is_none());
    }

    #[test]
    fn invalid_accent_is_ignored_until_it_parses() {
        let (_d, mut a) = app();
        let before = a.settings.ui.accent.clone();
        let _ = a.update(Message::AccentInput("#12".into()));
        assert_eq!(a.settings.ui.accent, before, "half-typed colour must not apply");
        assert_eq!(a.accent_input, "#12", "but the text box keeps what was typed");
        let _ = a.update(Message::AccentInput("#ff8800".into()));
        assert_eq!(a.settings.ui.accent.rgb(), [255, 136, 0]);
    }

    #[test]
    fn toggles_and_mode_update_settings() {
        let (_d, mut a) = app();
        let _ = a.update(Message::Toggle(Flag::ReduceMotion, true));
        let _ = a.update(Message::Toggle(Flag::ArchiveFolder, false));
        let _ = a.update(Message::Toggle(Flag::Sandbox, false));
        let _ = a.update(Message::SetMode(UserMode::Advanced));
        let s = &a.settings;
        assert!(s.ui.motion.reduce_motion && !s.files.archive_as_folder && !s.security.sandbox_previews);
        assert_eq!(s.ui.mode, UserMode::Advanced);
        assert!(!a.motion_on(), "reduce motion wins over the master switch");
    }

    #[test]
    fn scrubbing_moves_the_timeline_and_navigating_returns_to_now() {
        let (_d, mut a) = app();
        a.timeline = Timeline::new(1_000, 2_000);
        let _ = a.update(Message::Scrub(0.5));
        assert_eq!(a.at(), Some(1_500));
        let _ = a.update(Message::GoTo(
            a.rows.first().map_or(PathBuf::from("/x/y"), |r| r.path.clone()),
        ));
        assert_eq!(a.at(), None, "navigation leaves history mode");
    }

    #[test]
    fn stale_listing_results_are_dropped() {
        let (_d, mut a) = app();
        a.list_seq = 5;
        let stale = Listing {
            rows: vec![],
            bounds: None,
            events: vec![],
            event_count: 99,
        };
        let _ = a.update(Message::Listed(4, Ok(stale)));
        assert_eq!(a.event_count, 0);
    }
}
