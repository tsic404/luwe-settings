//! LUWE settings center entry point.
//!
//! The host owns controller state and page models; the published SDK facade
//! renders neutral control models and returns user intentions for their bound
//! revision. Services facts and writes go only through the `ServicesPort`.

use std::path::PathBuf;
use std::thread;
use std::time::Duration;

use luwe_sdk::{
    Application, ApplicationConfig, ApplicationContext, EventStream, ExitStatus, HeadlessRuntime,
    Revision, SurfaceHandle, SurfaceSpec, UiError, UserEvent, ViewHandle,
};

use luwe_settings::composition;
use luwe_settings::controller::SettingsController;
use luwe_settings::locale::SdkFormatter;
use luwe_settings::model::PageId;
use luwe_settings::pages;
use luwe_settings::preferences::{
    FileStore, MemoryStore, PreferenceStore, SettingsPreferences, UnavailableStore,
};
use luwe_settings::services::{LiveServices, OfflineServices, ServicesPort};

const APPLICATION_ID: &str = "org.luwe.Settings";
const TICK_INTERVAL: Duration = Duration::from_millis(100);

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
    let narrow = options.narrow;
    match Application::run(ApplicationConfig::new(APPLICATION_ID), move |context| {
        run_window(context, narrow)
    }) {
        Ok(status) if status.is_success() => {}
        Ok(_) => std::process::exit(1),
        Err(error) => {
            eprintln!("luwe-settings: {error}");
            std::process::exit(1);
        }
    }
}

fn run_window(context: &ApplicationContext, narrow: bool) -> Result<ExitStatus, UiError> {
    let mut controller = build_controller();
    controller.set_narrow(narrow);

    let surface = context.create_surface(SurfaceSpec::new(composition::WINDOW_ROLE))?;
    let window = context.open_window(composition::window_spec(surface.id(), &controller))?;
    let mut revision: Revision = 1;
    let view = window.set_root(composition::shell_view_model(&controller), revision)?;
    let events = view.events();
    loop {
        context.pump_events();
        match drain_events(&events, &mut controller) {
            Ok(changed) => {
                if changed {
                    revision = next_revision(revision, &view, &controller)?;
                }
            }
            Err(error) if is_closed(&error) => return finish(&mut controller, &surface),
            Err(error) => return Err(error),
        }
        let now_ms = luwe_services::util::monotonic_ns() / 1_000_000;
        let mut changed = controller.pump();
        changed |= controller.tick_display(now_ms);
        changed |= controller.tick_readback(now_ms);
        if changed {
            match next_revision(revision, &view, &controller) {
                Ok(next) => revision = next,
                Err(error) if is_closed(&error) => return finish(&mut controller, &surface),
                Err(error) => return Err(error),
            }
        }
        if let Err(error) = context.snapshot(&window) {
            if error.code() == "WindowClosed" {
                return finish(&mut controller, &surface);
            }
            return Err(error);
        }
        thread::sleep(TICK_INTERVAL);
    }
}

fn drain_events(
    events: &EventStream<UserEvent>,
    controller: &mut SettingsController,
) -> Result<bool, UiError> {
    let mut changed = false;
    loop {
        match events.try_next()? {
            Some(event) => {
                controller.handle_event(event);
                changed = true;
            }
            None => return Ok(changed),
        }
    }
}

fn next_revision(
    current: Revision,
    view: &ViewHandle,
    controller: &SettingsController,
) -> Result<Revision, UiError> {
    let next = current + 1;
    view.update(composition::shell_view_model(controller), next)?;
    Ok(next)
}

fn is_closed(error: &UiError) -> bool {
    matches!(error.code(), "WindowClosed" | "Cancelled")
}

fn finish(
    controller: &mut SettingsController,
    surface: &SurfaceHandle,
) -> Result<ExitStatus, UiError> {
    let now_ms = luwe_services::util::monotonic_ns() / 1_000_000;
    controller.close_window(now_ms);
    let _ = surface.close();
    Ok(ExitStatus::Success)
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
    let runtime = HeadlessRuntime::new().map_err(|error| format!("headless runtime: {error}"))?;
    let surface = runtime
        .create_surface(SurfaceSpec::new("self-check"))
        .map_err(|error| format!("headless surface: {error}"))?;
    let window = runtime
        .open_window(composition::window_spec(surface.id(), &controller))
        .map_err(|error| format!("headless window: {error}"))?;
    let mut revision: Revision = 1;
    let view = window
        .set_root(composition::shell_view_model(&controller), revision)
        .map_err(|error| format!("headless root: {error}"))?;
    let mut pages_report = Vec::new();
    for page in PageId::ALL {
        controller.open_page(page);
        let rendered = controller.render_current();
        if rendered.controls.is_empty() {
            return Err(format!("page {} rendered no controls", page.id()));
        }
        revision += 1;
        view.update(composition::shell_view_model(&controller), revision)
            .map_err(|error| format!("page {} view model: {error}", page.id()))?;
        let counts = pages::availability_counts(&rendered.controls);
        pages_report.push(format!(
            "{{\"page\":\"{}\",\"title\":\"{}\",\"controls\":{},\"enabled\":{},\"read_only\":{},\"disabled\":{}}}",
            page.id(),
            rendered.title,
            rendered.controls.len(),
            counts.get("enabled").copied().unwrap_or(0),
            counts.get("read_only").copied().unwrap_or(0),
            counts.get("disabled").copied().unwrap_or(0),
        ));
    }
    controller.set_narrow(true);
    controller.open_categories();
    revision += 1;
    view.update(composition::shell_view_model(&controller), revision)
        .map_err(|error| format!("narrow categories view model: {error}"))?;
    let snapshot = runtime
        .snapshot(&window)
        .map_err(|error| format!("headless snapshot: {error}"))?;
    if snapshot.view.as_ref().map(|view| view.revision) != Some(revision) {
        return Err("self-check view revision did not match the latest model".to_string());
    }
    window
        .close()
        .map_err(|error| format!("headless close: {error}"))?;
    let _ = surface.close();
    runtime.shutdown();
    Ok(format!(
        "{{\"version\":\"{}\",\"pages\":[{}]}}",
        luwe_settings::version(),
        pages_report.join(",")
    ))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::{parse_launch_options, LaunchOptions};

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
