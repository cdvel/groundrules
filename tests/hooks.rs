//! Which hooks run under `disableAllHooks` and `allowManagedHooksOnly`, and
//! when a plugin's hooks wait for workspace trust.

use std::fs;
use std::path::Path;

use harness_blast_radius::claude::hooks::{Handler, Hook};
use harness_blast_radius::claude::resolve::Status;
use harness_blast_radius::claude::{self, Paths};
use serde_json::{Value, json};

/// Settings for each scope; `null` leaves the file out.
struct Setup {
    managed: Value,
    user: Value,
    project: Value,
}

fn write(path: &Path, v: &Value) {
    if v.is_null() {
        return;
    }
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, v.to_string()).unwrap();
}

/// One `Stop` hook running `command`.
fn stop(command: &str) -> Value {
    json!({ "Stop": [{ "hooks": [{ "type": "command", "command": command }] }] })
}

/// Resolve the setup with plugins `a@m` and `b@m` installed user-wide, each
/// with one hook, and return each hook's command and status.
fn statuses(setup: Setup) -> Vec<(String, Status)> {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let (home, project, managed) = (
        root.join("home"),
        root.join("project"),
        root.join("managed"),
    );
    fs::create_dir_all(&project).unwrap();

    let mut installed = serde_json::Map::new();
    for name in ["a", "b"] {
        let dir = home.join(".claude/plugins/cache/m").join(name);
        write(
            &dir.join("hooks/hooks.json"),
            &json!({ "hooks": stop(&format!("plugin-{name}")) }),
        );
        installed.insert(
            format!("{name}@m"),
            json!([{ "scope": "user", "installPath": dir }]),
        );
    }
    write(
        &home.join(".claude/plugins/installed_plugins.json"),
        &json!({ "version": 2, "plugins": installed }),
    );
    write(&managed.join("managed-settings.json"), &setup.managed);
    write(&home.join(".claude/settings.json"), &setup.user);
    write(&project.join(".claude/settings.json"), &setup.project);

    let paths = Paths::for_home(&home, &project, Some(managed)).unwrap();
    let r = claude::resolve(paths);
    r.hooks.iter().map(|h| (command(h), h.status)).collect()
}

fn command(h: &Hook) -> String {
    match &h.handler {
        Handler::Command(c) => c.clone(),
        other => other.to_string(),
    }
}

fn status_of(list: &[(String, Status)], command: &str) -> Status {
    list.iter()
        .find(|(c, _)| c == command)
        .unwrap_or_else(|| panic!("no hook {command} in {list:?}"))
        .1
}

#[test]
fn managed_disable_all_hooks_turns_off_managed_hooks() {
    let list = statuses(Setup {
        managed: json!({ "disableAllHooks": true, "hooks": stop("managed-hook") }),
        user: json!({ "hooks": stop("user-hook"), "enabledPlugins": { "a@m": true } }),
        project: Value::Null,
    });
    let off = Status::Ignored("disableAllHooks is set in managed settings");
    assert_eq!(status_of(&list, "managed-hook"), off);
    assert_eq!(status_of(&list, "user-hook"), off);
    assert_eq!(status_of(&list, "plugin-a"), off);
}

#[test]
fn user_disable_all_hooks_keeps_managed_hooks() {
    let list = statuses(Setup {
        managed: json!({ "hooks": stop("managed-hook"), "enabledPlugins": { "b@m": true } }),
        user: json!({
            "disableAllHooks": true,
            "hooks": stop("user-hook"),
            "enabledPlugins": { "a@m": true }
        }),
        project: Value::Null,
    });
    let off = Status::Ignored("disableAllHooks is set");
    assert_eq!(status_of(&list, "managed-hook"), Status::Active);
    assert_eq!(status_of(&list, "user-hook"), off);
    assert_eq!(status_of(&list, "plugin-a"), off);
    assert_eq!(status_of(&list, "plugin-b"), off);
}

#[test]
fn managed_hooks_only_keeps_plugins_managed_settings_enable() {
    let list = statuses(Setup {
        managed: json!({
            "allowManagedHooksOnly": true,
            "hooks": stop("managed-hook"),
            "enabledPlugins": { "b@m": true }
        }),
        user: json!({ "hooks": stop("user-hook"), "enabledPlugins": { "a@m": true } }),
        project: Value::Null,
    });
    let off = Status::Ignored("managed policy allows managed hooks only");
    assert_eq!(status_of(&list, "managed-hook"), Status::Active);
    assert_eq!(status_of(&list, "plugin-b"), Status::Active);
    assert_eq!(status_of(&list, "user-hook"), off);
    assert_eq!(status_of(&list, "plugin-a"), off);
}

#[test]
fn plugin_enabled_only_by_the_repo_waits_for_trust() {
    let list = statuses(Setup {
        managed: Value::Null,
        user: json!({ "enabledPlugins": { "b@m": true } }),
        project: json!({ "enabledPlugins": { "a@m": true, "b@m": true } }),
    });
    assert_eq!(status_of(&list, "plugin-a"), Status::AfterTrust);
    assert_eq!(status_of(&list, "plugin-b"), Status::Active);
}

#[test]
fn plugin_disabled_by_managed_settings_has_no_hooks() {
    let list = statuses(Setup {
        managed: json!({ "enabledPlugins": { "a@m": false } }),
        user: json!({ "enabledPlugins": { "a@m": true } }),
        project: Value::Null,
    });
    assert!(list.is_empty(), "{list:?}");
}
