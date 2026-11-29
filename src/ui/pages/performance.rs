//! Performance page: polling rate, CPI stages and sensor tuning.

use std::cell::Cell;
use std::rc::Rc;

use gtk::prelude::*;
use libadwaita::prelude::*;

use crate::app::{self, AppState, SharedState};
use crate::i18n::t;
use crate::protocol::{
    quantize_cpi, DownshiftMode, SmoothingMode, CPI_MAX, CPI_MIN, POLLING_RATES,
};
use crate::ui::pages::format_lod;
use crate::ui::widgets;
use crate::ui::UiHandles;

pub struct PerformancePage {
    pub root: libadwaita::PreferencesPage,
    syncing: Rc<Cell<bool>>,
    glass_mode_now: Rc<Cell<Option<bool>>>,
    polling_combo: libadwaita::ComboRow,
    polling_model_ready: Rc<Cell<bool>>,
    active_stage_combo: libadwaita::ComboRow,
    stage_count_combo: libadwaita::ComboRow,
    stage_rows: Vec<(libadwaita::ActionRow, gtk::Label)>,
    lod_combo: libadwaita::ComboRow,
    glass_switch: libadwaita::SwitchRow,
    angle_snapping_switch: libadwaita::SwitchRow,
    motion_sync_switch: libadwaita::SwitchRow,
    slamclick_switch: libadwaita::SwitchRow,
    force_fps_switch: libadwaita::SwitchRow,
    jitter_switch: libadwaita::SwitchRow,
    smoothing_combo: libadwaita::ComboRow,
    downshift_combo: libadwaita::ComboRow,
    angle_spin: libadwaita::SpinRow,
}

impl PerformancePage {
    pub fn build(_state: &SharedState, syncing: Rc<Cell<bool>>) -> Self {
        let page = libadwaita::PreferencesPage::new();

        // ---- polling rate ----------------------------------------------
        let polling_group = widgets::preferences_group("perf.polling");
        polling_group.set_description(Some(t("perf.polling_desc")));
        let polling_combo = widgets::combo_row("perf.polling", None);

        {
            let syncing = syncing.clone();
            polling_combo.connect_selected_notify(move |combo| {
                if syncing.get() {
                    return;
                }
                let index = combo.selected() as usize;
                if let Some((hz, _)) = POLLING_RATES.get(index) {
                    let hz = *hz;
                    app::with_state(|state| {
                        if state.draft.polling_hz != hz {
                            state.draft.polling_hz = hz;
                            state.draft_changed();
                        }
                    });
                    crate::ui::refresh();
                }
            });
        }
        polling_group.add(&polling_combo);
        page.add(&polling_group);

        // ---- CPI stages -------------------------------------------------
        let cpi_group = widgets::preferences_group("perf.cpi");
        cpi_group.set_description(Some(t("perf.cpi_desc")));

        let stage_labels: Vec<String> = (1..=4)
            .map(|index| crate::i18n::tf("perf.stage_n", &[("n", &index.to_string())]))
            .collect();
        let stage_label_refs: Vec<&str> = stage_labels.iter().map(String::as_str).collect();

        let active_stage_combo = widgets::combo_row("perf.active_stage", None);
        active_stage_combo.set_model(Some(&gtk::StringList::new(&stage_label_refs)));
        let stage_count_labels = ["1", "2", "3", "4"];
        let stage_count_combo = widgets::combo_row("perf.stage_count", None);
        stage_count_combo.set_model(Some(&gtk::StringList::new(&stage_count_labels)));

        {
            let syncing = syncing.clone();
            active_stage_combo.connect_selected_notify(move |combo| {
                if syncing.get() {
                    return;
                }
                let index = combo.selected() as u8;
                app::with_state(|state| {
                    if state.draft.active_cpi_stage != index {
                        state.draft.active_cpi_stage = index;
                        if state.draft.cpi_stage_count < index + 1 {
                            state.draft.cpi_stage_count = index + 1;
                        }
                        state.draft_changed();
                    }
                });
                crate::ui::refresh();
            });
        }
        {
            let syncing = syncing.clone();
            stage_count_combo.connect_selected_notify(move |combo| {
                if syncing.get() {
                    return;
                }
                let count = (combo.selected() + 1) as u8;
                app::with_state(|state| {
                    if state.draft.cpi_stage_count != count {
                        state.draft.cpi_stage_count = count;
                        if state.draft.active_cpi_stage >= count {
                            state.draft.active_cpi_stage = count - 1;
                        }
                        state.draft_changed();
                    }
                });
                crate::ui::refresh();
            });
        }
        cpi_group.add(&active_stage_combo);
        cpi_group.add(&stage_count_combo);

        let mut stage_rows: Vec<(libadwaita::ActionRow, gtk::Label)> = Vec::new();
        for (index, stage_label) in stage_labels.iter().enumerate() {
            let row = libadwaita::ActionRow::builder().title(stage_label).build();
            let active_chip = widgets::chip(t("perf.active_stage"));
            active_chip.add_css_class("accent");
            active_chip.set_visible(false);
            row.add_suffix(&active_chip);
            let edit_button = gtk::Button::builder()
                .icon_name("document-edit-symbolic")
                .tooltip_text(t("perf.edit_stage"))
                .css_classes(["flat"])
                .build();
            edit_button.connect_clicked(move |_| open_stage_dialog(index));
            row.add_suffix(&edit_button);
            row.set_activatable(true);
            row.connect_activated(move |_| open_stage_dialog(index));
            cpi_group.add(&row);
            stage_rows.push((row, active_chip));
        }
        page.add(&cpi_group);

        // ---- sensor ------------------------------------------------------
        let sensor_group = widgets::preferences_group("perf.sensor");
        let lod_combo = widgets::combo_row("perf.lod", Some("perf.lod_desc"));
        {
            let syncing = syncing.clone();
            lod_combo.connect_selected_notify(move |combo| {
                if syncing.get() {
                    return;
                }
                let index = combo.selected();
                app::with_state(|state| {
                    let code = if state.draft.glass_mode {
                        [1u8, 2u8].get(index as usize).copied()
                    } else {
                        Some(index.min(10) as u8)
                    };
                    if let Some(code) = code {
                        if state.draft.lod != code {
                            state.draft.lod = code;
                            state.draft_changed();
                        }
                    }
                });
                crate::ui::refresh();
            });
        }
        sensor_group.add(&lod_combo);

        let glass_switch = libadwaita::SwitchRow::builder()
            .title(t("perf.glass_mode"))
            .subtitle(t("perf.glass_mode_desc"))
            .build();
        {
            let syncing = syncing.clone();
            glass_switch.connect_active_notify(move |row| {
                if syncing.get() {
                    return;
                }
                let active = row.is_active();
                app::with_state(|state| {
                    state.draft.glass_mode = active;
                    if active {
                        if !matches!(state.draft.lod, 1 | 2) {
                            state.draft.lod = 1;
                        }
                    } else if state.draft.lod > 10 {
                        state.draft.lod = 3;
                    }
                    state.draft_changed();
                });
                crate::ui::refresh();
            });
        }
        sensor_group.add(&glass_switch);

        let angle_snapping_switch = switch_row(
            "perf.angle_snapping",
            None,
            false,
            &syncing,
            |state, value| {
                state.draft.angle_snapping = value;
            },
        );
        sensor_group.add(&angle_snapping_switch);
        let motion_sync_switch =
            switch_row("perf.motion_sync", None, false, &syncing, |state, value| {
                state.draft.motion_sync = value;
            });
        sensor_group.add(&motion_sync_switch);
        let slamclick_switch =
            switch_row("perf.slamclick", None, true, &syncing, |state, value| {
                state.draft.slamclick_filter = value;
            });
        sensor_group.add(&slamclick_switch);
        let force_fps_switch = switch_row(
            "perf.force_max_fps",
            None,
            false,
            &syncing,
            |state, value| {
                state.draft.force_max_fps = value;
            },
        );
        sensor_group.add(&force_fps_switch);
        let jitter_switch = switch_row("perf.jitter", None, false, &syncing, |state, value| {
            state.draft.motion_jitter_filter = value;
        });
        sensor_group.add(&jitter_switch);

        let smoothing_combo = widgets::combo_row("perf.smoothing", Some("perf.smoothing_desc"));
        smoothing_combo.set_model(Some(&gtk::StringList::new(&[
            t("smoothing.ripple_off"),
            t("smoothing.ripple_on"),
            t("smoothing.force_off"),
        ])));
        {
            let syncing = syncing.clone();
            smoothing_combo.connect_selected_notify(move |combo| {
                if syncing.get() {
                    return;
                }
                let mode = match combo.selected() {
                    0 => SmoothingMode::RippleOff,
                    1 => SmoothingMode::RippleOn,
                    _ => SmoothingMode::ForceOff,
                };
                app::with_state(|state| {
                    if state.draft.smoothing != mode {
                        state.draft.smoothing = mode;
                        state.draft_changed();
                    }
                });
                crate::ui::refresh();
            });
        }
        sensor_group.add(&smoothing_combo);

        let downshift_combo = widgets::combo_row("perf.downshift", Some("perf.downshift_desc"));
        downshift_combo.set_model(Some(&gtk::StringList::new(&[
            t("downshift.default"),
            t("downshift.medium"),
            t("downshift.force_off"),
            t("downshift.light"),
        ])));
        {
            let syncing = syncing.clone();
            downshift_combo.connect_selected_notify(move |combo| {
                if syncing.get() {
                    return;
                }
                let mode = match combo.selected() {
                    0 => DownshiftMode::Default,
                    1 => DownshiftMode::Medium,
                    2 => DownshiftMode::ForceOff,
                    _ => DownshiftMode::Light,
                };
                app::with_state(|state| {
                    if state.draft.cpi_downshift != mode {
                        state.draft.cpi_downshift = mode;
                        state.draft_changed();
                    }
                });
                crate::ui::refresh();
            });
        }
        sensor_group.add(&downshift_combo);

        let angle_adjustment = gtk::Adjustment::new(0.0, -127.0, 127.0, 1.0, 5.0, 0.0);
        let angle_spin = libadwaita::SpinRow::builder()
            .title(t("perf.angle_tuning"))
            .subtitle(t("perf.angle_tuning_desc"))
            .adjustment(&angle_adjustment)
            .digits(0)
            .numeric(true)
            .build();
        {
            let syncing = syncing.clone();
            angle_spin.connect_value_notify(move |row| {
                if syncing.get() {
                    return;
                }
                let value = row.value().round().clamp(-127.0, 127.0) as i8;
                app::with_state(|state| {
                    if state.draft.sensor_angle_deg != value {
                        state.draft.sensor_angle_deg = value;
                        state.draft_changed();
                    }
                });
                crate::ui::refresh();
            });
        }
        sensor_group.add(&angle_spin);
        page.add(&sensor_group);

        Self {
            root: page,
            syncing,
            glass_mode_now: Rc::new(Cell::new(None)),
            polling_combo,
            polling_model_ready: Rc::new(Cell::new(false)),
            active_stage_combo,
            stage_count_combo,
            stage_rows,
            lod_combo,
            glass_switch,
            angle_snapping_switch,
            motion_sync_switch,
            slamclick_switch,
            force_fps_switch,
            jitter_switch,
            smoothing_combo,
            downshift_combo,
            angle_spin,
        }
    }

    /// Development-only hook used by the scripted UI interaction test.
    pub fn debug_select_polling(&self, index: u32) -> bool {
        if !self.polling_model_ready.get() {
            return false;
        }
        self.polling_combo.set_selected(index);
        true
    }

    pub fn refresh(&self, _ui: &Rc<UiHandles>, state: &AppState) {
        let config = &state.draft;
        crate::ui::without_signals(&self.syncing, || {
            let polling_index = POLLING_RATES
                .iter()
                .position(|(hz, _)| *hz == config.polling_hz)
                .unwrap_or(6);
            // The combo lives in a GtkStack and is measured with zero width while
            // the page is hidden. Build its model on the first refresh where the
            // row actually has a width, then never rebuild it again: rebuilding
            // the model on every state change would close an open popover and
            // make the rate impossible to change while hardware events arrive.
            if !self.polling_model_ready.get() && self.polling_combo.width() > 0 {
                let polling_items: Vec<String> = POLLING_RATES
                    .iter()
                    .map(|(hz, _)| polling_label(*hz))
                    .collect();
                let polling_refs: Vec<&str> = polling_items.iter().map(String::as_str).collect();
                self.polling_combo
                    .set_model(Some(&gtk::StringList::new(&polling_refs)));
                self.polling_model_ready.set(true);
            }
            if self.polling_model_ready.get() {
                self.polling_combo.set_selected(polling_index as u32);
            }

            self.active_stage_combo
                .set_selected(config.active_cpi_stage.min(3) as u32);
            self.stage_count_combo
                .set_selected((config.cpi_stage_count.clamp(1, 4) - 1) as u32);

            for (index, (row, active_chip)) in self.stage_rows.iter().enumerate() {
                let cpi_stage = config.cpi_stages[index];
                row.set_subtitle(&format!(
                    "{} CPI",
                    crate::ui::pages::format_cpi_stage(&cpi_stage)
                ));
                active_chip.set_visible(index as u8 == config.active_cpi_stage);
                row.set_opacity(if (index as u8) < config.cpi_stage_count.max(1) {
                    1.0
                } else {
                    0.55
                });
            }

            // Rebuild the LOD model only when the mode changed, otherwise the
            // user's open popover would be disturbed on every refresh.
            if self.glass_mode_now.get() != Some(config.glass_mode) {
                self.glass_mode_now.set(Some(config.glass_mode));
                let items: Vec<String> = if config.glass_mode {
                    vec!["1.0 mm".into(), "2.0 mm".into()]
                } else {
                    (0..=10)
                        .map(|code| format!("{:.1} mm", (7 + code) as f32 / 10.0))
                        .collect()
                };
                let refs: Vec<&str> = items.iter().map(String::as_str).collect();
                self.lod_combo.set_model(Some(&gtk::StringList::new(&refs)));
            }
            let lod_index = if config.glass_mode {
                match config.lod {
                    1 => 0,
                    2 => 1,
                    _ => 0,
                }
            } else {
                config.lod.min(10) as u32
            };
            self.lod_combo.set_selected(lod_index);
            self.glass_switch.set_active(config.glass_mode);
            self.angle_snapping_switch.set_active(config.angle_snapping);
            self.motion_sync_switch.set_active(config.motion_sync);
            self.slamclick_switch.set_active(config.slamclick_filter);
            self.force_fps_switch.set_active(config.force_max_fps);
            self.jitter_switch.set_active(config.motion_jitter_filter);
            self.smoothing_combo.set_selected(match config.smoothing {
                SmoothingMode::RippleOff => 0,
                SmoothingMode::RippleOn => 1,
                SmoothingMode::ForceOff => 2,
            });
            self.downshift_combo
                .set_selected(match config.cpi_downshift {
                    DownshiftMode::Default => 0,
                    DownshiftMode::Medium => 1,
                    DownshiftMode::ForceOff => 2,
                    DownshiftMode::Light => 3,
                });
            self.angle_spin.set_value(config.sensor_angle_deg as f64);
            let _ = format_lod(config);
        });
    }
}

fn switch_row(
    title_key: &str,
    subtitle_key: Option<&str>,
    initial: bool,
    syncing: &Rc<Cell<bool>>,
    apply: fn(&mut AppState, bool),
) -> libadwaita::SwitchRow {
    let row = libadwaita::SwitchRow::builder()
        .title(t(title_key))
        .active(initial)
        .build();
    if let Some(subtitle_key) = subtitle_key {
        row.set_subtitle(t(subtitle_key));
    }
    let syncing = syncing.clone();
    row.connect_active_notify(move |row| {
        if syncing.get() {
            return;
        }
        let value = row.is_active();
        app::with_state(|state| {
            apply(state, value);
            state.draft_changed();
        });
        crate::ui::refresh();
    });
    row
}

fn open_stage_dialog(index: usize) {
    let Some(window) = crate::ui::main_window() else {
        return;
    };
    let title = crate::i18n::tf("perf.stage_n", &[("n", &(index + 1).to_string())]);
    let (dialog, toolbar_view) = widgets::simple_dialog(&window, &title, 480);

    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(18)
        .margin_bottom(18)
        .margin_start(18)
        .margin_end(18)
        .build();
    let hint = gtk::Label::builder()
        .label(t("perf.stage_dialog_hint"))
        .wrap(true)
        .xalign(0.0)
        .css_classes(["dim-label", "caption"])
        .build();
    let group = libadwaita::PreferencesGroup::new();

    let initial = crate::ui::with_state(|state| state.draft.cpi_stages[index]);
    let x_adjustment = gtk::Adjustment::new(
        initial.cpi_x as f64,
        CPI_MIN as f64,
        CPI_MAX as f64,
        10.0,
        100.0,
        0.0,
    );
    let x_spin = libadwaita::SpinRow::builder()
        .title(t("perf.cpi_x"))
        .adjustment(&x_adjustment)
        .digits(0)
        .numeric(true)
        .build();
    let split_row = libadwaita::SwitchRow::builder()
        .title(t("perf.split_xy"))
        .active(initial.is_split())
        .build();
    let y_adjustment = gtk::Adjustment::new(
        initial.effective_y() as f64,
        CPI_MIN as f64,
        CPI_MAX as f64,
        10.0,
        100.0,
        0.0,
    );
    let y_spin = libadwaita::SpinRow::builder()
        .title(t("perf.cpi_y"))
        .adjustment(&y_adjustment)
        .digits(0)
        .numeric(true)
        .build();
    y_spin.set_sensitive(initial.is_split());
    group.add(&x_spin);
    group.add(&split_row);
    group.add(&y_spin);
    content.append(&hint);
    content.append(&group);
    toolbar_view.set_content(Some(&content));

    {
        let y_spin = y_spin.clone();
        x_spin.connect_value_notify(move |row| {
            let value = quantize_cpi(row.value().round().clamp(10.0, 30000.0) as u16);
            crate::ui::with_state_mut(|state| {
                let stage = &mut state.draft.cpi_stages[index];
                stage.cpi_x = value;
                if stage.cpi_y.is_some() {
                    let y = stage.cpi_y.unwrap_or(value);
                    stage.cpi_y = Some(quantize_cpi(y));
                }
                state.draft_changed();
            });
            if row.value().round() as u16 != value {
                row.set_value(value as f64);
            }
            let _ = &y_spin;
            crate::ui::refresh();
        });
    }
    {
        let y_spin = y_spin.clone();
        split_row.connect_active_notify(move |row| {
            let active = row.is_active();
            let x = crate::ui::with_state(|state| state.draft.cpi_stages[index].cpi_x);
            crate::ui::with_state_mut(|state| {
                let stage = &mut state.draft.cpi_stages[index];
                stage.cpi_y = if active { Some(x) } else { None };
                state.draft_changed();
            });
            y_spin.set_sensitive(active);
            if active {
                y_spin.set_value(x as f64);
            }
            crate::ui::refresh();
        });
    }
    {
        y_spin.connect_value_notify(move |row| {
            let value = quantize_cpi(row.value().round().clamp(10.0, 30000.0) as u16);
            crate::ui::with_state_mut(|state| {
                state.draft.cpi_stages[index].cpi_y = Some(value);
                state.draft_changed();
            });
            if row.value().round() as u16 != value {
                row.set_value(value as f64);
            }
            crate::ui::refresh();
        });
    }

    dialog.present();
}

/// Compact label for the polling-rate combo (`8 kHz` instead of `8000 Hz`, so it
/// always fits next to the row title and subtitle).
fn polling_label(hz: u32) -> String {
    if hz >= 1000 {
        format!("{} kHz", hz / 1000)
    } else {
        format!("{hz} Hz")
    }
}
