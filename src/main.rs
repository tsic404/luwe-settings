//! LUWE settings center GTK 4 entry point.
//!
//! The host owns controller state and page models. `luwe-sdk-controls` renders
//! every control and delivers user intentions back with their bound revision;
//! services facts and writes go only through the `ServicesPort`.

use std::cell::RefCell;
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
use luwe_settings::services::{LiveServices, OfflineServices, ServicesPort};

const NARROW_WIDTH: i32 = 700;
const WIDE_WINDOW_WIDTH: i32 = 1100;
const WIDE_WINDOW_HEIGHT: i32 = 680;
const NARROW_WINDOW_WIDTH: i32 = 360;
const NARROW_WINDOW_HEIGHT: i32 = 620;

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
            focus_named(&window, "focus:heading");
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
                Some("focus:heading".to_string())
            }
        } else if before_page != after_page {
            Some("focus:heading".to_string())
        } else {
            None
        };
        if changed {
            let focused_before = focused_name(&window_tick);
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
    fn sync(
        &mut self,
        container: &GtkBox,
        models: Vec<ControlModel>,
        controller: &SettingsController,
        revision: i64,
        ui_events: &Rc<RefCell<Vec<UserEvent>>>,
    ) {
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
                    Ok(view) => {
                        container.append(view.widget());
                        next.push(BoundView {
                            id,
                            view,
                            live_search,
                            search_connected: false,
                            field_state: next_field_state,
                            tokens: tokens.clone(),
                            accessibility: accessibility.clone(),
                        });
                    }
                    Err(error) => eprintln!("control bind failed: {error}"),
                },
            }
        }
        for obsolete in existing.into_iter().flatten() {
            container.remove(obsolete.view.widget());
        }
        place_children_in_order(
            container,
            &next
                .iter()
                .map(|bound| bound.view.widget().clone())
                .collect::<Vec<_>>(),
        );
        for bound in &mut next {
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
        self.views = next;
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
    controls_box: GtkBox,
    sidebar_controls: BoundControls,
    content_controls: BoundControls,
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
        title_box.set_widget_name("focus:heading");
        title_box.set_accessible_role(gtk4::AccessibleRole::Heading);
        title_box.add_css_class("settings-title-box");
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

        let controls_box = GtkBox::new(Orientation::Vertical, 8);
        controls_box.set_hexpand(true);
        controls_box.set_halign(gtk4::Align::Fill);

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
            controls_box,
            sidebar_controls: BoundControls::default(),
            content_controls: BoundControls::default(),
            ui_events: Rc::new(RefCell::new(Vec::new())),
            revision: 0,
            dialog_open: false,
            dialog_trigger_focus: None,
        }
    }

    fn drain_events(&self) -> Vec<UserEvent> {
        let mut events: Vec<UserEvent> = self.ui_events.borrow_mut().drain(..).collect();
        events.extend(self.sidebar_controls.drain_events());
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
            .set_width_request(if narrow { -1 } else { 230 });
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
            self.content.set_margin_top(20);
            self.content.set_margin_bottom(24);
            self.content.set_margin_start(24);
            self.content.set_margin_end(24);
        }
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

        let sidebar_models = if narrow {
            let (label, action) = if controller.categories_open() {
                (
                    "返回当前页",
                    format!("nav:{}", controller.current_page().id()),
                )
            } else {
                ("分类", "nav:categories".to_string())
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

        self.title_box
            .update_property(&[Property::Label(view.title.as_str())]);
        self.title_label.set_text(&view.title);
        self.scope_label.set_text(&view.scope);
        self.content_controls.sync(
            &self.controls_box,
            view.controls,
            controller,
            revision,
            &self.ui_events,
        );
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
                        focus_named(&window, "focus:heading");
                    }
                }
            });
        } else if let Some(name) = focused_before {
            if GtkWindowExt::focus(window).is_none() && !focus_named(window, name) {
                focus_named(window, "focus:heading");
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
            }
            return;
        }
        let sample = controller.sample_preview();
        if self.sample_preview_visible && self.sample_preview_state.as_ref() == Some(&sample) {
            return;
        }
        self.sample_preview_visible = true;
        self.sample_preview_state = Some(sample.clone());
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
        stage.set_hexpand(true);
        stage.set_halign(gtk4::Align::Fill);

        let card = GtkBox::new(Orientation::Vertical, 8);
        for class in sample_card_classes(&sample) {
            card.add_css_class(class);
        }

        let wallpaper_box = GtkBox::new(Orientation::Vertical, 0);
        wallpaper_box.add_css_class("settings-sample-wallpaper");
        wallpaper_box.add_css_class(theme_class);
        wallpaper_box.set_height_request(110);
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

        let caption = sample_preview_caption(&sample);
        let caption_label = Label::new(Some(&caption));
        caption_label.set_wrap(true);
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

fn sample_preview_caption(sample: &SamplePreview) -> String {
    format!(
        "主题 {} · 强调色 {} · 壁纸 {} · 大文本 {} · 高对比 {} · 减少透明 {} · 减少动画 {}",
        sample_theme_label(sample.display_tokens.theme),
        sample_accent_label(&sample.accent),
        if sample.wallpaper.is_some() {
            "已选择"
        } else {
            "主题背景色"
        },
        if sample.large_text { "开" } else { "关" },
        if sample.high_contrast { "开" } else { "关" },
        if sample.reduce_transparency {
            "开"
        } else {
            "关"
        },
        if sample.reduce_motion { "开" } else { "关" },
    )
}

fn has_confirmation_dialog(controls: &[ControlModel]) -> bool {
    controls
        .iter()
        .any(|control| matches!(control, ControlModel::ConfirmationDialog(_)))
}

fn confirmation_focus_target(trigger_focus: Option<&str>) -> String {
    trigger_focus
        .filter(|name| !name.is_empty())
        .unwrap_or("focus:heading")
        .to_string()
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
    find_widget_by_name(root, name).is_some_and(|widget| widget.grab_focus())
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

fn focused_name(window: &ApplicationWindow) -> Option<String> {
    let widget = GtkWindowExt::focus(window)?;
    let name = widget.widget_name();
    if name.is_empty() {
        None
    } else {
        Some(name.to_string())
    }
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
  font-size: 24px;
  font-weight: 600;
}
.settings-title-box {
  padding: 2px 4px;
  border-radius: 4px;
}
.settings-title-box:focus {
  box-shadow: 0 0 0 2px #0067C0;
}
.settings-scope {
  font-size: 13px;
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
  min-height: 110px;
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
.settings-dark .settings-title-box:focus {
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
.settings-hc .settings-title-box:focus {
  box-shadow: 0 0 0 3px @theme_fg_color;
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
  font-size: 30px;
}
.settings-large-text .settings-scope {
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
        confirmation_focus_target, live_search_widget_matches, parse_launch_options,
        sample_accent_class, sample_card_classes, sample_preview_caption,
        sdk_event_superseded_by_host_search, shell_classes, EntrySnapshot, FieldState,
        LaunchOptions, SHELL_CSS,
    };
    use luwe_sdk_controls::{
        AccessibilityPreferences, ActionId, DisplayTokens, Theme, UserEvent, UserEventKind,
    };
    use luwe_settings::controller::{
        EffectiveAccessibilityPreferences, SamplePreview, SettingsController,
    };
    use luwe_settings::locale::SdkFormatter;
    use luwe_settings::model::SaveScope;
    use luwe_settings::preferences::{
        keys, MemoryStore, PreferenceStore, SettingsPreferences, StoreError,
    };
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
        assert_eq!(confirmation_focus_target(None), "focus:heading");
        assert_eq!(confirmation_focus_target(Some("")), "focus:heading");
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
        let caption = sample_preview_caption(&sample);
        assert!(caption.contains("主题 深色"));
        assert!(caption.contains("强调色 青色"));
        assert!(caption.contains("壁纸 已选择"));
        assert!(caption.contains("大文本 开"));
        assert!(caption.contains("减少透明 开"));
        assert!(caption.contains("减少动画 开"));
        assert_eq!(sample_accent_class("teal"), "sample-accent-teal");
        assert_eq!(sample_accent_class("unknown"), "sample-accent-blue");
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
