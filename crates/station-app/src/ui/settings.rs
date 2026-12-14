//! Settings drawer — port of SettingsDrawer.vue. Edits a draft of the
//! config; nothing applies until Save (which rebuilds the engine).

use iced::widget::{
    button, checkbox, column, container, pick_list, row, scrollable, text, text_input, Space,
};
use iced::{Alignment, Element, Length, Task};

use super::{blocking, App, Message};
use crate::engine::commands;
use crate::model::Config;
use crate::theme;

#[derive(Debug, Clone)]
pub enum Msg {
    Close,
    Mode(String),
    Station(String),
    Slug(String),
    Token(String),
    Save(String),
    Replays(String),
    Dir(String),
    Idle(String),
    Poll(String),
    HubPort(String),
    DryRun(bool),
    AutoReport(bool),
    PickSave,
    PickReplays,
    PickDir,
    Picked(PickTarget, Option<String>),
    Autostart(bool),
    AutostartDone(Result<bool, String>),
    DoSave,
    Saved(Result<(), String>),
    CheckUpdate,
    UpdateChecked(Result<Option<super::updater::Update>, String>),
    ApplyUpdate,
    UpdateApplied(Result<(), String>),
    RestartNow,
    ForgetTag(String),
    TagForgotten(Result<(), String>),
    LiveReader(bool),
    OverlayTag(String),
    OverlayShowRecord(bool),
    OverlayShowSet(bool),
    OverlayShowStats(bool),
    OverlayScale(String),
    CopyOverlayPath,
    OpenOverlay,
}

/// The "you" choice that means "guess from games played".
const OVERLAY_AUTO: &str = "Auto (whoever has played the most games)";
const OVERLAY_SCALES: [(&str, f64); 5] =
    [("75%", 0.75), ("100%", 1.0), ("125%", 1.25), ("150%", 1.5), ("200%", 2.0)];

fn scale_label(v: f64) -> String {
    OVERLAY_SCALES
        .iter()
        .find(|(_, x)| (x - v).abs() < 1e-6)
        .map(|(l, _)| l.to_string())
        .unwrap_or_else(|| format!("{}%", (v * 100.0).round()))
}

#[derive(Default)]
enum UpdateFlow {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available(super::updater::Update),
    Downloading(super::updater::Update),
    Staged,
    Failed(String),
}

#[derive(Debug, Clone, Copy)]
pub enum PickTarget {
    Save,
    Replays,
    Dir,
}

pub struct State {
    mode: String,
    station: String,
    slug: String,
    token: String,
    save: String,
    replays: String,
    dir: String,
    idle: String,
    poll: String,
    hub_port: String,
    dry_run: bool,
    auto_report: bool,
    autostart: bool,
    saving: bool,
    err: String,
    update: UpdateFlow,
    learned: Vec<(String, String)>,
    live_reader: bool,
    overlay_tag: String,
    overlay_show_record: bool,
    overlay_show_set: bool,
    overlay_show_stats: bool,
    overlay_scale: f64,
    overlay_tags: Vec<String>,
    overlay_path: String,
    overlay_preview: serde_json::Value,
    overlay_copied: bool,
}

impl State {
    fn overlay_prefs(&self) -> crate::engine::overlay::Prefs {
        crate::engine::overlay::Prefs {
            me: Some(self.overlay_tag.clone()).filter(|t| !t.is_empty()),
            show_record: self.overlay_show_record,
            show_set: self.overlay_show_set,
            show_stats: self.overlay_show_stats,
            scale: self.overlay_scale,
        }
    }

    fn refresh_preview(&mut self, engine: &crate::engine::EngineInner) {
        self.overlay_preview = engine.overlay_preview(&self.overlay_prefs());
    }
}

impl State {
    pub fn new(cfg: &Config, engine: &std::sync::Arc<crate::engine::EngineInner>) -> Self {
        let mut st = Self {
            mode: cfg.mode.clone(),
            station: cfg.station.to_string(),
            slug: cfg.slug.clone(),
            token: cfg.startgg_token.clone(),
            save: cfg.save.clone(),
            replays: cfg.replays.clone(),
            dir: cfg.dir.clone(),
            idle: cfg.idle.to_string(),
            poll: cfg.poll.to_string(),
            hub_port: cfg.hub_port.to_string(),
            dry_run: cfg.dry_run,
            auto_report: cfg.auto_report,
            autostart: commands::get_autostart().unwrap_or(false),
            saving: false,
            err: String::new(),
            update: UpdateFlow::Idle,
            learned: commands::learned_tags(engine),
            live_reader: cfg.live_reader,
            overlay_tag: cfg.overlay_tag.clone(),
            overlay_show_record: cfg.overlay_show_record,
            overlay_show_set: cfg.overlay_show_set,
            overlay_show_stats: cfg.overlay_show_stats,
            overlay_scale: if cfg.overlay_scale > 0.0 { cfg.overlay_scale } else { 1.0 },
            overlay_tags: engine.overlay_tag_options(),
            overlay_path: engine.overlay_path().to_string_lossy().into_owned(),
            overlay_preview: serde_json::Value::Null,
            overlay_copied: false,
        };
        st.refresh_preview(engine);
        st
    }
}

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    // Handled before the drawer borrow: a successful save closes the drawer
    // AND immediately refreshes Current Sets for an operator — the engine
    // rebuild is wake-driven now, but the panel's own 20s cycle would still
    // sit on stale (or stale-empty) bracket data for its full period. The
    // 300ms grace lets the hub finish rebuilding before the query lands.
    if let Msg::Saved(r) = msg {
        let Some(s) = app.settings.as_mut() else {
            return Task::none();
        };
        s.saving = false;
        match r {
            Ok(()) => {
                let was_operator = s.mode != "station";
                app.settings = None;
                if was_operator {
                    return Task::perform(
                        tokio::time::sleep(std::time::Duration::from_millis(300)),
                        |_| Message::SetsAutoRefresh,
                    );
                }
            }
            Err(e) => s.err = e,
        }
        return Task::none();
    }

    let Some(s) = app.settings.as_mut() else {
        return Task::none();
    };
    match msg {
        Msg::Close => {
            app.settings = None;
        }
        Msg::Mode(v) => s.mode = v,
        Msg::Station(v) => s.station = v,
        Msg::Slug(v) => s.slug = v,
        Msg::Token(v) => s.token = v,
        Msg::Save(v) => s.save = v,
        Msg::Replays(v) => s.replays = v,
        Msg::Dir(v) => s.dir = v,
        Msg::Idle(v) => s.idle = v,
        Msg::Poll(v) => s.poll = v,
        Msg::HubPort(v) => s.hub_port = v,
        Msg::DryRun(v) => s.dry_run = v,
        Msg::AutoReport(v) => s.auto_report = v,
        Msg::PickSave => {
            return Task::perform(
                async {
                    rfd::AsyncFileDialog::new()
                        .set_title("Choose Rivals2_StatsSaveSlot.sav")
                        .add_filter(".sav file", &["sav"])
                        .pick_file()
                        .await
                        .map(|f| f.path().to_string_lossy().into_owned())
                },
                |p| Message::Settings(Msg::Picked(PickTarget::Save, p)),
            );
        }
        Msg::PickReplays => {
            return Task::perform(
                async {
                    rfd::AsyncFileDialog::new()
                        .set_title("Choose folder")
                        .pick_folder()
                        .await
                        .map(|f| f.path().to_string_lossy().into_owned())
                },
                |p| Message::Settings(Msg::Picked(PickTarget::Replays, p)),
            );
        }
        Msg::PickDir => {
            return Task::perform(
                async {
                    rfd::AsyncFileDialog::new()
                        .set_title("Choose folder")
                        .pick_folder()
                        .await
                        .map(|f| f.path().to_string_lossy().into_owned())
                },
                |p| Message::Settings(Msg::Picked(PickTarget::Dir, p)),
            );
        }
        Msg::Picked(target, Some(path)) => match target {
            PickTarget::Save => s.save = path,
            PickTarget::Replays => s.replays = path,
            PickTarget::Dir => s.dir = path,
        },
        Msg::Picked(_, None) => {}
        Msg::Autostart(v) => {
            // Applied optimistically; reverted on failure (AutostartDone).
            s.autostart = v;
            return Task::perform(
                blocking(move || commands::set_autostart(v).map(|_| v)),
                |r| Message::Settings(Msg::AutostartDone(r)),
            );
        }
        Msg::AutostartDone(r) => {
            if let Err(e) = r {
                s.autostart = !s.autostart;
                s.err = e;
            }
        }
        Msg::DoSave => {
            s.saving = true;
            s.err.clear();
            let cfg = Config {
                mode: s.mode.clone(),
                station: s.station.trim().parse().unwrap_or(1),
                // Accept a full start.gg URL here too — saved as the bare
                // slug the API actually wants.
                slug: station_core::forwarder::normalize_slug(s.slug.trim()),
                startgg_token: s.token.trim().to_string(),
                save: s.save.trim().to_string(),
                replays: s.replays.trim().to_string(),
                dir: s.dir.trim().to_string(),
                idle: s
                    .idle
                    .trim()
                    .parse::<f64>()
                    .unwrap_or(420.0)
                    .clamp(30.0, 3600.0),
                poll: s.poll.trim().parse::<f64>().unwrap_or(2.0).clamp(0.5, 60.0),
                hub_port: s.hub_port.trim().parse().unwrap_or(8787),
                dry_run: s.dry_run,
                auto_report: s.auto_report,
                configured: true,
                overlay_tag: s.overlay_tag.trim().to_string(),
                overlay_show_record: s.overlay_show_record,
                overlay_show_set: s.overlay_show_set,
                overlay_show_stats: s.overlay_show_stats,
                overlay_scale: s.overlay_scale,
                live_reader: s.live_reader,
            };
            let engine = app.engine.clone();
            return Task::perform(
                blocking(move || commands::save_config(&engine, cfg).map(|_| ())),
                |r| Message::Settings(Msg::Saved(r)),
            );
        }
        // Saved is handled above, before the drawer borrow.
        Msg::Saved(_) => unreachable!("handled before the match"),
        Msg::CheckUpdate => {
            s.update = UpdateFlow::Checking;
            return Task::perform(blocking(super::updater::check), |r| {
                Message::Settings(Msg::UpdateChecked(r))
            });
        }
        Msg::UpdateChecked(r) => {
            s.update = match r {
                Ok(Some(u)) => UpdateFlow::Available(u),
                Ok(None) => UpdateFlow::UpToDate,
                Err(e) => UpdateFlow::Failed(e),
            };
        }
        Msg::ApplyUpdate => {
            if let UpdateFlow::Available(u) = &s.update {
                let u = u.clone();
                s.update = UpdateFlow::Downloading(u.clone());
                return Task::perform(blocking(move || super::updater::apply(&u)), |r| {
                    Message::Settings(Msg::UpdateApplied(r))
                });
            }
        }
        Msg::UpdateApplied(r) => {
            s.update = match r {
                Ok(()) => UpdateFlow::Staged,
                Err(e) => UpdateFlow::Failed(e),
            };
        }
        Msg::RestartNow => {
            if let Err(e) = super::updater::restart() {
                s.update = UpdateFlow::Failed(e);
            }
        }
        Msg::ForgetTag(tag) => {
            let engine = app.engine.clone();
            return Task::perform(
                blocking(move || commands::forget_learned_tag(&engine, &tag)),
                |r| Message::Settings(Msg::TagForgotten(r)),
            );
        }
        Msg::TagForgotten(r) => match r {
            Ok(()) => s.learned = commands::learned_tags(&app.engine),
            Err(e) => s.err = e,
        },
        Msg::LiveReader(v) => s.live_reader = v,
        Msg::OverlayTag(v) => {
            s.overlay_tag = if v == OVERLAY_AUTO { String::new() } else { v };
            s.refresh_preview(&app.engine);
        }
        Msg::OverlayShowRecord(v) => {
            s.overlay_show_record = v;
            s.refresh_preview(&app.engine);
        }
        Msg::OverlayShowSet(v) => {
            s.overlay_show_set = v;
            s.refresh_preview(&app.engine);
        }
        Msg::OverlayShowStats(v) => s.overlay_show_stats = v,
        Msg::OverlayScale(v) => {
            if let Some((_, x)) = OVERLAY_SCALES.iter().find(|(l, _)| *l == v) {
                s.overlay_scale = *x;
                s.refresh_preview(&app.engine);
            }
        }
        Msg::CopyOverlayPath => {
            s.overlay_copied = true;
            return iced::clipboard::write(s.overlay_path.clone());
        }
        Msg::OpenOverlay => {
            if let Err(e) = open::that(&s.overlay_path) {
                s.err = format!("could not open the overlay: {e}");
            }
        }
    }
    Task::none()
}

pub fn view<'a>(_app: &'a App, s: &'a State) -> Element<'a, Message> {
    let label = |t: &'static str| text(t).size(12).color(theme::TEXT_MUTED);
    let field = |l: &'static str, input: Element<'a, Message>| column![label(l), input].spacing(4);
    let ti = |placeholder: &'a str, value: &'a str, f: fn(String) -> Msg| {
        text_input(placeholder, value)
            .style(theme::input)
            .padding(8)
            .size(13)
            .on_input(move |v| Message::Settings(f(v)))
    };

    let is_station = s.mode != "operator";
    let is_operator = s.mode != "station";

    let mut col = column![row![
        text("Settings")
            .font(theme::FONT_DISPLAY)
            .size(18)
            .color(theme::TEXT_PRIMARY),
        Space::new().width(Length::Fill),
        button(text("✕").size(14))
            .style(theme::button_linkish)
            .on_press(Message::Settings(Msg::Close)),
    ]
    .align_y(Alignment::Center)]
    .spacing(12);

    col = col.push(field(
        "Mode",
        pick_list(
            vec![
                "station".to_string(),
                "operator".to_string(),
                "both".to_string(),
            ],
            Some(s.mode.clone()),
            |v| Message::Settings(Msg::Mode(v)),
        )
        .text_size(13)
        .padding([6, 10])
        .style(theme::pick_list_style)
        .menu_style(theme::pick_list_menu)
        .into(),
    ));

    if is_station {
        col = col.push(field(
            "Station number",
            ti("1", &s.station, Msg::Station).into(),
        ));
    }
    col = col.push(field(
        "start.gg event slug",
        ti("tournament/…/event/…", &s.slug, Msg::Slug).into(),
    ));
    if is_operator {
        col = col.push(field(
            "start.gg API token",
            text_input("", &s.token)
                .style(theme::input)
                .padding(8)
                .size(13)
                .secure(true)
                .on_input(|v| Message::Settings(Msg::Token(v)))
                .into(),
        ));
        col = col.push(field(
            "Hub port",
            ti("8787", &s.hub_port, Msg::HubPort).into(),
        ));
    }
    if is_station {
        let with_browse = |input: Element<'a, Message>, pick: Msg| {
            row![
                input,
                button(text("Browse").size(12))
                    .style(theme::button_surface)
                    .padding([7, 10])
                    .on_press(Message::Settings(pick))
            ]
            .spacing(6)
        };
        col = col.push(field(
            "Stats save (.sav)",
            with_browse(ti("auto-detect", &s.save, Msg::Save).into(), Msg::PickSave).into(),
        ));
        col = col.push(field(
            "Replays folder",
            with_browse(
                ti("auto-detect", &s.replays, Msg::Replays).into(),
                Msg::PickReplays,
            )
            .into(),
        ));
        col = col.push(field(
            "Output folder",
            with_browse(ti("auto", &s.dir, Msg::Dir).into(), Msg::PickDir).into(),
        ));
        col = col.push(
            row![
                field("Idle timeout (s)", ti("420", &s.idle, Msg::Idle).into()),
                field("Poll (s)", ti("2", &s.poll, Msg::Poll).into()),
            ]
            .spacing(10),
        );
        col = col.push(
            checkbox(s.live_reader)
                .label("Read results from the game while it runs")
                .text_size(13)
                .size(16)
                .on_toggle(|v| Message::Settings(Msg::LiveReader(v))),
        );
        col = col.push(
            text(
                "Online games' replays arrive late or never, so the opponent and set score can lag by minutes. With this on, the app reads both players and the result from the game's memory the moment a game ends, and can show the game in progress (percent, openings, neutral wins) on the stream overlay. Read-only: it never changes or injects anything into the game, and Rivals 2 has no anti-cheat today. Off: results come from the save and replays, as before.",
            )
            .size(11)
            .color(theme::TEXT_MUTED),
        );
        col = col.push(overlay_section(s));
    }

    if is_operator {
        col = col.push(
            checkbox(s.auto_report)
                .label("Report finished sets automatically")
                .text_size(13)
                .size(16)
                .on_toggle(|v| Message::Settings(Msg::AutoReport(v))),
        );
        if s.auto_report {
            col = col.push(
                text(
                    "Reported as soon as the set ends — but only sets that finished cleanly and whose winner is certain: an exact tag match, the loser's tag ruling them out, or both players' tags agreeing on who is who. A lone guess still waits for you. Got one wrong? Fix it with \"edit result\" on the row.",
                )
                .size(11)
                .color(theme::TEXT_MUTED),
            );
        }
    }

    col = col.push(
        checkbox(s.dry_run)
            .label("Dry-run (log what would be sent, send nothing)")
            .text_size(13)
            .size(16)
            .on_toggle(|v| Message::Settings(Msg::DryRun(v))),
    );
    col = col.push(
        checkbox(s.autostart)
            .label("Start with the system")
            .text_size(13)
            .size(16)
            .on_toggle(|v| Message::Settings(Msg::Autostart(v))),
    );

    if is_operator && !s.learned.is_empty() {
        let mut sec = column![label(
            "Learned tags (corrections remembered from Switch Players)"
        ),]
        .spacing(4);
        for (tag, gg) in &s.learned {
            let tag_c = tag.clone();
            sec = sec.push(
                row![
                    text(tag.clone())
                        .font(theme::FONT_BODY_BOLD)
                        .size(12)
                        .color(theme::TEXT_PRIMARY),
                    text("→").size(12).color(theme::TEXT_MUTED),
                    text(gg.clone()).size(12).color(theme::TEXT_PRIMARY),
                    Space::new().width(Length::Fill),
                    button(text("forget").size(11))
                        .style(theme::button_linkish)
                        .padding([2, 4])
                        .on_press(Message::Settings(Msg::ForgetTag(tag_c))),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            );
        }
        col = col.push(
            container(sec)
                .style(theme::panel)
                .padding(10)
                .width(Length::Fill),
        );
    }

    if !s.err.is_empty() {
        col = col.push(text(s.err.clone()).size(12).color(theme::TEXT_FAILURE));
    }

    let mut save = button(
        text(if s.saving { "Saving…" } else { "Save" })
            .size(14)
            .width(Length::Fill)
            .align_x(Alignment::Center),
    )
    .style(theme::button_primary_rich)
    .padding([9, 0])
    .width(Length::Fill);
    if !s.saving {
        save = save.on_press(Message::Settings(Msg::DoSave));
    }
    col = col.push(save);

    // ---- updates -------------------------------------------------------------
    let mut update_row = row![text(format!("v{}", env!("CARGO_PKG_VERSION")))
        .size(11)
        .color(theme::TEXT_MUTED)]
    .spacing(10)
    .align_y(Alignment::Center);
    match &s.update {
        UpdateFlow::Idle => {
            update_row = update_row.push(
                button(text("Check for updates").size(11))
                    .style(theme::button_linkish)
                    .padding([2, 4])
                    .on_press(Message::Settings(Msg::CheckUpdate)),
            );
        }
        UpdateFlow::Checking => {
            update_row = update_row.push(text("checking…").size(11).color(theme::TEXT_MUTED));
        }
        UpdateFlow::UpToDate => {
            update_row = update_row.push(text("up to date").size(11).color(theme::TEXT_SUCCESS));
        }
        UpdateFlow::Available(u) => {
            update_row = update_row.push(
                button(text(format!("Update to v{}", u.version)).size(11))
                    .style(theme::button_primary_rich)
                    .padding([3, 10])
                    .on_press(Message::Settings(Msg::ApplyUpdate)),
            );
        }
        UpdateFlow::Downloading(u) => {
            update_row = update_row.push(
                text(format!("downloading v{}…", u.version))
                    .size(11)
                    .color(theme::TEXT_MUTED),
            );
        }
        UpdateFlow::Staged => {
            update_row = update_row.push(
                button(text("Restart to finish update").size(11))
                    .style(theme::button_primary_rich)
                    .padding([3, 10])
                    .on_press(Message::Settings(Msg::RestartNow)),
            );
        }
        UpdateFlow::Failed(e) => {
            update_row = update_row.push(text(e.clone()).size(11).color(theme::TEXT_FAILURE));
        }
    }
    col = col.push(update_row);

    // Right padding leaves room for the scrollbar so fields don't run under
    // it (or past the panel edge).
    let panel = container(
        scrollable(col.padding(iced::Padding {
            top: 0.0,
            right: 16.0,
            bottom: 0.0,
            left: 2.0,
        }))
        .height(Length::Fill),
    )
    .style(theme::drawer)
    .padding(18)
    .width(Length::Fixed(440.0))
    .height(Length::Fill);

    container(row![Space::new().width(Length::Fill), panel])
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

/// Stream overlay: whose record it shows, which lines, its size, where the
/// file is for OBS, and a preview of what it shows right now.
fn overlay_section(s: &State) -> Element<'_, Message> {
    let label = |t: &'static str| text(t).size(12).color(theme::TEXT_MUTED);
    let mut options = vec![OVERLAY_AUTO.to_string()];
    options.extend(s.overlay_tags.iter().cloned());
    if !s.overlay_tag.is_empty() && !options.contains(&s.overlay_tag) {
        options.push(s.overlay_tag.clone());
    }
    let selected = if s.overlay_tag.is_empty() { OVERLAY_AUTO.to_string() } else { s.overlay_tag.clone() };
    let tag_pick = pick_list(options, Some(selected), |v| Message::Settings(Msg::OverlayTag(v)))
        .text_size(13)
        .padding([6, 10])
        .width(Length::Fill)
        .style(theme::pick_list_style)
        .menu_style(theme::pick_list_menu);
    let scale_pick = pick_list(
        OVERLAY_SCALES.iter().map(|(l, _)| l.to_string()).collect::<Vec<_>>(),
        Some(scale_label(s.overlay_scale)),
        |v| Message::Settings(Msg::OverlayScale(v)),
    )
    .text_size(13)
    .padding([6, 10])
    .style(theme::pick_list_style)
    .menu_style(theme::pick_list_menu);

    let mut sec = column![
        text("Stream overlay").font(theme::FONT_BODY_BOLD).size(13).color(theme::TEXT_PRIMARY),
        column![label("You (whose win/loss record it shows)"), tag_pick].spacing(4),
        row![
            column![
                checkbox(s.overlay_show_record)
                    .label("Win/loss record")
                    .text_size(13)
                    .size(16)
                    .on_toggle(|v| Message::Settings(Msg::OverlayShowRecord(v))),
                checkbox(s.overlay_show_set)
                    .label("Live set score")
                    .text_size(13)
                    .size(16)
                    .on_toggle(|v| Message::Settings(Msg::OverlayShowSet(v))),
                checkbox(s.overlay_show_stats && s.live_reader)
                    .label("In-game stats while a game is on")
                    .text_size(13)
                    .size(16)
                    .on_toggle_maybe(s.live_reader.then_some(|v| Message::Settings(Msg::OverlayShowStats(v)))),
            ]
            .spacing(6),
            Space::new().width(Length::Fill),
            column![label("Size"), scale_pick].spacing(4),
        ]
        .align_y(Alignment::Center),
        overlay_preview(&s.overlay_preview),
        column![
            label("In OBS: add a Browser source, tick Local file, choose this file, size it 1920×1080."),
            text(s.overlay_path.clone()).size(11).color(theme::TEXT_PRIMARY),
            row![
                button(text(if s.overlay_copied { "Copied" } else { "Copy path" }).size(12))
                    .style(theme::button_surface)
                    .padding([5, 10])
                    .on_press(Message::Settings(Msg::CopyOverlayPath)),
                button(text("Open in browser").size(12))
                    .style(theme::button_surface)
                    .padding([5, 10])
                    .on_press(Message::Settings(Msg::OpenOverlay)),
            ]
            .spacing(6),
        ]
        .spacing(4),
    ]
    .spacing(10);
    if s.overlay_tag.is_empty() {
        sec = sec.push(
            text("Auto can pick the wrong tag early in a session, before you've played more games than anyone else.")
                .size(11)
                .color(theme::TEXT_MUTED),
        );
    }
    container(sec).style(theme::panel).padding(10).width(Length::Fill).into()
}

/// A small copy of what the overlay page draws from `body`.
fn overlay_preview(body: &serde_json::Value) -> Element<'_, Message> {
    let k = |t: &'static str| text(t).size(10).color(theme::TEXT_MUTED);
    let pct = |w: i64, l: i64| if w + l > 0 { format!("{}%", (100 * w + (w + l) / 2) / (w + l)) } else { "-".into() };
    let n = body["sessionGames"].as_i64().unwrap_or(0);
    let disp = &body["display"];
    let mut col = column![container(
        row![
            k(if n == 1 { "GAME THIS SESSION" } else { "GAMES THIS SESSION" }),
            text(n.to_string()).font(theme::FONT_DISPLAY).size(22).color(theme::TEXT_PRIMARY),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    )
    .style(theme::panel_live)
    .padding([4, 10])]
    .spacing(4)
    .align_x(Alignment::End);
    let r = &body["record"];
    if disp["showRecord"].as_bool() != Some(false) && r.is_object() {
        let g = |f: &str| r[f].as_i64().unwrap_or(0);
        col = col.push(
            container(
                row![
                    k("GAMES"),
                    text(format!("{}-{}", g("gameWins"), g("gameLosses"))).size(12).color(theme::TEXT_PRIMARY),
                    text(pct(g("gameWins"), g("gameLosses"))).size(12).color(theme::ACCENT_HOVER),
                    k("SETS"),
                    text(format!("{}-{}", g("setWins"), g("setLosses"))).size(12).color(theme::TEXT_PRIMARY),
                    text(pct(g("setWins"), g("setLosses"))).size(12).color(theme::ACCENT_HOVER),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .style(theme::panel_live)
            .padding([3, 10]),
        );
    }
    let live = &body["live"]["players"];
    if disp["showSet"].as_bool() != Some(false) && live.as_array().is_some_and(|a| a.len() == 2) {
        let tag = |i: usize| live[i]["tag"].as_str().unwrap_or("?").to_string();
        let w = |i: usize| live[i]["wins"].as_i64().unwrap_or(0);
        col = col.push(
            container(
                row![
                    text("●").size(10).color(theme::TEXT_SUCCESS),
                    text(tag(0)).size(12).color(theme::TEXT_PRIMARY),
                    text(format!("{} - {}", w(0), w(1))).size(12).color(theme::ACCENT_HOVER),
                    text(tag(1)).size(12).color(theme::TEXT_PRIMARY),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .style(theme::panel_live)
            .padding([3, 10]),
        );
    }
    let whose = r["tag"].as_str().map(|t| format!("record shown for {t}")).unwrap_or_else(|| "no games yet".into());
    column![
        container(col).width(Length::Fill).align_x(Alignment::End).padding(8).style(theme::panel),
        text(format!("Preview, live data · {whose}")).size(10).color(theme::TEXT_MUTED),
    ]
    .spacing(2)
    .into()
}
