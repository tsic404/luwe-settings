//! LUWE settings center GTK 4 entry point.
//!
//! The host owns controller state and page models. `luwe-sdk-controls` renders
//! every control and delivers user intentions back with their bound revision;
//! services facts and writes go only through the `ServicesPort`.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use gtk4::accessible::{AccessibleExtManual, Property};
use gtk4::gio::prelude::ApplicationExtManual;
use gtk4::gio::File;
use gtk4::glib;
use gtk4::prelude::*;
use gtk4::{
    Application, ApplicationWindow, Box as GtkBox, CssProvider, HeaderBar, Label, Orientation,
    Picture, PolicyType, ScrolledWindow,
};
use luwe_sdk_controls::{
    AccessibilityPreferences, ActionId, Availability, BusinessStatus, Control, ControlModel,
    DisplayTokens, Theme, UserEvent, UserEventKind, View,
};

use luwe_settings::controller::{
    EffectiveAccessibilityPreferences, SamplePreview, SettingsController,
};
use luwe_settings::locale::SdkFormatter;
use luwe_settings::model::{button_control, PageId};
use luwe_settings::pages;
use luwe_settings::preferences::{
    FileStore, MemoryStore, PreferenceStore, SettingsPreferences, UnavailableStore,
};
use luwe_settings::presentation::{self, RowLayout, SettingRow};
use luwe_settings::services::{LiveServices, OfflineServices, ServicesPort};

const NARROW_WIDTH: i32 = 700;
const WIDE_WINDOW_WIDTH: i32 = 1100;
const WIDE_WINDOW_HEIGHT: i32 = 680;
const NARROW_WINDOW_WIDTH: i32 = 360;
const NARROW_WINDOW_HEIGHT: i32 = 620;
const PAGE_FOCUS_NAME: &str = "focus:page-heading";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct LaunchOptions {
    narrow: bool,
    self_check: bool,
    version: bool,
}

fn parse_launch_options(args: impl IntoIterator<Item = String>) -> Result<LaunchOptions, String> {
    let mut options = LaunchOptions::default();
    for arg in args {
        match arg.as_str() {
            "--narrow" => options.narrow = true,
            "--self-check" => options.self_check = true,
            "--version" => options.version = true,
            other => return Err(format!("未知参数：{other}")),
        }
    }
    Ok(options)
}

fn main() {
    let options = match parse_launch_options(std::env::args().skip(1)) {
        Ok(options) => options,
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(2);
        }
    };
    if options.version {
        println!("luwe-settings {}", luwe_settings::version());
        return;
    }
    if options.self_check {
        match self_check() {
            Ok(report) => println!("{report}"),
            Err(error) => {
                eprintln!("self-check failed: {error}");
                std::process::exit(1);
            }
        }
        return;
    }
    let app = Application::builder()
        .application_id("org.luwe.Settings")
        .build();
    app.connect_activate(move |application| build_window(application, options.narrow));
    let _ = app.run_with_args(&["luwe-settings"]);
}

fn build_window(application: &Application, force_narrow: bool) {
    let mut controller = build_controller();
    controller.set_narrow(force_narrow);
    let controller = Rc::new(RefCell::new(controller));

    install_shell_css();
    let window = ApplicationWindow::builder()
        .application(application)
        .title("设置")
        .default_width(if force_narrow {
            NARROW_WINDOW_WIDTH
        } else {
            WIDE_WINDOW_WIDTH
        })
        .default_height(if force_narrow {
            NARROW_WINDOW_HEIGHT
        } else {
            WIDE_WINDOW_HEIGHT
        })
        .build();

    let header = HeaderBar::new();
    header.set_show_title_buttons(true);
    let header_title = Label::new(Some("设置"));
    header_title.add_css_class("settings-window-title");
    header.set_title_widget(Some(&header_title));
    window.set_titlebar(Some(&header));

    let ui = Rc::new(RefCell::new(WindowUi::new()));
    {
        let borrowed = ui.borrow();
        window.set_child(Some(&borrowed.root));
    }
    ui.borrow_mut()
        .render(&controller.borrow(), &window, None, None);
    window.present();
    let window_for_focus = window.downgrade();
    glib::idle_add_local_once(move || {
        if let Some(window) = window_for_focus.upgrade() {
            focus_named(&window, PAGE_FOCUS_NAME);
        }
    });

    let tick_source: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
    let tick_source_for_close = Rc::clone(&tick_source);
    let controller_for_close = Rc::clone(&controller);
    window.connect_close_request(move |_| {
        let now_ms = luwe_services::util::monotonic_ns() / 1_000_000;
        controller_for_close.borrow_mut().close_window(now_ms);
        if let Some(source) = tick_source_for_close.borrow_mut().take() {
            source.remove();
        }
        glib::Propagation::Proceed
    });

    let controller_tick = Rc::clone(&controller);
    let ui_tick = Rc::clone(&ui);
    let window_tick = window.downgrade();
    let tick = glib::timeout_add_local(Duration::from_millis(100), move || {
        let Some(window_tick) = window_tick.upgrade() else {
            return glib::ControlFlow::Break;
        };
        let before_page = controller_tick.borrow().current_page();
        let before_categories = controller_tick.borrow().categories_open();

        let mut changed = false;
        let pending: Vec<UserEvent> = ui_tick.borrow().drain_events();
        if !pending.is_empty() {
            let mut state = controller_tick.borrow_mut();
            for event in pending {
                state.handle_event(event);
            }
            changed = true;
        }
        let now_ms = luwe_services::util::monotonic_ns() / 1_000_000;
        {
            let mut state = controller_tick.borrow_mut();
            if state.pump() {
                changed = true;
            }
            if state.tick_display(now_ms) {
                changed = true;
            }
            if state.tick_readback(now_ms) {
                changed = true;
            }
            let width = window_tick.width();
            let narrow_now = if force_narrow {
                true
            } else if width > 0 {
                width < NARROW_WIDTH
            } else {
                state.narrow_now()
            };
            if narrow_now != state.narrow_now() {
                if state.narrow_now() && !narrow_now {
                    state.close_categories();
                }
                state.set_narrow(narrow_now);
                changed = true;
            }
        }
        let after_page = controller_tick.borrow().current_page();
        let after_categories = controller_tick.borrow().categories_open();
        let pending_focus = if before_categories != after_categories {
            if after_categories {
                Some(format!("focus:action:nav:{}", after_page.id()))
            } else {
                Some(PAGE_FOCUS_NAME.to_string())
            }
        } else if before_page != after_page {
            Some(PAGE_FOCUS_NAME.to_string())
        } else {
            None
        };
        if changed {
            let focused_before = focused_name(window_tick.upcast_ref::<gtk4::Window>());
            ui_tick.borrow_mut().render(
                &controller_tick.borrow(),
                &window_tick,
                pending_focus.as_deref(),
                focused_before.as_deref(),
            );
        }
        glib::ControlFlow::Continue
    });
    *tick_source.borrow_mut() = Some(tick);
}

fn build_controller() -> SettingsController {
    let services: Box<dyn ServicesPort> = match LiveServices::connect() {
        Ok(live) => Box::new(live),
        Err(reason) => Box::new(OfflineServices::new(reason)),
    };
    let defaults: Box<dyn PreferenceStore> = match FileStore::open(config_path()) {
        Ok(store) => Box::new(store),
        Err(error) => {
            eprintln!("settings preferences unavailable: {error:?}");
            Box::new(UnavailableStore::new(error.to_string()))
        }
    };
    // The login-effective context belongs to the Session; this crate has no
    // formal Session client yet, so login-only preferences are presented as
    // unavailable instead of inventing a Settings-owned session snapshot.
    let preferences = SettingsPreferences::without_session(
        defaults,
        "缺少 Session 登录有效上下文接口，仅此登录偏好当前不可用",
    );
    SettingsController::new(services, preferences, Box::new(SdkFormatter))
}

fn config_path() -> PathBuf {
    if let Ok(directory) = std::env::var("LUWE_SETTINGS_CONFIG_DIR") {
        return PathBuf::from(directory).join("preferences.json");
    }
    if let Ok(config_home) = std::env::var("XDG_CONFIG_HOME") {
        if !config_home.is_empty() {
            return PathBuf::from(config_home)
                .join("luwe-settings")
                .join("preferences.json");
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        return PathBuf::from(home)
            .join(".config")
            .join("luwe-settings")
            .join("preferences.json");
    }
    PathBuf::from("preferences.json")
}

struct BoundView {
    id: String,
    view: View,
    live_search: bool,
    search_connected: bool,
    field_state: Option<FieldState>,
    tokens: DisplayTokens,
    accessibility: AccessibilityPreferences,
}

struct FieldState {
    model_value: Option<String>,
    enabled: bool,
}

struct EntrySnapshot {
    text: String,
    position: i32,
}

#[derive(Default)]
struct BoundControls {
    views: Vec<BoundView>,
}

impl BoundControls {
    fn sync_models(
        &mut self,
        models: Vec<ControlModel>,
        controller: &SettingsController,
        revision: i64,
        ui_events: &Rc<RefCell<Vec<UserEvent>>>,
    ) -> Vec<BoundView> {
        let tokens = controller.display_tokens();
        let accessibility = controller.accessibility_preferences();
        let mut next = Vec::with_capacity(models.len());
        let mut existing: Vec<Option<BoundView>> = self.views.drain(..).map(Some).collect();
        for model in models {
            let id = model.control_id().as_str().to_string();
            let live_search = matches!(
                &model,
                ControlModel::Field(field) if field.action_id.as_str() == "search:query"
            );
            let next_field_state = capture_field_state(&model);
            let found = existing
                .iter_mut()
                .find(|slot| slot.as_ref().is_some_and(|bound| bound.id == id))
                .and_then(Option::take);
            match found {
                Some(mut bound) => {
                    let captured_entry = bound
                        .field_state
                        .as_ref()
                        .filter(|state| state.enabled)
                        .and_then(|_| capture_entry(bound.view.widget()));
                    let previous_field_state = bound.field_state.take();
                    // The entry already holds the new model text; rebuilding
                    // the SDK tree for every keystroke would drop the caret.
                    // Presentation changes still require a rebuild.
                    let search_matches_widget = live_search_widget_matches(
                        bound.live_search,
                        &bound.tokens,
                        &bound.accessibility,
                        &tokens,
                        &accessibility,
                        next_field_state.as_ref(),
                        captured_entry.as_ref(),
                    );
                    if !search_matches_widget {
                        match bound.view.update(
                            model,
                            tokens.clone(),
                            accessibility.clone(),
                            revision,
                        ) {
                            Ok(()) => bound.search_connected = false,
                            Err(error) => eprintln!("control update failed: {error}"),
                        }
                        if let (Some(previous), Some(next), Some(captured)) =
                            (previous_field_state, &next_field_state, captured_entry)
                        {
                            restore_entry(bound.view.widget(), &previous, next, &captured);
                        }
                    }
                    bound.live_search = live_search;
                    bound.field_state = next_field_state;
                    bound.tokens = tokens.clone();
                    bound.accessibility = accessibility.clone();
                    next.push(bound);
                }
                None => match Control::bind(model, tokens.clone(), accessibility.clone(), revision)
                {
                    Ok(view) => next.push(BoundView {
                        id,
                        view,
                        live_search,
                        search_connected: false,
                        field_state: next_field_state,
                        tokens: tokens.clone(),
                        accessibility: accessibility.clone(),
                    }),
                    Err(error) => eprintln!("control bind failed: {error}"),
                },
            }
        }
        let obsolete = existing.into_iter().flatten().collect();
        self.views = next;
        for bound in &mut self.views {
            if !bound.live_search || bound.search_connected {
                continue;
            }
            // Field emits its bound value only on activate; the category
            // search needs to filter while the user types, so forward text
            // changes through the same host event path.
            let Some(entry) = find_entry(bound.view.widget()) else {
                continue;
            };
            let queue = Rc::clone(ui_events);
            entry.connect_changed(move |entry| {
                queue.borrow_mut().push(UserEvent {
                    model_revision: revision,
                    action_id: ActionId::new("search:query"),
                    kind: UserEventKind::FieldEditRequested {
                        value: entry.text().to_string(),
                    },
                });
            });
            bound.search_connected = true;
        }
        obsolete
    }

    fn sync(
        &mut self,
        container: &GtkBox,
        models: Vec<ControlModel>,
        controller: &SettingsController,
        revision: i64,
        ui_events: &Rc<RefCell<Vec<UserEvent>>>,
    ) {
        let obsolete = self.sync_models(models, controller, revision, ui_events);
        for bound in &self.views {
            if bound.view.widget().parent().is_none() {
                container.append(bound.view.widget());
            }
        }
        for bound in obsolete {
            if bound.view.widget().parent().as_ref() == Some(container.upcast_ref()) {
                container.remove(bound.view.widget());
            } else {
                detach_widget(bound.view.widget());
            }
        }
        place_children_in_order(
            container,
            &self
                .views
                .iter()
                .map(|bound| bound.view.widget().clone())
                .collect::<Vec<_>>(),
        );
    }

    fn clear(&mut self) {
        for bound in self.views.drain(..) {
            detach_widget(bound.view.widget());
        }
    }

    fn drain_events(&self) -> Vec<UserEvent> {
        let mut events = Vec::new();
        for bound in &self.views {
            let stream = bound.view.user_events();
            while let Ok(event) = stream.try_recv() {
                if sdk_event_superseded_by_host_search(bound.live_search, &event) {
                    continue;
                }
                events.push(event);
            }
        }
        events
    }
}

const ROW_STATE_CLASSES: [&str; 8] = [
    "settings-row-disabled",
    "settings-row-readonly",
    "settings-row-waiting",
    "settings-row-rejected",
    "settings-row-partial",
    "settings-row-failed",
    "settings-row-unknown",
    "settings-row-success",
];

struct GroupWidget {
    key: String,
    root: GtkBox,
    heading: Label,
    card: GtkBox,
}

impl GroupWidget {
    fn new(key: String, title: &str) -> Self {
        let root = GtkBox::new(Orientation::Vertical, presentation::GROUP_HEADING_GAP);
        root.add_css_class("settings-group");
        root.set_hexpand(true);
        root.set_halign(gtk4::Align::Fill);

        let heading = Label::new(Some(title));
        heading.add_css_class("settings-group-title");
        heading.set_wrap(true);
        heading.set_xalign(0.0);
        heading.set_halign(gtk4::Align::Start);
        heading.set_accessible_role(gtk4::AccessibleRole::Heading);

        let card = GtkBox::new(Orientation::Vertical, 0);
        card.add_css_class("settings-group-card");
        card.set_hexpand(true);
        card.set_halign(gtk4::Align::Fill);

        root.append(&heading);
        root.append(&card);
        Self {
            key,
            root,
            heading,
            card,
        }
    }

    fn set_title(&self, title: &str) {
        if self.heading.text().as_str() != title {
            self.heading.set_text(title);
        }
    }
}

struct RowWidget {
    layout: RowLayout,
    root: GtkBox,
    labels: Option<GtkBox>,
    title: Option<Label>,
    scope: Option<Label>,
    scope_separator: Option<Label>,
    badge: Option<Label>,
    detail: Option<Label>,
    control_box: GtkBox,
    body: Option<GtkBox>,
    hide_empty_disabled_entry: bool,
}

impl RowWidget {
    fn new(layout: RowLayout) -> Self {
        let root = GtkBox::new(
            match layout {
                RowLayout::Notice | RowLayout::Control => Orientation::Vertical,
                RowLayout::SplitAction | RowLayout::Property => Orientation::Horizontal,
            },
            presentation::ROW_HORIZONTAL_SPACING,
        );
        root.add_css_class("settings-setting-row");
        root.set_hexpand(true);
        root.set_halign(gtk4::Align::Fill);
        root.set_valign(gtk4::Align::Start);
        root.set_size_request(-1, presentation::ROW_MIN_HEIGHT);

        let control_box = GtkBox::new(Orientation::Vertical, 0);
        control_box.add_css_class("settings-row-control");

        match layout {
            RowLayout::SplitAction | RowLayout::Property => {
                root.add_css_class(if layout == RowLayout::SplitAction {
                    "settings-row-split"
                } else {
                    "settings-row-property"
                });
                let labels = GtkBox::new(Orientation::Vertical, 2);
                labels.add_css_class("settings-row-labels");
                labels.set_hexpand(true);
                labels.set_halign(gtk4::Align::Fill);
                labels.set_valign(gtk4::Align::Center);

                labels.set_focusable(true);
                labels.set_accessible_role(gtk4::AccessibleRole::Heading);

                let title = Label::new(Some(""));
                title.add_css_class("settings-row-title");
                title.set_wrap(true);
                title.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
                title.set_xalign(0.0);
                title.set_halign(gtk4::Align::Start);

                let scope = Label::new(Some(""));
                scope.add_css_class("settings-row-scope");
                scope.set_wrap(true);
                scope.set_xalign(0.0);
                scope.set_halign(gtk4::Align::Start);
                scope.set_visible(false);

                let scope_separator = Label::new(Some("·"));
                scope_separator.add_css_class("settings-row-separator");
                scope_separator.set_halign(gtk4::Align::Start);
                scope_separator.set_visible(false);

                let badge = Label::new(Some(""));
                badge.add_css_class("settings-row-state");
                badge.set_wrap(false);
                badge.set_xalign(0.0);
                badge.set_halign(gtk4::Align::Start);
                badge.set_visible(false);

                let detail = Label::new(Some(""));
                detail.add_css_class("settings-row-detail");
                detail.set_wrap(true);
                detail.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
                detail.set_xalign(0.0);
                detail.set_halign(gtk4::Align::Start);
                detail.set_visible(false);

                let meta = GtkBox::new(Orientation::Horizontal, 6);
                meta.add_css_class("settings-row-meta");
                meta.set_halign(gtk4::Align::Start);
                meta.append(&scope);
                meta.append(&scope_separator);
                meta.append(&badge);

                labels.append(&title);
                labels.append(&meta);
                labels.append(&detail);
                control_box.set_hexpand(false);
                control_box.set_halign(gtk4::Align::End);
                control_box.set_valign(gtk4::Align::Center);
                root.append(&labels);
                root.append(&control_box);
                Self {
                    layout,
                    root,
                    labels: Some(labels),
                    title: Some(title),
                    scope: Some(scope),
                    scope_separator: Some(scope_separator),
                    badge: Some(badge),
                    detail: Some(detail),
                    control_box,
                    body: None,
                    hide_empty_disabled_entry: false,
                }
            }
            RowLayout::Control => {
                root.add_css_class("settings-row-stacked");
                let body = GtkBox::new(
                    Orientation::Horizontal,
                    presentation::ROW_HORIZONTAL_SPACING,
                );
                body.add_css_class("settings-row-body");
                body.set_hexpand(true);
                body.set_halign(gtk4::Align::Fill);
                control_box.set_hexpand(true);
                control_box.set_halign(gtk4::Align::Fill);
                control_box.set_valign(gtk4::Align::Center);

                let badge = Label::new(Some(""));
                badge.add_css_class("settings-row-state");
                badge.set_wrap(false);
                badge.set_xalign(1.0);
                badge.set_halign(gtk4::Align::End);
                badge.set_valign(gtk4::Align::Center);
                badge.set_visible(false);

                let detail = Label::new(Some(""));
                detail.add_css_class("settings-row-detail");
                detail.set_wrap(true);
                detail.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
                detail.set_xalign(0.0);
                detail.set_halign(gtk4::Align::Start);
                detail.set_visible(false);

                body.append(&control_box);
                body.append(&badge);
                root.append(&body);
                root.append(&detail);
                Self {
                    layout,
                    root,
                    labels: None,
                    title: None,
                    scope: None,
                    scope_separator: None,
                    badge: Some(badge),
                    detail: Some(detail),
                    control_box,
                    body: Some(body),
                    hide_empty_disabled_entry: false,
                }
            }
            RowLayout::Notice => {
                root.add_css_class("settings-row-notice");
                control_box.set_hexpand(true);
                control_box.set_halign(gtk4::Align::Fill);
                root.append(&control_box);
                Self {
                    layout,
                    root,
                    labels: None,
                    title: None,
                    scope: None,
                    scope_separator: None,
                    badge: None,
                    detail: None,
                    control_box,
                    body: None,
                    hide_empty_disabled_entry: false,
                }
            }
        }
    }

    fn update(&mut self, row: &SettingRow, narrow: bool) {
        self.hide_empty_disabled_entry = matches!(
            &row.control,
            ControlModel::Field(field)
                if matches!(field.availability, Availability::Disabled { .. })
                    && field.value.is_none()
        );
        // The row labels box is the host-side focus-return target when the
        // SDK view's own heading stays hidden (S4): a GtkLabel cannot take
        // focus, so the focusable labels box carries the row title.
        if let Some(labels) = &self.labels {
            labels.set_widget_name(&format!("focus:row-title:{}", row.control_id));
            let label = row.title.as_deref().unwrap_or("");
            labels.update_property(&[Property::Label(label)]);
        }
        if let Some(title) = &self.title {
            title.set_text(row.title.as_deref().unwrap_or(""));
        }
        let scope_text = row.scope.as_deref().unwrap_or("");
        if let Some(scope) = &self.scope {
            scope.set_text(scope_text);
            scope.set_visible(!scope_text.is_empty());
        }
        if let Some(badge) = &self.badge {
            match row.state_text {
                Some(text) => {
                    if badge.text().as_str() != text {
                        badge.set_text(text);
                    }
                    badge.set_visible(true);
                }
                None => badge.set_visible(false),
            }
        }
        if let Some(separator) = &self.scope_separator {
            separator.set_visible(!scope_text.is_empty() && row.state_text.is_some());
        }
        if let Some(detail) = &self.detail {
            let detail_text = row.detail.as_deref().unwrap_or("");
            detail.set_text(detail_text);
            detail.set_visible(!detail_text.is_empty());
        }
        for class in ROW_STATE_CLASSES {
            self.root.remove_css_class(class);
        }
        if let Some(class) = row.state.css_class() {
            self.root.add_css_class(class);
        }
        self.set_narrow(narrow);
    }

    fn set_narrow(&self, narrow: bool) {
        match self.layout {
            RowLayout::SplitAction | RowLayout::Property => {
                self.root.set_orientation(if narrow {
                    Orientation::Vertical
                } else {
                    Orientation::Horizontal
                });
                self.root.set_spacing(if narrow {
                    presentation::ROW_VERTICAL_SPACING
                } else {
                    presentation::ROW_HORIZONTAL_SPACING
                });
                self.control_box.set_hexpand(narrow);
                self.control_box.set_halign(if narrow {
                    gtk4::Align::Fill
                } else {
                    gtk4::Align::End
                });
                self.control_box.set_valign(if narrow {
                    gtk4::Align::Start
                } else {
                    gtk4::Align::Center
                });
                if let Some(labels) = &self.labels {
                    labels.set_valign(if narrow {
                        gtk4::Align::Start
                    } else {
                        gtk4::Align::Center
                    });
                }
            }
            RowLayout::Control => {
                if let Some(body) = &self.body {
                    body.set_orientation(if narrow {
                        Orientation::Vertical
                    } else {
                        Orientation::Horizontal
                    });
                    body.set_spacing(if narrow {
                        presentation::ROW_VERTICAL_SPACING
                    } else {
                        presentation::ROW_HORIZONTAL_SPACING
                    });
                }
                if let Some(badge) = &self.badge {
                    badge.set_halign(if narrow {
                        gtk4::Align::Start
                    } else {
                        gtk4::Align::End
                    });
                    badge.set_xalign(if narrow { 0.0 } else { 1.0 });
                }
            }
            RowLayout::Notice => {}
        }
    }

    fn set_edge_classes(&self, first: bool, last: bool) {
        if first {
            self.root.add_css_class("settings-row-first");
        } else {
            self.root.remove_css_class("settings-row-first");
        }
        if last {
            self.root.add_css_class("settings-row-last");
        } else {
            self.root.remove_css_class("settings-row-last");
        }
    }

    fn attach_control(&self, widget: &gtk4::Widget) {
        if widget.parent().as_ref() == Some(self.control_box.upcast_ref()) {
            self.hide_sdk_duplicate_labels(widget);
            return;
        }
        if widget.parent().is_some() {
            widget.unparent();
        }
        self.control_box.append(widget);
        self.hide_sdk_duplicate_labels(widget);
    }

    /// Host rows carry the control name, scope, state and unique reason in the
    /// left column, so the SDK view's own heading and direct helper labels
    /// would duplicate them on the right. Keep the value, editor, selection
    /// and option-level reasons intact; only the duplicated wrapper text is
    /// suppressed.
    fn hide_sdk_duplicate_labels(&self, widget: &gtk4::Widget) {
        if matches!(self.layout, RowLayout::Notice) {
            return;
        }
        if matches!(self.layout, RowLayout::Property | RowLayout::SplitAction) {
            if let Some(heading) = find_widget_by_name(widget, "focus:heading") {
                heading.set_visible(false);
                // The SDK's own focus fallback must not land on the hidden
                // heading; the host row title carries the focusable entry (S4).
                heading.set_focusable(false);
            }
        }
        let Some(content) = widget
            .first_child()
            .filter(|child| child.next_sibling().is_none())
        else {
            return;
        };
        let mut child = content.first_child();
        while let Some(node) = child {
            child = node.next_sibling();
            if node.has_css_class("luwe-secondary")
                || (self.hide_empty_disabled_entry && node.is::<gtk4::Entry>())
            {
                node.set_visible(false);
            }
        }
    }

    fn detach_control(&self) {
        while let Some(child) = self.control_box.first_child() {
            child.unparent();
        }
    }
}

#[derive(Default)]
struct GroupedControls {
    views: BoundControls,
    groups: Vec<GroupWidget>,
    rows: BTreeMap<String, RowWidget>,
}

impl GroupedControls {
    fn set_narrow(&mut self, narrow: bool) {
        for row in self.rows.values() {
            row.set_narrow(narrow);
        }
    }

    fn clear(&mut self) {
        for row in self.rows.values() {
            row.detach_control();
        }
        for row in self.rows.values() {
            detach_widget(row.root.upcast_ref());
        }
        self.rows.clear();
        for group in self.groups.drain(..) {
            detach_widget(group.root.upcast_ref());
        }
        self.views.clear();
    }

    fn drain_events(&self) -> Vec<UserEvent> {
        self.views.drain_events()
    }

    #[allow(clippy::too_many_arguments)]
    fn sync(
        &mut self,
        groups_box: &GtkBox,
        dialog_parent: &GtkBox,
        page: PageId,
        models: Vec<ControlModel>,
        outcomes: &BTreeMap<String, luwe_settings::model::RowOutcome>,
        controller: &SettingsController,
        revision: i64,
        ui_events: &Rc<RefCell<Vec<UserEvent>>>,
        narrow: bool,
    ) {
        let sections = presentation::page_sections_with_outcomes(page, &models, outcomes);
        let obsolete = self
            .views
            .sync_models(models, controller, revision, ui_events);
        for bound in obsolete {
            detach_widget(bound.view.widget());
        }

        let mut desired_group_keys = BTreeSet::new();
        let mut desired_row_ids = BTreeSet::new();
        for group in &sections.groups {
            desired_group_keys.insert(group.key.clone());
            let group_index = self.ensure_group(group);
            let card = self.groups[group_index].card.clone();

            for row in &group.rows {
                desired_row_ids.insert(row.control_id.clone());
                let layout_changed = self
                    .rows
                    .get(&row.control_id)
                    .is_some_and(|widget| widget.layout != row.layout);
                if layout_changed {
                    if let Some(old) = self.rows.remove(&row.control_id) {
                        old.detach_control();
                    }
                }
                if !self.rows.contains_key(&row.control_id) {
                    self.rows
                        .insert(row.control_id.clone(), RowWidget::new(row.layout));
                }
                if let Some(widget) = self.rows.get_mut(&row.control_id) {
                    widget.update(row, narrow);
                }
                if let Some(bound) = self
                    .views
                    .views
                    .iter()
                    .find(|bound| bound.id == row.control_id)
                {
                    if let Some(widget) = self.rows.get(&row.control_id) {
                        widget.attach_control(bound.view.widget());
                    }
                }
            }

            let desired_rows: Vec<gtk4::Widget> = group
                .rows
                .iter()
                .filter_map(|row| {
                    self.rows
                        .get(&row.control_id)
                        .map(|widget| widget.root.clone().upcast::<gtk4::Widget>())
                })
                .collect();
            for widget in &desired_rows {
                ensure_child(&card, widget);
            }
            place_children_in_order(&card, &desired_rows);
        }

        for group in &sections.groups {
            let Some(group_widget) = self.groups.iter().find(|widget| widget.key == group.key)
            else {
                continue;
            };
            let count = group.rows.len();
            for (index, row) in group.rows.iter().enumerate() {
                if let Some(widget) = self.rows.get(&row.control_id) {
                    widget.set_edge_classes(index == 0, index + 1 == count);
                }
            }
            let card = group_widget.card.clone();
            let rows: Vec<gtk4::Widget> = group
                .rows
                .iter()
                .filter_map(|row| {
                    self.rows
                        .get(&row.control_id)
                        .map(|widget| widget.root.clone().upcast::<gtk4::Widget>())
                })
                .collect();
            place_children_in_order(&card, &rows);
            ensure_child(groups_box, group_widget.root.upcast_ref());
        }

        let stale_rows: Vec<String> = self
            .rows
            .keys()
            .filter(|id| !desired_row_ids.contains(*id))
            .cloned()
            .collect();
        for id in stale_rows {
            if let Some(row) = self.rows.remove(&id) {
                row.detach_control();
                detach_widget(row.root.upcast_ref());
            }
        }

        let stale_groups: Vec<String> = self
            .groups
            .iter()
            .filter(|group| !desired_group_keys.contains(&group.key))
            .map(|group| group.key.clone())
            .collect();
        for key in stale_groups {
            if let Some(index) = self.groups.iter().position(|group| group.key == key) {
                let group = self.groups.remove(index);
                detach_widget(group.root.upcast_ref());
            }
        }
        let mut ordered_groups = Vec::with_capacity(self.groups.len());
        for group in &sections.groups {
            if let Some(index) = self
                .groups
                .iter()
                .position(|existing| existing.key == group.key)
            {
                ordered_groups.push(self.groups.remove(index));
            }
        }
        self.groups = ordered_groups;

        let group_roots: Vec<gtk4::Widget> = self
            .groups
            .iter()
            .map(|group| group.root.clone().upcast::<gtk4::Widget>())
            .collect();
        place_children_in_order(groups_box, &group_roots);

        if let Some(dialog) = &sections.dialog {
            if let Some(bound) = self
                .views
                .views
                .iter()
                .find(|bound| bound.id == dialog.control_id().as_str())
            {
                ensure_child(dialog_parent, bound.view.widget());
            }
        }
    }

    fn ensure_group(&mut self, group: &presentation::SettingGroup) -> usize {
        if let Some(index) = self
            .groups
            .iter()
            .position(|existing| existing.key == group.key)
        {
            self.groups[index].set_title(&group.title);
            index
        } else {
            self.groups
                .push(GroupWidget::new(group.key.clone(), &group.title));
            self.groups.len() - 1
        }
    }
}

struct WindowUi {
    root: GtkBox,
    sidebar_scroller: ScrolledWindow,
    sidebar: GtkBox,
    scroller: ScrolledWindow,
    content: GtkBox,
    title_box: GtkBox,
    title_label: Label,
    scope_label: Label,
    sample_preview: GtkBox,
    sample_preview_visible: bool,
    sample_preview_state: Option<SamplePreview>,
    sample_preview_narrow: Option<bool>,
    controls_box: GtkBox,
    groups_box: GtkBox,
    categories_box: GtkBox,
    sidebar_controls: BoundControls,
    category_controls: BoundControls,
    content_controls: GroupedControls,
    showing_categories: bool,
    ui_events: Rc<RefCell<Vec<UserEvent>>>,
    revision: i64,
    dialog_open: bool,
    dialog_trigger_focus: Option<String>,
}

impl WindowUi {
    fn new() -> Self {
        let root = GtkBox::new(Orientation::Horizontal, 0);
        root.add_css_class("settings-root");

        let sidebar = GtkBox::new(Orientation::Vertical, 8);
        sidebar.add_css_class("settings-sidebar");
        sidebar.set_hexpand(true);
        sidebar.set_vexpand(true);

        // The shared 26H2 navigation rows use a 48 px target area, so 14
        // categories exceed the 680 px wide window; the sidebar scrolls
        // instead of forcing the window to grow.
        let sidebar_scroller = ScrolledWindow::builder()
            .hscrollbar_policy(PolicyType::Never)
            .vscrollbar_policy(PolicyType::Automatic)
            .build();
        sidebar_scroller.add_css_class("settings-sidebar-scroller");
        sidebar_scroller.set_child(Some(&sidebar));

        let scroller = ScrolledWindow::builder()
            .hexpand(true)
            .vexpand(true)
            .hscrollbar_policy(PolicyType::Never)
            .vscrollbar_policy(PolicyType::Automatic)
            .build();

        let content = GtkBox::new(Orientation::Vertical, 10);
        content.add_css_class("settings-content");
        content.set_hexpand(true);
        content.set_valign(gtk4::Align::Start);
        scroller.set_child(Some(&content));

        let title_box = GtkBox::new(Orientation::Horizontal, 0);
        title_box.set_focusable(true);
        title_box.set_widget_name(PAGE_FOCUS_NAME);
        title_box.set_accessible_role(gtk4::AccessibleRole::Heading);
        title_box.add_css_class("settings-title-box");
        title_box.set_hexpand(false);
        title_box.set_halign(gtk4::Align::Start);
        let title_label = Label::new(Some(""));
        title_label.set_wrap(true);
        title_label.set_xalign(0.0);
        title_label.set_halign(gtk4::Align::Start);
        title_label.add_css_class("settings-page-title");
        title_box.append(&title_label);

        let scope_label = Label::new(Some(""));
        scope_label.set_wrap(true);
        scope_label.set_xalign(0.0);
        scope_label.set_halign(gtk4::Align::Start);
        scope_label.add_css_class("settings-scope");

        let sample_preview = GtkBox::new(Orientation::Vertical, 8);
        sample_preview.add_css_class("settings-sample-preview");
        sample_preview.set_hexpand(true);
        sample_preview.set_halign(gtk4::Align::Fill);
        sample_preview.set_valign(gtk4::Align::Start);
        sample_preview.set_focusable(false);
        sample_preview.set_visible(false);

        let controls_box = GtkBox::new(Orientation::Vertical, 0);
        controls_box.set_hexpand(true);
        controls_box.set_halign(gtk4::Align::Fill);

        let groups_box = GtkBox::new(Orientation::Vertical, presentation::GROUP_GAP);
        groups_box.add_css_class("settings-groups");
        groups_box.set_hexpand(true);
        groups_box.set_halign(gtk4::Align::Fill);

        let categories_box = GtkBox::new(Orientation::Vertical, 8);
        categories_box.add_css_class("settings-categories");
        categories_box.set_hexpand(true);
        categories_box.set_halign(gtk4::Align::Fill);
        categories_box.set_visible(false);

        controls_box.append(&groups_box);
        controls_box.append(&categories_box);

        content.append(&title_box);
        content.append(&scope_label);
        content.append(&sample_preview);
        content.append(&controls_box);
        root.append(&sidebar_scroller);
        root.append(&scroller);

        Self {
            root,
            sidebar_scroller,
            sidebar,
            scroller,
            content,
            title_box,
            title_label,
            scope_label,
            sample_preview,
            sample_preview_visible: false,
            sample_preview_state: None,
            sample_preview_narrow: None,
            controls_box,
            groups_box,
            categories_box,
            sidebar_controls: BoundControls::default(),
            category_controls: BoundControls::default(),
            content_controls: GroupedControls::default(),
            showing_categories: false,
            ui_events: Rc::new(RefCell::new(Vec::new())),
            revision: 0,
            dialog_open: false,
            dialog_trigger_focus: None,
        }
    }

    fn drain_events(&self) -> Vec<UserEvent> {
        let mut events: Vec<UserEvent> = self.ui_events.borrow_mut().drain(..).collect();
        events.extend(self.sidebar_controls.drain_events());
        events.extend(self.category_controls.drain_events());
        events.extend(self.content_controls.drain_events());
        events
    }

    fn apply_layout(&mut self, narrow: bool) {
        self.root.set_orientation(if narrow {
            Orientation::Vertical
        } else {
            Orientation::Horizontal
        });
        self.sidebar_scroller
            .set_width_request(if narrow { -1 } else { 228 });
        self.sidebar_scroller.set_hexpand(narrow);
        self.sidebar_scroller.set_vexpand(!narrow);
        // In narrow mode the sidebar is a single toggle button, so it must
        // take its natural height instead of a scrolling viewport height.
        self.sidebar_scroller.set_propagate_natural_height(narrow);
        self.sidebar_scroller.set_vscrollbar_policy(if narrow {
            PolicyType::Never
        } else {
            PolicyType::Automatic
        });
        self.scroller
            .set_min_content_width(if narrow { 0 } else { 320 });
        if narrow {
            self.sidebar_scroller.set_margin_top(0);
            self.sidebar_scroller.set_margin_bottom(0);
            self.sidebar_scroller.set_margin_start(0);
            self.sidebar_scroller.set_margin_end(0);
            self.content.set_margin_top(12);
            self.content.set_margin_bottom(16);
            self.content.set_margin_start(12);
            self.content.set_margin_end(12);
        } else {
            self.sidebar_scroller.set_margin_top(16);
            self.sidebar_scroller.set_margin_bottom(16);
            self.sidebar_scroller.set_margin_start(16);
            self.sidebar_scroller.set_margin_end(12);
            self.content.set_margin_top(24);
            self.content.set_margin_bottom(28);
            self.content.set_margin_start(28);
            self.content.set_margin_end(28);
        }
        self.sample_preview.set_halign(if narrow {
            gtk4::Align::Fill
        } else {
            gtk4::Align::Start
        });
        self.sample_preview.set_hexpand(narrow);
        self.sample_preview
            .set_size_request(if narrow { -1 } else { 380 }, -1);
        self.content_controls.set_narrow(narrow);
    }

    fn apply_shell_classes(&self, controller: &SettingsController, window: &ApplicationWindow) {
        let titlebar = window.titlebar();
        for class in SHELL_CLASSES {
            window.remove_css_class(class);
            if let Some(titlebar) = titlebar.as_ref() {
                titlebar.remove_css_class(class);
            }
            self.root.remove_css_class(class);
        }
        let classes = shell_classes(
            controller.display_tokens().theme,
            &controller.effective_accessibility(),
            controller.narrow_now(),
        );
        for class in classes {
            // The header bar is a window-level sibling of the host root, so
            // frame tokens and large text need the classes on both nodes.
            window.add_css_class(class);
            if let Some(titlebar) = titlebar.as_ref() {
                titlebar.add_css_class(class);
            }
            self.root.add_css_class(class);
        }
    }

    fn render(
        &mut self,
        controller: &SettingsController,
        window: &ApplicationWindow,
        pending_focus: Option<&str>,
        focused_before: Option<&str>,
    ) {
        self.revision += 1;
        let revision = self.revision;
        let narrow = controller.narrow_now();
        self.apply_layout(narrow);
        self.apply_shell_classes(controller, window);

        let view = controller.render_current();
        self.render_sample_preview(controller, view.page);
        let dialog_present = has_confirmation_dialog(&view.controls);
        let mut focus_target = pending_focus.map(str::to_string);
        if dialog_present && !self.dialog_open {
            self.dialog_trigger_focus = focused_before.map(str::to_string);
        } else if !dialog_present && self.dialog_open {
            let trigger = self.dialog_trigger_focus.take();
            if focus_target.is_none() {
                focus_target = Some(confirmation_focus_target(trigger.as_deref()));
            }
        }
        self.dialog_open = dialog_present;

        // Remember which row title owns the focused widget before the sync
        // may rebuild or remove it: when the previously focused editor or
        // option is gone, focus must return to the visible owning title (S4).
        let focused_widget_before = GtkWindowExt::focus(window.upcast_ref::<gtk4::Window>());
        let row_title_before = focused_row_title(window.upcast_ref::<gtk4::Window>());

        let sidebar_models = if narrow {
            let (label, action) = if controller.categories_open() {
                (
                    "← 返回当前页",
                    format!("nav:{}", controller.current_page().id()),
                )
            } else {
                ("← 分类", "nav:categories".to_string())
            };
            vec![button_control(
                "narrow.category_toggle",
                &action,
                label,
                Availability::Enabled,
                BusinessStatus::Idle,
                None,
            )]
        } else {
            controller.categories_controls()
        };
        self.sidebar_controls.sync(
            &self.sidebar,
            sidebar_models,
            controller,
            revision,
            &self.ui_events,
        );
        self.decorate_sidebar();

        self.title_box
            .update_property(&[Property::Label(view.title.as_str())]);
        self.title_label.set_text(&view.title);
        self.scope_label.set_text(&view.scope);
        let categories_open = narrow && controller.categories_open();
        if categories_open != self.showing_categories {
            if categories_open {
                self.content_controls.clear();
                self.groups_box.set_visible(false);
                self.categories_box.set_visible(true);
            } else {
                self.category_controls.clear();
                self.categories_box.set_visible(false);
                self.groups_box.set_visible(true);
            }
            self.showing_categories = categories_open;
        }
        if categories_open {
            self.category_controls.sync(
                &self.categories_box,
                view.controls,
                controller,
                revision,
                &self.ui_events,
            );
        } else {
            self.content_controls.sync(
                &self.groups_box,
                &self.controls_box,
                view.page,
                view.controls,
                &view.row_outcomes,
                controller,
                revision,
                &self.ui_events,
                narrow,
            );
        }
        if let Some(root) = window.child() {
            use_word_char_wrap(&root);
        }

        if dialog_present {
            return;
        }
        if let Some(name) = focus_target {
            let window = window.downgrade();
            let controls = self.controls_box.downgrade();
            glib::idle_add_local_once(move || {
                if let Some(window) = window.upgrade() {
                    // The narrow toggle button shares "nav:<current>" with the
                    // matching category row; target the content tree so the
                    // row wins over the sidebar button.
                    let focused = if name.starts_with("focus:action:nav:") {
                        controls.upgrade().is_some_and(|controls| {
                            focus_named_in(controls.upcast_ref::<gtk4::Widget>(), &name)
                        })
                    } else {
                        focus_named(&window, &name)
                    };
                    if !focused {
                        focus_named(&window, PAGE_FOCUS_NAME);
                    }
                }
            });
        } else if let Some(name) = focused_before {
            // A widget that is still attached, visible and focused keeps the
            // focus: re-finding it by name can land on a same-named widget in
            // an earlier subtree (S4).
            if focused_widget_before.as_ref().is_some_and(|widget| {
                focus_is_still_valid(window.upcast_ref::<gtk4::Window>(), widget)
            }) {
                return;
            }
            let root = window.child();
            let restored = root.as_ref().is_some_and(|root| {
                restore_focus_after_sync(
                    root.upcast_ref::<gtk4::Widget>(),
                    name,
                    row_title_before.as_deref(),
                )
            });
            if !restored {
                focus_named(window, PAGE_FOCUS_NAME);
            }
        }
    }

    fn decorate_sidebar(&self) {
        for bound in &self.sidebar_controls.views {
            match bound.id.as_str() {
                "search" => {
                    // The search label stays mounted so a query cannot erase
                    // it; only the placeholder carries the broader prompt.
                    if let Some(heading) = find_widget_by_name(bound.view.widget(), "focus:heading")
                    {
                        heading.set_visible(true);
                        heading.set_focusable(false);
                    }
                    if let Some(entry) = find_entry(bound.view.widget()) {
                        entry.set_placeholder_text(Some("搜索全部分类"));
                        entry.set_primary_icon_name(Some("system-search-symbolic"));
                        entry.update_property(&[Property::Label("搜索分类")]);
                    }
                }
                "navigation" => {
                    if let Some(heading) = find_widget_by_name(bound.view.widget(), "focus:heading")
                    {
                        heading.set_visible(false);
                        heading.set_focusable(false);
                    }
                }
                "narrow.category_toggle" => {
                    if let Some(button) = find_button(bound.view.widget()) {
                        button.set_halign(gtk4::Align::Start);
                    }
                }
                _ => {}
            }
        }
    }

    // The sample preview is a read-only presentation built only from the
    // controller's draft sample; it never changes effective shell tokens or
    // the bound SDK controls.
    fn render_sample_preview(&mut self, controller: &SettingsController, page: PageId) {
        let visible = matches!(page, PageId::Appearance | PageId::Accessibility);
        if !visible {
            if self.sample_preview_visible {
                self.sample_preview.set_visible(false);
                while let Some(child) = self.sample_preview.first_child() {
                    child.unparent();
                }
                self.sample_preview_visible = false;
                self.sample_preview_state = None;
                self.sample_preview_narrow = None;
            }
            return;
        }
        let narrow = controller.narrow_now();
        let sample = controller.sample_preview();
        if self.sample_preview_visible
            && self.sample_preview_state.as_ref() == Some(&sample)
            && self.sample_preview_narrow == Some(narrow)
        {
            return;
        }
        self.sample_preview_visible = true;
        self.sample_preview_state = Some(sample.clone());
        self.sample_preview_narrow = Some(narrow);
        self.sample_preview.set_visible(true);
        while let Some(child) = self.sample_preview.first_child() {
            child.unparent();
        }
        let theme_class = sample_theme_class(sample.display_tokens.theme);
        let accent_label = sample_accent_label(&sample.accent);
        let accent_class = sample_accent_class(&sample.accent);

        let title = Label::new(Some("样例预览（仅样例）"));
        title.add_css_class("settings-sample-title");
        title.set_xalign(0.0);
        title.set_halign(gtk4::Align::Start);
        self.sample_preview.append(&title);

        let stage = GtkBox::new(Orientation::Vertical, 0);
        stage.add_css_class("settings-sample-stage");
        stage.add_css_class(theme_class);
        // Wide previews keep a compact card width so the page controls stay
        // above the fold; a hexpanding child would stretch the preview to the
        // full content width despite the host width request.
        stage.set_hexpand(narrow);
        stage.set_halign(gtk4::Align::Fill);

        let card = GtkBox::new(Orientation::Vertical, 8);
        for class in sample_card_classes(&sample) {
            card.add_css_class(class);
        }

        let wallpaper_box = GtkBox::new(Orientation::Vertical, 0);
        wallpaper_box.add_css_class("settings-sample-wallpaper");
        wallpaper_box.add_css_class(theme_class);
        wallpaper_box.set_height_request(96);
        wallpaper_box.set_hexpand(true);
        wallpaper_box.set_valign(gtk4::Align::Fill);
        if let Some(wallpaper) = &sample.wallpaper {
            let picture = Picture::new();
            picture.set_file(Some(&File::for_path(wallpaper)));
            picture.set_hexpand(true);
            picture.set_valign(gtk4::Align::Fill);
            wallpaper_box.append(&picture);
        } else {
            let fallback_text = sample
                .fallback_reason
                .clone()
                .unwrap_or_else(|| "主题背景色".to_string());
            let fallback = Label::new(Some(&fallback_text));
            fallback.add_css_class("settings-sample-wallpaper-empty");
            fallback.add_css_class(theme_class);
            fallback.set_halign(gtk4::Align::Center);
            fallback.set_valign(gtk4::Align::Center);
            wallpaper_box.append(&fallback);
        }
        card.append(&wallpaper_box);

        let accent_row = GtkBox::new(Orientation::Horizontal, 6);
        accent_row.add_css_class("settings-sample-accent-row");
        let accent_swatch = GtkBox::new(Orientation::Horizontal, 0);
        accent_swatch.add_css_class("settings-sample-accent");
        accent_swatch.add_css_class(accent_class);
        accent_swatch.set_height_request(10);
        accent_row.append(&accent_swatch);
        let accent_name = Label::new(Some(&format!("强调色 {accent_label}")));
        accent_name.add_css_class("settings-sample-accent-label");
        accent_row.append(&accent_name);
        card.append(&accent_row);

        let caption = sample_preview_caption_lines(&sample);
        let caption_label = Label::new(Some(&caption));
        caption_label.add_css_class("settings-sample-caption");
        caption_label.set_wrap(true);
        caption_label.set_max_width_chars(28);
        caption_label.set_xalign(0.0);
        caption_label.set_halign(gtk4::Align::Start);
        card.append(&caption_label);

        stage.append(&card);
        self.sample_preview.append(&stage);
    }
}

// Host-level presentation classes come from the effective login values only;
// the draft sample preview never feeds these.
const SHELL_CLASSES: [&str; 7] = [
    "settings-light",
    "settings-dark",
    "settings-hc",
    "settings-large-text",
    "settings-reduced-motion",
    "settings-narrow",
    "settings-wide",
];

fn shell_classes(
    theme: Theme,
    accessibility: &EffectiveAccessibilityPreferences,
    narrow: bool,
) -> Vec<&'static str> {
    let mut classes = Vec::with_capacity(4);
    classes.push(match theme {
        Theme::Light => "settings-light",
        Theme::Dark => "settings-dark",
        Theme::HighContrast => "settings-hc",
    });
    if accessibility.large_text {
        classes.push("settings-large-text");
    }
    if accessibility.reduce_motion {
        classes.push("settings-reduced-motion");
    }
    classes.push(if narrow {
        "settings-narrow"
    } else {
        "settings-wide"
    });
    classes
}

// The sample card is driven only by the draft preview. Effective
// reduce-transparency cannot style it: Settings' frame and shared 26H2
// controls are already opaque, so an effective "on" must not override a
// preview-off draft.
fn sample_card_classes(sample: &SamplePreview) -> Vec<&'static str> {
    let mut classes = vec![
        "settings-sample-card",
        sample_theme_class(sample.display_tokens.theme),
    ];
    if sample.large_text {
        classes.push("sample-large-text");
    }
    if sample.reduce_transparency {
        classes.push("sample-reduce-transparency");
    }
    if sample.reduce_motion {
        classes.push("sample-reduce-motion");
    }
    classes
}

fn sample_theme_class(theme: Theme) -> &'static str {
    match theme {
        Theme::Light => "sample-light",
        Theme::Dark => "sample-dark",
        Theme::HighContrast => "sample-hc",
    }
}

fn sample_theme_label(theme: Theme) -> &'static str {
    match theme {
        Theme::Light => "浅色",
        Theme::Dark => "深色",
        Theme::HighContrast => "高对比",
    }
}

fn sample_accent_label(accent: &str) -> &str {
    match accent {
        "blue" => "蓝色",
        "teal" => "青色",
        "purple" => "紫色",
        "orange" => "橙色",
        other => other,
    }
}

fn sample_accent_class(accent: &str) -> &'static str {
    match accent {
        "teal" => "sample-accent-teal",
        "purple" => "sample-accent-purple",
        "orange" => "sample-accent-orange",
        _ => "sample-accent-blue",
    }
}

fn sample_caption_segments(sample: &SamplePreview) -> Vec<String> {
    vec![
        format!("主题 {}", sample_theme_label(sample.display_tokens.theme)),
        format!("强调色 {}", sample_accent_label(&sample.accent)),
        format!(
            "壁纸 {}",
            if sample.wallpaper.is_some() {
                "已选择"
            } else {
                "主题背景色"
            }
        ),
        format!("大文本 {}", if sample.large_text { "开" } else { "关" }),
        format!("高对比 {}", if sample.high_contrast { "开" } else { "关" }),
        format!(
            "减少透明 {}",
            if sample.reduce_transparency {
                "开"
            } else {
                "关"
            }
        ),
        format!(
            "减少动画 {}",
            if sample.reduce_motion { "开" } else { "关" }
        ),
    ]
}

// A wrapping label's natural width is measured against the available height,
// so a wide preview would stretch to the unwrapped caption length. Breaking at
// segment boundaries keeps the compact card width while narrow mode can still
// wrap any line that exceeds its column.
fn sample_preview_caption_lines(sample: &SamplePreview) -> String {
    const LINE_CHAR_BUDGET: usize = 26;
    let mut lines: Vec<String> = Vec::new();
    let mut current = String::new();
    for segment in sample_caption_segments(sample) {
        let candidate_len = if current.is_empty() {
            segment.chars().count()
        } else {
            current.chars().count() + 3 + segment.chars().count()
        };
        if !current.is_empty() && candidate_len > LINE_CHAR_BUDGET {
            lines.push(std::mem::take(&mut current));
        }
        if !current.is_empty() {
            current.push_str(" · ");
        }
        current.push_str(&segment);
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines.join("\n")
}

fn has_confirmation_dialog(controls: &[ControlModel]) -> bool {
    controls
        .iter()
        .any(|control| matches!(control, ControlModel::ConfirmationDialog(_)))
}

fn confirmation_focus_target(trigger_focus: Option<&str>) -> String {
    trigger_focus
        .filter(|name| !name.is_empty())
        .unwrap_or(PAGE_FOCUS_NAME)
        .to_string()
}

fn focus_is_still_valid(window: &gtk4::Window, widget: &gtk4::Widget) -> bool {
    GtkWindowExt::focus(window).as_ref() == Some(widget)
        && widget.root().is_some()
        && widget.is_mapped()
        && widget.is_visible()
        && widget.is_sensitive()
}

fn live_search_widget_matches(
    live_search: bool,
    bound_tokens: &DisplayTokens,
    bound_accessibility: &AccessibilityPreferences,
    tokens: &DisplayTokens,
    accessibility: &AccessibilityPreferences,
    model: Option<&FieldState>,
    captured: Option<&EntrySnapshot>,
) -> bool {
    if !live_search || bound_tokens != tokens || bound_accessibility != accessibility {
        return false;
    }
    captured.is_some_and(|captured| {
        model.is_some_and(|state| {
            state.enabled && state.model_value.as_deref().unwrap_or("") == captured.text
        })
    })
}

// Navigation rows emit one event for pointer (row GestureClick) and keyboard
// (row activate), so those events pass through verbatim. Only the search
// entry's Enter event is dropped: the host already forwards every text change
// for live filtering, and keeping both replays the query out of order.
fn sdk_event_superseded_by_host_search(live_search: bool, event: &UserEvent) -> bool {
    live_search
        && matches!(&event.kind, UserEventKind::FieldEditRequested { .. })
        && event.action_id.as_str() == "search:query"
}

fn focus_named(window: &ApplicationWindow, name: &str) -> bool {
    window
        .child()
        .is_some_and(|root| focus_named_in(&root, name))
}

fn focus_named_in(root: &gtk4::Widget, name: &str) -> bool {
    // Hidden nodes never receive focus: the host row title replaces the
    // hidden SDK heading as the visible fallback (S4).
    find_widget_by_name(root, name)
        .filter(|widget| widget.is_visible() && widget.is_sensitive())
        .is_some_and(|widget| widget.grab_focus())
}

/// When a rebuild drops the previously focused editor or option, prefer the
/// equivalent entry, then the row's visible title (S4). A search clear button
/// also drops on clear, so focus stays in the search input (VIS-03). Returns
/// `false` when none exists so the caller can fall back to the page heading.
fn restore_focus_after_sync(
    root: &gtk4::Widget,
    focused_before: &str,
    row_title: Option<&str>,
) -> bool {
    if focus_named_in(root, focused_before) {
        return true;
    }
    if focused_before == "focus:action:search:clear"
        && focus_named_in(root, "focus:action:search:query")
    {
        return true;
    }
    row_title.is_some_and(|title| focus_named_in(root, title))
}

fn find_widget_by_name_prefix(widget: &gtk4::Widget, prefix: &str) -> Option<gtk4::Widget> {
    if widget.widget_name().starts_with(prefix) {
        return Some(widget.clone());
    }
    let mut child = widget.first_child();
    while let Some(candidate) = child {
        if let Some(found) = find_widget_by_name_prefix(&candidate, prefix) {
            return Some(found);
        }
        child = candidate.next_sibling();
    }
    None
}

fn find_widget_by_name(widget: &gtk4::Widget, name: &str) -> Option<gtk4::Widget> {
    if widget.widget_name() == name {
        return Some(widget.clone());
    }
    let mut child = widget.first_child();
    while let Some(candidate) = child {
        if let Some(found) = find_widget_by_name(&candidate, name) {
            return Some(found);
        }
        child = candidate.next_sibling();
    }
    None
}

fn find_entry(widget: &gtk4::Widget) -> Option<gtk4::Entry> {
    if let Ok(entry) = widget.clone().downcast::<gtk4::Entry>() {
        return Some(entry);
    }
    let mut child = widget.first_child();
    while let Some(candidate) = child {
        if let Some(found) = find_entry(&candidate) {
            return Some(found);
        }
        child = candidate.next_sibling();
    }
    None
}

fn find_button(widget: &gtk4::Widget) -> Option<gtk4::Button> {
    if let Ok(button) = widget.clone().downcast::<gtk4::Button>() {
        return Some(button);
    }
    let mut child = widget.first_child();
    while let Some(candidate) = child {
        if let Some(found) = find_button(&candidate) {
            return Some(found);
        }
        child = candidate.next_sibling();
    }
    None
}

fn child_index(container: &GtkBox, widget: &gtk4::Widget) -> Option<usize> {
    let mut child = container.first_child();
    let mut index = 0;
    while let Some(candidate) = child {
        if candidate == *widget {
            return Some(index);
        }
        index += 1;
        child = candidate.next_sibling();
    }
    None
}

fn detach_widget(widget: &gtk4::Widget) {
    if widget.parent().is_some() {
        widget.unparent();
    }
}

fn ensure_child(container: &GtkBox, widget: &gtk4::Widget) {
    if widget.parent().as_ref() == Some(container.upcast_ref()) {
        return;
    }
    detach_widget(widget);
    container.append(widget);
}

// Moving a focused control out of the container clears focus and interrupts
// typing; reorder siblings in place instead of removing and re-appending all
// of them when the control list changes (for example when the clear button
// appears on the first search character).
fn place_children_in_order(container: &GtkBox, desired: &[gtk4::Widget]) {
    for (index, widget) in desired.iter().enumerate() {
        if child_index(container, widget) == Some(index) {
            continue;
        }
        let previous = index.checked_sub(1).map(|previous| &desired[previous]);
        container.reorder_child_after(widget, previous);
    }
}

fn capture_field_state(model: &ControlModel) -> Option<FieldState> {
    match model {
        ControlModel::Field(field) => Some(FieldState {
            model_value: field.value.clone(),
            enabled: matches!(field.availability, Availability::Enabled),
        }),
        _ => None,
    }
}

fn capture_entry(widget: &gtk4::Widget) -> Option<EntrySnapshot> {
    let entry = find_entry(widget)?;
    Some(EntrySnapshot {
        text: entry.text().to_string(),
        position: entry.position(),
    })
}

// View::update rebuilds the SDK widget tree from the bound model. Keep an
// in-progress edit and its caret unless the host actually replaced the value.
fn restore_entry(
    widget: &gtk4::Widget,
    previous: &FieldState,
    next: &FieldState,
    captured: &EntrySnapshot,
) {
    if !previous.enabled || !next.enabled {
        return;
    }
    let Some(entry) = find_entry(widget) else {
        return;
    };
    let unchanged_model = previous.model_value == next.model_value;
    let tracks_edit = next.model_value.as_deref() == Some(captured.text.as_str());
    if !unchanged_model && !tracks_edit {
        return;
    }
    if entry.text().as_str() != captured.text {
        entry.set_text(&captured.text);
    }
    entry.set_position(captured.position);
    let position = captured.position;
    let weak = entry.downgrade();
    glib::idle_add_local_once(move || {
        if let Some(entry) = weak.upgrade() {
            if entry.has_focus() {
                entry.set_position(position);
            }
        }
    });
}

fn focused_name(window: &gtk4::Window) -> Option<String> {
    let mut widget = GtkWindowExt::focus(window)?;
    // The focused widget may be an inner node (e.g. an entry's GtkText) with
    // only its class name; walk up to the nearest focus-keyed ancestor so the
    // restore targets the equivalent control, not an arbitrary same-class node.
    loop {
        let name = widget.widget_name();
        if name.contains(':') {
            return Some(name.to_string());
        }
        widget = widget.parent()?;
    }
}

/// The host row title that owns the currently focused widget, when that
/// widget sits inside a setting row. The SDK view's own `focus:heading` stays
/// hidden on property rows, so this is the visible owning title focus must
/// return to when the previously focused editor or option is gone (S4).
fn focused_row_title(window: &gtk4::Window) -> Option<String> {
    let focused = GtkWindowExt::focus(window)?;
    let mut ancestor = focused.clone();
    while let Some(parent) = ancestor.parent() {
        ancestor = parent;
        if ancestor.has_css_class("settings-setting-row") {
            return find_widget_by_name_prefix(&ancestor, "focus:row-title:")
                .map(|title| title.widget_name().to_string());
        }
    }
    None
}

// SDK labels wrap at word boundaries only; unbroken service error identifiers
// would otherwise force the narrow window wider than its 360 px viewport.
fn use_word_char_wrap(widget: &gtk4::Widget) {
    if let Ok(label) = widget.clone().downcast::<Label>() {
        label.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
    }
    let mut child = widget.first_child();
    while let Some(candidate) = child {
        use_word_char_wrap(&candidate);
        child = candidate.next_sibling();
    }
}

// Settings owns only the host frame and sample preview; their visual roles
// follow the frozen 26H2 shared tokens in controls-1.1.md. Shared SDK control
// internals come from the merged 26H2 SDK and style themselves.
const SHELL_CSS: &str = r#"
.settings-root {
  background-color: #F3F5FB;
}
.settings-sidebar-scroller,
.settings-sidebar-scroller viewport {
  background-color: transparent;
  border: none;
}
headerbar.settings-light {
  background-color: #F3F5FB;
  background-image: none;
  color: #1B1B1F;
  border-bottom-width: 1px;
  border-bottom-style: solid;
  border-bottom-color: #D7DCE8;
  box-shadow: none;
}
headerbar.settings-dark {
  background-color: #1C1D20;
  background-image: none;
  color: #F5F5F5;
  border-bottom-width: 1px;
  border-bottom-style: solid;
  border-bottom-color: #4A4D54;
  box-shadow: none;
}
headerbar.settings-hc {
  background-color: @theme_bg_color;
  background-image: none;
  color: @theme_fg_color;
  border-bottom-width: 2px;
  border-bottom-style: solid;
  border-bottom-color: @theme_fg_color;
  box-shadow: none;
}
headerbar.settings-light .settings-window-title {
  color: #1B1B1F;
}
headerbar.settings-dark .settings-window-title,
headerbar.settings-dark windowcontrols button {
  color: #F5F5F5;
}
headerbar.settings-hc .settings-window-title,
headerbar.settings-hc windowcontrols button {
  color: @theme_fg_color;
}
.settings-window-title {
  font-weight: 600;
}
.settings-page-title {
  font-size: 26px;
  font-weight: 600;
}
.settings-title-box {
  padding: 2px 6px;
  border-radius: 6px;
}
.settings-title-box:focus {
  box-shadow: 0 0 0 2px #0067C0;
}
.settings-scope {
  font-size: 13px;
}
.settings-groups {
  margin-top: 4px;
}
.settings-group-title {
  font-size: 16px;
  font-weight: 600;
  color: #1B1B1F;
}
.settings-group-card {
  background-color: #FFFFFF;
  border-radius: 12px;
  border-width: 1px;
  border-style: solid;
  border-color: #D7DCE8;
}
.settings-setting-row {
  min-height: 48px;
  padding: 12px 16px;
  border-radius: 8px;
  border-bottom-width: 1px;
  border-bottom-style: solid;
  border-bottom-color: #D7DCE8;
}
.settings-setting-row.settings-row-first {
  border-top-left-radius: 12px;
  border-top-right-radius: 12px;
}
.settings-setting-row.settings-row-last {
  border-bottom-left-radius: 12px;
  border-bottom-right-radius: 12px;
  border-bottom-width: 0;
}
.settings-row-title {
  font-size: 14px;
  font-weight: 500;
  color: #1B1B1F;
}
.settings-row-scope {
  font-size: 13px;
  color: #5D6470;
}
.settings-row-separator {
  font-size: 13px;
  color: #5D6470;
}
.settings-row-detail {
  font-size: 12px;
  color: #5D6470;
}
.settings-row-state {
  font-size: 12px;
  font-weight: 600;
  color: #5D6470;
}
.settings-row-labels:focus {
  box-shadow: 0 0 0 2px #0067C0;
  border-radius: 6px;
}
.settings-setting-row.settings-row-disabled,
.settings-setting-row.settings-row-readonly {
  background-color: transparent;
}
.settings-row-disabled .settings-row-title,
.settings-row-disabled .settings-row-scope,
.settings-row-disabled .settings-row-separator,
.settings-row-disabled .settings-row-detail,
.settings-row-disabled .settings-row-state {
  color: #5D6470;
}
.settings-setting-row.settings-row-waiting {
  background-color: #FFF4D6;
  box-shadow: inset 3px 0 0 #1B1B1F;
}
.settings-setting-row.settings-row-waiting .settings-row-state {
  color: #1B1B1F;
}
.settings-setting-row.settings-row-rejected,
.settings-setting-row.settings-row-failed,
.settings-setting-row.settings-row-unknown {
  background-color: #FFEBED;
  box-shadow: inset 3px 0 0 #B3261E;
}
.settings-setting-row.settings-row-rejected .settings-row-state,
.settings-setting-row.settings-row-failed .settings-row-state,
.settings-setting-row.settings-row-unknown .settings-row-state,
.settings-setting-row.settings-row-rejected .settings-row-detail,
.settings-setting-row.settings-row-failed .settings-row-detail,
.settings-setting-row.settings-row-unknown .settings-row-detail {
  color: #B3261E;
}
.settings-setting-row.settings-row-partial {
  background-color: #FFF4D6;
  box-shadow: inset 3px 0 0 #B3261E;
}
.settings-setting-row.settings-row-partial .settings-row-state,
.settings-setting-row.settings-row-partial .settings-row-detail {
  color: #B3261E;
}
.settings-setting-row.settings-row-success {
  background-color: #FFFFFF;
  box-shadow: inset 3px 0 0 #087F5B;
}
.settings-setting-row.settings-row-success .settings-row-state {
  color: #087F5B;
}
.settings-sample-preview {
  margin-bottom: 8px;
}
.settings-sample-title {
  font-size: 13px;
  font-weight: 600;
}
.settings-sample-stage {
  border-radius: 14px;
  padding: 8px;
  background-color: #F3F5FB;
}
.settings-sample-stage.sample-light {
  background-color: #F3F5FB;
}
.settings-sample-stage.sample-dark {
  background-color: #1C1D20;
}
.settings-sample-stage.sample-hc {
  background-color: @theme_bg_color;
  border-width: 2px;
  border-style: solid;
  border-color: @theme_fg_color;
}
.settings-sample-card {
  border-radius: 10px;
  padding: 8px;
  background-color: rgba(255, 255, 255, 0.72);
  color: #1B1B1F;
}
.settings-sample-card.sample-light {
  background-color: rgba(255, 255, 255, 0.72);
  color: #1B1B1F;
}
.settings-sample-card.sample-dark {
  background-color: rgba(43, 45, 49, 0.72);
  color: #F5F5F5;
}
.settings-sample-card.sample-hc {
  background-color: @theme_bg_color;
  color: @theme_fg_color;
  border-width: 2px;
  border-style: solid;
  border-color: @theme_fg_color;
}
.settings-sample-card.sample-reduce-transparency.sample-light {
  background-color: #FFFFFF;
}
.settings-sample-card.sample-reduce-transparency.sample-dark {
  background-color: #2B2D31;
}
.settings-sample-card.sample-reduce-transparency.sample-hc {
  background-color: @theme_bg_color;
}
.settings-sample-card.sample-large-text,
.settings-sample-card.sample-large-text label {
  font-size: 17px;
}
.settings-sample-card.sample-reduce-motion,
.settings-sample-card.sample-reduce-motion * {
  transition: none;
  animation: none;
}
.settings-sample-accent-row {
  margin-bottom: 4px;
}
.settings-sample-accent {
  border-radius: 999px;
  min-width: 10px;
  background-color: #0067C0;
}
.settings-sample-accent.sample-accent-teal {
  background-color: #0F7B7F;
}
.settings-sample-accent.sample-accent-purple {
  background-color: #6B4FA8;
}
.settings-sample-accent.sample-accent-orange {
  background-color: #B85C00;
}
.settings-sample-card.sample-dark .settings-sample-accent {
  background-color: #8AB4F8;
}
.settings-sample-card.sample-dark .settings-sample-accent.sample-accent-teal {
  background-color: #5CC9CE;
}
.settings-sample-card.sample-dark .settings-sample-accent.sample-accent-purple {
  background-color: #B69CFF;
}
.settings-sample-card.sample-dark .settings-sample-accent.sample-accent-orange {
  background-color: #FFB86B;
}
.settings-sample-card.sample-hc .settings-sample-accent {
  background-color: @theme_fg_color;
}
.settings-sample-accent-label {
  font-size: 12px;
}
.settings-sample-wallpaper {
  border-radius: 8px;
  min-height: 96px;
  background-color: #F8F9FC;
}
.settings-sample-wallpaper.sample-dark {
  background-color: #202124;
}
.settings-sample-wallpaper.sample-hc {
  background-color: @theme_bg_color;
}
.settings-sample-wallpaper picture {
  border-radius: 8px;
}
.settings-sample-wallpaper-empty {
  color: #5D6470;
  font-size: 13px;
}
.settings-sample-wallpaper-empty.sample-dark {
  color: #C4C7CC;
}
.settings-sample-wallpaper-empty.sample-hc {
  color: @theme_fg_color;
}
.settings-wide .settings-sidebar {
  padding: 0;
}
.settings-narrow .settings-sidebar {
  padding: 8px 12px;
}
.settings-light .settings-sidebar {
  background-color: #F3F5FB;
  border-right-width: 1px;
  border-right-style: solid;
  border-right-color: #D7DCE8;
}
.settings-light .settings-content {
  background-color: #F8F9FC;
  color: #1B1B1F;
}
.settings-light .settings-page-title {
  color: #1B1B1F;
}
.settings-light .settings-scope {
  color: #5D6470;
}
.settings-dark {
  background-color: #1C1D20;
}
.settings-dark .settings-sidebar {
  background-color: #1C1D20;
  border-right-width: 1px;
  border-right-style: solid;
  border-right-color: #4A4D54;
}
.settings-dark .settings-content {
  background-color: #202124;
  color: #F5F5F5;
}
.settings-dark .settings-page-title {
  color: #F5F5F5;
}
.settings-dark .settings-scope {
  color: #C4C7CC;
}
.settings-dark .settings-group-card {
  background-color: #2B2D31;
  border-color: #4A4D54;
}
.settings-dark .settings-group-title,
.settings-dark .settings-row-title {
  color: #F5F5F5;
}
.settings-dark .settings-row-scope,
.settings-dark .settings-row-separator,
.settings-dark .settings-row-detail,
.settings-dark .settings-row-state {
  color: #C4C7CC;
}
.settings-dark .settings-setting-row {
  border-bottom-color: #4A4D54;
}
.settings-dark .settings-setting-row.settings-row-disabled,
.settings-dark .settings-setting-row.settings-row-readonly {
  background-color: transparent;
}
.settings-dark .settings-row-disabled .settings-row-title,
.settings-dark .settings-row-disabled .settings-row-scope,
.settings-dark .settings-row-disabled .settings-row-separator,
.settings-dark .settings-row-disabled .settings-row-detail,
.settings-dark .settings-row-disabled .settings-row-state {
  color: #C4C7CC;
}
.settings-dark .settings-row-readonly .settings-row-state {
  color: #C4C7CC;
}
.settings-dark .settings-setting-row.settings-row-waiting {
  background-color: #4D4024;
  box-shadow: inset 3px 0 0 #F5F5F5;
}
.settings-dark .settings-setting-row.settings-row-waiting .settings-row-state {
  color: #F5F5F5;
}
.settings-dark .settings-setting-row.settings-row-rejected,
.settings-dark .settings-setting-row.settings-row-failed,
.settings-dark .settings-setting-row.settings-row-unknown {
  background-color: #4E2B2F;
  box-shadow: inset 3px 0 0 #FFB4AB;
}
.settings-dark .settings-setting-row.settings-row-partial {
  background-color: #4D4024;
  box-shadow: inset 3px 0 0 #FFB4AB;
}
.settings-dark .settings-setting-row.settings-row-rejected .settings-row-state,
.settings-dark .settings-setting-row.settings-row-failed .settings-row-state,
.settings-dark .settings-setting-row.settings-row-unknown .settings-row-state,
.settings-dark .settings-setting-row.settings-row-partial .settings-row-state,
.settings-dark .settings-setting-row.settings-row-rejected .settings-row-detail,
.settings-dark .settings-setting-row.settings-row-failed .settings-row-detail,
.settings-dark .settings-setting-row.settings-row-unknown .settings-row-detail,
.settings-dark .settings-setting-row.settings-row-partial .settings-row-detail {
  color: #FFB4AB;
}
.settings-dark .settings-setting-row.settings-row-success {
  background-color: #2B2D31;
  box-shadow: inset 3px 0 0 #8BD5B3;
}
.settings-dark .settings-setting-row.settings-row-success .settings-row-state {
  color: #8BD5B3;
}
.settings-dark .settings-title-box:focus {
  box-shadow: 0 0 0 2px #8AB4F8;
}
.settings-dark .settings-row-labels:focus {
  box-shadow: 0 0 0 2px #8AB4F8;
}
.settings-hc {
  background-color: @theme_bg_color;
  color: @theme_fg_color;
}
.settings-hc .settings-sidebar,
.settings-hc .settings-content {
  background-color: @theme_bg_color;
  color: @theme_fg_color;
}
.settings-hc .settings-sidebar {
  border-right-width: 2px;
  border-right-style: solid;
  border-right-color: @theme_fg_color;
}
.settings-hc .settings-page-title,
.settings-hc .settings-scope {
  color: @theme_fg_color;
}
.settings-hc .settings-group-card {
  background-color: @theme_bg_color;
  border-width: 2px;
  border-color: @theme_fg_color;
}
.settings-hc .settings-group-title,
.settings-hc .settings-row-title,
.settings-hc .settings-row-scope,
.settings-hc .settings-row-separator,
.settings-hc .settings-row-detail,
.settings-hc .settings-row-state {
  color: @theme_fg_color;
}
.settings-hc .settings-setting-row {
  border-bottom-color: @theme_fg_color;
}
.settings-hc .settings-setting-row.settings-row-disabled,
.settings-hc .settings-setting-row.settings-row-readonly,
.settings-hc .settings-setting-row.settings-row-waiting,
.settings-hc .settings-setting-row.settings-row-rejected,
.settings-hc .settings-setting-row.settings-row-failed,
.settings-hc .settings-setting-row.settings-row-unknown,
.settings-hc .settings-setting-row.settings-row-partial,
.settings-hc .settings-setting-row.settings-row-success {
  background-color: @theme_bg_color;
  box-shadow: inset 4px 0 0 @theme_fg_color;
  color: @theme_fg_color;
}
.settings-hc .settings-setting-row.settings-row-disabled .settings-row-state,
.settings-hc .settings-setting-row.settings-row-readonly .settings-row-state,
.settings-hc .settings-setting-row.settings-row-waiting .settings-row-state,
.settings-hc .settings-setting-row.settings-row-rejected .settings-row-state,
.settings-hc .settings-setting-row.settings-row-failed .settings-row-state,
.settings-hc .settings-setting-row.settings-row-unknown .settings-row-state,
.settings-hc .settings-setting-row.settings-row-partial .settings-row-state,
.settings-hc .settings-setting-row.settings-row-success .settings-row-state {
  color: @theme_fg_color;
}
.settings-hc .settings-title-box:focus {
  box-shadow: 0 0 0 3px @theme_selected_bg_color;
}
.settings-hc .settings-row-labels:focus {
  box-shadow: 0 0 0 3px @theme_selected_bg_color;
}
.settings-narrow .settings-sidebar {
  border-right-width: 0;
  border-bottom-width: 1px;
  border-bottom-style: solid;
  border-bottom-color: #D7DCE8;
}
.settings-dark.settings-narrow .settings-sidebar {
  border-bottom-color: #4A4D54;
}
.settings-hc.settings-narrow .settings-sidebar {
  border-right-width: 0;
  border-bottom-width: 2px;
  border-bottom-style: solid;
  border-bottom-color: @theme_fg_color;
}
.settings-large-text,
.settings-large-text label,
.settings-large-text button,
.settings-large-text entry {
  font-size: 17px;
}
.settings-large-text .settings-window-title {
  font-size: 18px;
}
.settings-large-text .settings-page-title {
  font-size: 32px;
}
.settings-large-text .settings-scope {
  font-size: 16px;
}
.settings-large-text .settings-row-detail {
  font-size: 15px;
}
.settings-large-text .settings-group-title {
  font-size: 20px;
}
.settings-large-text .settings-row-title {
  font-size: 17px;
}
.settings-large-text .settings-row-scope,
.settings-large-text .settings-row-state {
  font-size: 16px;
}
.settings-reduced-motion,
.settings-reduced-motion * {
  transition: none;
  animation: none;
}
"#;

static SHELL_CSS_INSTALLED: std::sync::Once = std::sync::Once::new();

fn install_shell_css() {
    SHELL_CSS_INSTALLED.call_once(|| {
        let Some(display) = gtk4::gdk::Display::default() else {
            return;
        };
        let provider = CssProvider::new();
        provider.load_from_data(SHELL_CSS);
        gtk4::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION + 1,
        );
    });
}

fn self_check() -> Result<String, String> {
    let mut defaults = MemoryStore::new();
    let _ = defaults.set("theme", Some(serde_json::json!("light")), 0);
    let preferences = SettingsPreferences::without_session(
        Box::new(defaults),
        "self-check：缺少 Session 登录有效上下文接口",
    );
    let mut controller = SettingsController::new(
        Box::new(OfflineServices::new("self-check")),
        preferences,
        Box::new(SdkFormatter),
    );
    let mut pages_report = Vec::new();
    for page in PageId::ALL {
        controller.open_page(page);
        let view = controller.render_current();
        if view.controls.is_empty() {
            return Err(format!("page {} rendered no controls", page.id()));
        }
        let counts = pages::availability_counts(&view.controls);
        pages_report.push(format!(
            "{{\"page\":\"{}\",\"title\":\"{}\",\"controls\":{},\"enabled\":{},\"read_only\":{},\"disabled\":{}}}",
            page.id(),
            view.title,
            view.controls.len(),
            counts.get("enabled").copied().unwrap_or(0),
            counts.get("read_only").copied().unwrap_or(0),
            counts.get("disabled").copied().unwrap_or(0),
        ));
    }
    Ok(format!(
        "{{\"version\":\"{}\",\"pages\":[{}]}}",
        luwe_settings::version(),
        pages_report.join(",")
    ))
}

#[cfg(test)]
mod tests {
    use super::{
        confirmation_focus_target, find_button, find_entry, find_widget_by_name, focused_name,
        focused_row_title, live_search_widget_matches, parse_launch_options,
        restore_focus_after_sync, sample_accent_class, sample_card_classes,
        sample_preview_caption_lines, sdk_event_superseded_by_host_search, shell_classes,
        EntrySnapshot, FieldState, LaunchOptions, Orientation, RowLayout, RowWidget, WindowUi,
        PAGE_FOCUS_NAME, ROW_STATE_CLASSES, SHELL_CSS,
    };
    use gtk4::prelude::*;
    use luwe_sdk_controls::{
        AccessibilityPreferences, ActionId, Control, DisplayTokens, Theme, UserEvent,
        UserEventKind, View,
    };
    use luwe_settings::controller::{
        EffectiveAccessibilityPreferences, SamplePreview, SettingsController,
    };
    use luwe_settings::locale::SdkFormatter;
    use luwe_settings::model::{PageId, SaveScope};
    use luwe_settings::preferences::{
        keys, MemoryStore, PreferenceStore, SettingsPreferences, StoreError,
    };
    use luwe_settings::presentation::SettingRow;
    use luwe_settings::services::fake::{domain_state, resource, snapshot_map, FakeServices};
    use luwe_settings::services::OfflineServices;
    use std::cell::RefCell;
    use std::collections::BTreeMap;
    use std::rc::Rc;

    #[derive(Clone)]
    struct SharedStore(Rc<RefCell<MemoryStore>>);

    impl PreferenceStore for SharedStore {
        fn revision(&self) -> u64 {
            self.0.borrow().revision()
        }

        fn get(&self, key: &str) -> Option<serde_json::Value> {
            self.0.borrow().get(key)
        }

        fn entries(&self) -> BTreeMap<String, serde_json::Value> {
            PreferenceStore::entries(&*self.0.borrow())
        }

        fn set(
            &mut self,
            key: &str,
            value: Option<serde_json::Value>,
            expected_revision: u64,
        ) -> Result<u64, StoreError> {
            self.0.borrow_mut().set(key, value, expected_revision)
        }

        fn set_many(
            &mut self,
            entries: &[(String, Option<serde_json::Value>)],
            expected_revision: u64,
        ) -> Result<u64, StoreError> {
            self.0.borrow_mut().set_many(entries, expected_revision)
        }
    }

    #[test]
    fn launch_options_parse_known_flags_and_reject_unknown() {
        assert_eq!(
            parse_launch_options(Vec::<String>::new()).unwrap(),
            LaunchOptions::default()
        );
        let narrow = parse_launch_options(["--narrow".to_string()]).unwrap();
        assert!(narrow.narrow);
        assert!(!narrow.self_check);
        assert!(!narrow.version);
        assert!(
            parse_launch_options(["--self-check".to_string()])
                .unwrap()
                .self_check
        );
        assert!(
            parse_launch_options(["--version".to_string()])
                .unwrap()
                .version
        );
        assert!(parse_launch_options(["not-a-flag".to_string()]).is_err());
    }

    #[test]
    fn host_search_drops_only_sdk_search_enter_and_passes_navigation() {
        // Navigation rows emit one activation for pointer and one for keyboard;
        // the host must forward both so neither click nor Enter is swallowed.
        assert!(!sdk_event_superseded_by_host_search(
            true,
            &UserEvent {
                model_revision: 1,
                action_id: ActionId::new("nav:network"),
                kind: UserEventKind::Activated,
            }
        ));
        assert!(!sdk_event_superseded_by_host_search(
            false,
            &UserEvent {
                model_revision: 1,
                action_id: ActionId::new("nav:network"),
                kind: UserEventKind::Activated,
            }
        ));
        assert!(!sdk_event_superseded_by_host_search(
            true,
            &UserEvent {
                model_revision: 1,
                action_id: ActionId::new("appearance.save:login"),
                kind: UserEventKind::Activated,
            }
        ));
        let search_enter = UserEvent {
            model_revision: 1,
            action_id: ActionId::new("search:query"),
            kind: UserEventKind::FieldEditRequested {
                value: "wifi".into(),
            },
        };
        assert!(sdk_event_superseded_by_host_search(true, &search_enter));
        assert!(!sdk_event_superseded_by_host_search(false, &search_enter));
        assert!(!sdk_event_superseded_by_host_search(
            true,
            &UserEvent {
                model_revision: 1,
                action_id: ActionId::new("appearance.wallpaper"),
                kind: UserEventKind::FieldEditRequested {
                    value: "/tmp/wallpaper.png".into(),
                },
            }
        ));
    }

    #[test]
    fn live_search_reuses_widget_only_for_same_text_and_presentation() {
        let light = DisplayTokens {
            theme: Theme::Light,
        };
        let dark = DisplayTokens { theme: Theme::Dark };
        let calm = AccessibilityPreferences {
            reduced_motion: false,
        };
        let reduced = AccessibilityPreferences {
            reduced_motion: true,
        };
        let model = FieldState {
            model_value: Some("wifi".into()),
            enabled: true,
        };
        let captured = EntrySnapshot {
            text: "wifi".into(),
            position: 4,
        };
        assert!(live_search_widget_matches(
            true,
            &light,
            &calm,
            &light,
            &calm,
            Some(&model),
            Some(&captured),
        ));
        assert!(!live_search_widget_matches(
            true,
            &light,
            &calm,
            &dark,
            &calm,
            Some(&model),
            Some(&captured),
        ));
        assert!(!live_search_widget_matches(
            true,
            &light,
            &calm,
            &light,
            &reduced,
            Some(&model),
            Some(&captured),
        ));

        let stale = FieldState {
            model_value: Some("wi".into()),
            enabled: true,
        };
        assert!(!live_search_widget_matches(
            true,
            &light,
            &calm,
            &light,
            &calm,
            Some(&stale),
            Some(&captured),
        ));
        let disabled = FieldState {
            model_value: Some("wifi".into()),
            enabled: false,
        };
        assert!(!live_search_widget_matches(
            true,
            &light,
            &calm,
            &light,
            &calm,
            Some(&disabled),
            Some(&captured),
        ));
        assert!(!live_search_widget_matches(
            false,
            &light,
            &calm,
            &light,
            &calm,
            Some(&model),
            Some(&captured),
        ));
    }

    #[test]
    fn confirmation_close_returns_to_trigger_or_heading() {
        assert_eq!(
            confirmation_focus_target(Some("focus:action:power.suspend")),
            "focus:action:power.suspend"
        );
        assert_eq!(confirmation_focus_target(None), PAGE_FOCUS_NAME);
        assert_eq!(confirmation_focus_target(Some("")), PAGE_FOCUS_NAME);
    }

    #[test]
    fn host_shell_classes_follow_effective_theme_and_accessibility() {
        let off = EffectiveAccessibilityPreferences::default();
        assert_eq!(
            shell_classes(Theme::Light, &off, false),
            vec!["settings-light", "settings-wide"]
        );
        assert_eq!(
            shell_classes(Theme::Dark, &off, true),
            vec!["settings-dark", "settings-narrow"]
        );
        let all = EffectiveAccessibilityPreferences {
            large_text: true,
            high_contrast: true,
            reduce_transparency: true,
            reduce_motion: true,
        };
        assert_eq!(
            shell_classes(Theme::HighContrast, &all, false),
            vec![
                "settings-hc",
                "settings-large-text",
                "settings-reduced-motion",
                "settings-wide",
            ]
        );
    }

    #[test]
    fn host_frame_css_uses_frozen_26h2_tokens() {
        for token in [
            "#F3F5FB", "#F8F9FC", "#FFFFFF", "#D7DCE8", "#1B1B1F", "#5D6470", "#0067C0", "#1C1D20",
            "#202124", "#2B2D31", "#4A4D54", "#F5F5F5", "#C4C7CC", "#8AB4F8",
        ] {
            assert!(SHELL_CSS.contains(token), "missing 26H2 token {token}");
        }
        for legacy in [
            "#EFF2F9", "#202431", "#1C2027", "#555E6B", "#C5CBD6", "#F6F7FA", "#0F6CBD", "#78BFFF",
        ] {
            assert!(
                !SHELL_CSS.contains(legacy),
                "legacy P06 value {legacy} still in host CSS"
            );
        }
        assert!(SHELL_CSS.contains(".settings-large-text label"));
        assert!(!SHELL_CSS.contains(".settings-reduce-transparency .settings-sample-card"));
        assert!(SHELL_CSS.contains(".settings-sample-card.sample-reduce-transparency.sample-light"));
        assert!(SHELL_CSS.contains(".settings-sample-card.sample-reduce-transparency.sample-dark"));
        assert!(SHELL_CSS.contains(".settings-sample-card.sample-reduce-transparency.sample-hc"));
    }

    #[test]
    fn host_group_css_uses_frozen_surfaces_and_distinct_row_states() {
        for selector in [
            ".settings-group-title",
            ".settings-group-card",
            ".settings-setting-row",
            ".settings-row-title",
            ".settings-row-scope",
            ".settings-row-state",
            ".settings-row-disabled",
            ".settings-row-readonly",
            ".settings-row-waiting",
            ".settings-row-rejected",
            ".settings-row-partial",
            ".settings-row-failed",
            ".settings-row-unknown",
            ".settings-row-success",
        ] {
            assert!(
                SHELL_CSS.contains(selector),
                "missing group selector {selector}"
            );
        }
        for token in [
            "#FFF4D6", "#4D4024", "#FFEBED", "#4E2B2F", "#B3261E", "#FFB4AB", "#087F5B", "#8BD5B3",
        ] {
            assert!(SHELL_CSS.contains(token), "missing row state token {token}");
        }
        assert!(SHELL_CSS.contains("border-radius: 12px"));
        assert!(SHELL_CSS.contains("min-height: 48px"));
        assert!(SHELL_CSS.contains("padding: 12px 16px"));
        assert!(SHELL_CSS.contains("@theme_bg_color"));
        assert!(SHELL_CSS.contains("@theme_fg_color"));
        assert!(!SHELL_CSS.contains(".luwe-"));
        assert!(!SHELL_CSS.contains("#EFF2F9"));
        assert!(!SHELL_CSS.contains("#202431"));
        assert!(!SHELL_CSS.contains("#1C2027"));
        assert!(!SHELL_CSS.contains("#0F6CBD"));

        assert_eq!(luwe_settings::presentation::GROUP_GAP, 16);
        assert_eq!(luwe_settings::presentation::GROUP_HEADING_GAP, 8);
        assert_eq!(luwe_settings::presentation::ROW_MIN_HEIGHT, 48);
        assert_eq!(luwe_settings::presentation::ROW_HORIZONTAL_SPACING, 12);
        assert_eq!(luwe_settings::presentation::ROW_VERTICAL_SPACING, 8);
    }

    /// One compound selector: an optional element name plus its classes.
    struct Compound {
        element: Option<String>,
        classes: Vec<String>,
    }

    /// A rule of the host CSS cascade: selectors with their declarations.
    struct CssRule {
        selectors: Vec<Vec<Compound>>,
        declarations: Vec<(String, String)>,
    }

    /// Parse `SHELL_CSS` into ordered rules. Each rule keeps its declaration
    /// order; selectors are grouped by comma, compounds by whitespace.
    fn parse_css_rules(css: &str) -> Vec<CssRule> {
        let mut rules = Vec::new();
        let mut rest = css;
        while let Some(open) = rest.find('{') {
            let selectors_text = &rest[..open];
            let close = rest[open + 1..]
                .find('}')
                .map(|offset| open + 1 + offset)
                .expect("every { has a } in SHELL_CSS");
            let body = &rest[open + 1..close];
            let selectors = selectors_text
                .split(',')
                .map(str::trim)
                .filter(|selector| !selector.is_empty())
                .map(|selector| {
                    selector
                        .split_whitespace()
                        .map(|compound| {
                            let parts = compound.split('.').map(str::to_string).collect::<Vec<_>>();
                            let (element, classes) =
                                parts
                                    .split_first()
                                    .map_or((None, Vec::new()), |(first, rest)| {
                                        if first.is_empty() {
                                            (None, rest.to_vec())
                                        } else {
                                            (Some(first.clone()), rest.to_vec())
                                        }
                                    });
                            Compound { element, classes }
                        })
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<_>>();
            let declarations = body
                .split(';')
                .filter_map(|declaration| {
                    let (property, value) = declaration.split_once(':')?;
                    Some((property.trim().to_string(), value.trim().to_string()))
                })
                .collect::<Vec<_>>();
            if selectors.is_empty() {
                continue;
            }
            rules.push(CssRule {
                selectors,
                declarations,
            });
            rest = &rest[close + 1..];
        }
        rules
    }

    fn specificity(compound: &Compound) -> (u32, u32) {
        (
            compound.classes.len() as u32,
            u32::from(compound.element.is_some()),
        )
    }

    fn compound_matches(compound: &Compound, element_classes: &[&str]) -> bool {
        compound
            .classes
            .iter()
            .all(|class| element_classes.contains(&class.as_str()))
    }

    fn selector_matches(selector: &[Compound], chain: &[Vec<&str>]) -> bool {
        // Right-to-left descendant matching: each compound of the selector
        // must find a matching element at or before the previous compound.
        let target = match selector.last() {
            Some(last) => last,
            None => return false,
        };
        if !compound_matches(target, chain.last().expect("chain is non-empty")) {
            return false;
        }
        let mut search_from = chain.len() - 1;
        for compound in selector.iter().rev().skip(1) {
            let mut found = false;
            for index in (0..search_from).rev() {
                if compound_matches(compound, &chain[index]) {
                    found = true;
                    search_from = index;
                    break;
                }
            }
            if !found {
                return false;
            }
        }
        true
    }

    /// Resolves the effective declaration value for the final element of a
    /// class chain: highest specificity wins, then rule order.
    fn resolve_css(rules: &[CssRule], chain: &[Vec<&str>], property: &str) -> Option<String> {
        let mut winner: Option<((u32, u32), usize, String)> = None;
        for (order, rule) in rules.iter().enumerate() {
            for selector in &rule.selectors {
                if !selector_matches(selector, chain) {
                    continue;
                }
                for (decl_property, value) in &rule.declarations {
                    if decl_property == property {
                        let spec = selector
                            .iter()
                            .map(specificity)
                            .fold((0, 0), |acc, spec| (acc.0 + spec.0, acc.1 + spec.1));
                        let candidate = (spec, order, value.clone());
                        if winner
                            .as_ref()
                            .is_none_or(|(spec_before, order_before, _)| {
                                spec > *spec_before
                                    || (spec == *spec_before && order >= *order_before)
                            })
                        {
                            winner = Some(candidate);
                        }
                    }
                }
            }
        }
        winner.map(|(_, _, value)| value)
    }

    #[test]
    fn host_group_css_resolves_theme_foreground_for_every_high_contrast_state() {
        let rules = parse_css_rules(SHELL_CSS);
        for state in [
            "disabled", "readonly", "waiting", "rejected", "failed", "unknown", "partial",
            "success",
        ] {
            let state_class = format!("settings-row-{state}");
            let chain = vec![
                vec!["settings-root", "settings-hc"],
                vec!["settings-setting-row", state_class.as_str()],
                vec!["settings-row-state"],
            ];
            assert_eq!(
                resolve_css(&rules, &chain, "color"),
                Some("@theme_fg_color".to_string()),
                "high-contrast {state} badge must use the effective foreground"
            );
            let chain = vec![
                vec!["settings-root", "settings-hc"],
                vec!["settings-setting-row", state_class.as_str()],
            ];
            assert_eq!(
                resolve_css(&rules, &chain, "background-color"),
                Some("@theme_bg_color".to_string()),
                "high-contrast {state} row must stay on the system canvas"
            );
            assert_eq!(
                resolve_css(&rules, &chain, "box-shadow"),
                Some("inset 4px 0 0 @theme_fg_color".to_string()),
                "high-contrast {state} row must keep a non-color state bar"
            );
        }
        for (theme, expected_title) in [("settings-light", "#5D6470"), ("settings-dark", "#C4C7CC")]
        {
            let chain = vec![
                vec!["settings-root", theme],
                vec!["settings-setting-row", "settings-row-disabled"],
                vec!["settings-row-title"],
            ];
            assert_eq!(
                resolve_css(&rules, &chain, "color"),
                Some(expected_title.to_string()),
                "{theme} disabled row title stays secondary without a dashed outline"
            );
        }
        for (theme, expected_ring) in [
            ("settings-light", "0 0 0 2px #0067C0"),
            ("settings-dark", "0 0 0 2px #8AB4F8"),
            ("settings-hc", "0 0 0 3px @theme_selected_bg_color"),
        ] {
            let chain = vec![
                vec!["settings-root", theme],
                vec!["settings-row-labels:focus"],
            ];
            assert_eq!(
                resolve_css(&rules, &chain, "box-shadow"),
                Some(expected_ring.to_string()),
                "{theme} row title must show a visible focus ring"
            );
        }
    }

    #[test]
    fn host_group_css_light_and_dark_badge_colors_are_distinct_per_state() {
        let rules = parse_css_rules(SHELL_CSS);
        let state_classes = [
            ("disabled", "#5D6470"),
            ("readonly", "#5D6470"),
            ("waiting", "#1B1B1F"),
            ("rejected", "#B3261E"),
            ("failed", "#B3261E"),
            ("unknown", "#B3261E"),
            ("partial", "#B3261E"),
            ("success", "#087F5B"),
        ];
        for (state, expected) in state_classes {
            let state_class = format!("settings-row-{state}");
            let chain = vec![
                vec!["settings-root", "settings-light"],
                vec!["settings-setting-row", state_class.as_str()],
                vec!["settings-row-state"],
            ];
            assert_eq!(
                resolve_css(&rules, &chain, "color"),
                Some(expected.to_string()),
                "light {state} badge color"
            );
        }
        let dark = [
            ("disabled", "#C4C7CC"),
            ("readonly", "#C4C7CC"),
            ("waiting", "#F5F5F5"),
            ("rejected", "#FFB4AB"),
            ("failed", "#FFB4AB"),
            ("unknown", "#FFB4AB"),
            ("partial", "#FFB4AB"),
            ("success", "#8BD5B3"),
        ];
        for (state, expected) in dark {
            let state_class = format!("settings-row-{state}");
            let chain = vec![
                vec!["settings-root", "settings-dark"],
                vec!["settings-setting-row", state_class.as_str()],
                vec!["settings-row-state"],
            ];
            assert_eq!(
                resolve_css(&rules, &chain, "color"),
                Some(expected.to_string()),
                "dark {state} badge color"
            );
        }
    }

    fn sample_property_row(control_id: &str, title: &str, scope: Option<&str>) -> SettingRow {
        let control = luwe_settings::model::field_control(
            control_id,
            control_id,
            title,
            Some("%"),
            scope,
            Some("80"),
            luwe_sdk_controls::Availability::Enabled,
            None,
        );
        SettingRow {
            control_id: control_id.to_string(),
            control,
            layout: RowLayout::Property,
            outcome: None,
            state: luwe_settings::presentation::RowVisualState::Default,
            state_text: None,
            title: Some(title.to_string()),
            scope: scope.map(str::to_string),
            detail: None,
        }
    }

    fn sample_split_action_row(control_id: &str, title: &str, scope: &str) -> SettingRow {
        let control = luwe_settings::model::button_control(
            control_id,
            control_id,
            title,
            luwe_sdk_controls::Availability::Enabled,
            luwe_sdk_controls::BusinessStatus::Idle,
            None,
        );
        SettingRow {
            control_id: control_id.to_string(),
            control,
            layout: RowLayout::SplitAction,
            outcome: None,
            state: luwe_settings::presentation::RowVisualState::Default,
            state_text: None,
            title: Some(title.to_string()),
            scope: Some(scope.to_string()),
            detail: None,
        }
    }

    fn box_children(container: &gtk4::Box) -> Vec<gtk4::Widget> {
        let mut children = Vec::new();
        let mut child = container.first_child();
        while let Some(widget) = child {
            child = widget.next_sibling();
            children.push(widget);
        }
        children
    }

    #[gtk4::test]
    fn gtk_property_row_widens_label_left_and_value_right_and_folds_narrow() {
        let mut row = RowWidget::new(RowLayout::Property);
        let sample = sample_property_row(
            "display.brightness.DP-1",
            "背光 · DP-1 (%)",
            Some("本席 · 该输出"),
        );
        row.update(&sample, false);
        assert_eq!(row.root.orientation(), Orientation::Horizontal);
        let labels = row.labels.clone().expect("property rows own a labels box");
        let control_box = row.control_box.clone();
        let labels_widget: gtk4::Widget = labels.clone().upcast();
        let control_widget: gtk4::Widget = control_box.clone().upcast();
        let root_widget: gtk4::Widget = row.root.clone().upcast();
        assert_eq!(labels_widget.parent(), Some(root_widget.clone()));
        assert_eq!(control_widget.parent(), Some(root_widget));
        let children = box_children(&row.root);
        let label_index = children
            .iter()
            .position(|child| *child == labels_widget)
            .unwrap();
        let control_index = children
            .iter()
            .position(|child| *child == control_widget)
            .unwrap();
        assert!(
            label_index < control_index,
            "wide property row puts labels left and value/editor right"
        );
        // The value box must sit at the trailing edge, not stack under labels.
        assert_eq!(control_box.halign(), gtk4::Align::End);
        assert!(row.title.clone().unwrap().text().contains("背光"));
        assert_eq!(row.scope.clone().unwrap().text().as_str(), "本席 · 该输出");

        row.update(&sample, true);
        assert_eq!(row.root.orientation(), Orientation::Vertical);
        assert_eq!(control_box.halign(), gtk4::Align::Fill);
    }

    fn bind_field(
        control_id: &str,
        action_id: &str,
        name: &str,
        unit: Option<&str>,
        scope: Option<&str>,
        value: Option<&str>,
        availability: luwe_sdk_controls::Availability,
    ) -> View {
        let model = luwe_settings::model::field_control(
            control_id,
            action_id,
            name,
            unit,
            scope,
            value,
            availability,
            None,
        );
        Control::bind(
            model,
            DisplayTokens {
                theme: Theme::Light,
            },
            AccessibilityPreferences {
                reduced_motion: false,
            },
            1,
        )
        .expect("sdk field binds")
    }

    fn find_label_with_text(widget: &gtk4::Widget, text: &str) -> Option<gtk4::Widget> {
        if let Ok(label) = widget.clone().downcast::<gtk4::Label>() {
            if label.text().as_str() == text {
                return Some(widget.clone());
            }
        }
        let mut child = widget.first_child();
        while let Some(candidate) = child {
            if let Some(found) = find_label_with_text(&candidate, text) {
                return Some(found);
            }
            child = candidate.next_sibling();
        }
        None
    }

    fn is_descendant_of(widget: &gtk4::Widget, ancestor: &gtk4::Widget) -> bool {
        let mut current = widget.parent();
        while let Some(parent) = current {
            if &parent == ancestor {
                return true;
            }
            current = parent.parent();
        }
        false
    }

    fn collect_widgets_with_class(
        widget: &gtk4::Widget,
        class: &str,
        found: &mut Vec<gtk4::Widget>,
    ) {
        if widget.has_css_class(class) {
            found.push(widget.clone());
        }
        let mut child = widget.first_child();
        while let Some(candidate) = child {
            collect_widgets_with_class(&candidate, class, found);
            child = candidate.next_sibling();
        }
    }

    #[gtk4::test]
    fn gtk_property_row_mounts_real_sdk_readonly_value_and_hides_duplicate_heading() {
        let mut row = RowWidget::new(RowLayout::Property);
        let sample = sample_property_row(
            "display.brightness.DP-1",
            "背光 · DP-1 (%)",
            Some("本席 · 该输出"),
        );
        let view = bind_field(
            "display.brightness.DP-1",
            "display.brightness:DP-1",
            "背光 · DP-1 (%)",
            Some("%"),
            Some("本席 · 该输出"),
            Some("80"),
            luwe_sdk_controls::Availability::ReadOnly {
                reason: "只读".into(),
            },
        );
        row.update(&sample, false);
        row.attach_control(view.widget());

        let control_box = row.control_box.clone();
        let mounted: gtk4::Widget = view.widget().clone();
        assert_eq!(
            mounted.parent(),
            Some(control_box.upcast_ref::<gtk4::Widget>().clone()),
            "the real SDK view must be mounted into the row control box"
        );
        // A read-only value mounts as a value label, not an editable entry.
        assert!(
            find_entry(view.widget()).is_none(),
            "read-only field must not mount an entry"
        );
        assert!(
            find_label_with_text(view.widget(), "80").is_some(),
            "read-only value label with the model value must mount"
        );
        // The SDK's own heading is a duplicate on property rows; the host
        // title box carries the visible owning title instead.
        let hidden = find_widget_by_name(view.widget(), "focus:heading")
            .expect("sdk view owns a focus heading");
        assert!(
            !hidden.is_visible(),
            "duplicate SDK heading must stay hidden"
        );
        assert!(!hidden.is_focusable(), "hidden heading must not take focus");
        let title_box = find_widget_by_name(
            row.root.upcast_ref::<gtk4::Widget>(),
            "focus:row-title:display.brightness.DP-1",
        )
        .expect("host row title box is named for focus return");
        assert!(title_box.is_visible());
        assert!(title_box.is_focusable());
    }

    #[gtk4::test]
    fn gtk_property_row_folds_real_mounted_editor_in_narrow_window() {
        let mut row = RowWidget::new(RowLayout::Property);
        let sample = sample_property_row(
            "display.brightness.DP-1",
            "背光 · DP-1 (%)",
            Some("本席 · 该输出"),
        );
        let view = bind_field(
            "display.brightness.DP-1",
            "display.brightness:DP-1",
            "背光 · DP-1 (%)",
            Some("%"),
            Some("本席 · 该输出"),
            Some("80"),
            luwe_sdk_controls::Availability::Enabled,
        );
        row.update(&sample, false);
        row.attach_control(view.widget());
        let control_box = row.control_box.clone();
        let mounted: gtk4::Widget = view.widget().clone();
        assert_eq!(
            mounted.parent(),
            Some(control_box.upcast_ref::<gtk4::Widget>().clone()),
            "the real SDK view mounts in the row control box before folding"
        );
        let entry = find_entry(view.widget()).expect("editable field mounts an entry");
        assert!(
            is_descendant_of(entry.upcast_ref::<gtk4::Widget>(), &mounted),
            "editor mounts inside the mounted SDK view"
        );

        row.update(&sample, true);
        assert_eq!(row.root.orientation(), Orientation::Vertical);
        assert_eq!(control_box.halign(), gtk4::Align::Fill);
        // Folding must keep the mounted editor in place, not drop the mount.
        assert!(
            is_descendant_of(entry.upcast_ref::<gtk4::Widget>(), &mounted),
            "narrow folding keeps the mounted editor in the SDK view"
        );
        assert_eq!(
            mounted.parent(),
            Some(control_box.upcast_ref::<gtk4::Widget>().clone()),
            "narrow folding keeps the SDK view mounted in the control box"
        );
    }

    #[gtk4::test]
    fn gtk_focus_returns_to_visible_row_title_when_editor_becomes_readonly() {
        super::install_shell_css();
        let mut row = RowWidget::new(RowLayout::Property);
        let sample = sample_property_row(
            "display.brightness.DP-1",
            "背光 · DP-1 (%)",
            Some("本席 · 该输出"),
        );
        let control_id = "display.brightness.DP-1";
        let action_id = "display.brightness:DP-1";
        let mut view = bind_field(
            control_id,
            action_id,
            "背光 · DP-1 (%)",
            Some("%"),
            Some("本席 · 该输出"),
            Some("80"),
            luwe_sdk_controls::Availability::Enabled,
        );
        row.update(&sample, false);
        row.attach_control(view.widget());

        let root = gtk4::Box::new(Orientation::Vertical, 0);
        root.add_css_class("settings-root");
        root.append(row.root.upcast_ref::<gtk4::Widget>());
        let window = gtk4::Window::new();
        window.set_default_size(360, 620);
        window.set_child(Some(&root));
        window.present();
        let mut spins = 0;
        while !root.is_realized() || !window.is_realized() {
            gtk4::glib::MainContext::default().iteration(false);
            spins += 1;
            assert!(spins < 10_000, "GTK window did not realize");
        }

        let focus_key = format!("focus:action:{action_id}");
        let entry = find_entry(view.widget()).expect("editable field mounts an entry");
        assert!(entry.grab_focus(), "entry accepts focus");
        assert_eq!(
            focused_name(&window),
            Some(focus_key.clone()),
            "focused entry resolves to its focus key"
        );
        let row_title = focused_row_title(&window).expect("focused entry owns a row title");
        assert_eq!(row_title, format!("focus:row-title:{control_id}"));

        // The field becomes read-only: the SDK rebuilds the view without the
        // entry, so the previously focused widget is gone.
        let readonly_model = luwe_settings::model::field_control(
            control_id,
            action_id,
            "背光 · DP-1 (%)",
            Some("%"),
            Some("本席 · 该输出"),
            Some("80"),
            luwe_sdk_controls::Availability::ReadOnly {
                reason: "只读".into(),
            },
            None,
        );
        view.update(
            readonly_model,
            DisplayTokens {
                theme: Theme::Light,
            },
            AccessibilityPreferences {
                reduced_motion: false,
            },
            2,
        )
        .expect("sdk view updates to read-only");
        row.attach_control(view.widget());
        assert!(
            find_entry(view.widget()).is_none(),
            "entry is gone after read-only"
        );

        let restored = restore_focus_after_sync(
            root.upcast_ref::<gtk4::Widget>(),
            &focus_key,
            Some(&format!("focus:row-title:{control_id}")),
        );
        assert!(restored, "focus must return to the row title");
        gtk4::glib::MainContext::default().iteration(false);
        assert_eq!(
            focused_name(&window),
            Some(format!("focus:row-title:{control_id}")),
            "visible row title owns focus"
        );
        assert_ne!(
            focused_name(&window).as_deref(),
            Some("focus:heading"),
            "hidden SDK heading never keeps focus"
        );
    }

    fn brightness_controller(writable: bool) -> SettingsController {
        let output = resource(
            "out-1",
            "output",
            "seat",
            serde_json::json!({
                "brightness": 40.0,
                "max_brightness": 100.0,
                "write_capable": writable
            }),
            &[],
        );
        let map = snapshot_map(
            "display_brightness",
            "online",
            1,
            serde_json::json!({"read_brightness": true, "set_brightness": writable}),
            vec![output],
            "login-gen-1",
            "source-gen-1",
        );
        let preferences =
            SettingsPreferences::new(Box::new(MemoryStore::new()), Box::new(MemoryStore::new()));
        let mut controller = SettingsController::new(
            Box::new(FakeServices::new().with_state(domain_state(&map))),
            preferences,
            Box::new(SdkFormatter),
        );
        controller.open_page(PageId::DisplayLayout);
        controller
    }

    #[gtk4::test]
    fn gtk_render_returns_focus_to_visible_row_title_when_field_becomes_readonly() {
        super::install_shell_css();
        let app = gtk4::Application::builder()
            .application_id("top.tsic.luwe.settings.test.render-focus")
            .build();
        let _ = app.register(None::<&gtk4::gio::Cancellable>);
        let window = gtk4::ApplicationWindow::builder().application(&app).build();
        window.set_default_size(1100, 680);
        let mut ui = WindowUi::new();
        window.set_child(Some(&ui.root));
        ui.render(&brightness_controller(true), &window, None, None);
        window.present();
        let mut spins = 0;
        while !window.is_realized() {
            gtk4::glib::MainContext::default().iteration(false);
            spins += 1;
            assert!(spins < 10_000, "GTK window did not realize");
        }
        let root = window.child().expect("window owns the host root");
        let focus_key = "focus:action:display.brightness:out-1";
        let entry = find_widget_by_name(&root, focus_key)
            .expect("editable brightness field mounts an entry");
        assert!(entry.grab_focus(), "entry accepts focus");
        assert_eq!(
            focused_name(window.upcast_ref::<gtk4::Window>()).as_deref(),
            Some(focus_key)
        );

        // Rendering after the capability is revoked turns the focused editor
        // read-only: its widget disappears and focus must land on the row's
        // visible title, never on the hidden SDK heading (S4).
        ui.render(
            &brightness_controller(false),
            &window,
            None,
            Some(focus_key),
        );
        gtk4::glib::MainContext::default().iteration(false);
        assert!(
            find_widget_by_name(&root, focus_key).is_none(),
            "read-only field drops the mounted editor"
        );
        assert_eq!(
            focused_name(window.upcast_ref::<gtk4::Window>()).as_deref(),
            Some("focus:row-title:display.brightness.out-1"),
            "render returns focus to the visible row title"
        );
        let title = find_widget_by_name(&root, "focus:row-title:display.brightness.out-1")
            .expect("row title is named for focus");
        assert!(title.is_visible() && title.is_focusable());
        let row = title
            .parent()
            .and_then(|mut current| loop {
                if current.has_css_class("settings-setting-row") {
                    break Some(current);
                }
                current = current.parent()?;
            })
            .expect("row title belongs to a setting row");
        let sdk_heading =
            find_widget_by_name(&row, "focus:heading").expect("sdk view keeps its heading node");
        assert!(!sdk_heading.is_visible());
        assert!(!sdk_heading.is_focusable());
    }

    #[gtk4::test]
    fn gtk_render_keeps_content_page_heading_focus_on_unrelated_refresh() {
        super::install_shell_css();
        let app = gtk4::Application::builder()
            .application_id("top.tsic.luwe.settings.test.page-focus")
            .build();
        let _ = app.register(None::<&gtk4::gio::Cancellable>);
        let window = gtk4::ApplicationWindow::builder().application(&app).build();
        window.set_default_size(1100, 680);
        let mut ui = WindowUi::new();
        window.set_child(Some(&ui.root));
        ui.render(&brightness_controller(true), &window, None, None);
        window.present();
        let mut spins = 0;
        while !window.is_realized() {
            gtk4::glib::MainContext::default().iteration(false);
            spins += 1;
            assert!(spins < 10_000, "GTK window did not realize");
        }
        let title_box: gtk4::Widget = ui.title_box.clone().upcast();
        assert!(
            ui.title_box.grab_focus(),
            "content page heading accepts focus"
        );
        assert_eq!(
            gtk4::prelude::GtkWindowExt::focus(window.upcast_ref::<gtk4::Window>()),
            Some(title_box.clone())
        );

        // An unrelated refresh must preserve the still-valid content heading
        // focus instead of re-finding a same-named widget in the sidebar (S4).
        ui.render(
            &brightness_controller(false),
            &window,
            None,
            Some(PAGE_FOCUS_NAME),
        );
        gtk4::glib::MainContext::default().iteration(false);
        assert_eq!(
            gtk4::prelude::GtkWindowExt::focus(window.upcast_ref::<gtk4::Window>()),
            Some(title_box),
            "content page heading keeps focus instead of a same-named sidebar heading"
        );
    }

    #[gtk4::test]
    fn gtk_split_action_row_keeps_host_copy_left_and_button_right() {
        let mut row = RowWidget::new(RowLayout::SplitAction);
        let sample = sample_split_action_row("display.apply", "应用布局候选", "仅此登录");
        row.update(&sample, false);
        assert_eq!(row.root.orientation(), Orientation::Horizontal);
        let labels = row.labels.clone().expect("split rows own a labels box");
        let control_box = row.control_box.clone();
        let labels_widget: gtk4::Widget = labels.clone().upcast();
        let control_widget: gtk4::Widget = control_box.clone().upcast();
        let root_widget: gtk4::Widget = row.root.clone().upcast();
        assert_eq!(labels_widget.parent(), Some(root_widget.clone()));
        assert_eq!(control_widget.parent(), Some(root_widget));
        let children = box_children(&row.root);
        let label_index = children
            .iter()
            .position(|child| *child == labels_widget)
            .unwrap();
        let control_index = children
            .iter()
            .position(|child| *child == control_widget)
            .unwrap();
        assert!(label_index < control_index);
    }

    #[gtk4::test]
    fn gtk_disabled_property_row_hides_sdk_helpers_and_empty_entry() {
        let mut row = RowWidget::new(RowLayout::Property);
        let reason = "尚无 Seatloom 熄屏策略客户端与授权路径";
        let control = luwe_settings::model::field_control(
            "power.timeout.screen",
            "power.timeout.screen",
            "本席屏幕熄灭超时",
            None,
            Some("本席 · Seatloom"),
            None,
            luwe_settings::model::disabled(reason),
            None,
        );
        let sections = luwe_settings::presentation::page_sections(PageId::PowerStorage, &[control]);
        let sample = sections.groups[0].rows[0].clone();
        let view = bind_field(
            "power.timeout.screen",
            "power.timeout.screen",
            "本席屏幕熄灭超时",
            None,
            Some("本席 · Seatloom"),
            None,
            luwe_sdk_controls::Availability::Disabled {
                reason: reason.to_string(),
            },
        );
        row.update(&sample, false);
        row.attach_control(view.widget());

        let entry = find_entry(view.widget()).expect("disabled SDK field mounts an entry");
        assert!(
            !WidgetExt::is_visible(&entry),
            "a disabled field without a model value must not leave an empty entry box"
        );
        let mut helpers = Vec::new();
        collect_widgets_with_class(view.widget(), "luwe-secondary", &mut helpers);
        assert!(
            !helpers.is_empty(),
            "the SDK view still owns the helper nodes that the host suppresses"
        );
        assert!(
            helpers.iter().all(|helper| !helper.is_visible()),
            "SDK helper nodes must be hidden once the host detail line carries the reason"
        );
        let detail = row
            .detail
            .clone()
            .expect("property rows own a detail label");
        assert!(detail.is_visible());
        assert_eq!(
            sample.detail.as_deref(),
            Some(reason),
            "the production presentation derives the disabled reason once"
        );
        assert_eq!(detail.text().as_str(), sample.detail.as_deref().unwrap());
        let title_box = find_widget_by_name(
            row.root.upcast_ref::<gtk4::Widget>(),
            "focus:row-title:power.timeout.screen",
        )
        .expect("host row title box stays focusable");
        assert!(title_box.is_visible() && title_box.is_focusable());
    }

    #[gtk4::test]
    fn gtk_sidebar_keeps_search_label_and_restores_input_focus_after_clear() {
        fn settle() {
            for _ in 0..20 {
                gtk4::glib::MainContext::default().iteration(false);
            }
        }

        fn mounted_search(ui: &WindowUi) -> (gtk4::Widget, gtk4::Entry) {
            let search = ui
                .sidebar_controls
                .views
                .iter()
                .find(|bound| bound.id == "search")
                .expect("wide sidebar mounts the category search");
            let heading = find_widget_by_name(search.view.widget(), "focus:heading")
                .expect("SDK search view owns a heading");
            let entry = find_entry(search.view.widget()).expect("SDK search view owns an entry");
            (heading, entry)
        }

        fn mounted_clear_button(ui: &WindowUi) -> Option<gtk4::Button> {
            ui.sidebar_controls
                .views
                .iter()
                .find(|bound| bound.id == "search.clear")
                .and_then(|bound| find_button(bound.view.widget()))
        }

        let mut controller = brightness_controller(true);
        let app = gtk4::Application::builder()
            .application_id("top.tsic.luwe.settings.test.sidebar")
            .build();
        let _ = app.register(None::<&gtk4::gio::Cancellable>);
        let window = gtk4::ApplicationWindow::builder().application(&app).build();
        window.set_default_size(1100, 680);
        let mut ui = WindowUi::new();
        window.set_child(Some(&ui.root));
        ui.render(&controller, &window, None, None);
        window.present();
        let mut spins = 0;
        while !window.is_realized() {
            gtk4::glib::MainContext::default().iteration(false);
            spins += 1;
            assert!(spins < 10_000, "GTK window did not realize");
        }
        settle();

        let (search_heading, entry) = mounted_search(&ui);
        assert!(
            search_heading.is_visible()
                && !search_heading.is_focusable()
                && find_label_with_text(&search_heading, "搜索分类").is_some(),
            "the search label stays visible without taking focus"
        );
        assert_eq!(entry.placeholder_text().as_deref(), Some("搜索全部分类"));
        assert_eq!(
            entry.primary_icon_name().as_deref(),
            Some("system-search-symbolic")
        );

        let navigation = ui
            .sidebar_controls
            .views
            .iter()
            .find(|bound| bound.id == "navigation")
            .expect("wide sidebar mounts the category navigation");
        let navigation_heading = find_widget_by_name(navigation.view.widget(), "focus:heading")
            .expect("SDK navigation view owns a heading");
        assert!(
            !navigation_heading.is_visible() && !navigation_heading.is_focusable(),
            "the navigation group heading must not duplicate the sidebar context"
        );

        // A matching query keeps the label mounted and filters to the match.
        entry.set_text("声音");
        for queued in ui.drain_events() {
            controller.handle_event(queued);
        }
        assert_eq!(controller.visible_pages(), vec![PageId::Sound]);
        ui.render(
            &controller,
            &window,
            None,
            Some("focus:action:search:query"),
        );
        settle();
        let (search_heading, _) = mounted_search(&ui);
        assert!(
            search_heading.is_visible()
                && find_label_with_text(&search_heading, "搜索分类").is_some(),
            "a typed query must not hide the search label"
        );
        let navigation = ui
            .sidebar_controls
            .views
            .iter()
            .find(|bound| bound.id == "navigation")
            .expect("a matching query keeps the navigation");
        assert!(
            find_label_with_text(navigation.view.widget(), "声音").is_some(),
            "the matching category stays reachable"
        );

        // Activating the clear action clears the query and returns focus to
        // the search entry instead of falling back to the page heading.
        let clear = mounted_clear_button(&ui).expect("a typed query mounts a clear action");
        assert!(clear.grab_focus(), "the clear action accepts focus");
        settle();
        assert_eq!(
            focused_name(window.upcast_ref::<gtk4::Window>()).as_deref(),
            Some("focus:action:search:clear")
        );
        clear.emit_clicked();
        for queued in ui.drain_events() {
            controller.handle_event(queued);
        }
        assert_eq!(controller.visible_pages(), PageId::ALL.to_vec());
        ui.render(
            &controller,
            &window,
            None,
            Some("focus:action:search:clear"),
        );
        settle();
        assert_eq!(
            focused_name(window.upcast_ref::<gtk4::Window>()).as_deref(),
            Some("focus:action:search:query"),
            "clearing search leaves focus in the input"
        );
        assert!(
            mounted_clear_button(&ui).is_none(),
            "the clear action disappears after the query is cleared"
        );

        // A no-match query keeps both the persistent label and the clear path.
        let (_, entry) = mounted_search(&ui);
        entry.set_text("绝不存在的分类");
        for queued in ui.drain_events() {
            controller.handle_event(queued);
        }
        ui.render(
            &controller,
            &window,
            None,
            Some("focus:action:search:query"),
        );
        settle();
        let (search_heading, _) = mounted_search(&ui);
        assert!(
            search_heading.is_visible()
                && find_label_with_text(&search_heading, "搜索分类").is_some(),
            "a no-match query must keep the search label"
        );
        assert!(
            ui.sidebar_controls
                .views
                .iter()
                .any(|bound| bound.id == "search.empty"
                    && find_label_with_text(bound.view.widget(), "没有匹配的分类").is_some()),
            "a no-match query renders the empty explanation"
        );
        assert!(
            mounted_clear_button(&ui).is_some(),
            "a no-match query keeps the clear action"
        );
        let clear = mounted_clear_button(&ui).expect("a no-match query mounts a clear action");
        assert!(
            clear.grab_focus(),
            "the no-match clear action accepts focus"
        );
        settle();
        clear.emit_clicked();
        for queued in ui.drain_events() {
            controller.handle_event(queued);
        }
        assert_eq!(controller.visible_pages(), PageId::ALL.to_vec());
        ui.render(
            &controller,
            &window,
            None,
            Some("focus:action:search:clear"),
        );
        settle();
        assert_eq!(
            focused_name(window.upcast_ref::<gtk4::Window>()).as_deref(),
            Some("focus:action:search:query"),
            "clearing a no-match query leaves focus in the input"
        );

        controller.set_narrow(true);
        ui.render(&controller, &window, None, None);
        settle();
        let toggle = ui
            .sidebar_controls
            .views
            .iter()
            .find(|bound| bound.id == "narrow.category_toggle")
            .expect("narrow sidebar mounts the category toggle");
        let button = find_button(toggle.view.widget()).expect("toggle mounts a button");
        assert_eq!(
            button.halign(),
            gtk4::Align::Start,
            "the narrow category toggle stays compact instead of centering at full width"
        );
        assert!(
            find_label_with_text(toggle.view.widget(), "← 分类").is_some(),
            "the narrow toggle shows the back-to-categories affordance"
        );

        controller.open_categories();
        ui.render(&controller, &window, None, None);
        settle();
        let toggle = ui
            .sidebar_controls
            .views
            .iter()
            .find(|bound| bound.id == "narrow.category_toggle")
            .expect("narrow sidebar mounts the category toggle");
        let return_button =
            find_button(toggle.view.widget()).expect("the narrow toggle mounts a button");
        assert!(
            find_label_with_text(toggle.view.widget(), "← 返回当前页").is_some(),
            "the open category view returns to the current page"
        );
        return_button.emit_clicked();
        for queued in ui.drain_events() {
            controller.handle_event(queued);
        }
        assert!(!controller.categories_open());
        assert_eq!(controller.page(), PageId::DisplayLayout);
        ui.render(&controller, &window, None, None);
        settle();
        let toggle = ui
            .sidebar_controls
            .views
            .iter()
            .find(|bound| bound.id == "narrow.category_toggle")
            .expect("narrow sidebar mounts the category toggle");
        assert!(
            find_label_with_text(toggle.view.widget(), "← 分类").is_some(),
            "returning keeps the category back path available"
        );
    }

    #[gtk4::test]
    fn gtk_sample_preview_tracks_draft_values_and_wide_narrow_allocation() {
        fn settle() {
            for _ in 0..50 {
                gtk4::glib::MainContext::default().iteration(false);
            }
        }

        fn find_with_class(root: &gtk4::Widget, class: &str) -> Option<gtk4::Widget> {
            let mut found = Vec::new();
            collect_widgets_with_class(root, class, &mut found);
            found.into_iter().next()
        }

        fn caption_text(preview: &gtk4::Widget) -> String {
            let caption = find_with_class(preview, "settings-sample-caption")
                .expect("mounted sample preview owns a caption label");
            caption
                .downcast::<gtk4::Label>()
                .expect("sample caption is a label")
                .text()
                .to_string()
        }

        fn pump_frame() {
            let main_loop = gtk4::glib::MainLoop::new(None, false);
            let quit_loop = main_loop.clone();
            gtk4::glib::timeout_add_local_once(std::time::Duration::from_millis(50), move || {
                quit_loop.quit()
            });
            main_loop.run();
            settle();
        }

        fn present_window(
            app: &gtk4::Application,
            ui: &mut WindowUi,
            controller: &SettingsController,
            width: i32,
            height: i32,
        ) -> gtk4::ApplicationWindow {
            let window = gtk4::ApplicationWindow::builder().application(app).build();
            // xvfb-run defaults to a 640x480 screen; the minimum size keeps
            // the real 1100x680 and 360x620 allocations available there.
            window.set_size_request(width, height);
            window.set_default_size(width, height);
            window.set_child(Some(&ui.root));
            ui.render(controller, &window, None, None);
            window.present();
            let mut spins = 0;
            while !window.is_realized()
                || !window.is_mapped()
                || window.width() < width
                || window.height() < height
                || ui.root.width() < width
                || ui.root.height() < height
            {
                gtk4::glib::MainContext::default().iteration(false);
                std::thread::sleep(std::time::Duration::from_millis(2));
                spins += 1;
                assert!(
                    spins < 1_000,
                    "GTK window did not allocate {width}x{height}: window={}x{} root={}x{} realized={} mapped={}",
                    window.width(),
                    window.height(),
                    ui.root.width(),
                    ui.root.height(),
                    window.is_realized(),
                    window.is_mapped()
                );
            }
            settle();
            pump_frame();
            window
        }

        super::install_shell_css();
        let preferences =
            SettingsPreferences::new(Box::new(MemoryStore::new()), Box::new(MemoryStore::new()));
        let mut controller = SettingsController::new(
            Box::new(OfflineServices::new("sample-preview-test")),
            preferences,
            Box::new(SdkFormatter),
        );
        controller.open_page(PageId::Appearance);

        let app = gtk4::Application::builder()
            .application_id("top.tsic.luwe.settings.test.sample-preview")
            .build();
        let _ = app.register(None::<&gtk4::gio::Cancellable>);
        let mut ui = WindowUi::new();
        let window = present_window(&app, &mut ui, &controller, 1100, 680);

        let initial_caption = caption_text(ui.sample_preview.upcast_ref::<gtk4::Widget>());
        assert!(
            initial_caption.contains("主题 浅色"),
            "the mounted preview reflects the opening draft: {initial_caption}"
        );
        let stage = find_with_class(
            ui.sample_preview.upcast_ref::<gtk4::Widget>(),
            "settings-sample-stage",
        )
        .expect("preview mounts a stage");
        let card = find_with_class(
            ui.sample_preview.upcast_ref::<gtk4::Widget>(),
            "settings-sample-card",
        )
        .expect("preview mounts a card");
        let preview_width = ui.sample_preview.width();
        let content_width = ui.content.width();
        assert!(
            preview_width < content_width,
            "wide sample preview stays narrower than the content column: {preview_width} vs {content_width}"
        );
        assert!(
            preview_width <= content_width * 3 / 4,
            "wide sample preview must not stretch to the full content width: {preview_width} vs {content_width}"
        );
        assert!(stage.width() <= preview_width);
        assert!(card.width() <= stage.width());

        // Resizing with the same draft must rebuild the mounted stage instead
        // of returning early on the unchanged sample.
        controller.set_narrow(true);
        ui.render(&controller, &window, None, None);
        pump_frame();
        let stage = find_with_class(
            ui.sample_preview.upcast_ref::<gtk4::Widget>(),
            "settings-sample-stage",
        )
        .expect("preview keeps a stage when switching to narrow layout");
        assert!(
            stage.hexpands(),
            "switching to narrow layout rebuilds the stage to expand into the column"
        );

        // A real 360x620 narrow window keeps the preview in one column.
        let mut narrow_ui = WindowUi::new();
        let narrow_window = present_window(&app, &mut narrow_ui, &controller, 360, 620);
        let narrow_preview = narrow_ui.sample_preview.upcast_ref::<gtk4::Widget>();
        let narrow_stage = find_with_class(narrow_preview, "settings-sample-stage")
            .expect("narrow preview mounts a stage");
        let narrow_card = find_with_class(narrow_preview, "settings-sample-card")
            .expect("narrow preview mounts a card");
        assert!(
            narrow_ui.sample_preview.width() >= narrow_ui.content.width() - 1,
            "narrow preview fills the single content column: {} vs {}",
            narrow_ui.sample_preview.width(),
            narrow_ui.content.width()
        );
        let stage_bounds = narrow_stage
            .compute_bounds(narrow_preview)
            .expect("narrow stage reports its allocated bounds");
        let card_bounds = narrow_card
            .compute_bounds(narrow_stage.upcast_ref::<gtk4::Widget>())
            .expect("narrow card reports its allocated bounds");
        assert!(
            stage_bounds.width() >= narrow_ui.sample_preview.width() as f32 - 1.0,
            "narrow stage spans the preview column: {} vs {}",
            stage_bounds.width(),
            narrow_ui.sample_preview.width()
        );
        assert!(card_bounds.width() <= stage_bounds.width() + 0.5);
        assert!(
            card_bounds.width() > stage_bounds.width() / 2.0,
            "narrow card spans the single column: {} vs {}",
            card_bounds.width(),
            stage_bounds.width()
        );
        let caption = find_with_class(narrow_preview, "settings-sample-caption")
            .expect("narrow preview keeps its caption");
        assert!(
            caption.width() <= narrow_card.width(),
            "narrow caption stays inside the card: {} vs {}",
            caption.width(),
            narrow_card.width()
        );
        assert!(
            caption
                .downcast::<gtk4::Label>()
                .expect("sample caption is a label")
                .text()
                .lines()
                .count()
                > 1,
            "the caption uses multiple lines so the single column remains compact"
        );
        narrow_window.destroy();

        controller.set_narrow(false);
        ui.render(&controller, &window, None, None);
        pump_frame();
        let stage = find_with_class(
            ui.sample_preview.upcast_ref::<gtk4::Widget>(),
            "settings-sample-stage",
        )
        .expect("preview keeps a stage in wide mode");
        assert!(
            !stage.hexpands(),
            "wide mode rebuilds the stage without column expansion"
        );
        assert!(
            ui.sample_preview.width() < ui.content.width(),
            "switching back to wide keeps the preview compact: {} vs {}",
            ui.sample_preview.width(),
            ui.content.width()
        );

        // Different draft values update the mounted caption and card classes.
        controller.edit_appearance_theme("dark");
        controller.edit_appearance_accent("purple");
        ui.render(&controller, &window, None, None);
        settle();
        let appearance_caption = caption_text(ui.sample_preview.upcast_ref::<gtk4::Widget>());
        assert!(
            appearance_caption.contains("主题 深色"),
            "theme draft reaches the mounted caption: {appearance_caption}"
        );
        assert!(
            appearance_caption.contains("强调色 紫色"),
            "accent draft reaches the mounted caption: {appearance_caption}"
        );
        assert_ne!(appearance_caption, initial_caption);

        controller.open_page(PageId::Accessibility);
        controller.toggle_accessibility_preview(keys::HIGH_CONTRAST, true);
        controller.toggle_accessibility_preview(keys::LARGE_TEXT, true);
        controller.toggle_accessibility_preview(keys::REDUCE_TRANSPARENCY, true);
        controller.toggle_accessibility_preview(keys::REDUCE_MOTION, true);
        ui.render(&controller, &window, None, None);
        settle();
        let accessibility_caption = caption_text(ui.sample_preview.upcast_ref::<gtk4::Widget>());
        for expected in [
            "主题 高对比",
            "强调色 紫色",
            "大文本 开",
            "高对比 开",
            "减少透明 开",
            "减少动画 开",
        ] {
            assert!(
                accessibility_caption.contains(expected),
                "mounted preview caption misses {expected}: {accessibility_caption}"
            );
        }
        assert_eq!(
            accessibility_caption,
            sample_preview_caption_lines(&controller.sample_preview()),
            "mounted caption matches the current draft sample exactly"
        );
        assert_ne!(accessibility_caption, appearance_caption);
        let card = find_with_class(
            ui.sample_preview.upcast_ref::<gtk4::Widget>(),
            "settings-sample-card",
        )
        .expect("preview mounts a card");
        for class in [
            "sample-hc",
            "sample-large-text",
            "sample-reduce-transparency",
            "sample-reduce-motion",
        ] {
            assert!(
                card.has_css_class(class),
                "mounted sample card missing class {class}"
            );
        }
        let accent = find_with_class(
            ui.sample_preview.upcast_ref::<gtk4::Widget>(),
            "settings-sample-accent",
        )
        .expect("preview mounts an accent swatch");
        assert!(accent.has_css_class("sample-accent-purple"));
    }

    #[gtk4::test]
    fn gtk_row_mounts_state_class_and_badge_from_outcome() {
        let mut row = RowWidget::new(RowLayout::Property);
        let confirmed = SettingRow {
            control_id: "sound.stream.volume.s1".to_string(),
            control: luwe_settings::model::field_control(
                "sound.stream.volume.s1",
                "sound.stream.volume:s1",
                "Player · 流 s1",
                Some("%"),
                Some("仅此登录 · 应用音量"),
                Some("80"),
                luwe_sdk_controls::Availability::Enabled,
                None,
            ),
            layout: RowLayout::Property,
            outcome: Some(luwe_settings::model::RowOutcome {
                target: "sound.stream.volume.s1".to_string(),
                scope: "仅此登录 · 应用音量".to_string(),
                kind: luwe_settings::model::RowOutcomeKind::Confirmed,
            }),
            state: luwe_settings::presentation::RowVisualState::Success,
            state_text: Some("已生效"),
            title: Some("Player · 流 s1".to_string()),
            scope: Some("仅此登录 · 应用音量".to_string()),
            detail: None,
        };
        row.update(&confirmed, false);
        assert!(row.root.has_css_class("settings-row-success"));
        for class in ROW_STATE_CLASSES {
            if class != "settings-row-success" {
                assert!(
                    !row.root.has_css_class(class),
                    "stale state class {class} mounted on row"
                );
            }
        }
        let badge = row.badge.clone().expect("property rows own a badge");
        assert!(badge.is_visible());
        assert_eq!(badge.text().as_str(), "已生效");

        let rejected = SettingRow {
            state: luwe_settings::presentation::RowVisualState::Rejected,
            state_text: Some("已拒绝"),
            outcome: Some(luwe_settings::model::RowOutcome {
                target: "sound.stream.volume.s1".to_string(),
                scope: "仅此登录 · 应用音量".to_string(),
                kind: luwe_settings::model::RowOutcomeKind::Rejected,
            }),
            ..confirmed.clone()
        };
        row.update(&rejected, false);
        assert!(row.root.has_css_class("settings-row-rejected"));
        assert!(!row.root.has_css_class("settings-row-success"));
        assert_eq!(badge.text().as_str(), "已拒绝");

        let default = SettingRow {
            outcome: None,
            state: luwe_settings::presentation::RowVisualState::Default,
            state_text: None,
            ..confirmed.clone()
        };
        row.update(&default, false);
        assert!(!row.root.has_css_class("settings-row-rejected"));
        assert!(!badge.is_visible());
    }

    #[gtk4::test]
    fn gtk_high_contrast_waiting_badge_uses_theme_foreground_color() {
        super::install_shell_css();
        let root = gtk4::Box::new(Orientation::Vertical, 0);
        root.add_css_class("settings-root");
        root.add_css_class("settings-hc");
        let row_box = gtk4::Box::new(Orientation::Horizontal, 0);
        row_box.add_css_class("settings-setting-row");
        row_box.add_css_class("settings-row-waiting");
        let title = gtk4::Label::new(Some("标题"));
        title.add_css_class("settings-row-title");
        let badge = gtk4::Label::new(Some("正在等待回读"));
        badge.add_css_class("settings-row-state");
        row_box.append(&title);
        row_box.append(&badge);
        root.append(&row_box);

        let window = gtk4::Window::new();
        window.set_child(Some(&root));
        window.present();
        let mut spins = 0;
        while !root.is_realized() || !window.is_realized() {
            gtk4::glib::MainContext::default().iteration(false);
            spins += 1;
            assert!(spins < 10_000, "GTK window did not realize");
        }
        let theme_fg = title.style_context().color();
        let badge_fg = badge.style_context().color();
        assert_eq!(
            badge_fg, theme_fg,
            "high-contrast waiting badge must use the effective theme foreground"
        );
    }

    #[gtk4::test]
    fn gtk_high_contrast_distinguishes_foreground_highlight_state_bar_and_focus_outline() {
        use gtk4::gsk;

        fn collect_shadows(
            node: &gsk::RenderNode,
            outsets: &mut Vec<(gtk4::gdk::RGBA, f32)>,
            insets: &mut Vec<(gtk4::gdk::RGBA, f32, f32)>,
            colors: &mut Vec<gtk4::gdk::RGBA>,
        ) {
            if let Some(shadow) = node.downcast_ref::<gsk::OutsetShadowNode>() {
                outsets.push((shadow.color(), shadow.spread()));
            } else if let Some(shadow) = node.downcast_ref::<gsk::InsetShadowNode>() {
                insets.push((shadow.color(), shadow.dx(), shadow.spread()));
            } else if let Some(color) = node.downcast_ref::<gsk::ColorNode>() {
                colors.push(color.color());
            } else if let Some(container) = node.downcast_ref::<gsk::ContainerNode>() {
                for index in 0..container.n_children() {
                    collect_shadows(&container.child(index), outsets, insets, colors);
                }
            } else if let Some(clip) = node.downcast_ref::<gsk::ClipNode>() {
                collect_shadows(&clip.child(), outsets, insets, colors);
            } else if let Some(clip) = node.downcast_ref::<gsk::RoundedClipNode>() {
                collect_shadows(&clip.child(), outsets, insets, colors);
            } else if let Some(transform) = node.downcast_ref::<gsk::TransformNode>() {
                collect_shadows(&transform.child(), outsets, insets, colors);
            } else if let Some(opacity) = node.downcast_ref::<gsk::OpacityNode>() {
                collect_shadows(&opacity.child(), outsets, insets, colors);
            } else if let Some(debug) = node.downcast_ref::<gsk::DebugNode>() {
                collect_shadows(&debug.child(), outsets, insets, colors);
            } else if let Some(blur) = node.downcast_ref::<gsk::BlurNode>() {
                collect_shadows(&blur.child(), outsets, insets, colors);
            } else if let Some(shadow) = node.downcast_ref::<gsk::ShadowNode>() {
                collect_shadows(&shadow.child(), outsets, insets, colors);
            } else if let Some(blend) = node.downcast_ref::<gsk::BlendNode>() {
                collect_shadows(&blend.bottom_child(), outsets, insets, colors);
                collect_shadows(&blend.top_child(), outsets, insets, colors);
            } else if let Some(cross) = node.downcast_ref::<gsk::CrossFadeNode>() {
                collect_shadows(&cross.start_child(), outsets, insets, colors);
                collect_shadows(&cross.end_child(), outsets, insets, colors);
            }
        }

        struct WidgetSnapshot {
            outsets: Vec<(gtk4::gdk::RGBA, f32)>,
            insets: Vec<(gtk4::gdk::RGBA, f32, f32)>,
            colors: Vec<gtk4::gdk::RGBA>,
        }

        fn snapshot_widget(widget: &impl IsA<gtk4::Widget>) -> WidgetSnapshot {
            let widget = widget.as_ref();
            let paintable = gtk4::WidgetPaintable::new(Some(widget));
            let snapshot = gtk4::Snapshot::new();
            paintable.snapshot(&snapshot, widget.width() as f64, widget.height() as f64);
            let node = snapshot.to_node().expect("widget produces a render node");
            let mut outsets = Vec::new();
            let mut insets = Vec::new();
            let mut colors = Vec::new();
            collect_shadows(&node, &mut outsets, &mut insets, &mut colors);
            WidgetSnapshot {
                outsets,
                insets,
                colors,
            }
        }

        fn settle() {
            for _ in 0..30 {
                gtk4::glib::MainContext::default().iteration(false);
            }
        }

        // GtkWidgetPaintable snapshots the render node cached by the last
        // frame, so a focused state must be drawn before it is inspected.
        fn pump_frame() {
            let main_loop = gtk4::glib::MainLoop::new(None, false);
            let quit_loop = main_loop.clone();
            gtk4::glib::timeout_add_local_once(std::time::Duration::from_millis(50), move || {
                quit_loop.quit()
            });
            main_loop.run();
            settle();
        }

        struct DisplayProviderGuard {
            display: gtk4::gdk::Display,
            provider: gtk4::CssProvider,
        }
        impl Drop for DisplayProviderGuard {
            fn drop(&mut self) {
                gtk4::style_context_remove_provider_for_display(&self.display, &self.provider);
            }
        }

        super::install_shell_css();
        let display = gtk4::gdk::Display::default().expect("display");
        let provider = gtk4::CssProvider::new();
        provider.load_from_data(
            "@define-color theme_fg_color #112233;\n\
             @define-color theme_bg_color #ffffff;\n\
             @define-color theme_selected_bg_color #aa00ff;\n\
             @define-color theme_selected_fg_color #00ee77;\n",
        );
        gtk4::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION + 2,
        );
        let _guard = DisplayProviderGuard {
            display: display.clone(),
            provider,
        };

        let expected_fg = gtk4::gdk::RGBA::parse("#112233").expect("fg color");
        let expected_bg = gtk4::gdk::RGBA::parse("#ffffff").expect("bg color");
        let expected_highlight = gtk4::gdk::RGBA::parse("#aa00ff").expect("highlight color");
        let expected_highlight_text =
            gtk4::gdk::RGBA::parse("#00ee77").expect("highlight text color");
        assert_ne!(expected_fg, expected_highlight);

        let mut controller = brightness_controller(false);
        controller.toggle_accessibility_preview(keys::HIGH_CONTRAST, true);
        controller.apply_accessibility(keys::HIGH_CONTRAST, SaveScope::LoginOnly, None);
        assert_eq!(controller.display_tokens().theme, Theme::HighContrast);

        let app = gtk4::Application::builder()
            .application_id("top.tsic.luwe.settings.test.hc-focus")
            .build();
        let _ = app.register(None::<&gtk4::gio::Cancellable>);
        let window = gtk4::ApplicationWindow::builder().application(&app).build();
        window.set_default_size(1100, 680);
        let mut ui = WindowUi::new();
        window.set_child(Some(&ui.root));
        ui.render(&controller, &window, None, None);
        window.present();
        let mut spins = 0;
        while !window.is_realized() || ui.title_box.width() == 0 {
            gtk4::glib::MainContext::default().iteration(false);
            spins += 1;
            assert!(spins < 10_000, "GTK window did not realize");
        }
        settle();
        pump_frame();

        // High-contrast current navigation item uses Highlight background and
        // HighlightText foreground, distinct from the plain foreground token.
        let mut currents = Vec::new();
        collect_widgets_with_class(
            ui.sidebar.upcast_ref::<gtk4::Widget>(),
            "luwe-current",
            &mut currents,
        );
        let current_nav = currents
            .into_iter()
            .next()
            .expect("sidebar mounts the current category item");
        assert_eq!(
            current_nav.style_context().color(),
            expected_highlight_text,
            "selected navigation item uses HighlightText foreground"
        );
        let nav_colors = snapshot_widget(&current_nav).colors;
        assert!(
            nav_colors.contains(&expected_highlight),
            "selected navigation item renders Highlight background: {nav_colors:?}"
        );

        // Focus the page title: its text follows system foreground while the
        // focus outline follows the frozen Highlight token.
        assert!(ui.title_box.grab_focus(), "page title accepts focus");
        settle();
        assert!(ui.title_box.has_focus(), "page title holds focus");
        pump_frame();
        assert_eq!(
            ui.title_label.style_context().color(),
            expected_fg,
            "page title text uses system foreground"
        );
        let title_snapshot = snapshot_widget(&ui.title_box);
        let (title_outsets, title_insets, title_colors) = (
            title_snapshot.outsets,
            title_snapshot.insets,
            title_snapshot.colors,
        );
        assert!(
            title_outsets
                .iter()
                .any(|(color, spread)| *color == expected_highlight && *spread >= 2.5),
            "focused page title must draw its focus ring in Highlight: {title_outsets:?}"
        );
        assert!(
            !title_outsets.iter().any(|(color, _)| *color == expected_fg)
                && !title_insets.iter().any(|(color, _, _)| *color == expected_fg)
                && !title_colors.contains(&expected_fg),
            "focused page title must not draw its focus outline in foreground: outsets={title_outsets:?} insets={title_insets:?} colors={title_colors:?}"
        );

        // Focus the mounted read-only brightness row title and verify:
        // - state text uses system foreground
        // - state bar uses a 4 px inset foreground bar
        // - focus outline uses Highlight (distinct from the foreground bar)
        let root = window.child().expect("window owns the host root");
        let row_title = find_widget_by_name(&root, "focus:row-title:display.brightness.out-1")
            .expect("mounted read-only row exposes its focusable row title");
        assert!(row_title.has_css_class("settings-row-labels"));
        let row_widget = row_title
            .parent()
            .and_then(|mut current| loop {
                if current.has_css_class("settings-setting-row") {
                    break Some(current);
                }
                current = current.parent()?;
            })
            .expect("row title belongs to a setting row");
        assert!(row_widget.has_css_class("settings-row-readonly"));
        let mut badges = Vec::new();
        collect_widgets_with_class(&row_widget, "settings-row-state", &mut badges);
        let badge = badges
            .into_iter()
            .next()
            .expect("read-only row mounts a state word");
        assert_eq!(
            badge.style_context().color(),
            expected_fg,
            "high-contrast state text uses system foreground"
        );

        assert!(row_title.grab_focus(), "row title accepts focus");
        settle();
        assert!(row_title.has_focus(), "row title holds focus");
        pump_frame();
        let row_title_snapshot = snapshot_widget(&row_title);
        let (row_title_outsets, row_title_insets, row_title_colors) = (
            row_title_snapshot.outsets,
            row_title_snapshot.insets,
            row_title_snapshot.colors,
        );
        assert!(
            row_title_outsets
                .iter()
                .any(|(color, spread)| *color == expected_highlight && *spread >= 2.5),
            "focused row title must draw its focus ring in Highlight: {row_title_outsets:?}"
        );
        assert!(
            !row_title_outsets.iter().any(|(color, _)| *color == expected_fg)
                && !row_title_insets.iter().any(|(color, _, _)| *color == expected_fg),
            "focused row title must not draw its focus outline in foreground: outsets={row_title_outsets:?} insets={row_title_insets:?} colors={row_title_colors:?}"
        );

        let row_snapshot = snapshot_widget(&row_widget);
        let (row_outsets, row_insets, row_colors) = (
            row_snapshot.outsets,
            row_snapshot.insets,
            row_snapshot.colors,
        );
        assert!(
            row_outsets
                .iter()
                .any(|(color, spread)| *color == expected_highlight && *spread >= 2.5),
            "the focused row's child title contributes its Highlight outline: {row_outsets:?}"
        );
        assert!(
            row_insets
                .iter()
                .any(|(color, dx, _)| *color == expected_fg && (*dx - 4.0).abs() < 0.1),
            "high-contrast state row keeps a 4 px inset foreground state bar: {row_insets:?}"
        );
        assert!(
            !row_insets
                .iter()
                .any(|(color, _, _)| *color == expected_highlight),
            "state bar stays distinct from the Highlight focus ring: {row_insets:?}"
        );
        assert!(
            row_colors.contains(&expected_bg),
            "high-contrast row background stays on the system canvas: {row_colors:?}"
        );
        assert!(
            !row_colors.contains(&expected_highlight),
            "Highlight stays reserved for the focus outline, not the row background: {row_colors:?}"
        );
    }

    #[test]
    fn login_apply_changes_host_presentation_but_preview_and_default_do_not() {
        let session = SharedStore(Rc::new(RefCell::new(MemoryStore::new())));
        let preferences =
            SettingsPreferences::new(Box::new(MemoryStore::new()), Box::new(session.clone()));
        let mut controller = SettingsController::new(
            Box::new(OfflineServices::new("host-test")),
            preferences,
            Box::new(SdkFormatter),
        );
        let classes = |controller: &SettingsController| {
            shell_classes(
                controller.display_tokens().theme,
                &controller.effective_accessibility(),
                controller.narrow_now(),
            )
        };

        controller.toggle_accessibility_preview(keys::LARGE_TEXT, true);
        assert!(!classes(&controller).contains(&"settings-large-text"));
        controller.apply_accessibility(keys::LARGE_TEXT, SaveScope::Default, Some(0));
        assert!(!classes(&controller).contains(&"settings-large-text"));
        controller.apply_accessibility(keys::LARGE_TEXT, SaveScope::LoginOnly, Some(0));
        assert!(classes(&controller).contains(&"settings-large-text"));

        controller.toggle_accessibility_preview(keys::REDUCE_TRANSPARENCY, true);
        controller.apply_accessibility(keys::REDUCE_TRANSPARENCY, SaveScope::LoginOnly, Some(1));
        assert!(classes(&controller).contains(&"settings-large-text"));
        // Settings' chrome and shared 26H2 controls are already opaque, so the
        // effective value never styles the host; only the draft sample does.
        assert!(!classes(&controller).contains(&"settings-reduce-transparency"));
        assert!(sample_card_classes(&controller.sample_preview())
            .contains(&"sample-reduce-transparency"));
        controller.toggle_accessibility_preview(keys::REDUCE_TRANSPARENCY, false);
        assert!(controller.effective_accessibility().reduce_transparency);
        assert!(!sample_card_classes(&controller.sample_preview())
            .contains(&"sample-reduce-transparency"));

        let reopened = SettingsController::new(
            Box::new(OfflineServices::new("host-test")),
            SettingsPreferences::new(Box::new(MemoryStore::new()), Box::new(session)),
            Box::new(SdkFormatter),
        );
        assert!(classes(&reopened).contains(&"settings-large-text"));
        assert!(reopened.effective_accessibility().reduce_transparency);
        assert!(!classes(&reopened).contains(&"settings-reduce-transparency"));
        // The reopened draft starts from the effective login value, so turning
        // the draft off still leaves the effective value applied to the host.
        let mut reopened = reopened;
        reopened.toggle_accessibility_preview(keys::REDUCE_TRANSPARENCY, false);
        assert!(reopened.effective_accessibility().reduce_transparency);
        assert!(!sample_card_classes(&reopened.sample_preview())
            .contains(&"sample-reduce-transparency"));
    }

    #[test]
    fn sample_preview_caption_reflects_draft_values() {
        let sample = SamplePreview {
            display_tokens: DisplayTokens { theme: Theme::Dark },
            accessibility: AccessibilityPreferences {
                reduced_motion: true,
            },
            accent: "teal".into(),
            wallpaper: Some("/tmp/wall.png".into()),
            large_text: true,
            high_contrast: false,
            reduce_transparency: true,
            reduce_motion: true,
            fallback_reason: None,
        };
        let caption = sample_preview_caption_lines(&sample);
        assert!(caption.contains("主题 深色"));
        assert!(caption.contains("强调色 青色"));
        assert!(caption.contains("壁纸 已选择"));
        assert!(caption.contains("大文本 开"));
        assert!(caption.contains("高对比 关"));
        assert!(caption.contains("减少透明 开"));
        assert!(caption.contains("减少动画 开"));
        assert!(
            caption.lines().count() > 1,
            "the full sample caption must break into lines so the wide preview keeps a compact width"
        );
        assert!(
            caption.lines().all(|line| line.chars().count() <= 26),
            "each caption line stays within the compact card width: {caption}"
        );
        assert_eq!(sample_accent_class("teal"), "sample-accent-teal");
        assert_eq!(sample_accent_class("unknown"), "sample-accent-blue");
        assert_eq!(
            sample_card_classes(&sample),
            vec![
                "settings-sample-card",
                "sample-dark",
                "sample-large-text",
                "sample-reduce-transparency",
                "sample-reduce-motion",
            ]
        );

        let high_contrast = SamplePreview {
            display_tokens: DisplayTokens {
                theme: Theme::HighContrast,
            },
            accessibility: AccessibilityPreferences {
                reduced_motion: false,
            },
            accent: "purple".into(),
            wallpaper: None,
            large_text: false,
            high_contrast: true,
            reduce_transparency: false,
            reduce_motion: false,
            fallback_reason: None,
        };
        let caption = sample_preview_caption_lines(&high_contrast);
        assert!(caption.contains("主题 高对比"));
        assert!(caption.contains("强调色 紫色"));
        assert!(caption.contains("壁纸 主题背景色"));
        assert!(caption.contains("大文本 关"));
        assert!(caption.contains("高对比 开"));
        assert!(caption.contains("减少透明 关"));
        assert!(caption.contains("减少动画 关"));
        assert_ne!(
            caption,
            sample_preview_caption_lines(&sample),
            "different drafts must not share a fixed caption"
        );
        assert!(
            caption.lines().all(|line| line.chars().count() <= 26),
            "each caption line stays within the compact card width: {caption}"
        );
        assert_eq!(
            sample_card_classes(&high_contrast),
            vec!["settings-sample-card", "sample-hc"]
        );
        assert_eq!(sample_accent_class("purple"), "sample-accent-purple");
    }

    #[test]
    fn packaging_entry_point_matches_binary_and_desktop_file() {
        fn make_recipe(makefile: &str, target: &str) -> Vec<String> {
            let mut commands = Vec::new();
            let mut in_target = false;
            let mut current = String::new();
            for line in makefile.lines() {
                if in_target {
                    if let Some(recipe) = line.strip_prefix('\t') {
                        let recipe = recipe.trim();
                        if recipe.starts_with('#') {
                            continue;
                        }
                        let continued = recipe.ends_with('\\');
                        let part = recipe.trim_end_matches('\\').trim();
                        if !current.is_empty() {
                            current.push(' ');
                        }
                        current.push_str(part);
                        if !continued {
                            commands.push(std::mem::take(&mut current));
                        }
                        continue;
                    }
                    if line.trim().is_empty() {
                        continue;
                    }
                    if !current.is_empty() {
                        commands.push(std::mem::take(&mut current));
                    }
                    in_target = false;
                }
                if line.split(':').next() == Some(target) {
                    in_target = true;
                }
            }
            if !current.is_empty() {
                commands.push(current);
            }
            commands
        }

        fn active_shell_lines(script: &str) -> Vec<String> {
            let mut commands = Vec::new();
            let mut current = String::new();
            for line in script.lines() {
                let line = line.trim();
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                let continued = line.ends_with('\\');
                let part = line.trim_end_matches('\\').trim();
                if !current.is_empty() {
                    current.push(' ');
                }
                current.push_str(part);
                if !continued {
                    commands.push(std::mem::take(&mut current));
                }
            }
            if !current.is_empty() {
                commands.push(current);
            }
            commands
        }

        let installs = |commands: &[String], mode: &str, source: &str, destination: &str| {
            let quoted_destination = format!("\"{destination}\"");
            commands.iter().any(|command| {
                command.starts_with("install ")
                    && command.split_whitespace().any(|arg| arg == mode)
                    && command.contains(source)
                    && command.contains(&quoted_destination)
            })
        };

        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let desktop_path = root.join("packaging/applications/luwe-settings.desktop");
        let desktop = std::fs::read_to_string(&desktop_path)
            .unwrap_or_else(|error| panic!("missing {}: {error}", desktop_path.display()));

        let mut sections = Vec::new();
        let mut entries = BTreeMap::new();
        for line in desktop.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') {
                sections.push(line[1..line.len() - 1].to_string());
                continue;
            }
            let (key, value) = line
                .split_once('=')
                .unwrap_or_else(|| panic!("invalid Desktop Entry line: {line}"));
            if sections.last().map(String::as_str) == Some("Desktop Entry") {
                entries.insert(key.to_string(), value.to_string());
            }
        }

        assert_eq!(sections, vec!["Desktop Entry"]);
        assert_eq!(entries.get("Type").map(String::as_str), Some("Application"));
        assert_eq!(entries.get("Name").map(String::as_str), Some("设置"));
        assert_eq!(entries.get("Terminal").map(String::as_str), Some("false"));

        let exec = entries.get("Exec").expect("Desktop Entry must set Exec");
        assert_eq!(exec.trim(), "luwe-settings");
        assert_eq!(exec.trim(), env!("CARGO_BIN_NAME"));

        let categories = entries
            .get("Categories")
            .expect("Desktop Entry must set Categories");
        assert!(categories.ends_with(';'));
        assert!(categories.split(';').any(|item| item == "Settings"));

        let makefile = std::fs::read_to_string(root.join("Makefile")).unwrap();
        assert!(makefile.lines().any(|line| line.trim() == "PREFIX ?= /usr"));
        assert!(makefile.lines().any(|line| line.trim() == "DESTDIR ?="));
        let install_commands = make_recipe(&makefile, "install");
        assert!(
            installs(
                &install_commands,
                "-Dm755",
                "target/release/luwe-settings",
                "$(DESTDIR)$(PREFIX)/bin/luwe-settings",
            ),
            "Makefile install must install the release binary: {install_commands:?}"
        );
        assert!(
            installs(
                &install_commands,
                "-Dm644",
                "packaging/applications/luwe-settings.desktop",
                "$(DESTDIR)$(PREFIX)/share/applications/luwe-settings.desktop",
            ),
            "Makefile install must install the Desktop Entry: {install_commands:?}"
        );

        let pkgbuild = std::fs::read_to_string(root.join("packaging/arch/PKGBUILD")).unwrap();
        assert!(pkgbuild.contains("\npkgname=luwe-settings\n"));
        assert!(pkgbuild.contains("Cargo.toml"));
        let package_commands = active_shell_lines(&pkgbuild);
        assert!(
            installs(
                &package_commands,
                "-Dm755",
                "target/release/luwe-settings",
                "$pkgdir/usr/bin/luwe-settings",
            ),
            "PKGBUILD package must install the release binary: {package_commands:?}"
        );
        assert!(
            installs(
                &package_commands,
                "-Dm644",
                "packaging/applications/luwe-settings.desktop",
                "$pkgdir/usr/share/applications/luwe-settings.desktop",
            ),
            "PKGBUILD package must install the Desktop Entry: {package_commands:?}"
        );
    }
}
