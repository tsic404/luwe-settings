//! Neutral window and page composition for the settings center.
//!
//! The host only contributes layout containers and the page/group headings the
//! merged SDK facade has no dedicated model for; every interactive row is a
//! neutral SDK control model derived from the controller state.

use luwe_sdk::{
    Availability, BusinessStatus, ContainerModel, ContrastMode, ControlId, ControlModel, Direction,
    LayoutAlignment, LayoutAxis, LayoutDirection, LayoutFlow, LayoutSpec, MessageBar,
    MessageSeverity, NodeId, PresentationIntent, SurfaceId, ThemeVariant, ViewModel, ViewNode,
    WindowSpec,
};

use crate::controller::SettingsController;
use crate::model::button_control;
use crate::preferences::keys;
use crate::presentation;

pub const WINDOW_TITLE: &str = "设置";
pub const WINDOW_ROLE: &str = "settings";
pub const WIDE_MIN_WIDTH: u32 = 1100;
pub const WIDE_MIN_HEIGHT: u32 = 680;
pub const NARROW_MIN_WIDTH: u32 = 360;
pub const NARROW_MIN_HEIGHT: u32 = 620;

const ROOT_ID: &str = "settings.root";
const SIDEBAR_ID: &str = "settings.sidebar";
const CONTENT_ID: &str = "settings.content";
const PAGE_HEADING_ID: &str = "page.heading";
const NARROW_TOGGLE_ID: &str = "narrow.category_toggle";

pub fn window_spec(surface_id: SurfaceId, controller: &SettingsController) -> WindowSpec {
    let (width, height) = if controller.narrow_now() {
        (NARROW_MIN_WIDTH, NARROW_MIN_HEIGHT)
    } else {
        (WIDE_MIN_WIDTH, WIDE_MIN_HEIGHT)
    };
    let mut spec = WindowSpec::new(WINDOW_TITLE, surface_id)
        .with_role(WINDOW_ROLE)
        .with_presentation(presentation_intent(controller));
    spec.size.min_width = width;
    spec.size.min_height = height;
    spec
}

/// Fresh presentation intent built from the effective settings. The facade has
/// no runtime presentation update yet, so this is applied once when the window
/// opens; draft previews never feed it.
pub fn presentation_intent(controller: &SettingsController) -> PresentationIntent {
    let accessibility = controller.effective_accessibility();
    let dark = matches!(
        controller.preferences.effective(keys::THEME),
        Some(serde_json::Value::String(ref theme)) if theme == "dark"
    );
    PresentationIntent {
        theme_variant: Some(if dark {
            ThemeVariant::Dark
        } else {
            ThemeVariant::Light
        }),
        contrast_mode: Some(if accessibility.high_contrast {
            ContrastMode::High
        } else {
            ContrastMode::Standard
        }),
        reduced_transparency: Some(accessibility.reduce_transparency),
        ..PresentationIntent::default()
    }
}

pub fn shell_view_model(controller: &SettingsController) -> ViewModel {
    let view = controller.render_current();
    let narrow = controller.narrow_now();
    let categories_mode = narrow && controller.categories_open();
    let mut nodes = Vec::new();
    let mut root_children = Vec::new();

    let sidebar = NodeId::new(SIDEBAR_ID);
    let mut sidebar_children = Vec::new();
    for control in sidebar_controls(controller, narrow) {
        push_control(&mut nodes, &mut sidebar_children, control);
    }
    nodes.push(ViewNode::Container(ContainerModel {
        id: sidebar.clone(),
        layout: column_layout(8),
        children: sidebar_children,
    }));
    root_children.push(sidebar);

    let content = NodeId::new(CONTENT_ID);
    let mut content_children = Vec::new();
    push_control(
        &mut nodes,
        &mut content_children,
        ControlModel::MessageBar(MessageBar {
            control_id: ControlId::new(PAGE_HEADING_ID),
            status_title: view.title.clone(),
            body: view.scope.clone(),
            severity: MessageSeverity::Info,
            action: None,
            direction: Direction::Ltr,
        }),
    );

    if categories_mode {
        for control in view.controls {
            push_control(&mut nodes, &mut content_children, control);
        }
    } else {
        let sections = presentation::page_sections_for_view(&view);
        for (index, group) in sections.groups.into_iter().enumerate() {
            let group_id = NodeId::new(format!("settings.group.{index}"));
            let mut group_children = Vec::new();
            push_control(
                &mut nodes,
                &mut group_children,
                ControlModel::MessageBar(MessageBar {
                    control_id: ControlId::new(format!("settings.group.{index}.heading")),
                    status_title: group.title,
                    body: String::new(),
                    severity: MessageSeverity::Info,
                    action: None,
                    direction: Direction::Ltr,
                }),
            );
            for row in group.rows {
                push_control(&mut nodes, &mut group_children, row.control);
            }
            nodes.push(ViewNode::Container(ContainerModel {
                id: group_id.clone(),
                layout: column_layout(4),
                children: group_children,
            }));
            content_children.push(group_id);
        }
        if let Some(dialog) = sections.dialog {
            push_control(&mut nodes, &mut content_children, dialog);
        }
    }

    nodes.push(ViewNode::Container(ContainerModel {
        id: content.clone(),
        layout: column_layout(12),
        children: content_children,
    }));
    root_children.push(content);

    let root = NodeId::new(ROOT_ID);
    nodes.push(ViewNode::Container(ContainerModel {
        id: root.clone(),
        layout: LayoutSpec {
            axis: if narrow {
                LayoutAxis::Vertical
            } else {
                LayoutAxis::Horizontal
            },
            flow: LayoutFlow::Stack,
            spacing: 16,
            padding: 16,
            direction: LayoutDirection::Inherit,
            alignment: LayoutAlignment::Stretch,
        },
        children: root_children,
    }));
    ViewModel { root, nodes }
}

fn sidebar_controls(controller: &SettingsController, narrow: bool) -> Vec<ControlModel> {
    if narrow {
        let (label, action) = if controller.categories_open() {
            (
                "← 返回当前页",
                format!("nav:{}", controller.current_page().id()),
            )
        } else {
            ("← 分类", "nav:categories".to_string())
        };
        vec![button_control(
            NARROW_TOGGLE_ID,
            &action,
            label,
            Availability::Enabled,
            BusinessStatus::Idle,
            None,
        )]
    } else {
        controller.categories_controls()
    }
}

fn column_layout(spacing: u16) -> LayoutSpec {
    LayoutSpec {
        axis: LayoutAxis::Vertical,
        flow: LayoutFlow::Stack,
        spacing,
        padding: 0,
        direction: LayoutDirection::Inherit,
        alignment: LayoutAlignment::Stretch,
    }
}

fn push_control(nodes: &mut Vec<ViewNode>, children: &mut Vec<NodeId>, control: ControlModel) {
    children.push(NodeId::new(control.control_id().as_str()));
    nodes.push(ViewNode::Control(control));
}

#[cfg(test)]
mod tests {
    use super::{
        presentation_intent, shell_view_model, window_spec, NARROW_MIN_HEIGHT, NARROW_MIN_WIDTH,
        WIDE_MIN_HEIGHT, WIDE_MIN_WIDTH,
    };
    use crate::controller::SettingsController;
    use crate::locale::SdkFormatter;
    use crate::model::PageId;
    use crate::preferences::{MemoryStore, PreferenceStore, SettingsPreferences};
    use crate::services::OfflineServices;
    use luwe_sdk::{
        ActionId, Button, ContainerModel, ContrastMode, ControlId, ControlModel, HeadlessRuntime,
        LayoutAxis, MessageBar, NodeId, SurfaceSpec, ThemeVariant, UserEvent, UserEventKind,
        ViewModel, ViewNode,
    };

    fn controller_with_session(theme: &str, high_contrast: bool) -> SettingsController {
        let mut session = MemoryStore::new();
        let _ = session.set("theme", Some(serde_json::json!(theme)), 0);
        let _ = session.set("high_contrast", Some(serde_json::json!(high_contrast)), 1);
        SettingsController::new(
            Box::new(OfflineServices::new("composition test")),
            SettingsPreferences::new(Box::new(MemoryStore::new()), Box::new(session)),
            Box::new(SdkFormatter),
        )
    }

    fn container<'a>(model: &'a ViewModel, id: &str) -> &'a ContainerModel {
        model
            .nodes
            .iter()
            .find_map(|node| match node {
                ViewNode::Container(container) if container.id.as_str() == id => Some(container),
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing container {id}"))
    }

    fn control<'a>(model: &'a ViewModel, id: &str) -> &'a ControlModel {
        model
            .nodes
            .iter()
            .find_map(|node| match node {
                ViewNode::Control(control) if control.control_id().as_str() == id => Some(control),
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing control {id}"))
    }

    fn message_bar<'a>(model: &'a ViewModel, id: &str) -> &'a MessageBar {
        match control(model, id) {
            ControlModel::MessageBar(bar) => bar,
            other => panic!("control {id} is not a message bar: {other:?}"),
        }
    }

    fn button<'a>(model: &'a ViewModel, id: &str) -> &'a Button {
        match control(model, id) {
            ControlModel::Button(button) => button,
            other => panic!("control {id} is not a button: {other:?}"),
        }
    }

    #[test]
    fn window_spec_uses_effective_presentation_and_prototype_sizes() {
        let runtime = HeadlessRuntime::new().expect("headless runtime");
        let surface = runtime
            .create_surface(SurfaceSpec::new("test"))
            .expect("surface");

        let light = controller_with_session("light", false);
        let spec = window_spec(surface.id(), &light);
        assert_eq!(spec.title, "设置");
        assert_eq!(spec.role, "settings");
        assert_eq!(spec.size.min_width, WIDE_MIN_WIDTH);
        assert_eq!(spec.size.min_height, WIDE_MIN_HEIGHT);
        assert_eq!(spec.presentation.theme_variant, Some(ThemeVariant::Light));
        assert_eq!(
            spec.presentation.contrast_mode,
            Some(ContrastMode::Standard)
        );
        assert_eq!(spec.presentation.reduced_transparency, Some(false));

        let dark = controller_with_session("dark", true);
        let spec = window_spec(surface.id(), &dark);
        assert_eq!(spec.presentation.theme_variant, Some(ThemeVariant::Dark));
        assert_eq!(spec.presentation.contrast_mode, Some(ContrastMode::High));
        assert_eq!(
            presentation_intent(&dark).theme_variant,
            Some(ThemeVariant::Dark)
        );

        let mut narrow = light;
        narrow.set_narrow(true);
        let spec = window_spec(surface.id(), &narrow);
        assert_eq!(spec.size.min_width, NARROW_MIN_WIDTH);
        assert_eq!(spec.size.min_height, NARROW_MIN_HEIGHT);
    }

    #[test]
    fn shell_view_model_composes_page_heading_groups_and_rows() {
        let controller = controller_with_session("light", false);
        let rendered = controller.render_current();
        let model = shell_view_model(&controller);

        let root = container(&model, "settings.root");
        assert_eq!(root.layout.axis, LayoutAxis::Horizontal);
        assert_eq!(
            root.children,
            vec![
                NodeId::new("settings.sidebar"),
                NodeId::new("settings.content")
            ]
        );

        let heading = message_bar(&model, "page.heading");
        assert_eq!(heading.status_title, rendered.title);
        assert_eq!(heading.body, rendered.scope);

        for control_model in &rendered.controls {
            let id = control_model.control_id().as_str();
            assert!(
                model.nodes.iter().any(|node| matches!(
                    node,
                    ViewNode::Control(control) if control.control_id().as_str() == id
                )),
                "page control {id} is missing from the view model"
            );
        }
        assert!(
            model
                .nodes
                .iter()
                .any(|node| matches!(node, ViewNode::Container(container) if container.id.as_str() == "settings.group.0")),
            "the first page group must be a container"
        );
        assert!(
            model
                .nodes
                .iter()
                .any(|node| matches!(node, ViewNode::Control(ControlModel::MessageBar(bar)) if bar.control_id.as_str() == "settings.group.0.heading" && !bar.status_title.is_empty())),
            "the first page group must carry its heading"
        );
        assert_eq!(control(&model, "search").control_id().as_str(), "search");
    }

    #[test]
    fn shell_view_model_switches_narrow_categories_toggle() {
        let mut controller = controller_with_session("light", false);
        controller.open_page(PageId::Network);
        controller.set_narrow(true);
        let model = shell_view_model(&controller);
        assert_eq!(
            container(&model, "settings.root").layout.axis,
            LayoutAxis::Vertical
        );
        let toggle = button(&model, "narrow.category_toggle");
        assert_eq!(toggle.label, "← 分类");
        assert_eq!(toggle.action_id.as_str(), "nav:categories");
        assert!(
            !model
                .nodes
                .iter()
                .any(|node| matches!(node, ViewNode::Control(ControlModel::NavigationGroup(_)))),
            "narrow page view must not duplicate the category list"
        );

        controller.open_categories();
        let model = shell_view_model(&controller);
        let toggle = button(&model, "narrow.category_toggle");
        assert_eq!(toggle.label, "← 返回当前页");
        assert_eq!(toggle.action_id.as_str(), "nav:network");
        let heading = message_bar(&model, "page.heading");
        assert_eq!(heading.status_title, "分类");
        assert!(matches!(
            control(&model, "search"),
            ControlModel::Field(field) if field.control_id.as_str() == "search"
        ));
        assert!(matches!(
            control(&model, "navigation"),
            ControlModel::NavigationGroup(group) if group.control_id.as_str() == "navigation"
        ));
    }

    #[test]
    fn headless_runtime_accepts_model_and_rejects_stale_revision() {
        let mut controller = controller_with_session("light", false);
        controller.set_narrow(true);
        let runtime = HeadlessRuntime::new().expect("headless runtime");
        let surface = runtime
            .create_surface(SurfaceSpec::new("settings"))
            .expect("surface");
        let window = runtime
            .open_window(window_spec(surface.id(), &controller))
            .expect("window");
        let view = window
            .set_root(shell_view_model(&controller), 1)
            .expect("root view");
        let view_id = view.id().expect("view id");
        assert_eq!(
            runtime
                .snapshot(&window)
                .expect("snapshot")
                .view
                .as_ref()
                .map(|view| view.revision),
            Some(1)
        );
        assert!(
            !runtime.accessible_state(&view).is_empty(),
            "the runtime must expose the neutral accessibility tree"
        );

        let events = view.events();
        let toggle = UserEvent {
            view_id,
            control_id: ControlId::new("narrow.category_toggle"),
            action_id: ActionId::new("nav:categories"),
            revision: 1,
            kind: UserEventKind::Activated,
        };
        runtime.inject(toggle).expect("inject toggle");
        let received = events
            .try_next()
            .expect("event stream")
            .expect("toggle event");
        assert_eq!(received.action_id.as_str(), "nav:categories");
        controller.handle_event(received);
        assert!(controller.categories_open());
        view.update(shell_view_model(&controller), 2)
            .expect("updated view model");
        assert_eq!(
            runtime
                .snapshot(&window)
                .expect("snapshot")
                .view
                .as_ref()
                .map(|view| view.revision),
            Some(2)
        );

        let stale = UserEvent {
            view_id,
            control_id: ControlId::new("narrow.category_toggle"),
            action_id: ActionId::new("nav:categories"),
            revision: 1,
            kind: UserEventKind::Activated,
        };
        assert_eq!(
            runtime
                .inject(stale)
                .expect_err("stale revision must be rejected")
                .code(),
            "InvalidArgument"
        );
        let missing = UserEvent {
            view_id,
            control_id: ControlId::new("missing.control"),
            action_id: ActionId::new("nav:categories"),
            revision: 2,
            kind: UserEventKind::Activated,
        };
        assert_eq!(
            runtime
                .inject(missing)
                .expect_err("unknown control must be rejected")
                .code(),
            "InvalidArgument"
        );
        window.close().expect("close window");
        surface.close().expect("close surface");
        runtime.shutdown();
    }
}
